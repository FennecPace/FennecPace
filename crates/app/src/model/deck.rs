//! The deck of a treadmill that is already inclined when its console shows 0 %.
//!
//! The user sets that incline once per treadmill ("Real incline at 0 %"); no treadmill reports
//! it. Two kinds of incline follow from it:
//!
//! - What the console shows. The run screen, plus and minus, the quick buttons, the user's limit
//!   and everything the belt controller handles are in these numbers, so the app never
//!   disagrees with the treadmill.
//! - The real incline, higher by the offset. Workouts, hills and suggested inclines ask for it,
//!   and a run is saved with it.
//!
//! With an offset of 0, as set for every treadmill at first, the two are the same.

use fennecpace_core::safety::caps::UserCaps;
use fennecpace_core::units::Incline;

use super::App;
use super::link::Link;
use super::settings::step_i16;
use super::types::DeviceId;
use super::view::StepRoom;

/// The offsets the user can choose from, 0.1 %.
pub const OFFSET_RANGE: (i16, i16) = (0, 50);
/// One press on plus or minus, 0.1 %.
pub const OFFSET_STEP: i16 = 5;

/// What to ask the console for so that the deck stands at `real`, on a machine whose lowest
/// incline is `lowest` (all 0.1 %). An incline between the lowest and the offset cannot be
/// had: the lowest is the nearest. One below the lowest is passed on as it is, and the belt
/// controller limits it as on any other treadmill.
fn on_console(real: i16, offset: i16, lowest: i16) -> i16 {
    if real < lowest {
        real
    } else {
        real.saturating_sub(offset).max(lowest)
    }
}

/// `climb` (0.1 m) as the machine counted it over `metres`, with what the offset adds.
pub(super) fn real_climb(climb: u32, metres: u32, offset: i16) -> u32 {
    let added = u64::from(metres) * u64::from(offset.unsigned_abs()) / 100;
    climb.saturating_add(u32::try_from(added).unwrap_or(u32::MAX))
}

/// The real incline where the console shows `console`.
pub(super) const fn real_incline(console: Incline, offset: i16) -> Incline {
    Incline::from_deci_percent(console.deci_percent().saturating_add(offset))
}

impl App {
    /// The real incline of the chosen treadmill where its console shows 0 %, 0.1 %.
    pub(super) fn incline_offset(&self) -> i16 {
        match &self.device {
            None => 0,
            Some(DeviceId::Simulator) => self.sim_incline_offset,
            Some(DeviceId::Ble(id)) => self.saved.get(id).map_or(0, |d| d.learned.incline_offset),
        }
    }

    /// Whether the offset can be changed: on a connected treadmill, and not within a run, whose
    /// targets and record count on it.
    pub(super) fn can_set_incline_offset(&self) -> bool {
        self.link == Link::Up && self.run.is_none()
    }

    pub(super) fn incline_offset_room(&self) -> StepRoom {
        StepRoom::of(&self.incline_offset(), &OFFSET_RANGE)
    }

    pub(super) fn change_incline_offset(&mut self, delta: i32) {
        if !self.can_set_incline_offset() {
            return;
        }
        let (low, high) = OFFSET_RANGE;
        let before = self.incline_offset();
        let offset = step_i16(before, delta, low, high);
        if offset == before {
            return;
        }
        self.journal
            .remark(&format!("real incline at 0 % set to {offset} (0.1 %)"));
        match &self.device {
            None => {}
            Some(DeviceId::Simulator) => self.sim_incline_offset = offset,
            Some(DeviceId::Ble(id)) => {
                let id = id.clone();
                if self.saved.set_incline_offset(&id, offset) {
                    self.save_devices();
                }
            }
        }
    }

    /// What to ask the treadmill for so that the deck stands at the incline a workout plans.
    pub(super) fn console_incline(&self, planned: Incline) -> Incline {
        let lowest = self.incline_range().map_or(0, |range| range.minimum());
        Incline::from_deci_percent(on_console(
            planned.deci_percent(),
            self.incline_offset(),
            lowest,
        ))
    }

    /// The user's limits as they apply to a workout's numbers: the limit of the incline is on
    /// the console's.
    pub(super) fn plan_caps(&self) -> UserCaps {
        let caps = self.settings.caps();
        UserCaps::new(
            caps.max_speed(),
            real_incline(caps.max_incline(), self.incline_offset()),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_planned_incline_loses_the_offset_down_to_the_lowest_of_the_machine() {
        assert_eq!(on_console(50, 20, 0), 30);
        assert_eq!(on_console(20, 20, 0), 0);
        assert_eq!(on_console(19, 20, 0), 0);
        assert_eq!(on_console(0, 20, 0), 0);
        assert_eq!(
            on_console(0, 20, -30),
            -20,
            "a machine that goes below zero"
        );
        assert_eq!(on_console(-20, 20, -30), -30);
    }

    #[test]
    fn an_incline_below_the_machine_is_left_for_the_belt_controller_to_limit() {
        assert_eq!(on_console(-1, 20, 0), -1);
        assert_eq!(on_console(i16::MIN, 20, 0), i16::MIN);
    }

    #[test]
    fn without_an_offset_nothing_changes() {
        for real in [i16::MIN, -5, 0, 1, 150, i16::MAX] {
            assert_eq!(on_console(real, 0, 0), real);
        }
        assert_eq!(real_climb(123, 5000, 0), 123);
        assert_eq!(
            real_incline(Incline::from_deci_percent(35), 0).deci_percent(),
            35
        );
    }

    #[test]
    fn the_climb_grows_by_the_offset_over_the_distance() {
        // 2 % over 5 km: 100 m.
        assert_eq!(real_climb(50, 5000, 20), 1050);
        assert_eq!(real_climb(u32::MAX, u32::MAX, 50), u32::MAX);
        assert_eq!(
            real_incline(Incline::from_deci_percent(i16::MAX), 20).deci_percent(),
            i16::MAX
        );
    }
}
