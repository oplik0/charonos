//! Persistent preferences. Cleaning the panel, forgetting bonds, power and
//! bootloader are actions, not preferences. No secrets live in this record.

use crate::bytes::{Reader, TRAILER_LEN, seal, unseal};
use crate::consts::{DEFAULT_TRAVEL_MIN, TRAVEL_MAX_MIN};
use crate::tz::Zone;
use alloc::vec::Vec;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum Bluetooth {
    Off = 0,
    CardScreen = 1,
    Awake = 2,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum IdleScreen {
    Name = 0,
    Clock = 1,
    Card = 2,
}

/// One bit per badge-proto vCard Field in wire order. DisplayName is
/// mandatory; separate masks keep the public QR shorter than the BLE card.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CardFields(pub u16);

impl CardFields {
    pub const NAME: u16 = 1;
    pub const EMAIL: u16 = 1 << 3;
    pub const URL: u16 = 1 << 7;
    pub const ALL: Self = Self((1 << 14) - 1);
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Settings {
    /// Zero is off, 1..=10 are the PWM levels.
    pub light: u8,
    pub light_seconds: u16,
    pub bluetooth: Bluetooth,
    pub lead_minutes: u16,
    pub snooze_minutes: u8,
    pub blink: u8,
    pub zone: Zone,
    pub use_24h: bool,
    pub idle: IdleScreen,
    pub idle_seconds: u16,
    pub black_ground: bool,
    pub qr_fields: CardFields,
    pub bluetooth_fields: CardFields,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            light: 2,
            light_seconds: 10,
            bluetooth: Bluetooth::CardScreen,
            lead_minutes: DEFAULT_TRAVEL_MIN,
            snooze_minutes: 5,
            blink: 10,
            zone: Zone::Warsaw,
            use_24h: true,
            idle: IdleScreen::Name,
            idle_seconds: 60,
            black_ground: true,
            qr_fields: CardFields(CardFields::NAME | CardFields::URL | CardFields::EMAIL),
            bluetooth_fields: CardFields::ALL,
        }
    }
}

const VERSION: u8 = 1;
const SIZE: usize = 20;

impl Settings {
    /// New versions append fields after the fixed prefix and before the checksum.
    pub fn encode(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(SIZE + TRAILER_LEN);
        out.extend_from_slice(b"CS");
        out.extend_from_slice(&[VERSION, self.light]);
        out.extend_from_slice(&self.light_seconds.to_le_bytes());
        out.push(self.bluetooth as u8);
        out.extend_from_slice(&self.lead_minutes.to_le_bytes());
        let flags = u8::from(self.use_24h) | (u8::from(self.black_ground) << 2);
        out.extend_from_slice(&[self.snooze_minutes, self.blink, self.zone.encode(), flags, self.idle as u8]);
        out.extend_from_slice(&self.idle_seconds.to_le_bytes());
        out.extend_from_slice(&self.qr_fields.0.to_le_bytes());
        out.extend_from_slice(&self.bluetooth_fields.0.to_le_bytes());
        seal(out)
    }

    pub fn decode(blob: &[u8]) -> Self {
        Self::read(blob).unwrap_or_default()
    }

    pub fn try_decode(blob: &[u8]) -> Option<Self> {
        Self::read(blob)
    }

    fn read(blob: &[u8]) -> Option<Self> {
        let mut r = Reader(unseal(blob)?);
        if r.take(2)? != b"CS" || r.u8()? < VERSION {
            return None;
        }
        let light = r.u8()?;
        let light_seconds = r.u16()?;
        let bluetooth = match r.u8()? {
            0 => Bluetooth::Off,
            1 => Bluetooth::CardScreen,
            2 => Bluetooth::Awake,
            _ => return None,
        };
        let lead_minutes = r.u16()?;
        let snooze_minutes = r.u8()?;
        let blink = r.u8()?;
        let zone = Zone::decode(r.u8()?)?;
        let flags = r.u8()?;
        let idle = match r.u8()? {
            0 => IdleScreen::Name,
            1 => IdleScreen::Clock,
            2 => IdleScreen::Card,
            _ => return None,
        };
        let idle_seconds = r.u16()?;
        let qr_fields = CardFields(r.u16()?);
        let bluetooth_fields = CardFields(r.u16()?);
        if light > 10
            || !(1..=10).contains(&blink)
            || snooze_minutes == 0
            || lead_minutes > TRAVEL_MAX_MIN
            || qr_fields.0 & bluetooth_fields.0 & CardFields::NAME == 0
        {
            return None;
        }
        Some(Self {
            light,
            light_seconds,
            bluetooth,
            lead_minutes,
            snooze_minutes,
            blink,
            zone,
            use_24h: flags & 1 != 0,
            black_ground: flags & 4 != 0,
            idle,
            idle_seconds,
            qr_fields,
            bluetooth_fields,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preserves_known_fields_and_defaults_on_damage() {
        let settings = Settings {
            light: 0,
            light_seconds: 311,
            bluetooth: Bluetooth::Awake,
            lead_minutes: 15,
            snooze_minutes: 7,
            blink: 4,
            zone: Zone::London,
            use_24h: false,
            idle: IdleScreen::Clock,
            idle_seconds: 600,
            black_ground: false,
            qr_fields: CardFields(CardFields::NAME),
            bluetooth_fields: CardFields(CardFields::NAME | CardFields::EMAIL),
        };
        let mut blob = settings.encode();
        assert_eq!(Settings::decode(&blob), settings);
        for end in 0..blob.len() {
            assert_eq!(Settings::decode(&blob[..end]), Settings::default());
        }
        blob[3] ^= 1;
        assert_eq!(Settings::decode(&blob), Settings::default());
        let mut prefix = unseal(&settings.encode()).unwrap().to_vec();
        prefix[2] += 1;
        prefix.extend_from_slice(b"new field");
        assert_eq!(Settings::decode(&seal(prefix)), settings);
    }
}
