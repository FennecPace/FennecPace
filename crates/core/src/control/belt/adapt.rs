//! Recognising the machine's echo of the app's own targets.
//!
//! FTMS §4.17.1 says a machine does not tell the client that set a target about that target.
//! Some do, as "Target Speed Changed" or "Target Incline Changed", now and then twice. Taken
//! for a change on the console, such an echo would end the app's plan after its first step
//! (safety rule 4). [`EchoWindow`] tells the two apart: an echo comes shortly after a write and
//! names the value written last, give or take the machine's rounding. Earlier writes do not
//! count: going back to an earlier value is what somebody at the console does. Nor does a second,
//! different value after the same write, and a machine that let the write before go without an
//! echo gets less tolerance: one press on its console is one increment.

use std::time::Duration;

/// How long after a write its echo is expected.
const WINDOW: Duration = Duration::from_secs(2);

/// The last target written on one axis, and for how long its echo may still come.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(super) struct EchoWindow {
    written: Option<i32>,
    left: Duration,
    /// The value announced for this write.
    echoed: Option<i32>,
    /// The write before this one was not announced.
    silent: bool,
}

impl EchoWindow {
    /// A target was handed to the machine.
    pub(super) fn wrote(&mut self, value: i32) {
        if self.written.is_some() {
            self.silent = self.echoed.is_none();
        }
        self.written = Some(value);
        self.left = WINDOW;
        self.echoed = None;
    }

    /// Time passed.
    pub(super) fn elapsed(&mut self, span: Duration) {
        self.left = self.left.saturating_sub(span);
    }

    /// Somebody changed the value at the machine: nothing it announces from here on is the echo
    /// of an earlier write.
    pub(super) fn close(&mut self) {
        self.left = Duration::ZERO;
        self.written = None;
    }

    /// Whether `value`, announced by the machine now, is the echo of the last write, and notes
    /// it. `tolerance` is how far the machine may round; half of it, as for rounding to the
    /// nearest, where the write before had no echo.
    pub(super) fn take_echo(&mut self, value: i32, tolerance: i32) -> bool {
        let Some(written) = self.written.filter(|_| !self.left.is_zero()) else {
            return false;
        };
        if let Some(echoed) = self.echoed {
            return value == echoed;
        }
        let tolerance = if self.silent {
            tolerance.saturating_add(1) / 2
        } else {
            tolerance
        };
        let echo = value.saturating_sub(written).saturating_abs() <= tolerance;
        if echo {
            self.echoed = Some(value);
        }
        echo
    }

    /// The value written last, however long ago.
    pub(super) fn written(&self) -> Option<i32> {
        self.written
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const JUST: Duration = Duration::from_nanos(1);

    /// A window after the first write, of `value`.
    fn wrote(value: i32) -> EchoWindow {
        let mut window = EchoWindow::default();
        window.wrote(value);
        window
    }

    #[test]
    fn echo_is_the_written_value_within_the_tolerance() {
        assert!(!EchoWindow::default().take_echo(0, i32::MAX));
        for (value, echo) in [
            (1000, true),
            (1017, true),
            (983, true),
            (1018, false),
            (982, false),
        ] {
            assert_eq!(wrote(1000).take_echo(value, 17), echo, "{value}");
        }
    }

    #[test]
    fn echo_is_expected_for_two_seconds() {
        let mut window = wrote(1000);
        window.elapsed(WINDOW - JUST);
        assert!(window.take_echo(1000, 17));
        window.elapsed(JUST);
        assert!(!window.take_echo(1000, 17));
        assert_eq!(window.written(), Some(1000));
        window.elapsed(Duration::MAX);
        assert!(!window.take_echo(1000, 17));
    }

    #[test]
    fn only_the_last_write_is_echoed() {
        let mut window = wrote(900);
        window.wrote(1000);
        assert!(!window.take_echo(900, 17) && window.take_echo(1000, 17));
    }

    #[test]
    fn second_announcement_must_repeat_the_first() {
        let mut window = wrote(1000);
        assert!(window.take_echo(990, 17));
        assert!(window.take_echo(990, 17));
        assert!(!window.take_echo(1000, 17));
    }

    #[test]
    fn one_increment_is_no_echo_on_a_machine_that_does_not_echo() {
        let mut window = wrote(900);
        window.wrote(1000);
        assert!(!window.take_echo(990, 11) && !window.take_echo(1010, 11));
        assert!(window.take_echo(1006, 11), "rounded to the nearest");
        // It does echo: the next write has the full tolerance again.
        window.wrote(1100);
        assert!(window.take_echo(1090, 11));
    }

    #[test]
    fn nothing_is_an_echo_after_a_change_at_the_machine() {
        let mut window = wrote(1000);
        window.close();
        assert!(!window.take_echo(1000, 17));
        assert_eq!(window.written(), None);
    }
}
