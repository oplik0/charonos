use embassy_sync::blocking_mutex::CriticalSectionMutex;

use crate::iso7816::{CardApp, CommandApdu, ResponseWriter, StatusWord};
use crate::tlv;

// PIV Application Identifier as defined in NIST SP 800-73-4
// This uniquely identifies the PIV application on a smart card
pub const PIV_AID: [u8; 11] = [
    0xA0, 0x00, 0x00, 0x03, 0x08, 0x00, 0x00, 0x10, 0x00, 0x01, 0x00,
];

// (Some) ISO 7816-4 instruction codes for APDU commands
const INS_SELECT: u8 = 0xA4; // Select file/application command
const INS_GET_DATA: u8 = 0xCB; // Retrieve data from the card
const INS_VERIFY: u8 = 0x20; // PIN verification command
const INS_GENERAL_AUTH: u8 = 0x87; // General authenticate command for cryptographic operations

// Parameter values for SELECT command
const SELECT_P1_BY_DF_NAME: u8 = 0x04; // P1: Select by Dedicated File (DF) name/AID
const SELECT_P2_FIRST_OR_ONLY: u8 = 0x00; // P2: Select first or only occurrence

#[derive(Default)]
pub struct PivMinimal {
    selected: bool,
}

impl PivMinimal {
    pub const fn new() -> Self {
        Self { selected: false }
    }

    fn select_piv(&mut self, apdu: CommandApdu<'_>, out: &mut [u8]) -> usize {
        let mut w = ResponseWriter::new(out);

        let ok = apdu.p1 == SELECT_P1_BY_DF_NAME
            && apdu.p2 == SELECT_P2_FIRST_OR_ONLY
            && apdu.data == PIV_AID;

        if !ok {
            return w.finish(StatusWord::FILE_NOT_FOUND);
        }

        self.selected = true;

        let mut tlv_buf = [0u8; 32];
        let render_result = Self::render_apt(&mut tlv_buf)
            // Render Application Property Template.
            .and_then(|tlv_writer| {
                w.push(tlv_writer.as_written())
                    .map_err(|()| tlv::BufferOverflowError)
            });
        match render_result {
            Ok(()) => w.finish(StatusWord::OK),
            Err(tlv::BufferOverflowError {}) => w.finish(StatusWord::EXEC_ERROR_MEMORY_FAILURE),
        }
    }

    /// Render Application Property Template.
    fn render_apt<'a>(
        tlv_buf: &'a mut [u8],
    ) -> Result<tlv::TlvWriter<'a>, tlv::BufferOverflowError> {
        // Minimal Application Property Template:
        // 61 (constructed)
        //   4F 0B <AID>
        // Intentionally omit AC (algorithms) => "don’t assume crypto"
        let mut tw = tlv::TlvWriter::new(tlv_buf);
        let mut app = tw.start_constructed(0x61)?;
        app.tlv(0x4F, &PIV_AID)?;
        // Application Version (tag 0x79), 2 bytes.
        // Common value: 0x04 0x00 = version 4.0
        app.tlv(0x79, &[0x04, 0x00])?;
        app.finish()?;
        Ok(tw)
    }

    fn handle_apdu(&mut self, apdu: CommandApdu<'_>, out: &mut [u8]) -> usize {
        if apdu.ins == INS_SELECT {
            self.select_piv(apdu, out)
        } else if !self.selected {
            ResponseWriter::new(out).finish(StatusWord::FILE_NOT_FOUND)
        } else {
            ResponseWriter::new(out).finish(match apdu.ins {
                INS_GENERAL_AUTH => StatusWord::FUNC_NOT_SUPPORTED,
                INS_GET_DATA => StatusWord::DATA_NOT_FOUND,
                INS_VERIFY => StatusWord::INS_NOT_SUPPORTED,
                _ => StatusWord::INS_NOT_SUPPORTED,
            })
        }
    }
}

impl CardApp for CriticalSectionMutex<PivMinimal> {
    fn handle(&self, apdu: CommandApdu<'_>, out: &mut [u8]) -> usize {
        // safety: This is safe because we are holding the mutex lock.
        unsafe { self.lock_mut(|piv| piv.handle_apdu(apdu, out)) }
    }
}
