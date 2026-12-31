//! What one device does with the server's changes, and what it sends.
//!
//! A device remembers in [`State`] what it and the server last agreed on: per record the
//! revision and a digest of the content. What differs from that here was changed here; what
//! has a higher revision there was changed there. Nothing else has to be tracked, except
//! deletions: a record that is merely missing here (a damaged file, a list that did not load)
//! is never taken for deleted, only one the user deleted ([`State::deleted_here`]).
//!
//! # Rules
//!
//! - Changed on one side: that side's.
//! - Deleted on one side, untouched on the other: deleted. Deleted and changed: the changed
//!   one stays.
//! - A workout changed on both sides: both stay, the older one under a new id
//!   ([`Step::KeepCopy`]).
//! - A setting changed on both sides: the later change.
//! - The first sync of a device merges and deletes nothing. The same workout under two ids
//!   becomes one; settings that differ are taken from the side the user chose ([`Prefer`]).
//! - Runs never change: they are only added and deleted. One that both sides have is the same
//!   run, however the two wrote it down.

use std::collections::{BTreeMap, HashMap};
use std::fmt::Write as _;

use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};

use crate::protocol::{Changes, Key, Record, Write, Written, kind};

/// More deletions at once than this, and at least half of what is here: the user is asked.
pub const MANY_DELETIONS: usize = 5;

/// More deletions than this in one sync are asked about, however much the device has.
pub const TOO_MANY_DELETIONS: usize = 50;

/// The digest of a record's content.
#[must_use]
pub fn digest(body: &str) -> String {
    Sha256::digest(body.as_bytes())
        .iter()
        .fold(String::new(), |mut text, byte| {
            let _ = write!(text, "{byte:02x}");
            text
        })
}

/// What a device and the server last agreed on for one record.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Base {
    rev: u64,
    /// [`digest`] of the content; `None`: deleted.
    digest: Option<String>,
    /// When the user made it so.
    changed_ms: u64,
}

/// A deletion made here that the server does not have yet.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
struct Deletion {
    at_ms: u64,
}

/// Whose settings win at the first sync of a device, where they differ.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Prefer {
    /// The ones in the account.
    #[default]
    Account,
    /// This device's.
    Device,
}

/// What a device remembers between two syncs. Kept in a file.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct State {
    epoch: String,
    since: u64,
    prefer: Prefer,
    #[serde(with = "by_key")]
    bases: BTreeMap<Key, Base>,
    #[serde(with = "by_key")]
    deletions: BTreeMap<Key, Deletion>,
    /// When a record was seen to be changed here.
    #[serde(with = "by_key")]
    changed: BTreeMap<Key, u64>,
    /// What the server has and the device did not take: content of a newer app, or a change
    /// the user has not agreed to yet. Nothing is sent over these.
    #[serde(with = "by_key")]
    held: BTreeMap<Key, Record>,
    /// The revisions known before the server got a backup back.
    #[serde(with = "by_key")]
    before: BTreeMap<Key, u64>,
}

/// JSON has no keys but text: the maps are lists of pairs in the file.
mod by_key {
    use super::{BTreeMap, Deserialize, Key, Serialize};
    use serde::{Deserializer, Serializer};

    pub fn serialize<S: Serializer, V: Serialize>(
        map: &BTreeMap<Key, V>,
        to: S,
    ) -> Result<S::Ok, S::Error> {
        to.collect_seq(map)
    }

    pub fn deserialize<'de, D: Deserializer<'de>, V: Deserialize<'de>>(
        from: D,
    ) -> Result<BTreeMap<Key, V>, D::Error> {
        Ok(Vec::<(Key, V)>::deserialize(from)?.into_iter().collect())
    }
}

/// What is on the device now: the digest of every record's content.
pub type Local = BTreeMap<Key, String>;

/// One thing to do on the device.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Step {
    /// Store this content under this key, new or in place of what is there.
    Put(Key, String),
    /// Remove this.
    Delete(Key),
    /// The workout under the first key is the same as this one: it goes on under the second.
    Rename(Key, Key, String),
    /// Changed on both sides: store this older version beside the other, under a new id.
    KeepCopy(Key, String),
    /// Changed on both sides, and the version here is the older one: move it to a new id,
    /// then store this content under the key.
    PutKeepingMine(Key, String),
}

/// What a page of changes asks of the device. Nothing is remembered before
/// [`State::done`] says that a record's step was carried out.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Plan {
    /// What to do, in order, with the record it came from.
    pub steps: Vec<(Step, Record)>,
    /// Records that need nothing done here.
    settled: Vec<Record>,
    until: u64,
}

impl Plan {
    /// How many records would be deleted here.
    #[must_use]
    pub fn deletions(&self) -> usize {
        self.steps
            .iter()
            .filter(|(step, _)| matches!(step, Step::Delete(_)))
            .count()
    }

    /// Whether so much would be deleted that the user should be asked first; `here`: how many
    /// workouts and runs the device has; `before`: how many this sync deleted already.
    #[must_use]
    pub fn deletes_a_lot(&self, here: usize, before: usize) -> bool {
        let now = self.deletions();
        let gone = now.saturating_add(before);
        let share = gone.saturating_mul(2) >= here.saturating_add(before);
        now > 0 && ((gone > MANY_DELETIONS && share) || gone > TOO_MANY_DELETIONS)
    }
}

/// Whether what was agreed on is this content. For a run it is as long as there was one: two
/// devices that wrote the same run down differently would otherwise send it to each other for
/// ever.
fn same(key: &Key, agreed: Option<&str>, digest: &str) -> bool {
    match agreed {
        Some(agreed) => key.kind == kind::RUN || agreed == digest,
        None => false,
    }
}

impl State {
    /// For a device that was just added; `prefer` settles its first sync.
    #[must_use]
    pub fn new(prefer: Prefer) -> Self {
        Self {
            prefer,
            ..Self::default()
        }
    }

    /// Settles whose settings win, once the user was asked during the first sync.
    pub const fn prefer(&mut self, prefer: Prefer) {
        self.prefer = prefer;
    }

    /// Which data the revisions belong to; empty before the first answer.
    #[must_use]
    pub fn epoch(&self) -> &str {
        &self.epoch
    }

    /// Up to which revision the device has everything.
    #[must_use]
    pub const fn since(&self) -> u64 {
        self.since
    }

    /// Asks for everything again, for example after an update of the app that can read more.
    pub const fn from_the_start(&mut self) {
        self.since = 0;
    }

    /// The server says which data it has. Returns whether it is what the device knows; if not
    /// (another server, or one that got a backup back), everything is compared anew: ask again
    /// from 0. An empty server is then filled and deletes nothing here; what the user deleted
    /// here stays deleted.
    pub fn meet(&mut self, epoch: &str) -> bool {
        if self.epoch == epoch {
            return true;
        }
        let first = self.epoch.is_empty();
        let server = |epoch: &str| epoch.split('.').next().map(str::to_owned);
        let restored = server(&self.epoch) == server(epoch);
        epoch.clone_into(&mut self.epoch);
        self.since = 0;
        self.held.clear();
        self.before.clear();
        let bases = std::mem::take(&mut self.bases);
        if !first {
            // This device's settings are the ones in use: they win over an old backup's.
            self.prefer = Prefer::Device;
            for (key, base) in bases {
                if restored {
                    self.before.insert(key.clone(), base.rev);
                }
                let at_ms = base.changed_ms;
                if base.digest.is_none() {
                    self.deletions.entry(key).or_insert(Deletion { at_ms });
                } else {
                    self.changed.entry(key).or_insert(at_ms);
                }
            }
        }
        first
    }

    /// The user deleted this here.
    pub fn deleted_here(&mut self, key: Key, at_ms: u64) {
        self.changed.remove(&key);
        self.deletions.insert(key, Deletion { at_ms });
    }

    /// Looks at what is here: notes when something was first seen changed, and forgets a
    /// deletion that was undone.
    pub fn look(&mut self, local: &Local, now_ms: u64) {
        self.deletions.retain(|key, _| !local.contains_key(key));
        for (key, digest) in local {
            if self.is_changed(key, digest) {
                self.changed.entry(key.clone()).or_insert(now_ms);
            } else {
                self.changed.remove(key);
            }
        }
        self.changed.retain(|key, _| local.contains_key(key));
    }

    /// Finds the workouts and runs that were here and are gone without having been deleted (a
    /// damaged file, a replaced list). If there are any, everything is asked for again and they
    /// come back; ask before the next request, not in the middle of the pages.
    pub fn ask_again_for_missing(&mut self, local: &Local) -> bool {
        let before = self.bases.len();
        self.bases.retain(|key, base| {
            base.digest.is_none()
                || key.kind == kind::SETTING
                || local.contains_key(key)
                || self.deletions.contains_key(key)
        });
        let missing = self.bases.len() < before;
        if missing {
            self.since = 0;
        }
        missing
    }

    fn is_changed(&self, key: &Key, digest: &str) -> bool {
        self.bases
            .get(key)
            .is_none_or(|base| !same(key, base.digest.as_deref(), digest))
    }

    /// Whether something here is not on the server yet.
    #[must_use]
    pub fn has_unsent(&self, local: &Local) -> bool {
        self.deletions
            .keys()
            .any(|key| self.bases.contains_key(key) && !local.contains_key(key))
            || local.iter().any(|(key, d)| self.is_changed(key, d))
    }

    /// What to do with a page of the server's changes.
    #[must_use]
    pub fn plan(&self, changes: &Changes, local: &Local) -> Plan {
        let mut plan = Plan {
            until: changes.until,
            ..Plan::default()
        };
        // Workouts the server does not know, by content: the same one may come under another id.
        let mut unknown: HashMap<&str, &Key> = local
            .iter()
            .filter(|(key, _)| key.kind == kind::WORKOUT && !self.bases.contains_key(*key))
            .map(|(key, digest)| (digest.as_str(), key))
            .collect();
        for record in &changes.records {
            let key = &record.key;
            let base = self.bases.get(key);
            if base.is_some_and(|base| record.rev <= base.rev) {
                continue;
            }
            let here = local.get(key);
            // In a restored backup, and known here from before: what is here came after it.
            if here.is_some() && self.before.get(key).is_some_and(|&rev| record.rev <= rev) {
                plan.settled.push(record.clone());
                continue;
            }
            let changed = here.is_some_and(|digest| self.is_changed(key, digest));
            let step = match &record.body {
                // Deleted there; something changed or never synced here stays and is sent.
                None => (here.is_some() && !changed).then(|| Step::Delete(key.clone())),
                Some(body) => {
                    let theirs = digest(body);
                    let twin = unknown
                        .get(theirs.as_str())
                        .copied()
                        .filter(|twin| *twin != key && here.is_none());
                    match twin {
                        Some(twin) => {
                            unknown.remove(theirs.as_str());
                            Some(Step::Rename(twin.clone(), key.clone(), body.clone()))
                        }
                        None => self.step(record, body, &theirs, here, changed),
                    }
                }
            };
            match step {
                Some(step) => plan.steps.push((step, record.clone())),
                None => plan.settled.push(record.clone()),
            }
        }
        plan
    }

    /// The step for a record that is not deleted on the server.
    fn step(
        &self,
        record: &Record,
        body: &str,
        theirs: &str,
        here: Option<&String>,
        changed: bool,
    ) -> Option<Step> {
        let key = &record.key;
        let base = self.bases.get(key);
        let put = || Step::Put(key.clone(), body.to_owned());
        let Some(mine) = here else {
            // Deleted here and, as far as is known, untouched there: the deletion is sent.
            // Without a base (the server got a backup back) the later of the two counts.
            let stays_deleted = self.deletions.get(key).is_some_and(|deletion| {
                base.map_or(deletion.at_ms >= record.changed_ms, |b| {
                    same(key, b.digest.as_deref(), theirs)
                })
            });
            return (!stays_deleted).then(put);
        };
        if mine == theirs || key.kind == kind::RUN {
            return None;
        }
        if !changed {
            return Some(put());
        }
        let mine_is_newer = self.changed.get(key).copied().unwrap_or_default() > record.changed_ms;
        if key.kind == kind::WORKOUT {
            return Some(if mine_is_newer {
                Step::KeepCopy(key.clone(), body.to_owned())
            } else {
                Step::PutKeepingMine(key.clone(), body.to_owned())
            });
        }
        let keep_mine = match (base, self.prefer) {
            (Some(_), _) => mine_is_newer,
            (None, prefer) => prefer == Prefer::Device,
        };
        (!keep_mine).then(put)
    }

    /// `record` is settled: what is here now is a change on top of it, or the same.
    pub fn done(&mut self, record: &Record) {
        let key = &record.key;
        let digest = record.body.as_deref().map(digest);
        let gone = digest.is_none();
        self.bases.insert(
            key.clone(),
            Base {
                rev: record.rev,
                digest,
                changed_ms: record.changed_ms,
            },
        );
        self.held.remove(key);
        if gone {
            self.deletions.remove(key);
        }
    }

    /// The whole plan was carried out, except the records in `not_taken` (content of a newer
    /// app, or a change the user has not agreed to yet): those are kept in [`State::held`].
    pub fn finished(&mut self, plan: &Plan, not_taken: &[Key]) {
        for (step, record) in &plan.steps {
            if not_taken.contains(&record.key) {
                self.held.insert(record.key.clone(), record.clone());
                continue;
            }
            self.done(record);
            if !matches!(step, Step::KeepCopy(..)) {
                self.changed.remove(&record.key);
            }
        }
        for record in &plan.settled {
            self.done(record);
        }
        self.since = self.since.max(plan.until);
    }

    /// What the device did not take. [`State::done`] settles one: with the user's answer, or
    /// once it can be read.
    pub fn held(&self) -> impl Iterator<Item = &Record> {
        self.held.values()
    }

    /// What to send: every change made here, without its content, which the caller adds with
    /// [`Outgoing::with`].
    #[must_use]
    pub fn outgoing(&self, local: &Local, now_ms: u64) -> Vec<Outgoing> {
        let base_rev = |key: &Key| self.bases.get(key).map_or(0, |base| base.rev);
        let deletions = self
            .deletions
            .iter()
            // Never on the server: nothing to delete there.
            .filter(|(key, _)| base_rev(key) > 0 && !local.contains_key(*key))
            .map(|(key, deletion)| Outgoing {
                key: key.clone(),
                base_rev: base_rev(key),
                changed_ms: deletion.at_ms,
                digest: None,
            });
        let changes = local
            .iter()
            .filter(|(key, digest)| self.is_changed(key, digest))
            .map(|(key, digest)| Outgoing {
                key: key.clone(),
                base_rev: base_rev(key),
                changed_ms: self.changed.get(key).copied().unwrap_or(now_ms),
                digest: Some(digest.clone()),
            });
        deletions
            .chain(changes)
            .filter(|out| !self.held.contains_key(&out.key))
            .collect()
    }

    /// The server's answer to what was sent. Returns whether some of it met a conflict: then
    /// ask for changes and send again.
    pub fn sent(&mut self, sent: &[Outgoing], results: &[Written]) -> bool {
        let mut conflict = sent.len() != results.len();
        for (out, result) in sent.iter().zip(results) {
            match result {
                Written::Stored(rev) => {
                    self.bases.insert(
                        out.key.clone(),
                        Base {
                            rev: *rev,
                            digest: out.digest.clone(),
                            changed_ms: out.changed_ms,
                        },
                    );
                    self.changed.remove(&out.key);
                    // Deleted here while its content was on the way: that is still to be sent.
                    if out.digest.is_none() {
                        self.deletions.remove(&out.key);
                    }
                }
                Written::Conflict => conflict = true,
            }
        }
        conflict
    }
}

/// A change to send.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Outgoing {
    /// Which record.
    pub key: Key,
    base_rev: u64,
    changed_ms: u64,
    /// The digest of its content; `None`: deleted.
    digest: Option<String>,
}

impl Outgoing {
    /// Whether the content is needed.
    #[must_use]
    pub const fn needs_body(&self) -> bool {
        self.digest.is_some()
    }

    /// With its content. The digest follows it: what was read last is what is sent.
    #[must_use]
    pub fn with(&mut self, body: Option<String>) -> Write {
        self.digest = body.as_deref().map(digest);
        Write {
            key: self.key.clone(),
            base_rev: self.base_rev,
            changed_ms: self.changed_ms,
            body,
        }
    }
}

#[cfg(test)]
mod tests;
