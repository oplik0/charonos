use crate::{Align, Font, Frame};
use heapless::String;

use super::first_visible;

pub struct Pairing {
    pub code: u32,
}

pub fn pairing(frame: &mut Frame, view: &Pairing) {
    frame.clear(false);
    frame.rim(14, 64, 48, 90);
    frame.rim(282, 64, 48, 270);
    if view.code <= 999_999 {
        let digits: String<7> = heapless::format!("{:03} {:03}", view.code / 1000, view.code % 1000).unwrap();
        // Tabular layout isn't available in Noeul. Fall back one strike if
        // all six digits are wide, rather than hiding part of a pairing code.
        let font = if Font::NOEUL_36.fits(&digits, 144) { Font::NOEUL_36 } else { Font::NOEUL_30 };
        font.at(76, 76, 144).align(Align::Center).draw(frame, &digits);
    } else {
        Font::REGULAR_16.at(84, 69, 128).align(Align::Center).draw(frame, "Invalid code");
    }
}

pub struct IncomingCard<'a> {
    pub title: &'a str,
    pub name: &'a str,
    pub known: bool,
    pub bytes: u32,
}

pub fn incoming_card(frame: &mut Frame, view: &IncomingCard<'_>) {
    frame.clear(false);
    frame.rim(322, 64, 70, 270);
    heading(frame, view.title, 10, 26, 222);
    Font::REGULAR_18.at(10, 52, 220).wrap(frame, view.name, 2, 21);
    frame.dotted_rule(10, 89, 214, true);
    let trust = if view.known { "Known badge" } else { "Unverified" };
    Font::SEMIBOLD_16.at(10, 111, 104).draw(frame, trust);
    let size: String<16> = heapless::format!("{} bytes", view.bytes).unwrap();
    Font::REGULAR_14.at(118, 111, 106).align(Align::Right).draw(frame, &size);
}

/// Something only the person holding the badge can decide.
pub struct Question<'a> {
    pub title: &'a str,
    pub detail: &'a str,
}

pub fn question(frame: &mut Frame, view: &Question<'_>) {
    frame.clear(false);
    frame.rim(322, 64, 70, 270);
    Font::NOEUL_22.at(10, 26, 222).draw(frame, view.title);
    Font::REGULAR_18.at(10, 52, 220).wrap(frame, view.detail, 3, 21);
}

pub enum TransferStatus<'a> {
    Progress(u8),
    Done,
    Failed(&'a str),
}

pub struct Transfer<'a> {
    pub title: &'a str,
    pub name: &'a str,
    pub status: TransferStatus<'a>,
}

pub fn transfer(frame: &mut Frame, view: &Transfer<'_>) {
    frame.clear(false);
    frame.rim(58, 64, 49, 180);
    match view.status {
        TransferStatus::Progress(percent) => {
            let percent = percent.min(100);
            frame.charge(58, 64, 45, percent);
            let value: String<5> = heapless::format!("{} %", percent).unwrap();
            Font::NOEUL_22.at(132, 106, 154).draw(frame, &value);
        }
        TransferStatus::Done => frame.charge(58, 64, 45, 100),
        TransferStatus::Failed(reason) => {
            Font::REGULAR_14.at(132, 97, 154).wrap(frame, reason, 2, 17);
        }
    }
    heading(frame, view.title, 132, 29, 154);
    Font::REGULAR_16.at(132, 55, 154).wrap(frame, view.name, 2, 18);
}

pub struct Badge<'a> {
    pub name: &'a str,
    pub rssi: i8,
}

pub struct BadgePicker<'a> {
    pub title: &'a str,
    pub badges: &'a [Badge<'a>],
    pub selected: usize,
}

pub struct ReceivedCards<'a> {
    pub names: &'a [&'a str],
    pub selected: usize,
}

fn heading(frame: &mut Frame, label: &str, x: i32, y: i32, width: i32) {
    let font = if Font::NOEUL_22.fits(label, width) { Font::NOEUL_22 } else { Font::REGULAR_18 };
    font.at(x, y, width).draw(frame, label);
}

// Four rows under a common title. Reserve the right edge for the rim.
pub(super) fn picker(
    frame: &mut Frame,
    label: &str,
    len: usize,
    selected: usize,
    empty: &str,
    mut row: impl FnMut(&mut Frame, usize, i32, bool),
) {
    frame.clear(false);
    frame.rim(319, 64, 70, 270);
    heading(frame, label, 9, 24, 221);
    if len == 0 {
        Font::REGULAR_16.at(9, 73, 215).draw(frame, empty);
        return;
    }
    let first = first_visible(len, selected, 4);
    for (n, index) in (first..len).take(4).enumerate() {
        let y = 34 + 23 * n as i32;
        if selected == index {
            frame.fill_rect(0, y, 227, 23, true);
        } else if index + 1 < len && index + 1 != selected && n != 3 {
            frame.dotted_rule(9, y + 22, 210, true);
        }
        row(frame, index, y + 16, index != selected);
    }
}

pub fn badge_picker(frame: &mut Frame, view: &BadgePicker<'_>) {
    picker(
        frame,
        view.title,
        view.badges.len(),
        view.selected,
        "Looking for badges",
        |frame, index, y, white| {
            let badge = &view.badges[index];
            let signal: String<8> = heapless::format!("{} dBm", badge.rssi).unwrap();
            Font::REGULAR_16.at(9, y, 143).ink(white).draw(frame, badge.name);
            Font::REGULAR_14.at(155, y, 64).align(Align::Right).ink(white).draw(frame, &signal);
        },
    );
}

pub fn received_cards(frame: &mut Frame, view: &ReceivedCards<'_>) {
    picker(frame, "Cards", view.names.len(), view.selected, "No cards received", |frame, index, y, white| {
        Font::REGULAR_16.at(9, y, 210).ink(white).draw(frame, view.names[index]);
    });
}
