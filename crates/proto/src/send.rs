//! Sending side: connect, offer, wait for consent, stream.

use crate::frame::{crc32, encode_chunk, encode_complete, encode_offer};
use crate::limits::*;
use crate::{Action, Actions, Addr, Conn, Mime, Name, Reason, Status, act};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    Connecting,
    Discovering,
    /// Encrypting with the stored key of a known badge, before the offer.
    Securing,
    /// Waiting for the other user.
    Offering,
    /// Pairing, both screens show the code.
    Encrypting,
    Streaming,
}

/// What to send to which badge.
#[derive(Clone, Copy, Debug)]
pub struct Request<'a> {
    pub own: Addr,
    pub target: Addr,
    /// A bond with the target is stored.
    pub known: bool,
    pub mime: &'a str,
    pub payload: &'a [u8],
}

struct Session {
    state: State,
    since: u64,
    target: Addr,
    connect_timeout: u32,
    known: bool,
    conn: Option<Conn>,
    mime: Mime,
    len: usize,
    crc: u32,
    sent: usize,
    complete_sent: bool,
}

pub struct Sender {
    session: Option<Session>,
    buf: [u8; MAX_PAYLOAD],
}

impl Default for Sender {
    fn default() -> Self {
        Self::new()
    }
}

impl Sender {
    pub const fn new() -> Self {
        Self { session: None, buf: [0; MAX_PAYLOAD] }
    }

    pub fn state(&self) -> Option<State> {
        self.session.as_ref().map(|s| s.state)
    }

    /// Sent and total bytes.
    pub fn progress(&self) -> Option<(usize, usize)> {
        self.session.as_ref().map(|s| (s.sent, s.len))
    }

    /// Starts a send. `false` if one already runs or the request breaks a limit.
    pub fn start(&mut self, request: Request<'_>, now: u64, out: &mut Actions) -> bool {
        let Request { own, target, known, mime, payload } = request;
        let Ok(mime) = Mime::try_from(mime) else {
            return false;
        };
        if self.session.is_some() || mime.is_empty() || payload.is_empty() || payload.len() > MAX_PAYLOAD {
            return false;
        }
        self.buf[..payload.len()].copy_from_slice(payload);
        let connect_timeout = if known { KNOWN_CONNECT_TIMEOUT } else { CONNECT_TIMEOUT };
        self.session = Some(Session {
            state: State::Connecting,
            since: now,
            target,
            connect_timeout,
            known,
            conn: None,
            mime,
            len: payload.len(),
            crc: crc32(payload),
            sent: 0,
            complete_sent: false,
        });
        act(
            out,
            Action::Connect {
                addr: target,
                timeout_ms: connect_timeout,
                // Of two badges sending to each other, one has to stay reachable.
                keep_advertising: own.is_below(&target),
            },
        );
        true
    }

    /// Whether this badge is still connecting to `peer`. An offer from it then
    /// goes first: call [`Self::yield_to_peer`].
    pub fn is_connecting_to(&self, peer: &Addr) -> bool {
        self.session.as_ref().is_some_and(|s| s.state == State::Connecting && s.target == *peer)
    }

    pub fn yield_to_peer(&mut self, out: &mut Actions) {
        self.end(Err(Reason::PeerSending), false, out);
    }

    pub fn cancel(&mut self, out: &mut Actions) {
        self.end(Err(Reason::Cancelled), true, out);
    }

    fn on(&mut self, conn: Conn) -> Option<&mut Session> {
        self.session.as_mut().filter(|s| s.conn == Some(conn))
    }

    /// The link [`Action::Connect`] asked for is up.
    pub fn on_connected(&mut self, conn: Conn, now: u64, out: &mut Actions) {
        let Some(s) = self.session.as_mut().filter(|s| s.state == State::Connecting) else {
            return;
        };
        s.conn = Some(conn);
        s.state = State::Discovering;
        s.since = now;
        act(out, Action::MarkBadgePairing(conn));
        act(out, Action::Discover(conn));
    }

    /// The link could not be opened, or it closed.
    pub fn on_disconnected(&mut self, conn: Option<Conn>, out: &mut Actions) {
        if let Some(s) = self.session.as_mut().filter(|s| s.conn == conn) {
            s.conn = None;
            // Nothing is left to cancel on the controller.
            s.state = State::Discovering;
            self.end(Err(Reason::Disconnected), false, out);
        }
    }

    /// Discovery finished; `found` tells that all three characteristics exist.
    pub fn on_discovered(&mut self, conn: Conn, found: bool, now: u64, out: &mut Actions) {
        let Some(s) = self.on(conn).filter(|s| s.state == State::Discovering) else {
            return;
        };
        if !found {
            return self.end(Err(Reason::BadFrame), false, out);
        }
        s.since = now;
        act(out, Action::EnableNotifications(conn));
        if s.known {
            s.state = State::Securing;
            act(out, Action::Secure(conn));
        } else {
            s.state = State::Offering;
            act(out, Action::WriteOffer(conn));
        }
    }

    /// The offer frame for [`Action::WriteOffer`]. `mtu` is the largest write,
    /// without the ATT header. `None` if the MIME type does not fit.
    pub fn offer<'b>(&self, buf: &'b mut [u8; MAX_FRAME], mtu: usize, name: &str) -> Option<&'b [u8]> {
        let s = self.session.as_ref()?;
        encode_offer(buf, mtu, s.len, &s.mime, name)
    }

    /// A write failed, or the offer did not fit.
    pub fn on_write_failed(&mut self, conn: Conn, reason: Reason, out: &mut Actions) {
        if self.on(conn).is_some() {
            self.end(Err(reason), false, out);
        }
    }

    pub fn on_encrypted(&mut self, conn: Conn, ok: bool, now: u64, out: &mut Actions) {
        let Some(s) = self.on(conn) else {
            return;
        };
        match (s.state, ok) {
            (State::Securing, true) => {
                s.state = State::Offering;
                s.since = now;
                act(out, Action::WriteOffer(conn));
            }
            (State::Encrypting, true) => {
                s.state = State::Streaming;
                s.since = now;
            }
            // Some stacks use a stored key as soon as the link is up.
            (State::Discovering | State::Securing, false) if s.known => {
                act(out, Action::Forget(s.target));
                self.end(Err(Reason::PairFailed), false, out);
            }
            (State::Encrypting, false) => self.end(Err(Reason::PairFailed), false, out),
            _ => {}
        }
    }

    /// A Status notification arrived. `peer_name` is the name to store when it
    /// completes the transfer.
    pub fn on_status(&mut self, conn: Conn, status: Status, peer_name: &str, now: u64, out: &mut Actions) {
        let Some(s) = self.on(conn) else {
            return;
        };
        match (status, s.state) {
            (Status::Accept, State::Offering) => {
                s.since = now;
                if s.known {
                    s.state = State::Streaming;
                } else {
                    s.state = State::Encrypting;
                    act(out, Action::Secure(conn));
                }
            }
            (Status::Queued, State::Offering) => s.since = now,
            (Status::Done, State::Streaming) if s.complete_sent => {
                let name = Name::try_from(peer_name).unwrap_or_default();
                act(out, Action::Remember(s.target, name));
                self.end(Ok(()), false, out);
            }
            (Status::Decline(reason) | Status::Error(reason), _) => self.end(Err(reason), false, out),
            (Status::Busy, _) => self.end(Err(Reason::Busy), false, out),
            _ => {}
        }
    }

    /// The next Data frame to write, while streaming. Call [`Self::on_written`]
    /// once the stack took it; without that the same frame comes again.
    pub fn next_frame<'b>(&self, buf: &'b mut [u8; MAX_FRAME], mtu: usize) -> Option<(Conn, &'b [u8])> {
        let s = self.session.as_ref().filter(|s| s.state == State::Streaming && !s.complete_sent)?;
        let frame = if s.sent < s.len {
            encode_chunk(buf, mtu, &self.buf[s.sent..s.len])
        } else {
            encode_complete(buf, s.crc)
        };
        Some((s.conn?, frame))
    }

    pub fn on_written(&mut self, frame_len: usize, now: u64) {
        let Some(s) = self.session.as_mut().filter(|s| s.state == State::Streaming) else {
            return;
        };
        s.since = now;
        if s.sent < s.len {
            s.sent += frame_len - crate::frame::CHUNK_HEADER;
        } else {
            s.complete_sent = true;
        }
    }

    pub fn tick(&mut self, now: u64, out: &mut Actions) {
        let Some(s) = &self.session else {
            return;
        };
        let limit = match s.state {
            State::Connecting => u64::from(s.connect_timeout),
            State::Discovering => DISCOVERY_TIMEOUT,
            State::Securing => SECURE_TIMEOUT,
            State::Offering => QUEUE_WAIT_TIMEOUT,
            State::Encrypting => ENCRYPT_TIMEOUT,
            State::Streaming => TRANSFER_IDLE_TIMEOUT,
        };
        if now - s.since > limit {
            if s.state == State::Securing {
                act(out, Action::Forget(s.target));
            }
            self.end(Err(Reason::Timeout), true, out);
        }
    }

    /// Ends the send. `abort` tells the peer, if its service is known.
    fn end(&mut self, result: Result<(), Reason>, abort: bool, out: &mut Actions) {
        let Some(s) = self.session.take() else {
            return;
        };
        match s.conn {
            Some(conn) => {
                if abort && s.state != State::Discovering {
                    act(out, Action::WriteAbort(conn));
                }
                act(out, Action::Disconnect(conn));
            }
            None if s.state == State::Connecting => act(out, Action::CancelConnect),
            None => {}
        }
        act(out, Action::SendEnded(result));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The stack reports a stored key the other badge lost before discovery
    /// could finish. Without forgetting it, every later send would fail too.
    #[test]
    fn a_lost_key_is_forgotten() {
        let own = Addr { bytes: [1; 6], random: false };
        let target = Addr { bytes: [2; 6], random: false };
        for known in [true, false] {
            let (mut tx, mut out) = (Sender::new(), Actions::new());
            let request = Request { own, target, known, mime: "text/vcard", payload: b"x" };
            assert!(tx.start(request, 0, &mut out));
            tx.on_connected(7, 1, &mut out);
            out.clear();
            tx.on_encrypted(7, false, 2, &mut out);
            tx.on_disconnected(Some(7), &mut out);
            let forgot = out.iter().any(|a| matches!(a, Action::Forget(t) if *t == target));
            assert_eq!(forgot, known);
            let reason = if known { Reason::PairFailed } else { Reason::Disconnected };
            let ends: std::vec::Vec<_> = out.iter().filter(|a| matches!(a, Action::SendEnded(_))).collect();
            assert!(matches!(ends[..], [Action::SendEnded(Err(r))] if *r == reason), "{ends:?}");
        }
    }
}
