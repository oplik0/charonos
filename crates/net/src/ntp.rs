//! The client side of SNTP (RFC 4330).

const PACKET: usize = 48;
/// Seconds from 1900 to 1970.
const UNIX_EPOCH: u64 = 2_208_988_800;
/// Leap indicator 0, version 4, client.
const CLIENT: u8 = 0b00_100_011;
const SERVER_MODE: u8 = 4;

/// A request. `nonce` comes back in the answer and tells it from a forged one.
pub fn request(nonce: u64) -> [u8; PACKET] {
    let mut packet = [0; PACKET];
    packet[0] = CLIENT;
    packet[40..].copy_from_slice(&nonce.to_be_bytes());
    packet
}

/// The server's Unix time in microseconds when it answered, if the answer is
/// usable and belongs to `nonce`.
pub fn parse(answer: &[u8], nonce: u64) -> Option<i64> {
    let answer: &[u8; PACKET] = answer.first_chunk()?;
    let field = |at: usize| answer[at..at + 8].try_into().map(u64::from_be_bytes).ok();
    let (leap, mode, stratum) = (answer[0] >> 6, answer[0] & 7, answer[1]);
    // Leap 3 is an unsynchronised server and stratum 0 one that refuses.
    if leap == 3 || mode != SERVER_MODE || stratum == 0 || stratum > 15 || field(24)? != nonce {
        return None;
    }
    let sent = field(40)?;
    let (seconds, fraction) = (sent >> 32, sent & 0xFFFF_FFFF);
    // The counter wraps in 2036. Early values belong to the next era.
    let era = if seconds < 1 << 31 { 1 << 32 } else { 0 };
    let unix = (seconds + era).checked_sub(UNIX_EPOCH)?;
    Some((unix * 1_000_000 + ((fraction * 1_000_000) >> 32)) as i64)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn answer(seconds: u32, nonce: u64) -> [u8; PACKET] {
        let mut packet = [0; PACKET];
        packet[0] = 0b00_100_100;
        packet[1] = 2;
        packet[24..32].copy_from_slice(&nonce.to_be_bytes());
        packet[40..44].copy_from_slice(&seconds.to_be_bytes());
        packet[44..].copy_from_slice(&0x8000_0000_u32.to_be_bytes());
        packet
    }

    #[test]
    fn reads_both_eras() {
        assert_eq!(parse(&answer(4_007_205_300, 7), 7), Some(1_798_216_500_500_000));
        // Seven days after the wrap on 7 February 2036.
        assert_eq!(parse(&answer(604_800, 7), 7), Some(2_086_583_296_500_000));
    }

    #[test]
    fn refuses_answers_that_cannot_be_trusted() {
        let good = answer(4_007_205_300, 7);
        assert_eq!(parse(&good, 8), None);
        assert_eq!(parse(&good[..47], 7), None);
        for (at, value) in [(0, 0b11_100_100), (0, CLIENT), (1, 0), (1, 16)] {
            let mut bad = good;
            bad[at] = value;
            assert_eq!(parse(&bad, 7), None);
        }
    }
}
