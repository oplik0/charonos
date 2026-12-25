use crate::{Frame, HEIGHT, WIDTH};

// Bhaskara's sine approximation, in 1/256 units. Only evaluated twice per disc.
fn sin(degrees: i32) -> i32 {
    let angle = degrees.rem_euclid(360);
    let x = angle % 180;
    let product = x * (180 - x);
    let result = (1024 * product) / (40500 - product);
    if angle >= 180 { -result } else { result }
}

// Fixed-point interleaved gradient noise. Screen coordinates anchor the stipple
// across refreshes, even as the hour hand or the horizon moves.
fn noise(x: i32, y: i32) -> i32 {
    let phase = ((x * 1_125_928 + y * 97_931) & 0x00ff_ffff) >> 8;
    (((phase as u32 * 54_255) >> 18) & 255) as i32
}

impl Frame {
    /// A luminous edge with a dim far side. Light is clockwise from noon,
    /// in degrees. The centre may be off panel.
    pub fn rim(&mut self, cx: i16, cy: i16, radius: u8, light: i32) {
        self.halo(cx, cy, radius, light, 16);
    }

    pub(crate) fn halo(&mut self, cx: i16, cy: i16, radius: u8, light: i32, haze: i32) {
        let (cx, cy, r) = (i32::from(cx), i32::from(cy), i32::from(radius));
        let light = light.rem_euclid(360);
        let (lx, ly) = (sin(light), -sin(light + 90));
        let outer = r + haze;
        let inner2 = r * r - 3 * r / 5;
        let scale = 4096 / (haze - 2);
        let peak = if r > 128 { 42 } else { 26 };
        for y in (cy - outer).max(0)..=(cy + outer).min(HEIGHT as i32 - 1) {
            let dy = y - cy;
            for x in (cx - outer).max(0)..=(cx + outer).min(WIDTH as i32 - 1) {
                let dx = x - cx;
                let d2 = dx * dx + dy * dy;
                if d2 < inner2 || d2 >= outer * outer || d2 == 0 {
                    continue;
                }
                // Only the narrow visible annulus needs a distance or dot product.
                let distance = (d2 << 8).isqrt();
                let d = distance - 16 * r;
                let light = (128 + (dx * lx + dy * ly) * 8 / distance).clamp(0, 256);
                let edge = 5 + ((peak * light) >> 8);
                let lit = if d < edge {
                    true
                } else if d < edge + 5 {
                    false
                } else {
                    let brightness = 18 + ((light * (88 + ((150 * light) >> 8))) >> 8);
                    let falloff = (((haze * 16 - d) * scale) >> 8).min(256);
                    let density = (((brightness * falloff) >> 8) * falloff) >> 8;
                    noise(x, y) < density
                };
                if lit {
                    self.pixel(x, y, true);
                }
            }
        }
    }

    fn cap(
        &mut self,
        cx: i32,
        cy: i32,
        radius_squared: i32,
        rows: core::ops::RangeInclusive<i32>,
        white: bool,
    ) {
        for dy in rows {
            let dx = (radius_squared - dy * dy).isqrt();
            self.hline(cx - dx, cy + dy, 2 * dx + 1, white);
        }
    }

    pub(crate) fn disc(&mut self, cx: i32, cy: i32, r: i32, white: bool) {
        // Include pixel centres up to just under half a pixel past the edge.
        self.cap(cx, cy, r * r + r - 1, -r..=r, white);
    }

    pub(crate) fn ring(&mut self, cx: i32, cy: i32, r: i32) {
        self.disc(cx, cy, r, true);
        let hole = r - 1;
        self.cap(cx, cy, hole * hole, -hole..=hole, false);
    }

    pub(crate) fn charge(&mut self, cx: i32, cy: i32, r: i32, percent: u8) {
        let rows = ((2 * r + 1) * i32::from(percent.min(100)) + 50) / 100;
        self.cap(cx, cy, r * r, r + 1 - rows..=r, true);
    }

    pub(crate) fn battery(&mut self, x: i32, y: i32, percent: u8) {
        self.ring(x, y, 8);
        self.charge(x, y, 6, percent);
    }
}
