//! Maps what was found to the probe outcomes: A full control (speed and incline targets
//! accepted), B incline only (speed refused), C data only (nothing accepted), D no FTMS.
//!
//! - **A** Speed and incline targets accepted (`80 02 01`, `80 03 01`).
//! - **B** Incline accepted, speed refused (`80 02 02` or `80 02 05`).
//! - **C** Nothing accepted: no control point, Request Control refused, or both targets refused.
//! - **D** No FTMS at all, only Running Speed and Cadence.
//!
//! Anything else is `"undetermined"`, with the facts in the evidence list. A Success result only
//! says the machine accepted the command, not that the belt moved.

use crate::control::{ControlOutcome, StepOutcome};
use crate::report::{Classification, FeatureClaims, FtmsSection};

fn result(outcome: &'static str, summary: &str, read_only: bool) -> Classification {
    Classification {
        outcome,
        summary: summary.to_owned(),
        read_only,
        evidence: Vec::new(),
        feature_claims: None,
    }
}

/// Classification when no device was inspected.
#[must_use]
pub fn not_inspected(reason: &str, read_only: bool) -> Classification {
    let mut c = result("undetermined", "no device inspected", read_only);
    c.evidence.push(reason.to_owned());
    c
}

/// Classifies an inspected device.
#[must_use]
pub fn classify(
    ftms: &FtmsSection,
    rsc_present: bool,
    claims: Option<FeatureClaims>,
    control_requested: bool,
    control: Option<&ControlOutcome>,
) -> Classification {
    let read_only = !control_requested;
    let mut evidence = Vec::new();
    match claims {
        Some(c) => evidence.push(format!(
            "Fitness Machine Feature claims: speed target setting {}, inclination target setting {}",
            yes_no(c.speed_target),
            yes_no(c.inclination_target)
        )),
        None if ftms.service_present => {
            evidence.push("Fitness Machine Feature not decoded".to_owned());
        }
        None => {}
    }
    if ftms.service_present {
        evidence.push(format!(
            "control point (0x2ad9) {}",
            if ftms.control_point_present {
                "present"
            } else {
                "absent"
            }
        ));
    }

    let mut c = if !ftms.service_present {
        if rsc_present {
            evidence
                .push("no Fitness Machine Service; Running Speed and Cadence present".to_owned());
            result("D", "speed logger: RSC only, no FTMS", read_only)
        } else {
            evidence.push(
                "neither Fitness Machine Service nor Running Speed and Cadence found".to_owned(),
            );
            result("undetermined", "no FTMS or RSC service", read_only)
        }
    } else if !control_requested {
        result(
            "undetermined",
            "undetermined (read-only scan): run with --control to test the control point",
            true,
        )
    } else {
        match control {
            None => {
                evidence.push("control test did not run".to_owned());
                result("undetermined", "control test did not run", false)
            }
            Some(o) => from_control(o, &mut evidence),
        }
    };
    c.evidence.splice(0..0, evidence);
    c.feature_claims = claims;
    c
}

fn from_control(o: &ControlOutcome, evidence: &mut Vec<String>) -> Classification {
    if !o.control_point_present {
        return result("C", "coach mode: no control point, data only", false);
    }
    if !o.subscribed {
        evidence.push("control point indications could not be enabled".to_owned());
        return result("undetermined", "control point unusable", false);
    }
    evidence.push(format!("request_control: {}", o.request_control.describe()));
    if o.request_control.refused() {
        return result("C", "coach mode: control refused", false);
    }
    if !o.request_control.accepted() {
        return result(
            "undetermined",
            "request control not answered clearly",
            false,
        );
    }
    evidence.push(format!("set_target_speed: {}", o.speed.describe()));
    evidence.push(format!(
        "set_target_inclination: {}",
        o.inclination.describe()
    ));
    let (s, i) = (o.speed, o.inclination);
    if s.accepted() && i.accepted() {
        result(
            "A",
            "full control: speed and incline targets accepted",
            false,
        )
    } else if s.refused() && i.accepted() {
        result(
            "B",
            "incline control + speed coach: incline accepted, speed refused",
            false,
        )
    } else if s.refused() && i.refused() {
        result("C", "coach mode: both targets refused", false)
    } else {
        let hint =
            if matches!(s, StepOutcome::Result(0x04)) || matches!(i, StepOutcome::Result(0x04)) {
                "; \"operation failed\" may mean the belt must be started on the console first"
            } else {
                ""
            };
        result(
            "undetermined",
            &format!("answers do not match A, B or C{hint}"),
            false,
        )
    }
}

const fn yes_no(b: bool) -> &'static str {
    if b { "yes" } else { "no" }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ftms(present: bool, cp: bool) -> FtmsSection {
        FtmsSection {
            service_present: present,
            control_point_present: cp,
            ..FtmsSection::default()
        }
    }

    fn outcome(rc: StepOutcome, s: StepOutcome, i: StepOutcome) -> ControlOutcome {
        ControlOutcome {
            control_point_present: true,
            subscribed: true,
            request_control: rc,
            speed: s,
            inclination: i,
        }
    }

    const OK: StepOutcome = StepOutcome::Result(0x01);
    const NOT_SUPPORTED: StepOutcome = StepOutcome::Result(0x02);
    const NOT_PERMITTED: StepOutcome = StepOutcome::Result(0x05);

    #[test]
    fn read_only_is_undetermined_with_claims() {
        let claims = FeatureClaims {
            speed_target: true,
            inclination_target: false,
        };
        let c = classify(&ftms(true, true), false, Some(claims), false, None);
        assert_eq!(c.outcome, "undetermined");
        assert!(c.read_only);
        assert!(c.summary.contains("read-only"));
        assert!(
            c.evidence
                .iter()
                .any(|e| e.contains("speed target setting yes"))
        );
        assert_eq!(c.feature_claims, Some(claims));
    }

    #[test]
    fn rsc_only_is_d_even_read_only() {
        assert_eq!(
            classify(&ftms(false, false), true, None, false, None).outcome,
            "D"
        );
        assert_eq!(
            classify(&ftms(false, false), false, None, false, None).outcome,
            "undetermined"
        );
    }

    #[test]
    fn outcomes_a_b_c() {
        let f = ftms(true, true);
        let a = outcome(OK, OK, OK);
        assert_eq!(classify(&f, false, None, true, Some(&a)).outcome, "A");
        let b = outcome(OK, NOT_SUPPORTED, OK);
        assert_eq!(classify(&f, false, None, true, Some(&b)).outcome, "B");
        let b5 = outcome(OK, NOT_PERMITTED, OK);
        assert_eq!(classify(&f, false, None, true, Some(&b5)).outcome, "B");
        let c = outcome(OK, NOT_SUPPORTED, NOT_SUPPORTED);
        assert_eq!(classify(&f, false, None, true, Some(&c)).outcome, "C");
        let refused = outcome(NOT_PERMITTED, StepOutcome::NotRun, StepOutcome::NotRun);
        assert_eq!(classify(&f, false, None, true, Some(&refused)).outcome, "C");
        let mut no_cp = outcome(
            StepOutcome::NotRun,
            StepOutcome::NotRun,
            StepOutcome::NotRun,
        );
        no_cp.control_point_present = false;
        assert_eq!(
            classify(&ftms(true, false), false, None, true, Some(&no_cp)).outcome,
            "C"
        );
    }

    #[test]
    fn unclear_answers_are_undetermined() {
        let f = ftms(true, true);
        for o in [
            outcome(
                StepOutcome::TimedOut,
                StepOutcome::NotRun,
                StepOutcome::NotRun,
            ),
            outcome(OK, StepOutcome::TimedOut, OK),
            outcome(OK, StepOutcome::NotRun, OK),
            outcome(OK, OK, NOT_SUPPORTED),
            outcome(OK, StepOutcome::Failed, StepOutcome::NotRun),
        ] {
            assert_eq!(
                classify(&f, false, None, true, Some(&o)).outcome,
                "undetermined",
                "{o:?}"
            );
        }
        let failed = outcome(OK, StepOutcome::Result(0x04), OK);
        let c = classify(&f, false, None, true, Some(&failed));
        assert!(c.summary.contains("console"));
    }
}
