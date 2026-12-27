pub const WIDTH: usize = 296;
pub const HEIGHT: usize = 128;
pub const STRIDE: usize = WIDTH / 8;

/// The panel's native wire format. A set bit is white, MSB first, top to bottom.
#[derive(Clone)]
pub struct Frame([u8; STRIDE * HEIGHT]);

impl Default for Frame {
    fn default() -> Self {
        Self::new()
    }
}

impl Frame {
    pub const fn new() -> Self {
        Self([0; STRIDE * HEIGHT])
    }

    pub const fn bytes(&self) -> &[u8; STRIDE * HEIGHT] {
        &self.0
    }

    pub fn clear(&mut self, white: bool) {
        self.0.fill(if white { 0xff } else { 0 });
    }

    pub fn invert(&mut self) {
        for byte in &mut self.0 {
            *byte = !*byte;
        }
    }

    #[inline]
    pub fn pixel(&mut self, x: i32, y: i32, white: bool) {
        if (x as usize) < WIDTH && (y as usize) < HEIGHT {
            let dst = &mut self.0[y as usize * STRIDE + x as usize / 8];
            let mask = 0x80 >> (x & 7);
            if white {
                *dst |= mask;
            } else {
                *dst &= !mask;
            }
        }
    }

    pub fn hline(&mut self, x: i32, y: i32, width: i32, white: bool) {
        let end = x.saturating_add(width).min(WIDTH as i32);
        let x = x.max(0);
        if x >= end || (y as usize) >= HEIGHT {
            return;
        }
        let row = y as usize * STRIDE;
        let start = row + x as usize / 8;
        let last = row + (end as usize - 1) / 8;
        let left = 0xff >> (x & 7);
        let right = 0xff << ((-end) & 7);
        let ink = if white { 0xff } else { 0 };
        let paint = |byte: &mut u8, mask: u8| *byte = (*byte & !mask) | (ink & mask);
        if start == last {
            paint(&mut self.0[start], left & right);
        } else {
            paint(&mut self.0[start], left);
            self.0[start + 1..last].fill(ink);
            paint(&mut self.0[last], right);
        }
    }

    pub fn fill_rect(&mut self, x: i32, y: i32, width: i32, height: i32, white: bool) {
        for row in y.max(0)..y.saturating_add(height).min(HEIGHT as i32) {
            self.hline(x, row, width, white);
        }
    }

    pub fn dotted_rule(&mut self, x: i32, y: i32, width: i32, white: bool) {
        for col in (x.max(x & 1)..x.saturating_add(width).min(WIDTH as i32)).step_by(2) {
            self.pixel(col, y, white);
        }
    }

    /// Masks are tightly packed across rows so narrow glyphs cost very little flash.
    pub(crate) fn mask(&mut self, x: i32, y: i32, width: usize, height: usize, bits: &[u8], white: bool) {
        let mut i = 0;
        for row in 0..height {
            for col in 0..width {
                if bits[i / 8] & (0x80 >> (i & 7)) != 0 {
                    self.pixel(x.saturating_add(col as i32), y.saturating_add(row as i32), white);
                }
                i += 1;
            }
        }
    }
}
