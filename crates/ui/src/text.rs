use crate::Frame;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Align {
    Left,
    Center,
    Right,
}

/// The strikes include their own hinted advances, bearings and kerning pairs.
pub struct Font {
    records: &'static [[u8; 11]],
    data: &'static [u8],
}

// tools/fontgen writes big-endian scalar, bitmap offset, left, top, width,
// height, advance and kerning offset. Never reinterpret unaligned flash as u16.
#[derive(Clone, Copy)]
struct Glyph {
    record: &'static [u8; 11],
    data: &'static [u8],
}

impl Glyph {
    fn advance(self) -> i32 {
        i32::from(self.record[8])
    }

    fn kern(self, next: char) -> i32 {
        let offset = u16::from_be_bytes([self.record[9], self.record[10]]) as usize;
        let count = self.data[offset] as usize;
        let pairs = self.data[offset + 1..][..3 * count].as_chunks::<3>().0;
        pairs
            .binary_search_by_key(&(next as u32), |p| u16::from_be_bytes([p[0], p[1]]) as u32)
            .map_or(0, |i| pairs[i][2] as i8 as i32)
    }

    fn paint(self, frame: &mut Frame, x: i32, baseline: i32, white: bool) {
        let [_, _, hi, lo, left, top, w, h, ..] = *self.record;
        let offset = u16::from_be_bytes([hi, lo]) as usize;
        frame.mask(
            x.saturating_add(left as i8 as i32),
            baseline.saturating_sub(top as i8 as i32),
            w as usize,
            h as usize,
            &self.data[offset..],
            white,
        );
    }
}

impl Font {
    pub const REGULAR_14: Self = Self::new(include_bytes!("../assets/regular-14.bin"));
    pub const REGULAR_15: Self = Self::new(include_bytes!("../assets/regular-15.bin"));
    pub const REGULAR_16: Self = Self::new(include_bytes!("../assets/regular-16.bin"));
    pub const REGULAR_18: Self = Self::new(include_bytes!("../assets/regular-18.bin"));
    pub const SEMIBOLD_16: Self = Self::new(include_bytes!("../assets/semibold-16.bin"));
    pub const NOEUL_22: Self = Self::new(include_bytes!("../assets/noeul-22.bin"));
    pub const NOEUL_26: Self = Self::new(include_bytes!("../assets/noeul-26.bin"));
    pub const NOEUL_30: Self = Self::new(include_bytes!("../assets/noeul-30.bin"));
    pub const NOEUL_36: Self = Self::new(include_bytes!("../assets/noeul-36.bin"));

    const fn new(bytes: &'static [u8]) -> Self {
        let count = u16::from_be_bytes([bytes[0], bytes[1]]) as usize;
        let (_, payload) = bytes.split_at(2);
        let (records, data) = payload.split_at(count * 11);
        Self { records: records.as_chunks().0, data }
    }

    fn glyph(&self, c: char) -> Glyph {
        let index = if (' '..='~').contains(&c) {
            c as usize - 31
        } else {
            self.records
                .binary_search_by_key(&(c as u32), |r| u16::from_be_bytes([r[0], r[1]]) as u32)
                .unwrap_or(0)
        };
        Glyph { record: &self.records[index], data: self.data }
    }

    fn run(&self, text: &str) -> impl Iterator<Item = (usize, Glyph, i32)> {
        let mut previous: Option<Glyph> = None;
        let mut pen = 0i32;
        text.char_indices().take_while(|&(_, c)| c != '\n' && c != '\r').map(move |(offset, c)| {
            let x = pen.saturating_add(previous.map_or(0, |glyph| glyph.kern(c)));
            let glyph = self.glyph(c);
            pen = x.saturating_add(glyph.advance());
            previous = Some(glyph);
            (offset + c.len_utf8(), glyph, x)
        })
    }

    /// Stop at the first overflow, even if a remote name is megabytes long.
    fn prefix<'a>(&self, text: &'a str, width: i32) -> (&'a str, i32) {
        let mut end = 0;
        let mut used = 0;
        for (next, glyph, x) in self.run(text) {
            let advance = x.saturating_add(glyph.advance());
            if advance > width {
                break;
            }
            end = next;
            used = advance;
        }
        (&text[..end], used)
    }

    /// First-line advance in pixels, including kerning.
    pub fn measure(&self, text: &str) -> i32 {
        self.prefix(text, i32::MAX).1
    }

    pub(crate) fn bounded_width(&self, text: &str, width: i32) -> i32 {
        let (head, used) = self.prefix(text, width);
        if head.len() == text.len() { used } else { width }
    }

    pub(crate) fn fits(&self, text: &str, width: i32) -> bool {
        self.prefix(text, width).0.len() == text.len()
    }

    /// Place the first baseline in a column, left-aligned in white by default.
    pub fn at(&self, x: i32, baseline: i32, width: i32) -> Text<'_> {
        Text { font: self, x, baseline, width, align: Align::Left, white: true }
    }
}

pub struct Text<'a> {
    font: &'a Font,
    x: i32,
    baseline: i32,
    width: i32,
    align: Align,
    white: bool,
}

impl Text<'_> {
    pub fn align(mut self, align: Align) -> Self {
        self.align = align;
        self
    }

    pub fn ink(mut self, white: bool) -> Self {
        self.white = white;
        self
    }

    fn paint(&self, frame: &mut Frame, text: &str, used: i32, ellipsis: Option<Glyph>) {
        let slack = self.width - used - ellipsis.map_or(0, Glyph::advance);
        let left = self.x.saturating_add(match self.align {
            Align::Left => 0,
            Align::Center => slack / 2 + slack % 2,
            Align::Right => slack,
        });
        for (_, glyph, x) in self.font.run(text) {
            glyph.paint(frame, left.saturating_add(x), self.baseline, self.white);
        }
        if let Some(glyph) = ellipsis {
            glyph.paint(frame, left.saturating_add(used), self.baseline, self.white);
        }
    }

    /// Ellipsize a single line without ever cutting a UTF-8 scalar.
    pub fn draw(&self, frame: &mut Frame, text: &str) {
        let (head, used) = self.font.prefix(text, self.width);
        if head.len() == text.len() {
            self.paint(frame, head, used, None);
        } else {
            let dots = self.font.glyph('…');
            if dots.advance() <= self.width {
                let (head, _) = self.font.prefix(head, self.width - dots.advance());
                let head = head.trim_end();
                self.paint(frame, head, self.font.measure(head), Some(dots));
            }
        }
    }

    /// Prefer a word boundary. Split overlong words only when a whole line
    /// would otherwise be empty. The last line advertises any hidden text.
    pub fn wrap(mut self, frame: &mut Frame, mut text: &str, lines: usize, step: i32) -> usize {
        for line in 0..lines {
            if text.is_empty() {
                return line;
            }
            if line + 1 == lines {
                self.draw(frame, text);
                return lines;
            }
            let (mut head, _) = self.font.prefix(text, self.width);
            let mut rest = &text[head.len()..];
            if let Some(next) = rest.strip_prefix("\r\n").or_else(|| rest.strip_prefix(['\n', '\r'])) {
                rest = next;
            } else if !rest.is_empty() {
                if head.is_empty() {
                    return line;
                }
                if !rest.starts_with(char::is_whitespace)
                    && let Some(boundary) = head.rfind(char::is_whitespace)
                {
                    head = &head[..boundary];
                    rest = &text[boundary..];
                }
                rest = rest.trim_start_matches(|c: char| c.is_whitespace() && c != '\n' && c != '\r');
            }
            head = head.trim_end();
            self.paint(frame, head, self.font.measure(head), None);
            self.baseline = self.baseline.saturating_add(step);
            text = rest;
        }
        lines
    }
}
