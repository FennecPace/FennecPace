//! The fetching side: connects to the address of a checked link, proves the secret, and reads
//! the data file, verifying every frame.
//!
//! [`fetch`] returns the bytes or says why not; it writes nothing and decides nothing. The
//! caller checks them as a data file ([`crate::backup::parse`]) and the user confirms the
//! import.
//!
//! What bounds it: the address was checked by [`Link`] and is checked here again; the
//! connection, each read and the whole fetch have timeouts ([`Limits`]); the announced length
//! is refused above [`Limits::max_bytes`] before any data is read, and no more than announced
//! is taken. There is nothing to follow: the protocol has no redirect.

use std::fmt;
use std::io::{self, Read, Write};
use std::net::TcpStream;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use super::link::{self, Link};
use super::wire::{self, CHUNK, FrameError, GREETING_LEN, Keys, Kind, MAGIC, NONCE_LEN, Timed};

/// How long and how much a fetch takes at most.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    /// To connect.
    pub connect: Duration,
    /// For the greeting, and for each frame.
    pub io: Duration,
    /// For the whole fetch.
    pub total: Duration,
    /// Largest file taken.
    pub max_bytes: u64,
}

impl Limits {
    /// The app's limits: 10 s to connect, 30 s per frame, 15 minutes and
    /// [`MAX_TRANSFER_BYTES`](super::MAX_TRANSFER_BYTES) in all.
    pub const APP: Self = Self {
        connect: Duration::from_secs(10),
        io: Duration::from_secs(30),
        total: Duration::from_secs(15 * 60),
        max_bytes: super::MAX_TRANSFER_BYTES,
    };
}

/// Why nothing was fetched.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FetchError {
    /// The address is not on a local network; nothing was connected.
    NotLocal,
    /// Nothing answers at the address: the offer is over, or the devices do not reach each
    /// other.
    Unreachable,
    /// Something answers, but not with this protocol.
    NotASender,
    /// The other side closed the connection after the proof: the code is not valid (any
    /// more).
    Refused,
    /// The data does not verify: changed on the way, or from a sender without the secret.
    Tampered,
    /// The connection ended before the file did.
    Truncated,
    /// The file is announced as bigger than the limit.
    TooBig,
    /// The other side was too slow.
    TimedOut,
    /// The fetch was cancelled here.
    Cancelled,
    /// This device could not set the connection up (no random numbers).
    Failed,
}

impl fmt::Display for FetchError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::NotLocal => {
                "The link does not point to a device on your local network. Nothing was fetched."
            }
            Self::Unreachable => {
                "The other device does not answer. Check that both are on the same Wi-Fi and \
                 that its \"Send to phone\" window is still open, and that its firewall lets \
                 FennecPace through. Then scan a new code."
            }
            Self::NotASender => "The device at this address is not sending FennecPace data.",
            Self::Refused => {
                "The other device refused: this code was used already or is no longer valid. \
                 Scan a new one."
            }
            Self::Tampered => {
                "The data did not arrive as it was sent, so none of it is used. Scan a new code."
            }
            Self::Truncated => "The connection ended before all data arrived. Scan a new code.",
            Self::TooBig => "The other device offers more data than this app takes (128 MB).",
            Self::TimedOut => "The other device answered too slowly. Scan a new code.",
            Self::Cancelled => "Cancelled.",
            Self::Failed => "This device could not set up a secure connection.",
        })
    }
}

impl std::error::Error for FetchError {}

/// A connection or frame error as the reason shown: a timeout, or `otherwise`.
fn reason(error: &io::Error, otherwise: FetchError) -> FetchError {
    match error.kind() {
        io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock => FetchError::TimedOut,
        _ => otherwise,
    }
}

/// Fetches the data file the device behind `link` offers. `stop`: raised from another thread,
/// it ends the fetch at the next frame.
///
/// # Errors
///
/// See [`FetchError`]. On any error nothing of what arrived is handed out.
pub fn fetch(link: &Link, limits: &Limits, stop: &AtomicBool) -> Result<Vec<u8>, FetchError> {
    let addr = link.addr();
    // `Link` only holds such addresses; this is the place that connects, so it asks again.
    if !link::allowed(addr.ip()) {
        return Err(FetchError::NotLocal);
    }
    let started = Instant::now();
    let stream =
        TcpStream::connect_timeout(&addr, limits.connect).map_err(|_| FetchError::Unreachable)?;
    let _ = stream.set_nodelay(true);
    let mut timed = Timed::new(&stream, limits.io);

    // The other side speaks first: nothing is sent to a service that is not a sender.
    let mut greeting = [0_u8; GREETING_LEN];
    timed
        .read_exact(&mut greeting)
        .map_err(|e| reason(&e, FetchError::NotASender))?;
    let (magic, theirs) = greeting.split_at(MAGIC.len());
    if magic != MAGIC {
        return Err(FetchError::NotASender);
    }
    let theirs: [u8; NONCE_LEN] = theirs.try_into().map_err(|_| FetchError::NotASender)?;
    let ours: [u8; NONCE_LEN] = wire::random().map_err(|_| FetchError::Failed)?;
    let keys = Keys::derive(link.secret(), &theirs, &ours).map_err(|_| FetchError::Failed)?;
    let mut answer = MAGIC.to_vec();
    answer.extend_from_slice(&ours);
    answer.extend_from_slice(&keys.proof());
    timed
        .write_all(&answer)
        .map_err(|e| reason(&e, FetchError::Refused))?;

    let mut frames = Frames {
        keys: &keys,
        timed,
        counter: 0,
        limits,
        started,
        stop,
    };
    // A sender that does not like the proof closes without a word: the head never comes.
    let head = frames.next(Kind::Head, 8, FetchError::Refused)?;
    let total = u64::from_be_bytes(head.try_into().map_err(|_| FetchError::Tampered)?);
    if total > limits.max_bytes {
        return Err(FetchError::TooBig);
    }
    let total = usize::try_from(total).map_err(|_| FetchError::TooBig)?;
    // Grown as the data comes, not by what was announced.
    let mut data = Vec::with_capacity(total.min(CHUNK));
    while data.len() < total {
        let most = (total - data.len()).min(CHUNK);
        let chunk = frames.next(Kind::Data, most, FetchError::Truncated)?;
        if chunk.is_empty() {
            // Authentic, but it would never end: not a stream of this protocol.
            return Err(FetchError::Tampered);
        }
        data.extend_from_slice(&chunk);
    }
    frames.next(Kind::End, 0, FetchError::Truncated)?;
    // Best effort: the file is complete and verified whether or not the sender hears it.
    let _ = frames.timed.write_all(&keys.ack());
    let _ = frames.timed.flush();
    Ok(data)
}

/// The frames of one fetch, in order.
struct Frames<'a> {
    keys: &'a Keys,
    timed: Timed<'a>,
    counter: u64,
    limits: &'a Limits,
    started: Instant,
    stop: &'a AtomicBool,
}

impl Frames<'_> {
    /// The next frame, which must be of `kind` with at most `max` bytes. `ended`: what an
    /// early end of the connection means here.
    fn next(&mut self, kind: Kind, max: usize, ended: FetchError) -> Result<Vec<u8>, FetchError> {
        if self.stop.load(Ordering::Relaxed) {
            return Err(FetchError::Cancelled);
        }
        let left = self.limits.total.saturating_sub(self.started.elapsed());
        if left.is_zero() {
            return Err(FetchError::TimedOut);
        }
        self.timed.extend(self.limits.io.min(left));
        let frame = self
            .keys
            .read_frame(&mut self.timed, self.counter, kind, max)
            .map_err(|error| match error {
                FrameError::Invalid => FetchError::Tampered,
                FrameError::Io(error) => reason(&error, ended),
            })?;
        self.counter += 1;
        Ok(frame)
    }
}
