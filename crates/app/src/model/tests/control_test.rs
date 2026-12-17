//! The control test on every simulated machine, what it finds out, and what that
//! changes in a run afterwards.

use std::collections::BTreeSet;
use std::time::Duration;

use fennecpace_core::session::UnixMillis;
use fennecpace_ftms::codec::control_point::{Request, StopKind};
use fennecpace_scan::inspect::Stage;
use fennecpace_scan::sim::Profile;
use fennecpace_sim::{BeltState, ControlAccess, Quirks, SimConfig};

use super::{Rig, rig_settings, secs};
use crate::model::saved::{Learned, SavedDevice, SavedDevices};
use crate::model::settings::Settings;
use crate::model::steering::ControlFacts;
use crate::model::types::SIMULATOR_KEY;
use crate::model::view::{CheckStage, ConsoleAsk, DespiteRefusal, LinkState, RunMode};
use crate::model::{App, FoundKind, Input, SimOp, UiIntent};

const FLAGS: &str = "simulated-treadmill,machine-check";
const STOP: Request = Request::StopOrPause(StopKind::Stop);
const TICK: Duration = Duration::from_millis(100);
/// Longer than any whole test takes.
const LIMIT: u64 = 900;

fn rig_for(profile: Profile) -> Rig {
    let mut rig = Rig::with(rig_settings(), Some(FLAGS), SimConfig::full_control());
    let index = Profile::ALL.iter().position(|p| *p == profile).unwrap();
    rig.ui(UiIntent::SetCheckProfile(i32::try_from(index).unwrap()));
    rig
}

/// Goes to the question before the belt moves: after the reading it comes by itself.
fn confirm(rig: &mut Rig) {
    if rig.view().check.stage != CheckStage::Result {
        rig.ui(UiIntent::CheckDevice(SIMULATOR_KEY.to_owned()));
        rig.finish_check();
    } else {
        rig.ui(UiIntent::StartControlTest);
    }
    wait_for_question(rig);
}

/// A refusal is asked again before it counts, so this takes a few seconds on some machines.
fn wait_for_question(rig: &mut Rig) {
    let from = rig.now;
    while rig.view().check.stage == CheckStage::TestConnecting {
        assert!(rig.now < from + secs(30), "no answer about control");
        rig.advance(TICK);
    }
    assert_eq!(rig.view().check.stage, CheckStage::TestConfirm);
}

/// Does what the screen asks for: the buttons of the simulated console, and `answer` to
/// "Try anyway".
fn assist(rig: &mut Rig, answer: Option<bool>) {
    let check = rig.view().check;
    if check.test_question
        && let Some(answer) = answer
    {
        rig.ui(UiIntent::AnswerControlTest(answer));
    } else if check.test_sim_start {
        rig.ui(UiIntent::Sim(SimOp::StartBelt));
    } else if check.test_sim_stop {
        rig.ui(UiIntent::Sim(SimOp::StopBelt));
    }
}

/// Runs the confirmed test to its end.
fn finish(rig: &mut Rig, answer: Option<bool>) {
    let from = rig.now;
    while !rig.view().check.test_done {
        assert!(
            rig.now < from + secs(LIMIT),
            "still running: {:?}",
            rig.view().check.test_rows
        );
        assist(rig, answer);
        rig.advance(TICK);
    }
}

fn tested(profile: Profile, answer: Option<bool>) -> Rig {
    let mut rig = rig_for(profile);
    confirm(&mut rig);
    rig.ui(UiIntent::ConfirmControlTest);
    finish(&mut rig, answer);
    rig
}

fn record(rig: &mut Rig) -> serde_json::Value {
    rig.ui(UiIntent::ExportCheck);
    let text = &rig.exports.last().unwrap().1;
    let json: serde_json::Value = serde_json::from_str(text).unwrap();
    json["app"]["control_test"].clone()
}

fn steps<'a>(test: &'a serde_json::Value, action: &str) -> Vec<&'a serde_json::Value> {
    test["steps"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|s| s["action"] == action)
        .collect()
}

fn speeds(writes: &[Request]) -> Vec<u16> {
    writes
        .iter()
        .filter_map(|r| match r {
            Request::SetTargetSpeed(speed) => Some(*speed),
            _ => None,
        })
        .collect()
}

/// Leaves the check, connects anew and opens a free run.
fn free_run(rig: &mut Rig) -> usize {
    rig.ui(UiIntent::CloseCheck);
    rig.ui(UiIntent::Disconnect(SIMULATOR_KEY.to_owned()));
    rig.advance(secs(1));
    rig.connect();
    rig.advance(secs(10));
    let from = rig.write_count();
    rig.ui(UiIntent::StartFreeRun);
    assert_eq!(rig.view().run.mode, RunMode::Free);
    from
}

#[test]
fn a_machine_that_does_everything_passes_every_step() {
    let mut rig = tested(Profile::FullControl, None);
    let test = record(&mut rig);
    assert_eq!(test["kind"], "extended");
    assert_eq!(test["ended_by"], "completed", "{test:#}");
    let found = &test["findings"];
    assert_eq!(found["start"], "start");
    assert_eq!(found["control_needs_running_belt"], false);
    assert_eq!(found["pause"], true);
    assert!(found["spacing_ms"].as_u64().is_some(), "{found}");
    assert!(found["obeys_despite_refusal"].is_null());
    for (action, count) in [("speed_point", 4), ("incline_point", 3), ("reset", 1)] {
        assert_eq!(steps(&test, action).len(), count, "{action}");
    }
    for step in steps(&test, "speed_point") {
        assert_eq!(step["outcome"], "reached", "{step}");
        // What was sent, what came back, and what the belt did.
        let exchange = step["exchange"].as_array().unwrap();
        assert!(exchange.iter().any(|e| e["from"] == "app"));
        assert!(
            exchange
                .iter()
                .any(|e| e["from"] == "treadmill" && e["result"] == "accepted")
        );
        assert!(!step["samples"].as_array().unwrap().is_empty());
    }
    // Reset only once the belt stands, after the last speed and after a Stop.
    let at = rig
        .writes
        .iter()
        .position(|r| *r == Request::Reset)
        .unwrap();
    assert!(rig.writes[..at].contains(&STOP));
    assert!(speeds(&rig.writes[at..]).is_empty());
    assert_eq!(rig.device.sim.state().belt, BeltState::Stopped);
    assert_eq!(rig.view().run.mode, RunMode::None);
    assert!(rig.app.history().runs().is_empty());
}

#[test]
fn the_test_stays_inside_the_limits_and_never_jumps() {
    for (cap_speed, cap_incline) in [(1200, 100), (300, 20), (110, 5)] {
        let settings = Settings {
            cap_speed,
            cap_incline,
            ..Settings::default()
        };
        let mut rig = Rig::with(settings.sanitized(), Some(FLAGS), SimConfig::full_control());
        let cap = rig.app.settings().cap_speed;
        let cap_incline = rig.app.settings().cap_incline;
        let step = rig.app.belt().ramp().step.get();
        confirm(&mut rig);
        rig.ui(UiIntent::ConfirmControlTest);
        finish(&mut rig, None);
        let mut last = None;
        for request in &rig.writes {
            match request {
                Request::SetTargetSpeed(speed) => {
                    assert!((100..=cap).contains(speed), "{speed} with a limit of {cap}");
                    if let Some(last) = last {
                        assert!(speed.saturating_sub(last) <= step, "{last} to {speed}");
                    }
                    last = Some(*speed);
                }
                Request::SetTargetInclination(incline) => {
                    assert!((0..=cap_incline).contains(incline), "{incline}");
                }
                Request::StartOrResume | Request::StopOrPause(_) => last = None,
                _ => {}
            }
        }
        assert!(last.is_none(), "a Stop came last");
        assert_eq!(rig.device.sim.state().belt, BeltState::Stopped);
    }
}

#[test]
fn limits_below_the_machines_range_test_no_speed() {
    let mut rig = Rig::with(
        Settings {
            cap_speed: 100,
            ..Settings::default()
        }
        .sanitized(),
        Some(FLAGS),
        SimConfig {
            speed_range: fennecpace_ftms::codec::range::SpeedRange::new(300, 1600, 10).unwrap(),
            ..SimConfig::full_control()
        },
    );
    assert!(rig.app.settings().cap_speed < 300);
    confirm(&mut rig);
    rig.ui(UiIntent::ConfirmControlTest);
    finish(&mut rig, None);
    assert!(speeds(&rig.writes).is_empty(), "{:?}", rig.writes);
    let test = record(&mut rig);
    assert_eq!(steps(&test, "speed_point")[0]["response"], "skipped");
    assert_eq!(rig.device.sim.state().belt, BeltState::Stopped);
}

#[test]
fn the_start_sequence_that_moves_the_belt_is_found_and_used_in_a_run() {
    for (profile, way) in [
        (Profile::SpeedAfterStart, "start-then-speed"),
        (Profile::StartsOnSpeed, "speed"),
    ] {
        let mut rig = tested(profile, None);
        let test = record(&mut rig);
        assert_eq!(test["findings"]["start"], way, "{test:#}");
        assert_eq!(test["ended_by"], "completed", "{profile:?}");
        assert_eq!(steps(&test, "start_alone")[0]["outcome"], "no_change");

        free_run(&mut rig);
        rig.ui(UiIntent::StartBelt);
        rig.advance(secs(15));
        assert_ne!(
            rig.device.sim.state().belt,
            BeltState::Stopped,
            "{profile:?}: {:?}",
            rig.writes
        );
        rig.ui(UiIntent::Stop);
        rig.advance(secs(20));
        assert_eq!(rig.device.sim.state().belt, BeltState::Stopped);
    }
}

#[test]
fn a_pause_that_does_not_work_is_found_and_not_sent_in_a_run() {
    let mut rig = tested(Profile::NoPause, None);
    let test = record(&mut rig);
    assert_eq!(test["findings"]["pause"], false);
    assert_eq!(steps(&test, "resume")[0]["response"], "skipped");
    assert_eq!(test["ended_by"], "completed");
    let from = free_run(&mut rig);
    rig.start_belt();
    rig.ui(UiIntent::Pause);
    rig.advance(secs(5));
    let sent = rig.writes_since(from);
    assert!(
        !sent.contains(&Request::StopOrPause(StopKind::Pause)),
        "{sent:?}"
    );
}

#[test]
fn the_shortest_spacing_that_works_is_found_and_kept_in_a_run() {
    let mut rig = tested(Profile::SlowCommands, None);
    let test = record(&mut rig);
    assert_eq!(test["findings"]["spacing_ms"], 2000, "{test:#}");
    assert_eq!(test["ended_by"], "completed");
    // In a run the ramp goes at that pace, so the machine drops nothing.
    free_run(&mut rig);
    rig.start_belt();
    rig.ui(UiIntent::RequestSpeed(600));
    let mut last = rig.sim_target();
    let mut times = Vec::new();
    for _ in 0..600 {
        rig.advance(TICK);
        let from = rig.write_count();
        if from > 0 && rig.sim_target() != last {
            last = rig.sim_target();
            times.push(rig.now);
        }
    }
    assert_eq!(last, 600);
    assert!(
        times
            .windows(2)
            .all(|w| w[1] - w[0] >= Duration::from_millis(1900)),
        "{times:?}"
    );
}

#[test]
fn control_is_asked_for_again_once_the_user_started_the_belt() {
    let mut rig = rig_for(Profile::ControlWhenRunning);
    confirm(&mut rig);
    assert!(rig.view().check.test_plan[0].contains("start the belt on the console"));
    rig.ui(UiIntent::ConfirmControlTest);
    let from = rig.write_count();
    rig.advance(secs(5));
    assert!(
        rig.view()
            .check
            .test_message
            .contains("nobody is on the belt")
    );
    assert_eq!(rig.view().check.test_console, ConsoleAsk::Start);
    assert!(
        rig.moving_writes_since(from).is_empty(),
        "the user starts it"
    );
    finish(&mut rig, None);
    let test = record(&mut rig);
    assert_eq!(test["ended_by"], "completed", "{test:#}");
    assert_eq!(test["speed_control"], "worked");
    assert_eq!(test["findings"]["control_needs_running_belt"], true);
    assert_eq!(rig.device.sim.state().belt, BeltState::Stopped);

    // And in a run: refused at first, asked for once more when the belt starts.
    let from = free_run(&mut rig);
    rig.start_belt();
    rig.advance(secs(2));
    assert_eq!(
        rig.writes_since(from)
            .iter()
            .filter(|r| **r == Request::RequestControl)
            .count(),
        1
    );
    assert_eq!(rig.view().connection.link, LinkState::InControl);
    rig.ui(UiIntent::RequestSpeed(400));
    rig.advance(secs(20));
    assert_eq!(rig.sim_target(), 400);
}

#[test]
fn try_anyway_is_one_small_change_and_allowing_it_is_a_second_decision() {
    let mut rig = tested(Profile::RefusesButObeys, Some(true));
    let test = record(&mut rig);
    assert_eq!(test["findings"]["obeys_despite_refusal"], true, "{test:#}");
    assert_eq!(test["ended_by"], "no_control");
    let sent = speeds(&rig.writes);
    assert_eq!(sent.len(), 1, "{sent:?}");
    assert_eq!(rig.device.sim.state().belt, BeltState::Stopped);

    // Found, not allowed: a run sends nothing.
    let view = rig.view().connection;
    assert_eq!(view.despite_refusal, DespiteRefusal::Offered);
    assert_eq!(view.link, LinkState::Connected);
    rig.ui(UiIntent::AllowDespiteRefusal(true));
    assert_eq!(
        rig.view().connection.despite_refusal,
        DespiteRefusal::Allowed
    );
    free_run(&mut rig);
    rig.start_belt();
    rig.ui(UiIntent::RequestSpeed(400));
    rig.advance(secs(20));
    assert_eq!(rig.sim_target(), 400);

    // Withdrawn in the middle of a run: from then on nothing but the Stop could go out.
    rig.ui(UiIntent::AllowDespiteRefusal(false));
    let from = rig.write_count();
    rig.ui(UiIntent::RequestSpeed(600));
    rig.advance(secs(20));
    assert!(rig.moving_writes_since(from).is_empty());
    assert_eq!(rig.sim_target(), 400);
    // Not given back from within the run.
    rig.ui(UiIntent::AllowDespiteRefusal(true));
    assert_eq!(
        rig.view().connection.despite_refusal,
        DespiteRefusal::Offered
    );
}

#[test]
fn a_machine_that_ignores_the_change_is_never_offered() {
    let mut rig = tested(Profile::RefusesAndIgnores, Some(true));
    let test = record(&mut rig);
    assert_eq!(test["findings"]["obeys_despite_refusal"], false, "{test:#}");
    assert_eq!(steps(&test, "try_anyway")[0]["reached"], false);
    assert_eq!(rig.view().connection.despite_refusal, DespiteRefusal::No);
    rig.ui(UiIntent::AllowDespiteRefusal(true));
    assert_eq!(rig.view().connection.despite_refusal, DespiteRefusal::No);
}

#[test]
fn declining_or_not_answering_sends_nothing() {
    for answer in [Some(false), None] {
        let mut rig = tested(Profile::RefusesButObeys, answer);
        let test = record(&mut rig);
        assert!(speeds(&rig.writes).is_empty(), "{:?}", rig.writes);
        assert!(test["findings"]["obeys_despite_refusal"].is_null());
        assert_eq!(steps(&test, "try_anyway")[0]["response"], "skipped");
        assert_eq!(rig.device.sim.state().belt, BeltState::Stopped);
        assert_eq!(rig.view().connection.despite_refusal, DespiteRefusal::No);
    }
}

/// Runs the test on `profile` until the step with this title is in progress.
fn until_step(profile: Profile, title: &str) -> Option<Rig> {
    let mut rig = rig_for(profile);
    confirm(&mut rig);
    rig.ui(UiIntent::ConfirmControlTest);
    while !rig.view().check.test_done {
        let check = rig.view().check;
        if current_title(&rig).as_deref() == Some(title) {
            return Some(rig);
        }
        if !check.test_question {
            assist(&mut rig, None);
        } else if title != "question" {
            rig.ui(UiIntent::AnswerControlTest(true));
        } else {
            return Some(rig);
        }
        rig.advance(TICK);
    }
    None
}

/// Since `from` the belt was neither started nor given a speed. The deck may be levelled, as at
/// any Stop.
fn nothing_but_stopping(rig: &Rig, from: usize, at: &str) {
    let mut moving = rig.moving_writes_since(from);
    moving.retain(|r| *r != Request::SetTargetInclination(0));
    assert!(moving.is_empty(), "{at}: {:?}", rig.writes_since(from));
}

fn current_title(rig: &Rig) -> Option<String> {
    rig.view()
        .check
        .test_rows
        .into_iter()
        .find(|r| r.mark == crate::model::view::StepMark::Current)
        .map(|r| r.title)
}

/// Every step title that shows up on `profile`, in a whole test.
fn titles(profile: Profile) -> BTreeSet<String> {
    let mut rig = rig_for(profile);
    confirm(&mut rig);
    rig.ui(UiIntent::ConfirmControlTest);
    let mut titles = BTreeSet::new();
    while !rig.view().check.test_done {
        assist(&mut rig, Some(true));
        titles.extend(current_title(&rig));
        rig.advance(TICK);
    }
    titles
}

#[test]
fn stop_works_at_every_step_and_a_lost_link_ends_the_test_there() {
    for profile in [
        Profile::FullControl,
        Profile::StartsOnSpeed,
        Profile::RefusesButObeys,
    ] {
        let mut all = titles(profile);
        assert!(all.len() > 3, "{all:?}");
        if profile == Profile::RefusesButObeys {
            all.insert("question".to_owned());
        }
        for title in all {
            let Some(mut rig) = until_step(profile, &title) else {
                panic!("{profile:?}: {title} never came");
            };
            let from = rig.write_count();
            rig.ui(UiIntent::Stop);
            // At once, whatever the pace of the test is. Without control there is nothing the
            // app could send: the user stops it on the console.
            if rig.app.belt().may_command() {
                assert!(rig.stopped_by_app(from), "{profile:?} at {title}");
            }
            finish(&mut rig, None);
            nothing_but_stopping(&rig, from, &format!("{profile:?} at {title}"));
            assert_eq!(
                rig.device.sim.state().belt,
                BeltState::Stopped,
                "{profile:?} at {title}"
            );

            let mut rig = until_step(profile, &title).unwrap();
            let from = rig.write_count();
            rig.ui(UiIntent::Sim(SimOp::DropLink));
            rig.advance(secs(1));
            assert!(rig.view().check.test_message.contains("link dropped"));
            rig.ui(UiIntent::Sim(SimOp::RestoreLink));
            finish(&mut rig, None);
            nothing_but_stopping(&rig, from, &format!("{profile:?} at {title}"));
            let ended = record(&mut rig)["ended_by"].clone();
            assert_ne!(ended, "completed", "{profile:?} at {title}");
        }
    }
}

// --- what is kept with a saved treadmill --------------------------------------------------------

fn saved_rig(config: SimConfig, facts: Option<ControlFacts>) -> Rig {
    let mut rig = Rig::with(rig_settings(), Some(FLAGS), config);
    rig.app = App::new(rig.app.settings().clone(), Some(FLAGS)).with_saved_devices(
        SavedDevices::from_list(vec![SavedDevice {
            id: "tm".to_owned(),
            kind: FoundKind::Treadmill,
            name: "Home treadmill".to_owned(),
            last_used: UnixMillis(1),
            learned: Learned {
                facts,
                ..Learned::default()
            },
        }]),
    );
    rig.bluetooth = true;
    rig
}

fn kept(rig: &Rig) -> Option<ControlFacts> {
    rig.app.saved_devices()[0].learned.facts.clone()
}

fn refuses_but_obeys() -> SimConfig {
    Profile::RefusesButObeys.config()
}

#[test]
fn findings_are_stored_with_the_treadmill_used_again_and_dropped_when_it_changed() {
    let mut rig = saved_rig(refuses_but_obeys(), None);
    rig.ui(UiIntent::CheckDevice("tm".to_owned()));
    rig.checking = None;
    let (done, _) = super::inspect_simulator(Profile::RefusesButObeys);
    rig.input(Input::CheckStage(Stage::Listening));
    rig.input(Input::CheckDone(Box::new(done)));
    rig.ui(UiIntent::StartControlTest);
    wait_for_question(&mut rig);
    rig.ui(UiIntent::ConfirmControlTest);
    let began = rig.now;
    while !rig.view().check.test_done {
        assert!(rig.now < began + secs(LIMIT));
        if rig.view().check.test_question {
            rig.ui(UiIntent::AnswerControlTest(true));
        }
        // The buttons of the simulated console are not offered for a real treadmill.
        assert!(!rig.view().check.test_sim_start);
        let waits = rig.view().check.test_message;
        if waits.contains("press Start on the console") {
            rig.device.sim.console_start();
        } else if waits.contains("ress Stop on the console") {
            rig.device.sim.console_stop();
        }
        rig.advance(TICK);
    }
    assert_eq!(kept(&rig).unwrap().obeys_despite_refusal, Some(true));
    rig.ui(UiIntent::AllowDespiteRefusal(true));
    let facts = kept(&rig).unwrap();
    assert!(facts.despite_refusal_allowed);
    assert_eq!(
        rig.stored_devices.last().unwrap()[0].learned.facts,
        Some(facts.clone())
    );

    // Another start of the app, the same machine: in control although it refuses.
    let mut rig = saved_rig(refuses_but_obeys(), Some(facts.clone()));
    rig.ui(UiIntent::Connect("tm".to_owned()));
    rig.advance(secs(1));
    assert_eq!(rig.view().connection.link, LinkState::InControl);
    assert_eq!(kept(&rig), Some(facts.clone()));

    // It reports another range now: the findings and the permission are gone, also on disk.
    let mut rig = saved_rig(
        SimConfig {
            speed_range: fennecpace_ftms::codec::range::SpeedRange::new(100, 1800, 10).unwrap(),
            ..refuses_but_obeys()
        },
        Some(facts),
    );
    rig.ui(UiIntent::Connect("tm".to_owned()));
    rig.advance(secs(1));
    assert_eq!(rig.view().connection.link, LinkState::Connected);
    assert_eq!(kept(&rig), None);
    assert_eq!(rig.stored_devices.last().unwrap()[0].learned.facts, None);
}

#[test]
fn control_taken_away_is_not_made_up_for_by_the_permission() {
    // The machine grants control this time, and takes it away in the run.
    let granting = SimConfig {
        quirks: Quirks {
            control: ControlAccess::Granted,
            ..refuses_but_obeys().quirks
        },
        ..refuses_but_obeys()
    };
    let mut rig = saved_rig(granting, None);
    rig.ui(UiIntent::Connect("tm".to_owned()));
    rig.advance(secs(1));
    let facts = ControlFacts {
        machine: crate::model::steering::machine_mark(rig.app.capabilities.as_ref().unwrap())
            .unwrap(),
        obeys_despite_refusal: Some(true),
        despite_refusal_allowed: true,
        ..ControlFacts::default()
    };
    let mut rig = saved_rig(granting, Some(facts));
    rig.ui(UiIntent::Connect("tm".to_owned()));
    rig.advance(secs(1));
    rig.ui(UiIntent::StartFreeRun);
    rig.device.sim.console_start();
    rig.advance(secs(3));
    rig.ui(UiIntent::RequestSpeed(400));
    rig.advance(secs(20));
    assert_eq!(rig.sim_target(), 400);
    rig.device.sim.console_take_control();
    rig.advance(secs(1));
    // Nothing goes out by itself, and the user's next speed asks for control like any other
    // time instead of being sent without it.
    let from = rig.write_count();
    rig.advance(secs(30));
    assert!(rig.writes_since(from).is_empty());
    assert!(!rig.app.belt().may_command());
    rig.ui(UiIntent::RequestSpeed(600));
    rig.advance(secs(5));
    assert_eq!(
        rig.writes_since(from).first(),
        Some(&Request::RequestControl)
    );
}
