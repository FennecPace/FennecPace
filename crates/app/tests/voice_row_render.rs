//! Draws the Settings Sound tab with the Voice row in each of its states, headless with the
//! software renderer, at a phone width and two desktop widths, and writes PNG files into
//! `FENNECPACE_RENDER_DIR` (default: the system's temporary folder), to look at whether a
//! voice's name or a button is cut. Nothing is asserted: run with `--ignored`.

#![expect(
    clippy::expect_used,
    reason = "test code: a failed expectation is a failed test"
)]

mod support;

use std::rc::Rc;

use fennecpace::ui::{AppWindow, Nav, Page, Settings};
use slint::platform::software_renderer::{MinimalSoftwareWindow, RepaintBufferType};
use slint::{ComponentHandle, LogicalSize, ModelRc, SharedString, VecModel};
use support::render::{Headless, draw};

const SIZES: [(u32, u32); 3] = [(360, 1500), (1545, 1100), (2560, 1100)];

/// Name, voice index, line, button.
const STATES: [(&str, i32, &str, &str); 8] = [
    ("kathleen", 0, "Built in", ""),
    (
        "joe-not-downloaded",
        4,
        "Not downloaded yet (63 MB). Until then: Kathleen",
        "Download",
    ),
    (
        "linda-downloading",
        1,
        "Downloading… 42%. Until then: Kathleen",
        "Cancel",
    ),
    ("joe-downloaded", 4, "Downloaded", "Remove"),
    ("system", 9, "The device's own speech", ""),
    (
        "linda-damaged",
        1,
        "The download was damaged; nothing was kept. Until then: System voice",
        "Download",
    ),
    // Android: Kathleen is downloaded there too.
    (
        "kathleen-not-downloaded",
        0,
        "Not downloaded yet (63 MB). Until then: System voice",
        "Download",
    ),
    ("kathleen-downloaded", 0, "Downloaded", "Remove"),
];

#[test]
#[ignore = "writes images to look at; run with --ignored"]
fn the_voice_row_in_every_state() {
    let out = std::env::var_os("FENNECPACE_RENDER_DIR")
        .map_or_else(std::env::temp_dir, std::path::PathBuf::from);
    std::fs::create_dir_all(&out).expect("folder");
    let window = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
    slint::platform::set_platform(Box::new(Headless(Rc::clone(&window)))).expect("platform");
    let app = AppWindow::new().expect("window");
    app.show().expect("shown");
    app.global::<Nav>().set_page(Page::Settings);
    let settings = app.global::<Settings>();
    settings.set_page_tab(1);
    settings.set_voice_cues(true);
    settings.set_voice_available(true);
    settings.set_voices_shown(true);
    settings.set_voice_test_enabled(true);
    let names: Vec<SharedString> = fennecpace::model::voices::VoiceChoice::ALL
        .into_iter()
        .map(|v| SharedString::from(v.label()))
        .collect();
    settings.set_voice_options(ModelRc::new(VecModel::from(names)));
    let groups: Vec<SharedString> = fennecpace::model::voices::VoiceChoice::ALL
        .into_iter()
        .map(|v| SharedString::from(v.group().label()))
        .collect();
    settings.set_voice_groups(ModelRc::new(VecModel::from(groups)));
    for (width, height) in SIZES {
        window.set_size(slint::PhysicalSize::new(width, height));
        app.window()
            .set_size(LogicalSize::new(width as f32, height as f32));
        for (name, index, status, action) in STATES {
            settings.set_voice_index(index);
            settings.set_voice_status(status.into());
            settings.set_voice_action(action.into());
            let path = out.join(format!("voice-row-{width}-{name}.png"));
            draw(&window, &path, (width, height));
        }
    }
}
