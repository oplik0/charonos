//! A self-signed certificate, because PKCS#11 tools find a key by its
//! certificate. It says nothing about the owner.

use alloc::vec::Vec;

use p256::SecretKey;
use p256::ecdsa::SigningKey;
use p256::ecdsa::signature::Signer;
use p256::elliptic_curve::sec1::ToEncodedPoint;

use crate::apdu::put;

const SEQUENCE: u32 = 0x30;
const SET: u32 = 0x31;
const INTEGER: u32 = 0x02;
const BIT_STRING: u32 = 0x03;
const OID: u32 = 0x06;
const UTF8: u32 = 0x0C;
const GENERALIZED_TIME: u32 = 0x18;
const VERSION: u32 = 0xA0;

const ECDSA_SHA256: &[u8] = &[0x2A, 0x86, 0x48, 0xCE, 0x3D, 0x04, 0x03, 0x02];
const EC_KEY: &[u8] = &[0x2A, 0x86, 0x48, 0xCE, 0x3D, 0x02, 0x01];
const P256: &[u8] = &[0x2A, 0x86, 0x48, 0xCE, 0x3D, 0x03, 0x01, 0x07];
const COMMON_NAME: &[u8] = &[0x55, 0x04, 0x03];
/// The longest common name X.520 allows, in characters.
const NAME_MAX: usize = 64;

fn node(tag: u32, parts: &[&[u8]]) -> Vec<u8> {
    let mut out = Vec::new();
    put(&mut out, tag, &parts.concat());
    out
}

fn bits(bytes: &[u8]) -> Vec<u8> {
    // No unused bits at the end.
    node(BIT_STRING, &[&[0], bytes])
}

/// A DER certificate for `secret`. It never expires (RFC 5280, 4.1.2.5).
pub fn self_signed(secret: &SecretKey, name: &str, serial: &[u8; 16]) -> Vec<u8> {
    let name = name.char_indices().nth(NAME_MAX).map_or(name, |(end, _)| &name[..end]);
    // Positive, and without a leading zero byte.
    let mut serial = *serial;
    serial[0] = serial[0] & 0x7F | 0x40;
    let algorithm = node(SEQUENCE, &[&node(OID, &[ECDSA_SHA256])]);
    let attribute = node(SEQUENCE, &[&node(OID, &[COMMON_NAME]), &node(UTF8, &[name.as_bytes()])]);
    let name = node(SEQUENCE, &[&node(SET, &[&attribute])]);
    let from = node(GENERALIZED_TIME, &[b"20260101000000Z"]);
    let until = node(GENERALIZED_TIME, &[b"99991231235959Z"]);
    let curve = node(SEQUENCE, &[&node(OID, &[EC_KEY]), &node(OID, &[P256])]);
    let point = secret.public_key().to_encoded_point(false);
    let body = node(
        SEQUENCE,
        &[
            &node(VERSION, &[&node(INTEGER, &[&[2]])]),
            &node(INTEGER, &[&serial]),
            &algorithm,
            &name,
            &node(SEQUENCE, &[&from, &until]),
            &name,
            &node(SEQUENCE, &[&curve, &bits(point.as_bytes())]),
        ],
    );
    let signature: p256::ecdsa::Signature = SigningKey::from(secret).sign(&body);
    node(SEQUENCE, &[&body, &algorithm, &bits(signature.to_der().as_bytes())])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn is_well_formed() {
        let secret = SecretKey::from_slice(&[3; 32]).unwrap();
        let long = "ż".repeat(100);
        for name in ["Jakub Bliźniuk", "", &long] {
            let der = self_signed(&secret, name, &[0; 16]);
            let (tag, inner, rest) = crate::apdu::take(&der).unwrap();
            assert_eq!((tag, rest.len()), (SEQUENCE, 0));
            assert_eq!(core::iter::successors(Some(inner), |b| crate::apdu::take(b).map(|t| t.2)).count(), 4);
        }
    }
}
