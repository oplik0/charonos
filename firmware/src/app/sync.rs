//! Time and schedule over Wi-Fi, only when asked for.

use alloc::string::String;
use core::sync::atomic::Ordering;

use badge_core::schedule::store as schedule_store;
use embassy_time::Timer;

use super::{App, Sync};
use crate::net::{Job, News};
use crate::store::key;
use crate::{net, radio};

const SOURCE: &str = "https://api.events.ccc.de/congress/{year}/ical/events/";

impl App {
    /// Name and password of the stored network.
    pub(super) fn network(&self) -> Option<(String, String)> {
        let (ssid, password) = core::str::from_utf8(self.store.get(key::WIFI)?).ok()?.split_once('\n')?;
        Some((ssid.into(), password.into()))
    }

    pub(super) fn source(&self) -> &str {
        self.store.get(key::SOURCE).and_then(|s| core::str::from_utf8(s).ok()).unwrap_or(SOURCE)
    }

    /// Returns whether a sync started.
    pub(super) async fn start_sync(&mut self, schedule: bool) -> bool {
        let Some((ssid, password)) = self.network() else { return false };
        if self.sync.is_some() || self.dialog.is_some() {
            return false;
        }
        self.sync = Some(Sync { schedule, doing: "Joining", percent: 0 });
        self.dirty = true;
        self.update_radio();
        while radio::LOADED.load(Ordering::Relaxed) {
            Timer::after_millis(5).await;
        }
        let schedule = schedule.then(|| self.source().into());
        net::start(Job { ssid, password, schedule });
        true
    }

    pub(super) async fn on_news(&mut self, news: News) {
        let Some(sync) = &mut self.sync else { return };
        match news {
            News::Joined => sync.doing = "Asking for the time",
            News::Time => sync.doing = "Loading",
            News::Loading(size, total) => {
                let percent = total.map_or(0, |total| (size * 100 / total.max(1)).min(100) as u8);
                // Each step costs a screen refresh.
                if percent < sync.percent + 10 {
                    return;
                }
                sync.percent = percent;
            }
            News::Schedule(schedule) => {
                let result = self.load_schedule(&schedule_store::encode(&schedule)).await;
                match result {
                    Ok(talks) => self.say(alloc::format!("{talks} talks")),
                    Err(e) => self.say(e),
                }
            }
            News::Done(result) => {
                let time_only = !sync.schedule;
                self.sync = None;
                self.wake();
                match result {
                    Ok(()) if time_only => self.say("The time is set"),
                    Ok(()) => {}
                    Err(e) => self.say(e),
                }
            }
        }
        self.dirty = true;
    }
}
