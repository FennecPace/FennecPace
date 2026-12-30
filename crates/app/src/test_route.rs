//! A route for a unit test.

#![expect(
    clippy::expect_used,
    reason = "test code: a failed expectation is a failed test"
)]

use fennecpace_core::workout::model::{Block, Step, Workout, WorkoutId};
use fennecpace_core::workout::route::{Route, TrackPoint};

/// 1 km due north: 500 m up at 4 %, then 500 m down at 2 %.
pub fn hill() -> Route {
    let track: Vec<TrackPoint> = (0..=100_i32)
        .map(|i| TrackPoint {
            lat: 47.0 + f64::from(i * 10) / 111_195.08,
            lon: 8.0,
            height: Some(
                400.0 + f64::from(if i <= 50 { i * 4 } else { 200 - (i - 50) * 2 }) / 10.0,
            ),
            gap: false,
            time_ms: None,
        })
        .collect();
    Route::from_track(&track).expect("a route")
}

/// A workout of one step on [`hill`].
pub fn on_hill() -> Workout {
    Workout {
        id: WorkoutId::from_u128(0x6001),
        name: "Hill".to_owned(),
        blocks: vec![Block::Step(Step::on_route(hill()))],
    }
}
