//! The safety notice as the window shows it, without the model: over the whole app on a phone
//! (360x780, 412x915) and on a desktop (1024x640, 1536x864) it lies inside the window with its
//! buttons in view, the text is not cut (it scrolls inside the sheet where the window is too
//! low, the buttons staying put), the agree button is the touch size on a phone, a click on
//! the page behind reaches nothing, Tab stays on the sheet's buttons and no key reaches the
//! page. The same text opens again from Settings, About, with Close alone. Headless with the
//! software renderer; with `FENNECPACE_RENDER_DIR` set it also writes a PNG of every size.
//!
//! The model's side (what it refuses, the agreement written) is in `model::tests::safety_notice`
//! and `safety_notice_start.rs`. One test: one platform per process.

#![expect(
    clippy::expect_used,
    reason = "test code: a failed expectation is a failed test"
)]

mod support;

use std::cell::Cell;
use std::rc::Rc;

use fennecpace::model::safety_notice;
use fennecpace::ui::{AppWindow, Connection, Nav, Page, SafetyNotice, Settings};
use i_slint_backend_testing::{AccessibleRole, ElementHandle};
use slint::platform::WindowEvent;
use slint::platform::software_renderer::{MinimalSoftwareWindow, RepaintBufferType};
use slint::{ComponentHandle, LogicalPosition, LogicalSize, SharedString};
use support::render::{Headless, draw, settle};
use support::{rect, visible};

/// Phones held upright, a low desktop window and a common desktop.
const SIZES: [(u32, u32, bool); 4] = [
    (360, 780, true),
    (412, 915, true),
    (1024, 640, false),
    (1536, 864, false),
];
/// The least touch target on a phone, px.
const TOUCH: f32 = 44.0;

fn one(app: &AppWindow, label: &str, role: AccessibleRole) -> ElementHandle {
    let mut found = visible(app, label, role);
    assert_eq!(found.len(), 1, "{role:?} {label:?}");
    found.remove(0)
}

fn click(app: &AppWindow, at: LogicalPosition) {
    support::click(app, at);
    settle();
}

fn key(app: &AppWindow, text: impl Into<SharedString>) {
    let text = text.into();
    let w = app.window();
    w.dispatch_event(WindowEvent::KeyPressed { text: text.clone() });
    w.dispatch_event(WindowEvent::KeyReleased { text });
    settle();
}

/// The sheet's frame, its buttons and every line of its text lie inside the window; the
/// buttons below the text. Where the whole text fits, every line is in view above the buttons
/// (nothing cut); else the text scrolls in a box above the buttons, which stay in view.
fn check_fits(app: &AppWindow, (width, height): (u32, u32), buttons: &[&str], fits: bool) {
    let name = format!("{width}x{height}");
    let frame = rect(&one(app, safety_notice::TITLE, AccessibleRole::Groupbox));
    let (w, h) = (width as f32, height as f32);
    assert!(
        frame.0 >= 0.0 && frame.1 >= 0.0 && frame.2 <= w && frame.3 <= h,
        "{name}: the sheet is at {frame:?}"
    );
    let mut top_of_buttons = h;
    for label in buttons {
        let b = rect(&one(app, label, AccessibleRole::Button));
        assert!(
            b.0 >= frame.0 && b.2 <= frame.2 && b.1 >= frame.1 && b.3 <= frame.3,
            "{name}: {label:?} at {b:?} leaves the sheet {frame:?}"
        );
        top_of_buttons = top_of_buttons.min(b.1);
    }
    let mut lines = vec![safety_notice::LEAD];
    lines.extend(safety_notice::points(true));
    for line in lines {
        let t = rect(&one(app, line, AccessibleRole::Text));
        assert!(
            t.0 >= frame.0 && t.2 <= frame.2,
            "{name}: {line:?} is wider than the sheet"
        );
        if fits {
            assert!(
                t.1 >= frame.1 && t.3 <= top_of_buttons,
                "{name}: {line:?} at {t:?} is cut (buttons at {top_of_buttons})"
            );
        }
    }
}

#[test]
fn the_notice_fits_covers_the_pages_and_keeps_the_keyboard() {
    let out = std::env::var_os("FENNECPACE_RENDER_DIR").map(std::path::PathBuf::from);
    if let Some(out) = &out {
        std::fs::create_dir_all(out).expect("folder");
    }
    let window = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
    slint::platform::set_platform(Box::new(Headless(Rc::clone(&window)))).expect("platform");
    let app = AppWindow::new().expect("window");
    app.show().expect("shown");
    let notice = app.global::<SafetyNotice>();
    let (agreed, quit) = (Rc::new(Cell::new(0)), Rc::new(Cell::new(0)));
    notice.on_agree_clicked({
        let agreed = Rc::clone(&agreed);
        move || agreed.set(agreed.get() + 1)
    });
    notice.on_quit_clicked({
        let quit = Rc::clone(&quit);
        move || quit.set(quit.get() + 1)
    });
    let nav = app.global::<Nav>();
    let scans = Rc::new(Cell::new(0));
    let connection = app.global::<Connection>();
    for hook in [Connection::on_start_scan, Connection::on_stop_scan] {
        let scans = Rc::clone(&scans);
        hook(&connection, move || scans.set(scans.get() + 1));
    }

    for (width, height, phone) in SIZES {
        window.set_size(slint::PhysicalSize::new(width, height));
        app.window()
            .set_size(LogicalSize::new(width as f32, height as f32));
        nav.set_page(Page::Devices);
        notice.set_shown(true);
        settle();
        let size = format!("{width}x{height}");

        // On top, with both buttons, the agree one the touch size on a phone.
        check_fits(
            &app,
            (width, height),
            &[safety_notice::AGREE, safety_notice::QUIT],
            height > 700,
        );
        let agree = one(&app, safety_notice::AGREE, AccessibleRole::Button);
        if phone {
            assert!(
                agree.size().height >= TOUCH,
                "{size}: agree is {} px",
                agree.size().height
            );
            let q = one(&app, safety_notice::QUIT, AccessibleRole::Button);
            assert!(
                q.size().height >= TOUCH,
                "{size}: quit is {} px",
                q.size().height
            );
        }
        if let Some(out) = &out {
            draw(
                &window,
                &out.join(format!("safety-notice-{size}.png")),
                (width, height),
            );
        }

        // A click on the page behind reaches nothing: the navigation entry and the scan
        // button stay as they are under the scrim (where the sheet itself does not lie over
        // them).
        let frame = rect(&one(&app, safety_notice::TITLE, AccessibleRole::Groupbox));
        let mut targets = visible(&app, "Workouts", AccessibleRole::Button);
        targets.extend(visible(&app, "Stop scan", AccessibleRole::Button));
        targets.extend(visible(&app, "Scan", AccessibleRole::Button));
        let mut clicked = 0;
        for e in &targets {
            let (l, t, r, b) = rect(e);
            let at = LogicalPosition::new(f32::midpoint(l, r), f32::midpoint(t, b));
            if at.x >= frame.0 && at.x <= frame.2 && at.y >= frame.1 && at.y <= frame.3 {
                continue;
            }
            click(&app, at);
            clicked += 1;
        }
        assert!(clicked > 0, "{size}: nothing of the page behind to click");
        assert_eq!(
            nav.get_page(),
            Page::Devices,
            "{size}: a click went through"
        );
        assert_eq!(scans.get(), 0, "{size}: a click went through");

        // Keys: Tab moves between the two buttons only; Enter acts on the focused one; a
        // page's keys go nowhere.
        let before = (agreed.get(), quit.get());
        key(&app, "l");
        key(&app, " ");
        key(&app, SharedString::from(slint::platform::Key::Return));
        assert_eq!(
            (agreed.get(), quit.get()),
            before,
            "{size}: a key acted with no button focused"
        );
        key(&app, SharedString::from(slint::platform::Key::Tab));
        key(&app, SharedString::from(slint::platform::Key::Tab));
        key(&app, SharedString::from(slint::platform::Key::Tab));
        // Agree, Quit, Agree: Enter agrees.
        key(&app, SharedString::from(slint::platform::Key::Return));
        assert_eq!(
            (agreed.get(), quit.get()),
            (before.0 + 1, before.1),
            "{size}: Tab left the sheet"
        );
        key(&app, SharedString::from(slint::platform::Key::Tab));
        key(&app, SharedString::from(slint::platform::Key::Return));
        assert_eq!(
            (agreed.get(), quit.get()),
            (before.0 + 1, before.1 + 1),
            "{size}"
        );
        assert_eq!(nav.get_page(), Page::Devices);

        // The pointer on the agree button.
        one(&app, safety_notice::AGREE, AccessibleRole::Button).invoke_accessible_default_action();
        settle();
        assert_eq!(agreed.get(), before.0 + 2);
        // The host takes it away; the page is usable again.
        notice.set_shown(false);
        settle();
        assert!(visible(&app, safety_notice::AGREE, AccessibleRole::Button).is_empty());
        let entry = visible(&app, "Workouts", AccessibleRole::Button);
        let (l, t, r, b) = rect(&entry[0]);
        click(
            &app,
            LogicalPosition::new(f32::midpoint(l, r), f32::midpoint(t, b)),
        );
        assert_eq!(
            nav.get_page(),
            Page::Workouts,
            "{size}: the page works once agreed"
        );

        // Read again from Settings, About: the same text, Close alone.
        nav.set_page(Page::Settings);
        let settings = app.global::<Settings>();
        // Found by the search: in a low window the row is below the visible part of About.
        settings.set_search("safety notice".into());
        settle();
        one(&app, "Show the safety notice", AccessibleRole::Button)
            .invoke_accessible_default_action();
        settle();
        assert!(notice.get_reading());
        check_fits(&app, (width, height), &[safety_notice::CLOSE], height > 700);
        assert!(visible(&app, safety_notice::AGREE, AccessibleRole::Button).is_empty());
        assert!(visible(&app, safety_notice::QUIT, AccessibleRole::Button).is_empty());
        if let Some(out) = &out {
            draw(
                &window,
                &out.join(format!("safety-notice-reading-{size}.png")),
                (width, height),
            );
        }
        one(&app, safety_notice::CLOSE, AccessibleRole::Button).invoke_accessible_default_action();
        settle();
        assert!(!notice.get_reading());
        assert!(visible(&app, safety_notice::TITLE, AccessibleRole::Groupbox).is_empty());
    }
    assert_eq!(quit.get(), SIZES.len() as i32);
}
