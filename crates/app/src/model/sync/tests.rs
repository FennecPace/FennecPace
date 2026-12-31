//! The model's side of the sync, with a server that is only a list of pages.

#![expect(
    clippy::expect_used,
    clippy::panic,
    reason = "test code: a failed expectation is a failed test"
)]

use fennecpace_sync::merge::Outgoing;
use fennecpace_sync::protocol::{Changes, Device, DeviceInfo, Written};

use super::super::tests::{Rig, agreed, rig_settings, secs};
use super::super::types::{Input, UiIntent};
use super::super::view::View;
use super::*;
use crate::sync::Secret;
use fennecpace_core::workout::model::{Block, Step as StepOf, StepEnd, StepKind, Target};

/// The content of a workout "Hills".
fn hills() -> String {
    let step = StepOf {
        kind: StepKind::Work,
        end: StepEnd::Time(secs(60)),
        target: Target::Speed(Speed::from_centi_kmh(900)),
        incline: None,
        note: None,
        route: None,
    };
    let workout = Workout {
        id: WorkoutId::from_u128(1),
        name: "Hills".to_owned(),
        blocks: vec![Block::Step(step)],
    };
    records::workout_body(&workout, |_| false).expect("a body")
}

fn account() -> Account {
    Account {
        address: "https://nas.local".to_owned(),
        fingerprint: None,
        username: "ada".to_owned(),
        token: Secret::new("t"),
    }
}

/// A connected device whose first sync is over.
fn rig() -> Rig {
    let mut file = SyncFile::new(Some(account()));
    file.settled = true;
    with_file(file)
}

fn with_file(file: SyncFile) -> Rig {
    let mut rig = Rig::new(fennecpace_sim::SimConfig::default());
    rig.app = App::new(agreed(rig_settings()), Some("simulated-treadmill"))
        .with_sync(Availability::Here, Some(file));
    rig.input(Input::RunsLoaded(Vec::new()));
    rig
}

/// The last request, with its number.
fn asked(rig: &Rig) -> Option<(u64, ServerRequest)> {
    rig.commands.iter().rev().find_map(|command| match command {
        Command::Sync(number, request) => Some((*number, request.clone())),
        _ => None,
    })
}

fn requests(rig: &Rig) -> usize {
    rig.commands
        .iter()
        .filter(|command| matches!(command, Command::Sync(..)))
        .count()
}

fn answers(rig: &mut Rig, answer: Result<Answer, Failure>) {
    let (number, _) = asked(rig).expect("a request");
    rig.input(Input::Sync(Report::Answer(number, answer)));
}

fn record(kind: &str, id: &str, rev: u64, body: Option<&str>) -> Record {
    Record {
        key: Key::new(kind, id),
        rev,
        changed_ms: 1,
        body: body.map(str::to_owned),
    }
}

fn page(records: Vec<Record>) -> Result<Answer, Failure> {
    let until = records.iter().map(|r| r.rev).max().unwrap_or(0);
    Ok(Answer::Changes(Box::new(Page {
        changes: Changes {
            epoch: "a.1".to_owned(),
            records,
            until,
            more: false,
        },
        runs: BTreeMap::new(),
    })))
}

/// The user's answer to the question shown.
fn answer(rig: &mut Rig, yes: bool) {
    let [_, text, ..] = rig.view().sync.question;
    rig.ui(UiIntent::Sync(SyncIntent::Answer(yes, text)));
}

/// The answer to the first request of a device.
fn first_page(rig: &mut Rig, records: Vec<Record>) {
    rig.advance(secs(1));
    answers(rig, page(records));
}

/// The server stores all that is sent, until nothing more comes. What was sent.
fn stores_all(rig: &mut Rig) -> Vec<(Key, Content)> {
    let mut all = Vec::new();
    let mut last = 0;
    while let Some((number, ServerRequest::Write(_, _, items))) =
        asked(rig).filter(|(n, _)| *n != last)
    {
        last = number;
        let mut sent: Vec<Outgoing> = Vec::new();
        for Item { mut out, content } in items {
            let _ = out.with(match &content {
                Content::Deleted => None,
                Content::Text(text) => Some(text.clone()),
                _ => Some(String::new()),
            });
            all.push((out.key.clone(), content));
            sent.push(out);
        }
        let results = vec![Written::Stored(1000 + number); sent.len()];
        answers(
            rig,
            Ok(Answer::Written {
                sent,
                results,
                skipped: Vec::new(),
            }),
        );
    }
    all
}

fn id(n: u32) -> String {
    format!("{n:032x}")
}

fn workout_names(view: &View) -> Vec<String> {
    view.workouts
        .workouts
        .iter()
        .map(|w| w.name.clone())
        .collect()
}

#[test]
fn nothing_is_asked_before_the_user_connects() {
    let mut rig = Rig::new(fennecpace_sim::SimConfig::default());
    rig.app = App::new(agreed(rig_settings()), None).with_sync(Availability::Here, None);
    rig.input(Input::RunsLoaded(Vec::new()));
    rig.ui(UiIntent::ChangeCapSpeed(1));
    rig.ui(UiIntent::Sync(SyncIntent::Now));
    rig.advance(secs(600));
    assert_eq!(requests(&rig), 0);
    assert!(rig.view().sync.offered);
}

#[test]
fn nothing_is_asked_before_the_runs_are_listed() {
    let mut rig = Rig::new(fennecpace_sim::SimConfig::default());
    rig.app = App::new(agreed(rig_settings()), None)
        .with_sync(Availability::Here, Some(SyncFile::new(Some(account()))));
    rig.advance(secs(10));
    assert_eq!(requests(&rig), 0);
    rig.input(Input::RunsLoaded(Vec::new()));
    rig.advance(secs(1));
    assert_eq!(requests(&rig), 1);
}

#[test]
fn a_new_workout_arrives_and_is_not_sent_back() {
    let mut rig = rig();
    first_page(
        &mut rig,
        vec![record(kind::WORKOUT, &id(7), 1, Some(&hills()))],
    );
    assert_eq!(workout_names(&rig.view()), ["Hills"]);
    let sent = stores_all(&mut rig);
    assert!(!sent.is_empty(), "the settings of this device");
    assert!(sent.iter().all(|(key, _)| key.kind == kind::SETTING));
    let view = rig.view();
    assert!(view.sync.in_step && !view.sync.trouble);
    assert_eq!(view.sync.headline, "Everything is synced");
    assert!(
        view.sync
            .status
            .starts_with("1 workout, 0 runs and your settings. Last synced"),
        "{}",
        view.sync.status
    );
    assert!(view.sync.row.starts_with("Everything is synced. 1 workout"));
    assert!(
        view.notices
            .toasts
            .iter()
            .any(|t| t.title == "Everything is synced"),
        "the first sync says so over every page"
    );
    let before = requests(&rig);
    rig.advance(EVERY - secs(2));
    assert_eq!(requests(&rig), before);
    rig.advance(secs(3));
    assert_eq!(requests(&rig), before + 1, "by itself");
}

fn saves(rig: &Rig) -> usize {
    rig.commands
        .iter()
        .filter(|c| matches!(c, Command::SaveSync(_)))
        .count()
}

#[test]
fn looking_for_news_without_any_leaves_screen_and_disk_alone() {
    let mut rig = with_workouts(1);
    rig.advance(secs(1));
    let saved = saves(&rig);
    for _ in 0..3 {
        rig.advance(EVERY + secs(1));
        let view = rig.view();
        assert!(asked(&rig).is_some());
        assert!(view.sync.in_step && !view.sync.syncing);
        answers(&mut rig, page(Vec::new()));
        rig.advance(secs(1));
    }
    assert_eq!(saves(&rig), saved);
    // The time of the last sync is stored now and then.
    for _ in 0..(TIME_LAG_MS / 1000 / EVERY.as_secs()) {
        rig.advance(EVERY + secs(1));
        answers(&mut rig, page(Vec::new()));
    }
    rig.advance(secs(1));
    assert_eq!(saves(&rig), saved + 1);
}

#[test]
fn a_deletion_elsewhere_arrives_by_itself_and_a_pressed_sync_shows() {
    let mut rig = with_workouts(1);
    rig.advance(EVERY + secs(1));
    answers(
        &mut rig,
        page(vec![record(kind::WORKOUT, &id(1), 2000, None)]),
    );
    assert!(rig.app.catalogue().saved().is_empty());
    rig.advance(secs(1));
    rig.ui(UiIntent::Sync(SyncIntent::Now));
    rig.advance(secs(1));
    assert!(rig.view().sync.syncing);
}

#[test]
fn a_sync_asked_for_outside_the_sheet_says_how_it_went() {
    let mut rig = with_workouts(1);
    let said = |rig: &Rig, headline: &str| {
        rig.view()
            .notices
            .toasts
            .iter()
            .any(|toast| toast.title == headline)
    };
    rig.advance(secs(60));
    assert!(!said(&rig, "Everything is synced"));
    answers(&mut rig, page(Vec::new()));
    assert!(
        !said(&rig, "Everything is synced"),
        "one by itself says nothing"
    );
    rig.ui(UiIntent::Sync(SyncIntent::Now));
    rig.advance(secs(1));
    answers(&mut rig, page(Vec::new()));
    assert!(said(&rig, "Everything is synced"));
}

#[test]
fn the_wait_after_a_failure_doubles_up_to_its_limit() {
    let mut rig = rig();
    rig.advance(secs(1));
    let mut wait = RETRY;
    for _ in 0..8 {
        answers(&mut rig, Err(Failure::Offline));
        let before = requests(&rig);
        rig.advance_by(wait - secs(1), secs(1));
        assert_eq!(requests(&rig), before, "{wait:?}");
        rig.advance_by(secs(2), secs(1));
        assert_eq!(requests(&rig), before + 1, "{wait:?}");
        wait = (wait * 2).min(RETRY_MOST);
    }
    assert_eq!(wait, RETRY_MOST);
    // A signed-out device asks only when told to.
    answers(&mut rig, Err(Failure::Refused(ErrorCode::SignedOut)));
    let before = requests(&rig);
    rig.advance_by(RETRY_MOST * 2, secs(1));
    assert_eq!(requests(&rig), before);
    assert!(!rig.view().sync.signed_in && rig.view().sync.connected);
}

#[test]
fn what_arrives_with_a_treadmill_connected_waits_and_the_caps_stay() {
    let mut rig = rig();
    rig.advance(secs(1));
    rig.connect();
    let caps = rig.app.belt().caps();
    let lower = record(kind::SETTING, records::CAP_SPEED, 1, Some("600"));
    answers(&mut rig, page(vec![lower.clone()]));
    rig.advance(secs(2));
    assert_eq!(rig.app.settings().cap_speed, rig_settings().cap_speed);
    assert_eq!(rig.app.belt().caps(), caps);
    let before = requests(&rig);
    rig.advance(secs(60));
    assert_eq!(requests(&rig), before, "no asking in vain");
    rig.ui(UiIntent::Disconnect("simulator".to_owned()));
    rig.advance(secs(1));
    answers(&mut rig, page(vec![lower]));
    assert_eq!(rig.app.settings().cap_speed, 600);
}

#[test]
fn nothing_is_asked_during_a_run() {
    let mut rig = rig();
    rig.connect();
    rig.ui(UiIntent::StartFreeRun);
    rig.advance(secs(5));
    assert!(rig.app.run_is_open());
    let before = requests(&rig);
    rig.ui(UiIntent::Sync(SyncIntent::Now));
    rig.advance(secs(400));
    assert_eq!(requests(&rig), before);
}

#[test]
fn a_raised_limit_waits_and_a_lower_one_does_not() {
    let mut rig = rig();
    let now = rig_settings().cap_speed;
    let raised = (now + 100).to_string();
    first_page(
        &mut rig,
        vec![
            record(kind::SETTING, records::CAP_SPEED, 1, Some(&raised)),
            record(kind::SETTING, records::CAP_INCLINE, 2, Some("20")),
        ],
    );
    assert_eq!(rig.app.settings().cap_speed, now);
    assert_eq!(rig.app.settings().cap_incline, 20);
    let sent = stores_all(&mut rig);
    assert!(sent.iter().all(|(key, _)| key.id != records::CAP_SPEED));
    // Not while a treadmill is connected, not even with a yes.
    rig.connect();
    answer(&mut rig, true);
    assert_eq!(rig.app.settings().cap_speed, now);
    rig.ui(UiIntent::Disconnect("simulator".to_owned()));
    answer(&mut rig, true);
    assert_eq!(rig.app.settings().cap_speed, now + 100);
    assert!(rig.view().sync.question[0].is_empty());
}

#[test]
fn the_account_or_the_device_wins_as_the_user_says() {
    for account_wins in [true, false] {
        let mut rig = with_file(SyncFile::new(Some(account())));
        let mine = rig.app.settings().lap_sound;
        let theirs = (!mine).to_string();
        first_page(
            &mut rig,
            vec![record(kind::SETTING, "lap-sound", 1, Some(&theirs))],
        );
        assert_eq!(rig.view().sync.question[0], "Whose settings?");
        assert_eq!(rig.app.settings().lap_sound, mine, "not before the answer");
        answer(&mut rig, account_wins);
        assert_eq!(rig.app.settings().lap_sound == mine, !account_wins);
        let sent = stores_all(&mut rig);
        assert_eq!(
            sent.iter().any(|(key, _)| key.id == "lap-sound"),
            !account_wins
        );
    }
}

/// A device that has `n` workouts, all of them on the server.
fn with_workouts(n: u32) -> Rig {
    let mut rig = rig();
    let list = (1..=n)
        .map(|i| record(kind::WORKOUT, &id(i), u64::from(i), Some(&hills())))
        .collect();
    first_page(&mut rig, list);
    stores_all(&mut rig);
    rig
}

fn deletes(rig: &mut Rig, n: u32) {
    rig.ui(UiIntent::Sync(SyncIntent::Now));
    rig.advance(secs(1));
    let gone = (1..=n)
        .map(|i| record(kind::WORKOUT, &id(i), 5000 + u64::from(i), None))
        .collect();
    answers(rig, page(gone));
}

#[test]
fn many_deletions_are_asked_about_first() {
    let few = u32::try_from(fennecpace_sync::merge::MANY_DELETIONS).expect("small");
    let mut rig = with_workouts(few);
    deletes(&mut rig, few);
    assert_eq!(rig.app.catalogue().saved().len(), 0, "so few are not");

    for delete in [true, false] {
        let mut rig = with_workouts(few + 1);
        deletes(&mut rig, few + 1);
        assert_eq!(rig.view().sync.question[0], "Delete here too?");
        assert_eq!(rig.app.catalogue().saved().len(), few as usize + 1);
        answer(&mut rig, delete);
        let sent = stores_all(&mut rig);
        let kept = if delete { 0 } else { few as usize + 1 };
        assert_eq!(rig.app.catalogue().saved().len(), kept);
        assert_eq!(sent.len(), kept, "what is kept goes back to the others");
    }
}

#[test]
fn a_deletion_is_sent_and_an_undone_one_is_not() {
    let mut rig = with_workouts(2);
    rig.commands.clear();
    rig.ui(UiIntent::DeleteWorkout(0));
    assert!(
        rig.commands
            .iter()
            .any(|c| matches!(c, Command::SaveSync(_))),
        "written at once: the app may end now"
    );
    rig.advance(AFTER_A_CHANGE + secs(1));
    answers(&mut rig, page(Vec::new()));
    assert_eq!(
        stores_all(&mut rig),
        [(Key::new(kind::WORKOUT, id(1)), Content::Deleted)]
    );
    rig.ui(UiIntent::DeleteWorkout(0));
    rig.ui(UiIntent::UndoDelete);
    rig.advance(EVERY + secs(1));
    assert_eq!(stores_all(&mut rig), []);
    answers(&mut rig, page(Vec::new()));
    assert_eq!(stores_all(&mut rig), []);
}

#[test]
fn what_is_missing_without_a_deletion_comes_back() {
    let mut rig = with_workouts(1);
    rig.advance(secs(1));
    let file = rig
        .commands
        .iter()
        .rev()
        .find_map(|command| match command {
            Command::SaveSync(Some(file)) => Some((**file).clone()),
            _ => None,
        })
        .expect("saved");
    // The next start finds the state, but the workouts' file was damaged.
    let mut rig = with_file(file);
    rig.advance(secs(1));
    answers(
        &mut rig,
        page(vec![record(kind::WORKOUT, &id(1), 1, Some(&hills()))]),
    );
    assert_eq!(workout_names(&rig.view()), ["Hills"]);
    assert!(
        stores_all(&mut rig)
            .iter()
            .all(|(_, content)| *content != Content::Deleted)
    );
}

#[test]
fn content_of_a_newer_app_is_left_alone() {
    let mut rig = with_workouts(1);
    rig.ui(UiIntent::Sync(SyncIntent::Now));
    rig.advance(secs(1));
    let newer = hills().replace("\"version\":1", "\"version\":99");
    answers(
        &mut rig,
        page(vec![
            record(kind::WORKOUT, &id(1), 5000, Some(&newer)),
            record(kind::SETTING, "a-new-one", 5001, Some("1")),
            record("shoe", "a", 5002, Some("{}")),
        ]),
    );
    assert_eq!(stores_all(&mut rig), [], "nothing is sent over it");
    assert_eq!(rig.app.catalogue().saved().len(), 1);
    assert!(!rig.view().sync.trouble);
}

#[test]
fn unsaved_changes_outlive_a_sync() {
    let mut rig = with_workouts(1);
    rig.ui(UiIntent::SelectWorkout(0));
    rig.ui(UiIntent::RenameWorkout(0, "Mine".to_owned()));
    rig.ui(UiIntent::Sync(SyncIntent::Now));
    rig.advance(secs(1));
    let other = hills().replace("Hills", "Theirs");
    answers(
        &mut rig,
        page(vec![record(kind::WORKOUT, &id(1), 5000, Some(&other))]),
    );
    let view = rig.view();
    assert_eq!(workout_names(&view), ["Theirs", "Mine (other device)"]);
    assert!(rig.app.catalogue().selected_is_new());

    // The one behind the changes is deleted: they are a new workout.
    let mut rig = with_workouts(2);
    rig.ui(UiIntent::SelectWorkout(1));
    rig.ui(UiIntent::RenameWorkout(1, "Mine".to_owned()));
    rig.ui(UiIntent::Sync(SyncIntent::Now));
    rig.advance(secs(1));
    answers(
        &mut rig,
        page(vec![record(kind::WORKOUT, &id(2), 5000, None)]),
    );
    assert_eq!(workout_names(&rig.view()), ["Hills", "Mine"]);
}

#[test]
fn others_that_are_always_faster_end_the_sync_for_now() {
    let mut rig = rig();
    first_page(&mut rig, Vec::new());
    for round in 0..=ROUNDS {
        let Some((_, ServerRequest::Write(_, _, items))) = asked(&rig) else {
            panic!("nothing sent in round {round}");
        };
        let sent: Vec<Outgoing> = items.into_iter().map(|item| item.out).collect();
        let results = vec![Written::Conflict; sent.len()];
        answers(
            &mut rig,
            Ok(Answer::Written {
                sent,
                results,
                skipped: Vec::new(),
            }),
        );
        if rig.view().sync.trouble {
            assert_eq!(round, ROUNDS);
            return;
        }
        answers(&mut rig, page(Vec::new()));
    }
    panic!("it never gives up");
}

#[test]
fn a_sign_in_the_user_did_not_wait_for_is_taken_back() {
    let mut rig = Rig::new(fennecpace_sim::SimConfig::default());
    rig.app = App::new(agreed(rig_settings()), None).with_sync(Availability::Here, None);
    rig.ui(UiIntent::Sync(SyncIntent::Open));
    rig.ui(UiIntent::Sync(SyncIntent::Connect(Form {
        address: "nas.local".to_owned(),
        code: Secret::new("ABCD"),
        ..Form::default()
    })));
    let (number, _) = asked(&rig).expect("asked");
    rig.ui(UiIntent::Sync(SyncIntent::Close));
    rig.input(Input::Sync(Report::Answer(
        number,
        Ok(Answer::Connected(Box::new(account()), None)),
    )));
    assert!(!rig.view().sync.connected);
    assert!(matches!(asked(&rig), Some((_, ServerRequest::Leave(_)))));
}

#[test]
fn apps_and_browsers_are_two_groups_and_remove_means_the_row_shown() {
    use super::super::view::SyncGroup::{Apps, Browsers, None as Same};
    let mut rig = rig();
    first_page(&mut rig, Vec::new());
    let device = |id: &str, platform: &str| Device {
        id: id.to_owned(),
        info: DeviceInfo {
            name: id.to_owned(),
            platform: platform.to_owned(),
            install: None,
        },
        last_seen_ms: 0,
        this: false,
    };
    rig.ui(UiIntent::Sync(SyncIntent::Open));
    rig.ui(UiIntent::Sync(SyncIntent::Devices));
    let mixed = vec![
        device("firefox", "web"),
        device("phone", "android"),
        device("edge", "web"),
        device("desk", "linux"),
    ];
    answers(&mut rig, Ok(Answer::Devices(mixed)));
    let rows: Vec<_> = rig
        .view()
        .sync
        .devices
        .into_iter()
        .map(|row| (row.title, row.starts))
        .collect();
    let expected = [
        ("phone", Apps),
        ("desk", Same),
        ("firefox", Browsers),
        ("edge", Same),
    ];
    assert_eq!(
        rows,
        expected.map(|(title, starts)| (title.to_owned(), starts))
    );
    rig.ui(UiIntent::Sync(SyncIntent::RemoveDevice(2)));
    rig.ui(UiIntent::Sync(SyncIntent::Confirm(true)));
    assert!(
        matches!(asked(&rig), Some((_, ServerRequest::RemoveDevice(_, id))) if id == "firefox")
    );
}

#[test]
fn a_missing_field_is_said_at_the_field() {
    use super::super::view::SyncError;
    let mut rig = Rig::new(fennecpace_sim::SimConfig::default());
    rig.app = App::new(agreed(rig_settings()), None).with_sync(Availability::Here, None);
    rig.ui(UiIntent::Sync(SyncIntent::Open));
    let form = |way, address: &str, code: &str, username: &str, password: &str| Form {
        way,
        address: address.to_owned(),
        code: Secret::new(code),
        username: username.to_owned(),
        password: Secret::new(password),
        ..Form::default()
    };
    for (form, field) in [
        (
            form(FormWay::Code, "http://nas", "A", "", ""),
            SyncError::Address,
        ),
        (form(FormWay::Code, "nas", " ", "", ""), SyncError::Code),
        (form(FormWay::Password, "nas", "", "", "p"), SyncError::Name),
        (
            form(FormWay::Password, "nas", "", "ada", ""),
            SyncError::Password,
        ),
        (form(FormWay::Link, "nas", "A", "ada", "p"), SyncError::Link),
    ] {
        rig.ui(UiIntent::Sync(SyncIntent::Connect(form)));
        assert_eq!(rig.view().sync.error, field);
        assert_eq!(requests(&rig), 0);
    }
}

#[test]
fn a_faster_ramp_waits_like_a_raised_limit() {
    let mut rig = rig();
    let now = rig.app.settings().ramp_rate;
    let faster = record(
        kind::SETTING,
        records::RAMP_RATE,
        1,
        Some(&(now + 10).to_string()),
    );
    first_page(&mut rig, vec![faster]);
    assert_eq!(rig.app.settings().ramp_rate, now);
    assert_eq!(rig.view().sync.question[0], "Change speed faster?");
    // Set here by hand to as much: there is nothing left to ask.
    rig.ui(UiIntent::ChangeRampRate(10));
    assert!(rig.app.settings().ramp_rate >= now + 10);
    assert!(rig.view().sync.question[0].is_empty());
}

#[test]
fn an_answer_counts_only_for_the_question_it_was_given_to() {
    let few = u32::try_from(fennecpace_sync::merge::MANY_DELETIONS).expect("small");
    let mut rig = with_workouts(few + 1);
    deletes(&mut rig, few + 1);
    rig.ui(UiIntent::Sync(SyncIntent::Answer(
        true,
        "Another device raised it to 14.0 km/h.".to_owned(),
    )));
    assert_eq!(rig.view().sync.question[0], "Delete here too?");
    assert_eq!(rig.app.catalogue().saved().len(), few as usize + 1);
}

#[test]
fn a_question_waits_while_a_treadmill_is_connected() {
    let few = u32::try_from(fennecpace_sync::merge::MANY_DELETIONS).expect("small");
    let mut rig = with_workouts(few + 1);
    deletes(&mut rig, few + 1);
    rig.connect();
    rig.advance(secs(1));
    assert!(rig.view().sync.question[0].is_empty());
    assert_eq!(rig.app.catalogue().saved().len(), few as usize + 1);
}

#[test]
fn a_workout_held_from_a_newer_app_is_let_go_with_a_readable_one() {
    let mut rig = with_workouts(1);
    let newer = hills().replace("\"version\":1", "\"version\":99");
    for (rev, body) in [(5000, newer), (5001, hills().replace("Hills", "Again"))] {
        rig.ui(UiIntent::Sync(SyncIntent::Now));
        rig.advance(secs(1));
        answers(
            &mut rig,
            page(vec![record(kind::WORKOUT, &id(1), rev, Some(&body))]),
        );
    }
    assert_eq!(workout_names(&rig.view()), ["Again"]);
    rig.ui(UiIntent::DeleteWorkout(0));
    rig.advance(AFTER_A_CHANGE + secs(1));
    answers(&mut rig, page(Vec::new()));
    assert_eq!(
        stores_all(&mut rig),
        [(Key::new(kind::WORKOUT, id(1)), Content::Deleted)]
    );
}

#[test]
fn a_server_that_never_gets_further_is_not_asked_for_ever() {
    let mut rig = rig();
    rig.advance(secs(1));
    let endless = Ok(Answer::Changes(Box::new(Page {
        changes: Changes {
            epoch: "a.1".to_owned(),
            records: Vec::new(),
            until: 0,
            more: true,
        },
        runs: BTreeMap::new(),
    })));
    let before = requests(&rig);
    answers(&mut rig, endless);
    assert_eq!(requests(&rig), before);
    assert!(rig.view().sync.trouble);
}

#[test]
fn sending_stops_when_a_run_starts_and_goes_on_after_it() {
    let mut rig = rig();
    first_page(&mut rig, Vec::new());
    let Some((number, ServerRequest::Write(_, _, items))) = asked(&rig) else {
        panic!("the settings are sent");
    };
    rig.connect();
    rig.ui(UiIntent::StartFreeRun);
    rig.advance(secs(2));
    assert!(rig.app.run_is_open());
    // Only the first of them got into the message.
    let sent: Vec<Outgoing> = items.into_iter().map(|item| item.out).take(1).collect();
    let before = requests(&rig);
    rig.input(Input::Sync(Report::Answer(
        number,
        Ok(Answer::Written {
            sent,
            results: vec![Written::Stored(1)],
            skipped: Vec::new(),
        }),
    )));
    rig.advance(secs(30));
    assert_eq!(requests(&rig), before);
}

#[test]
fn nobody_connects_while_a_treadmill_is_connected() {
    let mut rig = Rig::new(fennecpace_sim::SimConfig::default());
    rig.app = App::new(agreed(rig_settings()), Some("simulated-treadmill"))
        .with_sync(Availability::Here, None);
    rig.connect();
    rig.ui(UiIntent::Sync(SyncIntent::Open));
    rig.ui(UiIntent::Sync(SyncIntent::Connect(Form {
        address: "nas.local".to_owned(),
        code: Secret::new("ABCD"),
        ..Form::default()
    })));
    assert_eq!(requests(&rig), 0);
    assert!(rig.view().sync.error_text.contains("treadmill"));
}
