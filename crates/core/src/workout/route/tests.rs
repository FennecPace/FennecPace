#![expect(
    clippy::expect_used,
    reason = "test code: a failed expectation is a failed test"
)]

use super::*;
use crate::units::Pace;

/// Degrees of latitude in a metre.
const METRE: f64 = 1.0 / 111_195.08;

/// A track due north with a point every `step` metres, its heights given by `height`.
fn north(length: u32, step: u32, height: impl Fn(f64) -> Option<f64>) -> Vec<TrackPoint> {
    (0..=length / step)
        .map(|i| {
            let at = f64::from(i * step);
            TrackPoint {
                lat: 47.0 + at * METRE,
                lon: 8.0,
                height: height(at),
                gap: false,
                time_ms: None,
            }
        })
        .collect()
}

fn route(track: &[TrackPoint]) -> Route {
    Route::from_track(track).expect("a route")
}

fn deci(route: &Route, metres: u32) -> Option<i16> {
    route.incline_at(metres).map(Incline::deci_percent)
}

#[test]
fn a_steady_climb_has_its_incline() {
    let r = route(&north(1000, 5, |at| Some(400.0 + at * 0.04)));
    assert_eq!(r.length().metres(), 1000);
    assert_eq!(deci(&r, 500), Some(40));
    assert!((30..=40).contains(&r.climb()), "{}", r.climb());
}

#[test]
fn a_hill_goes_up_and_down_again() {
    let r = route(&north(2000, 10, |at| {
        Some(if at < 1000.0 {
            at * 0.05
        } else {
            (2000.0 - at) * 0.05
        })
    }));
    assert_eq!(deci(&r, 500), Some(50));
    assert_eq!(deci(&r, 1500), Some(-50));
    let (up, down) = r.incline_range();
    assert_eq!((up.deci_percent(), down.deci_percent()), (50, -50));
}

#[test]
fn heights_that_jump_on_flat_ground_stay_flat() {
    let r = route(&north(3000, 3, |at| {
        Some(100.0 + if at % 2.0 < 1.0 { 2.0 } else { -2.0 })
    }));
    let (up, down) = r.incline_range();
    assert!(up.deci_percent() <= 5, "{up:?}");
    assert!(down.deci_percent() >= -5, "{down:?}");
}

#[test]
fn a_track_without_heights_asks_for_no_incline() {
    let r = route(&north(500, 10, |_| None));
    assert!(!r.has_heights());
    assert_eq!(r.incline_at(100), None);
    assert_eq!(r.climb(), 0);
}

#[test]
fn a_missing_height_is_filled_in_from_its_neighbours() {
    let r = route(&north(1000, 10, |at| {
        ((at % 50.0).abs() < 0.5).then_some(at * 0.04)
    }));
    assert_eq!(deci(&r, 500), Some(40));
}

#[test]
fn a_cliff_is_held_at_the_bounds() {
    let r = route(&north(600, 10, |at| {
        Some(if at < 300.0 { 0.0 } else { 900.0 })
    }));
    assert_eq!(r.incline_range().0.deci_percent(), MAX_INCLINE);
    let r = route(&north(600, 10, |at| {
        Some(if at < 300.0 { 900.0 } else { 0.0 })
    }));
    assert_eq!(r.incline_range().1.deci_percent(), MIN_INCLINE);
}

#[test]
fn the_shortest_route_is_100_metres() {
    assert_eq!(route(&north(101, 1, |_| None)).metres(), 101);
    assert_eq!(
        Route::from_track(&north(98, 1, |_| None)),
        Err(RouteError::TooShort)
    );
    assert_eq!(Route::from_track(&[]), Err(RouteError::TooShort));
}

#[test]
fn a_route_past_1000_km_is_refused() {
    assert_eq!(
        Route::from_track(&north(1_001_000, 1000, |_| None)),
        Err(RouteError::TooLong)
    );
}

#[test]
fn a_long_route_keeps_a_bounded_number_of_points() {
    let r = route(&north(100_000, 10, |_| Some(1.0)));
    assert!(r.points().len() <= MAX_POINTS);
    assert!((99_990..=100_010).contains(&r.metres()), "{}", r.metres());
}

#[test]
fn the_way_across_a_gap_does_not_count() {
    let mut track = north(500, 10, |_| None);
    let mut far = north(500, 10, |_| None);
    for p in &mut far {
        p.lon = 9.0;
    }
    far[0].gap = true;
    track.append(&mut far);
    assert!((998..=1002).contains(&route(&track).metres()));
}

#[test]
fn places_off_the_map_are_refused() {
    for (lat, lon) in [
        (89.0, 0.0),
        (0.0, 180.1),
        (f64::NAN, 0.0),
        (0.0, f64::INFINITY),
    ] {
        let mut track = north(500, 10, |_| None);
        track[3].lat = lat;
        track[3].lon = lon;
        assert_eq!(Route::from_track(&track), Err(RouteError::Damaged));
    }
}

#[test]
fn a_place_lies_between_the_points_and_ends_at_the_end() {
    let r = route(&north(1000, 100, |_| None));
    let (lat, lon) = r.place_at(505);
    assert!((lat - (47.0 + 505.0 * METRE)).abs() < 2e-5, "{lat}");
    assert!((lon - 8.0).abs() < 1e-9);
    assert_eq!(r.place_at(u32::MAX), r.place_at(1000));
}

#[test]
fn the_next_slope_is_the_next_change() {
    let r = route(&north(2000, 10, |at| Some((at - 1000.0).max(0.0) * 0.06)));
    let next = r.next_slope(0).expect("a climb");
    assert!((800..=1000).contains(&next.from), "{next:?}");
    assert_eq!(r.next_slope(1999), None);
}

#[test]
fn a_route_survives_its_text() {
    for r in [
        route(&north(5000, 7, |at| Some(-3.0 + at * 0.02))),
        route(&north(5000, 7, |_| None)),
    ] {
        let text = r.encode();
        assert!(text.is_ascii() && !text.contains(char::is_whitespace));
        assert_eq!(Route::decode(&text), Ok(r));
    }
}

#[test]
fn a_damaged_text_is_refused() {
    let text = route(&north(500, 10, Some)).encode();
    for bad in ["", "h", "x", "h~~~~~~~~~~~~", "h\u{e9}"] {
        assert!(Route::decode(bad).is_err(), "{bad}");
    }
    assert!(Route::decode(&text[..text.len() - 1]).is_err());
    // The points a second time: the distance stands still between the two.
    assert!(Route::decode(&format!("{text}{}", &text[1..])).is_err());
}

#[test]
fn debug_text_names_no_place() {
    let text = format!("{:?}", route(&north(500, 10, |_| None)));
    assert!(!text.contains("47") && !text.contains("lat"), "{text}");
}

#[test]
fn a_climb_keeps_its_incline_up_to_the_end() {
    let r = route(&north(1000, 10, |at| Some(at * 0.04)));
    assert_eq!(r.slopes().len(), 1, "{:?}", r.slopes());
    assert_eq!(r.climb(), 40);
}

#[test]
fn neighbouring_pieces_meet_at_the_same_place() {
    let r = route(&north(2503, 7, |at| Some(at * 0.03)));
    let (a, b) = (r.cut(0, 1003).expect("a"), r.cut(1003, 2003).expect("b"));
    assert_eq!((a.length().metres(), b.length().metres()), (1003, 1000));
    let (end, start) = (a.points()[a.points().len() - 1], b.points()[0]);
    assert_eq!((end.lat_e5, end.lon_e5), (start.lat_e5, start.lon_e5));
    assert_eq!((end.height_dm, start.metres), (start.height_dm, 0));
    assert!((f64::from(end.lat_e5) / 1e5 - r.place_at(1003).0).abs() < 1e-5);
    assert!(a.leads_into(&b) && !b.leads_into(&a));
    for piece in [a, b] {
        assert_eq!(piece.incline_range().0.deci_percent(), 30);
        assert_eq!(piece.slopes().len(), 1, "no dip at the border");
        assert_eq!(Route::decode(&piece.encode()), Ok(piece));
    }
}

#[test]
fn a_piece_ends_with_the_route_and_is_100_metres_at_least() {
    let r = route(&north(1000, 10, Some));
    assert_eq!(r.cut(0, u32::MAX).as_ref(), Ok(&r));
    assert_eq!(r.cut(900, 5000).map(|c| c.length().metres()), Ok(100));
    for (from, to) in [(901, 1000), (0, 99), (500, 500), (600, 400), (2000, 3000)] {
        assert_eq!(r.cut(from, to), Err(RouteError::TooShort), "{from} {to}");
    }
    let flat = route(&north(1000, 10, |_| None)).cut(5, 505).expect("cut");
    assert!(!flat.has_heights() && !flat.leads_into(&r));
}

#[test]
fn pieces_joined_are_the_route_again() {
    let r = route(&north(3000, 10, |at| Some((at - 1500.0).abs() * 0.05)));
    let cuts: Vec<Route> = (0..3)
        .map(|km| r.cut(km * 1000, (km + 1) * 1000).expect("a piece"))
        .collect();
    let joined = Route::joined(&cuts.iter().collect::<Vec<_>>());
    assert_eq!(joined.points(), r.points());
    assert_eq!(joined.climb(), cuts.iter().map(Route::climb).sum::<u32>());
    assert_eq!(deci(&joined, 2500), Some(50));
    assert_eq!(Route::joined(&[&r]), r);
}

#[test]
fn very_many_points_are_thinned_out_when_joined() {
    let r = route(&north(30_000, 10, |_| None));
    let joined = Route::joined(&[&r; 10]);
    assert_eq!(joined.length().metres(), 300_000);
    assert!(joined.points().len() <= 2 * MAX_POINTS + 10);
    assert!(
        joined
            .points()
            .windows(2)
            .all(|w| w[0].metres < w[1].metres)
    );
}

/// `track` with the seconds `secs` gives for each point.
fn timed(mut track: Vec<TrackPoint>, secs: impl Fn(usize) -> i64) -> Vec<TrackPoint> {
    for (i, point) in track.iter_mut().enumerate() {
        point.time_ms = Some(secs(i) * 1000);
    }
    track
}

fn per_km(timing: &Timing, from: u32, to: u32) -> Option<u16> {
    timing.pace(from, to).map(Pace::secs_per_km)
}

#[test]
fn a_pause_does_not_slow_the_pace() {
    // 10 m in 3 s, and 10 minutes on the spot in the middle.
    let flat = || north(1000, 10, |_| None);
    let mut track = timed(flat(), |i| {
        let i = i64::try_from(i).expect("small");
        i * 3 + if i > 50 { 600 } else { 0 }
    });
    let timing = Timing::from_track(&track).expect("times");
    assert_eq!(per_km(&timing, 0, 1000), Some(300));
    assert_eq!(per_km(&timing, 400, 600), Some(300));
    // The same as an interruption of the recording.
    track[51].gap = true;
    let timing = Timing::from_track(&track).expect("times");
    assert_eq!(per_km(&timing, 0, 1000), Some(300));
}

#[test]
fn each_part_has_its_own_pace() {
    let track = timed(north(2000, 10, |_| None), |i| {
        let i = i64::try_from(i).expect("small");
        i * 3 + (i - 100).max(0)
    });
    let timing = Timing::from_track(&track).expect("times");
    assert_eq!(per_km(&timing, 0, 1000), Some(300));
    assert_eq!(per_km(&timing, 1000, 2000), Some(400));
    assert_eq!(per_km(&timing, 0, 2000), Some(350));
    // Inside one leg, and past the end.
    assert_eq!(per_km(&timing, 1002, 1008), Some(400));
    assert_eq!(per_km(&timing, 2100, 3000), None);
}

#[test]
fn times_that_say_nothing_give_no_timing() {
    let flat = || north(500, 10, |_| None);
    assert_eq!(Timing::from_track(&flat()), None, "none at all");
    assert_eq!(Timing::from_track(&[]), None);
    assert_eq!(Timing::from_track(&timed(flat(), |_| 7)), None, "one time");
    let slow = timed(flat(), |i| i64::try_from(i).expect("small") * 60);
    assert_eq!(Timing::from_track(&slow), None, "never moved");
    let run = || timed(flat(), |i| i64::try_from(i).expect("small") * 3);
    assert!(Timing::from_track(&run()).is_some());
    let mut one_missing = run();
    one_missing[20].time_ms = None;
    assert_eq!(Timing::from_track(&one_missing), None);
    let mut backwards = run();
    backwards[20].time_ms = Some(0);
    assert_eq!(Timing::from_track(&backwards), None);
}
