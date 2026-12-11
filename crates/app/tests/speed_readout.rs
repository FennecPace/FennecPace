//! The big speed figure of the run screen must always be readable: it is fitted to its slot
//! with the widest figure it can show as the sample (`fit-sample: "00.0"` in
//! `ui/screens/run/parts.slint`). These are the strings the real `Format` global makes for it,
//! at the limits, in both units.
//!
//! One test (the Slint testing platform is set up once per process).

#![expect(
    clippy::expect_used,
    reason = "test code: a failed expectation is a failed test"
)]

use fennecpace::ui::{AppWindow, Format, Settings, UnitSystem};
use slint::ComponentHandle;

/// The fit sample of the speed figure: the widest string the screen is laid out for.
const SAMPLE: &str = "00.0";

/// Highest speed a treadmill is expected to report, 0.01 km/h (machine maximum 25.0 km/h).
const TOP: i32 = 2500;

fn speeds(window: &AppWindow, units: UnitSystem, values: &[i32]) -> Vec<String> {
    window.global::<Settings>().set_units(units);
    values
        .iter()
        .map(|&v| window.global::<Format>().invoke_speed(v).to_string())
        .collect()
}

#[test]
fn speed_figures_fit_the_sample_up_to_the_top_speed_in_both_units() {
    i_slint_backend_testing::init_no_event_loop();
    let window = AppWindow::new().expect("window");
    let values = [990, 1000, 1350, 2000, 2500];

    // One decimal always; 10 km/h and up is four characters.
    assert_eq!(
        speeds(&window, UnitSystem::Metric, &values),
        ["9.9", "10.0", "13.5", "20.0", "25.0"]
    );
    assert_eq!(
        speeds(&window, UnitSystem::Imperial, &values),
        ["6.2", "6.2", "8.4", "12.4", "15.5"]
    );

    // The widest figure of either unit up to the top speed is as long as the sample, never
    // longer: the slot is sized for it, so no value elides.
    for units in [UnitSystem::Metric, UnitSystem::Imperial] {
        let all: Vec<i32> = (0..=TOP).collect();
        let widest = speeds(&window, units, &all)
            .into_iter()
            .map(|s| s.chars().count())
            .max()
            .expect("values");
        assert_eq!(widest, SAMPLE.chars().count(), "{units:?}");
    }

    // Beyond it (a machine reporting nonsense, up to the FTMS field's 655.35 km/h) the figure
    // gets a fifth character; the readout then shrinks the type to the value itself.
    assert_eq!(
        speeds(&window, UnitSystem::Metric, &[9999, 65535]),
        ["100.0", "655.4"]
    );
    assert_eq!(
        speeds(&window, UnitSystem::Imperial, &[16094, 65535]),
        ["100.0", "407.2"]
    );
}
