//! Receiving side: offer queue, consent, reassembly and abuse limits.

use crate::frame::{Control, Data, Offer, crc32, parse_control, parse_data};
use crate::limits::*;
use crate::{Action, Actions, Addr, Conn, Mime, Name, Reason, Status, act};

/// The link an event came from.
#[derive(Clone, Debug)]
pub struct Link {
    pub conn: Conn,
    pub addr: Addr,
    /// Stored name, if the link is encrypted with the key of a known badge.
    pub known: Option<Name>,
}

/// Which offers to put before the user, decided from type and size alone.
pub trait Accept {
    fn check(&self, mime: &str, len: usize) -> Result<(), Reason>;
}

impl<F: Fn(&str, usize) -> Result<(), Reason>> Accept for F {
    fn check(&self, mime: &str, len: usize) -> Result<(), Reason> {
        self(mime, len)
    }
}

/// An offer the user is asked about or that is being received.
#[derive(Clone, Debug)]
pub struct Incoming {
    link: Link,
    pub mime: Mime,
    /// Name the sender gave itself, unverified.
    pub offered_name: Name,
    pub total_len: usize,
    since: u64,
}

impl Incoming {
    /// The stored name of a known badge.
    pub fn known_name(&self) -> Option<&str> {
        let stored = self.link.known.as_deref()?;
        // A bond stored without a name takes the one of this offer.
        Some(match (stored, self.offered_name.as_str()) {
            ("", "") => "?",
            ("", offered) => offered,
            (stored, _) => stored,
        })
    }

    pub fn conn(&self) -> Conn {
        self.link.conn
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum State {
    Consent,
    Encrypt,
    Receiving,
    Delivering,
    Done,
}

struct Session {
    offer: Incoming,
    state: State,
    /// Cleared once the link is gone, so a reused handle is never touched.
    conn: Option<Conn>,
    started: u64,
    state_since: u64,
    received: usize,
    last_progress: usize,
}

struct Quiet {
    addr: Addr,
    declines: u8,
    since: u64,
}

impl Quiet {
    fn remaining(&self, now: u64) -> u64 {
        (self.since + (QUIET_PERIOD << (self.declines - 1))).saturating_sub(now)
    }
}

struct Rate {
    conn: Conn,
    since: u64,
    offers: u8,
}

pub struct Receiver {
    session: Option<Session>,
    queue: heapless::Vec<Incoming, OFFER_QUEUE_DEPTH>,
    quiet: heapless::Vec<Quiet, QUIET_TABLE_SIZE>,
    rate: heapless::Vec<Rate, RATE_TABLE_SIZE>,
    prompt_window: u64,
    prompts: u8,
    buf: [u8; MAX_PAYLOAD],
}

impl Default for Receiver {
    fn default() -> Self {
        Self::new()
    }
}

impl Receiver {
    pub const fn new() -> Self {
        Self {
            session: None,
            queue: heapless::Vec::new(),
            quiet: heapless::Vec::new(),
            rate: heapless::Vec::new(),
            prompt_window: 0,
            prompts: 0,
            buf: [0; MAX_PAYLOAD],
        }
    }

    pub fn is_busy(&self) -> bool {
        self.session.is_some()
    }

    /// Drops every link, for a radio that was switched off. The limits against
    /// unwanted prompts stay.
    pub fn reset(&mut self) {
        self.session = None;
        self.queue.clear();
        self.rate.clear();
    }

    /// The offer waiting for [`Self::respond`].
    pub fn pending(&self) -> Option<&Incoming> {
        self.session_in(State::Consent).map(|s| &s.offer)
    }

    /// Received and total bytes of the running transfer.
    pub fn progress(&self) -> Option<(usize, usize)> {
        self.session_in(State::Receiving).map(|s| (s.received, s.offer.total_len))
    }

    /// The verified payload, between [`Action::Deliver`] and [`Self::delivered`].
    pub fn payload(&self) -> Option<(&Incoming, &[u8])> {
        self.session_in(State::Delivering).map(|s| (&s.offer, &self.buf[..s.offer.total_len]))
    }

    /// Whether the user accepted an offer on this link and it now pairs. A
    /// pairing on any other link is unasked for.
    pub fn awaits_pairing(&self, conn: Conn) -> bool {
        self.session_in(State::Encrypt).is_some_and(|s| s.conn == Some(conn))
    }

    /// Whether the link carries an active or queued offer. Any other link that
    /// is still unencrypted 40 s after it connected should be dropped.
    pub fn uses(&self, conn: Conn) -> bool {
        self.session.as_ref().is_some_and(|s| s.conn == Some(conn))
            || self.queue.iter().any(|o| o.conn() == conn)
    }

    fn session_in(&self, state: State) -> Option<&Session> {
        self.session.as_ref().filter(|s| s.state == state)
    }

    fn active_on(&mut self, conn: Conn) -> Option<&mut Session> {
        self.session.as_mut().filter(|s| s.conn == Some(conn))
    }

    /// A write to the Control characteristic.
    pub fn on_control(
        &mut self,
        link: &Link,
        data: &[u8],
        accept: &impl Accept,
        now: u64,
        out: &mut Actions,
    ) {
        match parse_control(data) {
            Ok(None) => {}
            Ok(Some(Control::Abort)) => {
                if self.active_on(link.conn).is_some_and(|s| s.state != State::Done) {
                    self.fail(Reason::Disconnected, out);
                }
            }
            Ok(Some(Control::Offer(offer))) => {
                let verdict = accept
                    .check(offer.mime, offer.total_len)
                    .map_err(Status::Decline)
                    .and_then(|()| self.enqueue(link, &offer, now));
                match verdict {
                    Ok(()) if self.is_busy() => act(out, Action::Notify(link.conn, Status::Queued)),
                    Ok(()) => {}
                    Err(status) => act(out, Action::Notify(link.conn, status)),
                }
            }
            Err(reason) => act(out, Action::Notify(link.conn, Status::Decline(reason))),
        }
    }

    fn enqueue(&mut self, link: &Link, offer: &Offer<'_>, now: u64) -> Result<(), Status> {
        if !self.rate_ok(link.conn, now) {
            return Err(Status::Busy);
        }
        self.queue
            .push(Incoming {
                link: link.clone(),
                mime: Mime::try_from(offer.mime).unwrap_or_default(),
                offered_name: Name::try_from(offer.name).unwrap_or_default(),
                total_len: offer.total_len,
                since: now,
            })
            .map_err(|_| Status::Busy)
    }

    /// A write to the Data characteristic. The driver must only accept it over
    /// an encrypted link.
    pub fn on_data(&mut self, conn: Conn, data: &[u8], now: u64, out: &mut Actions) {
        let Some(s) = self.session.as_mut().filter(|s| s.conn == Some(conn) && s.state == State::Receiving)
        else {
            return;
        };
        let total = s.offer.total_len;
        match parse_data(data) {
            Ok(None) => {}
            Ok(Some(Data::Chunk(bytes))) => {
                if bytes.len() > total - s.received {
                    return self.fail(Reason::BadFrame, out);
                }
                self.buf[s.received..s.received + bytes.len()].copy_from_slice(bytes);
                s.received += bytes.len();
                s.state_since = now;
                if s.received - s.last_progress >= PROGRESS_STEP || s.received == total {
                    s.last_progress = s.received;
                    act(out, Action::Notify(conn, Status::Progress(s.received as u32)));
                }
            }
            Ok(Some(Data::Complete { crc })) => {
                if s.received != total || crc32(&self.buf[..total]) != crc {
                    return self.fail(Reason::CrcMismatch, out);
                }
                s.state = State::Delivering;
                s.state_since = now;
                act(out, Action::Deliver);
            }
            Err(reason) => self.fail(reason, out),
        }
    }

    /// The user answered the prompt.
    pub fn respond(&mut self, accept: bool, now: u64, out: &mut Actions) {
        let Some(s) = self.session.as_mut().filter(|s| s.state == State::Consent) else {
            return;
        };
        let conn = s.offer.conn();
        if accept {
            act(out, Action::Notify(conn, Status::Accept));
            s.state_since = now;
            // A known badge is encrypted already, so no pairing follows.
            s.state = if s.offer.link.known.is_some() { State::Receiving } else { State::Encrypt };
        } else {
            let addr = s.offer.link.addr;
            self.session = None;
            self.extend_quiet(addr, now);
            act(out, Action::Notify(conn, Status::Decline(Reason::UserDeclined)));
            act(out, Action::Disconnect(conn));
        }
    }

    /// Encryption of a link came up or failed.
    pub fn on_encrypted(&mut self, conn: Conn, ok: bool, now: u64, out: &mut Actions) {
        let Some(s) = self.active_on(conn).filter(|s| s.state == State::Encrypt) else {
            return;
        };
        if ok {
            s.state = State::Receiving;
            s.state_since = now;
        } else {
            self.fail(Reason::PairFailed, out);
        }
    }

    pub fn on_disconnected(&mut self, conn: Conn, out: &mut Actions) {
        self.queue.retain(|o| o.conn() != conn);
        self.rate.retain(|r| r.conn != conn);
        let Some(s) = self.active_on(conn) else {
            return;
        };
        s.conn = None;
        match s.state {
            State::Done => self.session = None,
            // The payload is complete, only the sender can no longer be told.
            State::Delivering => {}
            _ => self.fail(Reason::Disconnected, out),
        }
    }

    /// The payload was stored, or refused.
    pub fn delivered(&mut self, ok: bool, now: u64, out: &mut Actions) {
        let Some(s) = self.session.as_mut().filter(|s| s.state == State::Delivering) else {
            return;
        };
        if !ok {
            return self.fail(Reason::BadFrame, out);
        }
        if let Some(conn) = s.conn {
            act(out, Action::Notify(conn, Status::Done));
        }
        act(out, Action::Remember(s.offer.link.addr, s.offer.offered_name.clone()));
        act(out, Action::ReceiveEnded(Ok(())));
        s.state = State::Done;
        s.state_since = now;
        if s.conn.is_none() {
            self.session = None;
        }
    }

    /// Advances timeouts and the offer queue.
    pub fn tick(&mut self, now: u64, out: &mut Actions) {
        let Some(s) = &self.session else {
            return self.promote(now, out);
        };
        let in_state = now - s.state_since;
        if s.state == State::Done {
            if in_state > DONE_GRACE {
                if let Some(conn) = s.conn {
                    act(out, Action::Disconnect(conn));
                }
                self.session = None;
            }
            return;
        }
        let limit = match s.state {
            State::Consent => CONSENT_TIMEOUT,
            State::Encrypt => ENCRYPT_TIMEOUT,
            _ => TRANSFER_IDLE_TIMEOUT,
        };
        if in_state > limit {
            if s.state == State::Consent {
                let addr = s.offer.link.addr;
                self.extend_quiet(addr, now);
            }
            self.fail(Reason::Timeout, out);
        } else if now - s.started > SESSION_TIMEOUT {
            self.fail(Reason::Timeout, out);
        }
    }

    fn promote(&mut self, now: u64, out: &mut Actions) {
        if self.queue.is_empty() {
            return;
        }
        let offer = self.queue.remove(0);
        let conn = offer.conn();
        if now - offer.since > QUEUE_WAIT_TIMEOUT {
            return act(out, Action::Notify(conn, Status::Error(Reason::Timeout)));
        }
        if self.quiet.iter().any(|q| q.addr == offer.link.addr && q.remaining(now) > 0) {
            return act(out, Action::Notify(conn, Status::Decline(Reason::UserDeclined)));
        }
        if !self.take_prompt(now) {
            return act(out, Action::Notify(conn, Status::Busy));
        }
        act(out, Action::MarkBadgePairing(conn));
        act(out, Action::Prompt);
        self.session = Some(Session {
            offer,
            state: State::Consent,
            conn: Some(conn),
            started: now,
            state_since: now,
            received: 0,
            last_progress: 0,
        });
    }

    fn fail(&mut self, reason: Reason, out: &mut Actions) {
        let Some(s) = self.session.take() else {
            return;
        };
        if let Some(conn) = s.conn {
            // A sender that withdrew its offer expects no answer.
            if s.state != State::Consent || reason != Reason::Disconnected {
                act(out, Action::Notify(conn, Status::Error(reason)));
            }
            act(out, Action::Disconnect(conn));
        }
        act(out, Action::ReceiveEnded(Err(reason)));
    }

    /// Prompts are limited over all peers, because addresses can rotate.
    fn take_prompt(&mut self, now: u64) -> bool {
        if now - self.prompt_window > PROMPT_WINDOW {
            self.prompt_window = now;
            self.prompts = 0;
        }
        let ok = self.prompts < MAX_PROMPTS_PER_WINDOW;
        self.prompts += u8::from(ok);
        ok
    }

    fn extend_quiet(&mut self, addr: Addr, now: u64) {
        if let Some(q) = self.quiet.iter_mut().find(|q| q.addr == addr) {
            q.declines = (q.declines + 1).min(QUIET_MAX_DOUBLINGS + 1);
            q.since = now;
            return;
        }
        if self.quiet.is_full() {
            let soonest = (0..self.quiet.len()).min_by_key(|i| self.quiet[*i].remaining(now));
            self.quiet.swap_remove(soonest.unwrap_or(0));
        }
        let _ = self.quiet.push(Quiet { addr, declines: 1, since: now });
    }

    /// Best effort: with a full table only the prompt limit applies.
    fn rate_ok(&mut self, conn: Conn, now: u64) -> bool {
        let Some(r) = self.rate.iter_mut().find(|r| r.conn == conn) else {
            let _ = self.rate.push(Rate { conn, since: now, offers: 1 });
            return true;
        };
        if now - r.since > OFFER_WINDOW {
            r.since = now;
            r.offers = 0;
        }
        let ok = r.offers < MAX_OFFERS_PER_WINDOW;
        r.offers += u8::from(ok);
        ok
    }
}
