#![expect(
    clippy::expect_used,
    clippy::panic,
    reason = "test code: a failed expectation is a failed test"
)]

use super::*;
use crate::protocol::kind::{RUN, SETTING, WORKOUT};

/// A server as the protocol describes it.
#[derive(Default)]
struct Server {
    epoch: String,
    rev: u64,
    records: BTreeMap<Key, Record>,
}

impl Server {
    fn new(epoch: &str) -> Self {
        Self {
            epoch: epoch.to_owned(),
            ..Self::default()
        }
    }

    /// Two records a page, so that paging is always part of a test.
    fn changes(&self, since: u64) -> Changes {
        let mut records: Vec<Record> = self
            .records
            .values()
            .filter(|r| r.rev > since)
            .cloned()
            .collect();
        records.sort_by_key(|r| r.rev);
        let more = records.len() > 2;
        records.truncate(2);
        Changes {
            epoch: self.epoch.clone(),
            until: records.last().map_or(since, |r| r.rev),
            records,
            more,
        }
    }

    fn write(&mut self, write: Write) -> Written {
        let now = self.records.get(&write.key).map_or(0, |r| r.rev);
        if now != write.base_rev {
            return Written::Conflict;
        }
        self.rev += 1;
        self.records.insert(
            write.key.clone(),
            Record {
                key: write.key,
                rev: self.rev,
                changed_ms: write.changed_ms,
                body: write.body,
            },
        );
        Written::Stored(self.rev)
    }

    fn live(&self) -> Vec<(&str, &str)> {
        self.records
            .values()
            .filter_map(|r| Some((r.key.id.as_str(), r.body.as_deref()?)))
            .collect()
    }
}

struct Device {
    state: State,
    data: BTreeMap<Key, String>,
    name: &'static str,
    now: u64,
    /// Content this device cannot take.
    refuses: Option<&'static str>,
}

impl Device {
    fn new(name: &'static str) -> Self {
        Self {
            state: State::new(Prefer::Account),
            data: BTreeMap::new(),
            name,
            now: 0,
            refuses: None,
        }
    }

    fn set(&mut self, kind: &str, id: &str, body: &str, at: u64) {
        self.data.insert(Key::new(kind, id), body.to_owned());
        self.state.look(&self.local(), at);
    }

    fn delete(&mut self, kind: &str, id: &str, at: u64) {
        let key = Key::new(kind, id);
        self.data.remove(&key);
        self.state.deleted_here(key, at);
    }

    fn local(&self) -> Local {
        self.data
            .iter()
            .map(|(key, body)| (key.clone(), digest(body)))
            .collect()
    }

    fn copy_key(&self, key: &Key) -> Key {
        Key::new(WORKOUT, format!("{}-{}", key.id, self.name))
    }

    fn apply(&mut self, plan: &Plan) -> Vec<Key> {
        let mut not_taken = Vec::new();
        for (step, record) in &plan.steps {
            if self.refuses.is_some() && record.body.as_deref() == self.refuses {
                not_taken.push(record.key.clone());
                continue;
            }
            match step.clone() {
                Step::Put(key, body) => {
                    self.data.insert(key, body);
                }
                Step::Delete(key) => {
                    self.data.remove(&key).expect("there to delete");
                }
                Step::Rename(old, new, body) => {
                    self.data.remove(&old).expect("there to rename");
                    self.data.insert(new, body);
                }
                Step::KeepCopy(key, body) => {
                    self.data.insert(self.copy_key(&key), body);
                }
                Step::PutKeepingMine(key, body) => {
                    let mine = self.data.insert(key.clone(), body).expect("mine");
                    self.data.insert(self.copy_key(&key), mine);
                }
            }
        }
        not_taken
    }

    fn pull(&mut self, server: &Server) {
        for _ in 0..100 {
            self.state.look(&self.local(), self.now);
            let changes = server.changes(self.state.since());
            if !self.state.meet(&changes.epoch) {
                continue;
            }
            let plan = self.state.plan(&changes, &self.local());
            let not_taken = self.apply(&plan);
            self.state.finished(&plan, &not_taken);
            if !changes.more {
                return;
            }
        }
        panic!("{} never got to the last page", self.name);
    }

    /// Returns whether there was a conflict.
    fn push(&mut self, server: &mut Server) -> bool {
        let local = self.local();
        let mut out = self.state.outgoing(&local, self.now);
        let results: Vec<Written> = out
            .iter_mut()
            .map(|o| {
                let body = o.needs_body().then(|| self.data[&o.key].clone());
                server.write(o.with(body))
            })
            .collect();
        self.state.sent(&out, &results)
    }

    fn sync(&mut self, server: &mut Server) {
        for _ in 0..5 {
            self.pull(server);
            if !self.push(server) {
                assert!(
                    self.state.held().next().is_some() || !self.state.has_unsent(&self.local()),
                    "{} has something left to send",
                    self.name
                );
                return;
            }
        }
        panic!("{} never got rid of its conflicts", self.name);
    }

    fn bodies(&self) -> Vec<(&str, &str)> {
        self.data
            .iter()
            .map(|(key, body)| (key.id.as_str(), body.as_str()))
            .collect()
    }
}

/// Two devices with the same three workouts, a run and a setting.
fn pair() -> (Server, Device, Device) {
    let mut server = Server::new("one.1");
    let (mut a, mut b) = (Device::new("a"), Device::new("b"));
    for id in ["1", "2", "3"] {
        a.set(WORKOUT, id, &format!("workout {id}"), 10);
    }
    a.set(RUN, "r1", "run 1", 10);
    a.set(SETTING, "units", "metric", 10);
    a.sync(&mut server);
    b.sync(&mut server);
    assert_eq!(a.data, b.data);
    (server, a, b)
}

#[test]
fn what_is_made_changed_or_deleted_on_one_device_is_so_on_the_other() {
    let (mut server, mut a, mut b) = pair();
    a.set(WORKOUT, "1", "changed", 20);
    a.set(WORKOUT, "4", "new", 20);
    a.delete(WORKOUT, "2", 20);
    a.delete(RUN, "r1", 20);
    a.sync(&mut server);
    b.sync(&mut server);
    assert_eq!(
        b.bodies(),
        [
            ("units", "metric"),
            ("1", "changed"),
            ("3", "workout 3"),
            ("4", "new")
        ]
    );
    assert_eq!(a.data, b.data);
    // Nothing goes back and forth afterwards.
    let rev = server.rev;
    a.sync(&mut server);
    b.sync(&mut server);
    assert_eq!(server.rev, rev);
}

#[test]
fn a_workout_changed_on_both_stays_twice_and_the_later_one_keeps_its_id() {
    for (at_a, at_b, winner, copy) in [(20, 30, "by b", "by a"), (30, 20, "by a", "by b")] {
        let (mut server, mut a, mut b) = pair();
        a.set(WORKOUT, "1", "by a", at_a);
        b.set(WORKOUT, "1", "by b", at_b);
        a.sync(&mut server);
        b.sync(&mut server);
        a.sync(&mut server);
        assert_eq!(a.data, b.data);
        assert_eq!(b.data[&Key::new(WORKOUT, "1")], winner);
        assert_eq!(b.data[&Key::new(WORKOUT, "1-b")], copy);
        assert_eq!(b.data.len(), 6);
    }
}

#[test]
fn of_a_setting_changed_on_both_the_later_change_counts() {
    for (at_a, at_b, winner) in [(20, 30, "by b"), (30, 20, "by a")] {
        let (mut server, mut a, mut b) = pair();
        a.set(SETTING, "units", "by a", at_a);
        b.set(SETTING, "units", "by b", at_b);
        a.sync(&mut server);
        b.sync(&mut server);
        a.sync(&mut server);
        assert_eq!(a.data, b.data);
        assert_eq!(a.data[&Key::new(SETTING, "units")], winner);
    }
}

#[test]
fn a_change_wins_over_a_deletion_whichever_comes_first() {
    for deletes_first in [true, false] {
        let (mut server, mut a, mut b) = pair();
        a.delete(WORKOUT, "1", 20);
        b.set(WORKOUT, "1", "changed", 20);
        if deletes_first {
            a.sync(&mut server);
            b.sync(&mut server);
            a.sync(&mut server);
        } else {
            b.sync(&mut server);
            a.sync(&mut server);
            b.sync(&mut server);
        }
        assert_eq!(a.data, b.data);
        assert_eq!(a.data[&Key::new(WORKOUT, "1")], "changed");
    }
}

#[test]
fn deleted_on_both_is_deleted() {
    let (mut server, mut a, mut b) = pair();
    a.delete(WORKOUT, "1", 20);
    b.delete(WORKOUT, "1", 21);
    a.sync(&mut server);
    b.sync(&mut server);
    a.sync(&mut server);
    assert_eq!(a.data, b.data);
    assert_eq!(a.data.len(), 4);
}

#[test]
fn an_undone_deletion_is_none() {
    let (mut server, mut a, _) = pair();
    a.delete(WORKOUT, "1", 20);
    a.set(WORKOUT, "1", "workout 1", 21);
    let rev = server.rev;
    a.sync(&mut server);
    assert_eq!(server.rev, rev, "nothing was sent");
    // Undone after it was sent: it comes back everywhere.
    a.delete(WORKOUT, "1", 22);
    a.sync(&mut server);
    a.set(WORKOUT, "1", "workout 1", 23);
    a.sync(&mut server);
    assert!(server.live().contains(&("1", "workout 1")));
}

#[test]
fn what_is_only_missing_is_not_deleted_and_comes_back() {
    let (mut server, mut a, _) = pair();
    // The files were damaged and the lists started empty.
    a.data.clear();
    a.sync(&mut server);
    assert_eq!(server.live().len(), 5);
    // The missing ones are fetched when everything is asked again.
    a.state.from_the_start();
    a.state = State::new(Prefer::Account);
    a.sync(&mut server);
    assert_eq!(a.data.len(), 5);
}

#[test]
fn a_first_sync_merges_and_deletes_nothing() {
    let (mut server, mut a, _) = pair();
    a.delete(WORKOUT, "3", 20);
    a.sync(&mut server);
    let mut c = Device::new("c");
    // The same workout under another id, one with an id that is in use, one the account
    // deleted, one of its own, and another setting.
    c.set(WORKOUT, "9", "workout 1", 5);
    c.set(WORKOUT, "2", "another 2", 5);
    c.set(WORKOUT, "3", "workout 3", 5);
    c.set(WORKOUT, "7", "own", 5);
    c.set(SETTING, "units", "imperial", 99);
    c.sync(&mut server);
    a.sync(&mut server);
    assert_eq!(a.data, c.data);
    let mut workouts: Vec<&str> = c
        .data
        .iter()
        .filter(|(key, _)| key.kind == WORKOUT)
        .map(|(_, body)| body.as_str())
        .collect();
    workouts.sort_unstable();
    assert_eq!(
        workouts,
        ["another 2", "own", "workout 1", "workout 2", "workout 3"]
    );
    assert_eq!(
        c.data[&Key::new(SETTING, "units")],
        "metric",
        "the account's"
    );
}

#[test]
fn at_a_first_sync_the_devices_settings_win_if_the_user_said_so() {
    let (mut server, mut a, _) = pair();
    let mut c = Device::new("c");
    c.state = State::new(Prefer::Device);
    c.set(SETTING, "units", "imperial", 1);
    c.sync(&mut server);
    a.sync(&mut server);
    assert_eq!(a.data[&Key::new(SETTING, "units")], "imperial");
}

#[test]
fn an_empty_new_server_is_filled_and_deletes_nothing() {
    let (mut old, mut a, mut b) = pair();
    a.delete(WORKOUT, "3", 20);
    a.sync(&mut old);
    let before = a.data.clone();
    let mut new = Server::new("two.1");
    a.sync(&mut new);
    assert_eq!(a.data, before);
    assert_eq!(new.live().len(), 4);
    // The other device joins with something only it has.
    b.set(WORKOUT, "5", "only b", 30);
    b.sync(&mut new);
    a.sync(&mut new);
    b.sync(&mut new);
    assert_eq!(a.data, b.data);
    assert!(a.bodies().contains(&("5", "only b")));
    assert!(
        !a.bodies().iter().any(|(id, _)| *id == "3"),
        "stays deleted"
    );
}

#[test]
fn a_server_with_an_old_backup_gets_what_is_newer_and_no_deleted_thing_returns() {
    let (mut server, mut a, mut b) = pair();
    let backup = server.records.clone();
    let rev = server.rev;
    a.set(WORKOUT, "1", "after the backup", 20);
    a.set(SETTING, "units", "imperial", 20);
    a.delete(WORKOUT, "2", 20);
    a.sync(&mut server);
    b.sync(&mut server);
    server = Server {
        epoch: "one.2".to_owned(),
        rev: rev + crate::protocol::RESTORE_JUMP,
        records: backup,
    };
    a.sync(&mut server);
    b.sync(&mut server);
    a.sync(&mut server);
    assert_eq!(a.data, b.data);
    let all = a.bodies();
    assert_eq!(all.len(), 4, "no copies: {all:?}");
    assert!(all.contains(&("units", "imperial")));
    assert!(all.contains(&("1", "after the backup")));
    assert!(!all.iter().any(|(id, _)| *id == "2"), "{all:?}");
}

#[test]
fn what_a_device_cannot_take_is_held_and_never_written_over() {
    let (mut server, mut a, mut b) = pair();
    b.refuses = Some("from a newer app");
    a.set(WORKOUT, "1", "from a newer app", 20);
    a.sync(&mut server);
    b.sync(&mut server);
    b.set(WORKOUT, "1", "edited here", 30);
    b.sync(&mut server);
    assert!(server.live().contains(&("1", "from a newer app")));
    assert_eq!(b.state.held().count(), 1);
    // The app was updated: it is read, and the edit from here is not lost.
    b.refuses = None;
    b.state.from_the_start();
    b.sync(&mut server);
    a.sync(&mut server);
    assert_eq!(b.state.held().count(), 0);
    assert_eq!(a.data, b.data);
    let all = a.bodies();
    assert!(all.iter().any(|(_, body)| *body == "from a newer app"));
    assert!(all.iter().any(|(_, body)| *body == "edited here"));
}

#[test]
fn a_held_setting_is_settled_by_the_users_answer() {
    for take in [true, false] {
        let (mut server, mut a, mut b) = pair();
        b.refuses = Some("20 km/h");
        a.set(SETTING, "units", "20 km/h", 20);
        a.sync(&mut server);
        b.sync(&mut server);
        assert_eq!(b.data[&Key::new(SETTING, "units")], "metric");
        let held = b.state.held().next().expect("held").clone();
        b.state.done(&held);
        if take {
            b.set(SETTING, "units", "20 km/h", 30);
        }
        b.sync(&mut server);
        a.sync(&mut server);
        assert_eq!(a.data, b.data);
        let is = &a.data[&Key::new(SETTING, "units")];
        assert_eq!(is, if take { "20 km/h" } else { "metric" });
    }
}

#[test]
fn many_deletions_at_once_are_noticed() {
    let gone = |n: usize| Plan {
        steps: (0..n)
            .map(|i| {
                let record = Record {
                    key: Key::new(RUN, i.to_string()),
                    rev: 1,
                    changed_ms: 0,
                    body: None,
                };
                (Step::Delete(record.key.clone()), record)
            })
            .collect(),
        ..Plan::default()
    };
    assert!(!gone(MANY_DELETIONS).deletes_a_lot(MANY_DELETIONS, 0));
    assert!(gone(MANY_DELETIONS + 1).deletes_a_lot(MANY_DELETIONS + 1, 0));
    assert!(gone(6).deletes_a_lot(12, 0));
    assert!(!gone(6).deletes_a_lot(13, 0));
    // However much there is, and counted over all pages of a sync.
    assert!(!gone(TOO_MANY_DELETIONS).deletes_a_lot(10_000, 0));
    assert!(gone(TOO_MANY_DELETIONS + 1).deletes_a_lot(10_000, 0));
    assert!(gone(1).deletes_a_lot(10_000, TOO_MANY_DELETIONS));
    assert!(!gone(0).deletes_a_lot(10_000, TOO_MANY_DELETIONS + 1));
}

#[test]
fn the_state_reads_back_from_its_file() {
    let (_, mut a, _) = pair();
    a.delete(WORKOUT, "1", 20);
    a.set(WORKOUT, "2", "changed", 21);
    let text = serde_json::to_string(&a.state).expect("json");
    assert_eq!(
        serde_json::from_str::<State>(&text).expect("state"),
        a.state
    );
}

#[test]
fn a_run_two_devices_wrote_down_differently_is_sent_once_and_can_be_deleted() {
    let (mut server, mut a, mut b) = (Server::new("s.1"), Device::new("a"), Device::new("b"));
    a.set(RUN, "r", "as a wrote it", 10);
    b.set(RUN, "r", "as b wrote it", 10);
    for _ in 0..3 {
        a.sync(&mut server);
        b.sync(&mut server);
    }
    assert_eq!(server.rev, 1, "nobody sends it again");
    assert_eq!(b.data[&Key::new(RUN, "r")], "as b wrote it");

    // Deleted on one, though its copy is not what the server has: gone everywhere.
    b.delete(RUN, "r", 20);
    b.sync(&mut server);
    a.sync(&mut server);
    assert!(a.data.is_empty());
    assert!(server.live().is_empty());
}

#[test]
fn a_run_brought_back_returns_to_the_other_devices() {
    let (mut server, mut a, mut b) = pair();
    let key = Key::new(RUN, "r1");
    let body = a.data[&key].clone();
    a.delete(RUN, "r1", 20);
    a.sync(&mut server);
    b.sync(&mut server);
    assert!(!b.data.contains_key(&key));
    a.set(RUN, "r1", &body, 30);
    a.sync(&mut server);
    b.sync(&mut server);
    assert!(b.data.contains_key(&key));
}

#[test]
fn with_nothing_missing_nothing_is_asked_again() {
    let (_, mut a, _) = pair();
    let before = a.state.clone();
    assert!(!a.state.ask_again_for_missing(&a.local()));
    assert_eq!(a.state, before);
}

#[test]
fn a_missing_workout_or_run_is_asked_for_again_and_comes_back() {
    for (kind, id) in [(WORKOUT, "1"), (RUN, "r1")] {
        let (mut server, mut a, _) = pair();
        let all = a.data.clone();
        let key = Key::new(kind, id);
        a.data.remove(&key);
        assert!(a.state.ask_again_for_missing(&a.local()), "{kind}");
        assert_eq!(a.state.since(), 0);
        assert!(!a.state.bases.contains_key(&key), "its base is forgotten");
        assert_eq!(a.state.bases.len(), all.len() - 1, "only that one");
        assert!(!a.state.ask_again_for_missing(&a.local()), "asked once");
        a.sync(&mut server);
        assert_eq!(a.data, all);
    }
}

#[test]
fn what_was_deleted_here_is_not_asked_for_again() {
    let (mut server, mut a, _) = pair();
    a.delete(WORKOUT, "1", 20);
    a.delete(RUN, "r1", 20);
    // Before the server has the deletion, and after.
    for _ in 0..2 {
        let before = a.state.clone();
        assert!(!a.state.ask_again_for_missing(&a.local()));
        assert_eq!(a.state, before);
        a.sync(&mut server);
    }
    assert_eq!(a.data.len(), 3);
}

#[test]
fn a_missing_setting_is_not_asked_for_again() {
    let (_, mut a, _) = pair();
    a.data.remove(&Key::new(SETTING, "units"));
    let before = a.state.clone();
    assert!(!a.state.ask_again_for_missing(&a.local()));
    assert_eq!(a.state, before);
}

#[test]
fn an_answer_during_the_first_sync_settles_whose_settings_win() {
    for (prefer, winner) in [(Prefer::Account, "metric"), (Prefer::Device, "imperial")] {
        let (mut server, _, _) = pair();
        let mut c = Device::new("c");
        c.set(SETTING, "units", "imperial", 1);
        c.state.prefer(prefer);
        c.sync(&mut server);
        assert_eq!(c.data[&Key::new(SETTING, "units")], winner);
        assert!(server.live().contains(&("units", winner)));
    }
}

#[test]
fn after_the_first_sync_the_later_change_counts_whatever_was_preferred() {
    let (mut server, mut a, mut b) = pair();
    b.state.prefer(Prefer::Device);
    a.set(SETTING, "units", "by a", 30);
    b.set(SETTING, "units", "by b", 20);
    a.sync(&mut server);
    b.sync(&mut server);
    assert_eq!(b.data[&Key::new(SETTING, "units")], "by a");
}

#[test]
fn deleted_while_its_content_was_on_the_way_is_still_deleted() {
    let (mut server, mut a, mut b) = pair();
    a.set(WORKOUT, "4", "new", 20);
    a.set(RUN, "r2", "run 2", 20);
    let mut out = a.state.outgoing(&a.local(), 20);
    assert_eq!(out.len(), 2);
    let writes: Vec<Write> = out
        .iter_mut()
        .map(|o| o.with(Some(a.data[&o.key].clone())))
        .collect();
    a.delete(WORKOUT, "4", 21);
    a.delete(RUN, "r2", 21);
    let results: Vec<Written> = writes.into_iter().map(|w| server.write(w)).collect();
    a.state.sent(&out, &results);
    assert!(a.state.has_unsent(&a.local()));
    a.sync(&mut server);
    b.sync(&mut server);
    assert_eq!(server.live().len(), 5);
    assert_eq!(a.data, b.data);
}

#[test]
fn an_old_deletion_does_not_take_what_was_brought_back_later() {
    // At the same moment the deletion still counts.
    for (deleted_at, stays) in [(29, true), (30, false), (31, false)] {
        let (mut server, mut a, mut b) = pair();
        let rev = server.rev;
        a.delete(WORKOUT, "2", deleted_at);
        a.sync(&mut server);
        b.sync(&mut server);
        b.set(WORKOUT, "2", "workout 2", 30);
        // A backup from before all this; the one that brought it back is there first.
        server = Server {
            epoch: "one.2".to_owned(),
            rev: rev + crate::protocol::RESTORE_JUMP,
            records: BTreeMap::new(),
        };
        b.sync(&mut server);
        a.sync(&mut server);
        b.sync(&mut server);
        let there = |d: &Device| d.data.contains_key(&Key::new(WORKOUT, "2"));
        assert_eq!((there(&a), there(&b)), (stays, stays), "{deleted_at}");
    }
}
