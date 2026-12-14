//! The receiving side's collection of the parts of one set, in any order. Sans-IO: parts and
//! time are handed in, outcomes come back.
//!
//! - One set at a time. A part of another set (another set id or another part count) drops
//!   the half-collected one and starts the new one with it.
//! - A part that is there already is ignored when its bytes are the same; with other bytes
//!   one of the two is wrong, and the set is dropped.
//! - [`TIME_OUT`] after the last new part a half-collected set is dropped.
//! - Once every part is there the bytes are joined in part order and checked against the
//!   set id (the CRC-32 of the whole). Either way the collection is empty again.

use std::time::Duration;

use super::checksum;
use super::link::Part;

/// A half-collected set is dropped this long after its last new part: enough to scan the next
/// code at leisure, short enough that a forgotten set does not mix with a later one.
pub const TIME_OUT: Duration = Duration::from_secs(5 * 60);

/// What a part did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Taken {
    /// A new part of the set: `have` of `count` are there now; the set is not complete.
    /// `dropped`: it started a new set and a half-collected one (its parts there, of its
    /// count) was dropped for it.
    Added {
        /// Parts there.
        have: usize,
        /// Parts in the set.
        count: usize,
        /// The set dropped for this one, if any: parts it had, of how many.
        dropped: Option<(usize, usize)>,
    },
    /// The part was there already, with the same bytes: nothing changed.
    Repeated {
        /// Parts there.
        have: usize,
        /// Parts in the set.
        count: usize,
    },
    /// The part was there already with other bytes: the set is dropped.
    Conflict,
    /// The last part: every part is there and the checksum holds. The set's bytes.
    Complete(Vec<u8>),
    /// The last part, but the joined bytes do not match the set id: the set is dropped.
    Damaged,
}

#[derive(Debug, Clone)]
struct Partial {
    set: u32,
    parts: Vec<Option<Vec<u8>>>,
    /// Since the last new part.
    idle: Duration,
}

impl Partial {
    fn have(&self) -> usize {
        self.parts.iter().filter(|p| p.is_some()).count()
    }
}

/// The parts collected so far.
#[derive(Debug, Clone, Default)]
pub struct Collector {
    partial: Option<Partial>,
}

impl Collector {
    /// Which parts of the set under way are there, in part order; empty without one.
    #[must_use]
    pub fn slots(&self) -> Vec<bool> {
        self.partial
            .as_ref()
            .map(|p| p.parts.iter().map(Option::is_some).collect())
            .unwrap_or_default()
    }

    /// The id of the set under way.
    #[must_use]
    pub fn set(&self) -> Option<u32> {
        self.partial.as_ref().map(|p| p.set)
    }

    /// Forgets the set under way: whether there was one.
    pub fn clear(&mut self) -> bool {
        self.partial.take().is_some()
    }

    /// Takes one part (checked by [`Part::parse`]: 1 ≤ index ≤ count ≤ the cap).
    pub fn take(&mut self, part: Part) -> Taken {
        let count = usize::from(part.count);
        let at = usize::from(part.index).saturating_sub(1);
        let same_set = self
            .partial
            .as_ref()
            .is_some_and(|p| p.set == part.set && p.parts.len() == count);
        let mut dropped = None;
        if !same_set {
            dropped = self.partial.take().map(|old| (old.have(), old.parts.len()));
            self.partial = Some(Partial {
                set: part.set,
                parts: vec![None; count],
                idle: Duration::ZERO,
            });
        }
        let Some(partial) = self.partial.as_mut() else {
            return Taken::Conflict;
        };
        let Some(slot) = partial.parts.get_mut(at) else {
            // Not reached: the parser keeps the index within the count.
            return Taken::Conflict;
        };
        match slot {
            Some(bytes) if *bytes == part.bytes => {
                return Taken::Repeated {
                    have: partial.have(),
                    count,
                };
            }
            Some(_) => {
                self.partial = None;
                return Taken::Conflict;
            }
            None => *slot = Some(part.bytes),
        }
        partial.idle = Duration::ZERO;
        let have = partial.have();
        if have < count {
            return Taken::Added {
                have,
                count,
                dropped,
            };
        }
        let Some(done) = self.partial.take() else {
            return Taken::Damaged;
        };
        let bytes: Vec<u8> = done.parts.into_iter().flatten().flatten().collect();
        if checksum(&bytes) == done.set {
            Taken::Complete(bytes)
        } else {
            Taken::Damaged
        }
    }

    /// Time passed: whether a half-collected set was dropped for its time-out now (its parts
    /// there, of how many).
    pub fn tick(&mut self, elapsed: Duration) -> Option<(usize, usize)> {
        let partial = self.partial.as_mut()?;
        partial.idle = partial.idle.saturating_add(elapsed);
        if partial.idle < TIME_OUT {
            return None;
        }
        self.partial.take().map(|old| (old.have(), old.parts.len()))
    }
}
