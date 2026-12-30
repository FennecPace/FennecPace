//! A run on a route: the deck follows the hills, a hand on the incline holds it, and the map's
//! pictures are asked for only once the user said so.

#![expect(
    clippy::expect_used,
    reason = "test code: a failed expectation is a failed test"
)]

use fennecpace_core::workout::model::{Block, Step, Workout};

use super::{Rig, secs};
use crate::model::map::{MapIntent, Place, Size, TileId, TileReport};
use crate::model::types::SettingKey;
use crate::model::view::RouteView;
use crate::model::{App, Command, Input, Settings, UiIntent};
use crate::test_route::{hill, on_hill};

const SIZE: Size = Size {
    width: 600,
    map: 400,
    hills: 60,
};

fn with(mut rig: Rig, workout: Workout) -> Rig {
    rig.app = std::mem::replace(&mut rig.app, App::new(Settings::default(), None))
        .with_workouts(vec![workout])
        .with_map_pictures(true);
    rig
}

/// On the route at 10 km/h.
fn running() -> Rig {
    running_on(on_hill())
}

fn running_on(workout: Workout) -> Rig {
    let mut rig = with(Rig::connected(), workout);
    rig.start_belt();
    rig.ui(UiIntent::StartSelected);
    rig.ui(UiIntent::ConfirmStart);
    rig.ui(UiIntent::Map(MapIntent::Sized(Place::Run, SIZE)));
    rig.ui(UiIntent::RequestSpeed(1000));
    // Some 150 m: on the climb.
    rig.advance(secs(55));
    rig
}

fn deck(rig: &Rig) -> i32 {
    rig.view().run.telemetry.incline
}

fn map(rig: &Rig) -> RouteView {
    rig.view().run.route
}

/// Every picture asked for so far.
fn asked(rig: &Rig) -> Vec<TileId> {
    rig.commands
        .iter()
        .filter_map(|c| match c {
            Command::LoadTiles(ids) => Some(ids.clone()),
            _ => None,
        })
        .flatten()
        .collect()
}

#[test]
fn the_deck_follows_the_hills_and_goes_no_lower_than_the_machine() {
    let mut rig = running();
    assert_eq!(deck(&rig), 40);
    let map = map(&rig);
    assert!(map.visible && map.on_way && !map.held && map.here_m > 0);
    assert!(rig.view().notices.recent.is_empty());
    // 200 s at 10 km/h: past the top. The simulator's deck does not go below 0.
    rig.advance(secs(200));
    assert_eq!(deck(&rig), 0);
    assert_eq!(
        rig.view().run.telemetry.speed,
        1000,
        "the speed is left alone"
    );
    let notices = rig.view().notices.recent;
    assert_eq!(
        notices.len(),
        1,
        "said once, not for every slope: {notices:?}"
    );
}

#[test]
fn an_incline_set_by_hand_stays_until_follow_hills() {
    let mut rig = running();
    rig.ui(UiIntent::RequestIncline(20));
    rig.advance(secs(20));
    assert_eq!(deck(&rig), 20);
    assert!(map(&rig).held);
    // Over the top: the next slope does not take it back.
    rig.advance(secs(180));
    assert_eq!(deck(&rig), 20);
    rig.ui(UiIntent::FollowHills);
    rig.advance(secs(20));
    assert_eq!(deck(&rig), 0);
    assert!(!map(&rig).held);
}

#[test]
fn pictures_are_asked_for_once_and_only_after_the_user_said_so() {
    let mut rig = running();
    assert!(asked(&rig).is_empty());
    assert!(map(&rig).can_load);
    rig.ui(UiIntent::Map(MapIntent::LoadPictures));
    let ids = asked(&rig);
    assert!(!ids.is_empty());
    rig.advance(secs(1));
    assert_eq!(asked(&rig), ids, "each once");
    for id in ids {
        rig.input(Input::Tile(TileReport {
            id,
            file: Ok("tile.png".into()),
        }));
    }
    let shown = map(&rig);
    assert!(!shown.tiles.is_empty() && !shown.can_load);
    assert!(rig.view().settings.map_pictures);
    rig.ui(UiIntent::SetOption(SettingKey::MapPictures, false));
    assert!(map(&rig).tiles.is_empty());
}

#[test]
fn the_editor_shows_the_route_of_the_selected_workout() {
    let mut rig = with(
        Rig::new(fennecpace_sim::SimConfig::full_control()),
        on_hill(),
    );
    rig.ui(UiIntent::SelectWorkout(0));
    rig.ui(UiIntent::Map(MapIntent::Sized(Place::Editor, SIZE)));
    let view = rig.view().workouts;
    assert!(view.route.visible && !view.route.on_way && !view.route.line.is_empty());
    let row = &view.editor_rows[0];
    assert!(row.hills && !row.over_cap && row.over_text.is_empty());
    assert_eq!(row.hills_text, "-2 to 4");
    let workout = &view.workouts[0];
    assert_eq!(
        (workout.steps, workout.peak_incline, workout.low_incline),
        (1, 40, -20)
    );
    assert!(
        workout.profile.len() > 1,
        "a bar for each stretch of the hills"
    );
    // One outline around them all: only the first bar knows the step's whole weight.
    let total: i32 = workout.profile.iter().map(|b| b.weight).sum();
    assert_eq!(workout.profile[0].step_weight, total);
    assert!(workout.profile[1..].iter().all(|b| b.step_weight == 0));
    // Without a route there is no map.
    rig.ui(UiIntent::NewWorkout);
    assert!(!rig.view().workouts.route.visible);
}

#[test]
fn the_marked_step_is_marked_on_the_map_and_in_the_hills() {
    let cut = |from, to| Step::on_route(hill().cut(from, to).expect("a piece"));
    let blocks = vec![Block::Step(cut(0, 200)), Block::Step(cut(200, 1000))];
    let mut rig = with(
        Rig::new(fennecpace_sim::SimConfig::full_control()),
        Workout {
            blocks,
            ..on_hill()
        },
    );
    rig.ui(UiIntent::SelectWorkout(0));
    rig.ui(UiIntent::Map(MapIntent::Sized(Place::Editor, SIZE)));
    let mut marked = |row| {
        rig.ui(UiIntent::Map(MapIntent::Marked(row)));
        let route = rig.view().workouts.route;
        (route.part, (route.hills_part.x, route.hills_part.y))
    };
    let (first, second) = (marked(Some(0)), marked(Some(1)));
    assert!(!first.0.is_empty() && !second.0.is_empty() && first.0 != second.0);
    let width = SIZE.width;
    assert_eq!(first.1, (0, width / 5));
    assert_eq!(second.1, (width / 5, width));
    for none in [None, Some(2), Some(usize::MAX)] {
        assert!(marked(none).0.is_empty(), "{none:?}");
    }
}

#[test]
fn whole_route_and_back() {
    let mut rig = running();
    let near = map(&rig);
    rig.ui(UiIntent::Map(MapIntent::ToggleWhole));
    let whole = map(&rig);
    assert!(whole.whole && whole.line != near.line);
    rig.ui(UiIntent::Map(MapIntent::ToggleWhole));
    assert!(!map(&rig).whole);
}

#[test]
fn a_route_cut_into_steps_is_run_as_one() {
    let cut = |from, to| Step::on_route(hill().cut(from, to).expect("a piece"));
    let mut rig = running_on(Workout {
        blocks: vec![Block::Step(cut(0, 200)), Block::Step(cut(200, 1000))],
        ..on_hill()
    });
    let mut last = map(&rig);
    assert_eq!(rig.view().run.workout.step_index, 0);
    assert!(last.here_m < 200);
    // Over the border, a second (3 m) at a time.
    for _ in 0..40 {
        rig.advance(secs(1));
        let now = map(&rig);
        assert_eq!((now.length_m, &now.hills), (1000, &last.hills));
        assert!((0..=6).contains(&(now.here_m - last.here_m)), "{now:?}");
        last = now;
    }
    assert_eq!(rig.view().run.workout.step_index, 1);
    assert!(last.here_m > 200);
}
