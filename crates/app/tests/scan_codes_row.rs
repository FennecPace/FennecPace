//! "Scan codes" on the Data tab's receive row and in the receive sheet (feature
//! `phone-transfer`): shown only where the device has the app's own scanner, under "Receive"
//! in the same column and width, inside the window on a phone and on a desktop; without a
//! scanner the row has "Receive" alone and no dead control. A tap asks the host to scan.
//! Headless with the software renderer.
//!
//! One test: one platform per process.

#![expect(
    clippy::expect_used,
    reason = "test code: a failed expectation is a failed test"
)]

use std::cell::Cell;
use std::rc::Rc;

use fennecpace::ui::{AppWindow, Nav, Page, PhoneTransfer, Settings, Theme, TransferReceive};
use i_slint_backend_testing::{AccessibleRole, ElementHandle};
use slint::platform::software_renderer::{MinimalSoftwareWindow, RepaintBufferType};
use slint::platform::{Platform, WindowAdapter};
use slint::{ComponentHandle, LogicalSize};

/// A phone held upright and a desktop window.
const SIZES: [(u32, u32, bool); 2] = [(360, 780, true), (1545, 1100, false)];

struct Headless(Rc<MinimalSoftwareWindow>);

impl Platform for Headless {
    fn create_window_adapter(&self) -> Result<Rc<dyn WindowAdapter>, slint::PlatformError> {
        Ok(Rc::clone(&self.0) as Rc<dyn WindowAdapter>)
    }
}

fn settle() {
    for _ in 0..3 {
        slint::platform::update_timers_and_animations();
    }
}

fn buttons(app: &AppWindow, label: &str) -> Vec<ElementHandle> {
    ElementHandle::find_by_accessible_label(app, label)
        .filter(|e| e.accessible_role() == Some(AccessibleRole::Button))
        .collect()
}

fn one(app: &AppWindow, label: &str) -> ElementHandle {
    let mut found = buttons(app, label);
    assert_eq!(found.len(), 1, "{label:?}: {} found", found.len());
    found.remove(0)
}

#[test]
fn scan_codes_is_shown_only_where_the_device_scans_and_lines_up_with_receive() {
    let window = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
    slint::platform::set_platform(Box::new(Headless(Rc::clone(&window)))).expect("platform");
    let app = AppWindow::new().expect("window");
    app.show().expect("shown");
    app.global::<Nav>().set_page(Page::Settings);
    app.global::<Settings>().set_page_tab(4);
    let transfer = app.global::<PhoneTransfer>();
    transfer.set_send_offered(true);
    transfer.set_receive_offered(true);
    let asked = Rc::new(Cell::new(0));
    let counter = Rc::clone(&asked);
    transfer.on_scan_codes(move || counter.set(counter.get() + 1));

    for (width, height, phone) in SIZES {
        app.global::<Theme>().set_compact(phone);
        window.set_size(slint::PhysicalSize::new(width, height));
        app.window()
            .set_size(LogicalSize::new(width as f32, height as f32));

        // No scanner (a desktop, a phone without a camera): "Receive" alone.
        transfer.set_scan_offered(false);
        settle();
        let receive = one(&app, "Receive");
        let alone = (receive.absolute_position(), receive.size());
        assert!(
            buttons(&app, "Scan codes").is_empty(),
            "{width}x{height}: no scan button without a scanner"
        );

        // A scanner: "Scan codes" under "Receive", the same width and column, in the window.
        transfer.set_scan_offered(true);
        settle();
        let receive = one(&app, "Receive");
        let scan = one(&app, "Scan codes");
        let send = one(&app, "Send");
        let (r, s) = (receive.absolute_position(), scan.absolute_position());
        assert_eq!(receive.size().width, scan.size().width, "{width}x{height}");
        assert_eq!(
            send.size().width,
            scan.size().width,
            "{width}x{height}: one width"
        );
        assert_eq!(r.x, s.x, "{width}x{height}: one column");
        assert!(
            s.y >= r.y + receive.size().height,
            "{width}x{height}: under Receive"
        );
        assert!(
            s.x + scan.size().width <= width as f32 && s.y + scan.size().height <= height as f32,
            "{width}x{height}: inside the window at {s:?}"
        );
        assert_eq!(
            alone.1,
            receive.size(),
            "{width}x{height}: Receive keeps its size"
        );
        assert_eq!(alone.0.x, r.x, "{width}x{height}: Receive keeps its column");

        let before = asked.get();
        scan.invoke_accessible_default_action();
        settle();
        assert_eq!(
            asked.get(),
            before + 1,
            "{width}x{height}: a tap asks to scan"
        );

        // The receive sheet while codes are collected: "Scan codes" beside Cancel, and
        // nowhere without a scanner.
        transfer
            .set_receive_slots(std::rc::Rc::new(slint::VecModel::from(vec![true, false])).into());
        transfer.set_receive_have(1);
        transfer.set_receive_count(2);
        transfer.set_receive(TransferReceive::Open);
        settle();
        let cancel = one(&app, "Cancel");
        let in_sheet: Vec<_> = buttons(&app, "Scan codes")
            .into_iter()
            .filter(|b| (b.absolute_position().y - cancel.absolute_position().y).abs() < 1.0)
            .collect();
        assert_eq!(in_sheet.len(), 1, "{width}x{height}: one beside Cancel");
        let before = asked.get();
        in_sheet[0].invoke_accessible_default_action();
        settle();
        assert_eq!(
            asked.get(),
            before + 1,
            "{width}x{height}: from the sheet too"
        );
        transfer.set_scan_offered(false);
        settle();
        assert!(
            buttons(&app, "Scan codes").is_empty(),
            "{width}x{height}: none in the sheet without a scanner"
        );
        transfer.set_receive(TransferReceive::Closed);
        settle();
    }
}
