//! The map of a route in the window: it says its size, offers to load the map only together with
//! what that means, names the map's makers whenever their pictures are shown, and hands its
//! buttons on. The window alone, without a model.
//!
//! The Slint testing platform allows one event loop per process: one test in this file.

#![expect(
    clippy::expect_used,
    reason = "test code: a failed expectation is a failed test"
)]

mod support;

use std::cell::{Cell, RefCell};
use std::path::Path;
use std::rc::Rc;

use fennecpace::ui::{AppWindow, MapTile, Nav, Page, RouteView, Run, RunMode, RunPhase, Workouts};
use i_slint_backend_testing::{AccessibleRole, ElementHandle};
use slint::{ComponentHandle as _, Image, LogicalPosition, LogicalSize, ModelRc, VecModel};
use support::{click, rect, visible};

const WHY: &str = "From OpenStreetMap, which then sees this area and your IP address.";
const MAKERS: &str = "© OpenStreetMap contributors";
/// Desktop and phone.
const SIZES: [(f32, f32); 2] = [(1440.0, 900.0), (412.0, 892.0)];

fn route(can_load: bool) -> RouteView {
    RouteView {
        visible: true,
        line: "M 10 10 L 100 100".into(),
        length_m: 8400,
        climb_m: 120,
        has_hills: true,
        hills: "M 0 60 L 0 10 L 300 30 L 300 60 Z".into(),
        can_load,
        ..RouteView::default()
    }
}

/// A picture read from a file, as the app reads the map's.
fn tiles() -> ModelRc<MapTile> {
    let file = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../help/images/workout.png");
    let picture = Image::load_from_path(&file).expect("a PNG file is read");
    assert!(picture.size().width > 0);
    ModelRc::new(VecModel::from(vec![MapTile {
        width: 256,
        height: 256,
        picture,
        ..MapTile::default()
    }]))
}

fn texts(w: &AppWindow, text: &str) -> usize {
    ElementHandle::find_by_accessible_label(w, text)
        .filter(|e| e.size().width > 0.0)
        .count()
}

/// Lays the window out (finding an element does) and lets what follows from it come to rest.
fn settle(w: &AppWindow) {
    for _ in 0..3 {
        let _ = texts(w, MAKERS);
        slint::platform::update_timers_and_animations();
    }
}

fn press(w: &AppWindow, button: &str) {
    let found = visible(w, button, AccessibleRole::Button);
    assert_eq!(found.len(), 1, "{button}");
    let (left, top, right, bottom) = rect(&found[0]);
    click(
        w,
        LogicalPosition::new(f32::midpoint(left, right), f32::midpoint(top, bottom)),
    );
    settle(w);
}

#[test]
fn the_map_reports_its_size_and_offers_what_it_should() {
    i_slint_backend_testing::init_no_event_loop();
    let w = AppWindow::new().expect("window");
    w.show().expect("shown");
    let (workouts, run) = (w.global::<Workouts>(), w.global::<Run>());
    let size = Rc::new(Cell::new((0, 0, 0)));
    let pressed = Rc::new(RefCell::new(Vec::new()));
    {
        let size = Rc::clone(&size);
        workouts.on_map_sized(move |w, m, h| size.set((w, m, h)));
    }
    {
        let size = Rc::clone(&size);
        run.on_map_sized(move |w, m, h| size.set((w, m, h)));
    }
    let note = |what: &'static str| {
        let pressed = Rc::clone(&pressed);
        move || pressed.borrow_mut().push(what)
    };
    workouts.on_load_map(note("load"));
    run.on_toggle_whole_route(note("whole"));
    run.on_follow_hills(note("hills"));

    w.global::<Nav>().set_page(Page::Workouts);
    w.global::<Nav>().set_workout_editor(true);
    workouts.set_selected_index(0);
    for (width, height) in SIZES {
        // On a phone the map lies under the profile: high enough to have both on screen.
        w.window()
            .set_size(LogicalSize::new(width, height.max(1100.0)));
        workouts.set_route_tiles(ModelRc::default());
        workouts.set_route(route(true));
        settle(&w);
        let (map_w, map_h, hills_h) = size.replace((0, 0, 0));
        assert!(
            map_w > 250 && map_h > 100 && hills_h > 30,
            "{width}: {map_w} {map_h} {hills_h}"
        );
        assert_eq!(texts(&w, WHY), 1, "{width}: what loading means");
        assert_eq!(texts(&w, MAKERS), 0, "{width}: no picture of theirs");
        press(&w, "Load map");
        assert_eq!(pressed.take(), ["load"]);

        workouts.set_route(route(false));
        workouts.set_route_tiles(tiles());
        settle(&w);
        assert_eq!(texts(&w, MAKERS), 1, "{width}");
        assert!(visible(&w, "Load map", AccessibleRole::Button).is_empty());
        assert!(
            size.get().1 > map_h,
            "{width}: the map has the offer's room"
        );
    }

    // The run: no offer without its explanation, and the two buttons on the map.
    run.set_mode(RunMode::Workout);
    run.set_phase(RunPhase::Running);
    for (width, height) in SIZES {
        w.window().set_size(LogicalSize::new(width, height));
        run.set_route_tiles(tiles());
        run.set_route(RouteView {
            on_way: true,
            held: true,
            ..route(false)
        });
        settle(&w);
        assert_eq!(texts(&w, MAKERS), 1, "{width}: run");
        let makers = ElementHandle::find_by_accessible_label(&w, MAKERS)
            .next()
            .expect("the makers' names");
        let button = visible(&w, "Whole route", AccessibleRole::Button);
        assert!(
            rect(&button[0]).3 <= rect(&makers).1,
            "{width}: the button leaves the makers' names free"
        );
        press(&w, "Whole route");
        press(&w, "Follow hills");
        assert_eq!(pressed.take(), ["whole", "hills"], "{width}");
        run.set_route_tiles(ModelRc::default());
        run.set_route(route(true));
        settle(&w);
        assert_eq!(
            visible(&w, "Load map", AccessibleRole::Button).len(),
            texts(&w, WHY),
            "{width}: the offer and what it means, or neither"
        );
        assert!(visible(&w, "Follow hills", AccessibleRole::Button).is_empty());
        // The steps come back with a step that has no route.
        run.set_route(RouteView::default());
        settle(&w);
        assert_eq!(texts(&w, "Workout steps"), 1, "{width}");
    }

    // A short phone has no room for the button beside the makers' names: the names stay.
    w.window().set_size(LogicalSize::new(360.0, 640.0));
    run.set_route_tiles(tiles());
    run.set_route(RouteView {
        on_way: true,
        ..route(false)
    });
    settle(&w);
    assert_eq!(texts(&w, MAKERS), 1);
    assert!(visible(&w, "Whole route", AccessibleRole::Button).is_empty());
}
