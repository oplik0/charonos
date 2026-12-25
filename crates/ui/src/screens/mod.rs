mod cards;
mod schedule;
mod settings;

pub use cards::*;
pub use schedule::*;
pub use settings::*;

use crate::{Align, Font, Frame};
use heapless::String;

pub struct WornName<'a> {
    pub name: &'a str,
    pub url: &'a str,
    /// Battery percentage. The disc only appears when below 20%.
    pub battery: u8,
}

pub fn worn_name(frame: &mut Frame, view: &WornName<'_>) {
    frame.clear(false);
    frame.mask(10, 4, 276, 82, include_bytes!("../../assets/wordmark.bin"), true);
    let font = Font::REGULAR_18;
    let available = if view.battery < 20 { 236 } else { 264 };
    let url = font.bounded_width(view.url, available / 2);
    font.at(16, 116, available - url - 10).draw(frame, view.name);
    font.at(16 + available / 2, 116, available / 2).align(Align::Right).draw(frame, view.url);
    if view.battery < 20 {
        frame.battery(275, 110, view.battery);
    }
}

/// Already converted to local civil time by the caller. The hour is always 0..23.
pub struct ClockTime {
    pub hour: u8,
    pub minute: u8,
    pub twelve_hour: bool,
}

pub struct Clock<'a> {
    pub time: Option<ClockTime>,
    pub upcoming: &'a [Talk<'a>],
    pub battery: u8,
}

pub fn clock(frame: &mut Frame, view: &Clock<'_>) {
    frame.clear(false);
    let angle =
        view.time.as_ref().map_or(0, |time| i32::from(time.hour % 12) * 30 + i32::from(time.minute) / 2);
    frame.halo(58, 64, 49, angle, 21);
    frame.battery(11, 115, view.battery);
    let Some(time) = &view.time else {
        Font::NOEUL_22.at(136, 70, 150).draw(frame, "Set the time");
        return;
    };
    let hour = if time.twelve_hour { (time.hour % 12 + 11) % 12 + 1 } else { time.hour };
    let label: String<7> = heapless::format!("{:02}:{:02}", hour, time.minute).unwrap();
    let font = if Font::NOEUL_36.fits(&label, 91) { Font::NOEUL_36 } else { Font::NOEUL_30 };
    font.at(12, 76, 92).align(Align::Center).draw(frame, &label);
    if time.twelve_hour {
        let suffix = if time.hour < 12 { "am" } else { "pm" };
        Font::REGULAR_14.at(35, 95, 46).align(Align::Center).draw(frame, suffix);
    }
    let Some(next) = view.upcoming.first() else {
        Font::REGULAR_16.at(142, 69, 146).wrap(frame, "No upcoming talks", 2, 19);
        return;
    };
    Font::NOEUL_22.at(142, 28, 78).draw(frame, next.time);
    Font::REGULAR_16.at(222, 28, 66).align(Align::Right).draw(frame, next.room);
    Font::REGULAR_16.at(142, 50, 146).wrap(frame, next.title, 3, 18);
    if let Some(after) = view.upcoming.get(1) {
        frame.dotted_rule(142, 103, 146, true);
        Font::REGULAR_14.at(142, 120, 37).draw(frame, after.time);
        Font::REGULAR_14.at(182, 120, 104).draw(frame, after.title);
    }
}

pub struct Light {
    /// Zero is off. Each additional level lights one disc, up to ten.
    pub level: u8,
    pub battery: u8,
    pub charging: bool,
}

pub fn light(frame: &mut Frame, view: &Light) {
    frame.clear(false);
    frame.rim(58, 64, 49, 180);
    let percent = (view.battery.min(100) + 2) / 5 * 5;
    frame.charge(58, 64, 45, percent);
    Font::NOEUL_22.at(134, 30, 154).draw(frame, "Light");
    for i in 0..10 {
        let x = 141 + i * 16;
        if i < i32::from(view.level) {
            frame.disc(x, 50, 5, true);
        } else {
            frame.ring(x, 50, 5);
        }
    }
    frame.dotted_rule(134, 76, 154, true);
    if view.charging {
        Font::NOEUL_22.at(134, 106, 154).draw(frame, "Charging");
    } else {
        let value: String<5> = heapless::format!("{} %", percent).unwrap();
        Font::NOEUL_22.at(134, 106, 88).draw(frame, "Battery");
        Font::NOEUL_22.at(222, 106, 66).align(Align::Right).draw(frame, &value);
    }
}

// Keep one preceding row when scrolling so both directions remain in context.
fn first_visible(total: usize, selected: usize, rows: usize) -> usize {
    selected.saturating_sub(1).min(total.saturating_sub(rows))
}

fn menu_background(frame: &mut Frame) {
    frame.clear(false);
    frame.rim(-46, 64, 96, 70);
}

fn menu_row(frame: &mut Frame, y: i32, height: i32, selected: bool, rule: bool) {
    if selected {
        frame.fill_rect(78, y, 218, height, true);
    } else if rule {
        frame.dotted_rule(84, y + height - 1, 208, true);
    }
}
