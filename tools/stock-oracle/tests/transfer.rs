//! Transfers between badge-proto and the real stock state machine.

use badge_proto::limits::MAX_FRAME;
use badge_proto::recv::{Link, Receiver};
use badge_proto::send::{Request, Sender};
use badge_proto::{Action, Actions, Addr, Reason, Status, frame, vcard};
use stock_oracle::{Event, SendOutcome, StockBadge};

const CONN: u16 = 1;
const OWN: Addr = Addr { bytes: [0x11; 6], random: false };
const STOCK: Addr = Addr { bytes: [0x77; 6], random: false };

fn accept(mime: &str, len: usize) -> Result<(), Reason> {
    match mime {
        vcard::MIME if len <= vcard::MAX_LEN => Ok(()),
        vcard::MIME => Err(Reason::Refused),
        _ => Err(Reason::NoHandler),
    }
}

/// A link between this implementation and the stock badge.
struct World {
    stock: StockBadge,
    rx: Box<Receiver>,
    tx: Box<Sender>,
    now: u64,
    mtu: u16,
    known: bool,
    linked: bool,
    encrypted: bool,
    /// How our user answers, or no answer at all.
    our_answer: Option<bool>,
    stock_answer: Option<bool>,
    pairing_works: bool,
    received: Option<Vec<u8>>,
    log: Vec<Action>,
    stock_log: Vec<Event>,
}

impl World {
    fn new(known: bool, mtu: u16) -> Self {
        Self::with_start(known, mtu, true)
    }

    fn with_start(known: bool, mtu: u16, stock_delivers: bool) -> Self {
        // The firmware keeps its abuse tables over tests, so time and peer move on.
        use std::sync::atomic::{AtomicU64, Ordering};
        static EPOCH: AtomicU64 = AtomicU64::new(1);
        let epoch = EPOCH.fetch_add(1, Ordering::Relaxed);
        let mut peer = OWN.bytes;
        peer[..2].copy_from_slice(&(epoch as u16).to_le_bytes());
        let mut stock = StockBadge::new(peer, known, stock_delivers);
        let now = epoch * 3_000_000;
        stock.tick(now);
        Self {
            stock,
            rx: Box::default(),
            tx: Box::default(),
            now,
            mtu,
            known,
            linked: false,
            encrypted: false,
            our_answer: Some(true),
            stock_answer: Some(true),
            pairing_works: true,
            received: None,
            log: vec![],
            stock_log: vec![],
        }
    }

    fn link(&self) -> Link {
        Link {
            conn: CONN,
            addr: STOCK,
            known: (self.known && self.encrypted).then(|| "Stock".try_into().unwrap()),
        }
    }

    fn connect(&mut self, stock_is_central: bool) {
        self.linked = true;
        self.encrypted = false;
        self.stock.connected(CONN, stock_is_central, self.mtu);
    }

    fn drop_link(&mut self) {
        if std::mem::take(&mut self.linked) {
            self.stock.disconnected(CONN);
            let mut out = Actions::new();
            self.rx.on_disconnected(CONN, &mut out);
            self.tx.on_disconnected(Some(CONN), &mut out);
            self.perform(out);
        }
    }

    fn encrypt(&mut self) {
        self.encrypted = self.pairing_works;
        self.stock.encrypted(CONN, self.encrypted);
        let mut out = Actions::new();
        self.rx.on_encrypted(CONN, self.encrypted, self.now, &mut out);
        self.tx.on_encrypted(CONN, self.encrypted, self.now, &mut out);
        self.perform(out);
    }

    fn perform(&mut self, actions: Actions) {
        for action in actions {
            self.log.push(action.clone());
            let mut out = Actions::new();
            let mut buf = [0; MAX_FRAME];
            match action {
                Action::Notify(c, status) if self.linked => self.stock.notified(c, &status.encode()),
                Action::Prompt => {
                    if let Some(answer) = self.our_answer {
                        self.rx.respond(answer, self.now, &mut out);
                    }
                }
                Action::Deliver => {
                    let (_, payload) = self.rx.payload().unwrap();
                    self.received = Some(payload.to_vec());
                    self.rx.delivered(true, self.now, &mut out);
                }
                Action::Connect { .. } => {
                    self.connect(false);
                    self.tx.on_connected(CONN, self.now, &mut out);
                }
                Action::Discover(c) => self.tx.on_discovered(c, true, self.now, &mut out),
                Action::Secure(_) => self.encrypt(),
                Action::WriteOffer(c) => {
                    let frame = self.tx.offer(&mut buf, self.mtu.into(), "Charon").unwrap();
                    assert!(frame.len() <= self.mtu.into());
                    self.stock.control_written(c, frame);
                }
                Action::WriteAbort(c) => self.stock.control_written(c, &frame::ABORT),
                Action::Disconnect(_) => self.drop_link(),
                _ => {}
            }
            self.perform(out);
        }
    }

    fn step(&mut self) {
        self.now += 10;
        self.stock.tick(self.now);
        while let Some(event) = self.stock.event() {
            let mut out = Actions::new();
            match &event {
                Event::Connect => self.connect(true),
                Event::Discover(c) => self.stock.discovered(*c),
                Event::Secure(_) => self.encrypt(),
                Event::WriteControl(_, f) => {
                    let link = self.link();
                    self.rx.on_control(&link, f, &accept, self.now, &mut out);
                }
                Event::WriteData(c, f) => {
                    assert!(self.encrypted, "stock sent data in the clear");
                    self.rx.on_data(*c, f, self.now, &mut out);
                }
                Event::Notify(c, f) => {
                    let status = Status::parse(f).unwrap();
                    self.tx.on_status(*c, status, "Stock", self.now, &mut out);
                }
                Event::Disconnect(_) => self.drop_link(),
                _ => {}
            }
            self.stock_log.push(event);
            self.perform(out);
        }
        if self.stock.consent_pending()
            && let Some(answer) = self.stock_answer
        {
            self.stock.respond(answer);
        }
        let mut out = Actions::new();
        self.rx.tick(self.now, &mut out);
        self.tx.tick(self.now, &mut out);
        self.perform(out);
        let mut buf = [0; MAX_FRAME];
        if let Some((c, frame)) = self.tx.next_frame(&mut buf, self.mtu.into()) {
            let len = frame.len();
            self.stock.data_written(c, frame);
            self.tx.on_written(len, self.now);
        }
    }

    fn run(&mut self, ms: u64) {
        for _ in 0..ms / 10 {
            self.step();
        }
    }

    fn send(&mut self, payload: &[u8]) {
        let mut out = Actions::new();
        let request = Request { own: OWN, target: STOCK, known: self.known, mime: vcard::MIME, payload };
        assert!(self.tx.start(request, self.now, &mut out));
        self.perform(out);
    }

    fn send_result(&self) -> Option<Result<(), Reason>> {
        self.log.iter().find_map(|a| match a {
            Action::SendEnded(r) => Some(*r),
            _ => None,
        })
    }

    fn receive_result(&self) -> Option<Result<(), Reason>> {
        self.log.iter().find_map(|a| match a {
            Action::ReceiveEnded(r) => Some(*r),
            _ => None,
        })
    }
}

fn card(len: usize) -> Vec<u8> {
    let head = "BEGIN:VCARD\r\nVERSION:4.0\r\nFN:Zażółć\r\nNOTE:";
    let tail = "\r\nEND:VCARD\r\n";
    format!("{head}{}{tail}", "x".repeat(len - head.len() - tail.len())).into_bytes()
}

#[test]
fn stock_sends_to_us() {
    for (known, mtu, len) in [(false, 20, 100), (false, 244, 768), (true, 244, 768), (true, 512, 90)] {
        let mut w = World::new(known, mtu);
        let card = card(len);
        assert!(w.stock.send(&card));
        w.run(3_000);
        assert_eq!(w.stock.send_outcome(), SendOutcome::Done, "known={known} mtu={mtu}");
        assert_eq!(w.received.as_deref(), Some(&card[..]));
        assert_eq!(w.receive_result(), Some(Ok(())));
        assert!(w.stock_log.contains(&Event::Commit));
        let name = w.log.iter().find_map(|a| match a {
            Action::Remember(STOCK, name) => Some(name.as_str()),
            _ => None,
        });
        // The smallest MTU leaves two bytes after the MIME type.
        assert_eq!(name.map(|n| &n[..2]), Some("Ba"));
        assert_eq!(name.map(str::len) == Some(2), mtu == 20, "{name:?}");
        assert!(!w.linked);
    }
}

#[test]
fn we_send_to_stock() {
    for (known, mtu, len) in [(false, 20, 100), (false, 244, 768), (true, 244, 768), (true, 512, 90)] {
        let mut w = World::new(known, mtu);
        let card = card(len);
        w.send(&card);
        w.run(3_000);
        assert_eq!(w.send_result(), Some(Ok(())), "known={known} mtu={mtu}");
        assert_eq!(w.stock.delivered(), card);
        assert!(w.stock_log.contains(&Event::Commit));
        assert!(!w.linked);
    }
}

#[test]
fn a_decline_reaches_the_sender_and_starts_a_quiet_period() {
    let mut w = World::new(false, 244);
    w.stock_answer = Some(false);
    w.send(&card(90));
    w.run(500);
    assert_eq!(w.send_result(), Some(Err(Reason::UserDeclined)));
    drop(w);

    let mut w = World::new(false, 244);
    w.our_answer = Some(false);
    let declined = SendOutcome::Failed(Reason::UserDeclined as u8);
    let prompts = |w: &World| w.log.iter().filter(|a| **a == Action::Prompt).count();
    // Quiet for 20 s, then for 40 s after the second decline.
    for (wait, prompted) in [(0, 1), (10_000, 1), (11_000, 2), (30_000, 2), (11_000, 3)] {
        w.run(wait);
        assert!(w.stock.send(&card(90)));
        w.run(500);
        assert_eq!(w.stock.send_outcome(), declined);
        assert_eq!(prompts(&w), prompted, "after another {wait} ms");
    }
}

#[test]
fn an_unanswered_prompt_times_out_on_both_sides() {
    let mut w = World::new(false, 244);
    w.stock_answer = None;
    w.send(&card(90));
    w.run(31_000);
    assert_eq!(w.send_result(), Some(Err(Reason::Timeout)));
    drop(w);

    let mut w = World::new(false, 244);
    w.our_answer = None;
    assert!(w.stock.send(&card(90)));
    w.run(31_000);
    assert_eq!(w.stock.send_outcome(), SendOutcome::Failed(Reason::Timeout as u8));
    assert!(w.rx.pending().is_none());
}

#[test]
fn a_failed_pairing_ends_the_transfer() {
    let mut w = World::new(false, 244);
    w.pairing_works = false;
    w.send(&card(90));
    w.run(500);
    assert_eq!(w.send_result(), Some(Err(Reason::PairFailed)));
    drop(w);

    let mut w = World::new(false, 244);
    w.pairing_works = false;
    assert!(w.stock.send(&card(90)));
    w.run(500);
    assert_eq!(w.receive_result(), Some(Err(Reason::PairFailed)));
}

#[test]
fn a_stale_key_is_forgotten() {
    let mut w = World::new(true, 244);
    w.pairing_works = false;
    w.send(&card(90));
    w.run(500);
    assert_eq!(w.send_result(), Some(Err(Reason::PairFailed)));
    assert!(w.log.contains(&Action::Forget(STOCK)));
    assert!(w.received.is_none() && w.stock.delivered().is_empty());
}

#[test]
fn a_cancelled_send_withdraws_the_prompt() {
    let mut w = World::new(false, 244);
    w.stock_answer = None;
    w.send(&card(90));
    w.run(500);
    assert!(w.stock.consent_pending());
    let mut out = Actions::new();
    w.tx.cancel(&mut out);
    w.perform(out);
    w.run(50);
    assert!(!w.stock.consent_pending());
    drop(w);

    let mut w = World::new(false, 244);
    w.our_answer = None;
    assert!(w.stock.send(&card(90)));
    w.run(500);
    assert!(w.rx.pending().is_some());
    w.stock.cancel_send();
    w.run(50);
    assert!(w.rx.pending().is_none());
    assert_eq!(w.receive_result(), Some(Err(Reason::Disconnected)));
}

#[test]
fn a_card_the_store_refuses_is_reported() {
    let mut w = World::with_start(false, 244, false);
    w.send(&card(90));
    w.run(1_000);
    assert_eq!(w.send_result(), Some(Err(Reason::BadFrame)));
    drop(w);

    let mut w = World::new(false, 244);
    w.send(&card(769));
    w.run(1_000);
    assert_eq!(w.send_result(), Some(Err(Reason::Refused)));
}

#[test]
fn a_lost_link_ends_both_sides() {
    let mut w = World::new(false, 20);
    w.send(&card(768));
    w.run(100);
    assert!(w.tx.progress().is_some_and(|(sent, len)| 0 < sent && sent < len));
    w.drop_link();
    assert_eq!(w.send_result(), Some(Err(Reason::Disconnected)));
    w.run(50);
    assert!(w.stock.delivered().is_empty());
}

/// Splitmix64, so that a failing seed can be replayed.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }
}

/// Feeds the same damaged frames to both receivers and compares every answer.
#[test]
fn both_receivers_judge_damaged_frames_alike() {
    for seed in 0..400 {
        let mut rng = Rng(seed);
        let mut w = World::new(false, 244);
        w.connect(false);
        let payload = card(90 + rng.below(300));
        let mut frames: Vec<(bool, Vec<u8>)> = vec![];
        let mut buf = [0; MAX_FRAME];
        let mime = ["text/vcard", "text/vcard", "text/vcard", "text/plain"][rng.below(4)];
        let total = [payload.len(), payload.len(), payload.len(), 0, 769, 4096, 4097][rng.below(7)];
        frames.push((false, frame::encode_offer(&mut buf, 244, total, mime, "Żółw").unwrap().to_vec()));
        for chunk in payload.chunks(1 + rng.below(200)) {
            frames.push((true, frame::encode_chunk(&mut buf, 244, chunk).to_vec()));
        }
        frames.push((true, frame::encode_complete(&mut buf, frame::crc32(&payload)).to_vec()));
        for _ in 0..rng.below(3) {
            let at = rng.below(frames.len());
            match rng.below(4) {
                0 => drop(frames.remove(at)),
                1 => frames.insert(at, frames[at].clone()),
                2 => {
                    let f = &mut frames[at].1;
                    let len = rng.below(f.len() + 1);
                    f.truncate(len);
                }
                _ => {
                    let f = &mut frames[at].1;
                    // Mostly hit the header, where the rules are.
                    let span = if rng.below(2) == 0 { f.len().min(8) } else { f.len() };
                    let i = rng.below(span.max(1));
                    if let Some(byte) = f.get_mut(i) {
                        *byte ^= 1 << rng.below(8);
                    }
                }
            }
            if frames.is_empty() {
                break;
            }
        }

        let mut ours: Vec<Vec<u8>> = vec![];
        let mut stock: Vec<Vec<u8>> = vec![];
        let mut ours_payload = None;
        let link = Link { conn: CONN, addr: STOCK, known: None };
        let mut linked = (true, true);
        let settle = |w: &mut World,
                      linked: &mut (bool, bool),
                      ours: &mut Vec<_>,
                      stock: &mut Vec<_>,
                      got: &mut Option<Vec<u8>>,
                      mut out: Actions| {
            for _ in 0..4 {
                w.now += 10;
                w.stock.tick(w.now);
                if w.stock.consent_pending() {
                    w.stock.respond(true);
                    w.stock.encrypted(CONN, true);
                }
                w.rx.tick(w.now, &mut out);
                for action in std::mem::take(&mut out) {
                    match action {
                        Action::Notify(_, s) => ours.push(s.encode().to_vec()),
                        Action::Prompt => {
                            w.rx.respond(true, w.now, &mut out);
                            w.rx.on_encrypted(CONN, true, w.now, &mut out);
                        }
                        Action::Deliver => {
                            *got = Some(w.rx.payload().unwrap().1.to_vec());
                            w.rx.delivered(true, w.now, &mut out);
                        }
                        Action::Disconnect(_) => linked.0 = false,
                        _ => {}
                    }
                }
                while let Some(event) = w.stock.event() {
                    match event {
                        Event::Notify(_, f) => stock.push(f),
                        Event::Disconnect(_) => linked.1 = false,
                        _ => {}
                    }
                }
            }
        };
        for (data, f) in &frames {
            let mut out = Actions::new();
            if *data {
                w.stock.data_written(CONN, f);
                w.rx.on_data(CONN, f, w.now, &mut out);
            } else {
                w.stock.control_written(CONN, f);
                w.rx.on_control(&link, f, &accept, w.now, &mut out);
            }
            settle(&mut w, &mut linked, &mut ours, &mut stock, &mut ours_payload, out);
            assert_eq!(linked.0, linked.1, "seed {seed}: only one side dropped the link");
            if !linked.0 {
                break;
            }
        }
        assert_eq!(ours, stock, "seed {seed}");
        assert_eq!(ours_payload.unwrap_or_default(), w.stock.delivered(), "seed {seed}");
    }
}
