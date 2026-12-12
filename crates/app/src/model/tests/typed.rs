//! Values typed into a stepper: each goes the way of its buttons, on their grid and in their
//! range, and text without a number changes nothing.

use fennecpace_sim::SimConfig;

use super::Rig;
use crate::model::quick::QuickAxis;
use crate::model::settings::Settings;
use crate::model::typed::Target;
use crate::model::{Command, UiIntent, Units};

fn rig(settings: Settings) -> Rig {
    Rig::with(settings, None, SimConfig::full_control())
}

fn typed(rig: &mut Rig, target: Target, text: &str) {
    rig.ui(UiIntent::TypeValue(target, text.to_owned()));
}

fn saves(rig: &Rig) -> usize {
    rig.commands
        .iter()
        .filter(|c| matches!(c, Command::SaveSettings(_)))
        .count()
}

#[test]
fn a_typed_speed_cap_is_taken_and_stored() {
    let mut rig = rig(Settings::default());
    typed(&mut rig, Target::CapSpeed, "14.5");
    assert_eq!(rig.view().settings.cap_speed, 1450);
    assert_eq!(saves(&rig), 1);
}

#[test]
fn a_typed_speed_cap_is_put_on_the_buttons_grid() {
    let mut rig = rig(Settings::default());
    typed(&mut rig, Target::CapSpeed, "14,3");
    assert_eq!(rig.view().settings.cap_speed, 1450);
}

#[test]
fn a_typed_speed_cap_above_the_highest_holds_at_it() {
    let mut rig = rig(Settings::default());
    typed(&mut rig, Target::CapSpeed, "25.5");
    assert_eq!(rig.view().settings.cap_speed, 2500);
}

#[test]
fn a_typed_speed_cap_below_the_lowest_holds_at_it() {
    let mut rig = rig(Settings::default());
    typed(&mut rig, Target::CapSpeed, "0");
    assert_eq!(rig.view().settings.cap_speed, 100);
}

#[test]
fn a_typed_speed_cap_is_read_in_the_display_unit() {
    let mut rig = rig(Settings {
        units: Units::Imperial,
        ..Settings::default()
    });
    // 6 mph = 9.66 km/h, nearest 0.5 km/h step 9.5.
    typed(&mut rig, Target::CapSpeed, "6");
    assert_eq!(rig.view().settings.cap_speed, 950);
}

#[test]
fn typed_text_without_a_number_changes_nothing() {
    let mut rig = rig(Settings::default());
    let before = rig.view().settings;
    for text in ["", "abc", "1.2.3"] {
        for target in [
            Target::CapSpeed,
            Target::CapIncline,
            Target::RampRate,
            Target::HrMax,
            Target::HrZoneUpper(2),
            Target::Quick(QuickAxis::Speed),
        ] {
            typed(&mut rig, target, text);
        }
    }
    assert_eq!(rig.view().settings, before);
    assert_eq!(saves(&rig), 0);
}

#[test]
fn a_typed_incline_cap_above_the_highest_holds_at_it() {
    let mut rig = rig(Settings::default());
    typed(&mut rig, Target::CapIncline, "40.5");
    assert_eq!(rig.view().settings.cap_incline, 400);
}

#[test]
fn a_typed_negative_incline_cap_holds_at_zero() {
    let mut rig = rig(Settings::default());
    typed(&mut rig, Target::CapIncline, "-2");
    assert_eq!(rig.view().settings.cap_incline, 0);
}

#[test]
fn a_typed_ramp_rate_is_taken_on_its_grid() {
    let mut rig = rig(Settings::default());
    typed(&mut rig, Target::RampRate, "1.24");
    assert_eq!(rig.view().settings.ramp_rate, 120);
}

#[test]
fn a_typed_ramp_rate_above_the_highest_holds_at_it() {
    let mut rig = rig(Settings::default());
    typed(&mut rig, Target::RampRate, "3.1");
    assert_eq!(rig.view().settings.ramp_rate, 300);
}

#[test]
fn a_typed_ramp_rate_of_zero_holds_at_the_lowest() {
    let mut rig = rig(Settings::default());
    typed(&mut rig, Target::RampRate, "0");
    assert_eq!(rig.view().settings.ramp_rate, 10);
}

#[test]
fn a_typed_maximum_heart_rate_is_taken() {
    let mut rig = rig(Settings::default());
    typed(&mut rig, Target::HrMax, "185");
    assert_eq!(rig.view().settings.hr_max, 185);
}

#[test]
fn a_typed_maximum_heart_rate_one_past_the_highest_holds_at_it() {
    let mut rig = rig(Settings::default());
    typed(&mut rig, Target::HrMax, "231");
    assert_eq!(rig.view().settings.hr_max, 230);
}

#[test]
fn a_typed_maximum_heart_rate_one_below_the_lowest_holds_at_it() {
    let mut rig = rig(Settings::default());
    typed(&mut rig, Target::HrMax, "99");
    assert_eq!(rig.view().settings.hr_max, 100);
}

#[test]
fn a_typed_zone_limit_is_taken() {
    let mut rig = rig(Settings::default());
    let high = rig.view().settings.hr_zones[1].high;
    typed(&mut rig, Target::HrZoneUpper(2), &(high + 3).to_string());
    let zones = rig.view().settings.hr_zones;
    assert_eq!(zones[1].high, high + 3);
    assert_eq!(zones[2].low, high + 4);
}

#[test]
fn a_typed_zone_limit_keeps_every_zone_at_least_one_bpm() {
    let mut rig = rig(Settings::default());
    typed(&mut rig, Target::HrZoneUpper(2), "0");
    let zones = rig.view().settings.hr_zones;
    assert_eq!(zones[1].high, zones[1].low, "zone 2 holds at 1 bpm");
}

#[test]
fn a_typed_zone_number_out_of_range_changes_nothing() {
    let mut rig = rig(Settings::default());
    typed(&mut rig, Target::HrZoneUpper(5), "150");
    typed(&mut rig, Target::HrZoneUpper(0), "150");
    assert_eq!(saves(&rig), 0);
}

fn quick_rig(speeds: &[u16], inclines: &[i16]) -> Rig {
    rig(Settings {
        quick_speeds: speeds.to_vec(),
        quick_inclines: inclines.to_vec(),
        ..Settings::default()
    })
}

#[test]
fn a_typed_quick_speed_replaces_the_selected_button() {
    let mut rig = quick_rig(&[600, 800, 1000], &[0, 20, 40]);
    rig.ui(UiIntent::QuickSelect(QuickAxis::Speed, 1));
    typed(&mut rig, Target::Quick(QuickAxis::Speed), "12.34");
    assert_eq!(rig.app.settings.quick_speeds, [600, 1000, 1230]);
}

#[test]
fn a_typed_quick_speed_another_button_has_is_refused() {
    let mut rig = quick_rig(&[600, 800, 1000], &[0, 20, 40]);
    rig.ui(UiIntent::QuickSelect(QuickAxis::Speed, 0));
    typed(&mut rig, Target::Quick(QuickAxis::Speed), "10");
    assert_eq!(rig.app.settings.quick_speeds, [600, 800, 1000]);
    assert_eq!(saves(&rig), 0);
}

#[test]
fn a_typed_quick_speed_above_the_highest_holds_at_it() {
    let mut rig = quick_rig(&[600, 800, 1000], &[0, 20, 40]);
    rig.ui(UiIntent::QuickSelect(QuickAxis::Speed, 2));
    typed(&mut rig, Target::Quick(QuickAxis::Speed), "99");
    assert_eq!(rig.app.settings.quick_speeds, [600, 800, 2500]);
}

#[test]
fn a_typed_quick_incline_below_the_lowest_holds_at_it() {
    let mut rig = quick_rig(&[600, 800, 1000], &[0, 20, 40]);
    rig.ui(UiIntent::QuickSelect(QuickAxis::Incline, 0));
    typed(&mut rig, Target::Quick(QuickAxis::Incline), "-5.5");
    assert_eq!(rig.app.settings.quick_inclines, [-50, 20, 40]);
}

#[test]
fn a_typed_value_never_sends_a_belt_request() {
    let mut rig = Rig::connected();
    rig.ui(UiIntent::StartFreeRun);
    let before = rig.app.belt().view().speed_goal;
    typed(&mut rig, Target::Quick(QuickAxis::Speed), "12");
    typed(&mut rig, Target::CapSpeed, "14");
    assert_eq!(rig.app.belt().view().speed_goal, before);
}
