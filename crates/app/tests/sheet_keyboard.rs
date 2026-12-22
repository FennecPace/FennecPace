//! The keyboard stays inside an open sheet (`SheetOverlay`): Tab and Shift+Tab go round its own
//! controls and never press what lies behind, and Escape answers like its Cancel. The window
//! alone, without a model.
//!
//! The Slint testing platform allows one event loop per process: one test in this file.

#![expect(
    clippy::expect_used,
    reason = "test code: a failed expectation is a failed test"
)]

use std::cell::RefCell;
use std::rc::Rc;

use fennecpace::ui::{AppWindow, Nav, Page, Run, RunMode, YourData};
use i_slint_backend_testing::ElementHandle;
use slint::platform::{Key, WindowEvent};
use slint::{ComponentHandle as _, LogicalSize};

fn key(w: &AppWindow, key: Key) {
    let text = slint::SharedString::from(char::from(key));
    w.window()
        .dispatch_event(WindowEvent::KeyPressed { text: text.clone() });
    w.window().dispatch_event(WindowEvent::KeyReleased { text });
}

#[test]
fn tab_stays_in_the_sheet_and_escape_leaves_it() {
    i_slint_backend_testing::init_no_event_loop();
    let w = AppWindow::new().expect("window");
    w.window().set_size(LogicalSize::new(1024.0, 768.0));
    w.show().expect("shown");
    w.global::<Run>().set_mode(RunMode::None);
    w.global::<Nav>().set_page(Page::Settings);
    let data = w.global::<YourData>();
    let exports = Rc::new(RefCell::new(0));
    let count = Rc::clone(&exports);
    data.on_export_data(move || *count.borrow_mut() += 1);
    // The sheet has two buttons, Cancel and Export, and one silent stop at each end. Both close
    // it, so Enter after n steps says where the focus was: "export", "cancel", or "none" when
    // the sheet still stands.
    // Slint makes and drops the sheet when the window is next looked at: `shown` looks.
    let shown = |open: bool| {
        data.set_export_open(open);
        slint::platform::update_timers_and_animations();
        let found = ElementHandle::find_by_accessible_label(&w, "Export your data?")
            .next()
            .is_some();
        assert_eq!(found, open);
    };
    let land = |step: Key, times: usize| {
        *exports.borrow_mut() = 0;
        shown(true);
        for _ in 0..times {
            key(&w, step);
        }
        key(&w, Key::Return);
        let what = match (data.get_export_open(), *exports.borrow()) {
            (true, _) => "none",
            (false, 0) => "cancel",
            (false, _) => "export",
        };
        assert_eq!(w.global::<Nav>().get_page(), Page::Settings);
        shown(false);
        what
    };
    let forward: Vec<_> = (0..8).map(|n| land(Key::Tab, n)).collect();
    assert_eq!(
        forward,
        [
            "none", "cancel", "export", "none", "cancel", "export", "none", "cancel"
        ]
    );
    let back: Vec<_> = (0..5).map(|n| land(Key::Backtab, n)).collect();
    assert_eq!(back, ["none", "none", "export", "cancel", "none"]);

    shown(true);
    key(&w, Key::Escape);
    assert!(!data.get_export_open(), "Escape is Cancel");
}
