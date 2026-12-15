//! The treadmill safety rules (hold-to-stop, caps and machine range, confirm after a reconnect,
//! the machine wins, confirm a plan's first change, ramp, every write surfaced), proven on the
//! model.

use std::path::Path;
use std::time::Duration;

use fennecpace_ftms::codec::control_point::{Request, StopKind};
use fennecpace_sim::{BeltState, SimConfig};

use super::{Rig, no_machine_stop, running_free, running_free_on, secs};
use crate::model::settings::Settings;
use crate::model::view::{PendingWrite, RunMode, TargetKind};
use crate::model::{SimOp, UiIntent};

/// The link drops and comes back, and somebody sets 9 km/h on the treadmill meanwhile: the run
/// does not carry on by itself.
fn drop_and_restore(rig: &mut Rig) {
    rig.ui(UiIntent::Sim(SimOp::DropLink));
    rig.advance(secs(5));
    rig.ui(UiIntent::Sim(SimOp::ChangeSpeed(-100)));
    rig.ui(UiIntent::Sim(SimOp::RestoreLink));
    rig.advance(secs(1));
}

/// Rule: nothing reaches the control point except through the belt controller. The model has
/// exactly one place that issues GATT commands, and it forwards the controller's effects; no
/// app source builds an FTMS request.
#[test]
fn only_the_belt_controller_reaches_the_control_point() {
    fn sources(dir: &Path, out: &mut Vec<(String, String)>) {
        for entry in std::fs::read_dir(dir).expect("src readable") {
            let path = entry.expect("entry").path();
            if path.is_dir() {
                if path.file_name().is_some_and(|n| n == "tests") {
                    continue;
                }
                sources(&path, out);
            } else if path.extension().is_some_and(|e| e == "rs") {
                let text = std::fs::read_to_string(&path).expect("readable");
                out.push((path.display().to_string(), text));
            }
        }
    }
    let mut files = Vec::new();
    sources(
        &Path::new(env!("CARGO_MANIFEST_DIR")).join("src"),
        &mut files,
    );
    assert!(files.len() > 5);
    let request = ["Request", "::"].concat();
    // The write gate belongs to the belt controller: no app source asks it for anything.
    let gate = ["Link", "Gate"].concat();
    let authorize = ["author", "ize"].concat();
    let gatt = ["Command::Gatt", "("].concat();
    let mut issued = 0;
    for (path, text) in &files {
        // `Request::` as a whole path segment; `NavRequest::` and the like do not count.
        let names_request = text.match_indices(&request).any(|(at, _)| {
            text[..at]
                .chars()
                .next_back()
                .is_none_or(|c| !(c.is_alphanumeric() || c == '_'))
        });
        assert!(!names_request, "{path} names an FTMS request");
        assert!(
            !text.contains(&gate) && !text.contains(&authorize),
            "{path} reaches for the write gate"
        );
        issued += text.matches(&gatt).count();
        if text.contains(&gatt) {
            assert!(
                text.contains(
                    &[
                        "Effect::Gatt(action) => self.out.push(",
                        "Command::Gatt(action))"
                    ]
                    .concat()
                ) || !path.contains("model"),
                "{path}"
            );
        }
    }
    // model/mod.rs forwards; the driver matches on it once.
    assert_eq!(
        issued, 2,
        "Command::Gatt is built in one place and performed in one place"
    );
}

#[test]
fn ui_target_shows_accepted_only_after_the_machine_accepted() {
    let mut rig = Rig::connected();
    rig.ui(UiIntent::StartFreeRun);
    rig.start_belt();
    rig.ui(UiIntent::RequestSpeed(1200));
    for step in 0..300 {
        rig.advance(Duration::from_millis(100));
        if step == 60 {
            // Mid-ramp the console takes control away: later writes are refused.
            rig.device.sim.console_take_control();
        }
        let targets = rig.view().run.targets;
        if targets.speed_accepted {
            assert_eq!(
                targets.speed,
                i32::from(rig.sim_target()),
                "only what the machine holds is shown as set (step {step})"
            );
        }
    }
    assert_ne!(rig.sim_target(), 1200, "the ramp stopped with the control");
    rig.ui(UiIntent::RequestSpeed(1100));
    rig.advance(secs(20));
    let targets = rig.view().run.targets;
    assert!(
        targets.speed_accepted && targets.speed == 1100,
        "a new request asks for control again"
    );
    assert_eq!(rig.sim_target(), 1100);
}

#[test]
fn reconnect_sheet_lists_what_would_be_sent_and_nothing_is_written_before_confirm() {
    let mut rig = running_free();
    drop_and_restore(&mut rig);
    let view = rig.view();
    assert!(view.notices.reconnect.visible);
    let writes = view.notices.reconnect.writes.clone();
    assert_eq!(writes.len(), 2);
    assert_eq!((writes[0].target, writes[0].to), (TargetKind::Speed, 1000));
    assert_eq!((writes[1].target, writes[1].to), (TargetKind::Incline, 20));
    let before = rig.write_count();
    rig.advance(secs(20));
    assert!(
        rig.moving_writes_since(before).is_empty(),
        "nothing before confirmation"
    );
    rig.ui(UiIntent::SendAndResume);
    rig.advance(secs(20));
    assert!(!rig.view().notices.reconnect.visible);
    let sent = rig.moving_writes_since(before);
    assert!(sent.contains(&Request::SetTargetInclination(20)));
    assert_eq!(
        sent.iter()
            .rev()
            .find(|r| matches!(r, Request::SetTargetSpeed(_))),
        Some(&Request::SetTargetSpeed(1000)),
        "the speed sent ends at the value the sheet showed"
    );
}

#[test]
fn link_lost_banner_shows_and_telemetry_is_marked_not_live() {
    let mut rig = running_free();
    rig.ui(UiIntent::Sim(SimOp::DropLink));
    rig.advance(secs(3));
    let view = rig.view();
    assert!(view.notices.link_lost.visible);
    assert!(view.notices.link_lost.attempt >= 1);
    // The run screen turns the target controls off while telemetry is not live. Stop stays:
    // held now, it is latched and sent on reconnect.
    assert!(!view.run.telemetry.live);
    assert!(!view.run.stop_latched);
    // The belt keeps running on the machine.
    assert_eq!(rig.device.sim.state().belt, BeltState::Running);
    assert_eq!(view.run.mode, RunMode::Free);
}

#[test]
fn declining_the_reconnect_sheet_sends_nothing() {
    let mut rig = running_free();
    drop_and_restore(&mut rig);
    assert!(rig.view().notices.reconnect.visible);
    let before = rig.write_count();
    rig.ui(UiIntent::KeepBeltAsIs);
    rig.advance(secs(20));
    assert!(!rig.view().notices.reconnect.visible);
    assert!(rig.moving_writes_since(before).is_empty());
    assert_eq!(rig.sim_target(), 900, "as set on the treadmill");
    // New requests are written again.
    rig.ui(UiIntent::RequestSpeed(1100));
    rig.advance(secs(10));
    assert_eq!(rig.sim_target(), 1100);
}

#[test]
fn end_run_and_save_while_link_is_down() {
    let mut rig = running_free();
    rig.ui(UiIntent::Sim(SimOp::DropLink));
    rig.advance(secs(3));
    rig.ui(UiIntent::EndRunAndSave);
    let view = rig.view();
    assert_eq!(view.run.mode, RunMode::None);
    assert_eq!(view.history.runs.len(), 1);
    assert!(view.history.runs[0].note.starts_with("link lost"));
}

// --- Stop in every state ------------------------------------------------------------------

fn assert_stop_reaches_machine(rig: &mut Rig) {
    let before = rig.write_count();
    rig.ui(UiIntent::Stop);
    rig.advance(secs(20));
    assert!(
        rig.stopped_by_app(before),
        "Stop sent: {:?}",
        rig.writes_since(before)
    );
    assert_eq!(rig.device.sim.state().belt, BeltState::Stopped);
    assert_eq!(rig.view().run.mode, RunMode::None);
}

#[test]
fn stop_works_during_the_start_sheet() {
    let settings = Settings {
        cap_speed: 1800,
        ..Settings::default()
    };
    let mut rig = Rig::with(
        settings,
        Some("simulated-treadmill"),
        SimConfig::full_control(),
    );
    rig.connect();
    rig.start_belt();
    rig.ui(UiIntent::ShowTemplates(true));
    rig.ui(UiIntent::StartSelected);
    assert!(rig.view().notices.start_confirm.visible);
    assert_stop_reaches_machine(&mut rig);
}

#[test]
fn stop_works_during_the_reconnect_sheet() {
    let mut rig = running_free();
    drop_and_restore(&mut rig);
    assert!(rig.view().notices.reconnect.visible);
    assert_stop_reaches_machine(&mut rig);
}

#[test]
fn stop_works_during_a_pending_ramp() {
    let mut rig = Rig::connected();
    rig.ui(UiIntent::StartFreeRun);
    rig.start_belt();
    rig.ui(UiIntent::RequestSpeed(1200));
    rig.advance(secs(3));
    assert!(rig.view().run.targets.speed_pending);
    assert_stop_reaches_machine(&mut rig);
}

#[test]
fn stop_works_while_paused() {
    let mut rig = running_free();
    rig.ui(UiIntent::Pause);
    rig.advance(secs(2));
    assert_eq!(rig.device.sim.state().belt, BeltState::Paused);
    let before = rig.write_count();
    rig.ui(UiIntent::Stop);
    rig.advance(secs(5));
    assert!(
        rig.writes_since(before)
            .contains(&Request::StopOrPause(StopKind::Stop))
    );
    assert_eq!(rig.view().run.mode, RunMode::None);
}

// --- a Stop is never lost (the exception to the reconnect confirmation) ----------------------

#[test]
fn stop_held_while_the_link_is_down_is_sent_on_reconnect_and_ends_the_run_normally() {
    let mut rig = running_free();
    rig.ui(UiIntent::Sim(SimOp::DropLink));
    rig.advance(secs(3));
    let before = rig.write_count();
    rig.ui(UiIntent::Stop);
    let view = rig.view();
    assert!(
        view.run.stop_latched,
        "the screen says the Stop is held ready"
    );
    assert_eq!(view.notices.command_failure.title, "Stop on the console");
    assert_eq!(view.run.mode, RunMode::Free);
    rig.advance(secs(20));
    assert_eq!(rig.writes_since(before), &[], "nothing can be sent");
    assert_eq!(rig.device.sim.state().belt, BeltState::Running);

    rig.ui(UiIntent::Sim(SimOp::RestoreLink));
    for _ in 0..50 {
        rig.advance(Duration::from_millis(100));
        let view = rig.view();
        assert!(
            view.run.mode == RunMode::None || !view.notices.reconnect.visible,
            "the reconnect sheet is not shown for a run that is being stopped"
        );
    }
    // Stop went out without any confirmation, and nothing else did.
    assert_eq!(
        rig.writes_since(before),
        &[
            Request::RequestControl,
            Request::StopOrPause(StopKind::Stop)
        ]
    );
    assert_eq!(rig.device.sim.state().belt, BeltState::Stopped);
    // The run ended as after any stop: saved, with the link loss noted.
    let view = rig.view();
    assert_eq!(view.run.mode, RunMode::None);
    assert_eq!(view.history.runs.len(), 1);
    assert!(view.history.runs[0].note.starts_with("link lost"));
    assert!(!view.run.stop_latched);
    // Only now, with the belt stopped and the run saved, the sheet offers to set the deck
    // level. Nothing was sent for it (see `tests/level.rs`).
    assert!(view.notices.reconnect.visible && view.notices.reconnect.stopped);
}

#[test]
fn reconnect_sheet_offers_no_resume_after_a_latched_stop() {
    let mut rig = running_free();
    rig.ui(UiIntent::Sim(SimOp::DropLink));
    rig.advance(secs(3));
    rig.ui(UiIntent::Stop);
    rig.ui(UiIntent::Sim(SimOp::RestoreLink));
    rig.advance(secs(5));
    assert_eq!(rig.view().run.mode, RunMode::None);

    // The sheet that offers to set the deck level is left unanswered, and a new run is
    // started. (It starts once the summary of the ended run was left.) That run still has
    // to confirm the reconnect. The old 10 km/h and 2 % are not offered: the one line is
    // the levelling the Stop left open, as an incline write like any other.
    rig.ui(UiIntent::FinishRun);
    rig.ui(UiIntent::StartFreeRun);
    let sheet = rig.view().notices.reconnect;
    assert!(sheet.visible);
    assert!(!sheet.stopped, "in a run the sheet has its usual form");
    assert_eq!(
        sheet.writes,
        vec![PendingWrite {
            target: TargetKind::Incline,
            from: 20,
            to: 0,
        }]
    );
    let before = rig.write_count();
    rig.ui(UiIntent::SendAndResume);
    rig.advance(secs(20));
    // Exactly what the sheet listed.
    assert_eq!(
        rig.moving_writes_since(before),
        vec![Request::SetTargetInclination(0)]
    );
    assert_eq!(rig.device.sim.state().belt, BeltState::Stopped);
}

#[test]
fn stop_held_while_the_link_is_down_ramps_down_unconfirmed_on_a_machine_without_stop() {
    let mut rig = running_free_on(no_machine_stop());
    rig.ui(UiIntent::Sim(SimOp::DropLink));
    rig.advance(secs(3));
    rig.ui(UiIntent::Stop);
    let before = rig.write_count();
    rig.ui(UiIntent::Sim(SimOp::RestoreLink));
    rig.advance(secs(40));
    assert!(!rig.view().notices.reconnect.visible);

    let writes = rig.writes_since(before);
    let speeds: Vec<u16> = writes
        .iter()
        .filter_map(|r| match r {
            Request::SetTargetSpeed(speed) => Some(*speed),
            _ => None,
        })
        .collect();
    // Only downwards, from below the 10 km/h the belt ran at, to the machine minimum.
    assert_eq!(speeds.first(), Some(&900));
    assert_eq!(speeds.last(), Some(&100));
    assert!(
        speeds.windows(2).all(|pair| pair[1] < pair[0]),
        "{speeds:?}"
    );
    // Nothing else that moves belt or deck, although nothing was confirmed.
    assert!(
        !writes
            .iter()
            .any(|r| matches!(r, Request::SetTargetInclination(_) | Request::StartOrResume))
    );
    // The app can do no more: the run waits for the console, and says so.
    let view = rig.view();
    assert_eq!(view.run.mode, RunMode::Free);
    assert_eq!(view.notices.command_failure.title, "Stop on the console");
    rig.ui(UiIntent::Sim(SimOp::StopBelt));
    rig.advance(secs(10));
    assert_eq!(rig.view().run.mode, RunMode::None);
    assert_eq!(rig.view().history.runs.len(), 1);
}

#[test]
fn latched_stop_finds_the_belt_stopped_on_the_console_and_writes_nothing() {
    let mut rig = running_free();
    rig.ui(UiIntent::Sim(SimOp::DropLink));
    rig.advance(secs(3));
    rig.ui(UiIntent::Stop);
    // The user does what the banner says.
    rig.ui(UiIntent::Sim(SimOp::StopBelt));
    rig.advance(secs(30));
    let before = rig.write_count();
    rig.ui(UiIntent::Sim(SimOp::RestoreLink));
    rig.advance(secs(10));
    assert_eq!(rig.writes_since(before), &[Request::RequestControl]);
    assert_eq!(rig.view().run.mode, RunMode::None);
    assert_eq!(rig.view().history.runs.len(), 1);
}

#[test]
fn pause_while_the_link_is_down_is_not_latched() {
    let mut rig = running_free();
    rig.ui(UiIntent::Sim(SimOp::DropLink));
    rig.advance(secs(3));
    rig.ui(UiIntent::Pause);
    assert!(!rig.view().run.stop_latched);
    let before = rig.write_count();
    rig.ui(UiIntent::Sim(SimOp::RestoreLink));
    rig.advance(secs(20));
    // No writes after a reconnect until confirmed, as before: the reconnect sheet, and nothing written.
    assert!(rig.view().notices.reconnect.visible);
    assert_eq!(rig.writes_since(before), &[Request::RequestControl]);
    assert_eq!(rig.device.sim.state().belt, BeltState::Running);
    assert_eq!(rig.sim_target(), 1000);
}

#[test]
fn run_being_stopped_does_not_end_on_a_reconnect_before_the_machine_reported() {
    let mut rig = running_free();
    rig.ui(UiIntent::Sim(SimOp::DropLink));
    rig.advance(secs(3));
    rig.ui(UiIntent::Stop);
    rig.ui(UiIntent::Sim(SimOp::RestoreLink));
    // Reconnected, but no Treadmill Data yet: "no speed reported" is not "the belt stands".
    rig.tick_model(Duration::from_millis(100));
    assert_eq!(rig.view().run.mode, RunMode::Free);
    assert_eq!(rig.device.sim.state().belt, BeltState::Running);
}

#[test]
fn stop_held_for_longer_than_a_minute_without_a_link_expires_and_the_run_is_saved() {
    let mut rig = running_free();
    rig.ui(UiIntent::Sim(SimOp::DropLink));
    rig.advance(secs(3));
    let before = rig.write_count();
    rig.ui(UiIntent::Stop);
    // One tick short of the minute: still held ready, the run still open.
    rig.advance(Duration::from_millis(59_900));
    let view = rig.view();
    assert!(view.run.stop_latched);
    assert_eq!(view.run.mode, RunMode::Free);
    // At 60 s the Stop is dropped; the run ends as a stopped run and is saved.
    rig.advance(Duration::from_millis(100));
    let view = rig.view();
    assert_eq!(view.run.mode, RunMode::None);
    assert!(!view.run.stop_latched);
    assert_eq!(view.history.runs.len(), 1);
    assert_eq!(view.history.runs[0].name, "Free run");
    assert!(view.history.runs[0].note.starts_with("link lost"));

    // The link returns later: a reconnect like any other. Nothing is written to the belt.
    rig.advance(secs(120));
    rig.ui(UiIntent::Sim(SimOp::RestoreLink));
    rig.advance(secs(30));
    assert_eq!(rig.writes_since(before), &[Request::RequestControl]);
    assert_eq!(rig.device.sim.state().belt, BeltState::Running);
    assert_eq!(rig.sim_target(), 1000);
    assert!(!rig.view().notices.reconnect.visible, "no run, no sheet");
    assert_eq!(rig.view().history.runs.len(), 1);

    // The next run has to confirm the reconnect (no exception), and the sheet offers
    // nothing of the ended run. (It starts once the summary of the ended run was left.)
    rig.ui(UiIntent::FinishRun);
    rig.ui(UiIntent::StartFreeRun);
    let sheet = rig.view().notices.reconnect;
    assert!(sheet.visible);
    assert_eq!(sheet.writes, vec![]);
    rig.ui(UiIntent::RequestSpeed(1200));
    rig.advance(secs(10));
    assert!(rig.moving_writes_since(before).is_empty());
    assert_eq!(rig.sim_target(), 1000);
}

#[test]
fn stop_held_again_while_the_link_is_down_keeps_the_run_for_a_fresh_minute() {
    let mut rig = running_free();
    rig.ui(UiIntent::Sim(SimOp::DropLink));
    rig.advance(secs(3));
    rig.ui(UiIntent::Stop);
    rig.advance(secs(50));
    rig.ui(UiIntent::Stop);
    rig.advance(secs(50));
    assert!(rig.view().run.stop_latched);
    assert_eq!(rig.view().run.mode, RunMode::Free);
    let before = rig.write_count();
    rig.ui(UiIntent::Sim(SimOp::RestoreLink));
    rig.advance(secs(5));
    assert!(rig.stopped_by_app(before));
    assert_eq!(rig.view().run.mode, RunMode::None);
}
