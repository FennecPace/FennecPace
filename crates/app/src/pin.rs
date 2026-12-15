//! Pinning the app to the screen during a run (the setting "Pin the app during a run",
//! Android only): the system then blocks Home, the recent apps and other apps until the app
//! lets go. This decides when to ask and when to let go; the platform does it.
//!
//! The system puts a question of its own over the app when it is asked, and that question
//! covers Stop. So it is asked only while the belt stands still. The run never waits for the
//! answer, and nothing here reaches the treadmill.

/// What the platform should do now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PinStep {
    /// Ask the system to pin the app.
    Ask,
    /// Let go of the pin this app asked for.
    Release,
}

/// Follows one run after the other.
#[derive(Debug, Default)]
pub struct Pin {
    asked: bool,
}

impl Pin {
    /// Takes the setting, whether a run is open (its summary no longer counts) and whether
    /// that run waits for the belt, which then stands still. A run is asked for once: a user
    /// who declined, or who unpinned the app by hand, is left alone until the next run.
    pub const fn step(
        &mut self,
        setting: bool,
        run_open: bool,
        waits_for_belt: bool,
    ) -> Option<PinStep> {
        if setting && run_open {
            if self.asked || !waits_for_belt {
                return None;
            }
            self.asked = true;
            return Some(PinStep::Ask);
        }
        if self.asked {
            self.asked = false;
            return Some(PinStep::Release);
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn asks_once_before_the_belt_moves_and_lets_go_after_the_run() {
        let mut pin = Pin::default();
        assert_eq!(pin.step(true, false, false), None);
        assert_eq!(pin.step(true, true, true), Some(PinStep::Ask));
        assert_eq!(pin.step(true, true, true), None);
        // Running, then waiting again after a stop on the console: no second question.
        assert_eq!(pin.step(true, true, false), None);
        assert_eq!(pin.step(true, true, true), None);
        assert_eq!(pin.step(true, false, false), Some(PinStep::Release));
        assert_eq!(pin.step(true, false, false), None);
        // The next run is asked for again.
        assert_eq!(pin.step(true, true, true), Some(PinStep::Ask));
    }

    #[test]
    fn never_asks_over_a_moving_belt() {
        let mut pin = Pin::default();
        assert_eq!(pin.step(true, true, false), None);
        assert_eq!(pin.step(true, true, true), Some(PinStep::Ask));
    }

    #[test]
    fn does_nothing_while_the_setting_is_off() {
        let mut pin = Pin::default();
        assert_eq!(pin.step(false, true, true), None);
        assert_eq!(pin.step(false, false, false), None);
    }

    #[test]
    fn switching_it_off_during_a_run_lets_go() {
        let mut pin = Pin::default();
        assert_eq!(pin.step(true, true, true), Some(PinStep::Ask));
        assert_eq!(pin.step(false, true, false), Some(PinStep::Release));
        assert_eq!(pin.step(false, true, false), None);
    }
}
