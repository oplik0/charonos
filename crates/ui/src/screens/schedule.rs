use crate::{Align, Font, Frame};
use heapless::String;

use super::{first_visible, menu_background, menu_row};

pub struct Talk<'a> {
    /// Formatted local start time.
    pub time: &'a str,
    pub title: &'a str,
    pub room: &'a str,
    pub starred: bool,
}

pub struct Schedule<'a> {
    pub day: u8,
    pub talks: &'a [Talk<'a>],
    pub selected: usize,
}

pub fn schedule(frame: &mut Frame, view: &Schedule<'_>) {
    menu_background(frame);
    Font::NOEUL_22.at(2, 58, 47).draw(frame, "Day");
    let day: String<3> = heapless::format!("{}", view.day).unwrap();
    Font::NOEUL_30.at(4, 90, 42).draw(frame, &day);
    if view.talks.is_empty() {
        Font::REGULAR_16.at(84, 70, 204).draw(frame, "No talks today");
        return;
    }
    let first = first_visible(view.talks.len(), view.selected, 4);
    let mut y = 0;
    for (row, talk) in view.talks[first..].iter().take(4).enumerate() {
        let index = first + row;
        let chosen = index == view.selected;
        let height = if chosen { 46 } else { 27 };
        let rule = row < 3 && index + 1 < view.talks.len() && index + 1 != view.selected;
        menu_row(frame, y, height, chosen, rule);
        Font::REGULAR_15.at(84, y + 18, 38).ink(!chosen).draw(frame, talk.time);
        let title = Font::REGULAR_15.at(126, y + 18, if chosen { 150 } else { 146 }).ink(!chosen);
        if chosen {
            title.wrap(frame, talk.title, 2, 18);
            Font::REGULAR_14.at(80, y + 36, 45).ink(false).draw(frame, talk.room);
        } else {
            title.draw(frame, talk.title);
        }
        if talk.starred {
            frame.disc(286, y + 13, 4, !chosen);
        }
        y += height;
    }
}

pub struct TalkDetail<'a> {
    pub talk: Talk<'a>,
    pub speakers: &'a str,
    pub description: &'a str,
    pub alarm_minutes: Option<u16>,
    /// Titles of other starred talks that overlap this one.
    pub conflicts: &'a [&'a str],
}

pub fn talk_detail(frame: &mut Frame, view: &TalkDetail<'_>) {
    frame.clear(false);
    let talk = &view.talk;
    Font::NOEUL_22.at(8, 24, 88).draw(frame, talk.time);
    let room_width = if let Some(minutes) = view.alarm_minutes {
        let lead: String<18> = heapless::format!("{} min before", minutes).unwrap();
        Font::REGULAR_14.at(158, 23, 106).align(Align::Right).draw(frame, &lead);
        56
    } else {
        160
    };
    Font::REGULAR_16.at(98, 23, room_width).draw(frame, talk.room);
    if talk.starred {
        frame.disc(280, 17, 5, true);
    }
    frame.dotted_rule(8, 31, 280, true);
    let lines = Font::REGULAR_18.at(8, 49, 280).wrap(frame, talk.title, 2, 20);
    let mut y = 49 + lines as i32 * 20;
    let last = if view.conflicts.is_empty() { 122 } else { 99 };
    if !view.speakers.is_empty() {
        Font::SEMIBOLD_16.at(8, y, 280).draw(frame, view.speakers);
        y += 17;
    }
    if y <= last {
        let lines = ((last - y) / 17 + 1) as usize;
        Font::REGULAR_14.at(8, y, 280).wrap(frame, view.description, lines, 17);
    }
    if let Some(title) = view.conflicts.first() {
        frame.fill_rect(0, 104, 296, 24, true);
        let count: String<32> = heapless::format!("Overlap · {}", view.conflicts.len()).unwrap();
        Font::SEMIBOLD_16.at(8, 121, 92).ink(false).draw(frame, &count);
        Font::REGULAR_15.at(105, 121, 183).ink(false).draw(frame, title);
    }
}

pub struct TalkAlarm<'a> {
    pub title: &'a str,
    pub minutes: u16,
    pub room: &'a str,
    /// 0..100, from the bottom edge to the fully risen position.
    pub rise: u8,
    pub inverted: bool,
}

pub struct Alarm<'a> {
    pub label: &'a str,
    pub time: &'a str,
    pub rise: u8,
    pub inverted: bool,
}

fn horizon(frame: &mut Frame, rise: u8, travel: i16) {
    frame.clear(false);
    let y = 300 - travel * i16::from(rise.min(100)) / 100;
    frame.halo(148, y, 172, 0, 25);
}

pub fn talk_alarm(frame: &mut Frame, view: &TalkAlarm<'_>) {
    horizon(frame, view.rise, 64);
    Font::REGULAR_16.at(14, 15, 268).align(Align::Center).wrap(frame, view.title, 2, 17);
    let minutes: String<9> = heapless::format!("{} min", view.minutes).unwrap();
    let width = Font::NOEUL_30.measure(&minutes);
    // Keep the moving horizon out of the alarm text.
    if view.rise < 100 {
        frame.fill_rect(143 - width / 2, 76, width + 10, 29, false);
        let room = Font::REGULAR_16.bounded_width(view.room, 196);
        frame.fill_rect(143 - room / 2, 105, room + 10, 21, false);
    }
    Font::NOEUL_30.at(20, 101, 256).align(Align::Center).draw(frame, &minutes);
    Font::REGULAR_16.at(50, 121, 196).align(Align::Center).draw(frame, view.room);
    if view.inverted {
        frame.invert();
    }
}

pub fn alarm(frame: &mut Frame, view: &Alarm<'_>) {
    // With no room to show, there is space above the horizon for the time.
    horizon(frame, view.rise, 48);
    Font::REGULAR_16.at(14, 15, 268).align(Align::Center).draw(frame, view.label);
    Font::NOEUL_36.at(34, 52, 228).align(Align::Center).draw(frame, view.time);
    if view.inverted {
        frame.invert();
    }
}
