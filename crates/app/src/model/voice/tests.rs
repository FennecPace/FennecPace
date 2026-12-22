#![expect(
    clippy::expect_used,
    reason = "test code: a failed expectation is a failed test"
)]

use std::time::Duration;

use fennecpace_core::cues::{Cue, Sounded};
use fennecpace_core::units::{Distance, Incline, Pace, Speed};
use fennecpace_core::workout::engine::{Event, FinishReason, StepEndReason, StepInfo, StepResult};
use fennecpace_core::workout::model::{PaceId, StepEnd, StepKind, Target};
use fennecpace_core::workout::plan::RepeatPosition;
use fennecpace_core::workout::target::{ResolveError, TargetSpeed};

use super::*;
use crate::model::toasts::Axis;
use crate::model::types::Units;

const M: Units = Units::Metric;
const I: Units = Units::Imperial;

fn secs(s: u64) -> Duration {
    Duration::from_secs(s)
}

fn kmh(centi: u16) -> Speed {
    Speed::from_centi_kmh(centi)
}

fn pace(s: u16) -> Pace {
    Pace::from_secs_per_km(s)
}

/// A step of `kind` for `end` at `target`, flat-keeping, outside a repeat.
fn step(kind: StepKind, end: StepEnd, target: Target) -> StepInfo {
    let speed = match target {
        Target::Speed(s) | Target::Zone { speed: s, .. } | Target::NoTarget { speed: s } => {
            TargetSpeed::Speed {
                speed: s,
                belt_pace: s.to_pace(),
            }
        }
        Target::Pace(p) => {
            let s = p.to_speed(kmh(10)).expect("pace in range");
            TargetSpeed::Speed {
                speed: s,
                belt_pace: s.to_pace(),
            }
        }
        Target::Keep => TargetSpeed::Keep,
        Target::Named(id) => TargetSpeed::Unresolved(ResolveError::UnknownPace(id)),
    };
    StepInfo {
        index: 0,
        kind,
        end,
        target,
        speed,
        incline: None,
        repeat: None,
    }
}

fn work(end: StepEnd, target: Target) -> StepInfo {
    step(StepKind::Work, end, target)
}

fn in_round(mut info: StepInfo, round: u32, rounds: u32) -> StepInfo {
    info.repeat = Some(RepeatPosition {
        block: 1,
        member: None,
        round,
        rounds,
        outer: None,
    });
    info
}

// --- numbers ------------------------------------------------------------------------------

#[test]
fn durations_in_words() {
    assert_eq!(duration_words(secs(0)), "0 seconds");
    assert_eq!(duration_words(secs(1)), "1 second");
    assert_eq!(duration_words(secs(59)), "59 seconds");
    assert_eq!(duration_words(secs(60)), "1 minute");
    assert_eq!(duration_words(secs(90)), "1 minute 30 seconds");
    assert_eq!(duration_words(secs(3599)), "59 minutes 59 seconds");
    assert_eq!(duration_words(secs(3600)), "1 hour");
    assert_eq!(duration_words(secs(3605)), "1 hour 5 seconds");
    assert_eq!(duration_words(secs(2 * 3600 + 60)), "2 hours 1 minute");
}

#[test]
fn a_part_below_a_second_is_dropped() {
    assert_eq!(duration_words(Duration::from_millis(999)), "0 seconds");
    assert_eq!(duration_words(Duration::from_millis(60_999)), "1 minute");
}

#[test]
fn distances_in_words_are_metric() {
    assert_eq!(distance_words(Distance::from_metres(0)), "0 metres");
    assert_eq!(distance_words(Distance::from_metres(1)), "1 metre");
    assert_eq!(distance_words(Distance::from_metres(999)), "999 metres");
    assert_eq!(distance_words(Distance::from_metres(1000)), "1 kilometre");
    assert_eq!(
        distance_words(Distance::from_metres(1500)),
        "1.5 kilometres"
    );
    assert_eq!(
        distance_words(Distance::from_metres(1609)),
        "1.609 kilometres"
    );
}

#[test]
fn paces_in_words_metric_and_imperial() {
    assert_eq!(pace_words(pace(270), M), "4 minutes 30 per kilometre");
    assert_eq!(pace_words(pace(240), M), "4 minutes per kilometre");
    assert_eq!(pace_words(pace(65), M), "1 minute 5 per kilometre");
    assert_eq!(pace_words(pace(60), M), "1 minute per kilometre");
    assert_eq!(pace_words(pace(59), M), "59 seconds per kilometre");
    assert_eq!(pace_words(pace(3600), M), "60 minutes per kilometre");
    // 4:30 /km is 7:14.5 /mi, rounded to 7:15.
    assert_eq!(pace_words(pace(270), I), "7 minutes 15 per mile");
}

#[test]
fn paces_never_contain_a_colon() {
    for s in [0, 1, 59, 60, 61, 270, 3599, 3600, u16::MAX] {
        for units in [M, I] {
            let words = pace_words(pace(s), units);
            assert!(!words.contains(':'), "{words}");
        }
    }
}

#[test]
fn speeds_in_words_with_and_without_decimals() {
    assert_eq!(speed_words(kmh(900), M), "9 kilometres per hour");
    assert_eq!(speed_words(kmh(1250), M), "12.5 kilometres per hour");
    assert_eq!(speed_words(kmh(100), M), "1 kilometre per hour");
    assert_eq!(speed_words(kmh(0), M), "0 kilometres per hour");
    // Hundredths round to one decimal; a whole result loses its point.
    assert_eq!(speed_words(kmh(1255), M), "12.6 kilometres per hour");
    assert_eq!(speed_words(kmh(1296), M), "13 kilometres per hour");
    assert_eq!(speed_words(kmh(u16::MAX), M), "655.4 kilometres per hour");
    assert_eq!(speed_words(kmh(900), I), "5.6 miles per hour");
    assert_eq!(speed_words(kmh(161), I), "1 mile per hour");
    assert_eq!(speed_words(kmh(1609), I), "10 miles per hour");
}

#[test]
fn inclines_in_words() {
    let deci = Incline::from_deci_percent;
    assert_eq!(incline_words(deci(20)), "incline 2 percent");
    assert_eq!(incline_words(deci(25)), "incline 2.5 percent");
    assert_eq!(incline_words(deci(0)), "flat");
    assert_eq!(incline_words(deci(-10)), "incline minus 1 percent");
    assert_eq!(incline_words(deci(-5)), "incline minus 0.5 percent");
    assert_eq!(
        incline_words(deci(i16::MIN)),
        "incline minus 3276.8 percent"
    );
    assert_eq!(incline_words(deci(i16::MAX)), "incline 3276.7 percent");
}

// --- sentences ----------------------------------------------------------------------------

#[test]
fn next_step_at_a_pace() {
    let next = work(StepEnd::Time(secs(60)), Target::Pace(pace(270)));
    assert_eq!(
        next_sentence(Some(&next), false, M),
        "Next: 1 minute at 4 minutes 30 per kilometre."
    );
    assert_eq!(
        next_sentence(Some(&next), false, I),
        "Next: 1 minute at 7 minutes 15 per mile."
    );
}

#[test]
fn next_step_names_every_kind_but_work() {
    let next = step(
        StepKind::Recover,
        StepEnd::Time(secs(180)),
        Target::Speed(kmh(900)),
    );
    assert_eq!(
        next_sentence(Some(&next), false, M),
        "Next: recover, 3 minutes at 9 kilometres per hour."
    );
    let next = step(StepKind::Cooldown, StepEnd::Open, Target::Keep);
    assert_eq!(next_sentence(Some(&next), false, M), "Next: cool down.");
    let next = step(StepKind::Other, StepEnd::Open, Target::Keep);
    assert_eq!(next_sentence(Some(&next), false, M), "Next step.");
}

#[test]
fn next_before_the_end_is_the_finish() {
    assert_eq!(next_sentence(None, false, M), "Next: finish.");
}

#[test]
fn step_start_at_a_speed() {
    let info = step(
        StepKind::Recover,
        StepEnd::Time(secs(180)),
        Target::Speed(kmh(900)),
    );
    assert_eq!(
        step_sentence(&info, false, M),
        "Recover, 3 minutes at 9 kilometres per hour."
    );
    assert_eq!(
        step_sentence(&info, false, I),
        "Recover, 3 minutes at 5.6 miles per hour."
    );
}

#[test]
fn step_start_of_each_kind() {
    let target = Target::Speed(kmh(800));
    let end = StepEnd::Time(secs(300));
    let said: Vec<String> = [
        StepKind::Warmup,
        StepKind::Work,
        StepKind::Recover,
        StepKind::Cooldown,
        StepKind::Other,
    ]
    .into_iter()
    .map(|k| step_sentence(&step(k, end, target), false, M))
    .collect();
    assert_eq!(
        said,
        [
            "Warm up, 5 minutes at 8 kilometres per hour.",
            "Work, 5 minutes at 8 kilometres per hour.",
            "Recover, 5 minutes at 8 kilometres per hour.",
            "Cool down, 5 minutes at 8 kilometres per hour.",
            "5 minutes at 8 kilometres per hour.",
        ]
    );
}

#[test]
fn a_step_of_0_s_is_said_as_0_seconds() {
    let info = work(StepEnd::Time(secs(0)), Target::Speed(kmh(1000)));
    assert_eq!(
        step_sentence(&info, false, M),
        "Work, 0 seconds at 10 kilometres per hour."
    );
}

#[test]
fn a_step_over_an_hour() {
    let info = work(StepEnd::Time(secs(3600 + 120)), Target::Pace(pace(360)));
    assert_eq!(
        step_sentence(&info, false, M),
        "Work, 1 hour 2 minutes at 6 minutes per kilometre."
    );
}

#[test]
fn a_distance_step() {
    let info = work(
        StepEnd::Distance(Distance::from_metres(400)),
        Target::Pace(pace(240)),
    );
    assert_eq!(
        step_sentence(&info, false, I),
        "Work, 400 metres at 6 minutes 26 per mile."
    );
}

#[test]
fn incline_with_and_without_a_speed() {
    let mut info = work(StepEnd::Time(secs(120)), Target::Keep);
    info.incline = Some(Incline::from_deci_percent(20));
    assert_eq!(
        step_sentence(&info, false, M),
        "Work, 2 minutes, incline 2 percent."
    );
    let mut info = step(StepKind::Other, StepEnd::Open, Target::Keep);
    info.incline = Some(Incline::from_deci_percent(20));
    assert_eq!(step_sentence(&info, false, M), "Incline 2 percent.");
    let mut info = work(StepEnd::Open, Target::Speed(kmh(1000)));
    info.incline = Some(Incline::from_deci_percent(-15));
    assert_eq!(
        step_sentence(&info, false, M),
        "Work, at 10 kilometres per hour, incline minus 1.5 percent."
    );
}

#[test]
fn a_step_with_nothing_to_say_has_its_kind_only() {
    let info = work(StepEnd::Open, Target::Keep);
    assert_eq!(step_sentence(&info, false, M), "Work.");
    let info = step(StepKind::Other, StepEnd::Open, Target::Keep);
    assert_eq!(step_sentence(&info, false, M), "Next step.");
}

#[test]
fn a_named_pace_is_said_as_the_belt_pace_and_an_unknown_one_not_at_all() {
    let id = PaceId::from_u128(7);
    let mut info = work(StepEnd::Time(secs(60)), Target::Named(id));
    assert_eq!(step_sentence(&info, false, M), "Work, 1 minute.");
    info.speed = TargetSpeed::Speed {
        speed: kmh(1200),
        belt_pace: Some(pace(300)),
    };
    assert_eq!(
        step_sentence(&info, false, M),
        "Work, 1 minute at 5 minutes per kilometre."
    );
}

#[test]
fn repeats_are_said_with_their_round() {
    let info = in_round(
        work(StepEnd::Time(secs(60)), Target::Pace(pace(270))),
        3,
        10,
    );
    assert_eq!(
        step_sentence(&info, true, M),
        "Repeat 3 of 10. Work, 1 minute at 4 minutes 30 per kilometre."
    );
    assert_eq!(
        next_sentence(Some(&info), true, M),
        "Next: repeat 3 of 10, 1 minute at 4 minutes 30 per kilometre."
    );
    let first = in_round(work(StepEnd::Time(secs(60)), Target::Keep), 1, 1);
    assert_eq!(
        step_sentence(&first, true, M),
        "Repeat 1 of 1. Work, 1 minute."
    );
    let big = in_round(work(StepEnd::Open, Target::Keep), u32::MAX, u32::MAX);
    assert_eq!(
        step_sentence(&big, true, M),
        format!("Repeat {0} of {0}. Work.", u32::MAX)
    );
}

#[test]
fn sentences_have_no_symbols_a_speech_engine_misreads() {
    let mut info = in_round(work(StepEnd::Time(secs(90)), Target::Pace(pace(270))), 2, 5);
    info.incline = Some(Incline::from_deci_percent(-10));
    for units in [M, I] {
        for text in [
            step_sentence(&info, true, units),
            next_sentence(Some(&info), true, units),
        ] {
            for bad in ["/", "%", "km/h", "mph", "-"] {
                assert!(!text.contains(bad), "{bad:?} in {text:?}");
            }
            // "Next:" is a pause; a colon between numbers ("4:30") is not.
            let chars: Vec<char> = text.chars().collect();
            assert!(
                !chars
                    .windows(3)
                    .any(|w| w[1] == ':' && w[0].is_ascii_digit() && w[2].is_ascii_digit()),
                "{text:?}"
            );
        }
    }
}

#[test]
fn warnings_in_words() {
    assert_eq!(
        warning_sentence(Warning::LinkLost),
        "Treadmill connection lost."
    );
    assert_eq!(
        warning_sentence(Warning::Console(Axis::Speed)),
        "Speed changed on the treadmill."
    );
    assert_eq!(
        warning_sentence(Warning::Console(Axis::Incline)),
        "Incline changed on the treadmill."
    );
}

// --- the run's voice ----------------------------------------------------------------------

fn ended() -> Event {
    Event::StepEnded(StepResult {
        index: 0,
        reason: StepEndReason::Completed,
        elapsed: secs(60),
        distance: Distance::from_metres(0),
    })
}

#[test]
fn nothing_to_say_without_events() {
    let mut voice = Voice::new();
    assert_eq!(voice.take(&VoiceMessages::ALL_ON), None);
    voice.engine_events(&[], M);
    assert_eq!(voice.take(&VoiceMessages::ALL_ON), None);
}

#[test]
fn countdown_pause_resume_and_step_end_are_not_said() {
    let mut voice = Voice::new();
    voice.engine_events(
        &[Event::Countdown(3), Event::Paused, Event::Resumed, ended()],
        M,
    );
    assert_eq!(voice.take(&VoiceMessages::ALL_ON), None);
}

#[test]
fn events_of_one_update_are_said_in_order_as_one_text() {
    let mut voice = Voice::new();
    let short = work(StepEnd::Time(secs(5)), Target::Speed(kmh(1200)));
    voice.engine_events(
        &[ended(), Event::StepStarted(short), Event::NextStep(None)],
        M,
    );
    assert_eq!(
        voice.take(&VoiceMessages::ALL_ON).as_deref(),
        Some("Work, 5 seconds at 12 kilometres per hour. Next: finish.")
    );
    assert_eq!(voice.take(&VoiceMessages::ALL_ON), None, "taken once");
}

#[test]
fn the_end_of_a_completed_workout_is_said_and_a_stop_drops_the_rest() {
    let mut voice = Voice::new();
    voice.engine_events(&[ended(), Event::Finished(FinishReason::Completed)], M);
    assert_eq!(
        voice.take(&VoiceMessages::ALL_ON).as_deref(),
        Some("Workout complete.")
    );
    voice.engine_events(&[Event::NextStep(None)], M);
    voice.engine_events(&[Event::Finished(FinishReason::Stopped)], M);
    assert_eq!(voice.take(&VoiceMessages::ALL_ON), None);
}

#[test]
fn a_round_is_said_once_at_its_first_step() {
    let mut voice = Voice::new();
    let fast = in_round(
        work(StepEnd::Time(secs(60)), Target::Speed(kmh(1200))),
        1,
        2,
    );
    let easy = in_round(
        step(
            StepKind::Recover,
            StepEnd::Time(secs(60)),
            Target::Speed(kmh(800)),
        ),
        1,
        2,
    );
    let fast2 = in_round(fast, 2, 2);
    let mut said = Vec::new();
    for event in [
        Event::StepStarted(fast),
        Event::NextStep(Some(easy)),
        Event::StepStarted(easy),
        Event::NextStep(Some(fast2)),
        Event::StepStarted(fast2),
    ] {
        voice.engine_events(&[event], M);
        said.push(voice.take(&VoiceMessages::ALL_ON).unwrap_or_default());
    }
    assert_eq!(
        said,
        [
            "Repeat 1 of 2. Work, 1 minute at 12 kilometres per hour.",
            "Next: recover, 1 minute at 8 kilometres per hour.",
            "Recover, 1 minute at 8 kilometres per hour.",
            "Next: repeat 2 of 2, 1 minute at 12 kilometres per hour.",
            "Repeat 2 of 2. Work, 1 minute at 12 kilometres per hour.",
        ]
    );
}

#[test]
fn a_warning_is_said() {
    let mut voice = Voice::new();
    voice.warning(Warning::LinkLost);
    assert_eq!(
        voice.take(&VoiceMessages::ALL_ON).as_deref(),
        Some("Treadmill connection lost.")
    );
}

// --- voice and tones ----------------------------------------------------------------------

fn sounded(cue: Cue, mandatory: bool) -> Option<Sounded> {
    Some(Sounded { cue, mandatory })
}

#[test]
fn the_voice_replaces_an_optional_tone() {
    assert_eq!(
        tone_beside_voice(sounded(Cue::StepStart, false), true),
        None
    );
    assert_eq!(
        tone_beside_voice(sounded(Cue::WorkoutDone, false), true),
        None
    );
}

#[test]
fn a_mandatory_tone_sounds_beside_the_voice() {
    for cue in [
        Cue::StepStart,
        Cue::Countdown(3),
        Cue::SpeedingUp,
        Cue::Warning,
    ] {
        assert_eq!(tone_beside_voice(sounded(cue, true), true), Some(cue));
    }
}

#[test]
fn without_speech_every_tone_sounds() {
    assert_eq!(
        tone_beside_voice(sounded(Cue::Lap, false), false),
        Some(Cue::Lap)
    );
    assert_eq!(tone_beside_voice(None, false), None);
    assert_eq!(tone_beside_voice(None, true), None);
}

// --- categories ----------------------------------------------------------------------------

/// The category each message must have. An exhaustive match: a new message fails to build
/// here until the test says where it belongs.
const fn expected_category(message: Message) -> VoiceCategory {
    match message {
        Message::LinkLost => VoiceCategory::ConnectionLost,
        Message::NextStep => VoiceCategory::NextStep,
        Message::StepStart => VoiceCategory::StepStart,
        Message::NextFinish | Message::WorkoutComplete => VoiceCategory::EndOfWorkout,
        Message::ConsoleSpeed | Message::ConsoleIncline => VoiceCategory::TreadmillChanges,
    }
}

#[test]
fn every_message_has_its_category() {
    for message in Message::ALL {
        assert_eq!(
            message.category(),
            expected_category(message),
            "{message:?}"
        );
    }
}

#[test]
fn every_category_has_a_message() {
    for category in VoiceCategory::ALL {
        assert!(
            Message::ALL.iter().any(|m| m.category() == category),
            "{category:?} silences nothing"
        );
    }
}

#[test]
fn the_lists_have_no_duplicates() {
    for (i, a) in Message::ALL.iter().enumerate() {
        assert!(!Message::ALL[i + 1..].contains(a), "{a:?} twice");
    }
    for (i, a) in VoiceCategory::ALL.iter().enumerate() {
        assert!(!VoiceCategory::ALL[i + 1..].contains(a), "{a:?} twice");
        for b in &VoiceCategory::ALL[i + 1..] {
            assert_ne!(a.key(), b.key());
            assert_ne!(a.title(), b.title());
        }
    }
}

#[test]
fn the_connection_comes_first_in_settings() {
    assert_eq!(
        VoiceCategory::ALL.first(),
        Some(&VoiceCategory::ConnectionLost)
    );
}

#[test]
fn defaults_say_everything_but_the_changes_on_the_treadmill() {
    let defaults = VoiceMessages::default();
    for category in VoiceCategory::ALL {
        assert_eq!(
            defaults.is_on(category),
            category.default_on(),
            "{category:?}"
        );
        assert_eq!(
            category.default_on(),
            category != VoiceCategory::TreadmillChanges,
            "{category:?}"
        );
    }
}

#[test]
fn the_stored_keys_are_the_category_keys() {
    let value = serde_json::to_value(VoiceMessages::default()).expect("serialised");
    let map = value.as_object().expect("an object");
    assert_eq!(map.len(), VoiceCategory::ALL.len());
    for category in VoiceCategory::ALL {
        assert_eq!(
            map.get(category.key()).and_then(serde_json::Value::as_bool),
            Some(category.default_on()),
            "{category:?}"
        );
    }
    // Pinned: the keys are persisted and never renamed.
    let keys: Vec<&str> = VoiceCategory::ALL.iter().map(|c| c.key()).collect();
    assert_eq!(
        keys,
        [
            "connection-lost",
            "next-step",
            "step-start",
            "end-of-workout",
            "treadmill-changes"
        ]
    );
}

#[test]
fn set_switches_one_category_only() {
    for category in VoiceCategory::ALL {
        let mut chosen = VoiceMessages::ALL_ON;
        chosen.set(category, false);
        for other in VoiceCategory::ALL {
            assert_eq!(
                chosen.is_on(other),
                other != category,
                "{category:?} {other:?}"
            );
        }
        chosen.set(category, true);
        assert_eq!(chosen, VoiceMessages::ALL_ON);
    }
}

#[test]
fn a_category_by_index_is_found_inside_the_list_only() {
    assert_eq!(
        VoiceCategory::from_index(0),
        Some(VoiceCategory::ConnectionLost)
    );
    assert_eq!(
        VoiceCategory::from_index(4),
        Some(VoiceCategory::TreadmillChanges)
    );
    assert_eq!(VoiceCategory::from_index(5), None);
    assert_eq!(VoiceCategory::from_index(-1), None);
    assert_eq!(VoiceCategory::from_index(i32::MAX), None);
    assert_eq!(VoiceCategory::from_index(i32::MIN), None);
}

/// A voice with one sentence per message queued, each its message's name.
fn every_message() -> Voice {
    let mut voice = Voice::new();
    for message in Message::ALL {
        voice.say(message, format!("{message:?}."));
    }
    voice
}

#[test]
fn a_category_off_silences_exactly_its_messages() {
    for category in VoiceCategory::ALL {
        let mut chosen = VoiceMessages::ALL_ON;
        chosen.set(category, false);
        let expected: Vec<String> = Message::ALL
            .iter()
            .filter(|m| m.category() != category)
            .map(|m| format!("{m:?}."))
            .collect();
        assert_eq!(
            every_message().take(&chosen),
            Some(expected.join(" ")),
            "{category:?}"
        );
    }
}

#[test]
fn every_category_off_says_nothing_and_keeps_nothing() {
    let mut none = VoiceMessages::ALL_ON;
    for category in VoiceCategory::ALL {
        none.set(category, false);
    }
    let mut voice = every_message();
    assert_eq!(voice.take(&none), None);
    // Dropped, not kept for later.
    assert_eq!(voice.take(&VoiceMessages::ALL_ON), None);
}

#[test]
fn an_empty_voice_says_nothing() {
    assert_eq!(Voice::new().take(&VoiceMessages::ALL_ON), None);
}

#[test]
fn the_engine_events_carry_their_messages() {
    let info = step(
        StepKind::Recover,
        StepEnd::Time(secs(60)),
        Target::Speed(kmh(800)),
    );
    let cases = [
        (Event::StepStarted(info), VoiceCategory::StepStart),
        (Event::NextStep(Some(info)), VoiceCategory::NextStep),
        (Event::NextStep(None), VoiceCategory::EndOfWorkout),
        (
            Event::Finished(FinishReason::Completed),
            VoiceCategory::EndOfWorkout,
        ),
    ];
    for (event, category) in cases {
        let mut only_off = VoiceMessages::ALL_ON;
        only_off.set(category, false);
        let mut voice = Voice::new();
        voice.engine_events(&[event], M);
        assert_eq!(voice.take(&only_off), None, "{event:?}");
        let mut only_on = VoiceMessages::ALL_ON;
        for other in VoiceCategory::ALL.into_iter().filter(|&c| c != category) {
            only_on.set(other, false);
        }
        voice.engine_events(&[event], M);
        assert!(voice.take(&only_on).is_some(), "{event:?}");
    }
}

#[test]
fn the_warnings_carry_their_messages() {
    let cases = [
        (Warning::LinkLost, Message::LinkLost),
        (Warning::Console(Axis::Speed), Message::ConsoleSpeed),
        (Warning::Console(Axis::Incline), Message::ConsoleIncline),
    ];
    for (warning, message) in cases {
        assert_eq!(warning.message(), message);
        let mut off = VoiceMessages::ALL_ON;
        off.set(message.category(), false);
        let mut voice = Voice::new();
        voice.warning(warning);
        assert_eq!(voice.take(&off), None, "{warning:?}");
    }
}

#[test]
fn a_step_without_a_target_is_said_as_walking_pace() {
    let target = Target::NoTarget { speed: kmh(300) };
    let info = step(StepKind::Recover, StepEnd::Time(secs(180)), target);
    assert_eq!(
        step_sentence(&info, false, M),
        "Recover, 3 minutes at walking pace."
    );
}
