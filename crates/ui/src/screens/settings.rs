use crate::{Align, Font, Frame};

use super::{cards::picker, first_visible, menu_background, menu_row};

pub struct Setting<'a> {
    pub label: &'a str,
    pub value: &'a str,
}

pub struct Settings<'a> {
    pub items: &'a [Setting<'a>],
    pub selected: usize,
}

pub fn settings(frame: &mut Frame, view: &Settings<'_>) {
    menu_background(frame);
    let first = first_visible(view.items.len(), view.selected, 5);
    for (row, item) in view.items[first..].iter().take(5).enumerate() {
        let y = row as i32 * 26;
        let index = first + row;
        let chosen = index == view.selected;
        let rule = row < 4 && index + 1 < view.items.len() && index + 1 != view.selected;
        menu_row(frame, y, 26, chosen, rule);
        let font = Font::REGULAR_15;
        let width = font.bounded_width(item.value, 112);
        font.at(84, y + 18, 194 - width).ink(!chosen).draw(frame, item.label);
        font.at(176, y + 18, 112).align(Align::Right).ink(!chosen).draw(frame, item.value);
    }
}

pub struct ValuePicker<'a> {
    pub label: &'a str,
    pub options: &'a [&'a str],
    pub selected: usize,
    /// A dot marks the saved choice independently of the moving selection.
    pub current: usize,
}

pub fn value_picker(frame: &mut Frame, view: &ValuePicker<'_>) {
    picker(frame, view.label, view.options.len(), view.selected, "No options", |frame, index, y, white| {
        Font::REGULAR_16.at(9, y, 190).ink(white).draw(frame, view.options[index]);
        if index == view.current {
            frame.disc(213, y - 5, 4, white);
        }
    });
}

#[derive(Clone, Copy)]
pub enum EntryKind {
    Text,
    Number,
}

pub struct Entry<'a> {
    pub label: &'a str,
    pub value: &'a str,
    /// Unicode scalar index. At or beyond the end, draw an insertion caret.
    pub cursor: usize,
    pub kind: EntryKind,
    pub unit: &'a str,
}

pub fn entry(frame: &mut Frame, view: &Entry<'_>) {
    frame.clear(false);
    frame.rim(324, 64, 60, 270);
    Font::REGULAR_16.at(12, 26, 226).draw(frame, view.label);
    let font = match view.kind {
        EntryKind::Text => Font::NOEUL_26,
        EntryKind::Number => Font::NOEUL_36,
    };
    let caret = view.value.char_indices().nth(view.cursor).map_or(view.value.len(), |(offset, _)| offset);
    let (before, after) = view.value.split_at(caret);
    // Scroll a long value horizontally, keeping the cursor and the start of
    // the suffix visible. Only measure a screenful, even when pasting.
    let mut left = "";
    for (start, _) in before.char_indices().rev() {
        let candidate = &before[start..];
        if !font.fits(candidate, 172) {
            break;
        }
        left = candidate;
    }
    let offset = font.measure(left);
    font.at(12, 76, 172).draw(frame, left);
    frame.fill_rect(13 + offset, 42, 2, 41, true);
    font.at(17 + offset, 76, 220 - offset).draw(frame, after);
    frame.dotted_rule(12, 92, 224, true);
    Font::REGULAR_16.at(12, 115, 224).align(Align::Right).draw(frame, view.unit);
}

pub struct KeyBinding<'a> {
    pub key: &'a str,
    pub action: &'a str,
}

pub struct KeyHelp<'a> {
    /// Current bindings in reading order, up to all twelve physical keys.
    pub keys: &'a [KeyBinding<'a>],
}

/// The sole place where key hints are shown, while 3 is held.
pub fn key_help(frame: &mut Frame, view: &KeyHelp<'_>) {
    frame.fill_rect(2, 1, 292, 126, false);
    frame.fill_rect(4, 3, 288, 122, true);
    let columns = if view.keys.len() > 6 { 2 } else { 1 };
    let width = 280 / columns;
    for (i, binding) in view.keys.iter().take(12).enumerate() {
        let x = 9 + i as i32 % columns * width;
        let y = 19 + i as i32 / columns * 20;
        let key = Font::SEMIBOLD_16.bounded_width(binding.key, 48);
        Font::SEMIBOLD_16.at(x, y, 48).ink(false).draw(frame, binding.key);
        Font::REGULAR_14.at(x + key + 8, y, width - key - 13).ink(false).draw(frame, binding.action);
    }
}

pub struct Toast<'a> {
    pub message: &'a str,
}

pub fn toast(frame: &mut Frame, view: &Toast<'_>) {
    let width = Font::REGULAR_16.bounded_width(view.message, 254);
    let left = (296 - width) / 2;
    frame.fill_rect(left - 13, 73, width + 26, 32, false);
    frame.fill_rect(left - 10, 76, width + 20, 26, true);
    Font::REGULAR_16.at(left, 94, width).ink(false).draw(frame, view.message);
}
