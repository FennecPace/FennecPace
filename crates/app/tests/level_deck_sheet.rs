//! The reconnect sheet in its "belt stopped" form, outside a run: after a Stop held while the
//! connection was lost, it offers to set the deck level. On a phone and on a desktop it lies
//! inside the window with both its buttons, says where the deck is and what would be sent,
//! and each button gives its own answer once. Nothing of the run screen is up, so there is
//! no Stop it could cover. Headless with the software renderer; with `FENNECPACE_RENDER_DIR`
//! set it also writes a PNG of every state and size there, to look at.
//!
//! One test: one platform per process.

#![expect(
    clippy::expect_used,
    reason = "test code: a failed expectation is a failed test"
)]

mod support;

use std::cell::Cell;
use std::rc::Rc;

use fennecpace::ui::{AppWindow, Notices, PendingWrite, ReconnectConfirm, TargetKind};
use i_slint_backend_testing::{AccessibleRole, ElementHandle};
use slint::platform::software_renderer::{MinimalSoftwareWindow, RepaintBufferType};
use slint::{ComponentHandle, LogicalSize, ModelRc, VecModel};
use support::render::{Headless, draw, settle};
use support::{all, one};

/// A phone held upright and a desktop window.
const SIZES: [(u32, u32); 2] = [(360, 780), (1545, 1100)];
const LEVEL: &str = "Level the deck";
const LEAVE: &str = "Leave the deck as it is";

/// The sheet for a deck at `incline` (0.1 %), or one the treadmill has not reported.
fn sheet(incline: Option<i32>) -> ReconnectConfirm {
    let from = incline.unwrap_or(0);
    ReconnectConfirm {
        visible: true,
        stopped: true,
        deck_known: incline.is_some(),
        belt_incline: from,
        writes: ModelRc::new(VecModel::from(vec![PendingWrite {
            target: TargetKind::Incline,
            from,
            to: 0,
        }])),
        ..ReconnectConfirm::default()
    }
}

#[test]
fn the_belt_stopped_sheet_fits_and_each_button_answers_once() {
    let out = std::env::var_os("FENNECPACE_RENDER_DIR").map(std::path::PathBuf::from);
    if let Some(out) = &out {
        std::fs::create_dir_all(out).expect("folder");
    }
    let window = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
    slint::platform::set_platform(Box::new(Headless(Rc::clone(&window)))).expect("platform");
    let app = AppWindow::new().expect("window");
    app.show().expect("shown");
    let notices = app.global::<Notices>();
    let (sent, kept) = (Rc::new(Cell::new(0)), Rc::new(Cell::new(0)));
    notices.on_send_and_resume({
        let sent = Rc::clone(&sent);
        move || sent.set(sent.get() + 1)
    });
    notices.on_keep_belt_as_is({
        let kept = Rc::clone(&kept);
        move || kept.set(kept.get() + 1)
    });

    for (width, height) in SIZES {
        window.set_size(slint::PhysicalSize::new(width, height));
        app.window()
            .set_size(LogicalSize::new(width as f32, height as f32));
        // Without the offer there is no such sheet.
        notices.set_reconnect(ReconnectConfirm::default());
        settle();
        assert!(all(&app, LEVEL, AccessibleRole::Button).is_empty());

        for (name, incline, text, line) in [
            (
                "deck-6",
                Some(60),
                "The belt was stopped. The deck is still at 6 %.",
                "incline 6 → 0 %",
            ),
            (
                "deck-unknown",
                None,
                "The belt was stopped. The deck was not set level.",
                "incline to 0 %",
            ),
        ] {
            notices.set_reconnect(sheet(incline));
            settle();
            let frame = one(&app, "Reconnected", AccessibleRole::Groupbox);
            assert_eq!(
                frame.accessible_description().as_deref(),
                Some(text),
                "{name}"
            );
            // What would be sent is on the sheet, once.
            assert_eq!(
                ElementHandle::find_by_accessible_label(&app, line).count(),
                1,
                "{width}x{height} {name}: {line:?}"
            );
            let level = one(&app, LEVEL, AccessibleRole::Button);
            let leave = one(&app, LEAVE, AccessibleRole::Button);
            // The sheet and its buttons lie inside the window, the buttons inside the sheet.
            let (left, top) = (frame.absolute_position().x, frame.absolute_position().y);
            let (right, bottom) = (left + frame.size().width, top + frame.size().height);
            assert!(
                left >= 0.0 && top >= 0.0 && right <= width as f32 && bottom <= height as f32,
                "{width}x{height} {name}: the sheet is at {left},{top} to {right},{bottom}"
            );
            for button in [&level, &leave] {
                let y = button.absolute_position().y;
                assert!(
                    y >= top && y + button.size().height <= bottom,
                    "{width}x{height} {name}: a button leaves the sheet"
                );
            }
            // The belt stands and no run is open: no Stop is on screen to be covered.
            assert!(all(&app, "Stop", AccessibleRole::Button).is_empty());
            if let Some(out) = &out {
                draw(
                    &window,
                    &out.join(format!("level-deck-{width}x{height}-{name}.png")),
                    (width, height),
                );
            }
        }

        let before = (sent.get(), kept.get());
        one(&app, LEVEL, AccessibleRole::Button).invoke_accessible_default_action();
        settle();
        assert_eq!((sent.get(), kept.get()), (before.0 + 1, before.1));
        one(&app, LEAVE, AccessibleRole::Button).invoke_accessible_default_action();
        settle();
        assert_eq!((sent.get(), kept.get()), (before.0 + 1, before.1 + 1));
    }
}
