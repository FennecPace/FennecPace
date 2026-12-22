//! Machines that do not keep to FTMS, one quirk per test, against the simulated treadmill. The
//! rig's own checks (range, cap, ramp step, confirmation) run on every write here too.

use super::*;

/// A machine like the first real one seen: 0.80 to 19.32 km/h in steps of 0.16 that are really
/// tenths of a mile per hour, an octet too many in every value, a countdown before the belt
/// moves.
fn real_machine(quirks: Quirks) -> SimConfig {
    let Ok(speed_range) = fennecpace_ftms::codec::range::SpeedRange::new(80, 1932, 16) else {
        unreachable!("valid range")
    };
    let Ok(inclination_range) = InclinationRange::new(0, 120, 1) else {
        unreachable!("valid range")
    };
    SimConfig {
        speed_range,
        inclination_range,
        quirks: Quirks {
            extra_octet: true,
            tenth_mph: true,
            start_countdown: Duration::from_millis(3400),
            ..quirks
        },
        ..SimConfig::full_control()
    }
}

/// Connected, started on the console, past the countdown and at a steady speed.
fn running(quirks: Quirks) -> Rig {
    let mut rig = Rig::connected(real_machine(quirks));
    rig.run(1000);
    rig.sim.console_start();
    rig.pump();
    rig.run(6000);
    assert!(rig.sim.state().speed > 0);
    rig.clear();
    rig
}

fn reaches(rig: &mut Rig, speed: u16) {
    rig.intent(Intent::SetSpeed(kmh(speed)));
    rig.run(60_000);
    let target = rig.sim.state().target_speed;
    assert!(
        target.abs_diff(speed) <= 8,
        "asked for {speed}, the belt goes to {target}"
    );
}

fn adapted(rig: &Rig, wanted: impl Fn(&Adaptation) -> bool) -> usize {
    rig.effects
        .iter()
        .filter(|effect| matches!(effect, Effect::Adapted(what) if wanted(what)))
        .count()
}

fn starts(rig: &Rig) -> usize {
    rig.wrote(Request::StartOrResume)
}

#[test]
fn unanswered_request_control_does_not_keep_targets_back() {
    let mut rig = running(Quirks {
        silence: Silence::RequestControl,
        ..Quirks::NONE
    });
    assert_eq!(rig.belt.control(), ControlState::Assumed);
    assert_eq!(rig.belt.mode(), Some(ProductMode::FullControl));
    reaches(&mut rig, 1000);
    assert_eq!(command_failures(&rig.effects), 0);
}

#[test]
fn machine_that_answers_nothing_at_all_is_driven_and_stopped() {
    let mut rig = running(Quirks {
        silence: Silence::Always,
        ..Quirks::NONE
    });
    reaches(&mut rig, 1000);
    rig.intent(Intent::SetIncline(percent(20)));
    rig.run(10_000);
    assert_eq!(rig.sim.state().target_incline, 20);
    assert_eq!(command_failures(&rig.effects), 0);
    rig.intent(Intent::StopNow);
    assert_eq!(rig.sim.state().belt, BeltState::Stopped);
    rig.run(20_000);
    // The standing belt is the answer.
    assert!(rig.saw(&Effect::Stopped));
    assert!(!rig.saw(&Effect::StopOnConsole));
    assert_eq!(command_failures(&rig.effects), 0);
}

#[test]
fn control_refused_at_first_is_asked_for_until_it_is_granted() {
    let mut rig = running(Quirks {
        refuse_control: 3,
        ..Quirks::NONE
    });
    assert_eq!(rig.belt.control(), ControlState::Granted);
    assert_eq!(rig.belt.mode(), Some(ProductMode::FullControl));
    reaches(&mut rig, 1000);
}

#[test]
fn target_asked_for_while_control_is_still_refused_is_sent_when_it_comes() {
    let mut rig = Rig::connected(real_machine(Quirks {
        refuse_control: 5,
        ..Quirks::NONE
    }));
    rig.sim.console_start();
    rig.pump();
    rig.intent(Intent::SetSpeed(kmh(900)));
    assert!(rig.belt.regaining_control());
    rig.run(60_000);
    assert!(rig.sim.state().target_speed.abs_diff(900) <= 8);
}

#[test]
fn control_that_never_comes_is_surfaced_and_the_target_becomes_a_prompt() {
    let mut rig = Rig::connected(real_machine(Quirks {
        refuse_control: u8::MAX,
        ..Quirks::NONE
    }));
    rig.sim.console_start();
    rig.pump();
    rig.intent(Intent::SetSpeed(kmh(900)));
    rig.run(60_000);
    // Asked while the belt stood, and after the last refusal no more: that one came with the belt
    // running.
    assert_eq!(rig.wrote(Request::RequestControl), 6);
    assert_eq!(rig.speed_writes(), Vec::<u16>::new());
    assert!(rig.saw(&Effect::NotWritten {
        intent: Intent::SetSpeed(kmh(900)),
        reason: Refusal::Axis(Unavailable::NoControl(NoControl::Refused(
            CommandOutcome::OperationFailed
        ))),
    }));
    // Asked by the user, the failure is told once, after the retries.
    rig.clear();
    rig.intent(Intent::RequestControl);
    rig.run(60_000);
    assert_eq!(command_failures(&rig.effects), 1);
}

#[test]
fn control_lost_in_the_middle_of_a_ramp_comes_back_and_the_ramp_goes_on() {
    let mut rig = running(Quirks::NONE);
    rig.intent(Intent::SetSpeed(kmh(1000)));
    rig.intent(Intent::SetIncline(percent(30)));
    rig.run(3000);
    rig.sim.forget_control();
    // Only the first write after it is checked against the permission: that is the point.
    rig.allow_without_control = true;
    rig.run(60_000);
    assert!(rig.sim.state().target_speed.abs_diff(1000) <= 8);
    assert_eq!(rig.sim.state().target_incline, 30);
    assert_eq!(command_failures(&rig.effects), 0);
    assert_eq!(starts(&rig), 0);
    // The mode the app shows does not flicker meanwhile.
    assert!(!rig.effects.iter().any(|e| matches!(e, Effect::Mode(_))));
}

#[test]
fn echo_of_the_apps_own_targets_ends_no_ramp() {
    let mut rig = running(Quirks {
        echo_targets: true,
        ..Quirks::NONE
    });
    rig.intent(Intent::SetIncline(percent(40)));
    reaches(&mut rig, 1200);
    assert_eq!(rig.sim.state().target_incline, 40);
    assert_eq!(rig.belt.view().speed, Some(kmh(1200)));
    assert!(adapted(&rig, |a| matches!(a, Adaptation::EchoIgnored(_))) > 4);
    assert!(
        !rig.effects
            .iter()
            .any(|e| matches!(e, Effect::MachineChanged(_)))
    );
}

#[test]
fn echo_counts_as_the_answer_where_there_is_none() {
    let mut rig = running(Quirks {
        echo_targets: true,
        silence: Silence::Targets,
        ..Quirks::NONE
    });
    reaches(&mut rig, 1200);
    assert_eq!(
        adapted(&rig, |a| matches!(a, Adaptation::Unanswered { .. })),
        0
    );
}

#[test]
fn console_change_wins_over_a_ramp_also_on_a_machine_that_echoes() {
    let mut rig = running(Quirks {
        echo_targets: true,
        ..Quirks::NONE
    });
    rig.intent(Intent::SetSpeed(kmh(1500)));
    rig.run(4000);
    rig.clear();
    rig.sim.console_set_speed(600);
    rig.pump();
    assert!(
        rig.effects
            .iter()
            .any(|e| matches!(e, Effect::MachineChanged(MachineChange::Speed(_))))
    );
    rig.run(20_000);
    assert_eq!(rig.speed_writes(), Vec::<u16>::new());
    // The next interval is sent again.
    reaches(&mut rig, 900);
}

#[test]
fn console_going_back_to_the_apps_last_target_is_followed() {
    let mut rig = running(Quirks::NONE);
    reaches(&mut rig, 400);
    rig.intent(Intent::SetSpeed(kmh(450)));
    rig.run(300);
    for speed in [1200, 448] {
        rig.sim.console_set_speed(speed);
        rig.pump();
        assert_eq!(rig.belt.view().speed, Some(kmh(speed)));
    }
}

#[test]
fn speeds_are_written_as_asked() {
    let mut rig = running(Quirks::NONE);
    reaches(&mut rig, 1000);
    // 10.00 km/h is not 0.80 plus a multiple of 0.16.
    assert_eq!(rig.speed_writes().last(), Some(&1000));
}

#[test]
fn speed_refused_as_invalid_is_rounded_to_the_increment_and_the_goal_is_kept() {
    let mut rig = running(Quirks {
        reject_off_grid: true,
        ..Quirks::NONE
    });
    rig.intent(Intent::SetSpeed(kmh(1000)));
    rig.run(60_000);
    let writes = rig.speed_writes();
    assert_eq!(writes.last(), Some(&992));
    // One refusal teaches it; every later value lies on the grid.
    assert!(writes.iter().skip(1).all(|speed| (speed - 80) % 16 == 0));
    assert_eq!(
        adapted(&rig, |a| matches!(a, Adaptation::SpeedOnIncrement(_))),
        1
    );
    assert_eq!(command_failures(&rig.effects), 0);
}

#[test]
fn start_as_the_last_resort_for_targets_is_sent_once_and_its_refusal_changes_nothing() {
    let mut rig = running(Quirks {
        speed_needs_start: true,
        ..Quirks::NONE
    });
    // The simulator refuses this Start, because the belt runs already.
    reaches(&mut rig, 1000);
    assert_eq!(starts(&rig), 1);
    assert_eq!(
        adapted(&rig, |a| matches!(
            a,
            Adaptation::StartForTargetsEnded(CommandOutcome::OperationFailed)
        )),
        1
    );
    assert_eq!(rig.wrote(Request::StopOrPause(StopKind::Stop)), 0);
    assert!(!rig.saw(&Effect::StartOnConsole));
    assert_eq!(command_failures(&rig.effects), 0);
    reaches(&mut rig, 1400);
    assert_eq!(starts(&rig), 1);
}

#[test]
fn healthy_machine_started_on_the_console_never_gets_a_start() {
    let mut rig = running(Quirks::NONE);
    reaches(&mut rig, 1000);
    assert_eq!(starts(&rig), 0);
}

#[test]
fn start_moves_the_belt_after_the_countdown_without_a_speed_target() {
    let mut rig = Rig::connected(real_machine(Quirks::NONE));
    rig.run(1000);
    rig.intent(Intent::Start);
    rig.run(20_000);
    assert_eq!(rig.sim.state().belt, BeltState::Running);
    assert!(rig.sim.state().speed > 0);
    assert_eq!(rig.speed_writes(), Vec::<u16>::new());
}

#[test]
fn lowest_speed_is_sent_once_if_the_belt_stands_six_seconds_after_start() {
    let mut rig = Rig::connected(real_machine(Quirks {
        start_needs_speed: true,
        ..Quirks::NONE
    }));
    rig.run(1000);
    rig.intent(Intent::Start);
    rig.run(5900);
    assert_eq!(rig.speed_writes(), Vec::<u16>::new());
    rig.run(100);
    assert_eq!(rig.speed_writes(), vec![80]);
    rig.run(30_000);
    assert_eq!(rig.speed_writes(), vec![80]);
    assert!(rig.sim.state().speed > 0);
}

#[test]
fn nothing_follows_a_start_that_was_stopped_at_the_app_or_at_the_machine() {
    let config = real_machine(Quirks {
        start_needs_speed: true,
        ..Quirks::NONE
    });
    for at_the_machine in [false, true] {
        let mut rig = Rig::connected(config);
        rig.run(1000);
        rig.intent(Intent::Start);
        rig.run(2000);
        if at_the_machine {
            rig.sim.console_stop();
            rig.pump();
        } else {
            rig.intent(Intent::Stop);
        }
        rig.run(30_000);
        assert_eq!(rig.speed_writes(), Vec::<u16>::new());
        assert_eq!(rig.sim.state().speed, 0);
    }
}

#[test]
fn refused_start_asks_for_the_console_and_sends_nothing_more() {
    let mut rig = Rig::connected(real_machine(Quirks {
        refuse_start: true,
        ..Quirks::NONE
    }));
    rig.run(1000);
    rig.clear();
    rig.intent(Intent::Start);
    assert!(rig.saw(&Effect::StartOnConsole));
    rig.run(30_000);
    assert_eq!(rig.writes, vec![Request::StartOrResume]);
}

#[test]
fn start_refused_for_want_of_control_is_sent_again_once_control_is_back() {
    let mut rig = Rig::connected(real_machine(Quirks::NONE));
    rig.run(1000);
    rig.sim.forget_control();
    rig.allow_without_control = true;
    rig.intent(Intent::Start);
    rig.run(10_000);
    assert_eq!(starts(&rig), 2);
    assert!(rig.sim.state().speed > 0);
    assert!(!rig.saw(&Effect::StartOnConsole));
}

#[test]
fn stop_goes_out_at_once_while_a_target_is_unanswered() {
    let mut rig = running(Quirks {
        silence: Silence::Targets,
        ..Quirks::NONE
    });
    rig.intent(Intent::SetSpeed(kmh(1000)));
    rig.run(300);
    rig.clear();
    rig.intent(Intent::StopNow);
    assert_eq!(rig.writes, vec![Request::StopOrPause(StopKind::Stop)]);
    assert!(rig.saw(&Effect::Stopped));
    rig.run(20_000);
    assert_eq!(rig.speed_writes(), Vec::<u16>::new());
    assert_eq!(command_failures(&rig.effects), 0);
}

#[test]
fn stop_refused_for_want_of_control_gets_control_and_is_sent_again() {
    // Forgotten without a word, and taken away at the machine.
    for told in [false, true] {
        let mut rig = running(Quirks::NONE);
        if told {
            rig.sim.console_take_control();
            rig.pump();
            assert!(rig.belt.can_stop_or_slow());
        } else {
            rig.sim.forget_control();
        }
        rig.clear();
        rig.intent(Intent::StopNow);
        rig.run(1000);
        let stop = Request::StopOrPause(StopKind::Stop);
        assert_eq!(rig.writes, vec![stop, Request::RequestControl, stop]);
        assert!(rig.saw(&Effect::Stopped));
        assert_eq!(rig.sim.state().belt, BeltState::Stopped);
    }
}

#[test]
fn stop_without_any_hope_of_control_asks_for_the_console_and_ends() {
    let mut rig = Rig::connected(real_machine(Quirks {
        refuse_control: u8::MAX,
        ..Quirks::NONE
    }));
    rig.sim.console_start();
    rig.pump();
    rig.run(20_000);
    rig.clear();
    rig.intent(Intent::Stop);
    assert_eq!(
        rig.writes.first(),
        Some(&Request::StopOrPause(StopKind::Stop))
    );
    assert!(rig.saw(&Effect::StopOnConsole));
    rig.run(10_000);
    assert_eq!(rig.belt.stop_state(), StopState::Idle);
    assert_eq!(rig.wrote(Request::StopOrPause(StopKind::Stop)), 1);
}

// --- a machine that sends no data while the belt stands -----------------------------------

/// How the belt was halted, and by whom it is started again.
#[derive(Debug, Clone, Copy)]
enum Halt {
    Stop,
    Pause,
}

/// Ran at 12 km/h, halted for a minute, and not a word from the machine since.
fn halted_at_speed(halt: Halt, quirks: Quirks) -> Rig {
    let mut rig = running(Quirks {
        quiet_when_stopped: true,
        ..quirks
    });
    reaches(&mut rig, 1200);
    rig.run(20_000);
    match halt {
        Halt::Stop => rig.intent(Intent::StopNow),
        Halt::Pause => rig.intent(Intent::Pause),
    }
    rig.run(60_000);
    assert_eq!(rig.sim.state().speed, 0);
    rig.clear();
    rig
}

#[test]
fn old_speed_is_not_taken_for_a_running_belt_after_the_next_start() {
    for halt in [Halt::Stop, Halt::Pause] {
        for on_console in [false, true] {
            let mut rig = halted_at_speed(halt, Quirks::NONE);
            if on_console {
                rig.sim.console_start();
                rig.pump();
            } else {
                rig.intent(Intent::Start);
            }
            rig.intent(Intent::SetSpeed(kmh(1000)));
            let case = format!("{halt:?}, started on the console: {on_console}");
            // The countdown: nothing goes out before the belt moves.
            rig.run(3000);
            assert_eq!(rig.sim.state().speed, 0, "{case}");
            assert_eq!(rig.speed_writes(), Vec::<u16>::new(), "{case}");
            // Then the ramp begins at what the belt really does, not at the old 12 km/h.
            rig.run(60_000);
            let first = rig.speed_writes().first().copied().unwrap_or(u16::MAX);
            assert!(first <= 80 + STEP, "{case}: first speed {first}");
            assert!(rig.sim.state().target_speed.abs_diff(1000) <= 8, "{case}");
        }
    }
}

/// As seen on a real machine: after the Stop it announces a target of 0.10 km/h and says nothing
/// more. No speed goes out before the belt reports that it moves.
#[test]
fn target_announced_after_a_stop_does_not_start_the_ramp_on_a_standing_belt() {
    let mut script = Script::running();
    script.data(794);
    script.intent(Intent::StopNow);
    script.notify(Characteristic::Status, &[0x05, 0x0a, 0x00]);
    script.elapse(5000);
    let before = script.writes.len();
    script.intent(Intent::Start);
    script.intent(Intent::SetSpeed(kmh(800)));
    for _ in 0..3 {
        script.elapse(1000);
    }
    assert_eq!(wrote(&script, before, SET_SPEED), 0);
    script.data(113);
    assert_eq!(wrote(&script, before, SET_SPEED), 1);
}

#[test]
fn belt_that_needs_a_speed_to_move_gets_the_lowest_one_at_the_second_start_too() {
    let mut rig = halted_at_speed(
        Halt::Stop,
        Quirks {
            start_needs_speed: true,
            ..Quirks::NONE
        },
    );
    rig.intent(Intent::Start);
    rig.run(20_000);
    assert_eq!(rig.speed_writes(), vec![80]);
    assert!(rig.sim.state().speed > 0);
}

// --- a machine that reports a little too much --------------------------------------------

/// How long a gentle stop from 8 km/h takes until the machine's Stop goes out, ms.
fn gentle_stop_takes(reads_high: u16) -> u64 {
    let mut rig = Rig::running(SimConfig {
        quirks: Quirks {
            reads_high,
            ..Quirks::NONE
        },
        ..SimConfig::full_control()
    });
    rig.intent(Intent::SetSpeed(kmh(800)));
    rig.run(30_000);
    rig.clear();
    rig.intent(Intent::Stop);
    for waited in 0..400 {
        if rig.wrote(Request::StopOrPause(StopKind::Stop)) > 0 {
            assert_eq!(rig.speed_writes().last(), Some(&400));
            return waited * 100;
        }
        rig.run(100);
    }
    unreachable!("never stopped")
}

#[test]
fn gentle_stop_takes_a_speed_just_above_the_walking_pace_for_it() {
    let exact = gentle_stop_takes(0);
    // As on the first real machine, and the most that still counts.
    for reads_high in [3, 20] {
        let took = gentle_stop_takes(reads_high);
        assert!(took <= exact + 1000, "{reads_high}: {took} ms, not {exact}");
    }
    // One more is not the walking pace: the belt is stopped when the wait is over.
    let took = gentle_stop_takes(21);
    assert!(
        (exact + 5000..=exact + 11_000).contains(&took),
        "{took} ms, not {exact}"
    );
}

#[test]
fn changed_gentle_stop_holds_for_the_next_stop_and_not_for_the_one_under_way() {
    let pace = |speed| {
        Some(GentleStop {
            walking_pace: kmh(speed),
            ..GentleStop::default()
        })
    };
    let mut rig = Rig::running(SimConfig::full_control());
    rig.intent(Intent::SetSpeed(kmh(800)));
    rig.run(30_000);
    rig.clear();
    rig.belt.set_gentle_stop(pace(600));
    rig.run(2000);
    assert_eq!(rig.writes, vec![], "a change writes nothing");
    rig.intent(Intent::Stop);
    rig.run(1000);
    rig.belt.set_gentle_stop(pace(200));
    rig.run(20_000);
    assert_eq!(rig.speed_writes().last(), Some(&600));
    assert!(rig.saw(&Effect::Stopped));

    // Switched off while it ramps: the belt still stops.
    let mut rig = Rig::running(SimConfig::full_control());
    rig.intent(Intent::SetSpeed(kmh(800)));
    rig.run(30_000);
    rig.intent(Intent::Stop);
    rig.run(1000);
    rig.belt.set_gentle_stop(None);
    rig.run(20_000);
    assert!(rig.saw(&Effect::Stopped));
    assert_eq!(rig.sim.state().belt, BeltState::Stopped);
}

// --- dropouts -----------------------------------------------------------------------------

/// At `speed`, then without a link for ten seconds.
fn dropped_at(speed: u16) -> Rig {
    let mut rig = running(Quirks::NONE);
    reaches(&mut rig, speed);
    rig.drop_link();
    rig.sim.advance(Duration::from_secs(10));
    rig.clear();
    rig
}

#[test]
fn run_carries_on_by_itself_when_the_belt_runs_on_as_before() {
    let mut rig = dropped_at(1200);
    // A slower interval began meanwhile.
    rig.intent(Intent::SetSpeed(kmh(900)));
    rig.connect();
    assert!(rig.belt.may_carry_on());
    rig.run(60_000);
    assert_eq!(rig.belt.gate(), GateState::Open);
    assert!(rig.effects.iter().any(|effect| matches!(
        effect,
        Effect::CarriedOn { request, .. } if request.speed == Some(kmh(900))
    )));
    assert!(rig.sim.state().target_speed.abs_diff(900) <= 8);
}

#[test]
fn faster_interval_after_a_dropout_is_ramped_to() {
    let mut rig = dropped_at(800);
    rig.intent(Intent::SetSpeed(kmh(1500)));
    rig.connect();
    // The steps are checked by the rig.
    rig.run(60_000);
    assert!(rig.sim.state().target_speed.abs_diff(1500) <= 8);
    assert!(rig.speed_writes().len() > 10);
}

#[test]
fn dropout_in_the_middle_of_a_ramp_carries_on() {
    let mut rig = running(Quirks::NONE);
    rig.intent(Intent::SetSpeed(kmh(1500)));
    rig.run(7000);
    rig.drop_link();
    rig.sim.advance(Duration::from_secs(5));
    rig.connect();
    rig.run(60_000);
    assert!(rig.sim.state().target_speed.abs_diff(1500) <= 8);
}

#[test]
fn belt_that_stands_or_was_changed_during_the_dropout_waits_for_the_user() {
    for change in [
        SimulatedTreadmill::console_stop as fn(&SimulatedTreadmill),
        |sim| sim.console_set_speed(800),
        |sim| sim.console_set_speed(1400),
        |sim| sim.console_set_incline(50),
        SimulatedTreadmill::pull_safety_key,
    ] {
        let mut rig = dropped_at(1200);
        change(&rig.sim);
        rig.sim.advance(Duration::from_secs(20));
        rig.connect();
        rig.run(20_000);
        assert_eq!(rig.belt.gate(), GateState::AwaitingConfirmation);
        assert!(!rig.belt.may_carry_on());
        assert_eq!(rig.writes, vec![Request::RequestControl]);
        assert!(
            !rig.effects
                .iter()
                .any(|e| matches!(e, Effect::CarriedOn { .. }))
        );
    }
}

#[test]
fn paused_run_and_stopped_run_do_not_carry_on() {
    for intent in [Intent::Pause, Intent::Stop] {
        let mut rig = dropped_at(1200);
        rig.intent(intent);
        rig.connect();
        assert!(!rig.belt.may_carry_on());
        rig.run(20_000);
        assert_eq!(rig.speed_writes(), Vec::<u16>::new());
    }
}

#[test]
fn without_a_belt_speed_for_five_seconds_the_user_is_asked() {
    let mut script = Script::running();
    script.link_down();
    script.link_up();
    script.elapse(4999);
    assert!(script.belt.may_carry_on());
    script.elapse(1);
    assert!(!script.belt.may_carry_on());
    script.data(500);
    assert_eq!(script.belt.gate(), GateState::AwaitingConfirmation);
}

#[test]
fn link_that_drops_again_before_the_first_report_still_carries_on() {
    let mut script = Script::running();
    script.link_down();
    script.link_up();
    script.link_down();
    script.link_up();
    script.data(500);
    script.data(500);
    assert_eq!(script.belt.gate(), GateState::Open);
}

#[test]
fn belt_stopped_just_before_the_link_is_back_waits_for_the_user() {
    let mut script = Script::running();
    script.link_down();
    script.link_up();
    let before = script.writes.len();
    for speed in [490, 440, 390, 300, 0] {
        script.data(speed);
        script.elapse(500);
    }
    assert_eq!(script.belt.gate(), GateState::AwaitingConfirmation);
    assert!(!script.belt.may_carry_on());
    assert_eq!(script.writes.len(), before);
}

// --- what must not happen while the machine keeps silent ----------------------------------

const SET_SPEED: u8 = 0x02;
const START: u8 = 0x07;

fn wrote(script: &Script, from: usize, op: u8) -> usize {
    script
        .writes
        .iter()
        .skip(from)
        .filter(|value| value.first() == Some(&op))
        .count()
}

/// The machine stops, says nothing of it, and refuses what comes meanwhile.
#[test]
fn no_start_as_a_last_resort_to_a_belt_that_slows_down() {
    let mut script = Script::running();
    script.answer = Answer::Result(0x04);
    script.intent(Intent::SetSpeed(kmh(1000)));
    for speed in (100..=490).rev().step_by(15) {
        script.data(speed);
        script.elapse(100);
    }
    assert!(wrote(&script, 0, SET_SPEED) > 1, "it was tried again");
    assert_eq!(wrote(&script, 0, START), 0);
}

#[test]
fn unanswered_start_does_not_undo_a_pause() {
    let mut script = Script::new(Some(SPEED_1_TO_20), Some(INCLINE_0_TO_15));
    script.answer = Answer::Silence;
    script.data(0);
    script.intent(Intent::Start);
    script.elapse(3000);
    script.data(100);
    script.intent(Intent::Pause);
    let effects = script.effects.len();
    for _ in 0..15 {
        script.elapse(1000);
        script.data(100);
    }
    assert!(
        !script.effects[effects..].contains(&Effect::PlanTimer(PlanTimer::Run)),
        "the user paused"
    );
    assert_eq!(wrote(&script, 0, SET_SPEED), 0);
}

#[test]
fn unanswered_start_does_not_undo_a_stop_on_the_console() {
    let mut script = Script::new(Some(SPEED_1_TO_20), Some(INCLINE_0_TO_15));
    script.answer = Answer::Silence;
    script.data(0);
    script.intent(Intent::Start);
    script.elapse(3000);
    script.data(300);
    script.notify(Characteristic::Status, &[0x02, 0x01]);
    script.data(250);
    script.elapse(2000);
    assert!(!script.belt.machine().belt_running());
    assert!(!script.effects.contains(&Effect::PlanTimer(PlanTimer::Run)));
}

// --- a pause that is carried out without an answer ------------------------------------------

/// A running belt and a Pause the machine never answers.
fn unanswered_pause() -> Script {
    let mut script = Script::running();
    script.answer = Answer::Silence;
    script.intent(Intent::Pause);
    script
}

/// Feeds one speed report a second, long enough for the Pause to be given up.
fn report(script: &mut Script, speeds: &[u16]) {
    for &speed in speeds {
        script.data(speed);
        script.elapse(1000);
    }
}

fn start_again(script: &mut Script) -> usize {
    script.answer = Answer::Result(0x01);
    script.effects.clear();
    let before = script.writes.len();
    script.intent(Intent::Start);
    wrote(script, before, START)
}

#[test]
fn start_after_an_unanswered_pause_starts_the_belt_that_stands() {
    let mut script = unanswered_pause();
    report(&mut script, &[400, 200, 0, 0, 0, 0]);
    assert!(!script.effects.contains(&Effect::PauseHoldsTimerOnly));
    assert!(!script.effects.contains(&Effect::CommandFailed {
        command: BeltCommand::Pause,
        outcome: CommandOutcome::Timeout,
    }));
    assert_eq!(script.belt.machine().motion(), Motion::Paused);
    assert_eq!(start_again(&mut script), 1);
    assert!(script.effects.contains(&Effect::PlanTimer(PlanTimer::Run)));
}

#[test]
fn start_after_an_unanswered_pause_starts_a_belt_that_came_to_stand_later() {
    let mut script = unanswered_pause();
    report(&mut script, &[480, 440, 400, 350, 300, 250]);
    assert!(
        script.effects.contains(&Effect::PauseHoldsTimerOnly),
        "the belt still moved when the answer was due"
    );
    report(&mut script, &[100, 0]);
    assert_eq!(start_again(&mut script), 1);
    assert!(script.effects.contains(&Effect::PlanTimer(PlanTimer::Run)));
}

#[test]
fn start_after_an_unanswered_pause_leaves_a_running_belt_alone() {
    let mut script = unanswered_pause();
    report(&mut script, &[500; 8]);
    assert!(script.effects.contains(&Effect::PauseHoldsTimerOnly));
    assert_eq!(start_again(&mut script), 0);
    assert_eq!(script.effects, vec![Effect::PlanTimer(PlanTimer::Run)]);
}

#[test]
fn pause_announced_instead_of_answered_is_a_pause() {
    // Before the answer is due, and after it was given up.
    for seconds in [1, 7] {
        let mut script = unanswered_pause();
        report(&mut script, &vec![450; seconds]);
        script.notify(Characteristic::Status, &[0x02, 0x02]);
        script.effects.clear();
        report(&mut script, &[200; 6]);
        assert!(!script.effects.contains(&Effect::PauseHoldsTimerOnly));
        assert_eq!(start_again(&mut script), 1, "{seconds} s");
    }
}

/// The last speed heard is the one from before the pause.
#[test]
fn belt_speed_that_is_no_longer_reported_does_not_count_as_running() {
    let mut script = unanswered_pause();
    script.data(500);
    script.elapse(5000);
    assert_eq!(start_again(&mut script), 1);

    let mut script = unanswered_pause();
    script.elapse(5000);
    script.data(500);
    script.elapse(2999);
    assert_eq!(start_again(&mut script), 0, "reported a moment ago");
    let mut script = unanswered_pause();
    script.elapse(5000);
    script.data(500);
    script.elapse(3000);
    assert_eq!(start_again(&mut script), 1);
}

/// The old target is as unknown as after a confirmed pause; one set on the console since is not.
#[test]
fn speed_set_on_the_console_during_an_unanswered_pause_is_kept() {
    for console in [None, Some(780)] {
        let mut script = unanswered_pause();
        report(&mut script, &[480, 440, 400, 350, 300, 250]);
        assert_eq!(script.belt.machine().speed_target(), None);
        if let Some(speed) = console {
            let [low, high] = u16::to_le_bytes(speed);
            script.notify(Characteristic::Status, &[0x05, low, high]);
        }
        report(&mut script, &[0]);
        assert_eq!(start_again(&mut script), 1);
        assert_eq!(script.belt.machine().speed_target(), console.map(kmh));
    }
}

#[test]
fn pause_refused_by_a_belt_that_stands_does_not_claim_that_it_moves() {
    let mut script = Script::running();
    script.data(0);
    script.answer = Answer::Result(0x04);
    script.intent(Intent::Pause);
    assert!(!script.effects.contains(&Effect::PauseHoldsTimerOnly));
    assert_eq!(start_again(&mut script), 1);
}

/// The belt can only be started on the console: the timer must not stay held for good.
#[test]
fn refused_start_after_a_pause_releases_the_timer_and_points_at_the_console() {
    let mut script = unanswered_pause();
    report(&mut script, &[480, 440, 400, 350, 300, 250, 0]);
    script.answer = Answer::Result(0x04);
    script.effects.clear();
    script.intent(Intent::Start);
    assert!(script.effects.contains(&Effect::StartOnConsole));
    assert!(script.effects.contains(&Effect::PlanTimer(PlanTimer::Run)));
}

/// Rule 3: a reconnect that is not confirmed holds this Start back like any other.
#[test]
fn start_after_a_pause_still_passes_the_reconnect_gate() {
    let mut script = Script::running();
    script.link_down();
    script.intent(Intent::Pause);
    script.link_up();
    script.data(0);
    assert_eq!(script.belt.gate(), GateState::AwaitingConfirmation);
    assert_eq!(start_again(&mut script), 0);
    assert!(!script.effects.contains(&Effect::PlanTimer(PlanTimer::Run)));
}

#[test]
fn machine_that_never_answers_can_be_paused_and_started_again() {
    for quiet_when_stopped in [false, true] {
        let mut rig = with_habits(
            Quirks {
                silence: Silence::Always,
                quiet_when_stopped,
                ..Quirks::NONE
            },
            Habits::default(),
        );
        rig.intent(Intent::Start);
        rig.run(10_000);
        assert_eq!(rig.sim.state().belt, BeltState::Running);
        rig.intent(Intent::Pause);
        rig.run(20_000);
        assert_eq!(rig.sim.state().belt, BeltState::Paused);
        rig.clear();
        rig.intent(Intent::Start);
        rig.run(10_000);
        assert_eq!(starts(&rig), 1);
        assert!(rig.saw(&Effect::PlanTimer(PlanTimer::Run)));
        assert_eq!(rig.sim.state().belt, BeltState::Running);
    }
}

#[test]
fn stop_does_not_wait_behind_an_unanswered_pause_or_start() {
    for blocker in [Intent::Pause, Intent::Start] {
        let mut script = Script::running();
        script.data(1200);
        script.answer = Answer::Silence;
        script.intent(blocker);
        script.elapse(1000);
        script.intent(Intent::Stop);
        assert_eq!(script.stop_writes(), 1, "{blocker:?}");
        assert_eq!(wrote(&script, 0, SET_SPEED), 0);
    }
}

/// The Start waits behind the Pause; somebody stops the belt at the machine meanwhile.
#[test]
fn start_that_waits_its_turn_is_not_sent_after_a_stop_at_the_machine() {
    // Stopped on the console, stopped by the safety key.
    for status in [&[0x02, 0x01][..], &[0x03][..]] {
        let mut script = unanswered_pause();
        script.elapse(1000);
        script.intent(Intent::Start);
        assert_eq!(wrote(&script, 0, START), 0, "it waits");
        script.notify(Characteristic::Status, status);
        script.effects.clear();
        for _ in 0..20 {
            script.elapse(1000);
        }
        assert_eq!(wrote(&script, 0, START), 0);
        assert!(!script.effects.contains(&Effect::StartOnConsole));
        assert!(!script.effects.contains(&Effect::PlanTimer(PlanTimer::Run)));
        // Asked for again, it is sent.
        assert_eq!(start_again(&mut script), 1);
    }
}

/// The machine announces the app's own Pause: the Start asked for since still counts.
#[test]
fn start_that_waits_behind_a_pause_is_sent_once_the_pause_is_over() {
    let mut script = unanswered_pause();
    script.intent(Intent::Start);
    script.notify(Characteristic::Status, &[0x02, 0x02]);
    for _ in 0..6 {
        script.elapse(1000);
    }
    assert_eq!(wrote(&script, 0, START), 1);
}

/// A late answer to the first Stop must not be taken for one to the second.
#[test]
fn late_answer_to_an_old_stop_does_not_end_the_next_one() {
    let mut script = Script::running();
    script.answer = Answer::Silence;
    script.intent(Intent::StopNow);
    script.notify(Characteristic::Status, &[0x02, 0x01]);
    script.notify(Characteristic::Status, &[0x04]);
    script.data(900);
    script.intent(Intent::Stop);
    script.notify(Characteristic::ControlPoint, &[0x80, 0x08, 0x01]);
    script.elapse(1000);
    assert_eq!(script.stop_writes(), 2);
}

/// Resumed while the belt still coasts: the lowest speed is only for a belt that stands.
#[test]
fn lowest_speed_after_start_waits_for_a_report_of_the_belt() {
    for (reported, writes) in [(500, 0), (0, 1)] {
        let config = ControlConfig {
            habits: Habits {
                start: StartWay::StartThenSpeed,
                ..Habits::default()
            },
            ..ControlConfig::default()
        };
        let mut script = Script::with(config, Some(SPEED_1_TO_20), Some(INCLINE_0_TO_15));
        script.data(500);
        script.intent(Intent::Pause);
        script.intent(Intent::Start);
        script.elapse(100);
        assert_eq!(wrote(&script, 0, START), 1);
        assert_eq!(wrote(&script, 0, SET_SPEED), 0);
        script.data(reported);
        script.elapse(100);
        assert_eq!(wrote(&script, 0, SET_SPEED), writes, "{reported}");
    }
}

/// One press on the console is one increment, about as far as an echo may be rounded.
#[test]
fn one_press_on_the_console_ends_a_ramp_on_a_machine_that_does_not_echo() {
    let mut script = Script::running();
    script.intent(Intent::SetSpeed(kmh(1400)));
    for _ in 0..3 {
        script.elapse(1000);
    }
    let written = script
        .writes
        .iter()
        .rev()
        .find(|value| value.first() == Some(&SET_SPEED))
        .map(|value| u16::from_le_bytes([value[1], value[2]]))
        .unwrap_or_default();
    let [low, high] = (written - 10).to_le_bytes();
    script.notify(Characteristic::Status, &[0x05, low, high]);
    let before = script.writes.len();
    script.elapse(1000);
    script.elapse(10_000);
    assert_eq!(wrote(&script, before, SET_SPEED), 0);
}

#[test]
fn unanswered_stop_says_nothing_about_a_belt_started_again_since() {
    let mut script = Script::running();
    script.answer = Answer::Silence;
    script.intent(Intent::StopNow);
    script.data(0);
    script.notify(Characteristic::Status, &[0x02, 0x01]);
    script.elapse(2000);
    script.notify(Characteristic::Status, &[0x04]);
    let effects = script.effects.len();
    script.elapse(3000);
    assert!(!script.effects[effects..].contains(&Effect::Stopped));
    assert_ne!(script.belt.machine().motion(), Motion::Stopped);
}

// --- what a control test finds out -------------------------------------------------------

fn with_habits(quirks: Quirks, habits: Habits) -> Rig {
    let control = ControlConfig {
        habits,
        ..ControlConfig::default()
    };
    let mut rig = Rig::with(
        SimConfig {
            quirks,
            ..SimConfig::full_control()
        },
        control,
    );
    rig.connect();
    // Long enough for the retries of a refused Request Control.
    rig.run(8000);
    rig
}

fn refusing(control: ControlAccess) -> Quirks {
    Quirks {
        control,
        ..Quirks::NONE
    }
}

const DESPITE: Habits = Habits {
    start: StartWay::Unknown,
    pause: true,
    spacing: Duration::ZERO,
    despite_refusal: true,
};

#[test]
fn control_refused_with_the_belt_standing_is_asked_for_once_more_when_it_runs() {
    let mut rig = with_habits(refusing(ControlAccess::WhileRunning), Habits::default());
    assert!(!rig.belt.may_command());
    rig.clear();
    rig.sim.console_start();
    rig.pump();
    rig.run(5000);
    assert_eq!(rig.belt.control(), ControlState::Granted);
    assert_eq!(
        adapted(&rig, |a| *a == Adaptation::ControlForRunningBelt),
        1
    );
    // Asking moves nothing.
    assert_eq!(rig.speed_writes(), Vec::<u16>::new());
    reaches(&mut rig, 500);
}

#[test]
fn control_refused_again_with_the_belt_running_is_not_asked_for_in_a_loop() {
    let mut rig = with_habits(
        refusing(ControlAccess::RefusedAndIgnores),
        Habits::default(),
    );
    rig.sim.console_start();
    rig.pump();
    rig.run(20_000);
    rig.clear();
    rig.run(60_000);
    assert_eq!(rig.wrote(Request::RequestControl), 0);
    assert_eq!(
        adapted(&rig, |a| *a == Adaptation::ControlForRunningBelt),
        0
    );
}

#[test]
fn control_taken_away_at_the_machine_is_not_asked_back_when_the_belt_starts() {
    let mut rig = with_habits(Quirks::NONE, Habits::default());
    rig.sim.console_start();
    rig.pump();
    rig.run(3000);
    rig.sim.console_take_control();
    rig.pump();
    rig.sim.console_stop();
    rig.pump();
    rig.run(5000);
    rig.clear();
    rig.sim.console_start();
    rig.pump();
    rig.run(10_000);
    assert_eq!(rig.wrote(Request::RequestControl), 0);
    assert!(!rig.belt.may_command());
}

#[test]
fn a_refusing_machine_is_commanded_only_when_that_was_allowed() {
    let quirks = refusing(ControlAccess::RefusedButObeys);
    let mut rig = with_habits(quirks, Habits::default());
    rig.sim.console_start();
    rig.pump();
    rig.run(10_000);
    rig.intent(Intent::SetSpeed(kmh(500)));
    rig.run(20_000);
    assert_eq!(rig.speed_writes(), Vec::<u16>::new());

    rig.belt.set_habits(DESPITE);
    assert!(rig.belt.commands_despite_refusal());
    reaches(&mut rig, 500);
    // Taken back in the middle of a ramp: nothing more is written.
    rig.intent(Intent::SetSpeed(kmh(1500)));
    rig.run(2000);
    rig.belt.set_habits(Habits::default());
    rig.clear();
    rig.run(20_000);
    assert_eq!(rig.speed_writes(), Vec::<u16>::new());
    rig.intent(Intent::StopNow);
    rig.run(1000);
    assert_eq!(rig.wrote(Request::StopOrPause(StopKind::Stop)), 1);
}

#[test]
fn control_despite_a_refusal_does_not_cover_control_that_was_lost() {
    // Granted, then taken away at the machine, then refused.
    let mut rig = with_habits(refusing(ControlAccess::WhileRunning), DESPITE);
    rig.sim.console_start();
    rig.pump();
    rig.run(5000);
    assert_eq!(rig.belt.control(), ControlState::Granted);
    rig.sim.console_take_control();
    rig.pump();
    assert!(!rig.belt.may_command());
    rig.sim.console_stop();
    rig.pump();
    rig.run(5000);
    rig.intent(Intent::RequestControl);
    rig.run(10_000);
    assert!(matches!(
        rig.belt.control(),
        ControlState::Denied(NoControl::Refused(_))
    ));
    assert!(!rig.belt.commands_despite_refusal());
    rig.clear();
    rig.intent(Intent::Start);
    rig.run(2000);
    assert_eq!(starts(&rig), 0);
}

#[test]
fn control_despite_a_refusal_still_waits_for_the_reconnect_confirmation() {
    let mut rig = with_habits(refusing(ControlAccess::RefusedButObeys), DESPITE);
    rig.sim.console_start();
    rig.pump();
    rig.run(8000);
    reaches(&mut rig, 500);
    rig.drop_link();
    // Somebody is at the console meanwhile: the run does not carry on by itself.
    rig.sim.console_set_speed(1200);
    rig.run(8000);
    rig.clear();
    rig.connect();
    rig.run(10_000);
    assert_eq!(rig.belt.gate(), GateState::AwaitingConfirmation);
    // `check_write` refuses any target before the confirmation.
    rig.intent(Intent::SetSpeed(kmh(600)));
    rig.run(5000);
    assert_eq!(rig.speed_writes(), Vec::<u16>::new());
}

#[test]
fn every_way_to_start_moves_the_machine_it_is_for() {
    let after_start = Quirks {
        start_needs_speed: true,
        ..Quirks::NONE
    };
    let on_speed = Quirks {
        refuse_start: true,
        starts_on_speed: true,
        ..Quirks::NONE
    };
    for (quirks, way) in [
        (Quirks::NONE, StartWay::Start),
        (after_start, StartWay::StartThenSpeed),
        (on_speed, StartWay::Speed),
        (Quirks::NONE, StartWay::SpeedThenStart),
    ] {
        let mut rig = with_habits(
            quirks,
            Habits {
                start: way,
                ..Habits::default()
            },
        );
        rig.clear();
        rig.intent(Intent::Start);
        // Sooner than the lowest speed that comes late on an unknown machine.
        rig.run(3000);
        assert_eq!(rig.sim.state().speed, 100, "{way:?}");
        assert_eq!(command_failures(&rig.effects), 0, "{way:?}");
        assert!(rig.saw(&Effect::PlanTimer(PlanTimer::Run)), "{way:?}");
    }
}

#[test]
fn start_alone_does_not_add_a_speed() {
    let quirks = Quirks {
        start_needs_speed: true,
        ..Quirks::NONE
    };
    let mut rig = with_habits(
        quirks,
        Habits {
            start: StartWay::Start,
            ..Habits::default()
        },
    );
    rig.intent(Intent::Start);
    rig.run(20_000);
    assert_eq!(rig.sim.state().speed, 0);
    assert_eq!(rig.speed_writes(), Vec::<u16>::new());
}

#[test]
fn start_by_speed_never_slows_a_running_belt() {
    let mut rig = with_habits(
        Quirks::NONE,
        Habits {
            start: StartWay::Speed,
            ..Habits::default()
        },
    );
    rig.sim.console_start();
    rig.sim.console_set_speed(900);
    rig.pump();
    rig.run(12_000);
    rig.clear();
    rig.intent(Intent::Start);
    rig.run(3000);
    assert_eq!(rig.speed_writes(), Vec::<u16>::new());
    assert_eq!(rig.sim.state().target_speed, 900);
}

#[test]
fn stop_right_after_a_start_by_speed_wins() {
    let mut rig = with_habits(
        Quirks::NONE,
        Habits {
            start: StartWay::SpeedThenStart,
            ..Habits::default()
        },
    );
    rig.mute = true;
    rig.clear();
    rig.intent(Intent::Start);
    rig.intent(Intent::StopNow);
    rig.mute = false;
    rig.run(10_000);
    assert_eq!(rig.wrote(Request::StopOrPause(StopKind::Stop)), 1);
    assert_eq!(starts(&rig), 0);
    assert_eq!(rig.sim.state().belt, BeltState::Stopped);
}

#[test]
fn targets_keep_the_spacing_the_machine_needs_and_steps_stay_as_small() {
    let quirks = Quirks {
        target_spacing: Duration::from_millis(1400),
        ..Quirks::NONE
    };
    let run = |spacing| {
        let mut rig = with_habits(
            quirks,
            Habits {
                spacing,
                ..Habits::default()
            },
        );
        rig.sim.console_start();
        rig.pump();
        rig.run(3000);
        // `check_write` holds every step to the ramp.
        rig.intent(Intent::SetSpeed(kmh(500)));
        rig.intent(Intent::SetIncline(percent(30)));
        rig.run(60_000);
        let state = rig.sim.state();
        (state.target_speed, state.target_incline)
    };
    assert_ne!(run(Duration::ZERO), (500, 30));
    assert_eq!(run(Duration::from_secs(2)), (500, 30));
}

#[test]
fn a_stop_does_not_wait_for_the_spacing() {
    let time_to_stop = |spacing| {
        let mut rig = with_habits(
            Quirks::NONE,
            Habits {
                spacing,
                ..Habits::default()
            },
        );
        rig.sim.console_start();
        rig.sim.console_set_speed(900);
        rig.pump();
        rig.run(12_000);
        rig.intent(Intent::SetSpeed(kmh(910)));
        rig.run(300);
        rig.intent(Intent::Stop);
        let mut ticks = 0;
        while rig.sim.state().belt != BeltState::Stopped && ticks < 600 {
            rig.run(100);
            ticks += 1;
        }
        ticks
    };
    assert_eq!(
        time_to_stop(Duration::from_secs(3)),
        time_to_stop(Duration::ZERO)
    );
}

#[test]
fn a_stop_during_a_spacing_probe_ramps_at_the_users_pace() {
    let mut rig = with_habits(Quirks::NONE, Habits::default());
    rig.sim.console_start();
    rig.sim.console_set_speed(900);
    rig.pump();
    rig.run(12_000);
    let step = rig.belt.probe_spacing(Some(Duration::from_secs(3)));
    assert_eq!(step.map(NonZeroU16::get), Some(10));
    rig.intent(Intent::SetSpeed(kmh(940)));
    rig.run(1000);
    rig.intent(Intent::Stop);
    rig.run(14_000);
    assert_eq!(rig.sim.state().belt, BeltState::Stopped);
}

#[test]
fn a_spacing_probe_is_never_faster_than_the_ramp() {
    let mut rig = with_habits(Quirks::NONE, Habits::default());
    rig.intent(Intent::SetRampRate(RampRate::from_centi_kmh_per_s(20)));
    assert!(
        rig.belt
            .probe_spacing(Some(Duration::from_millis(500)))
            .is_some()
    );
    assert!(
        rig.belt
            .probe_spacing(Some(Duration::from_millis(250)))
            .is_none()
    );
}

#[test]
fn a_pause_that_does_not_work_holds_the_timer_only() {
    let mut rig = with_habits(
        Quirks {
            ignores_pause: true,
            ..Quirks::NONE
        },
        Habits {
            pause: false,
            ..Habits::default()
        },
    );
    rig.intent(Intent::Start);
    rig.run(5000);
    rig.clear();
    rig.intent(Intent::Pause);
    assert!(rig.saw(&Effect::PauseHoldsTimerOnly));
    assert_eq!(rig.wrote(Request::StopOrPause(StopKind::Pause)), 0);
    rig.intent(Intent::Start);
    assert!(rig.saw(&Effect::PlanTimer(PlanTimer::Run)));
    assert_eq!(starts(&rig), 0);
}

#[test]
fn reset_is_sent_to_a_standing_belt_only() {
    let mut rig = with_habits(Quirks::NONE, Habits::default());
    rig.sim.console_start();
    rig.pump();
    rig.run(3000);
    rig.intent(Intent::Reset);
    assert!(rig.saw(&Effect::NotWritten {
        intent: Intent::Reset,
        reason: Refusal::NotStanding,
    }));
    assert_eq!(rig.wrote(Request::Reset), 0);
    rig.intent(Intent::StopNow);
    rig.run(5000);
    rig.intent(Intent::Reset);
    rig.run(1000);
    assert_eq!(rig.wrote(Request::Reset), 1);
    rig.intent(Intent::RequestControl);
    rig.run(1000);
    assert_eq!(rig.belt.control(), ControlState::Granted);
}
