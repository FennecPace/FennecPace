//! The raw layer's checks: what a raw request turns into, and whether it may be sent.
//!
//! Pure functions; the engine adds the run-time conditions (consent, link, control point, belt
//! controller idle). Rules:
//!
//! - A speed above the session speed cap, or above the maximum of the reported Supported Speed
//!   Range, is refused. Without a usable reported range every raw speed is refused: nothing can
//!   show it is inside the machine's range. Below the reported minimum is allowed (it is slower,
//!   and what the machine answers is worth knowing) and noted.
//! - The same for inclination with the incline cap and Supported Inclination Range.
//! - Hex is decoded with the FTMS codec. A known request (the six a treadmill client uses) gets
//!   exactly the same check as the named command. Hex starting with the Set Target Speed or Set
//!   Target Inclination op code that does not decode cleanly (wrong length) is refused outright,
//!   because a machine might still read a target out of it. Any other hex needs a typed
//!   confirmation per write.

use fennecpace_ftms::codec::control_point::{OpCode, Request, StopKind};

use crate::command::{MAX_HEX_LEN, RawCommand};
use crate::num::{kmh, pct};

/// The limits a raw value is checked against.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RawLimits {
    /// Session speed cap, 0.01 km/h.
    pub max_speed: u16,
    /// Session incline cap, 0.1 %.
    pub max_incline: i16,
    /// Reported speed range `(minimum, maximum)`, if usable.
    pub speed_range: Option<(u16, u16)>,
    /// Reported inclination range `(minimum, maximum)`, if usable.
    pub incline_range: Option<(i16, i16)>,
}

/// What may be written.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RawPlan {
    /// The octets.
    pub bytes: Vec<u8>,
    /// The decoded request, `None` for hex that is not a known request.
    pub request: Option<Request>,
    /// The hex is not a known request: ask the operator once more before writing.
    pub needs_confirmation: bool,
    /// Something worth noting about an allowed value.
    pub note: Option<String>,
}

fn check_speed(v: u16, limits: &RawLimits) -> Result<Option<String>, String> {
    if v > limits.max_speed {
        return Err(format!(
            "{} km/h is above the session cap {} km/h",
            kmh(v),
            kmh(limits.max_speed)
        ));
    }
    let Some((min, max)) = limits.speed_range else {
        return Err("the machine reported no usable speed range; raw speed refused".to_owned());
    };
    if v > max {
        return Err(format!(
            "{} km/h is above the machine maximum {} km/h",
            kmh(v),
            kmh(max)
        ));
    }
    Ok((v < min).then(|| format!("below the machine minimum {} km/h", kmh(min))))
}

fn check_incline(v: i16, limits: &RawLimits) -> Result<Option<String>, String> {
    if v > limits.max_incline {
        return Err(format!(
            "{} % is above the session cap {} %",
            pct(v),
            pct(limits.max_incline)
        ));
    }
    let Some((min, max)) = limits.incline_range else {
        return Err(
            "the machine reported no usable inclination range; raw incline refused".to_owned(),
        );
    };
    if v > max {
        return Err(format!(
            "{} % is above the machine maximum {} %",
            pct(v),
            pct(max)
        ));
    }
    Ok((v < min).then(|| format!("below the machine minimum {} %", pct(min))))
}

fn known(request: Request, limits: &RawLimits) -> Result<RawPlan, String> {
    let note = match request {
        Request::SetTargetSpeed(v) => check_speed(v, limits)?,
        Request::SetTargetInclination(v) => check_incline(v, limits)?,
        Request::RequestControl
        | Request::Reset
        | Request::StartOrResume
        | Request::StopOrPause(_) => None,
    };
    Ok(RawPlan {
        bytes: request.encode(),
        request: Some(request),
        needs_confirmation: false,
        note,
    })
}

/// Turns a raw command into what may be written.
///
/// # Errors
///
/// The reason for refusing it.
pub fn plan(command: &RawCommand, limits: &RawLimits) -> Result<RawPlan, String> {
    let request = match command {
        RawCommand::Start => Request::StartOrResume,
        RawCommand::Stop => Request::StopOrPause(StopKind::Stop),
        RawCommand::Pause => Request::StopOrPause(StopKind::Pause),
        RawCommand::Reset => Request::Reset,
        RawCommand::RequestControl => Request::RequestControl,
        RawCommand::Speed(v) => Request::SetTargetSpeed(*v),
        RawCommand::Incline(v) => Request::SetTargetInclination(*v),
        RawCommand::Hex(bytes) => return plan_hex(bytes, limits),
    };
    known(request, limits)
}

fn plan_hex(bytes: &[u8], limits: &RawLimits) -> Result<RawPlan, String> {
    let Some(&op) = bytes.first() else {
        return Err("empty write refused".to_owned());
    };
    if bytes.len() > MAX_HEX_LEN {
        return Err(format!("more than {MAX_HEX_LEN} octets refused"));
    }
    match Request::decode(bytes) {
        Ok(request) => known(request, limits),
        Err(e)
            if op == u8::from(OpCode::SetTargetSpeed)
                || op == u8::from(OpCode::SetTargetInclination) =>
        {
            Err(format!(
                "a speed or inclination request that does not decode ({e}) is refused: the \
                 machine could still read a target from it"
            ))
        }
        Err(e) => Ok(RawPlan {
            bytes: bytes.to_vec(),
            request: None,
            needs_confirmation: true,
            note: Some(format!("not a known treadmill request: {e}")),
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const LIMITS: RawLimits = RawLimits {
        max_speed: 600,
        max_incline: 30,
        speed_range: Some((100, 2000)),
        incline_range: Some((0, 150)),
    };

    #[test]
    fn named_requests_encode() {
        let p = |c| plan(&c, &LIMITS).map(|p| p.bytes);
        assert_eq!(p(RawCommand::Start), Ok(vec![0x07]));
        assert_eq!(p(RawCommand::Stop), Ok(vec![0x08, 0x01]));
        assert_eq!(p(RawCommand::Pause), Ok(vec![0x08, 0x02]));
        assert_eq!(p(RawCommand::Reset), Ok(vec![0x01]));
        assert_eq!(p(RawCommand::RequestControl), Ok(vec![0x00]));
        assert_eq!(p(RawCommand::Speed(300)), Ok(vec![0x02, 0x2c, 0x01]));
        assert_eq!(p(RawCommand::Incline(-5)), Ok(vec![0x03, 0xfb, 0xff]));
    }

    #[test]
    fn speed_at_cap_passes_one_above_is_refused() {
        assert!(plan(&RawCommand::Speed(600), &LIMITS).is_ok());
        let e = plan(&RawCommand::Speed(601), &LIMITS);
        assert!(
            e.as_ref().is_err_and(|e| e.contains("session cap")),
            "{e:?}"
        );
    }

    #[test]
    fn speed_above_machine_maximum_is_refused() {
        let limits = RawLimits {
            max_speed: 3000,
            ..LIMITS
        };
        assert!(plan(&RawCommand::Speed(2000), &limits).is_ok());
        let e = plan(&RawCommand::Speed(2001), &limits);
        assert!(
            e.as_ref().is_err_and(|e| e.contains("machine maximum")),
            "{e:?}"
        );
    }

    #[test]
    fn speed_without_range_is_refused() {
        let limits = RawLimits {
            speed_range: None,
            ..LIMITS
        };
        assert!(plan(&RawCommand::Speed(100), &limits).is_err());
    }

    #[test]
    fn below_minimum_is_allowed_with_a_note() {
        let p = plan(&RawCommand::Speed(0), &LIMITS);
        assert!(p.is_ok_and(|p| p.note.is_some_and(|n| n.contains("minimum"))));
    }

    #[test]
    fn incline_cap_and_range() {
        assert!(plan(&RawCommand::Incline(30), &LIMITS).is_ok());
        assert!(plan(&RawCommand::Incline(31), &LIMITS).is_err());
        let limits = RawLimits {
            max_incline: 500,
            ..LIMITS
        };
        assert!(plan(&RawCommand::Incline(150), &limits).is_ok());
        assert!(plan(&RawCommand::Incline(151), &limits).is_err());
        let limits = RawLimits {
            incline_range: None,
            ..LIMITS
        };
        assert!(plan(&RawCommand::Incline(0), &limits).is_err());
    }

    #[test]
    fn hex_speed_gets_the_same_check() {
        // 0x0258 = 600 = 6.00 km/h: at the cap.
        let ok = plan(&RawCommand::Hex(vec![0x02, 0x58, 0x02]), &LIMITS);
        assert!(ok.is_ok_and(
            |p| p.request == Some(Request::SetTargetSpeed(600)) && !p.needs_confirmation
        ));
        // 0x0259 = 6.01 km/h.
        assert!(plan(&RawCommand::Hex(vec![0x02, 0x59, 0x02]), &LIMITS).is_err());
        // 0x001f = 3.1 %, above the 3.0 % cap.
        assert!(plan(&RawCommand::Hex(vec![0x03, 0x1f, 0x00]), &LIMITS).is_err());
    }

    #[test]
    fn malformed_target_hex_is_refused() {
        for bytes in [
            vec![0x02],
            vec![0x02, 0x2c],
            vec![0x02, 0x2c, 0x01, 0x00],
            vec![0x03, 0x01],
        ] {
            assert!(
                plan(&RawCommand::Hex(bytes.clone()), &LIMITS).is_err(),
                "{bytes:02x?}"
            );
        }
    }

    #[test]
    fn known_hex_needs_no_confirmation() {
        let p = plan(&RawCommand::Hex(vec![0x07]), &LIMITS);
        assert!(
            p.is_ok_and(|p| p.request == Some(Request::StartOrResume) && !p.needs_confirmation)
        );
    }

    #[test]
    fn unknown_hex_needs_confirmation() {
        for bytes in [
            vec![0x05, 0x64, 0x00],
            vec![0x80],
            vec![0xff],
            vec![0x08, 0x00],
        ] {
            let p = plan(&RawCommand::Hex(bytes.clone()), &LIMITS);
            assert!(
                p.as_ref()
                    .is_ok_and(|p| p.needs_confirmation && p.request.is_none()),
                "{bytes:02x?}: {p:?}"
            );
        }
    }

    #[test]
    fn empty_and_oversized_hex_is_refused() {
        assert!(plan(&RawCommand::Hex(Vec::new()), &LIMITS).is_err());
        assert!(plan(&RawCommand::Hex(vec![0x05; MAX_HEX_LEN + 1]), &LIMITS).is_err());
    }
}
