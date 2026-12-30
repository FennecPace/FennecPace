#![expect(
    clippy::expect_used,
    reason = "test code: a failed expectation is a failed test"
)]

use super::*;
use crate::test_route::hill;

const SIZE: Size = Size {
    width: 600,
    map: 400,
    hills: 60,
};

fn maps() -> Maps {
    Maps {
        available: true,
        ..Maps::default()
    }
}

/// The numbers of path commands, two by two.
fn places(commands: &str) -> Vec<(f64, f64)> {
    let numbers: Vec<f64> = commands
        .split_whitespace()
        .filter_map(|word| word.parse().ok())
        .collect();
    numbers.as_chunks().0.iter().map(|&[x, y]| (x, y)).collect()
}

#[test]
fn known_places_lie_where_the_map_service_has_them() {
    let (x, y) = unit(0.0, 0.0);
    assert!((x - 0.5).abs() < 1e-9 && (y - 0.5).abs() < 1e-9);
    // Zurich main station, zoom 16: tile 34323/22950 or its neighbour by hand calculation.
    let (x, y) = unit(47.378, 8.540);
    let tiles = 16.0_f64.exp2();
    assert_eq!(px((x * tiles).floor()), 34322);
    assert_eq!(px((y * tiles).floor()), 22949);
}

#[test]
fn the_whole_route_fits_with_room_around_it() {
    let view = maps().view(&hill(), SIZE, None, false);
    assert!(view.visible && view.has_hills && view.can_load && !view.on_way);
    let line = places(&view.line);
    let (top, bottom) = (line.last().expect("a line"), line[0]);
    assert!((bottom.1 - (400.0 - MARGIN)).abs() < 2.0, "{bottom:?}");
    assert!((top.1 - MARGIN).abs() < 2.0, "{top:?}");
    assert!((bottom.0 - 300.0).abs() < 1.0, "in the middle");
    assert_eq!((view.start.x, view.end.x), (300, 300));
    assert!(view.start.y > view.end.y, "north is up");
    assert_eq!(view.length_m, 1000);
}

#[test]
fn no_size_draws_nothing_and_asks_for_nothing() {
    let maps = maps();
    let view = maps.view(&hill(), Size::default(), Some(10), true);
    assert!(view.visible && view.line.is_empty() && view.tiles.is_empty());
    assert!(
        maps.missing(&hill(), Size::default(), None, Duration::ZERO)
            .is_empty()
    );
}

#[test]
fn the_runner_stays_on_the_map_which_moves_only_now_and_then() {
    let (maps, route) = (maps(), hill());
    let mut starts = Vec::new();
    for at in (0..=1000).step_by(10) {
        let view = maps.view(&route, SIZE, Some(at), false);
        assert!((0..600).contains(&view.here.x), "{at}: {:?}", view.here);
        assert!((0..400).contains(&view.here.y), "{at}: {:?}", view.here);
        starts.push(view.start.y);
    }
    starts.dedup();
    assert!((2..=6).contains(&starts.len()), "{starts:?}");
}

#[test]
fn the_done_part_ends_at_the_runner_and_past_the_end_at_the_end() {
    let mut maps = maps();
    maps.whole = true;
    let route = hill();
    let view = maps.view(&route, SIZE, Some(500), false);
    let last = *places(&view.done).last().expect("a line");
    assert_eq!((px(last.0), px(last.1)), (view.here.x, view.here.y));
    assert_eq!((view.here_m, view.hills_here), (500, 300));
    let view = maps.view(&route, SIZE, Some(5000), false);
    assert_eq!((view.here, view.here_m), (view.end, 1000));
}

#[test]
fn the_tiles_cover_the_map_without_gaps() {
    for shown in [Shown::Whole, Shown::Around(300)] {
        let frame = Frame::new(&hill(), shown, SIZE);
        let tiles = frame.tiles();
        let edge = |i: usize, pick: fn(i32, i32) -> i32| {
            tiles.iter().map(|(_, e)| e[i]).reduce(pick).expect("tiles")
        };
        assert!(edge(0, i32::min) <= 0 && edge(1, i32::min) <= 0);
        assert!(edge(2, i32::max) >= 600 && edge(3, i32::max) >= 400);
        for (id, [left, top, ..]) in &tiles {
            for (other, [l, _, r, _]) in &tiles {
                if other.y == id.y && other.x + 1 == id.x {
                    assert_eq!(r, left, "side by side: {id:?} after {l}");
                }
            }
            assert!(*top < 400 && *left < 600, "nothing off the screen");
        }
        assert!(tiles.len() <= 24, "{}", tiles.len());
    }
}

#[test]
fn pictures_are_shown_once_they_are_here_and_a_failed_one_is_tried_again_later() {
    let mut maps = maps();
    let route = hill();
    let wanted = maps.missing(&route, SIZE, None, Duration::ZERO);
    assert!(wanted.len() >= 2);
    maps.tiles.insert(wanted[0], Tile::Ready("a.png".into()));
    let now = Duration::from_secs(100);
    maps.tiles.insert(wanted[1], Tile::Failed(now));
    let view = maps.view(&route, SIZE, None, true);
    assert_eq!(view.tiles.len(), 1);
    assert_eq!(view.note, NOT_LOADED);
    assert!(!view.can_load);
    assert!(
        maps.view(&route, SIZE, None, false).tiles.is_empty(),
        "switched off"
    );
    let missing = |now| maps.missing(&route, SIZE, None, now).len();
    assert_eq!(missing(now), wanted.len() - 2);
    assert_eq!(missing(now + RETRY), wanted.len() - 1);
}

#[test]
fn the_hills_are_a_closed_shape_inside_their_strip() {
    let shape = hills(&hill(), SIZE);
    assert!(shape.starts_with("M 0 ") && shape.ends_with('Z'));
    let places = places(&shape);
    assert!(
        places
            .iter()
            .all(|(x, y)| (0.0..=600.0).contains(x) && (0.0..=60.0).contains(y))
    );
    let highest = places
        .iter()
        .min_by(|a, b| a.1.total_cmp(&b.1))
        .expect("one");
    assert!(
        (highest.0 - 300.0).abs() < 7.0,
        "the top is halfway: {highest:?}"
    );
}

/// [`hill`] in two pieces.
fn halves() -> (Route, Route) {
    let cut = |from, to| hill().cut(from, to).expect("a piece");
    (cut(0, 600), cut(600, 1000))
}

#[test]
fn steps_that_continue_each_other_are_one_route_without_a_jump() {
    let (a, b) = halves();
    let steps = || {
        [None, Some(&a), Some(&b), None]
            .map(|r| (r, true))
            .into_iter()
    };
    let (first, start) = stretch(steps(), 1).expect("a route");
    let (second, border) = stretch(steps(), 2).expect("a route");
    assert_eq!((start, border), (0, 600));
    assert_eq!(first, second);
    assert_eq!(first.points(), hill().points());
    let maps = maps();
    assert_eq!(
        maps.view(&first, SIZE, Some(start + 600), false),
        maps.view(&second, SIZE, Some(border), false),
        "the end of one step is the start of the next"
    );
    assert!(stretch(steps(), 0).is_none(), "a step without a route");
    assert!(stretch(steps(), 3).is_none());
    assert!(stretch(steps(), 4).is_none(), "past the last step");
}

#[test]
fn repeats_and_other_routes_stay_on_their_own() {
    let (a, b) = halves();
    for (steps, current) in [
        // In the other order they do not meet.
        ([(Some(&b), true), (Some(&a), true)], 1),
        ([(Some(&a), false), (Some(&b), false)], 1),
        ([(Some(&a), false), (Some(&b), true)], 1),
        ([(Some(&b), true), (Some(&a), true)], 0),
    ] {
        let (shown, before) = stretch(steps.into_iter(), current).expect("a route");
        assert_eq!((Some(&*shown), before), (steps[current].0, 0));
        assert!(matches!(shown, Cow::Borrowed(_)));
    }
}

#[test]
fn the_editor_shows_the_first_route_with_what_continues_it() {
    let (a, b) = halves();
    let blocks = [a, b, hill()].map(|r| Block::Step(Step::on_route(r)));
    let shown = route_of(&blocks, None).expect("a route").0;
    assert_eq!(shown.length().metres(), 1000);
    assert!(route_of(&[], None).is_none());
}

#[test]
fn a_row_names_its_step_and_a_header_none() {
    use fennecpace_core::workout::model::{OuterRepeat, Repeat};
    let count = std::num::NonZeroU16::MIN;
    let step = || Step::on_route(crate::test_route::hill());
    let repeat = || {
        Block::Repeat(Repeat {
            count,
            steps: vec![step(), step()],
            skip_last_recovery: false,
        })
    };
    let blocks = [
        Block::Step(step()),
        Block::Outer(OuterRepeat {
            count,
            blocks: vec![Block::Step(step()), repeat()],
            skip_last_recovery: false,
        }),
        Block::Step(step()),
    ];
    // Step, outer header, step, inner header, two steps, step.
    let steps: Vec<_> = (0..8).map(|row| step_in_row(&blocks, row)).collect();
    assert_eq!(
        steps,
        [
            Some(0),
            None,
            Some(1),
            None,
            Some(2),
            Some(3),
            Some(4),
            None
        ]
    );
}
