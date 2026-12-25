//! Everything the badge remembers without power.
//!
//! Small records live in a log-structured map that spreads wear over its
//! partition. All of them are also held in PSRAM, so reads never touch flash.
//! Schedules are too large for that and alternate between two raw slots.

use alloc::collections::BTreeMap;
use alloc::vec;
use alloc::vec::Vec;
use core::cell::RefCell;
use core::ops::Range;

use embassy_sync::blocking_mutex::Mutex;
use embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex;
use embedded_storage_async::nor_flash::{
    ErrorType, MultiwriteNorFlash, NorFlash, NorFlashError, NorFlashErrorKind, ReadNorFlash,
};
use esp_bootloader_esp_idf::partitions::{PARTITION_TABLE_MAX_LEN, read_partition_table};
use esp_hal::Blocking;
use esp_hal::flash::Flash;
use esp_hal::peripherals::FLASH;
use sequential_storage::cache::{Cache, Uncached};
use sequential_storage::map::{MapConfig, MapStorage};
use static_cell::StaticCell;

type SharedFlash = Mutex<CriticalSectionRawMutex, RefCell<Flash<'static, Blocking>>>;

const SECTOR: u32 = 4096;
/// The records use this much of their partition, to keep starting fast.
const APP_SIZE: u32 = 256 * 1024;
const CARD_SIZE: u32 = 64 * 1024;
/// Longest record. One must fit in a flash sector with its header.
const RECORD_MAX: usize = 3072;

/// Record numbers. They are part of the flash format.
pub mod key {
    pub const SETTINGS: u16 = 1;
    /// The own card as others receive it.
    pub const CARD: u16 = 2;
    /// Name and password of the network, one per line.
    pub const WIFI: u16 = 3;
    /// Address of the schedule.
    pub const SOURCE: u16 = 4;
    pub const ALARMS: u16 = 0x10;
    pub const STARS: u16 = 0x18;
    pub const FRIENDS: u16 = 0x20;
    /// Received cards.
    pub const CARDS: u16 = 0x100;
    pub const BONDS: u16 = 0x200;
    /// Paired companion phone bonds (kept apart from badge bonds).
    pub const PHONES: u16 = 0x240;
    /// Label, a line break, then the text of the code.
    pub const QR: u16 = 0x300;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    Flash,
    /// The partition table does not match this firmware.
    Partition,
    TooLong,
    Corrupt,
}

impl core::fmt::Display for Error {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        core::fmt::Debug::fmt(self, f)
    }
}

impl NorFlashError for Error {
    fn kind(&self) -> NorFlashErrorKind {
        NorFlashErrorKind::Other
    }
}

/// A partition, addressed from its start.
#[derive(Clone, Copy)]
struct Area {
    flash: &'static SharedFlash,
    offset: u32,
    len: u32,
}

impl Area {
    fn check(&self, offset: u32, len: usize) -> Result<u32, Error> {
        let end = u64::from(offset) + len as u64;
        if end > u64::from(self.len) {
            return Err(Error::Flash);
        }
        Ok(self.offset + offset)
    }
}

impl ErrorType for Area {
    type Error = Error;
}

/// The driver takes aligned words, the map and the slots deal in bytes.
const BOUNCE: usize = 64;

impl ReadNorFlash for Area {
    const READ_SIZE: usize = 4;

    async fn read(&mut self, offset: u32, bytes: &mut [u8]) -> Result<(), Error> {
        let mut at = self.check(offset, bytes.len())?;
        let mut words = [0u32; BOUNCE];
        for chunk in bytes.chunks_mut(BOUNCE * 4) {
            let words = &mut words[..chunk.len().div_ceil(4)];
            self.flash.lock(|f| f.borrow_mut().read(at, words)).map_err(|_| Error::Flash)?;
            for (to, word) in chunk.chunks_mut(4).zip(words) {
                to.copy_from_slice(&word.to_le_bytes()[..to.len()]);
            }
            at += chunk.len() as u32;
        }
        Ok(())
    }

    fn capacity(&self) -> usize {
        self.len as usize
    }
}

impl NorFlash for Area {
    const WRITE_SIZE: usize = 4;
    const ERASE_SIZE: usize = SECTOR as usize;

    async fn erase(&mut self, from: u32, to: u32) -> Result<(), Error> {
        self.check(from, (to - from) as usize)?;
        for sector in (from..to).step_by(SECTOR as usize) {
            let at = self.offset + sector;
            // SAFETY: the area holds data only, never the running program.
            self.flash
                .lock(|f| unsafe { f.borrow_mut().erase(at, at + SECTOR) })
                .map_err(|_| Error::Flash)?;
            // An erase takes up to 50 ms. Let the others run in between.
            embassy_futures::yield_now().await;
        }
        Ok(())
    }

    async fn write(&mut self, offset: u32, bytes: &[u8]) -> Result<(), Error> {
        let mut at = self.check(offset, bytes.len())?;
        let mut words = [0u32; BOUNCE];
        for chunk in bytes.chunks(BOUNCE * 4) {
            let words = &mut words[..chunk.len().div_ceil(4)];
            for (word, from) in words.iter_mut().zip(chunk.chunks(4)) {
                let mut padded = [0xFF; 4];
                padded[..from.len()].copy_from_slice(from);
                *word = u32::from_le_bytes(padded);
            }
            // SAFETY: as for `erase`.
            self.flash.lock(|f| unsafe { f.borrow_mut().write(at, words) }).map_err(|_| Error::Flash)?;
            at += chunk.len() as u32;
        }
        Ok(())
    }
}

impl MultiwriteNorFlash for Area {}

type Map = MapStorage<u16, Area, Cache<Uncached, Uncached, Uncached, u16>>;

/// Small records in a range of the map partition.
pub struct Records {
    map: Map,
    records: BTreeMap<u16, Vec<u8>>,
    buffer: Vec<u8>,
}

/// Two raw slots for schedules, used in turns.
pub struct Schedules {
    area: Area,
    slot: u32,
    sequence: u32,
}

pub struct Stores {
    pub app: Records,
    /// Of the smartcard, which the rest of the firmware has no use for.
    pub card: Records,
    pub schedules: Schedules,
}

const SLOT_MAGIC: u32 = u32::from_le_bytes(*b"CHS1");
/// Magic, sequence number and length.
const SLOT_HEADER: usize = 12;

pub async fn open(flash: FLASH<'static>) -> Result<Stores, Error> {
    static FLASH_CELL: StaticCell<SharedFlash> = StaticCell::new();
    let mut flash = Flash::new(flash, Default::default()).map_err(|_| Error::Flash)?;
    let mut table = [0; PARTITION_TABLE_MAX_LEN];
    let table = read_partition_table(&mut flash, &mut table).map_err(|_| Error::Partition)?;
    let find = |label: &str| {
        table
            .iter()
            .find(|p| p.label_as_str() == label)
            .map(|p| (p.offset(), p.len()))
            .ok_or(Error::Partition)
    };
    let (records, schedules) = (find("store")?, find("schedule")?);
    let flash = &*FLASH_CELL.init(Mutex::new(RefCell::new(flash)));
    let area = |(offset, len)| Area { flash, offset, len };
    if records.1 < APP_SIZE + CARD_SIZE {
        return Err(Error::Partition);
    }
    Ok(Stores {
        app: Records::open("app", area(records), 0..APP_SIZE).await?,
        card: Records::open("card", area(records), APP_SIZE..APP_SIZE + CARD_SIZE).await?,
        schedules: Schedules { area: area(schedules), slot: 0, sequence: 0 },
    })
}

impl Records {
    async fn open(name: &str, area: Area, range: Range<u32>) -> Result<Self, Error> {
        let mut this = Self {
            map: MapStorage::new(area, MapConfig::new(range), Cache::new_uncached()),
            records: BTreeMap::new(),
            buffer: vec![0; SECTOR as usize],
        };
        if let Err(e) = this.load().await {
            // Better an empty badge than one that does not start.
            log::error!("[store] {name} unreadable, starting empty: {e:?}");
            this.records.clear();
            this.map.erase_all().await.map_err(|_| Error::Flash)?;
        }
        log::info!("[store] {} {name} records", this.records.len());
        Ok(this)
    }

    async fn load(&mut self) -> Result<(), sequential_storage::Error<Error>> {
        let mut items = self.map.fetch_all_items(&mut self.buffer).await?;
        let mut buffer = vec![0; SECTOR as usize];
        // Items come in the order they were written, so the newest wins.
        while let Some((key, value)) = items.next::<&[u8]>(&mut buffer).await? {
            self.records.insert(key, value.to_vec());
        }
        Ok(())
    }

    pub fn get(&self, key: u16) -> Option<&[u8]> {
        self.records.get(&key).map(Vec::as_slice)
    }

    /// The records of a range of keys.
    pub fn range(&self, first: u16, count: usize) -> impl Iterator<Item = (u16, &[u8])> {
        self.records.range(first..first + count as u16).map(|(k, v)| (*k, v.as_slice()))
    }

    pub async fn set(&mut self, key: u16, value: &[u8]) -> Result<(), Error> {
        if value.len() > RECORD_MAX {
            return Err(Error::TooLong);
        }
        if self.get(key) == Some(value) {
            return Ok(());
        }
        self.map.store_item(&mut self.buffer, &key, &value).await.map_err(|_| Error::Flash)?;
        self.records.insert(key, value.to_vec());
        Ok(())
    }

    pub async fn remove(&mut self, key: u16) -> Result<(), Error> {
        if self.records.remove(&key).is_some() {
            self.map.remove_item(&mut self.buffer, &key).await.map_err(|_| Error::Flash)?;
        }
        Ok(())
    }

    /// Reads a value that [`Self::set_long`] spread over up to eight records.
    pub fn get_long(&self, first: u16) -> Vec<u8> {
        let mut out = Vec::new();
        for (_, part) in self.range(first, 8) {
            out.extend_from_slice(part);
        }
        out
    }

    /// The value needs its own check sum, in case power fails half way.
    pub async fn set_long(&mut self, first: u16, value: &[u8]) -> Result<(), Error> {
        let mut parts = value.chunks(RECORD_MAX);
        for key in first..first + 8 {
            match parts.next() {
                Some(part) => self.set(key, part).await?,
                None => self.remove(key).await?,
            }
        }
        parts.next().map_or(Ok(()), |_| Err(Error::TooLong))
    }
}

impl Schedules {
    fn slot_len(&self) -> u32 {
        self.area.len / 2
    }

    async fn slot_header(&mut self, slot: u32) -> Option<(u32, usize)> {
        let mut header = [0; SLOT_HEADER];
        self.area.read(slot * self.slot_len(), &mut header).await.ok()?;
        let [magic, sequence, len] =
            core::array::from_fn(|i| u32::from_le_bytes(header[i * 4..][..4].try_into().unwrap_or_default()));
        let fits = len as usize <= self.slot_len() as usize - SLOT_HEADER;
        (magic == SLOT_MAGIC && fits).then_some((sequence, len as usize))
    }

    /// The schedule blobs, newest first. The older one is the fallback for a
    /// write that was cut off.
    pub async fn load(&mut self) -> Vec<Vec<u8>> {
        let mut found = Vec::new();
        for slot in 0..2 {
            if let Some((sequence, len)) = self.slot_header(slot).await {
                let mut blob = vec![0; len];
                let at = slot * self.slot_len() + SLOT_HEADER as u32;
                if self.area.read(at, &mut blob).await.is_ok() {
                    found.push((sequence, slot, blob));
                }
            }
        }
        found.sort_unstable_by_key(|(sequence, ..)| core::cmp::Reverse(*sequence));
        if let Some((sequence, slot, _)) = found.first() {
            (self.sequence, self.slot) = (*sequence, *slot);
        }
        found.into_iter().map(|(.., blob)| blob).collect()
    }

    /// Replaces the older of the two schedules.
    pub async fn save(&mut self, blob: &[u8]) -> Result<(), Error> {
        let len = SLOT_HEADER + blob.len();
        if len > self.slot_len() as usize {
            return Err(Error::TooLong);
        }
        let slot = 1 - self.slot;
        let at = slot * self.slot_len();
        let end = at + (len as u32).next_multiple_of(SECTOR);
        self.area.erase(at, end).await?;
        self.area.write(at + SLOT_HEADER as u32, blob).await?;
        // The header makes the slot valid, so it comes last.
        let mut header = [0; SLOT_HEADER];
        header[..4].copy_from_slice(&SLOT_MAGIC.to_le_bytes());
        header[4..8].copy_from_slice(&(self.sequence + 1).to_le_bytes());
        header[8..].copy_from_slice(&(blob.len() as u32).to_le_bytes());
        self.area.write(at, &header).await?;
        self.slot = slot;
        self.sequence += 1;
        Ok(())
    }
}
