//! Commands over USB. Names and answers follow cdc-badge-os where it has them.

use alloc::string::String;
use alloc::vec::Vec;

use badge_ble::proto::vcard;
use badge_core::civil::{civil_from_days, days_from_civil};
use badge_core::{agent, alarm};

use super::{App, Upload, view};
use crate::board::charger;
use crate::board::panel::Refresh;
use crate::store::key;
use crate::{boot, clock, console, radio, reply};

const DAY: i64 = 86_400;

/// Which card a pasted text becomes.
#[derive(Clone, Copy)]
pub enum CardTarget {
    Own,
    New,
    Slot(u16),
}

fn numbers<const N: usize>(text: &str, separator: char) -> Option<[u32; N]> {
    let mut parts = text.split(separator);
    let mut out = [0; N];
    for n in &mut out {
        *n = parts.next()?.trim().parse().ok()?;
    }
    parts.next().is_none().then_some(out)
}

fn hex(digits: &str, out: &mut Vec<u8>) -> Option<()> {
    let digits = digits.as_bytes();
    if !digits.len().is_multiple_of(2) {
        return None;
    }
    for pair in digits.as_chunks::<2>().0 {
        let nibble = |c: u8| char::from(c).to_digit(16);
        out.push((nibble(pair[0])? << 4 | nibble(pair[1])?) as u8);
    }
    Some(())
}

impl App {
    pub(super) async fn on_line(&mut self, line: &str) {
        if let Some(Upload::Card { .. }) = self.upload {
            return self.card_line(line).await;
        }
        let (name, args) = line.split_once(' ').unwrap_or((line, ""));
        let args = args.trim();
        match name {
            "S" => return self.schedule_part(args),
            "PING" => reply!("PONG"),
            "VERSION" => reply!("Charon {}", crate::VERSION),
            "STATUS" => self.status(),
            "BOOTLOADER" => {
                clock::save();
                reply!("OK");
                embassy_time::Timer::after_millis(100).await;
                boot::enter_download_mode()
            }
            "REBOOT" => {
                clock::save();
                boot::restart()
            }
            "CLEAN" => {
                self.refresh = Refresh::Full;
                reply!("OK");
            }
            "LOG" => {
                console::send_log().await;
                reply!("OK");
            }
            "GET_TIME" | "GET_DATE" | "SET_TIME" | "SET_DATE" => self.time_command(name, args),
            "VCARD" => self.vcard_command(args).await,
            "QR" => self.qr_command(args).await,
            "SCHEDULE" => self.schedule_command(args).await,
            "WIFI" => self.wifi_command(args).await,
            "SOURCE" => self.source_command(args).await,
            "SYNC" => match args {
                "TIME" | "SCHEDULE" => match self.start_sync(args == "SCHEDULE").await {
                    true => reply!("OK"),
                    false => reply!("ERROR: no network, or busy"),
                },
                _ => reply!("ERROR: SYNC TIME or SCHEDULE"),
            },
            "ALARM" => {
                self.alarms.tick(clock::now());
                let answer = alarm::serial::run(&mut self.alarms, line);
                console::send(&answer).await;
                self.save_alarms().await;
            }
            "PLUGIN" | "list" | "fav" | "unfav" | "alarm" | "unalarm" => {
                self.alarms.tick(clock::now());
                let schedule = self.schedule.as_ref();
                let answer = agent::run(line, schedule, &mut self.stars, &mut self.alarms);
                console::send(&answer).await;
                self.save_stars().await;
            }
            #[cfg(feature = "debug-console")]
            "KEY" => self.key_command(args).await,
            // A smartcard command in hex, as if from the USB reader.
            #[cfg(feature = "debug-console")]
            "APDU" => {
                let mut bytes = Vec::new();
                let job = hex(args, &mut bytes).map(|()| crate::card::Job::Command(bytes));
                if job.is_none_or(|job| crate::card::JOBS.try_send(job).is_err()) {
                    reply!("ERROR: bad hex, or busy");
                }
            }
            // Milliseconds, to measure how far the clock drifts.
            #[cfg(feature = "debug-console")]
            "CLOCK" => reply!("{}", clock::now_ms().unwrap_or(0)),
            #[cfg(feature = "debug-console")]
            "SLEEP" => self.sleep_command(args.parse().unwrap_or(10)).await,
            #[cfg(feature = "debug-console")]
            "SCREEN" => {
                use core::fmt::Write;
                let mut text = String::new();
                for row in self.shown.bytes().chunks(badge_ui::STRIDE) {
                    text.push_str("SCREEN ");
                    for byte in row {
                        let _ = write!(text, "{byte:02x}");
                    }
                    text.push_str("\r\n");
                }
                console::send(&text).await;
            }
            _ => reply!("ERROR: unknown command {name}"),
        }
        self.dirty = true;
    }

    fn status(&self) {
        let power = charger::power();
        let percent = self.reading.map_or(0, |r| r.percent);
        reply!("Battery {} mV, {percent} %, {:?}, USB {}", power.battery_mv, power.charge, power.usb);
        reply!("Bluetooth {}", if radio::is_on() { "on" } else { "off" });
        let talks = self.schedule.as_ref().map_or(0, |s| s.events.len());
        reply!("{talks} talks, {} stars, {} alarms", self.stars.keys().len(), self.alarms.entries().len());
        let internal = esp_alloc::HEAP.free_caps(esp_alloc::MemoryCapability::Internal.into());
        reply!("Heap {} bytes free, {internal} of them internal", esp_alloc::HEAP.free());
        reply!("Up {} s", embassy_time::Instant::now().as_secs());
    }

    fn time_command(&mut self, name: &str, args: &str) {
        let zone = self.settings.zone;
        let now = clock::now();
        let local = now.map(|now| (now + i64::from(zone.offset_at(now)), zone.to_local(now)));
        match name {
            "GET_TIME" => match local {
                Some((seconds, t)) => reply!("{:02}:{:02}:{:02}", t.hour, t.minute, seconds.rem_euclid(60)),
                None => reply!("--:--:--"),
            },
            "GET_DATE" => match local {
                Some((_, t)) => reply!("{:02}.{:02}.{:04}", t.day, t.month, t.year),
                None => reply!("--.--.----"),
            },
            "SET_TIME" => {
                let Some([h, m, s]) = numbers(args, ':').filter(|[h, m, s]| *h < 24 && *m < 60 && *s < 60)
                else {
                    return reply!("ERROR: Invalid format. Use HH:MM:SS");
                };
                let Some((_, t)) = local else {
                    return reply!("ERROR: set the date first");
                };
                let unix = zone.local_to_utc(t.year, t.month, t.day, h as u8, m as u8) + i64::from(s);
                clock::set(unix);
                reply!("OK: Time set to {h:02}:{m:02}:{s:02}");
            }
            _ => {
                if let Some([d, m, y]) = numbers(args, '.') {
                    let days = days_from_civil(y as i32, m as u8, d as u8);
                    if d > 31 || m > 12 || civil_from_days(days) != (y as i32, m as u8, d as u8) {
                        return reply!("ERROR: Invalid date");
                    }
                    // Keeps the time of day, or starts at midnight.
                    let of_day = local.map_or(0, |(seconds, _)| seconds.rem_euclid(DAY));
                    let (hour, minute) = ((of_day / 3600) as u8, (of_day / 60 % 60) as u8);
                    clock::set(zone.local_to_utc(y as i32, m as u8, d as u8, hour, minute) + of_day % 60);
                } else if let Some(unix) = args.parse().ok().filter(|t| *t > 1_500_000_000) {
                    clock::set(unix);
                } else {
                    return reply!("ERROR: Invalid format. Use DD.MM.YYYY or a Unix timestamp");
                }
                reply!("OK");
            }
        }
    }

    async fn vcard_command(&mut self, args: &str) {
        let (verb, slot) = args.split_once(' ').unwrap_or((args, ""));
        let known = |app: &Self| {
            let wanted = slot.trim().parse::<u16>().ok()?;
            app.received().iter().any(|c| c.slot == wanted).then_some(wanted)
        };
        let slot = if slot.is_empty() {
            None
        } else if let Some(slot) = known(self) {
            Some(slot)
        } else {
            return reply!("ERROR: no vCard at id {slot}");
        };
        match verb {
            "SET" | "ADD" => {
                let target = match slot {
                    _ if verb == "ADD" => CardTarget::New,
                    Some(slot) => CardTarget::Slot(slot),
                    None => CardTarget::Own,
                };
                self.upload = Some(Upload::Card { target, text: String::new() });
                reply!("Paste vCard 4.0, end with '---' on a new line (or 'ABORT' to cancel):");
            }
            "GET" => {
                let cards = self.received();
                let text = slot.map_or(self.card.as_str(), |slot| {
                    cards.iter().find(|c| c.slot == slot).map_or("", |c| c.text)
                });
                console::send(text).await;
                reply!("");
            }
            "LIST" => {
                let cards = self.received();
                if cards.is_empty() {
                    reply!("No received vCards");
                }
                for card in cards {
                    let line = alloc::format!("{:2}  {}\r\n", card.slot, view::card_name(card.text));
                    console::send(&line).await;
                }
            }
            "DELETE" => {
                let result = match slot {
                    Some(slot) => self.delete_card(slot).await,
                    None => {
                        self.card.clear();
                        self.card_changed();
                        self.store.remove(key::CARD).await
                    }
                };
                match result {
                    Ok(()) => reply!("OK: vCard deleted"),
                    Err(e) => reply!("ERROR: {e}"),
                }
            }
            _ => reply!("ERROR: VCARD SET, ADD, GET, LIST or DELETE"),
        }
    }

    async fn card_line(&mut self, line: &str) {
        let Some(Upload::Card { target, text }) = &mut self.upload else { return };
        match line {
            "ABORT" => {
                self.upload = None;
                return reply!("ABORTED");
            }
            "---" => {}
            _ if text.len() + line.len() > 2 * vcard::MAX_LEN => {
                self.upload = None;
                return reply!("ERROR: vCard too large");
            }
            _ => {
                text.push_str(line);
                return text.push_str("\r\n");
            }
        }
        let (target, text) = (*target, core::mem::take(text));
        self.upload = None;
        let result = match target {
            CardTarget::New => self.add_card(text.as_bytes()).await.map(|_| ()),
            CardTarget::Own | CardTarget::Slot(_) => match vcard::to_stored(text.as_bytes()) {
                Err(e) => Err(alloc::format!("{e}")),
                Ok(card) => {
                    let result = if let CardTarget::Slot(slot) = target {
                        self.put_card(slot, &card).await
                    } else {
                        let result = self.store.set(key::CARD, card.as_bytes()).await;
                        self.card = card;
                        self.card_changed();
                        result
                    };
                    result.map_err(|e| alloc::format!("{e}"))
                }
            },
        };
        match result {
            Ok(()) => reply!("OK: vCard saved"),
            Err(e) => reply!("ERROR: {e}"),
        }
        self.dirty = true;
    }

    /// `QR 4 label|text` puts a code behind a number key, `QR 4` removes it.
    async fn qr_command(&mut self, args: &str) {
        let (number, rest) = args.split_once(' ').unwrap_or((args, ""));
        let Some(number) = number.parse::<u16>().ok().filter(|n| (4..=9).contains(n)) else {
            return reply!("ERROR: QR 4 to 9, then label|text");
        };
        let result = if rest.is_empty() {
            self.store.remove(key::QR + number).await
        } else {
            let Some((label, text)) = rest.split_once('|') else {
                return reply!("ERROR: label|text");
            };
            let record = alloc::format!("{}\n{}", label.trim(), text.trim());
            self.store.set(key::QR + number, record.as_bytes()).await
        };
        match result {
            Ok(()) => reply!("OK"),
            Err(e) => reply!("ERROR: {e}"),
        }
    }

    /// `WIFI name|password` stores the network, `WIFI OFF` forgets it. The
    /// password is never shown again, but lies readable in the flash.
    async fn wifi_command(&mut self, args: &str) {
        let result = match args.split_once('|') {
            Some((ssid, password)) if (1..=32).contains(&ssid.len()) => {
                self.store.set(key::WIFI, alloc::format!("{ssid}\n{password}").as_bytes()).await
            }
            None if args == "OFF" => self.store.remove(key::WIFI).await,
            None if args.is_empty() => {
                return match self.network() {
                    Some((ssid, _)) => reply!("OK {ssid}"),
                    None => reply!("OK no network"),
                };
            }
            _ => return reply!("ERROR: WIFI name|password, or WIFI OFF"),
        };
        match result {
            Ok(()) => reply!("OK"),
            Err(e) => reply!("ERROR: {e}"),
        }
    }

    /// `SOURCE https://...` sets where the schedule comes from.
    async fn source_command(&mut self, args: &str) {
        if !args.is_empty() {
            if badge_net::http::Url::parse(&args.replace("{year}", "")).is_err() {
                return reply!("ERROR: only https addresses");
            }
            if let Err(e) = self.store.set(key::SOURCE, args.as_bytes()).await {
                return reply!("ERROR: {e}");
            }
        }
        reply!("OK {}", self.source());
    }

    /// `SCHEDULE BEGIN length`, lines of `S hex`, then `SCHEDULE END`.
    async fn schedule_command(&mut self, args: &str) {
        let (verb, len) = args.split_once(' ').unwrap_or((args, ""));
        match verb {
            "BEGIN" => match len.parse::<usize>() {
                Ok(len) if len <= 1 << 20 => {
                    self.upload = Some(Upload::Schedule { bytes: Vec::with_capacity(len), len });
                    reply!("OK");
                }
                _ => reply!("ERROR: SCHEDULE BEGIN and the length, up to 1 MB"),
            },
            "END" => {
                let Some(Upload::Schedule { bytes, len }) = self.upload.take() else {
                    return reply!("ERROR: no upload");
                };
                if bytes.len() != len {
                    return reply!("ERROR: {} of {len} bytes arrived", bytes.len());
                }
                match self.load_schedule(&bytes).await {
                    Ok(talks) => {
                        for (title, what) in &self.changes {
                            console::send(&alloc::format!("| {what}: {title}\r\n")).await;
                        }
                        reply!("OK {talks} talks");
                    }
                    Err(e) => reply!("ERROR: {e}"),
                }
            }
            _ => reply!("ERROR: SCHEDULE BEGIN or END"),
        }
    }

    fn schedule_part(&mut self, digits: &str) {
        let Some(Upload::Schedule { bytes, len }) = &mut self.upload else {
            return reply!("ERROR: no upload");
        };
        if bytes.len() + digits.len() / 2 > *len || hex(digits, bytes).is_none() {
            self.upload = None;
            reply!("ERROR: bad data");
        }
    }

    /// Sleeps for a while although USB is plugged in, and says how well.
    #[cfg(feature = "debug-console")]
    async fn sleep_command(&mut self, seconds: u64) {
        use charger::HIDE_USB;
        use core::sync::atomic::Ordering;
        use embassy_time::{Duration, Instant, Timer};
        self.light_until = None;
        self.light.set(0);
        radio::set_on(false);
        HIDE_USB.store(true, Ordering::Relaxed);
        charger::measure_now();
        // The CPU counts its cycles only while it is awake.
        let (start, mut before) = (Instant::now(), esp_hal::xtensa_lx::timer::get_cycle_count());
        let mut cycles = 0;
        while start.elapsed() < Duration::from_secs(seconds) {
            Timer::after_secs(10.min(seconds)).await;
            let after = esp_hal::xtensa_lx::timer::get_cycle_count();
            cycles += u64::from(after.wrapping_sub(before));
            before = after;
        }
        HIDE_USB.store(false, Ordering::Relaxed);
        charger::measure_now();
        let awake = cycles / 80_000;
        log::info!("[sleep] {} ms passed, awake for {awake} ms", start.elapsed().as_millis());
    }

    /// `KEY 5`, `KEY Y`, or `KEY 0 HOLD`, which lasts until `KEY 0 UP`.
    #[cfg(feature = "debug-console")]
    async fn key_command(&mut self, args: &str) {
        use crate::board::keypad::{Key, KeyEvent};
        let mut words = args.split_whitespace();
        let Some(key) = words.next().and_then(|w| w.chars().next()).and_then(Key::from_char) else {
            return reply!("ERROR: KEY 0 to 9, Y or N");
        };
        let events = match words.next() {
            None => [KeyEvent::Down(key), KeyEvent::Tap(key)].to_vec(),
            Some("HOLD") => [KeyEvent::Down(key), KeyEvent::Hold(key)].to_vec(),
            Some(_) => [KeyEvent::HoldEnd(key)].to_vec(),
        };
        for event in events {
            self.on_key(event).await;
        }
        reply!("OK");
    }
}
