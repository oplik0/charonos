//! Everything the wearer sees and decides, in one task.

mod cards;
mod companion;
mod menu;
mod security;
mod serial;
mod sync;
mod talks;
mod view;

use alloc::boxed::Box;
use alloc::string::String;
use alloc::vec::Vec;

use badge_ble::Event;
use badge_core::alarm::{AlarmService, Kind};
use badge_core::battery::{Battery, Cutoff, Reading};
use badge_core::friends::book::FriendBook;
use badge_core::mine::favs::FavSet;
use badge_core::schedule::model::Schedule;
use badge_core::schedule::query::Day;
use badge_core::schedule::store as schedule_store;
use badge_core::settings::{Bluetooth, IdleScreen, Settings};
use badge_ui::Frame;
use embassy_futures::select::{Either4, select4};
use embassy_time::{Duration, Instant, Timer};

use crate::board::charger;
use crate::board::keypad::{self, Key, KeyEvent};
use crate::board::light::Light;
use crate::board::panel::{self, Refresh};
use crate::store::{Records, Schedules, key};
use crate::{card, clock, console, net, radio};

const TOAST: Duration = Duration::from_secs(3);
/// How long the end of a transfer stays on screen.
const RESULT: Duration = Duration::from_secs(8);
const CLOCK_SAVE: Duration = Duration::from_secs(600);
/// Half a period of the alarm light.
const BLINK: Duration = Duration::from_millis(400);
/// The alarm screen changes this often. Its light does the waking.
const ALARM_FLIP_S: u64 = 4;

#[derive(Clone, Copy, PartialEq)]
enum Share {
    Card,
    Stars,
}

#[derive(Clone, PartialEq)]
enum Screen {
    /// The idle face never changes the home shortcuts.
    Home(IdleScreen),
    Light,
    /// 0 is the contact, the others are the codes behind the number keys.
    Card {
        code: u8,
    },
    Peers {
        share: Share,
        selected: usize,
    },
    Received {
        selected: usize,
    },
    ReceivedCard {
        slot: u16,
    },
    Talks {
        day: usize,
        mine: bool,
        selected: usize,
    },
    Talk {
        index: usize,
    },
    Changes {
        selected: usize,
    },
    Alarms {
        selected: usize,
    },
    Settings {
        selected: usize,
    },
    Fields {
        selected: usize,
    },
    Badges {
        selected: usize,
    },
    Phone {
        selected: usize,
    },
    Security {
        selected: usize,
    },
    System {
        selected: usize,
    },
    Choice {
        of: menu::Choice,
        selected: usize,
    },
    Entry {
        of: menu::Entry,
        typed: String,
    },
}

/// What a transfer asks or shows, on top of the current screen.
enum Dialog {
    Offer,
    Code(u32),
    Running {
        sending: bool,
    },
    /// The smartcard asks, or is busy.
    Card {
        title: &'static str,
        detail: &'static str,
        asks: bool,
    },
    Ended {
        title: &'static str,
        error: Option<&'static str>,
        until: Instant,
    },
}

/// A job for the Wi-Fi radio, shown while it runs.
struct Sync {
    schedule: bool,
    doing: &'static str,
    percent: u8,
}

struct Ring {
    id: u32,
    since: Instant,
}

/// Lines or bytes that arrive over several console lines.
enum Upload {
    Card { target: serial::CardTarget, text: String },
    Schedule { bytes: Vec<u8>, len: usize },
}

pub struct App {
    store: Records,
    schedules: Schedules,
    light: Light,
    settings: Settings,
    alarms: AlarmService,
    stars: FavSet,
    friends: FriendBook,
    schedule: Option<Schedule>,
    days: Vec<Day>,
    /// Title and kind of what the last schedule update changed.
    changes: Vec<(String, &'static str)>,
    card: String,

    screen: Screen,
    back: Vec<Screen>,
    dialog: Option<Dialog>,
    /// The other badge in the current or last transfer.
    partner: String,
    help: bool,
    toast: Option<(String, Instant)>,
    ring: Option<Ring>,
    sync: Option<Sync>,
    upload: Option<Upload>,

    battery: Battery,
    reading: Option<Reading>,
    last_key: Instant,
    /// The light goes out here.
    light_until: Option<Instant>,
    clock_saved: Instant,

    shown: Box<Frame>,
    dirty: bool,
    refresh: Refresh,
}

impl App {
    pub async fn new(store: Records, mut schedules: Schedules, light: Light) -> Self {
        let settings = store.get(key::SETTINGS).map(Settings::decode).unwrap_or_default();
        let alarms =
            AlarmService::from_blob(&store.get_long(key::ALARMS), settings.zone).unwrap_or_else(|| {
                log::error!("[app] alarms unreadable");
                AlarmService::new(settings.zone)
            });
        let stars = FavSet::from_blob(&store.get_long(key::STARS)).unwrap_or_default();
        let friends = FriendBook::from_blob(&store.get_long(key::FRIENDS)).unwrap_or_default();
        let card = store.get(key::CARD).and_then(|c| core::str::from_utf8(c).ok()).unwrap_or_default().into();
        let schedule = schedules.load().await.iter().find_map(|blob| schedule_store::decode(blob).ok());

        let mut this = Self {
            store,
            schedules,
            light,
            settings,
            alarms,
            stars,
            friends,
            schedule,
            days: Vec::new(),
            changes: Vec::new(),
            card,
            screen: Screen::Home(settings.idle),
            back: Vec::new(),
            dialog: None,
            partner: String::new(),
            help: false,
            toast: None,
            ring: None,
            sync: None,
            upload: None,
            battery: Battery::default(),
            reading: None,
            last_key: Instant::now(),
            light_until: None,
            clock_saved: Instant::now(),
            shown: Box::default(),
            dirty: true,
            refresh: Refresh::Full,
        };
        this.alarms.configure(&this.settings, this.schedule.as_ref());
        this.update_days();
        this.load_bonds();
        this.load_phone_bonds();
        this.card_changed();
        this.count_cards();
        this
    }

    pub async fn run(&mut self) -> ! {
        let mut frame = Box::<Frame>::default();
        let mut qr = view::QrCache::default();
        loop {
            self.update(&mut frame, &mut qr).await;
            let deadline = self.deadline();
            let quiet = select4(
                net::NEWS.receive(),
                card::EVENTS.receive(),
                charger::CHANGED.wait(),
                Timer::at(deadline),
            );
            let input =
                select4(keypad::EVENTS.receive(), radio::NODE.event(), console::LINES.receive(), quiet);
            match input.await {
                Either4::First(event) => self.on_key(event).await,
                Either4::Second(event) => {
                    self.dirty = true;
                    self.on_transfer(event).await;
                }
                Either4::Third(line) => self.on_line(&line).await,
                Either4::Fourth(Either4::First(news)) => self.on_news(news).await,
                Either4::Fourth(Either4::Second(event)) => self.on_card(event),
                Either4::Fourth(_) => {}
            }
        }
    }

    /// Brings everything that follows from time and state up to date.
    async fn update(&mut self, frame: &mut Box<Frame>, qr: &mut view::QrCache) {
        let now = Instant::now();
        self.update_battery();
        self.update_alarm().await;

        if self.toast.as_ref().is_some_and(|(_, until)| *until <= now) {
            self.toast = None;
            self.dirty = true;
        }
        if matches!(self.dialog, Some(Dialog::Ended { until, .. }) if until <= now) {
            self.dialog = None;
            self.dirty = true;
        }
        if self.ring.is_none() && self.light_until.is_some_and(|until| until <= now) {
            self.light_until = None;
            self.light.set(0);
        }
        if self.is_idle()
            && self.sync.is_none()
            && self.screen != Screen::Home(self.settings.idle)
            && self.dialog.is_none()
        {
            self.home();
        }
        if now >= self.clock_saved + CLOCK_SAVE {
            self.clock_saved = now;
            clock::save();
        }
        self.update_radio();

        // These move without anyone pressing a key.
        self.dirty |= matches!(self.screen, Screen::Home(IdleScreen::Clock) | Screen::Peers { .. });
        self.dirty |= self.ring.is_some() || matches!(self.dialog, Some(Dialog::Running { .. }));
        if core::mem::take(&mut self.dirty) {
            self.draw(frame, qr);
            if frame.bytes() != self.shown.bytes() || self.refresh != Refresh::Partial {
                panel::show(frame.bytes(), self.refresh).await;
                core::mem::swap(frame, &mut self.shown);
                self.refresh = Refresh::Partial;
            }
        }
    }

    /// When to look again without any input.
    fn deadline(&self) -> Instant {
        let now = Instant::now();
        let mut next = self.clock_saved + CLOCK_SAVE;
        let mut at = |t: Instant| next = next.min(t);
        if let Some((_, until)) = &self.toast {
            at(*until);
        }
        match &self.dialog {
            Some(Dialog::Ended { until, .. }) => at(*until),
            Some(Dialog::Running { .. }) => at(now + Duration::from_secs(1)),
            _ => {}
        }
        if let Some(until) = self.light_until {
            at(until);
        }
        if let Some(ring) = &self.ring {
            let steps = ring.since.elapsed().as_millis() / BLINK.as_millis() + 1;
            at(ring.since + BLINK * steps as u32);
        }
        if !self.is_idle() {
            at(self.last_key + self.idle_after());
        }
        if matches!(self.screen, Screen::Peers { .. }) {
            at(now + Duration::from_secs(2));
        }
        if let Some(unix) = clock::now() {
            let mut wall = |t: i64| {
                if let Some(t) = clock::instant_of(t) {
                    at(t);
                }
            };
            if self.screen == Screen::Home(IdleScreen::Clock) {
                wall((unix.div_euclid(60) + 1) * 60);
            }
            if let Some(t) = self.alarms.next_wake(unix) {
                wall(t);
            }
        }
        next
    }

    fn idle_after(&self) -> Duration {
        Duration::from_secs(self.settings.idle_seconds.into())
    }

    fn is_idle(&self) -> bool {
        self.last_key.elapsed() >= self.idle_after()
    }

    fn home(&mut self) {
        self.back.clear();
        self.go(Screen::Home(self.settings.idle));
    }

    /// Replaces the current screen.
    fn go(&mut self, screen: Screen) {
        if matches!(screen, Screen::Peers { .. }) {
            radio::NODE.scan(cards::SCAN);
        }
        if !matches!(screen, Screen::Phone { .. }) {
            radio::NODE.set_phone_pairing(false);
        }
        self.screen = screen;
        self.help = false;
        self.dirty = true;
    }

    /// Opens a screen that NO leaves again.
    fn open(&mut self, screen: Screen) {
        let from = self.screen.clone();
        self.back.push(from);
        self.go(screen);
    }

    fn close(&mut self) {
        let screen = self.back.pop().unwrap_or(Screen::Home(self.settings.idle));
        self.go(screen);
    }

    fn say(&mut self, text: impl Into<String>) {
        self.toast = Some((text.into(), Instant::now() + TOAST));
        self.dirty = true;
    }

    /// Tells the user if something could not be stored.
    fn stored(&mut self, result: Result<(), crate::store::Error>) -> bool {
        if let Err(e) = result {
            log::error!("[store] {e}");
            self.say("Could not save");
        }
        result.is_ok()
    }

    /// Counts as a key press for the light and the idle screen.
    fn wake(&mut self) {
        self.last_key = Instant::now();
        if self.settings.light > 0 && self.low_battery() < Cutoff::Sleep {
            self.light.set(self.settings.light);
            let on_for = Duration::from_secs(self.settings.light_seconds.into());
            self.light_until = Some(self.last_key + on_for);
        }
    }

    fn low_battery(&self) -> Cutoff {
        self.reading.map_or(Cutoff::Normal, |r| r.cutoff)
    }

    fn update_battery(&mut self) {
        let power = charger::power();
        if power.battery_mv == 0 {
            return;
        }
        let old = self.reading;
        // The voltage reads high while charging, so no cut-off applies then.
        let new = self.battery.update(&[power.battery_mv]);
        self.reading =
            new.map(|r| Reading { cutoff: if power.usb { Cutoff::Normal } else { r.cutoff }, ..r });
        if old.map(|r| (r.percent, r.cutoff)) == self.reading.map(|r| (r.percent, r.cutoff)) {
            self.dirty |= self.screen == Screen::Light;
            return;
        }
        self.dirty = true;
        let state = self.low_battery();
        if state <= old.map_or(Cutoff::Normal, |r| r.cutoff) {
            return;
        }
        log::warn!("[app] battery at {} mV: {state:?}", power.battery_mv);
        match state {
            Cutoff::Normal => {}
            Cutoff::Warn => self.say("Battery low"),
            Cutoff::Sleep => {
                self.light_until = None;
                self.light.set(0);
                self.home();
            }
            Cutoff::Disconnect => {
                clock::save();
                charger::ship_mode();
            }
        }
    }

    fn update_radio(&mut self) {
        let on_card = matches!(
            self.screen,
            Screen::Home(IdleScreen::Card)
                | Screen::Card { .. }
                | Screen::Peers { .. }
                | Screen::Received { .. }
                | Screen::ReceivedCard { .. }
                | Screen::Phone { .. }
        );
        let awake = !self.is_idle() || charger::power().usb;
        let companion_active = radio::NODE.is_phone_pairing() || radio::NODE.companion_connected();
        let wanted = match self.settings.bluetooth {
            Bluetooth::Off => matches!(self.screen, Screen::Phone { .. }) || companion_active,
            Bluetooth::CardScreen => (on_card && awake) || companion_active,
            Bluetooth::Awake => awake || companion_active,
        };
        // A running transfer keeps the radio, whatever is on screen.
        let busy = matches!(self.dialog, Some(Dialog::Offer | Dialog::Code(_) | Dialog::Running { .. }))
            || companion_active;
        // Bluetooth and Wi-Fi share one radio.
        let wanted = wanted && self.sync.is_none();
        radio::set_on(((wanted && self.low_battery() < Cutoff::Sleep) || busy) && self.sync.is_none());
    }

    /// Lets the alarm service act on the time and follows its state.
    async fn update_alarm(&mut self) {
        self.alarms.tick(clock::now());
        let ringing = self.alarms.ringing().map(|a| a.id);
        if ringing != self.ring.as_ref().map(|r| r.id) {
            self.ring = ringing.map(|id| Ring { id, since: Instant::now() });
            self.dirty = true;
            self.light.set(0);
            if let Some(alarm) = self.alarms.ringing() {
                log::info!("[alarm] {} rings: {}", alarm.id, alarm.label);
            }
            self.save_alarms().await;
        }
        if let Some(ring) = &self.ring {
            let lit = (ring.since.elapsed().as_millis() / BLINK.as_millis()).is_multiple_of(2);
            let level = if lit { self.settings.blink } else { 0 };
            if self.light.level() != level {
                self.light.set(level);
            }
        }
    }

    async fn save_alarms(&mut self) {
        let blob = self.alarms.to_blob();
        let result = self.store.set_long(key::ALARMS, &blob).await;
        self.stored(result);
    }

    async fn save_settings(&mut self) {
        self.alarms.configure(&self.settings, self.schedule.as_ref());
        let result = self.store.set(key::SETTINGS, &self.settings.encode()).await;
        self.stored(result);
        self.save_alarms().await;
        self.update_days();
        self.dirty = true;
    }

    async fn on_key(&mut self, event: KeyEvent) {
        if self.ring.is_some() {
            if let KeyEvent::Down(key) = event {
                self.dirty = true;
                self.answer_alarm(key).await;
            }
            return;
        }
        self.wake();
        let key = match event {
            KeyEvent::Hold(Key::Digit(3)) | KeyEvent::HoldEnd(Key::Digit(3)) => {
                self.help = matches!(event, KeyEvent::Hold(_));
                self.dirty = true;
                return;
            }
            KeyEvent::Hold(Key::Digit(0)) if self.screen != Screen::Light => {
                charger::measure_now();
                return self.open(Screen::Light);
            }
            KeyEvent::Hold(Key::No) if self.dialog.is_none() => return self.home(),
            // Holding these has a meaning of its own, so a press alone has none.
            KeyEvent::Tap(key @ Key::Digit(0 | 3)) => key,
            KeyEvent::Down(key) if !matches!(key, Key::Digit(0 | 3)) => key,
            _ => return,
        };
        // A release following an action on key-down needs no second frame.
        self.dirty = true;
        if self.dialog.is_some() {
            return self.on_dialog_key(key);
        }
        if self.sync.is_some() {
            // It ends by itself, and stopping half way gains nothing.
            return;
        }
        match self.screen.clone() {
            Screen::Home(_) => self.on_home_key(key),
            Screen::Light => match key {
                Key::Digit(2 | 6) => self.set_light(self.settings.light + 1).await,
                Key::Digit(4 | 8) => self.set_light(self.settings.light.saturating_sub(1)).await,
                Key::Digit(0) => self.set_light((self.settings.light + 1) % 11).await,
                _ => self.close(),
            },
            Screen::Card { code } => self.on_card_key(code, key),
            Screen::Peers { share, selected } => self.on_peer_key(share, selected, key),
            Screen::Received { selected } => self.on_received_key(selected, key),
            Screen::ReceivedCard { slot } => match key {
                Key::Yes => self.choose(menu::Choice::Received(slot)),
                _ => self.close(),
            },
            Screen::Talks { day, mine, selected } => self.on_talks_key(day, mine, selected, key).await,
            Screen::Talk { index } => self.on_talk_key(index, key),
            Screen::Changes { selected } => match move_in(self.changes.len(), selected, key) {
                Some(selected) => self.go(Screen::Changes { selected }),
                None => self.close(),
            },
            Screen::Alarms { .. }
            | Screen::Settings { .. }
            | Screen::Fields { .. }
            | Screen::Badges { .. }
            | Screen::Phone { .. }
            | Screen::Security { .. }
            | Screen::System { .. }
            | Screen::Choice { .. }
            | Screen::Entry { .. } => self.on_menu_key(key).await,
        }
    }

    async fn answer_alarm(&mut self, key: Key) {
        let talk = matches!(self.alarms.ringing().map(|a| a.kind), Some(Kind::Talk(_)));
        let result = if talk || key == Key::Yes { self.alarms.stop() } else { self.alarms.snooze() };
        if let Err(e) = result {
            log::error!("[alarm] {e:?}");
        }
        if !talk && key != Key::Yes {
            self.say(alloc::format!("Again in {} min", self.settings.snooze_minutes));
        }
        self.save_alarms().await;
        self.ring = None;
        self.wake();
    }

    fn on_home_key(&mut self, key: Key) {
        let screen = match key {
            Key::Digit(1) | Key::No => return self.go(Screen::Home(IdleScreen::Name)),
            Key::Digit(2) => return self.go(Screen::Home(IdleScreen::Clock)),
            Key::Digit(3) => self.today(false),
            Key::Digit(4) | Key::Yes => Screen::Card { code: 0 },
            Key::Digit(5) => Screen::Peers { share: Share::Card, selected: 0 },
            Key::Digit(6) => Screen::Received { selected: 0 },
            Key::Digit(7) => Screen::Alarms { selected: 0 },
            Key::Digit(8) => Screen::Settings { selected: 0 },
            Key::Digit(9) => self.today(true),
            _ => return,
        };
        self.open(screen);
    }

    async fn set_light(&mut self, level: u8) {
        self.settings.light = level.min(10);
        if level == 0 {
            self.light_until = None;
            self.light.set(0);
        } else {
            self.wake();
        }
        self.save_settings().await;
    }

    async fn on_transfer(&mut self, event: Event) {
        let node = &radio::NODE;
        match event {
            Event::Prompt => {
                self.wake();
                self.partner = node.pending().map_or_else(String::new, |offer| {
                    offer.known_name().unwrap_or(&offer.offered_name).into()
                });
                self.dialog = Some(Dialog::Offer);
            }
            Event::Code(code) => {
                self.wake();
                self.dialog = Some(Dialog::Code(code));
            }
            Event::Deliver => {
                let received = node.with_payload(|offer, bytes| (offer.mime.clone(), bytes.to_vec()));
                let ok = match received {
                    Some((mime, bytes)) => self.receive(&mime, &bytes).await,
                    None => false,
                };
                node.delivered(ok);
            }
            Event::Received(result) => self.on_transfer_ended(false, result),
            Event::Sent(result) => self.on_transfer_ended(true, result),
            Event::Remember(bond, name) => self.remember(&bond, &name).await,
            Event::Forget(addr) => self.forget(addr).await,
            Event::RememberPhone(bond) => {
                self.remember_phone(&bond).await;
                self.dialog = None;
                self.say("Phone paired");
            }
            Event::ForgetPhone(identity) => self.forget_phone(identity).await,
            Event::Companion(req) => self.on_companion(req).await,
            Event::CompanionConnected(connected) => {
                if connected {
                    if matches!(self.dialog, Some(Dialog::Code(_) | Dialog::Running { .. })) {
                        self.dialog = None;
                    }
                    self.say("Phone connected");
                }
            }
        }
    }
}

/// The selection after a key that moves it, `None` for any other key.
fn move_in(len: usize, selected: usize, key: Key) -> Option<usize> {
    let last = len.saturating_sub(1);
    match key {
        Key::Digit(2) => Some(if selected == 0 { last } else { selected - 1 }),
        Key::Digit(8) => Some(if selected >= last { 0 } else { selected + 1 }),
        _ => None,
    }
}
