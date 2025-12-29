/// Tiny ISO7816-4 utilities: parse short APDUs and write R-APDUs.
/// Keep this boring and stable; everything else builds on it.
#[derive(Copy, Clone, Eq, PartialEq, Debug)]
pub struct StatusWord(pub u16);

impl StatusWord {
    pub const OK: StatusWord = StatusWord(0x9000);
    pub const CLA_NOT_SUPPORTED: StatusWord = StatusWord(0x6E00);
    pub const INS_NOT_SUPPORTED: StatusWord = StatusWord(0x6D00);
    pub const WRONG_LENGTH: StatusWord = StatusWord(0x6700);
    pub const WRONG_P1P2: StatusWord = StatusWord(0x6A86);
    pub const FILE_NOT_FOUND: StatusWord = StatusWord(0x6A82);
    pub const DATA_NOT_FOUND: StatusWord = StatusWord(0x6A88);
    pub const FUNC_NOT_SUPPORTED: StatusWord = StatusWord(0x6A81);
    pub const SECURITY_STATUS_NOT_SAT: StatusWord = StatusWord(0x6982);
    pub const EXEC_ERROR_MEMORY_FAILURE: StatusWord = StatusWord(0x6581);
}

#[derive(Copy, Clone, Debug)]
pub struct CommandApdu<'a> {
    pub cla: u8,
    pub ins: u8,
    pub p1: u8,
    pub p2: u8,
    pub data: &'a [u8],
    pub le: Option<u16>,
}

#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum ParseError {
    TooShort,
    LengthMismatch,
    UnsupportedExtendedLength,
}

/// Minimal short-APDU parser (cases 1/2/3/4). Extend later.
impl<'a> CommandApdu<'a> {
    pub fn parse(buf: &'a [u8]) -> Result<Self, ParseError> {
        if buf.len() < 4 {
            return Err(ParseError::TooShort);
        }
        let (cla, ins, p1, p2) = (buf[0], buf[1], buf[2], buf[3]);

        if buf.len() == 4 {
            return Ok(Self {
                cla,
                ins,
                p1,
                p2,
                data: &[],
                le: None,
            });
        }

        let b1 = buf[4];

        // Case 2: Le only
        if buf.len() == 5 {
            let le = if b1 == 0 { 256 } else { b1 as u16 };
            return Ok(Self {
                cla,
                ins,
                p1,
                p2,
                data: &[],
                le: Some(le),
            });
        }

        // Extended length marker (0x00) not supported (yet)
        if b1 == 0x00 {
            return Err(ParseError::UnsupportedExtendedLength);
        }

        // Case 3/4: Lc + data [+ Le]
        let lc = b1 as usize;
        let base = 5 + lc;
        if buf.len() < base {
            return Err(ParseError::LengthMismatch);
        }
        let data = &buf[5..base];

        let le = match buf.len() {
            n if n == base => None,
            n if n == base + 1 => {
                let le1 = buf[base];
                Some(if le1 == 0 { 256 } else { le1 as u16 })
            }
            _ => return Err(ParseError::LengthMismatch),
        };

        Ok(Self {
            cla,
            ins,
            p1,
            p2,
            data,
            le,
        })
    }
}

/// Response APDU: payload + SW1 SW2
pub struct ResponseWriter<'a> {
    out: &'a mut [u8],
    len: usize,
}

impl<'a> ResponseWriter<'a> {
    pub fn new(out: &'a mut [u8]) -> Self {
        Self { out, len: 0 }
    }

    pub fn push(&mut self, bytes: &[u8]) -> Result<(), ()> {
        if self.len + bytes.len() > self.out.len() {
            return Err(());
        }
        self.out[self.len..self.len + bytes.len()].copy_from_slice(bytes);
        self.len += bytes.len();
        Ok(())
    }

    pub fn finish(self, sw: StatusWord) -> usize {
        if self.len + 2 <= self.out.len() {
            self.out[self.len] = (sw.0 >> 8) as u8;
            self.out[self.len + 1] = (sw.0 & 0xFF) as u8;
            self.len + 2
        } else {
            // If caller gave too-small buffer, at least return SW1/SW2 if possible.
            0
        }
    }
}

pub trait CardApp {
    fn handle(&self, apdu: CommandApdu<'_>, out: &mut [u8]) -> usize;

    fn aid(&self) -> &'static [u8];

    /// Called when the card is reset (power cycle, protocol reset, etc.)
    fn on_reset(&self);
}
