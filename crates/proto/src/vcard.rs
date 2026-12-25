//! vCard 4.0 rules of cdc-badge-os: what a badge accepts, stores and sends.

use alloc::string::String;
use core::fmt;
use core::ops::{Index, IndexMut};

pub const MIME: &str = "text/vcard";
pub const MAX_LEN: usize = 768;
pub const MAX_CARDS: usize = 100;

/// Longest line in octets, line break excluded (RFC 6350 3.2).
const FOLD_OCTETS: usize = 75;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    Empty,
    TooLarge,
    NotText,
    MissingBegin,
    MissingVersion,
    MoreThanOne,
    MissingEnd,
    TextAfterEnd,
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Empty => "Empty vCard",
            Self::TooLarge => "vCard too large",
            Self::NotText => "vCard has control characters or invalid UTF-8",
            Self::MissingBegin => "Missing BEGIN:VCARD",
            Self::MissingVersion => "Missing VERSION:4.0",
            Self::MoreThanOne => "More than one vCard",
            Self::MissingEnd => "Missing END:VCARD",
            Self::TextAfterEnd => "Text after END:VCARD",
        })
    }
}

impl core::error::Error for Error {}

/// Checks that `data` is exactly one printable vCard 4.0.
pub fn validate(data: &[u8]) -> Result<&str, Error> {
    if data.is_empty() {
        return Err(Error::Empty);
    }
    if data.len() > MAX_LEN {
        return Err(Error::TooLarge);
    }
    let text = core::str::from_utf8(data).map_err(|_| Error::NotText)?;
    if text.chars().any(|c| c.is_control() && !"\t\r\n".contains(c)) {
        return Err(Error::NotText);
    }
    let mut lines = text.split_inclusive('\n').map(trim_line_end);
    if !lines.next().is_some_and(|l| l.eq_ignore_ascii_case("BEGIN:VCARD")) {
        return Err(Error::MissingBegin);
    }
    if !lines.next().is_some_and(|l| l.eq_ignore_ascii_case("VERSION:4.0")) {
        return Err(Error::MissingVersion);
    }
    loop {
        let line = lines.next().ok_or(Error::MissingEnd)?;
        if line.eq_ignore_ascii_case("BEGIN:VCARD") {
            return Err(Error::MoreThanOne);
        }
        if line.eq_ignore_ascii_case("END:VCARD") {
            break;
        }
    }
    if lines.all(str::is_empty) { Ok(text) } else { Err(Error::TextAfterEnd) }
}

/// Validates a card and returns the form badges store and compare: without
/// empty fields, every other line unchanged.
pub fn to_stored(data: &[u8]) -> Result<String, Error> {
    let text = validate(data)?;
    let mut out = String::with_capacity(text.len());
    out.extend(logical_lines(text).filter(|line| keeps(line)));
    Ok(out)
}

/// Whether a card holds anything besides its frame.
pub fn has_content(card: &str) -> bool {
    logical_lines(card)
        .map(trim_line_end)
        .any(|l| !l.is_empty() && !starts_with_any(l, &["BEGIN:", "VERSION:", "END:"]) && line_has_content(l))
}

fn keeps(span: &str) -> bool {
    let line = trim_line_end(span);
    line.contains('\n')
        || starts_with_any(line, &["BEGIN:", "VERSION:", "END:", "FN:", "FN;"])
        || line_has_content(line)
}

fn line_has_content(line: &str) -> bool {
    let Some((_, value)) = line.split_once(':') else {
        return true;
    };
    let value = value.trim_end_matches(['\r', '\n', ' ', '\t']);
    if value.is_empty() {
        return false;
    }
    if line.starts_with("N:") || line.starts_with("N;") {
        return value.contains(|c| !matches!(c, ';' | ' ' | '\t'));
    }
    if starts_with_any(line, &["IMPP:"]) {
        return value.split_once(':').is_none_or(|(_, handle)| !handle.is_empty());
    }
    true
}

fn starts_with_any(line: &str, prefixes: &[&str]) -> bool {
    prefixes.iter().any(|p| strip_prefix_ci(line, p).is_some())
}

fn strip_prefix_ci<'a>(s: &'a str, prefix: &str) -> Option<&'a str> {
    let head = s.get(..prefix.len())?;
    head.eq_ignore_ascii_case(prefix).then(|| &s[prefix.len()..])
}

fn trim_line_end(line: &str) -> &str {
    let line = line.strip_suffix('\n').unwrap_or(line);
    line.strip_suffix('\r').unwrap_or(line)
}

/// Splits into lines together with their continuation lines and line ends.
fn logical_lines(text: &str) -> impl Iterator<Item = &str> {
    let mut rest = text;
    core::iter::from_fn(move || {
        if rest.is_empty() {
            return None;
        }
        let end = rest
            .match_indices('\n')
            .map(|(i, _)| i + 1)
            .find(|i| !rest[*i..].starts_with([' ', '\t']))
            .unwrap_or(rest.len());
        let (line, tail) = rest.split_at(end);
        rest = tail;
        Some(line)
    })
}

fn unfold(span: &str) -> String {
    let mut out = String::with_capacity(span.len());
    for (i, line) in span.split_inclusive('\n').enumerate() {
        // The line break takes the space or tab after it along.
        out.push_str(trim_line_end(if i == 0 { line } else { &line[1..] }));
    }
    out
}

struct Property<'a> {
    name: &'a str,
    params: &'a str,
    value: &'a str,
}

/// Splits `[group.]name[;params]:value`.
fn split_property(line: &str) -> Option<Property<'_>> {
    let not_name = |c: char| !c.is_ascii_alphanumeric() && c != '-';
    let mut rest = line;
    let mut end = rest.find(not_name)?;
    if rest[end..].starts_with('.') {
        rest = &rest[end + 1..];
        end = rest.find(not_name)?;
    }
    if end == 0 {
        return None;
    }
    let (name, rest) = rest.split_at(end);
    let mut quoted = false;
    let colon = rest.find(|c| {
        quoted ^= c == '"';
        c == ':' && !quoted
    })?;
    Some(Property { name, params: &rest[..colon], value: &rest[colon + 1..] })
}

impl Property<'_> {
    /// Looks for a TYPE value, also in a comma list or in quotes.
    fn has_type(&self, wanted: &str) -> bool {
        let mut quoted = false;
        // The first character is the separator after the name.
        let mut params = self.params.chars();
        params.next();
        params
            .as_str()
            .split(|c| {
                quoted ^= c == '"';
                c == ';' && !quoted
            })
            .filter_map(|p| strip_prefix_ci(p, "TYPE="))
            .flat_map(|types| types.split(','))
            .any(|t| {
                let t = t.strip_prefix('"').unwrap_or(t);
                t.strip_suffix('"').unwrap_or(t).eq_ignore_ascii_case(wanted)
            })
    }
}

/// The fields a badge edits, in the order a new card lists them after `N`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum Field {
    DisplayName,
    Organization,
    Title,
    Email,
    Mobile,
    HomePhone,
    WorkPhone,
    Url,
    Telegram,
    Signal,
    Matrix,
    Threema,
    Social,
    Note,
}

struct Spec {
    property: &'static str,
    phone_type: Option<&'static str>,
    scheme: Option<&'static str>,
    /// TEXT values are escaped (RFC 6350 3.4).
    text: bool,
}

const fn text(property: &'static str) -> Spec {
    Spec { property, phone_type: None, scheme: None, text: true }
}

const fn phone(phone_type: &'static str) -> Spec {
    Spec { property: "TEL", phone_type: Some(phone_type), scheme: None, text: true }
}

const fn uri(property: &'static str) -> Spec {
    Spec { property, phone_type: None, scheme: None, text: false }
}

const fn chat(scheme: &'static str) -> Spec {
    Spec { property: "IMPP", phone_type: None, scheme: Some(scheme), text: false }
}

impl Field {
    pub const ALL: [Self; 14] = [
        Self::DisplayName,
        Self::Organization,
        Self::Title,
        Self::Email,
        Self::Mobile,
        Self::HomePhone,
        Self::WorkPhone,
        Self::Url,
        Self::Telegram,
        Self::Signal,
        Self::Matrix,
        Self::Threema,
        Self::Social,
        Self::Note,
    ];

    const fn spec(self) -> Spec {
        match self {
            Self::DisplayName => text("FN"),
            Self::Organization => text("ORG"),
            Self::Title => text("TITLE"),
            Self::Email => text("EMAIL"),
            Self::Mobile => phone("CELL"),
            Self::HomePhone => phone("HOME"),
            Self::WorkPhone => phone("WORK"),
            Self::Url => uri("URL"),
            Self::Telegram => chat("telegram"),
            Self::Signal => chat("signal"),
            Self::Matrix => chat("matrix"),
            Self::Threema => chat("threema"),
            Self::Social => uri("X-SOCIALPROFILE"),
            Self::Note => text("NOTE"),
        }
    }

    /// The part of a property's value this field holds, if it is this field.
    fn value_of<'a>(self, prop: &Property<'a>) -> Option<&'a str> {
        let spec = self.spec();
        if !prop.name.eq_ignore_ascii_case(spec.property)
            || spec.phone_type.is_some_and(|t| !prop.has_type(t))
        {
            return None;
        }
        match spec.scheme {
            Some(scheme) => strip_prefix_ci(prop.value, scheme)?.strip_prefix(':'),
            None => Some(prop.value),
        }
    }
}

/// The contact data of a card.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Contact {
    pub family_name: String,
    pub given_name: String,
    fields: [String; Field::ALL.len()],
}

impl Index<Field> for Contact {
    type Output = String;
    fn index(&self, field: Field) -> &String {
        &self.fields[field as usize]
    }
}

impl IndexMut<Field> for Contact {
    fn index_mut(&mut self, field: Field) -> &mut String {
        &mut self.fields[field as usize]
    }
}

/// Which part of a card a line sets.
enum Slot<'a> {
    Name,
    Field(Field, &'a str),
}

fn classify<'a>(prop: &Property<'a>) -> Option<Slot<'a>> {
    if prop.name.eq_ignore_ascii_case("N") {
        return Some(Slot::Name);
    }
    Field::ALL.into_iter().find_map(|f| f.value_of(prop).map(|value| Slot::Field(f, value)))
}

/// Tracks which fields were already seen: the first property of each wins.
#[derive(Default)]
struct Seen {
    name: bool,
    fields: [bool; Field::ALL.len()],
}

impl Seen {
    fn first(&mut self, slot: &Slot<'_>) -> bool {
        let seen = match slot {
            Slot::Name => &mut self.name,
            Slot::Field(f, _) => &mut self.fields[*f as usize],
        };
        !core::mem::replace(seen, true)
    }
}

/// Unfolded lines between BEGIN and END, without VERSION.
fn content_lines(card: &str) -> impl Iterator<Item = String> {
    logical_lines(card)
        .map(unfold)
        .skip_while(|l| !l.eq_ignore_ascii_case("BEGIN:VCARD"))
        .skip(1)
        .take_while(|l| !l.eq_ignore_ascii_case("END:VCARD"))
        .filter(|l| !l.is_empty() && !l.eq_ignore_ascii_case("VERSION:4.0"))
}

impl Contact {
    pub fn parse(card: &str) -> Self {
        let mut out = Self::default();
        let mut seen = Seen::default();
        for line in content_lines(card) {
            let Some(prop) = split_property(&line) else {
                continue;
            };
            let Some(slot) = classify(&prop).filter(|s| seen.first(s)) else {
                continue;
            };
            match slot {
                Slot::Name => {
                    let mut parts = components(prop.value);
                    out.family_name = unescape(parts.next().unwrap_or_default());
                    out.given_name = unescape(parts.next().unwrap_or_default());
                }
                Slot::Field(f, value) if f.spec().text => out[f] = unescape(value),
                Slot::Field(f, value) => out[f] = value.into(),
            }
        }
        out
    }

    /// The display name, or else the name parts.
    pub fn label(&self) -> String {
        if !self[Field::DisplayName].is_empty() {
            return self[Field::DisplayName].clone();
        }
        let mut label = self.given_name.clone();
        if !label.is_empty() && !self.family_name.is_empty() {
            label.push(' ');
        }
        label.push_str(&self.family_name);
        label
    }

    /// Writes a new card. The result can exceed [`MAX_LEN`].
    pub fn to_card(&self) -> String {
        self.write("")
    }

    /// Writes this contact into `original`: only the first property of each
    /// field changes, every other line and all parameters stay.
    pub fn edit(&self, original: &str) -> String {
        self.write(original)
    }

    fn write(&self, original: &str) -> String {
        let mut w = Writer::default();
        w.line(["BEGIN:VCARD"]);
        w.line(["VERSION:4.0"]);
        let mut seen = Seen::default();
        for line in content_lines(original) {
            let slot = split_property(&line).and_then(|prop| {
                let slot = classify(&prop).filter(|s| seen.first(s))?;
                Some((slot, prop.value))
            });
            let Some((slot, value)) = slot else {
                w.line([line.as_str()]);
                continue;
            };
            let head = &line[..line.len() - value.len()];
            match slot {
                Slot::Name if self.has_name() => w.line([head, &self.name_value(value)]),
                Slot::Field(f, rest) if self.has(f) => {
                    let scheme = &value[..value.len() - rest.len()];
                    w.line([head, scheme, &self.field_value(f)]);
                }
                _ => {}
            }
        }
        if !seen.name && self.has_name() {
            w.line(["N:", &self.name_value("")]);
        }
        for f in Field::ALL {
            if seen.fields[f as usize] || !self.has(f) {
                continue;
            }
            let spec = f.spec();
            let (type_key, type_value) = spec.phone_type.map_or(("", ""), |t| (";TYPE=", t));
            let (scheme, colon) = spec.scheme.map_or(("", ""), |s| (s, ":"));
            w.line([spec.property, type_key, type_value, ":", scheme, colon, &self.field_value(f)]);
        }
        w.line(["END:VCARD"]);
        w.out
    }

    fn has_name(&self) -> bool {
        !self.family_name.is_empty() || !self.given_name.is_empty()
    }

    /// A vCard 4.0 must have an FN, so that one is always written.
    fn has(&self, field: Field) -> bool {
        field == Field::DisplayName || !self[field].is_empty()
    }

    fn field_value(&self, field: Field) -> String {
        if field == Field::DisplayName {
            escape(&self.label())
        } else if field.spec().text {
            escape(&self[field])
        } else {
            self[field].clone()
        }
    }

    /// The other name components, such as titles, stay as in `original`.
    fn name_value(&self, original: &str) -> String {
        let after_given = components(original).take(2).map(|p| p.len() + 1).sum::<usize>() - 1;
        let rest = &original[after_given..];
        let mut out = escape(&self.family_name);
        out.push(';');
        out.push_str(&escape(&self.given_name));
        out.push_str(if rest.is_empty() { ";;;" } else { rest });
        out
    }
}

/// Splits a structured value at every `;` that is not escaped.
fn components(value: &str) -> impl Iterator<Item = &str> {
    let mut escaped = false;
    value.split(move |c| {
        let separator = c == ';' && !escaped;
        escaped = c == '\\' && !escaped;
        separator
    })
}

fn unescape(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    let mut chars = value.chars();
    while let Some(c) = chars.next() {
        out.push(match c {
            '\\' => match chars.next() {
                Some('n' | 'N') => '\n',
                Some(escaped) => escaped,
                None => '\\',
            },
            c => c,
        });
    }
    out
}

fn escape(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for c in value.chars() {
        match c {
            '\\' | ',' | ';' => out.extend(['\\', c]),
            '\n' => out.push_str("\\n"),
            c => out.push(c),
        }
    }
    out
}

#[derive(Default)]
struct Writer {
    out: String,
}

impl Writer {
    /// Writes one content line, folded between characters.
    fn line<const N: usize>(&mut self, parts: [&str; N]) {
        let mut column = 0;
        for c in parts.into_iter().flat_map(str::chars) {
            if column + c.len_utf8() > FOLD_OCTETS {
                self.out.push_str("\r\n ");
                column = 1;
            }
            self.out.push(c);
            column += c.len_utf8();
        }
        self.out.push_str("\r\n");
    }
}
