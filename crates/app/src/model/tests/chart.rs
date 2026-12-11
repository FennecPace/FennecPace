//! The live run chart through the model.

use super::{Rig, secs};
use crate::model::UiIntent;
use crate::model::view::ChartMarkerKind;

#[test]
fn a_free_run_charts_measured_speed_each_second_and_marks_laps() {
    let mut rig = Rig::connected();
    rig.ui(UiIntent::StartFreeRun);
    assert!(
        rig.view().run.chart.is_empty(),
        "nothing before the belt runs"
    );
    rig.start_belt();
    rig.ui(UiIntent::RequestSpeed(1000));
    rig.advance(secs(30));
    rig.ui(UiIntent::Lap);
    let run = rig.view().run;
    let chart = &run.chart;
    assert_eq!(chart[0].t_s, 0);
    let last = chart.last().unwrap();
    assert!((run.telemetry.elapsed_s - last.t_s).abs() <= 1, "{last:?}");
    assert!(chart.windows(2).all(|w| w[1].t_s - w[0].t_s == 1));
    assert_eq!(last.speed, 1000);
    assert!(last.heart_rate > 0, "the simulator has a heart-rate sensor");
    let marker = run.chart_markers.last().unwrap();
    assert_eq!(
        (marker.kind, marker.label.as_str()),
        (ChartMarkerKind::Lap, "Lap 1")
    );
    assert_eq!(marker.t_s, run.telemetry.elapsed_s);
}

#[test]
fn a_new_run_starts_a_new_chart() {
    let mut rig = Rig::connected();
    rig.ui(UiIntent::StartFreeRun);
    rig.start_belt();
    rig.advance(secs(10));
    rig.ui(UiIntent::Lap);
    rig.ui(UiIntent::Stop);
    rig.advance(secs(30));
    assert!(rig.view().run.chart.is_empty(), "no run, no chart");
    rig.ui(UiIntent::StartFreeRun);
    let run = rig.view().run;
    assert!(run.chart.is_empty());
    assert!(run.chart_markers.is_empty());
}

#[test]
fn a_workout_marks_its_step_starts() {
    let mut rig = Rig::connected();
    rig.start_belt();
    rig.ui(UiIntent::ShowTemplates(true));
    rig.ui(UiIntent::SelectWorkout(1));
    rig.ui(UiIntent::StartSelected);
    rig.ui(UiIntent::ConfirmStart);
    rig.advance(secs(10));
    let markers = rig.view().run.chart_markers;
    assert_eq!(markers[0].kind, ChartMarkerKind::Step);
    assert_eq!(markers[0].label, "Step 1");
    rig.ui(UiIntent::SkipStep);
    let labels: Vec<String> = rig
        .view()
        .run
        .chart_markers
        .iter()
        .map(|m| m.label.clone())
        .collect();
    assert_eq!(labels, ["Step 1", "Lap 1", "Step 2"]);
}

#[test]
fn a_long_run_keeps_the_true_max_heart_rate_while_the_chart_averages() {
    let mut rig = Rig::connected();
    rig.ui(UiIntent::StartFreeRun);
    rig.start_belt();
    rig.ui(UiIntent::RequestSpeed(1200));
    rig.advance(secs(700));
    let live = rig.view().run;
    assert!(live.chart.len() <= crate::model::chart::MAX_CHART_POINTS);
    rig.ui(UiIntent::Stop);
    rig.advance(secs(30));
    let detail = rig.view().history.detail;
    let chart_max = detail.chart.iter().map(|p| p.heart_rate).max().unwrap_or(0);
    assert!(chart_max > 0);
    assert!(
        detail.max_hr >= chart_max,
        "max {} from the readings, chart {chart_max}",
        detail.max_hr
    );
}
