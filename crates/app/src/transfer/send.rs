//! The offering side: listens on one local address while the "Send to phone" sheet is open and
//! hands the data file to the first client that proves it knows the secret.
//!
//! An [`Offer`] owns a listener and a thread. The thread takes one connection at a time and
//! ends the offer (closing the listener, so the address in the link goes dead) when
//!
//! - a transfer was written out in full: the secret is spent, acknowledged or not;
//! - [`Limits::max_failures`] connections did not get that far (a wrong proof, a client that
//!   said nothing, a connection that broke);
//! - [`Limits::lifetime`] passed without a complete transfer;
//! - the [`Offer`] was dropped (the sheet closed, the app quit).
//!
//! The rules of that are in [`Gate`], which knows no clock.
//!
//! The listener is bound to the address that goes into the link ([`local_address`]), not to
//! every interface, so the offer is not reachable over another network the computer is on.

use std::io::{self, Read, Write};
use std::net::{IpAddr, Ipv4Addr, Shutdown, SocketAddr, TcpListener, TcpStream, UdpSocket};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use super::link::{self, Link};
use super::wire::{self, ANSWER_LEN, CHUNK, Keys, Kind, MAC_LEN, MAGIC, NONCE_LEN, Timed};

/// How long and how often an offer lets itself be tried.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    /// The offer ends after this long without a complete transfer.
    pub lifetime: Duration,
    /// A client has this long from connecting to a valid proof.
    pub handshake: Duration,
    /// Each frame must be written, and the acknowledgement read, within this.
    pub io: Duration,
    /// Connections that end without a complete transfer before the offer ends.
    pub max_failures: u32,
}

impl Limits {
    /// The app's limits: five minutes, ten seconds to prove, 30 s per frame, five tries.
    pub const APP: Self = Self {
        lifetime: Duration::from_secs(5 * 60),
        handshake: Duration::from_secs(10),
        io: Duration::from_secs(30),
        max_failures: 5,
    };
}

/// How often the thread looks for a client, the end of the offer and the stop flag.
const POLL: Duration = Duration::from_millis(25);

/// Why an offer ended without a confirmed transfer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Ended {
    /// Nobody fetched the data within [`Limits::lifetime`].
    TimedOut,
    /// [`Limits::max_failures`] connections failed.
    TooManyAttempts,
    /// The data was sent in full, but the other device did not confirm that it arrived.
    Unconfirmed,
}

/// Where an offer stands, as its thread reports it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Progress {
    /// Listening; no transfer under way (again, after a failed one).
    Waiting,
    /// A client proved the secret; the data is on its way.
    Sending,
    /// The other device confirmed the whole file. The offer is over.
    Done,
    /// The offer is over without that.
    Ended(Ended),
}

/// When an offer is over, without a clock: the caller says how long it has been open.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Gate {
    lifetime: Duration,
    max_failures: u32,
    failures: u32,
}

impl Gate {
    /// A gate with these limits and no failure yet.
    #[must_use]
    pub const fn new(limits: &Limits) -> Self {
        Self {
            lifetime: limits.lifetime,
            max_failures: limits.max_failures,
            failures: 0,
        }
    }

    /// Whether an offer open for `open_for` has run out of time: at the lifetime, not before.
    #[must_use]
    pub fn timed_out(&self, open_for: Duration) -> bool {
        open_for >= self.lifetime
    }

    /// A connection ended without a complete transfer: whether that was one too many.
    pub const fn failed(&mut self) -> bool {
        self.failures = self.failures.saturating_add(1);
        self.failures >= self.max_failures
    }
}

/// This computer's address on the local network, if it has one a phone could reach: the
/// address its default route leaves from, when that is a private IPv4 address. Found by
/// asking the system which address it would use towards a documentation address
/// (192.0.2.1, RFC 5737); a UDP socket is "connected" for that and nothing is sent.
#[must_use]
pub fn local_address() -> Option<Ipv4Addr> {
    let socket = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)).ok()?;
    socket.connect((Ipv4Addr::new(192, 0, 2, 1), 9)).ok()?;
    match socket.local_addr().ok()?.ip() {
        IpAddr::V4(ip) if ip.is_private() => Some(ip),
        _ => None,
    }
}

/// A running offer. Dropping it ends it.
#[derive(Debug)]
pub struct Offer {
    link: Link,
    stop: Arc<AtomicBool>,
}

impl Offer {
    /// Starts offering `data` on `bind` (a port the system picks) and reports from its
    /// thread with `report`, first [`Progress::Waiting`].
    ///
    /// # Errors
    ///
    /// `bind` is not a local address, the system gives no random numbers, or the listener or
    /// its thread could not be started.
    pub fn start(
        bind: IpAddr,
        data: Vec<u8>,
        limits: Limits,
        report: impl Fn(Progress) + Send + 'static,
    ) -> io::Result<Self> {
        let secret = wire::new_secret()?;
        let listener = TcpListener::bind(SocketAddr::new(bind, 0))?;
        listener.set_nonblocking(true)?;
        let link = Link::new(listener.local_addr()?, secret)
            .ok_or_else(|| io::Error::other("not an address on a local network"))?;
        let stop = Arc::new(AtomicBool::new(false));
        let serving = Serving {
            listener,
            link: link.clone(),
            data,
            limits,
            stop: Arc::clone(&stop),
        };
        std::thread::Builder::new()
            .name("fennecpace-transfer".to_owned())
            .spawn(move || serving.run(&report))?;
        Ok(Self { link, stop })
    }

    /// The link for the QR code.
    #[must_use]
    pub const fn link(&self) -> &Link {
        &self.link
    }
}

impl Drop for Offer {
    fn drop(&mut self) {
        // The thread sees it within `POLL` (between frames while sending) and closes the
        // listener. It is not waited for: a write to a stalled client may take its timeout.
        self.stop.store(true, Ordering::Relaxed);
    }
}

struct Serving {
    listener: TcpListener,
    link: Link,
    data: Vec<u8>,
    limits: Limits,
    stop: Arc<AtomicBool>,
}

/// How one connection ended.
enum Served {
    /// The whole file was written and acknowledged.
    Confirmed,
    /// The whole file was written; no valid acknowledgement came.
    Unconfirmed,
    /// Not the whole file: no proof, a wrong one, or the connection broke.
    Failed,
    /// The offer was closed meanwhile.
    Stopped,
}

impl Serving {
    fn stopped(&self) -> bool {
        self.stop.load(Ordering::Relaxed)
    }

    fn run(self, report: &dyn Fn(Progress)) {
        report(Progress::Waiting);
        let end = self.serve_until_over(report);
        // The listener first, so that the address is dead by the time anyone hears the end.
        drop(self);
        if let Some(end) = end {
            report(end);
        }
    }

    /// Takes connections until the offer is over: how it ended, or `None` if it was closed.
    fn serve_until_over(&self, report: &dyn Fn(Progress)) -> Option<Progress> {
        let opened = Instant::now();
        let mut gate = Gate::new(&self.limits);
        loop {
            if self.stopped() {
                return None;
            }
            if gate.timed_out(opened.elapsed()) {
                return Some(Progress::Ended(Ended::TimedOut));
            }
            let served = match self.listener.accept() {
                Ok((stream, peer)) if link::allowed(peer.ip()) => {
                    let served = self.serve(&stream, report);
                    let _ = stream.shutdown(Shutdown::Both);
                    served
                }
                // A peer from outside the local networks: not served, and counted.
                Ok(_) => Served::Failed,
                Err(_) => {
                    // Nobody there yet ("would block"), or a connection that went away again.
                    std::thread::sleep(POLL);
                    continue;
                }
            };
            match served {
                Served::Confirmed => return Some(Progress::Done),
                Served::Unconfirmed => return Some(Progress::Ended(Ended::Unconfirmed)),
                Served::Stopped => return None,
                Served::Failed if gate.failed() => {
                    return Some(Progress::Ended(Ended::TooManyAttempts));
                }
                Served::Failed => report(Progress::Waiting),
            }
        }
    }

    /// One connection: greeting, proof, the file, the acknowledgement.
    fn serve(&self, stream: &TcpStream, report: &dyn Fn(Progress)) -> Served {
        if stream.set_nonblocking(false).is_err() {
            return Served::Failed;
        }
        let _ = stream.set_nodelay(true);
        let mut timed = Timed::new(stream, self.limits.handshake);
        let Some(keys) = self.handshake(&mut timed) else {
            return Served::Failed;
        };
        report(Progress::Sending);
        let Ok(total) = u64::try_from(self.data.len()) else {
            return Served::Failed;
        };
        let head = std::iter::once((Kind::Head, total.to_be_bytes().to_vec()));
        let frames = head
            .chain(self.data.chunks(CHUNK).map(|c| (Kind::Data, c.to_vec())))
            .chain(std::iter::once((Kind::End, Vec::new())));
        for (counter, (kind, plain)) in (0_u64..).zip(frames) {
            if self.stopped() {
                return Served::Stopped;
            }
            timed.extend(self.limits.io);
            if keys.write_frame(&mut timed, counter, kind, &plain).is_err() {
                return Served::Failed;
            }
        }
        // Everything is out: the secret is spent whatever comes back.
        timed.extend(self.limits.io);
        let mut ack = [0_u8; MAC_LEN];
        if timed.flush().is_ok() && timed.read_exact(&mut ack).is_ok() && keys.ack_holds(&ack) {
            Served::Confirmed
        } else {
            Served::Unconfirmed
        }
    }

    /// Greets, reads the answer and checks its proof: the session's keys, or `None` for a
    /// client that is too slow, says something else, or does not know the secret. Such a
    /// client gets no word of why.
    fn handshake(&self, timed: &mut Timed<'_>) -> Option<Keys> {
        let ours: [u8; NONCE_LEN] = wire::random().ok()?;
        let mut greeting = MAGIC.to_vec();
        greeting.extend_from_slice(&ours);
        timed.write_all(&greeting).ok()?;
        let mut answer = [0_u8; ANSWER_LEN];
        timed.read_exact(&mut answer).ok()?;
        let (magic, rest) = answer.split_at(MAGIC.len());
        let (theirs, proof) = rest.split_at(NONCE_LEN);
        if magic != MAGIC {
            return None;
        }
        let theirs: [u8; NONCE_LEN] = theirs.try_into().ok()?;
        let keys = Keys::derive(self.link.secret(), &ours, &theirs).ok()?;
        keys.proof_holds(proof).then_some(keys)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const LIMITS: Limits = Limits {
        lifetime: Duration::from_secs(300),
        handshake: Duration::from_secs(10),
        io: Duration::from_secs(30),
        max_failures: 3,
    };

    #[test]
    fn the_offer_times_out_at_its_lifetime_not_before() {
        let gate = Gate::new(&LIMITS);
        assert!(!gate.timed_out(Duration::ZERO));
        assert!(!gate.timed_out(Duration::from_secs(300) - Duration::from_nanos(1)));
        assert!(gate.timed_out(Duration::from_secs(300)));
        assert!(gate.timed_out(Duration::MAX));
    }

    #[test]
    fn the_offer_ends_with_the_last_allowed_failure() {
        let mut gate = Gate::new(&LIMITS);
        assert!(!gate.failed());
        assert!(!gate.failed());
        assert!(gate.failed(), "the third of three");
        assert!(gate.failed(), "and it stays ended");
    }

    #[test]
    fn one_allowed_failure_ends_it_at_once_and_none_allowed_too() {
        for max_failures in [0, 1] {
            let mut gate = Gate::new(&Limits {
                max_failures,
                ..LIMITS
            });
            assert!(gate.failed(), "{max_failures}");
        }
    }

    #[test]
    fn failures_do_not_wrap() {
        let mut gate = Gate::new(&Limits {
            max_failures: u32::MAX,
            ..LIMITS
        });
        gate.failures = u32::MAX - 1;
        assert!(gate.failed());
        assert!(gate.failed());
        assert_eq!(gate.failures, u32::MAX);
    }

    #[test]
    fn the_apps_limits_are_minutes_and_a_handful_of_tries() {
        assert_eq!(Limits::APP.lifetime, Duration::from_secs(300));
        assert_eq!(Limits::APP.max_failures, 5);
    }
}
