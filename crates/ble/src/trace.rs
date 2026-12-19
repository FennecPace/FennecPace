//! An always-on trace of what happens on the Bluetooth links, kept in memory.
//!
//! A connection that fails on one machine often cannot be repeated on another, so the trace
//! alone has to say what was tried, in which order, how long each step took and what the
//! platform answered. The session log does that for the FTMS
//! session, but only once a link is set up and only when recording is switched on. This trace
//! starts earlier and is never off: scan, connect, MTU, service discovery, every read, write
//! and subscription with its result, the first notification of each characteristic, and what
//! ended a link.
//!
//! It is a ring of the last [`CAPACITY`] lines for the whole process; older lines are dropped
//! and counted. [`set_enabled`] switches it: off, nothing is kept and what was kept is
//! dropped. The app ties it to its "Session log" switch; a program that never calls it traces. Lines are plain text. Nothing here reaches the model or the belt controller,
//! and no call can fail or block for longer than a short lock.
//!
//! Privacy: callers do not put a Bluetooth address or a device id into a line, but a
//! platform's error text may hold one. Whoever writes the trace to a file passes it through
//! the address scrubber first.

use std::collections::VecDeque;
use std::fmt::Write as _;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock, PoisonError};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

/// Lines kept.
pub const CAPACITY: usize = 4000;

/// Longest line kept, in bytes; a longer one is cut at a character boundary.
pub const MAX_LINE: usize = 400;

/// One line of the trace.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    /// Position in the trace since the process started, from 1. Never reused.
    pub seq: u64,
    /// Milliseconds since the trace's first line.
    pub t_ms: u64,
    /// What happened.
    pub text: String,
}

#[derive(Debug)]
struct Ring {
    entries: VecDeque<Entry>,
    next_seq: u64,
    dropped: u64,
    capacity: usize,
}

impl Ring {
    const fn new(capacity: usize) -> Self {
        Self {
            entries: VecDeque::new(),
            next_seq: 1,
            dropped: 0,
            capacity,
        }
    }

    fn push(&mut self, t_ms: u64, text: &str) -> u64 {
        let seq = self.next_seq;
        self.next_seq = self.next_seq.saturating_add(1);
        if self.capacity == 0 {
            self.dropped = self.dropped.saturating_add(1);
            return seq;
        }
        if self.entries.len() >= self.capacity {
            self.entries.pop_front();
            self.dropped = self.dropped.saturating_add(1);
        }
        self.entries.push_back(Entry {
            seq,
            t_ms,
            text: cut(text).to_owned(),
        });
        seq
    }

    fn after(&self, seq: u64) -> Vec<Entry> {
        self.entries
            .iter()
            .filter(|e| e.seq > seq)
            .cloned()
            .collect()
    }
}

/// `text`, cut to [`MAX_LINE`] bytes at a character boundary, without line breaks at its end.
fn cut(text: &str) -> &str {
    let text = text.trim_end();
    if text.len() <= MAX_LINE {
        return text;
    }
    let mut end = MAX_LINE;
    while !text.is_char_boundary(end) {
        end = end.saturating_sub(1);
    }
    text.get(..end).unwrap_or(text)
}

struct Trace {
    started: Instant,
    started_unix_ms: u64,
    ring: Mutex<Ring>,
}

fn trace() -> &'static Trace {
    static TRACE: OnceLock<Trace> = OnceLock::new();
    TRACE.get_or_init(|| Trace {
        started: Instant::now(),
        started_unix_ms: SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .ok()
            .and_then(|d| u64::try_from(d.as_millis()).ok())
            .unwrap_or(0),
        ring: Mutex::new(Ring::new(CAPACITY)),
    })
}

static ENABLED: AtomicBool = AtomicBool::new(true);

/// Switches the trace on or off. Switching it off drops every line kept.
pub fn set_enabled(on: bool) {
    if ENABLED.swap(on, Ordering::Relaxed) && !on {
        let mut ring = trace().ring.lock().unwrap_or_else(PoisonError::into_inner);
        ring.entries.clear();
        ring.dropped = 0;
    }
}

/// Whether lines are kept.
#[must_use]
pub fn enabled() -> bool {
    ENABLED.load(Ordering::Relaxed)
}

/// Adds a line. Returns its position; while the trace is off nothing is added and the
/// position of the newest line comes back.
pub fn note(text: impl AsRef<str>) -> u64 {
    if !enabled() {
        return mark();
    }
    let trace = trace();
    let t_ms = u64::try_from(trace.started.elapsed().as_millis()).unwrap_or(u64::MAX);
    trace
        .ring
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .push(t_ms, text.as_ref())
}

/// The position of the newest line, 0 before the first. Lines added later have a higher one:
/// keep it to ask [`since`] for what happened afterwards.
#[must_use]
pub fn mark() -> u64 {
    trace()
        .ring
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .next_seq
        .saturating_sub(1)
}

/// The lines after position `mark` that are still kept, oldest first.
#[must_use]
pub fn since(mark: u64) -> Vec<Entry> {
    trace()
        .ring
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .after(mark)
}

/// The lines as text, one per line: seconds since the trace began, then what happened.
#[must_use]
pub fn lines(entries: &[Entry]) -> Vec<String> {
    entries
        .iter()
        .map(|e| {
            format!(
                "{:>5}.{:03} {}",
                e.t_ms / 1000,
                e.t_ms % 1000,
                e.text.replace(['\n', '\r'], " ")
            )
        })
        .collect()
}

/// The whole trace as one text for a file: a header with the wall-clock start and the number
/// of lines dropped, then every line kept.
#[must_use]
pub fn text() -> String {
    let trace = trace();
    let (entries, dropped) = {
        let ring = trace.ring.lock().unwrap_or_else(PoisonError::into_inner);
        (ring.after(0), ring.dropped)
    };
    let mut out = String::new();
    // Writing to a String cannot fail.
    let _ = writeln!(
        out,
        "bluetooth trace; time in seconds since unix ms {}; {} line(s), {} older dropped{}",
        trace.started_unix_ms,
        entries.len(),
        dropped,
        if enabled() {
            ""
        } else {
            "; switched off (Session log)"
        }
    );
    for line in lines(&entries) {
        out.push_str(&line);
        out.push('\n');
    }
    out
}

/// Octets as lowercase hex without separators, for a trace line.
#[must_use]
pub fn hex(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len().saturating_mul(2));
    for b in bytes {
        // Writing to a String cannot fail.
        let _ = write!(out, "{b:02x}");
    }
    out
}

/// A characteristic or service for a trace line: `0x2acd` for a Bluetooth SIG UUID, the full
/// UUID otherwise.
#[must_use]
pub fn short(uuid: u128) -> String {
    const BASE: u128 = 0x0000_0000_0000_1000_8000_0080_5f9b_34fb;
    const MASK: u128 = 0xffff_0000_ffff_ffff_ffff_ffff_ffff_ffff;
    if uuid & MASK == BASE {
        format!("0x{:04x}", (uuid >> 96) & 0xffff)
    } else {
        uuid::Uuid::from_u128(uuid).to_string()
    }
}

/// Whether the characteristic's value identifies one particular device: System ID (commonly
/// derived from the address) and Serial Number String. The trace leaves such values out, as the
/// check report does.
#[must_use]
pub fn names_one_device(uuid: u128) -> bool {
    matches!(short(uuid).as_str(), "0x2a23" | "0x2a25")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_system_id_and_the_serial_number_name_one_device() {
        let sig = |short: u128| (short << 96) | 0x0000_0000_0000_1000_8000_0080_5f9b_34fb;
        assert!(names_one_device(sig(0x2a23)));
        assert!(names_one_device(sig(0x2a25)));
        assert!(!names_one_device(sig(0x2a24)));
        assert!(!names_one_device(sig(0x2a26)));
        assert!(!names_one_device(sig(0x2acd)));
    }

    #[test]
    fn a_full_ring_drops_the_oldest_and_counts_it() {
        let mut ring = Ring::new(2);
        assert_eq!(ring.push(0, "a"), 1);
        assert_eq!(ring.push(1, "b"), 2);
        assert_eq!(ring.dropped, 0);
        assert_eq!(ring.push(2, "c"), 3);
        assert_eq!(ring.dropped, 1);
        let kept: Vec<_> = ring.after(0).into_iter().map(|e| e.text).collect();
        assert_eq!(kept, ["b", "c"]);
    }

    #[test]
    fn a_ring_without_room_keeps_nothing_and_still_counts() {
        let mut ring = Ring::new(0);
        assert_eq!(ring.push(0, "a"), 1);
        assert!(ring.after(0).is_empty());
        assert_eq!(ring.dropped, 1);
    }

    #[test]
    fn after_a_mark_only_later_lines_come_back() {
        let mut ring = Ring::new(8);
        ring.push(0, "before");
        let mark = ring.next_seq - 1;
        assert!(ring.after(mark).is_empty());
        ring.push(5, "after");
        let later = ring.after(mark);
        assert_eq!(later.len(), 1);
        assert_eq!(later[0].text, "after");
        assert_eq!(later[0].t_ms, 5);
        // A mark past the end gives nothing.
        assert!(ring.after(u64::MAX).is_empty());
    }

    #[test]
    fn a_long_line_is_cut_at_a_character_boundary() {
        assert_eq!(cut("short  \n"), "short");
        assert_eq!(cut(""), "");
        let exact = "a".repeat(MAX_LINE);
        assert_eq!(cut(&exact).len(), MAX_LINE);
        let over = "a".repeat(MAX_LINE + 1);
        assert_eq!(cut(&over).len(), MAX_LINE);
        // "é" is two bytes: a cut in its middle moves back to its start.
        let mut odd = "a".repeat(MAX_LINE - 1);
        odd.push('é');
        assert_eq!(cut(&odd).len(), MAX_LINE - 1);
    }

    #[test]
    fn lines_show_seconds_and_keep_one_line_each() {
        let entries = [
            Entry {
                seq: 1,
                t_ms: 0,
                text: "start".to_owned(),
            },
            Entry {
                seq: 2,
                t_ms: 61_005,
                text: "two\nlines".to_owned(),
            },
        ];
        assert_eq!(lines(&entries), ["    0.000 start", "   61.005 two lines"]);
    }

    #[test]
    fn uuids_are_short_when_they_are_sig_uuids() {
        assert_eq!(short(0x0000_2acd_0000_1000_8000_0080_5f9b_34fb), "0x2acd");
        assert_eq!(short(0x0000_0000_0000_1000_8000_0080_5f9b_34fb), "0x0000");
        // A 32-bit SIG UUID and a vendor UUID stay whole.
        assert_eq!(
            short(0x0001_2acd_0000_1000_8000_0080_5f9b_34fb),
            "00012acd-0000-1000-8000-00805f9b34fb"
        );
        assert_eq!(
            short(0x6a4e_18f0_667b_11e3_949a_0800_200c_9a66),
            "6a4e18f0-667b-11e3-949a-0800200c9a66"
        );
    }

    #[test]
    fn hex_is_lowercase_without_separators() {
        assert_eq!(hex(&[]), "");
        assert_eq!(hex(&[0x00, 0x0a, 0xff]), "000aff");
    }

    // One test for everything on the shared trace: its switch is one for the whole process.
    #[test]
    fn the_shared_trace_takes_lines_gives_them_back_and_can_be_switched_off() {
        assert!(enabled());
        let before = mark();
        let seq = note("trace test line");
        assert!(seq > before);
        assert!(
            since(before)
                .iter()
                .any(|e| e.seq == seq && e.text == "trace test line")
        );
        assert!(text().starts_with("bluetooth trace;"));

        // Off: what was kept goes, nothing is added, the header says so.
        set_enabled(false);
        assert!(since(0).is_empty());
        assert_eq!(note("not kept"), mark());
        assert!(since(0).is_empty());
        assert!(text().contains("switched off"));
        // Off twice is off.
        set_enabled(false);
        assert!(!enabled());

        // On again: positions go on, they are never reused.
        set_enabled(true);
        let again = note("kept again");
        assert!(again > seq);
        assert_eq!(since(0).len(), 1);
    }
}
