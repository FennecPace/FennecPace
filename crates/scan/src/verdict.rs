//! The key facts of a read-only inspection and the verdict in plain words, for a person who
//! wants to know whether a treadmill works with the app.
//!
//! A verdict from a read-only inspection rests on what the machine *claims* (its GATT table and
//! Fitness Machine Feature value). Whether it really takes a target is known only after a
//! control test: [`assess`] therefore never says more than "should work", and [`after_test`]
//! replaces that with what a control test showed.

use fennecpace_ftms::codec::feature::TargetSettingFeatures;
use fennecpace_ftms::uuid::{self, expand};

use crate::inspect::Inspection;
use crate::report::ControlTest;

/// What an inspection says about a device.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Verdict {
    /// A control test ran to its end and everything it could test worked.
    Works,
    /// A control test showed that some of the control works and some does not.
    WorksPartly,
    /// A control test showed that the machine takes no commands.
    ControlFailed,
    /// An FTMS treadmill with a control point that claims speed or inclination targets. Not
    /// tested: this is what the machine says about itself.
    ShouldWork,
    /// An FTMS treadmill that sends data but offers no control.
    DataOnly,
    /// Not an FTMS treadmill.
    NotFtms,
    /// The inspection could not tell. The reason says why.
    Unknown,
}

impl Verdict {
    /// Stable name used in the report.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Works => "works",
            Self::WorksPartly => "works_partly",
            Self::ControlFailed => "control_failed",
            Self::ShouldWork => "should_work",
            Self::DataOnly => "data_only",
            Self::NotFtms => "not_ftms",
            Self::Unknown => "unknown",
        }
    }
}

/// The key facts of an inspection. Speeds in 0.01 km/h, inclinations in 0.1 %.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Facts {
    /// Number of GATT services found.
    pub services: usize,
    /// The Fitness Machine Service is present.
    pub ftms_service: bool,
    /// Running Speed and Cadence is present.
    pub rsc_service: bool,
    /// The Treadmill Data characteristic is present.
    pub treadmill_data: bool,
    /// The Fitness Machine Control Point is present.
    pub control_point: bool,
    /// Fitness Machine Feature was read and decoded.
    pub feature_known: bool,
    /// Why Fitness Machine Feature is not known, when the characteristic exists.
    pub feature_problem: Option<String>,
    /// The machine claims to take speed targets.
    pub claims_speed: bool,
    /// The machine claims to take inclination targets.
    pub claims_incline: bool,
    /// Supported speed range: minimum, maximum, increment.
    pub speed_range: Option<(u16, u16, u16)>,
    /// Supported inclination range: minimum, maximum, increment.
    pub incline_range: Option<(i16, i16, u16)>,
    /// How long the inspection listened, in ms.
    pub listened_ms: u64,
    /// How the listening ended, as in the report (`"duration"`, `"disconnected"`, ...).
    pub listen_ended_by: &'static str,
    /// Treadmill Data packets received.
    pub data_packets: usize,
    /// Packets received from every characteristic.
    pub packets: usize,
    /// Names of the Treadmill Data fields seen, in the order of first appearance.
    pub live_fields: Vec<String>,
    /// Treadmill Data packets that could not be decoded.
    pub unreadable_data: usize,
    /// The link dropped before the inspection was over.
    pub link_lost: bool,
}

impl Facts {
    /// Reads the facts off an inspection.
    #[must_use]
    pub fn of(inspection: &Inspection) -> Self {
        let has = |service: u16| {
            let uuid = crate::names::uuid_text(expand(service));
            inspection.gatt.services.iter().any(|s| s.id.uuid == uuid)
        };
        let data_label = crate::names::display(expand(uuid::TREADMILL_DATA));
        let mut live_fields: Vec<String> = Vec::new();
        for packet in &inspection.notifications {
            if packet.decoder != Some("treadmill_data") {
                continue;
            }
            let Some(fields) = packet.decoded.as_ref().and_then(|v| v.as_object()) else {
                continue;
            };
            for name in fields.keys() {
                if !live_fields.contains(name) {
                    live_fields.push(name.clone());
                }
            }
        }
        let feature_problem = inspection
            .ftms
            .feature
            .as_ref()
            .and_then(|f| f.read_error.clone().or_else(|| f.decode_error.clone()));
        Self {
            services: inspection.gatt.services.len(),
            ftms_service: inspection.ftms.service_present,
            rsc_service: has(uuid::RUNNING_SPEED_AND_CADENCE_SERVICE),
            treadmill_data: inspection
                .ftms
                .characteristics
                .iter()
                .any(|c| c.uuid == crate::names::uuid_text(expand(uuid::TREADMILL_DATA))),
            control_point: inspection.ftms.control_point_present,
            feature_known: inspection.feature.is_some(),
            feature_problem,
            claims_speed: inspection
                .feature
                .is_some_and(|f| f.target_setting.contains(TargetSettingFeatures::SPEED)),
            claims_incline: inspection.feature.is_some_and(|f| {
                f.target_setting
                    .contains(TargetSettingFeatures::INCLINATION)
            }),
            speed_range: inspection
                .speed_range
                .map(|r| (r.minimum(), r.maximum(), r.increment())),
            incline_range: inspection
                .inclination_range
                .map(|r| (r.minimum(), r.maximum(), r.increment())),
            listened_ms: inspection.listen.listened_ms,
            listen_ended_by: inspection.listen.ended_by,
            data_packets: inspection
                .listen
                .counts
                .get(&data_label)
                .copied()
                .unwrap_or(0),
            packets: inspection
                .listen
                .counts
                .values()
                .fold(0, |sum, n| sum.saturating_add(*n)),
            live_fields,
            unreadable_data: inspection
                .notifications
                .iter()
                .filter(|p| p.treadmill_data.is_some() && p.decode_error.is_some())
                .count(),
            link_lost: inspection.link_lost,
        }
    }
}

/// A verdict with its reason and further findings, in plain words.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Assessment {
    /// The verdict.
    pub verdict: Verdict,
    /// One sentence that says why.
    pub reason: String,
    /// Further findings the user should know, most important first.
    pub notes: Vec<String>,
}

/// Judges the facts of a read-only inspection.
#[must_use]
pub fn assess(facts: &Facts) -> Assessment {
    let (verdict, reason) = judge(facts);
    let mut notes = Vec::new();
    if facts.link_lost {
        notes.push("The link dropped before the check was over.".to_owned());
    }
    if matches!(verdict, Verdict::ShouldWork | Verdict::DataOnly) {
        if facts.listen_ended_by == "not_run" {
            notes.push("Live data could not be listened to.".to_owned());
        } else if facts.data_packets == 0 {
            notes.push(format!(
                "No treadmill data arrived in {} s. Some machines send data only while the \
                 belt runs.",
                facts.listened_ms / 1000
            ));
        }
        if facts.unreadable_data > 0 {
            notes.push(format!(
                "{} data packets could not be read. Send us the report so we can adapt to this \
                 machine.",
                facts.unreadable_data
            ));
        }
        if facts.claims_speed && facts.speed_range.is_none() {
            notes.push(
                "It claims speed targets but its speed range could not be read, so no speed \
                 can be sent."
                    .to_owned(),
            );
        }
        if facts.claims_incline && facts.incline_range.is_none() {
            notes.push(
                "It claims inclination targets but its inclination range could not be read, \
                 so no inclination can be sent."
                    .to_owned(),
            );
        }
    }
    Assessment {
        verdict,
        reason,
        notes,
    }
}

fn judge(facts: &Facts) -> (Verdict, String) {
    if facts.services == 0 {
        return (
            Verdict::Unknown,
            "The device reported no services at all.".to_owned(),
        );
    }
    if !facts.ftms_service {
        let reason = if facts.rsc_service {
            "It has no Fitness Machine Service, only Running Speed and Cadence: it reports \
             speed and cannot be controlled."
        } else {
            "It has no Fitness Machine Service."
        };
        return (Verdict::NotFtms, reason.to_owned());
    }
    if !facts.treadmill_data {
        return (
            Verdict::NotFtms,
            "It is a fitness machine, but it has no Treadmill Data: it is not a treadmill."
                .to_owned(),
        );
    }
    if !facts.feature_known {
        let why = facts
            .feature_problem
            .as_deref()
            .unwrap_or("the characteristic is missing");
        return (
            Verdict::Unknown,
            format!("Its feature list could not be read ({why})."),
        );
    }
    if !facts.control_point {
        return (
            Verdict::DataOnly,
            "It has no control point: it sends data and takes no commands.".to_owned(),
        );
    }
    let reason = match (facts.claims_speed, facts.claims_incline) {
        (true, true) => "It says it takes speed and incline targets.",
        (true, false) => "It says it takes speed targets. Incline stays on the console.",
        (false, true) => "It says it takes incline targets. Speed stays on the console.",
        (false, false) => {
            return (
                Verdict::DataOnly,
                "It has a control point but says it takes neither speed nor incline targets."
                    .to_owned(),
            );
        }
    };
    (Verdict::ShouldWork, reason.to_owned())
}

/// Why a control test ended, in plain words. `ended_by` is [`ControlTest::ended_by`].
#[must_use]
pub fn ended_words(ended_by: &str) -> &'static str {
    match ended_by {
        "completed" => "The test ran to its end.",
        "user_stop" => "You stopped the test.",
        "link_lost" => "The link dropped during the test.",
        "step_failed" => "A step failed.",
        "timeout" => "The treadmill did not answer in time.",
        "could_not_connect" => "The treadmill could not be connected for the test.",
        "no_control" => "The treadmill did not give control to the app.",
        "control_lost" => "The treadmill took control away during the test.",
        _ => "The test was ended early.",
    }
}

fn outcome_words(what: &str, outcome: &str) -> String {
    let words = match outcome {
        "worked" => "worked",
        "failed" => "did not work",
        "not_supported" => "is not supported",
        _ => "was not tested",
    };
    format!("{what} {words}")
}

/// The verdict after a control test. `claim` is the verdict of the read-only inspection.
///
/// - The test ran to its end, nothing failed and speed or incline control worked:
///   [`Verdict::Works`]. A machine whose Stop exists on the console only still counts.
/// - Something failed (a step, the stop, a timeout, control refused) and speed or incline
///   control worked: [`Verdict::WorksPartly`].
/// - Something failed and neither worked: [`Verdict::ControlFailed`].
/// - Nothing failed but the test did not get far enough to show control (stopped by the
///   user, link lost, never connected): the verdict of `claim` stands, and the reason says
///   that the test did not show it. A test never turns a claim into "works" by itself.
#[must_use]
pub fn after_test(claim: &Assessment, test: &ControlTest) -> Assessment {
    let worked = test.speed_control == "worked" || test.incline_control == "worked";
    let failed = [test.speed_control, test.incline_control, test.stop].contains(&"failed")
        || matches!(test.ended_by, "step_failed" | "timeout" | "no_control");
    let stop = if test.stop == "not_supported" {
        "stop is on the console only".to_owned()
    } else {
        outcome_words("stop from the app", test.stop)
    };
    let tested = format!(
        "Tested: {}, {}, {}.",
        outcome_words("speed control", test.speed_control),
        outcome_words("incline control", test.incline_control),
        stop
    );
    let (verdict, reason) = if failed {
        let verdict = if worked {
            Verdict::WorksPartly
        } else {
            Verdict::ControlFailed
        };
        let reason = if test.ended_by == "completed" {
            tested
        } else {
            format!("{} {tested}", ended_words(test.ended_by))
        };
        (verdict, reason)
    } else if worked && test.ended_by == "completed" {
        (Verdict::Works, tested)
    } else {
        (
            claim.verdict,
            format!(
                "{} The control test did not show whether it does: {} {tested}",
                claim.reason,
                ended_words(test.ended_by)
            ),
        )
    };
    Assessment {
        verdict,
        reason,
        notes: claim.notes.clone(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn treadmill() -> Facts {
        Facts {
            services: 1,
            ftms_service: true,
            treadmill_data: true,
            control_point: true,
            feature_known: true,
            claims_speed: true,
            claims_incline: true,
            speed_range: Some((100, 2000, 10)),
            incline_range: Some((0, 150, 5)),
            listened_ms: 20_000,
            listen_ended_by: "duration",
            data_packets: 20,
            packets: 20,
            ..Facts::default()
        }
    }

    #[test]
    fn full_claims_should_work_without_notes() {
        let a = assess(&treadmill());
        assert_eq!(a.verdict, Verdict::ShouldWork);
        assert!(a.reason.contains("speed and incline"));
        assert!(a.notes.is_empty(), "{:?}", a.notes);
    }

    #[test]
    fn one_axis_still_works_and_names_the_other() {
        let speed_only = Facts {
            claims_incline: false,
            ..treadmill()
        };
        let a = assess(&speed_only);
        assert_eq!(a.verdict, Verdict::ShouldWork);
        assert!(a.reason.contains("Incline stays on the console"));
        let incline_only = Facts {
            claims_speed: false,
            ..treadmill()
        };
        assert!(assess(&incline_only).reason.contains("Speed stays"));
    }

    #[test]
    fn no_control_point_or_no_claims_is_data_only() {
        let no_cp = Facts {
            control_point: false,
            ..treadmill()
        };
        assert_eq!(assess(&no_cp).verdict, Verdict::DataOnly);
        let no_claims = Facts {
            claims_speed: false,
            claims_incline: false,
            ..treadmill()
        };
        assert_eq!(assess(&no_claims).verdict, Verdict::DataOnly);
    }

    #[test]
    fn empty_gatt_table_is_unknown() {
        let a = assess(&Facts::default());
        assert_eq!(a.verdict, Verdict::Unknown);
        assert!(a.reason.contains("no services"));
    }

    #[test]
    fn no_fitness_machine_service_is_not_ftms() {
        let other = Facts {
            services: 3,
            ..Facts::default()
        };
        assert_eq!(assess(&other).verdict, Verdict::NotFtms);
        let rsc = Facts {
            rsc_service: true,
            ..other
        };
        let a = assess(&rsc);
        assert_eq!(a.verdict, Verdict::NotFtms);
        assert!(a.reason.contains("Running Speed and Cadence"));
    }

    #[test]
    fn fitness_machine_without_treadmill_data_is_not_a_treadmill() {
        let bike = Facts {
            treadmill_data: false,
            ..treadmill()
        };
        let a = assess(&bike);
        assert_eq!(a.verdict, Verdict::NotFtms);
        assert!(a.reason.contains("not a treadmill"));
    }

    #[test]
    fn unreadable_feature_is_unknown_with_the_cause() {
        let facts = Facts {
            feature_known: false,
            feature_problem: Some("value too short".to_owned()),
            claims_speed: false,
            claims_incline: false,
            ..treadmill()
        };
        let a = assess(&facts);
        assert_eq!(a.verdict, Verdict::Unknown);
        assert!(a.reason.contains("value too short"), "{}", a.reason);
    }

    #[test]
    fn zero_packets_and_lost_link_are_notes_not_verdicts() {
        let silent = Facts {
            data_packets: 0,
            packets: 0,
            link_lost: true,
            ..treadmill()
        };
        let a = assess(&silent);
        assert_eq!(a.verdict, Verdict::ShouldWork);
        assert!(a.notes[0].contains("link dropped"));
        assert!(a.notes[1].contains("No treadmill data arrived in 20 s"));
    }

    #[test]
    fn claimed_axis_without_range_is_noted() {
        let facts = Facts {
            speed_range: None,
            incline_range: None,
            ..treadmill()
        };
        let a = assess(&facts);
        assert_eq!(a.notes.len(), 2);
        assert!(a.notes[0].contains("speed range could not be read"));
    }

    #[test]
    fn verdict_names_are_stable() {
        assert_eq!(Verdict::Works.name(), "works");
        assert_eq!(Verdict::WorksPartly.name(), "works_partly");
        assert_eq!(Verdict::ControlFailed.name(), "control_failed");
        assert_eq!(Verdict::ShouldWork.name(), "should_work");
        assert_eq!(Verdict::DataOnly.name(), "data_only");
        assert_eq!(Verdict::NotFtms.name(), "not_ftms");
        assert_eq!(Verdict::Unknown.name(), "unknown");
    }

    fn test(ended_by: &'static str, speed: &'static str, incline: &'static str) -> ControlTest {
        ControlTest {
            ended_by,
            speed_control: speed,
            incline_control: incline,
            stop: "worked",
            kind: "short",
            findings: crate::report::ControlFindings::default(),
            steps: Vec::new(),
            packet_limit: 0,
            packets_dropped: 0,
            packets: Vec::new(),
        }
    }

    #[test]
    fn a_read_only_inspection_never_says_works() {
        assert_eq!(assess(&treadmill()).verdict, Verdict::ShouldWork);
    }

    #[test]
    fn a_passed_control_test_works() {
        let claim = assess(&treadmill());
        let a = after_test(&claim, &test("completed", "worked", "worked"));
        assert_eq!(a.verdict, Verdict::Works);
        assert_eq!(
            a.reason,
            "Tested: speed control worked, incline control worked, stop from the app worked."
        );
        // One axis that the machine does not offer does not spoil it.
        let a = after_test(&claim, &test("completed", "worked", "not_supported"));
        assert_eq!(a.verdict, Verdict::Works);
        assert!(a.reason.contains("incline control is not supported"));
    }

    #[test]
    fn stop_on_the_console_only_still_works_and_is_named() {
        let claim = assess(&treadmill());
        let record = ControlTest {
            stop: "not_supported",
            ..test("completed", "worked", "worked")
        };
        let a = after_test(&claim, &record);
        assert_eq!(a.verdict, Verdict::Works);
        assert!(a.reason.contains("stop is on the console only"));
    }

    #[test]
    fn one_failed_axis_works_partly() {
        let claim = assess(&treadmill());
        let a = after_test(&claim, &test("step_failed", "worked", "failed"));
        assert_eq!(a.verdict, Verdict::WorksPartly);
        assert!(a.reason.contains("speed control worked"));
        assert!(a.reason.contains("incline control did not work"));
        // A stop that failed is a failure too.
        let record = ControlTest {
            stop: "failed",
            ..test("completed", "worked", "worked")
        };
        assert_eq!(after_test(&claim, &record).verdict, Verdict::WorksPartly);
    }

    #[test]
    fn nothing_worked_is_control_failed() {
        let claim = assess(&treadmill());
        let a = after_test(&claim, &test("step_failed", "failed", "not_tested"));
        assert_eq!(a.verdict, Verdict::ControlFailed);
        assert!(
            a.reason
                .starts_with("A step failed. Tested: speed control did not work")
        );
        for ended_by in ["timeout", "no_control"] {
            let a = after_test(&claim, &test(ended_by, "not_tested", "not_tested"));
            assert_eq!(a.verdict, Verdict::ControlFailed, "{ended_by}");
        }
    }

    #[test]
    fn an_unfinished_test_keeps_the_claim_and_says_so() {
        let claim = assess(&treadmill());
        for ended_by in ["user_stop", "link_lost", "could_not_connect", "interrupted"] {
            let a = after_test(&claim, &test(ended_by, "not_tested", "not_tested"));
            assert_eq!(a.verdict, Verdict::ShouldWork, "{ended_by}");
            assert!(a.reason.contains("did not show"), "{}", a.reason);
        }
        // Speed worked before the user stopped: still not a pass, incline is open.
        let a = after_test(&claim, &test("user_stop", "worked", "not_tested"));
        assert_eq!(a.verdict, Verdict::ShouldWork);
        assert!(a.reason.contains("speed control worked"));
        assert!(a.reason.contains("incline control was not tested"));
    }

    #[test]
    fn a_test_that_ran_through_without_an_axis_keeps_the_claim() {
        let claim = assess(&treadmill());
        let a = after_test(&claim, &test("completed", "not_supported", "not_supported"));
        assert_eq!(a.verdict, Verdict::ShouldWork);
    }

    #[test]
    fn notes_of_the_inspection_survive_the_test() {
        let claim = assess(&Facts {
            data_packets: 0,
            ..treadmill()
        });
        let a = after_test(&claim, &test("completed", "worked", "worked"));
        assert_eq!(a.notes, claim.notes);
        assert!(!a.notes.is_empty());
    }
}
