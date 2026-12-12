//! The Licences sheet of Settings, About, with the third-party list the program carries:
//! each of its three parts fits the window with its buttons on a phone and on a desktop, the
//! sheet keeps its size between the parts, the list of hundreds of libraries makes only the
//! rows in view, and the filter field narrows it. Headless with the software renderer; with
//! `FENNECPACE_RENDER_DIR` set it also writes a PNG of every part and size there, to look at.
//!
//! One test: one platform per process.

#![expect(
    clippy::expect_used,
    clippy::panic,
    reason = "test code: a failed expectation is a failed test"
)]

use std::io::Write;
use std::path::Path;
use std::rc::Rc;

use fennecpace::ui::{AppWindow, Nav, Page, Settings};
use i_slint_backend_testing::{AccessibleRole, ElementHandle};
use slint::platform::software_renderer::{
    MinimalSoftwareWindow, PremultipliedRgbaColor, RepaintBufferType,
};
use slint::platform::{Platform, WindowAdapter};
use slint::{ComponentHandle, LogicalSize, Model};

/// A phone held upright and a desktop window.
const SIZES: [(u32, u32); 2] = [(360, 780), (1545, 1100)];
const PARTS: [&str; 3] = ["App", "Voices", "Libraries"];

struct Headless(Rc<MinimalSoftwareWindow>);

impl Platform for Headless {
    fn create_window_adapter(&self) -> Result<Rc<dyn WindowAdapter>, slint::PlatformError> {
        Ok(Rc::clone(&self.0) as Rc<dyn WindowAdapter>)
    }
}

fn crc(bytes: &[u8]) -> u32 {
    let mut c = flate2::Crc::new();
    c.update(bytes);
    c.sum()
}

fn chunk(out: &mut Vec<u8>, kind: &[u8], data: &[u8]) {
    out.extend_from_slice(&u32::try_from(data.len()).expect("small").to_be_bytes());
    let mut body = kind.to_vec();
    body.extend_from_slice(data);
    out.extend_from_slice(&body);
    out.extend_from_slice(&crc(&body).to_be_bytes());
}

fn write_png(path: &Path, width: u32, height: u32, pixels: &[PremultipliedRgbaColor]) {
    let mut raw = Vec::with_capacity(pixels.len() * 3 + height as usize);
    for row in pixels.chunks(width as usize) {
        raw.push(0);
        for p in row {
            raw.extend_from_slice(&[p.red, p.green, p.blue]);
        }
    }
    let mut z = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::default());
    z.write_all(&raw).expect("compress");
    let data = z.finish().expect("compress");
    let mut out = b"\x89PNG\r\n\x1a\n".to_vec();
    let mut head = Vec::new();
    head.extend_from_slice(&width.to_be_bytes());
    head.extend_from_slice(&height.to_be_bytes());
    head.extend_from_slice(&[8, 2, 0, 0, 0]);
    chunk(&mut out, b"IHDR", &head);
    chunk(&mut out, b"IDAT", &data);
    chunk(&mut out, b"IEND", &[]);
    std::fs::write(path, out).expect("write png");
}

fn settle() {
    for _ in 0..3 {
        slint::platform::update_timers_and_animations();
    }
}

fn draw(window: &MinimalSoftwareWindow, path: &Path, (width, height): (u32, u32)) {
    settle();
    let mut pixels = vec![PremultipliedRgbaColor::default(); (width * height) as usize];
    window.request_redraw();
    window.draw_if_needed(|renderer| {
        renderer.render(&mut pixels, width as usize);
    });
    write_png(path, width, height, &pixels);
    println!("{}", path.display());
}

fn one(app: &AppWindow, label: &str, role: AccessibleRole) -> ElementHandle {
    let mut found = ElementHandle::find_by_accessible_label(app, label)
        .filter(|e| e.accessible_role() == Some(role));
    let first = found
        .next()
        .unwrap_or_else(|| panic!("no {role:?} {label:?}"));
    assert!(found.next().is_none(), "more than one {role:?} {label:?}");
    first
}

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
    }
}
