use crate::iso7816::{CardApp, CommandApdu, ResponseWriter, StatusWord};

#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum SelectedApp {
    None,
    Piv,
    // Later: OpenPgp, Vendor, ...
}

/// The router handles selection and dispatch.
/// It sees the raw APDU (already parsed) and decides which app handles it.
pub struct Router<'a> {
    selected: SelectedApp,
    piv: &'a dyn CardApp,
}

impl<'a> Router<'a> {
    pub const fn new(piv: &'a dyn CardApp) -> Self {
        Self {
            selected: SelectedApp::None,
            piv,
        }
    }

    pub fn route(&mut self, apdu: CommandApdu<'_>, out: &mut [u8]) -> usize {
        // Basic CLA policing: many middleware stacks assume 0x00 for PIV.
        if apdu.cla != 0x00 {
            return ResponseWriter::new(out).finish(StatusWord::CLA_NOT_SUPPORTED);
        }

        // Let PIV app decide selection on SELECT; if it returns OK, mark selected.
        if apdu.ins == 0xA4 {
            let n = self.piv.handle(apdu, out);
            if n >= 2 && out[n - 2] == 0x90 && out[n - 1] == 0x00 {
                self.selected = SelectedApp::Piv;
            }
            return n;
        } else {
            if self.selected == SelectedApp::None {
                log::debug!("Unrecognized APDU with no app selected.");
            }
        }

        match self.selected {
            SelectedApp::Piv => self.piv.handle(apdu, out),
            SelectedApp::None => ResponseWriter::new(out).finish(StatusWord::FILE_NOT_FOUND),
        }
    }

    /// Convenience for transports: parse then route.
    pub fn parse_then_route(&mut self, raw: &[u8], out: &mut [u8]) -> usize {
        use crate::iso7816::ParseError as PE;
        match crate::iso7816::CommandApdu::parse(raw) {
            Ok(apdu) => self.route(apdu, out),
            Err(PE::LengthMismatch | PE::TooShort | PE::UnsupportedExtendedLength) => {
                ResponseWriter::new(out).finish(StatusWord::WRONG_LENGTH)
            }
        }
    }

    pub fn reset(&mut self) {
        self.selected = SelectedApp::None;
        self.piv.on_reset();
    }
}
