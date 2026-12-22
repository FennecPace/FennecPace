//! Draws the Settings Sound tab with the Voice choice open (all voices listed), and About with
//! the Licences sheet open, headless with the software renderer, and writes PNG files into
//! `FENNECPACE_RENDER_DIR` (default: the system's temporary folder), to look at whether a
//! name, its group word, the list or the notice is cut. The list is opened by a click on the
//! choice, as a user does. Nothing is asserted but that the choice is found and the list
//! opens: run with `--ignored`.

#![expect(
    clippy::expect_used,
    clippy::panic,
    reason = "test code: a failed expectation is a failed test"
)]

mod support;

use std::rc::Rc;

use fennecpace::model::voices::VoiceChoice;
use fennecpace::ui::{AppWindow, Nav, Page, Settings};
use i_slint_backend_testing::ElementHandle;
use slint::platform::WindowEvent;
use slint::platform::software_renderer::{MinimalSoftwareWindow, RepaintBufferType};
use slint::{ComponentHandle, LogicalPosition, LogicalSize, ModelRc, SharedString, VecModel};
use support::render::{Headless, draw, settle};

/// A phone held upright, the same phone on its side, and two desktop windows.
const LIST_SIZES: [(u32, u32); 4] = [(360, 780), (780, 360), (1545, 1100), (2560, 1100)];
/// The Licences sheet: the phone and a desktop window.
const SHEET_SIZES: [(u32, u32); 2] = [(360, 780), (1545, 1100)];

fn size(app: &AppWindow, window: &MinimalSoftwareWindow, (width, height): (u32, u32)) {
    window.set_size(slint::PhysicalSize::new(width, height));
    app.window()
        .set_size(LogicalSize::new(width as f32, height as f32));
    slint::platform::update_timers_and_animations();
}

fn click(app: &AppWindow, at: LogicalPosition) {
    support::click(app, at);
    settle();
}

/// The middle of the voice choice, scrolled into the window first.
fn voice_choice(app: &AppWindow, (width, height): (u32, u32)) -> LogicalPosition {
    for _ in 0..60 {
        let found = ElementHandle::find_by_accessible_label(app, "Voice").find(|e| {
            e.accessible_role() == Some(i_slint_backend_testing::AccessibleRole::Combobox)
        });
        if let Some(choice) = found {
            let at = choice.absolute_position();
            let s = choice.size();
            let centre = LogicalPosition::new(at.x + s.width / 2.0, at.y + s.height / 2.0);
            if centre.y > s.height && centre.y < height as f32 - s.height {
                return centre;
            }
        }
        app.window().dispatch_event(WindowEvent::PointerScrolled {
            position: LogicalPosition::new(width as f32 / 2.0, height as f32 * 0.6),
            delta_x: 0.0,
            delta_y: -40.0,
        });
        slint::platform::update_timers_and_animations();
    }
    panic!("the voice choice is not in the {width}x{height} window");
}

/// Closes an open list with Escape-free means: a click far outside it, top left.
fn close_list(app: &AppWindow) {
    click(app, LogicalPosition::new(1.0, 1.0));
}

#[test]
#[ignore = "writes images to look at; run with --ignored"]
fn the_open_voice_list_and_the_licences_sheet() {
    let out = std::env::var_os("FENNECPACE_RENDER_DIR")
        .map_or_else(std::env::temp_dir, std::path::PathBuf::from);
    std::fs::create_dir_all(&out).expect("folder");
    let window = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
    slint::platform::set_platform(Box::new(Headless(Rc::clone(&window)))).expect("platform");
    let app = AppWindow::new().expect("window");
    app.show().expect("shown");
    app.global::<Nav>().set_page(Page::Settings);
    let settings = app.global::<Settings>();
    settings.set_voice_cues(true);
    settings.set_voice_available(true);
    settings.set_voices_shown(true);
    settings.set_voice_test_enabled(true);
    let names: Vec<SharedString> = VoiceChoice::ALL
        .into_iter()
        .map(|v| SharedString::from(v.label()))
        .collect();
    settings.set_voice_options(ModelRc::new(VecModel::from(names)));
    let groups: Vec<SharedString> = VoiceChoice::ALL
        .into_iter()
        .map(|v| SharedString::from(v.group().label()))
        .collect();
    settings.set_voice_groups(ModelRc::new(VecModel::from(groups)));
    settings.set_licences(fennecpace::licences::reflow(fennecpace::licences::EMBEDDED).into());

    for (index, state, status, action) in [
        (
            VoiceChoice::Kristin,
            "kristin",
            "Not downloaded yet (64 MB). Until then: Kathleen",
            "Download",
        ),
        (VoiceChoice::System, "system", "The device's own speech", ""),
    ] {
        settings.set_voice_index(i32::try_from(index.index()).expect("small"));
        settings.set_voice_status(status.into());
        settings.set_voice_action(action.into());
        for wh in LIST_SIZES {
            settings.set_page_tab(1);
            size(&app, &window, wh);
            // Bring the Voice row into view: the page scrolls on short windows.
            let centre = voice_choice(&app, wh);
            click(&app, centre);
            // The pointer off the list, so no row shows as hovered.
            app.window().dispatch_event(WindowEvent::PointerMoved {
                position: LogicalPosition::new(wh.0 as f32 - 2.0, 2.0),
            });
            let listed = VoiceChoice::ALL
                .iter()
                .map(|v| ElementHandle::find_by_accessible_label(&app, v.label()).count())
                .sum::<usize>();
            assert!(listed > 0, "the list did not open at {wh:?}");
            draw(
                &window,
                &out.join(format!("voice-list-{}x{}-{state}.png", wh.0, wh.1)),
                wh,
            );
            close_list(&app);
        }
    }

    settings.set_page_tab(5);
    for wh in SHEET_SIZES {
        size(&app, &window, wh);
        settings.set_licences_open(true);
        draw(
            &window,
            &out.join(format!("licences-sheet-{}x{}.png", wh.0, wh.1)),
            wh,
        );
        settings.set_licences_open(false);
    }
}
