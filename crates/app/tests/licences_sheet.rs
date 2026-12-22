//! The Licences sheet of Settings, About, with the third-party list the program carries:
//! each of its three parts fits the window with its buttons on a phone and on a desktop, the
//! sheet keeps its size between the parts, the list of hundreds of libraries makes only the
//! rows in view, and the filter field narrows it. The privacy policy's sheet beside it fits too. Headless with the software renderer; with
//! `FENNECPACE_RENDER_DIR` set it also writes a PNG of every part and size there, to look at.
//!
//! One test: one platform per process.

#![expect(
    clippy::expect_used,
    reason = "test code: a failed expectation is a failed test"
)]

mod support;

use std::rc::Rc;

use fennecpace::ui::{AppWindow, Nav, Page, Settings};
use i_slint_backend_testing::{AccessibleRole, ElementHandle};
use slint::platform::software_renderer::{MinimalSoftwareWindow, RepaintBufferType};
use slint::{ComponentHandle, LogicalSize, Model};
use support::one;
use support::render::{Headless, draw, settle};

/// A phone held upright and a desktop window.
const SIZES: [(u32, u32); 2] = [(360, 780), (1545, 1100)];
const PARTS: [&str; 3] = ["App", "Voices", "Libraries"];

/// Top and bottom of the sheet: its title's top and the Close button's bottom.
fn extent(app: &AppWindow) -> (f32, f32) {
    let title = one(app, "Licences", AccessibleRole::Groupbox);
    let close = one(app, "Close", AccessibleRole::Button);
    let top = title.absolute_position().y;
    (top, close.absolute_position().y + close.size().height)
}

fn list_lines(app: &AppWindow) -> usize {
    let list = one(app, "Libraries", AccessibleRole::List);
    let (top, bottom) = (
        list.absolute_position().y,
        list.absolute_position().y + list.size().height,
    );
    ElementHandle::query_descendants(&list)
        .match_accessible_role(AccessibleRole::ListItem)
        .find_all()
        .into_iter()
        .filter(|e| {
            let y = e.absolute_position().y;
            // Rows made for the view; the list may keep one or two beyond its edges.
            y + e.size().height > top - 200.0 && y < bottom + 200.0
        })
        .count()
}

#[test]
fn every_part_fits_and_the_list_is_lazy_and_filters() {
    let out = std::env::var_os("FENNECPACE_RENDER_DIR").map(std::path::PathBuf::from);
    if let Some(out) = &out {
        std::fs::create_dir_all(out).expect("folder");
    }
    let window = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
    slint::platform::set_platform(Box::new(Headless(Rc::clone(&window)))).expect("platform");
    let app = AppWindow::new().expect("window");
    app.show().expect("shown");
    app.global::<Nav>().set_page(Page::Settings);
    let settings = app.global::<Settings>();
    settings.set_licences(fennecpace::licences::reflow(fennecpace::licences::EMBEDDED).into());
    fennecpace::third_party::show(&app);
    fennecpace::privacy::show(&app);
    let total = settings.get_licence_rows().row_count();
    assert!(total > 100, "only {total} libraries");
    settings.set_page_tab(5);

    for (width, height) in SIZES {
        window.set_size(slint::PhysicalSize::new(width, height));
        app.window()
            .set_size(LogicalSize::new(width as f32, height as f32));
        settings.set_licences_open(true);
        settle();
        let mut sheet = None;
        for part in PARTS {
            one(&app, part, AccessibleRole::RadioButton).invoke_accessible_default_action();
            settle();
            let (top, bottom) = extent(&app);
            assert!(
                top >= 0.0 && bottom <= height as f32,
                "{width}x{height} {part}: the sheet runs from {top} to {bottom}"
            );
            // The same size in every part.
            match sheet {
                None => sheet = Some((top, bottom)),
                Some(first) => assert_eq!(first, (top, bottom), "{width}x{height} {part}"),
            }
            if let Some(out) = &out {
                let name = part.to_lowercase();
                draw(
                    &window,
                    &out.join(format!("licences-{width}x{height}-{name}.png")),
                    (width, height),
                );
            }
        }

        // The Libraries part is open: only the rows in view are made.
        let made = list_lines(&app);
        assert!(made > 3, "{width}x{height}: {made} rows made");
        assert!(
            made < 80 && made < total,
            "{width}x{height}: {made} of {total} rows made"
        );

        // Filtering by a licence lists its libraries only; by nonsense, none.
        let field = one(&app, "Filter libraries", AccessibleRole::TextInput);
        field.set_accessible_value("apache");
        settle();
        let rows = settings.get_licence_rows();
        assert!(rows.row_count() > 0 && rows.row_count() < total);
        assert!(rows.iter().all(|r| r.detail.contains("Apache")), "apache");
        if let Some(out) = &out {
            draw(
                &window,
                &out.join(format!("licences-{width}x{height}-filtered.png")),
                (width, height),
            );
        }
        field.set_accessible_value("xyzzy");
        settle();
        assert_eq!(settings.get_licence_rows().row_count(), 0);
        if let Some(out) = &out {
            draw(
                &window,
                &out.join(format!("licences-{width}x{height}-no-match.png")),
                (width, height),
            );
        }
        field.set_accessible_value("");
        settle();
        assert_eq!(settings.get_licence_rows().row_count(), total);

        // Back to the first part for the next size, and closed.
        one(&app, PARTS[0], AccessibleRole::RadioButton).invoke_accessible_default_action();
        one(&app, "Close", AccessibleRole::Button).invoke_accessible_default_action();
        settle();
        assert!(!settings.get_licences_open());

        // The privacy policy, from its row in About: the whole text, and Close in the window.
        settings.set_search("privacy".into());
        settle();
        one(&app, "Show the privacy policy", AccessibleRole::Button)
            .invoke_accessible_default_action();
        settle();
        assert!(settings.get_privacy_open());
        let policy = settings.get_privacy();
        assert!(policy.contains("no account, no ads") && policy.contains("fennecpace@gmail.com"));
        let close = one(&app, "Close", AccessibleRole::Button);
        assert!(close.absolute_position().y + close.size().height <= height as f32);
        if let Some(out) = &out {
            draw(
                &window,
                &out.join(format!("privacy-{width}x{height}.png")),
                (width, height),
            );
        }
        close.invoke_accessible_default_action();
        settings.set_search("".into());
        settle();
        assert!(!settings.get_privacy_open());
    }
}
