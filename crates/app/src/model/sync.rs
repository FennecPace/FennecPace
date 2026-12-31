//! Sync with the user's own server: when, and what to do with what comes back.
//!
//! The rules of merging are [`fennecpace_sync::merge`]'s. Here is what belongs to the app:
//!
//! - **When.** At the start, shortly after a change here, every minute, and on "Sync now".
//!   After a failure later and later. Nothing before the user connected the device.
//! - **Applying only while idle** ([`App::sync_idle`]): no treadmill connected or connecting, no
//!   run open or on screen, nothing being saved, imported or asked. What came is let go otherwise
//!   and asked for again later. Changes made here are sent also while a treadmill is connected,
//!   but nothing at all happens during a run.
//! - **Settings** enter as those of an imported file do. A speed or incline limit above this
//!   device's waits for the user's word here.
//! - **Deletions** are the user's own only ([`App::note_deleted`]); many at once from the server
//!   are asked about first.
//!
//! Requests and files are the work of threads ([`crate::sync::worker`]); each has a number, and
//! an answer to a number nobody waits for any more is dropped.

mod screen;
#[cfg(test)]
mod tests;

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use fennecpace_core::session::RunId;
use fennecpace_core::units::{Incline, Speed};
use fennecpace_core::workout::model::{Workout, WorkoutId};
use fennecpace_sync::merge::{Local, Plan, Step, digest};
use fennecpace_sync::protocol::{ErrorCode, Key, Record, kind};

use super::App;
use super::fields;
use super::history::{self, RunInfo};
use super::settings::Settings;
use super::toasts::ToastKey;
use super::types::Command;
use super::view::ToastTone;
use super::workouts::OTHER_DEVICE;
use crate::ids::guid;
use crate::persist::merge::copy_name;
use crate::persist::sync::SyncFile;
use crate::sync::{
    Account, Answer, Content, Failure, FetchedRun, Item, Page, Report, ServerRequest,
};
use crate::sync::{Restored, records};

pub use screen::{Form, FormWay, SyncIntent};

/// How long after a change here it is sent: a slider moves through many values.
const AFTER_A_CHANGE: Duration = Duration::from_secs(3);

/// How long after a sync the next one is. Who does not want to wait has the button.
const EVERY: Duration = Duration::from_secs(60);

/// How far the time of the last sync in the file may lag, if nothing else in it changed: the
/// disk is not written at every sync.
const TIME_LAG_MS: u64 = 5 * 60 * 1000;

/// How long after the first failure it is tried again; twice as long after each more.
const RETRY: Duration = Duration::from_secs(10);

/// Longest wait after failures: back in the home network, it goes on soon.
const RETRY_MOST: Duration = Duration::from_secs(2 * 60);

/// How often in one sync another device may be faster, before it is left for later.
const ROUNDS: u32 = 5;

/// Most changes handed to the worker at once; it sends as many as fit into a message.
const AT_ONCE: usize = 500;

/// Whether this window syncs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Availability {
    /// There is no place for its file, or another build: not offered.
    #[default]
    None,
    /// Another window of the app does it.
    OtherWindow,
    /// The file is from a newer version, or cannot be read.
    Unreadable,
    /// Yes.
    Here,
}

/// How the last sync ended.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
enum Status {
    /// Well, or none yet.
    #[default]
    Fine,
    /// There is something to take, once the treadmill is let go.
    Waiting,
    /// Not, and why.
    Failed(String),
    /// The server does not know the device any more.
    SignedOut,
    /// An administrator locked the account.
    Locked,
}

/// Something the user has to say before a sync can go on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Question {
    /// Whose settings win at the first sync.
    Prefer,
    /// So many would be deleted here.
    Deletions(usize),
}

/// The sync of this window. See the [module documentation](self).
#[derive(Debug, Clone, Default)]
pub struct Sync {
    available: Availability,
    file: Option<SyncFile>,
    /// `file` as it was last given to the disk.
    written: Option<SyncFile>,
    /// The account of `file`, for the requests.
    account: Option<Arc<Account>>,
    /// The list of runs is read: without it every run would look new.
    runs_ready: bool,
    /// The last number given to a request.
    number: u64,
    /// The request or the writing of runs that the sync under way waits for.
    working: Option<u64>,
    /// The sync under way only looks for news and found none so far: the screen stays still.
    quiet: bool,
    /// The user pressed "Sync now".
    pressed: bool,
    /// They did it with the sheet closed: how it went is said in a toast.
    tell: bool,
    /// What came and is not applied yet.
    page: Option<Page>,
    question: Option<Question>,
    /// The user's answer about many deletions in this page: delete them.
    delete_many: Option<bool>,
    /// How many were deleted here in this sync.
    deleted_so_far: usize,
    /// The list of runs has to be read again, once nothing is under way.
    reload: bool,
    /// Runs of the page that are in their files.
    stored: BTreeMap<RunId, (RunInfo, PathBuf)>,
    /// Conflicts met in this sync.
    rounds: u32,
    /// Failures in a row.
    failures: u32,
    /// Until the next sync.
    wait: Duration,
    /// It is due, but only once the app is idle or something changes here.
    until_idle: bool,
    /// There is something the server does not have yet.
    unsent: bool,
    /// The workouts and runs here when the last sync ended well; `None`: not since the start.
    counts: Option<(usize, usize)>,
    /// Something here may have changed since it was last looked at.
    changed: bool,
    /// `file` has something its copy on the disk has not.
    unsaved: bool,
    /// And that must not wait for the next tick: the app may end before.
    urgent: bool,
    /// The last write of the workouts failed: the state must not get ahead of them.
    workouts_failed: bool,
    /// Look for workouts and runs that are gone without having been deleted.
    recheck: bool,
    /// Runs that cannot be sent now.
    skipped: BTreeSet<Key>,
    status: Status,
    screen: screen::Screen,
}

impl Sync {
    const fn next_number(&mut self) -> u64 {
        self.number = self.number.wrapping_add(1);
        self.number
    }

    /// Whether the device is connected to a server.
    const fn connected(&self) -> bool {
        self.account.is_some()
    }

    /// Whether the server still knows the device, as far as it said.
    fn signed_in(&self) -> bool {
        self.connected() && self.status != Status::SignedOut
    }

    /// Lets go of the sync under way.
    fn drop_work(&mut self) {
        self.working = None;
        self.page = None;
        self.question = None;
        self.delete_many = None;
        self.stored.clear();
    }

    const fn busy(&self) -> bool {
        self.working.is_some() || self.page.is_some()
    }

    /// Whether the screen says that it syncs.
    const fn at_work(&self) -> bool {
        self.working.is_some() && !self.quiet
    }

    fn soon(&mut self, wait: Duration) {
        self.wait = self.wait.min(wait);
    }
}

impl App {
    /// The sync of this window: whether it has one, and what its file holds.
    #[must_use]
    pub fn with_sync(mut self, available: Availability, file: Option<SyncFile>) -> Self {
        self.history.keep_all(file.is_some());
        self.sync.available = available;
        // It may stand in for a damaged one.
        self.sync.unsaved = file.as_ref().is_some_and(|file| file.account.is_none());
        self.sync.account = file
            .as_ref()
            .and_then(|file| file.account.clone())
            .map(Arc::new);
        self.sync.file = file;
        self.sync.recheck = true;
        self
    }

    /// Whether what other devices changed can be taken over now: nothing that uses the settings,
    /// the workouts or the runs is under way. In particular no belt is linked, so the belt
    /// controller is only ever rebuilt at rest, as after an import.
    fn sync_idle(&self) -> bool {
        !self.import_refused()
            && !self.run_on_screen()
            && !self.check.is_open()
            && self.data.idle()
            && self.catalogue.settled()
    }

    /// The driver read the list of runs.
    pub(super) fn sync_runs_ready(&mut self) {
        self.sync.runs_ready = true;
    }

    /// After every input: did something change that other devices get?
    pub(super) fn sync_watch(&mut self) {
        if self.sync.connected() {
            self.sync.changed |= self.out.iter().any(|command| {
                matches!(
                    command,
                    Command::SaveSettings(_)
                        | Command::SaveWorkouts(_)
                        | Command::SaveRun(_)
                        | Command::DeleteRun(_)
                        | Command::RestoreRun(_)
                        | Command::DeleteAllRuns
                )
            });
        }
        if self.sync.urgent {
            self.save_sync();
        }
    }

    /// The store answered a write of the workouts.
    pub(super) fn sync_workouts_saved(&mut self, saved: bool) {
        self.sync.workouts_failed = !saved;
        self.sync.changed |= self.sync.connected();
    }

    /// An import replaced workouts: what it left out was not deleted by the user.
    pub(super) const fn sync_recheck(&mut self) {
        self.sync.recheck = true;
    }

    /// The user deleted this.
    pub(super) fn note_deleted(&mut self, keys: impl IntoIterator<Item = Key>) {
        let now = self.now.0;
        if self.sync.connected()
            && let Some(file) = &mut self.sync.file
        {
            for key in keys {
                file.state.deleted_here(key, now);
            }
            self.sync.unsaved = true;
            self.sync.urgent = true;
            self.sync.changed = true;
        }
    }

    pub(super) fn sync_tick(&mut self, elapsed: Duration) {
        self.sync_screen_tick(elapsed);
        if !self.sync.connected() {
            self.save_sync();
            return;
        }
        self.sync.wait = self.sync.wait.saturating_sub(elapsed);
        if self.sync.reload && self.sync_idle() {
            self.sync.reload = false;
            // Reading the list removes the file its undo needs.
            self.history.dismiss_undo();
            self.out.push(Command::ReloadRuns);
        }
        if self.sync.question.is_some() && !self.sync_idle() {
            // It is asked again when it can be carried out.
            self.sync_wait_for_idle();
        }
        // Nothing during a run: this thread carries Stop.
        if self.run.is_some() || !self.sync.runs_ready || self.safety.due {
            return;
        }
        if self.sync.changed && !self.sync.busy() {
            self.sync.changed = false;
            let local = self.sync_local();
            let now = self.now.0;
            if let Some(file) = &mut self.sync.file {
                file.state.look(&local, now);
                self.sync.unsent = file.state.has_unsent(&local);
                if self.sync.unsent {
                    self.sync.unsaved = true;
                    self.sync.until_idle = false;
                    self.sync.soon(AFTER_A_CHANGE);
                }
            }
        }
        self.save_sync();
        let due = self.sync.wait.is_zero()
            && !self.sync.busy()
            && self.sync.status != Status::SignedOut
            && (!self.sync.until_idle || self.sync_idle());
        if due {
            self.sync_begin();
        }
    }

    /// Stores the state, once what it describes is stored: a state that is ahead would take the
    /// old workouts for a change made here.
    fn save_sync(&mut self) {
        if self.sync.unsaved && !self.sync.workouts_failed && self.catalogue.written() {
            self.sync.unsaved = false;
            self.sync.urgent = false;
            if only_the_time_moved(self.sync.written.as_ref(), self.sync.file.as_ref()) {
                return;
            }
            self.sync.written.clone_from(&self.sync.file);
            self.out
                .push(Command::SaveSync(self.sync.file.clone().map(Box::new)));
        }
    }

    fn sync_begin(&mut self) {
        self.sync.quiet = !std::mem::take(&mut self.sync.pressed)
            && matches!(self.sync.status, Status::Fine | Status::Failed(_))
            && !self.sync.unsent
            && self
                .sync
                .file
                .as_ref()
                .is_some_and(|f| f.synced_ms.is_some());
        self.sync.rounds = 0;
        self.sync.deleted_so_far = 0;
        self.sync.delete_many = None;
        self.sync.skipped.clear();
        self.sync.until_idle = false;
        if self.sync_idle() {
            if std::mem::take(&mut self.sync.recheck) {
                let local = self.sync_local();
                if let Some(file) = &mut self.sync.file {
                    file.state.ask_again_for_missing(&local);
                }
            }
            self.sync_fetch();
        } else {
            self.sync_send();
        }
    }

    fn sync_request(&mut self, request: impl FnOnce(Arc<Account>) -> ServerRequest) {
        let Some(account) = self.sync.account.clone() else {
            return;
        };
        let number = self.sync.next_number();
        self.sync.working = Some(number);
        self.out.push(Command::Sync(number, request(account)));
    }

    /// Asks for what changed on the server; not while it could not be taken.
    fn sync_fetch(&mut self) {
        if !self.sync_idle() {
            self.sync_wait_for_idle();
            return;
        }
        let since = self.sync.file.as_ref().map_or(0, |file| file.state.since());
        self.sync_request(|account| ServerRequest::Changes(account, since));
    }

    fn sync_wait_for_idle(&mut self) {
        self.sync.drop_work();
        self.sync.status = Status::Waiting;
        self.sync.until_idle = true;
        self.sync.wait = Duration::ZERO;
        self.sync_tell(false);
    }

    /// What is here, by content.
    fn sync_local(&self) -> Local {
        let mut local: Local = records::settings(&self.settings)
            .into_iter()
            .chain(self.workout_records())
            .map(|(key, body)| (key, digest(&body)))
            .collect();
        // A run is the same as long as it is there: its content needs no look.
        local.extend(
            self.sync_runs()
                .map(|run| (records::run_key(run.id), String::new())),
        );
        local
    }

    fn workout_records(&self) -> Vec<(Key, String)> {
        let zones = &self.settings.pace_zones;
        self.catalogue
            .saved()
            .iter()
            .filter_map(|workout| {
                let body = records::workout_body(workout, |zone| zones.speed_of(zone).is_some())?;
                Some((records::workout_key(workout.id), body))
            })
            .collect()
    }

    /// The runs other devices get: those of a real treadmill.
    fn sync_runs(&self) -> impl Iterator<Item = &RunInfo> {
        self.history.runs().into_iter().filter(|run| !run.simulated)
    }

    /// Something from the threads.
    pub(super) fn sync_report(&mut self, report: Report) {
        match report {
            Report::NotSaved(why) => {
                self.toasts.push(
                    ToastKey::Sync,
                    "State of the sync not saved",
                    &why,
                    ToastTone::Warning,
                );
            }
            Report::Stored(number, stored) if self.sync.working == Some(number) => {
                self.sync.working = None;
                match stored {
                    Ok(stored) => {
                        self.sync
                            .stored
                            .extend(stored.into_iter().map(|run| (run.0.id, run)));
                        self.sync_take_page();
                    }
                    Err(why) => {
                        self.sync_failed(format!("The runs could not be stored: {why}."));
                    }
                }
            }
            Report::Answer(number, answer) if self.sync.working == Some(number) => {
                self.sync.working = None;
                self.sync_answer(answer);
            }
            Report::Answer(number, answer) => self.sync_screen_answer(number, answer),
            // The device was disconnected meanwhile: the files are found at the next start.
            Report::Stored(number, stored) => self.sync_screen_stored(number, stored),
        }
    }

    fn sync_answer(&mut self, answer: Result<Answer, Failure>) {
        match answer {
            Ok(Answer::Changes(page)) => {
                self.sync.quiet &= page.changes.records.is_empty();
                let known = self
                    .sync
                    .file
                    .as_mut()
                    .is_some_and(|file| file.state.meet(&page.changes.epoch));
                self.sync.unsaved = true;
                if known {
                    self.sync.page = Some(*page);
                    self.sync_take_page();
                } else {
                    // Other data than before: from its start.
                    self.sync_next_round();
                }
            }
            Ok(Answer::Written {
                sent,
                results,
                skipped,
            }) => {
                self.sync.skipped.extend(skipped);
                let conflict = self
                    .sync
                    .file
                    .as_mut()
                    .is_some_and(|file| file.state.sent(&sent, &results));
                self.sync.unsaved = true;
                if conflict {
                    self.sync_next_round();
                } else {
                    self.sync_send();
                }
            }
            Ok(_) => self.sync_failed(screen::text_of(&Failure::NoServer).to_owned()),
            Err(Failure::Refused(ErrorCode::OtherEpoch)) => self.sync_next_round(),
            Err(Failure::Refused(ErrorCode::SignedOut)) => {
                self.sync.drop_work();
                self.sync.status = Status::SignedOut;
            }
            Err(Failure::Refused(ErrorCode::Locked)) => {
                self.sync.drop_work();
                self.sync.status = Status::Locked;
                self.sync.wait = RETRY_MOST;
            }
            Err(failure) => self.sync_failed(screen::text_of(&failure).to_owned()),
        }
    }

    /// Fetches again, a few times at most.
    fn sync_next_round(&mut self) {
        self.sync.rounds += 1;
        if self.sync.rounds > ROUNDS {
            self.sync_failed("Another device is writing. Trying again later.".to_owned());
        } else {
            self.sync_fetch();
        }
    }

    fn sync_failed(&mut self, why: String) {
        self.sync.drop_work();
        self.sync.status = Status::Failed(why);
        let doubled = RETRY.saturating_mul(1 << self.sync.failures.min(8));
        self.sync.failures = self.sync.failures.saturating_add(1);
        self.sync.wait = doubled.min(RETRY_MOST);
        self.sync_tell(false);
    }

    /// Goes on with the page that came: asks what has to be asked, has its runs written, and
    /// then takes it over.
    fn sync_take_page(&mut self) {
        let Some(page) = self.sync.page.take() else {
            return;
        };
        if !self.sync_idle() {
            self.sync_wait_for_idle();
            return;
        }
        let local = self.sync_local();
        let now = self.now.0;
        let here = self.catalogue.saved().len() + self.sync_runs().count();
        let first_differs = self.sync.file.as_ref().is_some_and(|file| !file.settled)
            && page.changes.records.iter().any(|record| {
                record.body.as_deref().is_some_and(|body| {
                    local
                        .get(&record.key)
                        .is_some_and(|mine| *mine != digest(body))
                        && records::with_setting(&self.settings, &record.key, body).is_some()
                })
            });
        let Some(file) = &mut self.sync.file else {
            return;
        };
        file.state.look(&local, now);
        if first_differs {
            self.sync.page = Some(page);
            self.sync.question = Some(Question::Prefer);
            return;
        }
        let plan = file.state.plan(&page.changes, &local);
        if self.sync.delete_many.is_none() && plan.deletes_a_lot(here, self.sync.deleted_so_far) {
            self.sync.question = Some(Question::Deletions(plan.deletions()));
            self.sync.page = Some(page);
            return;
        }
        let missing: Vec<FetchedRun> = plan
            .steps
            .iter()
            .filter_map(|(step, _)| match step {
                Step::Put(key, _) => page.runs.get(key),
                _ => None,
            })
            .filter(|run| !self.sync.stored.contains_key(&run.info.id))
            .cloned()
            .collect();
        if !missing.is_empty() {
            let number = self.sync.next_number();
            self.sync.working = Some(number);
            self.sync.page = Some(page);
            self.out.push(Command::StoreSyncedRuns(number, missing));
            return;
        }
        let since = file.state.since();
        self.sync_apply(&plan);
        if self.sync.delete_many != Some(false) {
            self.sync.deleted_so_far += plan.deletions();
        }
        self.sync.stored.clear();
        self.sync.unsaved = true;
        if page.changes.more {
            if page.changes.until <= since {
                // It would be asked for the same page for ever.
                self.sync_failed(screen::text_of(&Failure::NoServer).to_owned());
                return;
            }
            self.sync_fetch();
        } else {
            if let Some(file) = &mut self.sync.file {
                file.settled = true;
            }
            self.sync_send();
        }
    }

    /// Carries out a plan. Every run it needs is in its file.
    fn sync_apply(&mut self, plan: &Plan) {
        let delete = self.sync.delete_many != Some(false);
        let mut not_taken: Vec<Key> = Vec::new();
        let mut workouts = self.catalogue.saved().to_vec();
        let mut renamed: Vec<(WorkoutId, WorkoutId)> = Vec::new();
        let mut new_settings: Vec<(Key, String)> = Vec::new();
        let mut arrived: Vec<(RunInfo, PathBuf)> = Vec::new();
        let mut gone: Vec<RunId> = Vec::new();
        for (step, _) in &plan.steps {
            let taken = match step {
                Step::Put(key, body) => match key.kind.as_str() {
                    kind::WORKOUT => records::workout_id(key)
                        .and_then(|id| records::workout(id, body))
                        .map(|workout| put(&mut workouts, workout))
                        .is_some(),
                    kind::RUN => records::run_id(key)
                        .and_then(|id| self.sync.stored.remove(&id))
                        .map(|run| arrived.push(run))
                        .is_some(),
                    _ => {
                        new_settings.push((key.clone(), body.clone()));
                        true
                    }
                },
                Step::Delete(key) if delete => {
                    if let Some(id) = records::workout_id(key) {
                        workouts.retain(|w| w.id != id);
                    } else if let Some(id) = records::run_id(key) {
                        gone.push(id);
                    }
                    true
                }
                // Kept: settled as deleted there, so it is sent again.
                Step::Delete(_) => true,
                Step::Rename(from, to, _) => records::workout_id(from)
                    .zip(records::workout_id(to))
                    .map(|(from, to)| {
                        rename(&mut workouts, from, to);
                        renamed.push((from, to));
                    })
                    .is_some(),
                Step::KeepCopy(_, body) => records::workout(WorkoutId::from_u128(guid()), body)
                    .map(|theirs| workouts.push(copy_of(theirs)))
                    .is_some(),
                Step::PutKeepingMine(key, body) => records::workout_id(key)
                    .and_then(|id| records::workout(id, body))
                    .map(|theirs| {
                        if let Some(mine) = workouts.iter().find(|w| w.id == theirs.id).cloned() {
                            workouts.push(copy_of(Workout {
                                id: WorkoutId::from_u128(guid()),
                                ..mine
                            }));
                        }
                        put(&mut workouts, theirs);
                    })
                    .is_some(),
            };
            if !taken {
                not_taken.push(key_of(step).clone());
            }
        }
        // Those held from before may fit by now.
        let held: Vec<Record> = self.sync.file.as_ref().map_or_else(Vec::new, |file| {
            file.state
                .held()
                .filter(|record| {
                    record.key.kind == kind::SETTING
                        && new_settings.iter().all(|(key, _)| *key != record.key)
                })
                .cloned()
                .collect()
        });
        new_settings.extend(
            held.iter()
                .filter_map(|record| Some((record.key.clone(), record.body.clone()?))),
        );
        let (settings, refused) = with_settings(&self.settings, new_settings);
        if let Some(file) = &mut self.sync.file {
            not_taken.extend(refused.iter().cloned());
            file.state.finished(plan, &not_taken);
            for record in held.iter().filter(|r| !refused.contains(&r.key)) {
                file.state.done(record);
            }
        }
        self.sync_take_settings(settings);
        if workouts != self.catalogue.saved() {
            self.sync_take_workouts(workouts, &renamed);
        }
        if !(arrived.is_empty() && gone.is_empty()) {
            self.sync_take_runs(arrived, &gone);
        }
    }

    /// Settings from another device enter as those of an imported file.
    fn sync_take_settings(&mut self, settings: Settings) {
        if settings == self.settings {
            return;
        }
        let voice_was_on = self.voice_on();
        self.settings = settings.sanitized();
        self.settings_replaced(voice_was_on);
        self.follow_voice();
        self.sync_zones();
    }

    fn sync_take_workouts(&mut self, workouts: Vec<Workout>, renamed: &[(WorkoutId, WorkoutId)]) {
        self.catalogue.synced(workouts, renamed);
        self.sync_zones();
        self.save_workouts();
    }

    fn sync_take_runs(&mut self, arrived: Vec<(RunInfo, PathBuf)>, gone: &[RunId]) {
        for id in gone {
            self.history.remove(*id);
            self.out.push(Command::RemoveRun(*id));
        }
        self.history
            .loaded(arrived.iter().map(|(info, _)| info.clone()).collect());
        if !arrived.is_empty() {
            self.out.push(Command::AdoptRuns(arrived));
        }
        self.want_series();
    }

    /// Sends what changed here; without anything the sync is over.
    fn sync_send(&mut self) {
        if self.run.is_some() {
            // Nothing during a run: the rest goes after it.
            self.sync.drop_work();
            self.sync.wait = Duration::ZERO;
            return;
        }
        let local = self.sync_local();
        let now = self.now.0;
        let idle = self.sync_idle();
        let Some(file) = &mut self.sync.file else {
            return;
        };
        file.state.look(&local, now);
        let mut out = file.state.outgoing(&local, now);
        out.retain(|out| !self.sync.skipped.contains(&out.key));
        out.truncate(AT_ONCE);
        let epoch = file.state.epoch().to_owned();
        if out.is_empty() || epoch.is_empty() {
            if !idle {
                self.sync_wait_for_idle();
                return;
            }
            let first = file.synced_ms.replace(now).is_none();
            self.sync.status = Status::Fine;
            self.sync.failures = 0;
            self.sync.unsaved = true;
            self.sync.unsent = false;
            self.sync.wait = EVERY;
            self.sync.counts = Some((self.catalogue.saved().len(), self.sync_runs().count()));
            self.sync_tell(first);
            return;
        }
        self.sync.quiet = false;
        let mut texts: BTreeMap<Key, String> = records::settings(&self.settings)
            .into_iter()
            .chain(self.workout_records())
            .collect();
        let items: Vec<Item> = out
            .into_iter()
            .map(|out| {
                let content = if !out.needs_body() {
                    Content::Deleted
                } else if let Some(id) = records::run_id(&out.key) {
                    Content::Run(id)
                } else {
                    Content::Text(texts.remove(&out.key).unwrap_or_default())
                };
                Item { out, content }
            })
            .collect();
        self.sync_request(|account| ServerRequest::Write(account, epoch, items));
    }

    /// The device is in an account: everything is compared from the start. Back in the same one,
    /// it goes on where it was.
    fn sync_connected(&mut self, account: Account) {
        let same = |old: &Account| {
            old.address == account.address && old.username.eq_ignore_ascii_case(&account.username)
        };
        let file = match self.sync.file.take() {
            Some(mut file) if file.account.as_ref().is_some_and(same) => {
                file.account = Some(account.clone());
                file
            }
            _ => SyncFile::new(Some(account.clone())),
        };
        self.sync.drop_work();
        self.sync.file = Some(file);
        self.sync.account = Some(Arc::new(account));
        self.sync.counts = None;
        self.sync.unsent = false;
        self.sync.status = Status::Fine;
        self.sync.failures = 0;
        self.sync.wait = Duration::ZERO;
        self.sync.unsaved = true;
        // Every run counts from now on, also those beyond the usual limit: the list is read
        // again and the sync starts with it.
        self.sync.runs_ready = false;
        self.sync.reload = true;
        self.history.keep_all(true);
        self.out.push(Command::KeepAllRuns(true));
    }

    /// The device leaves its account. Everything stays here.
    fn sync_disconnect(&mut self) {
        let Some(account) = self.sync.account.take() else {
            return;
        };
        self.sync.drop_work();
        self.sync.status = Status::Fine;
        if std::mem::take(&mut self.sync.reload) {
            self.sync.runs_ready = true;
        }
        // It is not needed for the rest: without an answer the account's list keeps the device
        // until it is removed there.
        let number = self.sync.next_number();
        self.out
            .push(Command::Sync(number, ServerRequest::Leave(account)));
        // More runs than are kept without a server: they stay.
        let keep = self.history.len() > history::MAX_RUNS;
        self.sync.file = keep.then(|| SyncFile::new(None));
        self.sync.unsaved = true;
        self.history.keep_all(keep);
        self.out.push(Command::KeepAllRuns(keep));
    }

    /// The speed or incline limit of another device that waits for the user's word here.
    fn held_limit(&self) -> Option<(&Record, i64)> {
        self.sync
            .account
            .as_ref()
            .and(self.sync.file.as_ref())?
            .state
            .held()
            .find_map(|record| {
                let body = record.body.as_deref()?;
                let asked = records::raises_a_limit(&self.settings, &record.key, body)?;
                records::with_setting(&self.settings, &record.key, body)?;
                Some((record, asked))
            })
    }

    /// The user's word on it: take it, or keep this device's, which then goes to the others.
    fn answer_limit(&mut self, take: bool) {
        let Some(record) = self.held_limit().map(|(record, _)| record.clone()) else {
            return;
        };
        if take {
            // The limits belong to the belt controller while a treadmill is connected.
            if self.import_refused() {
                return;
            }
            let body = record.body.as_deref().unwrap_or_default();
            if let Some(settings) = records::with_setting(&self.settings, &record.key, body) {
                self.sync_take_settings(settings);
            }
        }
        if let Some(file) = &mut self.sync.file {
            file.state.done(&record);
        }
        self.sync.unsaved = true;
        self.sync.changed = true;
    }

    /// A limit the user changed here by hand to at least the one that waits settles it.
    pub(super) fn sync_limit_changed(&mut self) {
        let (settings, Some(file)) = (&self.settings, &mut self.sync.file) else {
            return;
        };
        let settled: Vec<Record> = file
            .state
            .held()
            .filter(|record| {
                [records::CAP_SPEED, records::CAP_INCLINE, records::RAMP_RATE]
                    .contains(&record.key.id.as_str())
                    && record.body.as_deref().is_some_and(|body| {
                        body.parse::<i64>().is_ok()
                            && records::raises_a_limit(settings, &record.key, body).is_none()
                    })
            })
            .cloned()
            .collect();
        for record in settled {
            file.state.done(&record);
            self.sync.unsaved = true;
        }
    }

    /// A deleted workout or run came back from the server; the next sync sends it to the others.
    fn sync_bring_back(&mut self, key: &Key, back: Restored) -> bool {
        match back {
            Restored::Workout(body) => {
                let Some(workout) =
                    records::workout_id(key).and_then(|id| records::workout(id, &body))
                else {
                    return false;
                };
                let mut workouts = self.catalogue.saved().to_vec();
                put(&mut workouts, workout);
                self.sync_take_workouts(workouts, &[]);
            }
            Restored::Run(run) => {
                let number = self.sync.next_number();
                self.sync.screen.storing = Some(number);
                self.out.push(Command::StoreSyncedRuns(number, vec![*run]));
            }
        }
        true
    }
}

/// Whether the file on the disk is as good as this one: a little older, but the same.
fn only_the_time_moved(written: Option<&SyncFile>, file: Option<&SyncFile>) -> bool {
    let (Some(written), Some(file)) = (written, file) else {
        return false;
    };
    let (Some(before), Some(now)) = (written.synced_ms, file.synced_ms) else {
        return false;
    };
    now.abs_diff(before) < TIME_LAG_MS
        && written.settled == file.settled
        && written.state == file.state
        && written.account == file.account
}

fn key_of(step: &Step) -> &Key {
    match step {
        Step::Put(key, _)
        | Step::Delete(key)
        | Step::Rename(_, key, _)
        | Step::KeepCopy(key, _)
        | Step::PutKeepingMine(key, _) => key,
    }
}

/// Puts a workout in the place of the one with its id, or at the end.
fn put(workouts: &mut Vec<Workout>, workout: Workout) {
    match workouts.iter_mut().find(|w| w.id == workout.id) {
        Some(place) => *place = workout,
        None => workouts.push(workout),
    }
}

fn rename(workouts: &mut [Workout], from: WorkoutId, to: WorkoutId) {
    if let Some(workout) = workouts.iter_mut().find(|w| w.id == from) {
        workout.id = to;
    }
}

fn copy_of(workout: Workout) -> Workout {
    Workout {
        name: copy_name(&workout.name, OTHER_DEVICE),
        ..workout
    }
}

/// `settings` with these, and the keys of those that were not taken: a raised limit, or a value
/// this version cannot keep. One value can need another one first, so they are gone through
/// until nothing more fits.
fn with_settings(settings: &Settings, mut new: Vec<(Key, String)>) -> (Settings, Vec<Key>) {
    let mut result = settings.clone();
    loop {
        let before = new.len();
        new.retain(|(key, body)| {
            if records::raises_a_limit(settings, key, body).is_some() {
                return true;
            }
            match records::with_setting(&result, key, body) {
                Some(changed) => {
                    result = changed;
                    false
                }
                None => true,
            }
        });
        if new.len() == before {
            return (result, new.into_iter().map(|(key, _)| key).collect());
        }
    }
}

/// A limit's value in words.
fn limit_text(key: &Key, value: i64, settings: &Settings) -> String {
    if key.id == records::RAMP_RATE {
        fields::ramp_rate_label(u16::try_from(value).unwrap_or(u16::MAX), settings.units)
    } else if key.id == records::CAP_SPEED {
        let speed = Speed::from_centi_kmh(u16::try_from(value).unwrap_or(u16::MAX));
        fields::speed_label(speed, settings.units)
    } else {
        let incline = Incline::from_deci_percent(i16::try_from(value).unwrap_or(i16::MAX));
        fields::incline_label(incline)
    }
}
