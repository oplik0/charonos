//! Feed quiet voltage samples taken with the radio and light off. Charging
//! raises terminal voltage, so the UI should show charging separately.

// Approximate mV vs remaining capacity, read from the 25 °C, 0.2 C curve
// in Honcell HCP603650NZC 1200 mAh, p. 8 (lightest load published).
// https://www.honcell.com/Public/Uploads/uploadfile/files/20240704/DATASHEETHCP603650NZC3.7V1200mAhPACK2024.pdf
const CURVE: &[(u16, u16)] = &[
    (3000, 0),
    (3400, 2),
    (3550, 5),
    (3620, 10),
    (3680, 20),
    (3710, 30),
    (3730, 40),
    (3760, 50),
    (3810, 60),
    (3880, 70),
    (3940, 80),
    (4040, 90),
    (4100, 95),
    (4160, 100),
];

/// Linear interpolation, with only one rounding step to the nearest 5%.
pub fn percent(mv: u16) -> u8 {
    if mv <= CURVE[0].0 {
        return 0;
    }
    for &[(lo, p), (hi, q)] in CURVE.array_windows() {
        if mv <= hi {
            let width = hi - lo;
            let level = p * width + (mv - lo) * (q - p);
            return ((level + 5 * width / 2) / (5 * width) * 5) as u8;
        }
    }
    100
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Cutoff {
    #[default]
    Normal,
    Warn,
    Sleep,
    Disconnect,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Reading {
    pub mv: u16,
    pub percent: u8,
    pub cutoff: Cutoff,
}

#[derive(Debug, Default)]
pub struct Battery {
    cutoff: Cutoff,
}

impl Battery {
    /// A blank sample batch is not evidence of a flat battery. Recovery
    /// needs two BQ25895 ADC steps above each threshold.
    pub fn update(&mut self, samples: &[u16]) -> Option<Reading> {
        if samples.is_empty() {
            return None;
        }
        let n = samples.len() as u64;
        let sum: u64 = samples.iter().map(|&v| u64::from(v)).sum();
        let mv = ((sum + n / 2) / n) as u16;
        let below = |limit: u16, state| mv < limit + if self.cutoff >= state { 40 } else { 0 };
        self.cutoff = if below(3340, Cutoff::Disconnect) {
            Cutoff::Disconnect
        } else if below(3450, Cutoff::Sleep) {
            Cutoff::Sleep
        } else if below(3550, Cutoff::Warn) {
            Cutoff::Warn
        } else {
            Cutoff::Normal
        };
        Some(Reading { mv, percent: percent(mv), cutoff: self.cutoff })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn estimates_round_once_after_averaging() {
        let mut battery = Battery::default();
        assert_eq!(battery.update(&[]), None);
        let reading = battery.update(&[3720, 3760, 3800]).unwrap();
        assert_eq!((reading.mv, reading.percent), (3760, 50));
        assert_eq!(percent(3772), 50);
        assert_eq!(percent(3773), 55);
        assert_eq!((percent(2900), percent(4200)), (0, 100));
    }

    #[test]
    fn falling_thresholds_and_staged_recovery() {
        use Cutoff::*;
        let mut battery = Battery::default();
        for (mv, state) in [
            (3550, Normal),
            (3549, Warn),
            (3560, Warn),
            (3450, Warn),
            (3449, Sleep),
            (3460, Sleep),
            (3340, Sleep),
            (3339, Disconnect),
            (3360, Disconnect),
            (3380, Sleep),
            (3490, Warn),
            (3590, Normal),
            (3300, Disconnect),
            (4000, Normal),
        ] {
            assert_eq!(battery.update(&[mv]).unwrap().cutoff, state, "{mv}");
        }
    }
}
