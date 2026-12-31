//! What the Settings page changes by steps and by typing: quick buttons, heart-rate zones, ramp
//! rate, gentle stop speed and the user's limits.

use super::settings::{
    CAP_INCLINE_RANGE, CAP_INCLINE_STEP, CAP_SPEED_RANGE, CAP_SPEED_STEP, CUSTOM_LAP_RANGE,
    CUSTOM_LAP_STEP, GENTLE_STOP_SPEED_RANGE, GENTLE_STOP_SPEED_STEP, INCLINE_STEP_RANGE,
    RAMP_RATE_RANGE, RAMP_RATE_STEP, step_i16, step_u16,
};
use super::types::UiIntent;
use super::{App, deck, quick, typed, zones};
use fennecpace_core::control::belt::Intent;
use fennecpace_core::control::targets::RampRate;

impl App {
    /// The quick buttons: a tap, and the editor in Settings.
    pub(super) fn quick_intent(&mut self, intent: UiIntent) {
        match intent {
            // A tap is the same request as any other: the belt controller clamps it. A locked
            // button (above the cap or the machine maximum) or a value not in the list sends
            // nothing.
            UiIntent::QuickSpeed(value) => {
                let listed = self
                    .settings
                    .quick_speeds
                    .iter()
                    .any(|&v| i32::from(v) == value);
                if listed && value <= i32::from(self.speed_ceiling()) {
                    self.intent(UiIntent::RequestSpeed(value));
                }
            }
            UiIntent::QuickIncline(value) => {
                let listed = self
                    .settings
                    .quick_inclines
                    .iter()
                    .any(|&v| i32::from(v) == value);
                if listed && value <= i32::from(self.incline_ceiling()) {
                    self.intent(UiIntent::RequestIncline(value));
                }
            }
            UiIntent::QuickSelect(axis, index) => {
                let len = self.quick_list(axis).len();
                if let Ok(index) = usize::try_from(index)
                    && index < len
                {
                    *self.quick_selected_mut(axis) = index;
                }
            }
            UiIntent::QuickEdit(axis, edit) => {
                let list = self.quick_list(axis);
                let selected = self.quick_selected(axis);
                let Some((next, chosen)) = quick::edit(axis, &list, selected, edit) else {
                    return;
                };
                match axis {
                    quick::QuickAxis::Speed => {
                        self.settings.quick_speeds =
                            next.iter().filter_map(|&v| u16::try_from(v).ok()).collect();
                    }
                    quick::QuickAxis::Incline => {
                        self.settings.quick_inclines =
                            next.iter().filter_map(|&v| i16::try_from(v).ok()).collect();
                    }
                }
                *self.quick_selected_mut(axis) = chosen;
                self.save();
            }
            _ => {}
        }
    }

    /// One quick list as stored, in `i32`.
    pub(super) fn quick_list(&self, axis: quick::QuickAxis) -> Vec<i32> {
        match axis {
            quick::QuickAxis::Speed => self
                .settings
                .quick_speeds
                .iter()
                .copied()
                .map(i32::from)
                .collect(),
            quick::QuickAxis::Incline => self
                .settings
                .quick_inclines
                .iter()
                .copied()
                .map(i32::from)
                .collect(),
        }
    }

    /// The editor's selected place in one list, held inside it.
    pub(super) fn quick_selected(&self, axis: quick::QuickAxis) -> usize {
        let selected = match axis {
            quick::QuickAxis::Speed => self.quick_selected.0,
            quick::QuickAxis::Incline => self.quick_selected.1,
        };
        selected.min(self.quick_list(axis).len().saturating_sub(1))
    }

    pub(super) const fn quick_selected_mut(&mut self, axis: quick::QuickAxis) -> &mut usize {
        match axis {
            quick::QuickAxis::Speed => &mut self.quick_selected.0,
            quick::QuickAxis::Incline => &mut self.quick_selected.1,
        }
    }

    /// Applies a change to the heart-rate zones and stores them if they changed.
    pub(super) fn change_hr_zones(&mut self, change: impl FnOnce(&mut zones::HrZones)) {
        self.change_settings(|s| change(&mut s.hr_zones));
    }

    /// Ramp rate: clamped to [`RAMP_RATE_RANGE`], stored, and applied to the live belt
    /// controller at once (its next ramp step uses it; it never jumps).
    /// Custom ramp rate: from the current rate snapped to its 0.1 km/h per second grid, by
    /// `delta`, held in [`RAMP_RATE_RANGE`].
    pub(super) fn change_ramp_rate(&mut self, delta: i32) {
        let step = RAMP_RATE_STEP;
        let snapped = self.settings.ramp_rate.saturating_add(step / 2) / step * step;
        self.set_ramp_rate(step_u16(
            snapped,
            delta,
            RAMP_RATE_RANGE.0,
            RAMP_RATE_RANGE.1,
        ));
    }

    pub(super) fn set_ramp_rate(&mut self, rate: u16) {
        let next = rate.clamp(RAMP_RATE_RANGE.0, RAMP_RATE_RANGE.1);
        if next == self.settings.ramp_rate {
            return;
        }
        self.settings.ramp_rate = next;
        self.intent_to_belt(Intent::SetRampRate(RampRate::from_centi_kmh_per_s(next)));
        self.update_ramp_lead();
        self.save();
        self.sync_limit_changed();
    }

    /// The speed the gentle stop slows to: by `delta`, held in [`GENTLE_STOP_SPEED_RANGE`],
    /// stored, and in force for the next Stop.
    pub(super) fn change_gentle_stop_speed(&mut self, delta: i32) {
        let (low, high) = GENTLE_STOP_SPEED_RANGE;
        let next = step_u16(self.settings.gentle_stop_speed, delta, low, high);
        if next == self.settings.gentle_stop_speed {
            return;
        }
        self.settings.gentle_stop_speed = next;
        self.belt
            .set_gentle_stop(self.settings.gentle_stop_config());
        self.save();
    }

    /// How far one press moves the incline: by `delta`, held in [`INCLINE_STEP_RANGE`].
    pub(super) fn change_incline_step(&mut self, delta: i32) {
        let (low, high) = INCLINE_STEP_RANGE;
        self.change_settings(|s| s.incline_step = step_u16(s.incline_step, delta, low, high));
    }

    /// The custom auto lap distance: by `delta` metres, held in [`CUSTOM_LAP_RANGE`]. A run
    /// in progress keeps the distance it started with, as with the other auto lap choices.
    pub(super) fn change_custom_lap(&mut self, delta: i32) {
        let (low, high) = CUSTOM_LAP_RANGE;
        self.change_settings(|s| {
            s.auto_lap_custom_m = s
                .auto_lap_custom_m
                .saturating_add_signed(delta)
                .clamp(low, high);
        });
    }

    /// The whole of [`CAP_SPEED_RANGE`] can be set, with or without a machine and whatever
    /// range it reports: the same person may run on a slower and on a faster treadmill.
    pub(super) fn change_cap_speed(&mut self, delta: i32) {
        let (low, high) = CAP_SPEED_RANGE;
        self.settings.cap_speed = step_u16(self.settings.cap_speed, delta, low, high);
        self.apply_caps();
    }

    /// A value typed into a stepper. It is put on the stepper's step grid and into its range
    /// ([`typed`]), then handed to the handler of the stepper's buttons as the change from the
    /// value in force, so a typed value meets every limit a button press meets. Text without a
    /// number changes nothing.
    pub(super) fn type_value(&mut self, target: typed::Target, text: &str) {
        use typed::{Scale, Target, stepper_value};
        // A speed typed with its unit is read in that one, as in the workout editor.
        let (_, units) = super::fields::typed_speed_unit(text, self.settings.units);
        match target {
            Target::CapSpeed => {
                let (low, high) = CAP_SPEED_RANGE;
                let step = i32::from(CAP_SPEED_STEP);
                let scale = Scale::speed(units);
                if let Some(v) = stepper_value(text, scale, step, low.into(), high.into()) {
                    self.change_cap_speed(v - i32::from(self.settings.cap_speed));
                }
            }
            Target::CapIncline => {
                let (low, high) = CAP_INCLINE_RANGE;
                let step = i32::from(CAP_INCLINE_STEP);
                if let Some(v) = stepper_value(text, Scale::TENTHS, step, low.into(), high.into()) {
                    self.change_cap_incline(v - i32::from(self.settings.cap_incline));
                }
            }
            Target::InclineStep => {
                let (low, high) = INCLINE_STEP_RANGE;
                if let Some(v) = stepper_value(text, Scale::TENTHS, 1, low.into(), high.into()) {
                    self.change_incline_step(v - i32::from(self.settings.incline_step));
                }
            }
            Target::InclineOffset => {
                let (low, high) = deck::OFFSET_RANGE;
                let step = i32::from(deck::OFFSET_STEP);
                if let Some(v) = stepper_value(text, Scale::TENTHS, step, low.into(), high.into()) {
                    self.change_incline_offset(v - i32::from(self.incline_offset()));
                }
            }
            Target::RampRate => {
                let (low, high) = RAMP_RATE_RANGE;
                let step = i32::from(RAMP_RATE_STEP);
                let scale = Scale::speed(units);
                if let Some(rate) = stepper_value(text, scale, step, low.into(), high.into())
                    .and_then(|v| u16::try_from(v).ok())
                {
                    self.set_ramp_rate(rate);
                }
            }
            Target::GentleStopSpeed => {
                let (low, high) = GENTLE_STOP_SPEED_RANGE;
                let step = i32::from(GENTLE_STOP_SPEED_STEP);
                let scale = Scale::speed(units);
                if let Some(v) = stepper_value(text, scale, step, low.into(), high.into()) {
                    self.change_gentle_stop_speed(v - i32::from(self.settings.gentle_stop_speed));
                }
            }
            Target::CustomLap => {
                let int = |v: u32| i32::try_from(v).unwrap_or(i32::MAX);
                let (low, high) = CUSTOM_LAP_RANGE;
                if let Some(v) =
                    stepper_value(text, Scale::ONE, CUSTOM_LAP_STEP, int(low), int(high))
                {
                    self.change_custom_lap(v - int(self.settings.auto_lap_custom_m));
                }
            }
            Target::HrMax => {
                let (low, high) = zones::HR_MAX_RANGE;
                if let Some(v) = stepper_value(text, Scale::ONE, 1, low.into(), high.into()) {
                    self.change_hr_zones(|z| z.change_max(v - i32::from(z.max)));
                }
            }
            Target::HrZoneUpper(number) => {
                let bounds = self.settings.hr_zones.bounds();
                let Some(&(_, upper)) = usize::try_from(number)
                    .ok()
                    .filter(|n| (1..=4).contains(n))
                    .and_then(|n| bounds.get(n - 1))
                else {
                    return;
                };
                // The zone limits themselves are kept by `change_upper`, as for the buttons.
                let high = zones::HR_MAX_RANGE.1.into();
                if let Some(v) = stepper_value(text, Scale::ONE, 1, 0, high) {
                    self.change_hr_zones(|z| z.change_upper(number, v - i32::from(upper)));
                }
            }
            Target::Quick(axis) => {
                let list = self.quick_list(axis);
                let Some(&current) = list.get(self.quick_selected(axis)) else {
                    return;
                };
                let scale = match axis {
                    quick::QuickAxis::Speed => Scale::speed(units),
                    quick::QuickAxis::Incline => Scale::TENTHS,
                };
                let (low, high) = axis.range();
                // A value another button already has is refused: the buttons would step past
                // it, but a typed value is taken as typed or not at all.
                if let Some(v) = stepper_value(text, scale, axis.step(), low, high)
                    .filter(|v| *v == current || !list.contains(v))
                {
                    let steps = (v - current) / axis.step();
                    self.quick_intent(UiIntent::QuickEdit(axis, quick::Edit::Step(steps)));
                }
            }
        }
    }

    /// As [`Self::change_cap_speed`], over [`CAP_INCLINE_RANGE`].
    pub(super) fn change_cap_incline(&mut self, delta: i32) {
        let (low, high) = CAP_INCLINE_RANGE;
        self.settings.cap_incline = step_i16(self.settings.cap_incline, delta, low, high);
        self.apply_caps();
    }
}
