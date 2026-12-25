use qrcodegen_no_heap::{QrCode, QrCodeEcc, Version};

use crate::{Align, Font, Frame};

pub struct VCard<'a> {
    pub name: &'a str,
    pub url: &'a str,
    /// A complete vCard, not just its display name.
    pub payload: &'a str,
    pub white_ground: bool,
}

pub struct Qr<'a> {
    pub label: &'a str,
    pub payload: &'a str,
    pub white_ground: bool,
}

pub fn vcard(frame: &mut Frame, view: &VCard<'_>) {
    frame.clear(false);
    frame.halo(46, 196, 104, 35, 20);
    Font::NOEUL_26.at(10, 30, 148).wrap(frame, view.name, 2, 30);
    Font::REGULAR_16.at(16, 118, 88).draw(frame, view.url);
    code(frame, view.payload, view.white_ground);
}

pub fn qr(frame: &mut Frame, view: &Qr<'_>) {
    frame.clear(false);
    frame.halo(46, 196, 104, 35, 20);
    Font::NOEUL_22.at(10, 27, 148).wrap(frame, view.label, 3, 24);
    code(frame, view.payload, view.white_ground);
}

fn code(frame: &mut Frame, text: &str, white_ground: bool) {
    // Invert the typography first. The code and quiet zone never change polarity.
    if white_ground {
        frame.invert();
    }
    frame.fill_rect(168, 0, 128, 128, true);

    // V5-L fits 106 bytes at 3 px/module. V10-L is the last version that
    // leaves a useful border at 2 px/module, and holds at most 652 digits.
    const MAX: Version = Version::new(10);
    let mut scratch = [0; MAX.buffer_len()];
    let mut data = [0; MAX.buffer_len()];
    if text.len() <= 652
        && let Ok(qr) =
            QrCode::encode_text(text, &mut scratch, &mut data, QrCodeEcc::Low, Version::MIN, MAX, None, true)
    {
        let n = qr.size();
        let scale = if n <= 37 { 3 } else { 2 };
        let margin = (128 - n * scale) / 2;
        for y in 0..n {
            for x in 0..n {
                if qr.get_module(x, y) {
                    frame.fill_rect(168 + margin + scale * x, margin + scale * y, scale, scale, false);
                }
            }
        }
    } else {
        Font::REGULAR_16.at(176, 60, 112).align(Align::Center).ink(false).wrap(
            frame,
            "Too much text\nfor a QR code",
            2,
            19,
        );
    }
}
