//! Tests of the session state machine. Bytes are fed in by hand, so every path is exact and
//! needs no transport.

use super::*;
use crate::codec::control_point::StopKind;
use crate::transport::error_code;

const TARGET_TIMEOUT: Duration = Duration::from_secs(1);
const CONTROL_TIMEOUT: Duration = Duration::from_millis(500);
const RETRY: Duration = Duration::from_secs(1);
const RETRIES: usize = 5;
const SPEED_RANGE: [u8; 6] = [100, 0, 0xD0, 0x07, 10, 0]; // 1.00 to 20.00 km/h, step 0.10
const INCLINE_RANGE: [u8; 6] = [0, 0, 150, 0, 5, 0]; // 0.0 to 15.0 %, step 0.5
const FEATURE: [u8; 8] = [0x0C, 0x10, 0, 0, 0x03, 0, 0, 0];

/// What the peripheral answers during the connect sequence.
struct Peripheral {
    control_point: Result<(), GattFailure>,
    data: Result<(), GattFailure>,
    status: Result<(), GattFailure>,
    feature: Result<&'static [u8], GattFailure>,
    speed_range: Result<&'static [u8], GattFailure>,
    incline_range: Result<&'static [u8], GattFailure>,
}

impl Peripheral {
    const FULL: Self = Self {
        control_point: Ok(()),
        data: Ok(()),
        status: Ok(()),
        feature: Ok(&FEATURE),
        speed_range: Ok(&SPEED_RANGE),
        incline_range: Ok(&INCLINE_RANGE),
    };

    fn answer(&self, action: &Action) -> Option<Event<'static>> {
        match *action {
            Action::Subscribe(characteristic) => Some(Event::Subscribed {
                characteristic,
                result: match characteristic {
                    Characteristic::ControlPoint => self.control_point,
                    Characteristic::TreadmillData => self.data,
                    _ => self.status,
                },
            }),
            Action::Read(characteristic) => Some(Event::ReadDone {
                characteristic,
                result: match characteristic {
                    Characteristic::Feature => self.feature,
                    Characteristic::SpeedRange => self.speed_range,
                    _ => self.incline_range,
                },
            }),
            Action::Write { .. } => None,
        }
    }
}

/// Feeds `event` in and keeps answering subscribes and reads until none is left. Returns every
/// output in order.
fn run(session: &mut Session, peripheral: &Peripheral, event: Event<'_>) -> Vec<Output> {
    let mut all = Vec::new();
    let mut out = Vec::new();
    session.handle(event, &mut out);
    while !out.is_empty() {
        let batch = std::mem::take(&mut out);
        for output in batch {
            if let Output::Do(action) = &output
                && let Some(answer) = peripheral.answer(action)
            {
                session.handle(answer, &mut out);
            }
            all.push(output);
        }
    }
    all
}

fn feed(session: &mut Session, event: Event<'_>) -> Vec<Output> {
    let mut out = Vec::new();
    session.handle(event, &mut out);
    out
}

fn respond(session: &mut Session, op: OpCode, result: u8) -> Vec<Output> {
    feed(
        session,
        Event::Notification {
            characteristic: Characteristic::ControlPoint,
            value: &[0x80, u8::from(op), result],
        },
    )
}

fn status(session: &mut Session, value: &[u8]) -> Vec<Output> {
    feed(
        session,
        Event::Notification {
            characteristic: Characteristic::Status,
            value,
        },
    )
}

fn submit(
    session: &mut Session,
    request: Request,
) -> (Result<CommandId, SubmitError>, Vec<Output>) {
    let mut out = Vec::new();
    let id = session.submit(request, &mut out);
    (id, out)
}

/// Submits a command that must be accepted.
fn send(session: &mut Session, request: Request) -> Vec<Output> {
    let (id, outputs) = submit(session, request);
    assert!(id.is_ok(), "{request:?} was refused: {id:?}");
    outputs
}

/// A session with control granted on a full-control machine.
fn granted() -> Session {
    let mut session = Session::new(SessionConfig::default());
    run(&mut session, &Peripheral::FULL, Event::LinkUp);
    respond(&mut session, OpCode::RequestControl, 0x01);
    assert_eq!(session.control(), ControlState::Granted);
    session
}

fn writes(outputs: &[Output]) -> Vec<Vec<u8>> {
    outputs
        .iter()
        .filter_map(|output| match output {
            Output::Do(Action::Write { value, .. }) => Some(value.clone()),
            _ => None,
        })
        .collect()
}

fn outcomes(outputs: &[Output]) -> Vec<(Request, CommandOutcome)> {
    outputs
        .iter()
        .filter_map(|output| match output {
            Output::Finished {
                request, outcome, ..
            } => Some((*request, *outcome)),
            _ => None,
        })
        .collect()
}

// --- connect sequence ---------------------------------------------------------------------

#[test]
fn connect_sequence_follows_plan_phase_2_order() {
    let mut session = Session::new(SessionConfig::default());
    let outputs = run(&mut session, &Peripheral::FULL, Event::LinkUp);
    let actions: Vec<_> = outputs
        .iter()
        .filter_map(|output| match output {
            Output::Do(action) => Some(action.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(actions.len(), 7);
    assert_eq!(
        actions.get(..6),
        Some(
            &[
                Action::Subscribe(Characteristic::ControlPoint),
                Action::Subscribe(Characteristic::TreadmillData),
                Action::Subscribe(Characteristic::Status),
                Action::Read(Characteristic::Feature),
                Action::Read(Characteristic::SpeedRange),
                Action::Read(Characteristic::InclinationRange),
            ][..]
        )
    );
    // Request Control is the first and only write, and nothing is ready before its answer.
    assert_eq!(writes(&outputs), vec![vec![0x00]]);
    assert_eq!(session.state(), SessionState::Connecting);
    assert_eq!(session.capabilities(), None);

    let outputs = respond(&mut session, OpCode::RequestControl, 0x01);
    assert!(matches!(
        outputs.last(),
        Some(Output::Ready {
            control: ControlState::Granted,
            capabilities: Capabilities {
                feature: Some(_),
                speed_range: RangeReport::Valid(_),
                inclination_range: RangeReport::Valid(_),
                control_point: true,
                status: true,
            },
        })
    ));
    assert_eq!(session.state(), SessionState::Ready);
}

#[test]
fn mode_c_control_point_absent_is_ready_without_control_and_without_writes() {
    let peripheral = Peripheral {
        control_point: Err(GattFailure::NotFound),
        ..Peripheral::FULL
    };
    let mut session = Session::new(SessionConfig::default());
    let outputs = run(&mut session, &peripheral, Event::LinkUp);
    assert!(writes(&outputs).is_empty());
    let denied = ControlState::Denied(NoControl::ControlPointAbsent);
    assert!(matches!(
        outputs.last(),
        Some(Output::Ready { control, capabilities }) if *control == denied && !capabilities.control_point
    ));
    // Not even Request Control is accepted: there is nothing to write it to.
    assert_eq!(
        submit(&mut session, Request::RequestControl),
        (
            Err(SubmitError::NoControl(NoControl::ControlPointAbsent)),
            vec![]
        )
    );
    assert_eq!(
        submit(&mut session, Request::SetTargetSpeed(500)).0,
        Err(SubmitError::NoControl(NoControl::ControlPointAbsent))
    );
}

#[test]
fn refused_control_is_asked_for_again_a_limited_number_of_times() {
    let mut session = Session::new(SessionConfig::default());
    run(&mut session, &Peripheral::FULL, Event::LinkUp);
    let outputs = respond(&mut session, OpCode::RequestControl, 0x05);
    let denied = ControlState::Denied(NoControl::Refused(CommandOutcome::ControlNotPermitted));
    assert!(matches!(outputs.last(), Some(Output::Ready { control, .. }) if *control == denied));
    assert!(session.regaining_control());
    for _ in 0..RETRIES {
        let early = RETRY - Duration::from_nanos(1);
        assert_eq!(feed(&mut session, Event::Elapsed(early)), vec![]);
        let outputs = feed(&mut session, Event::Elapsed(Duration::from_nanos(1)));
        assert_eq!(writes(&outputs), vec![vec![0x00]]);
        respond(&mut session, OpCode::RequestControl, 0x05);
        assert_eq!(session.control(), denied);
    }
    // The tries are used up: nothing more by itself, whatever time passes.
    assert!(!session.regaining_control());
    assert_eq!(feed(&mut session, Event::Elapsed(Duration::MAX)), vec![]);
    assert_eq!(session.control(), denied);
    // Data still flows in this state.
    let outputs = feed(
        &mut session,
        Event::Notification {
            characteristic: Characteristic::TreadmillData,
            value: &[0x00, 0x00, 0xE8, 0x03],
        },
    );
    assert!(
        matches!(outputs.as_slice(), [Output::Data(data)] if data.instantaneous_speed == Some(1000))
    );
}

#[test]
fn unanswered_request_control_ends_setup_and_commands_are_sent_anyway() {
    let mut session = Session::new(SessionConfig::default());
    run(&mut session, &Peripheral::FULL, Event::LinkUp);
    let early = CONTROL_TIMEOUT - Duration::from_nanos(1);
    assert_eq!(feed(&mut session, Event::Elapsed(early)), vec![]);
    let outputs = feed(&mut session, Event::Elapsed(Duration::from_nanos(1)));
    assert!(
        matches!(outputs.last(), Some(Output::Ready { control, .. }) if *control == ControlState::Assumed)
    );
    assert!(session.control().is_usable());
    let outputs = send(&mut session, Request::SetTargetSpeed(500));
    assert_eq!(writes(&outputs), vec![vec![0x02, 0xF4, 0x01]]);
}

/// A session whose Request Control was never answered.
fn assumed() -> Session {
    let mut session = Session::new(SessionConfig::default());
    run(&mut session, &Peripheral::FULL, Event::LinkUp);
    feed(&mut session, Event::Elapsed(CONTROL_TIMEOUT));
    assert_eq!(session.control(), ControlState::Assumed);
    session
}

#[test]
fn late_answer_to_request_control_still_counts() {
    let mut session = assumed();
    let outputs = respond(&mut session, OpCode::RequestControl, 0x01);
    assert_eq!(
        outputs.last(),
        Some(&Output::ControlChanged(ControlState::Granted))
    );

    // Also while another command waits for its answer, which it does not end.
    let mut session = assumed();
    send(&mut session, Request::SetTargetSpeed(500));
    let outputs = respond(&mut session, OpCode::RequestControl, 0x05);
    let denied = ControlState::Denied(NoControl::Refused(CommandOutcome::ControlNotPermitted));
    assert_eq!(outputs.last(), Some(&Output::ControlChanged(denied)));
    assert!(session.in_flight().is_some());
    assert!(session.regaining_control());
}

#[test]
fn unanswered_second_request_keeps_the_control_that_was_granted() {
    let mut session = granted();
    send(&mut session, Request::RequestControl);
    feed(&mut session, Event::Elapsed(CONTROL_TIMEOUT));
    assert_eq!(session.control(), ControlState::Granted);
}

#[test]
fn status_unavailable_denies_control_because_console_changes_would_be_invisible() {
    let peripheral = Peripheral {
        status: Err(GattFailure::NotFound),
        ..Peripheral::FULL
    };
    let mut session = Session::new(SessionConfig::default());
    let outputs = run(&mut session, &peripheral, Event::LinkUp);
    assert!(writes(&outputs).is_empty());
    assert_eq!(
        session.control(),
        ControlState::Denied(NoControl::StatusUnavailable(GattFailure::NotFound))
    );
}

#[test]
fn treadmill_data_unavailable_fails_setup_for_good() {
    let peripheral = Peripheral {
        data: Err(GattFailure::NotFound),
        ..Peripheral::FULL
    };
    let mut session = Session::new(SessionConfig::default());
    let outputs = run(&mut session, &peripheral, Event::LinkUp);
    let failure = SetupFailure::TreadmillDataUnavailable(GattFailure::NotFound);
    assert_eq!(outputs.last(), Some(&Output::SetupFailed(failure)));
    assert_eq!(session.state(), SessionState::Failed(failure));
    assert_eq!(feed(&mut session, Event::Elapsed(Duration::MAX)), vec![]);
    assert_eq!(
        submit(&mut session, Request::RequestControl).0,
        Err(SubmitError::NotReady)
    );
    // Only a link drop leaves the state.
    assert_eq!(feed(&mut session, Event::LinkDown), vec![Output::LinkDown]);
    assert_eq!(session.state(), SessionState::Idle);
}

#[test]
fn absent_ranges_and_feature_are_reported_as_absent() {
    let peripheral = Peripheral {
        feature: Err(GattFailure::Other),
        speed_range: Err(GattFailure::NotFound),
        incline_range: Err(GattFailure::NotFound),
        ..Peripheral::FULL
    };
    let mut session = Session::new(SessionConfig::default());
    run(&mut session, &peripheral, Event::LinkUp);
    respond(&mut session, OpCode::RequestControl, 0x01);
    assert_eq!(
        session.capabilities(),
        Some(&Capabilities {
            feature: None,
            speed_range: RangeReport::Absent,
            inclination_range: RangeReport::Absent,
            control_point: true,
            status: true,
        })
    );
}

#[test]
fn zero_increment_and_inverted_ranges_are_reported_raw_and_wrong_lengths_as_malformed() {
    let peripheral = Peripheral {
        // Zero increment from a broken machine.
        speed_range: Ok(&[100, 0, 0xD0, 0x07, 0, 0]),
        // Minimum 5.0 % above maximum -1.0 %.
        incline_range: Ok(&[50, 0, 0xF6, 0xFF, 5, 0]),
        feature: Ok(&[1, 2, 3]),
        ..Peripheral::FULL
    };
    let mut session = Session::new(SessionConfig::default());
    let outputs = run(&mut session, &peripheral, Event::LinkUp);
    assert!(outputs.iter().any(|output| matches!(
        output,
        Output::Undecodable {
            characteristic: Characteristic::Feature,
            ..
        }
    )));
    respond(&mut session, OpCode::RequestControl, 0x01);
    let capabilities = session.capabilities().copied();
    assert_eq!(
        capabilities.map(|c| c.speed_range),
        Some(RangeReport::Invalid {
            minimum: 100,
            maximum: 2000,
            increment: 0
        })
    );
    assert_eq!(
        capabilities.map(|c| c.inclination_range),
        Some(RangeReport::Invalid {
            minimum: 50,
            maximum: -10,
            increment: 5
        })
    );
    assert_eq!(capabilities.map(|c| c.feature), Some(None));

    assert_eq!(speed_report(&[]), RangeReport::Malformed);
    assert_eq!(speed_report(&[0; 7]), RangeReport::Malformed);
    assert_eq!(inclination_report(&[0; 5]), RangeReport::Malformed);
}

#[test]
fn setup_step_timeout_counts_as_failure_and_a_late_result_is_ignored() {
    let mut session = Session::new(SessionConfig::default());
    let outputs = feed(&mut session, Event::LinkUp);
    assert_eq!(
        outputs,
        vec![Output::Do(Action::Subscribe(Characteristic::ControlPoint))]
    );
    // One nanosecond short of the timeout: still waiting. A zero step changes nothing.
    let short = Duration::from_secs(10) - Duration::from_nanos(1);
    assert_eq!(feed(&mut session, Event::Elapsed(short)), vec![]);
    assert_eq!(feed(&mut session, Event::Elapsed(Duration::ZERO)), vec![]);
    let outputs = feed(&mut session, Event::Elapsed(Duration::from_nanos(1)));
    assert_eq!(
        outputs,
        vec![Output::Do(Action::Subscribe(Characteristic::TreadmillData))]
    );
    // The late answer for the timed-out step does not move the sequence.
    let late = Event::Subscribed {
        characteristic: Characteristic::ControlPoint,
        result: Ok(()),
    };
    assert_eq!(feed(&mut session, late), vec![]);
    run(
        &mut session,
        &Peripheral::FULL,
        Event::Subscribed {
            characteristic: Characteristic::TreadmillData,
            result: Ok(()),
        },
    );
    assert_eq!(
        session.control(),
        ControlState::Denied(NoControl::IndicationsUnavailable(GattFailure::Timeout))
    );
}

#[test]
fn huge_time_step_during_setup_fails_one_step_only() {
    let mut session = Session::new(SessionConfig::default());
    feed(&mut session, Event::LinkUp);
    let outputs = feed(&mut session, Event::Elapsed(Duration::MAX));
    assert_eq!(
        outputs,
        vec![Output::Do(Action::Subscribe(Characteristic::TreadmillData))]
    );
}

#[test]
fn nothing_is_accepted_before_ready() {
    let mut session = Session::new(SessionConfig::default());
    assert_eq!(
        submit(&mut session, Request::SetTargetSpeed(500)),
        (Err(SubmitError::NotReady), vec![])
    );
    run(&mut session, &Peripheral::FULL, Event::LinkUp);
    // Connecting: the setup Request Control is in flight.
    assert_eq!(
        submit(&mut session, Request::SetTargetSpeed(500)).0,
        Err(SubmitError::NotReady)
    );
    // Notifications without a link are dropped.
    let mut idle = Session::new(SessionConfig::default());
    assert_eq!(status(&mut idle, &[0xFF]), vec![]);
}

// --- commands -----------------------------------------------------------------------------

#[test]
fn only_one_command_is_in_flight() {
    let mut session = granted();
    let (speed, outputs) = submit(&mut session, Request::SetTargetSpeed(500));
    assert_eq!(writes(&outputs), vec![vec![0x02, 0xF4, 0x01]]);
    let (_, outputs) = submit(&mut session, Request::SetTargetInclination(10));
    assert_eq!(outputs, vec![]);
    assert_eq!(session.in_flight().map(|(id, _)| Ok(id)), Some(speed));
    assert_eq!(session.queued(), 1);

    let outputs = respond(&mut session, OpCode::SetTargetSpeed, 0x01);
    assert_eq!(
        outcomes(&outputs),
        vec![(Request::SetTargetSpeed(500), CommandOutcome::Success)]
    );
    assert_eq!(writes(&outputs), vec![vec![0x03, 10, 0]]);
    assert_eq!(session.queued(), 0);
}

#[test]
fn queued_command_is_replaced_by_a_newer_one_of_the_same_kind() {
    let mut session = granted();
    send(&mut session, Request::SetTargetSpeed(500));
    let (_, outputs) = submit(&mut session, Request::SetTargetSpeed(600));
    assert_eq!(outputs, vec![]);
    let (_, outputs) = submit(&mut session, Request::SetTargetSpeed(700));
    assert_eq!(
        outcomes(&outputs),
        vec![(Request::SetTargetSpeed(600), CommandOutcome::Superseded)]
    );
    assert!(writes(&outputs).is_empty());
    assert_eq!(session.queued(), 1);
    // The command in flight is untouched; after it, only the latest target is written.
    let outputs = respond(&mut session, OpCode::SetTargetSpeed, 0x01);
    assert_eq!(writes(&outputs), vec![vec![0x02, 0xBC, 0x02]]);
}

#[test]
fn every_result_code_ends_the_command_with_its_typed_outcome() {
    let cases = [
        (0x01, CommandOutcome::Success),
        (0x02, CommandOutcome::OpCodeNotSupported),
        (0x03, CommandOutcome::InvalidParameter),
        (0x04, CommandOutcome::OperationFailed),
        (0x06, CommandOutcome::UnknownResult(0x06)),
        (0x00, CommandOutcome::UnknownResult(0x00)),
        (0xFF, CommandOutcome::UnknownResult(0xFF)),
    ];
    for (code, outcome) in cases {
        let mut session = granted();
        send(&mut session, Request::SetTargetInclination(-5));
        let outputs = respond(&mut session, OpCode::SetTargetInclination, code);
        assert_eq!(
            outcomes(&outputs),
            vec![(Request::SetTargetInclination(-5), outcome)],
            "result code {code:#04x}"
        );
        assert_eq!(session.in_flight(), None);
        assert_eq!(session.control(), ControlState::Granted);
        assert_eq!(outcome.is_success(), code == 0x01);
    }
}

#[test]
fn control_not_permitted_result_ends_control_and_empties_the_queue() {
    let mut session = granted();
    send(&mut session, Request::SetTargetSpeed(500));
    send(&mut session, Request::SetTargetInclination(10));
    let outputs = respond(&mut session, OpCode::SetTargetSpeed, 0x05);
    assert_eq!(
        outcomes(&outputs),
        vec![
            (
                Request::SetTargetSpeed(500),
                CommandOutcome::ControlNotPermitted
            ),
            (
                Request::SetTargetInclination(10),
                CommandOutcome::ControlLost
            ),
        ]
    );
    // Neither target is written again, but control is asked for at once.
    assert_eq!(writes(&outputs), vec![vec![0x00]]);
    let denied = ControlState::Denied(NoControl::NotPermitted);
    assert!(outputs.contains(&Output::ControlChanged(denied)));
    assert!(session.regaining_control());
}

#[test]
fn a_machine_that_grants_control_and_refuses_every_command_is_not_asked_for_ever() {
    let mut session = granted();
    let mut asked = 0;
    loop {
        send(&mut session, Request::SetTargetSpeed(500));
        let outputs = respond(&mut session, OpCode::SetTargetSpeed, 0x05);
        if writes(&outputs).is_empty() {
            break;
        }
        asked += 1;
        assert!(asked <= RETRIES);
        respond(&mut session, OpCode::RequestControl, 0x01);
    }
    assert_eq!(asked, RETRIES);
    assert!(!session.regaining_control());
    // The caller may always ask, and that brings the retries back.
    send(&mut session, Request::RequestControl);
    respond(&mut session, OpCode::RequestControl, 0x05);
    assert!(session.regaining_control());
}

#[test]
fn control_taken_at_the_machine_is_not_asked_back_by_itself() {
    let mut session = granted();
    status(&mut session, &[0xFF]);
    assert!(!session.regaining_control());
    assert_eq!(feed(&mut session, Event::Elapsed(Duration::MAX)), vec![]);
}

#[test]
fn command_times_out_exactly_at_the_timeout() {
    let mut session = granted();
    send(&mut session, Request::SetTargetSpeed(500));
    assert_eq!(feed(&mut session, Event::Elapsed(Duration::ZERO)), vec![]);
    let short = TARGET_TIMEOUT - Duration::from_nanos(1);
    assert_eq!(feed(&mut session, Event::Elapsed(short)), vec![]);
    let outputs = feed(&mut session, Event::Elapsed(Duration::from_nanos(1)));
    assert_eq!(
        outcomes(&outputs),
        vec![(Request::SetTargetSpeed(500), CommandOutcome::Timeout)]
    );
    // The late response matches nothing and is ignored.
    assert_eq!(
        respond(&mut session, OpCode::SetTargetSpeed, 0x01),
        vec![Output::UnexpectedResponse {
            request_op_code: 0x02
        }]
    );
}

#[test]
fn huge_time_step_times_out_one_command_and_gives_the_next_a_full_timeout() {
    let mut session = granted();
    send(&mut session, Request::SetTargetSpeed(500));
    send(&mut session, Request::SetTargetInclination(10));
    let outputs = feed(&mut session, Event::Elapsed(Duration::MAX));
    assert_eq!(
        outcomes(&outputs),
        vec![(Request::SetTargetSpeed(500), CommandOutcome::Timeout)]
    );
    assert_eq!(writes(&outputs), vec![vec![0x03, 10, 0]]);
    assert!(matches!(
        session.in_flight(),
        Some((_, Request::SetTargetInclination(10)))
    ));
}

#[test]
fn att_error_on_the_write_ends_the_command() {
    let mut session = granted();
    let (id, _) = submit(&mut session, Request::SetTargetSpeed(500));
    let Ok(id) = id else {
        unreachable!("submit accepted")
    };
    let failure = GattFailure::Att(error_code::PROCEDURE_ALREADY_IN_PROGRESS);
    let outputs = feed(
        &mut session,
        Event::Written {
            id,
            result: Err(failure),
        },
    );
    assert_eq!(
        outcomes(&outputs),
        vec![(Request::SetTargetSpeed(500), CommandOutcome::AttError(0xFE))]
    );
    assert!(!CommandOutcome::AttError(0xFE).is_success());

    let (id, _) = submit(&mut session, Request::SetTargetSpeed(500));
    let Ok(id) = id else {
        unreachable!("submit accepted")
    };
    let outputs = feed(
        &mut session,
        Event::Written {
            id,
            result: Err(GattFailure::Other),
        },
    );
    assert_eq!(
        outcomes(&outputs),
        vec![(Request::SetTargetSpeed(500), CommandOutcome::WriteFailed)]
    );
}

#[test]
fn write_result_for_an_earlier_command_does_not_touch_the_one_in_flight() {
    let mut session = granted();
    let (first, _) = submit(&mut session, Request::SetTargetSpeed(500));
    let Ok(first) = first else {
        unreachable!("submit accepted")
    };
    respond(&mut session, OpCode::SetTargetSpeed, 0x01);
    send(&mut session, Request::SetTargetSpeed(600));
    // The write response of the first command arrives after its indication.
    let late = Event::Written {
        id: first,
        result: Err(GattFailure::Other),
    };
    assert_eq!(feed(&mut session, late), vec![]);
    assert!(matches!(
        session.in_flight(),
        Some((_, Request::SetTargetSpeed(600)))
    ));
}

#[test]
fn successful_write_result_does_not_end_the_command() {
    let mut session = granted();
    let (id, _) = submit(&mut session, Request::SetTargetSpeed(500));
    let Ok(id) = id else {
        unreachable!("submit accepted")
    };
    assert_eq!(
        feed(&mut session, Event::Written { id, result: Ok(()) }),
        vec![]
    );
    assert!(session.in_flight().is_some());
}

#[test]
fn response_for_another_op_code_is_ignored() {
    let mut session = granted();
    send(&mut session, Request::SetTargetSpeed(500));
    assert_eq!(
        respond(&mut session, OpCode::SetTargetInclination, 0x01),
        vec![Output::UnexpectedResponse {
            request_op_code: 0x03
        }]
    );
    assert!(session.in_flight().is_some());
    // Truncated and foreign values are reported, not matched.
    let outputs = feed(
        &mut session,
        Event::Notification {
            characteristic: Characteristic::ControlPoint,
            value: &[0x80, 0x02],
        },
    );
    assert!(matches!(outputs.as_slice(), [Output::Undecodable { .. }]));
    assert!(session.in_flight().is_some());
}

#[test]
fn link_loss_ends_the_command_in_flight_and_the_queue() {
    let mut session = granted();
    send(&mut session, Request::SetTargetSpeed(500));
    send(&mut session, Request::SetTargetInclination(10));
    let outputs = feed(&mut session, Event::LinkDown);
    assert_eq!(
        outputs,
        vec![
            Output::Finished {
                id: CommandId(1),
                request: Request::SetTargetSpeed(500),
                outcome: CommandOutcome::LinkLost
            },
            Output::Finished {
                id: CommandId(2),
                request: Request::SetTargetInclination(10),
                outcome: CommandOutcome::LinkLost
            },
            Output::LinkDown,
        ]
    );
    assert_eq!(session.state(), SessionState::Idle);
    assert_eq!(
        session.control(),
        ControlState::Denied(NoControl::NotConnected)
    );
    assert_eq!(session.queued(), 0);
    // A second link-down is a no-op.
    assert_eq!(feed(&mut session, Event::LinkDown), vec![]);
}

#[test]
fn disconnected_write_result_is_a_link_loss() {
    let mut session = granted();
    let (id, _) = submit(&mut session, Request::SetTargetSpeed(500));
    let Ok(id) = id else {
        unreachable!("submit accepted")
    };
    let outputs = feed(
        &mut session,
        Event::Written {
            id,
            result: Err(GattFailure::Disconnected),
        },
    );
    assert_eq!(
        outcomes(&outputs),
        vec![(Request::SetTargetSpeed(500), CommandOutcome::LinkLost)]
    );
    assert_eq!(outputs.last(), Some(&Output::LinkDown));
}

#[test]
fn link_up_on_a_live_session_restarts_from_scratch() {
    let mut session = granted();
    send(&mut session, Request::SetTargetSpeed(500));
    let outputs = feed(&mut session, Event::LinkUp);
    assert_eq!(
        outcomes(&outputs),
        vec![(Request::SetTargetSpeed(500), CommandOutcome::LinkLost)]
    );
    assert_eq!(
        outputs.last(),
        Some(&Output::Do(Action::Subscribe(Characteristic::ControlPoint)))
    );
    assert_eq!(session.state(), SessionState::Connecting);
}

// --- control permission -------------------------------------------------------------------

#[test]
fn control_permission_lost_stops_target_writes_until_control_is_requested_again() {
    let mut session = granted();
    send(&mut session, Request::SetTargetInclination(10));
    send(&mut session, Request::SetTargetSpeed(500));
    let outputs = status(&mut session, &[0xFF]);
    let denied = ControlState::Denied(NoControl::PermissionLost);
    assert_eq!(
        outputs,
        vec![
            Output::Status(Status::ControlPermissionLost),
            Output::Finished {
                id: CommandId(2),
                request: Request::SetTargetSpeed(500),
                outcome: CommandOutcome::ControlLost
            },
            Output::ControlChanged(denied),
        ]
    );
    assert_eq!(
        submit(&mut session, Request::SetTargetSpeed(500)),
        (
            Err(SubmitError::NoControl(NoControl::PermissionLost)),
            vec![]
        )
    );
    // The command already written still gets its answer; nothing new is written after it.
    let outputs = respond(&mut session, OpCode::SetTargetInclination, 0x05);
    assert!(writes(&outputs).is_empty());

    let (id, outputs) = submit(&mut session, Request::RequestControl);
    assert!(id.is_ok());
    assert_eq!(writes(&outputs), vec![vec![0x00]]);
    // Still denied until the machine says yes.
    assert_eq!(
        submit(&mut session, Request::SetTargetSpeed(500)).0,
        Err(SubmitError::NoControl(NoControl::PermissionLost))
    );
    let outputs = respond(&mut session, OpCode::RequestControl, 0x01);
    assert_eq!(
        outputs.last(),
        Some(&Output::ControlChanged(ControlState::Granted))
    );
    assert!(submit(&mut session, Request::SetTargetSpeed(500)).0.is_ok());
}

#[test]
fn failed_re_request_of_control_stays_denied() {
    let mut session = granted();
    status(&mut session, &[0xFF]);
    send(&mut session, Request::RequestControl);
    let outputs = respond(&mut session, OpCode::RequestControl, 0x04);
    let denied = ControlState::Denied(NoControl::Refused(CommandOutcome::OperationFailed));
    assert_eq!(outputs.last(), Some(&Output::ControlChanged(denied)));
}

#[test]
fn machine_reset_status_and_own_reset_end_control() {
    let mut session = granted();
    let outputs = status(&mut session, &[0x01]);
    assert_eq!(
        outputs.last(),
        Some(&Output::ControlChanged(ControlState::Denied(
            NoControl::MachineReset
        )))
    );

    let mut session = granted();
    send(&mut session, Request::Reset);
    let outputs = respond(&mut session, OpCode::Reset, 0x01);
    assert_eq!(
        outputs.last(),
        Some(&Output::ControlChanged(ControlState::Denied(
            NoControl::ClientReset
        )))
    );
}

// --- stop and pause -----------------------------------------------------------------------

#[test]
fn stop_overtakes_the_queue_and_cancels_queued_speed_and_start() {
    let mut session = granted();
    send(&mut session, Request::SetTargetInclination(10));
    send(&mut session, Request::SetTargetSpeed(900));
    send(&mut session, Request::StartOrResume);
    send(&mut session, Request::SetTargetInclination(20));
    let (_, outputs) = submit(&mut session, Request::StopOrPause(StopKind::Stop));
    assert_eq!(
        outcomes(&outputs),
        vec![
            (Request::SetTargetInclination(10), CommandOutcome::Overtaken),
            (Request::SetTargetSpeed(900), CommandOutcome::Cancelled),
            (Request::StartOrResume, CommandOutcome::Cancelled),
        ]
    );
    // The Stop goes out at once, before the queued incline and without the pending answer.
    assert_eq!(writes(&outputs), vec![vec![0x08, 0x01]]);
    let outputs = respond(&mut session, OpCode::SetTargetInclination, 0x01);
    assert_eq!(
        outputs,
        vec![Output::UnexpectedResponse {
            request_op_code: 0x03
        }]
    );
    let outputs = respond(&mut session, OpCode::StopOrPause, 0x01);
    assert_eq!(writes(&outputs), vec![vec![0x03, 20, 0]]);
}

#[test]
fn stop_is_written_without_control_permission_where_there_is_a_control_point() {
    let mut session = granted();
    status(&mut session, &[0xFF]);
    assert!(session.can_write_stop());
    let outputs = send(&mut session, STOP);
    assert_eq!(writes(&outputs), vec![vec![0x08, 0x01]]);
    // A refusal does not make the session take control back from the console.
    let outputs = respond(&mut session, OpCode::StopOrPause, 0x05);
    assert_eq!(
        outcomes(&outputs),
        vec![(STOP, CommandOutcome::ControlNotPermitted)]
    );
    assert!(writes(&outputs).is_empty());
    assert_eq!(
        session.control(),
        ControlState::Denied(NoControl::PermissionLost)
    );
    // Pause is no Stop.
    assert_eq!(
        submit(&mut session, Request::StopOrPause(StopKind::Pause)).0,
        Err(SubmitError::NoControl(NoControl::PermissionLost))
    );

    let peripheral = Peripheral {
        control_point: Err(GattFailure::NotFound),
        ..Peripheral::FULL
    };
    let mut session = Session::new(SessionConfig::default());
    run(&mut session, &peripheral, Event::LinkUp);
    assert!(!session.can_write_stop());
    assert!(submit(&mut session, STOP).0.is_err());
}

#[test]
fn stop_goes_ahead_of_a_request_control_that_is_then_asked_again() {
    let mut session = granted();
    send(&mut session, Request::SetTargetSpeed(500));
    respond(&mut session, OpCode::SetTargetSpeed, 0x05);
    let outputs = send(&mut session, STOP);
    assert_eq!(writes(&outputs), vec![vec![0x08, 0x01]]);
    assert!(session.regaining_control());
    respond(&mut session, OpCode::StopOrPause, 0x01);
    let outputs = feed(&mut session, Event::Elapsed(RETRY));
    assert_eq!(writes(&outputs), vec![vec![0x00]]);
}

#[test]
fn stop_the_machine_was_too_busy_for_is_written_again() {
    let busy = Err(GattFailure::Att(error_code::PROCEDURE_ALREADY_IN_PROGRESS));
    let mut session = granted();
    send(&mut session, Request::SetTargetSpeed(500));
    let (id, _) = submit(&mut session, STOP);
    let Ok(id) = id else {
        unreachable!("submit accepted")
    };
    assert_eq!(
        feed(&mut session, Event::Written { id, result: busy }),
        vec![]
    );
    let early = STOP_RESEND - Duration::from_nanos(1);
    assert_eq!(feed(&mut session, Event::Elapsed(early)), vec![]);
    let outputs = feed(&mut session, Event::Elapsed(Duration::from_nanos(1)));
    assert_eq!(writes(&outputs), vec![vec![0x08, 0x01]]);
    // Still busy: the late answer to the other command brings the next try forward.
    feed(&mut session, Event::Written { id, result: busy });
    let outputs = respond(&mut session, OpCode::SetTargetSpeed, 0x01);
    assert_eq!(writes(&outputs), vec![vec![0x08, 0x01]]);
    let outputs = respond(&mut session, OpCode::StopOrPause, 0x01);
    assert_eq!(outcomes(&outputs), vec![(STOP, CommandOutcome::Success)]);
}

#[test]
fn second_stop_does_not_overtake_the_first() {
    let mut session = granted();
    send(&mut session, STOP);
    let outputs = send(&mut session, STOP);
    assert_eq!(outputs, vec![]);
}

#[test]
fn pause_behind_a_stop_is_dropped_and_a_stop_replaces_a_queued_pause() {
    let mut session = granted();
    send(&mut session, STOP);
    send(&mut session, STOP);
    let (_, outputs) = submit(&mut session, Request::StopOrPause(StopKind::Pause));
    assert_eq!(
        outcomes(&outputs),
        vec![(
            Request::StopOrPause(StopKind::Pause),
            CommandOutcome::Superseded
        )]
    );
    let outputs = respond(&mut session, OpCode::StopOrPause, 0x01);
    assert_eq!(writes(&outputs), vec![vec![0x08, 0x01]]);

    let mut session = granted();
    send(&mut session, Request::SetTargetInclination(10));
    send(&mut session, Request::StopOrPause(StopKind::Pause));
    let (_, outputs) = submit(&mut session, Request::StopOrPause(StopKind::Stop));
    assert_eq!(
        outcomes(&outputs),
        vec![
            (Request::SetTargetInclination(10), CommandOutcome::Overtaken),
            (
                Request::StopOrPause(StopKind::Pause),
                CommandOutcome::Superseded
            )
        ]
    );
    assert_eq!(writes(&outputs), vec![vec![0x08, 0x01]]);
}

/// Pause and Stop share an op code, so the answer does not say which of the two it is for.
#[test]
fn answer_to_an_overtaken_pause_is_not_taken_for_the_stop() {
    let pause = Request::StopOrPause(StopKind::Pause);
    let mut session = granted();
    send(&mut session, pause);
    let outputs = send(&mut session, STOP);
    assert_eq!(outcomes(&outputs), vec![(pause, CommandOutcome::Overtaken)]);
    assert_eq!(writes(&outputs), vec![vec![0x08, 0x01]]);
    // The Pause is answered, then the Stop.
    let outputs = respond(&mut session, OpCode::StopOrPause, 0x04);
    assert!(outcomes(&outputs).is_empty());
    let outputs = respond(&mut session, OpCode::StopOrPause, 0x01);
    assert_eq!(outcomes(&outputs), vec![(STOP, CommandOutcome::Success)]);

    // One answer only: the Stop is written once more after a second.
    let mut session = granted();
    send(&mut session, pause);
    send(&mut session, STOP);
    respond(&mut session, OpCode::StopOrPause, 0x01);
    assert!(
        writes(&feed(
            &mut session,
            Event::Elapsed(Duration::from_millis(999))
        ))
        .is_empty()
    );
    assert_eq!(
        writes(&feed(
            &mut session,
            Event::Elapsed(Duration::from_millis(1))
        )),
        vec![vec![0x08, 0x01]]
    );
    assert!(
        writes(&feed(
            &mut session,
            Event::Elapsed(Duration::from_millis(3000))
        ))
        .is_empty()
    );
    let outputs = respond(&mut session, OpCode::StopOrPause, 0x01);
    assert_eq!(outcomes(&outputs), vec![(STOP, CommandOutcome::Success)]);
}

#[test]
fn stop_the_machine_was_too_busy_to_take_is_written_again_after_the_pause_is_answered() {
    let mut session = granted();
    send(&mut session, Request::StopOrPause(StopKind::Pause));
    let (Ok(id), _) = submit(&mut session, STOP) else {
        unreachable!("Stop is accepted")
    };
    let mut out = Vec::new();
    session.handle(
        Event::Written {
            id,
            result: Err(GattFailure::Att(0xFE)),
        },
        &mut out,
    );
    assert!(outcomes(&out).is_empty());
    let outputs = respond(&mut session, OpCode::StopOrPause, 0x01);
    assert!(outcomes(&outputs).is_empty());
    assert_eq!(writes(&outputs), vec![vec![0x08, 0x01]]);
    let outputs = respond(&mut session, OpCode::StopOrPause, 0x01);
    assert_eq!(outcomes(&outputs), vec![(STOP, CommandOutcome::Success)]);
}

#[test]
fn cancel_queued_removes_only_the_queued_command() {
    let mut session = granted();
    send(&mut session, Request::SetTargetSpeed(500));
    send(&mut session, Request::SetTargetSpeed(600));
    let mut out = Vec::new();
    assert!(session.cancel_queued(OpCode::SetTargetSpeed, &mut out));
    assert_eq!(
        outcomes(&out),
        vec![(Request::SetTargetSpeed(600), CommandOutcome::Cancelled)]
    );
    assert!(!CommandOutcome::Cancelled.was_sent());
    assert!(CommandOutcome::Timeout.was_sent());
    // The one in flight stays, and a second cancel finds nothing.
    assert!(session.in_flight().is_some());
    assert!(!session.cancel_queued(OpCode::SetTargetSpeed, &mut out));
}

// --- received values and small types ------------------------------------------------------

/// A console that appends one octet to everything it sends is controlled and followed like any
/// other.
#[test]
fn values_with_an_appended_octet_grant_control_and_are_followed() {
    let mut session = Session::new(SessionConfig::default());
    run(&mut session, &Peripheral::FULL, Event::LinkUp);
    feed(
        &mut session,
        Event::Notification {
            characteristic: Characteristic::ControlPoint,
            value: &[0x80, 0x00, 0x01, 0x02],
        },
    );
    assert_eq!(session.control(), ControlState::Granted);
    assert_eq!(
        status(&mut session, &[0x02, 0x01, 0x01]),
        vec![Output::Status(Status::StoppedOrPausedByUser(
            StopKind::Stop
        ))]
    );
    let data = feed(
        &mut session,
        Event::Notification {
            characteristic: Characteristic::TreadmillData,
            value: &[0x00, 0x00, 0xA1, 0x00, 0x01],
        },
    );
    assert!(matches!(
        data.as_slice(),
        [Output::Data(data)] if data.instantaneous_speed == Some(161)
    ));
}

#[test]
fn undecodable_data_and_unknown_status_are_reported_and_ignored() {
    let mut session = granted();
    let outputs = feed(
        &mut session,
        Event::Notification {
            characteristic: Characteristic::TreadmillData,
            value: &[0x00],
        },
    );
    assert!(matches!(
        outputs.as_slice(),
        [Output::Undecodable {
            characteristic: Characteristic::TreadmillData,
            ..
        }]
    ));
    // Empty status and a status op code that does not concern a treadmill.
    assert!(matches!(
        status(&mut session, &[]).as_slice(),
        [Output::Undecodable { .. }]
    ));
    assert!(matches!(
        status(&mut session, &[0x07, 0x10]).as_slice(),
        [Output::Undecodable { .. }]
    ));
    assert_eq!(session.control(), ControlState::Granted);
    assert_eq!(
        status(&mut session, &[0x05, 0xD2, 0x04]),
        vec![Output::Status(Status::TargetSpeedChanged(1234))]
    );
}

#[test]
fn characteristic_uuids_round_trip() {
    for characteristic in Characteristic::ALL {
        assert_eq!(
            Characteristic::from_uuid(characteristic.uuid()),
            Some(characteristic)
        );
    }
    assert_eq!(
        Characteristic::ControlPoint.uuid(),
        0x0000_2ad9_0000_1000_8000_0080_5f9b_34fb
    );
    assert_eq!(Characteristic::from_uuid(0), None);
}

#[test]
fn transport_errors_map_to_gatt_failures() {
    let cases = [
        (TransportError::Disconnected, GattFailure::Disconnected),
        (
            TransportError::CharacteristicNotFound { characteristic: 1 },
            GattFailure::NotFound,
        ),
        (
            TransportError::ErrorResponse { code: 0xFD },
            GattFailure::Att(0xFD),
        ),
        (TransportError::Backend("x".into()), GattFailure::Other),
    ];
    for (error, failure) in cases {
        assert_eq!(GattFailure::from(&error), failure);
    }
    assert_eq!(SubmitError::NotReady.to_string(), "session is not ready");
}

#[test]
fn a_command_despite_a_refusal_needs_a_refusal_and_never_outlives_one() {
    let refused = ControlState::Denied(NoControl::Refused(CommandOutcome::OperationFailed));
    let mut session = Session::new(SessionConfig::default());
    run(&mut session, &Peripheral::FULL, Event::LinkUp);
    respond(&mut session, OpCode::RequestControl, 0x04);
    assert_eq!(session.control(), refused);
    let mut out = Vec::new();
    // Without the explicit call the refusal counts, and a reset is not covered by it.
    for result in [
        session.submit(Request::SetTargetSpeed(150), &mut out),
        session.submit_despite_refusal(Request::Reset, &mut out),
    ] {
        assert!(matches!(
            result,
            Err(SubmitError::NoControl(NoControl::Refused(_)))
        ));
    }
    assert!(out.is_empty());
    let result = session.submit_despite_refusal(Request::SetTargetSpeed(150), &mut out);
    assert!(result.is_ok(), "{result:?}");
    assert_eq!(writes(&out), vec![vec![0x02, 0x96, 0x00]]);
    respond(&mut session, OpCode::SetTargetSpeed, 0x01);
    assert_eq!(session.control(), refused, "still no permission");

    // Control the machine took away is not a refusal of a request: nothing is sent.
    let mut session = Session::new(SessionConfig::default());
    run(&mut session, &Peripheral::FULL, Event::LinkUp);
    respond(&mut session, OpCode::RequestControl, 0x01);
    feed(
        &mut session,
        Event::Notification {
            characteristic: Characteristic::Status,
            value: &[0xFF],
        },
    );
    let mut out = Vec::new();
    assert!(
        session
            .submit_despite_refusal(Request::SetTargetSpeed(150), &mut out)
            .is_err()
    );
    assert!(out.is_empty());
}
