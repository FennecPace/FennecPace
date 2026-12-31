//! The Sync sheet and its row in Settings, on the window alone, without a model (what the sheet
//! asks for is recorded). The sheet has one place and size on every page and whatever it has to
//! say; what the user typed survives an error, the wait and a change of the way to connect; the
//! password can be shown and hidden; Escape and the phone's Back leave one thing at a time and
//! never the recovery code; the row keeps its height whatever its note says.
//!
//! The Slint testing platform allows one event loop per process: one test in this file.

#![expect(
    clippy::expect_used,
    reason = "test code: a failed expectation is a failed test"
)]

mod support;

use std::cell::RefCell;
use std::rc::Rc;

use fennecpace::ui::{
    AppWindow, DataSync, Nav, Page, Run, RunMode, Settings, SyncError, SyncGroup, SyncPage, SyncRow,
};
use i_slint_backend_testing::{AccessibleRole, ElementHandle};
use slint::platform::{Key, PointerEventButton, WindowEvent};
use slint::{ComponentHandle as _, LogicalSize, ModelRc, SharedString, VecModel};
use support::{all, one, rect};

/// A desktop, a small phone and a short one, where the sheet is as high as the window allows.
const SIZES: [(f32, f32); 3] = [(1536.0, 1000.0), (360.0, 900.0), (360.0, 640.0)];
/// Every page with the title of the sheet on it.
const PAGES: [(SyncPage, &str); 6] = [
    (SyncPage::Connect, "Sync"),
    (SyncPage::Recovery, "Your recovery code"),
    (SyncPage::Overview, "Sync"),
    (SyncPage::AddDevice, "Add a device"),
    (SyncPage::Devices, "Devices"),
    (SyncPage::Trash, "Recently deleted"),
];
/// The longest problem there is.
const LONG: &str = "The server has another certificate than the one this device knows. Nothing \
                    was sent. If you set the server up anew, connect the device again.";
/// The settings tab with the row.
const DATA: i32 = 4;

type Asked = Rc<RefCell<Vec<String>>>;

/// Lets the window make and drop what its properties say, and its handlers run.
fn settle(w: &AppWindow) {
    for _ in 0..3 {
        slint::platform::update_timers_and_animations();
        let _ = ElementHandle::find_by_accessible_label(w, "Sync").count();
    }
}

fn texts(of: &[&str]) -> ModelRc<SharedString> {
    ModelRc::new(VecModel::from(
        of.iter()
            .map(|t| SharedString::from(*t))
            .collect::<Vec<_>>(),
    ))
}

fn rows(n: usize) -> ModelRc<SyncRow> {
    ModelRc::new(VecModel::from(
        (1..=n)
            .map(|i| SyncRow {
                starts: SyncGroup::None,
                title: format!("Row {i}").into(),
                note: "Android, last here Wed 30 Dec 2026, 09:12".into(),
            })
            .collect::<Vec<_>>(),
    ))
}

fn resize(w: &AppWindow, (width, height): (f32, f32)) {
    w.window().set_size(LogicalSize::new(width, height));
    settle(w);
}

fn show(w: &AppWindow, page: SyncPage) {
    w.global::<DataSync>().set_page(page);
    settle(w);
}

fn press(w: &AppWindow, label: &str) {
    one(w, label, AccessibleRole::Button).invoke_accessible_default_action();
    settle(w);
}

fn choose(w: &AppWindow, way: &str) {
    one(w, way, AccessibleRole::RadioButton).invoke_accessible_default_action();
    settle(w);
}

fn field(w: &AppWindow, label: &str) -> ElementHandle {
    one(w, label, AccessibleRole::TextInput)
}

fn type_into(w: &AppWindow, label: &str, text: &str) {
    field(w, label).set_accessible_value(text);
    settle(w);
}

fn typed(w: &AppWindow, label: &str) -> String {
    field(w, label)
        .accessible_value()
        .map_or_else(String::new, String::from)
}

fn key(w: &AppWindow, key: Key) {
    let text = SharedString::from(char::from(key));
    w.window()
        .dispatch_event(WindowEvent::KeyPressed { text: text.clone() });
    w.window().dispatch_event(WindowEvent::KeyReleased { text });
    settle(w);
}

fn fail(w: &AppWindow, field: SyncError, text: &str) {
    let sync = w.global::<DataSync>();
    sync.set_error(field);
    sync.set_error_text(text.into());
    settle(w);
}

/// Writes down what the sheet asks for.
fn record(w: &AppWindow) -> Asked {
    let asked = Asked::default();
    let sync = w.global::<DataSync>();
    let log = |what: &'static str| {
        let asked = Rc::clone(&asked);
        move || asked.borrow_mut().push(what.to_owned())
    };
    sync.on_open(log("open"));
    sync.on_close(log("close"));
    sync.on_back(log("back"));
    sync.on_now(log("now"));
    let log = Rc::clone(&asked);
    sync.on_answer(move |yes, _| log.borrow_mut().push(format!("answer {yes}")));
    let log = Rc::clone(&asked);
    sync.on_answer_confirm(move |yes| log.borrow_mut().push(format!("confirm {yes}")));
    let log = Rc::clone(&asked);
    sync.on_connect(move |way, address, code, link, name, password, digits| {
        log.borrow_mut().push(format!(
            "{way:?} [{address}] [{code}] [{link}] [{name}] [{password}] [{digits}]"
        ));
    });
    asked
}

#[test]
fn the_sync_sheet_stands_still_and_keeps_what_was_typed() {
    i_slint_backend_testing::init_no_event_loop();
    let w = AppWindow::new().expect("window");
    w.show().expect("shown");
    w.global::<Run>().set_mode(RunMode::None);
    w.global::<Nav>().set_page(Page::Settings);
    w.global::<Settings>().set_page_tab(DATA);
    let sync = w.global::<DataSync>();
    sync.set_offered(true);
    sync.set_can_open(true);
    sync.set_signed_in(true);
    sync.set_account("alex".into());
    sync.set_server("https://sync.example".into());
    sync.set_recovery("ABCDEFGHJKLMNPQRSTUVWXYZ2".into());
    let asked = record(&w);

    the_row_keeps_its_height(&w, &asked);
    every_page_has_one_place(&w);
    nothing_moves_on_the_connect_page(&w);
    typed_text_stays(&w, &asked);
    an_invite_fills_the_fields(&w);
    a_raised_limit_waits_for_the_treadmill(&w, &asked);
    back_and_escape_leave_one_thing(&w, &asked);
    the_button_outside_syncs_or_opens_the_sheet(&w, &asked);
}

fn the_row_keeps_its_height(w: &AppWindow, asked: &Asked) {
    let sync = w.global::<DataSync>();
    for size in [SIZES[0], SIZES[1]] {
        resize(w, size);
        let mut places = Vec::new();
        for (connected, note) in [
            (false, "Keep workouts, settings and runs the same."),
            (true, "Syncing…"),
            (true, "Last synced today, 09:41."),
            (
                true,
                format!("{LONG} Last synced Wed 30 Dec 2026, 09:12.").as_str(),
            ),
        ] {
            sync.set_connected(connected);
            sync.set_row(note.into());
            settle(w);
            let button = if connected {
                "Open sync"
            } else {
                "Connect to a sync server"
            };
            places.push((
                rect(&one(w, "Sync", AccessibleRole::ListItem)),
                rect(&one(w, button, AccessibleRole::Button)),
                rect(&one(w, "Export my data", AccessibleRole::ListItem)),
            ));
        }
        assert!(
            places.iter().all(|place| *place == places[0]),
            "{size:?}: {places:?}"
        );
    }
    asked.borrow_mut().clear();
    press(w, "Open sync");
    assert_eq!(asked.take(), ["open"]);
    sync.set_can_open(false);
    settle(w);
    let button = one(w, "Open sync", AccessibleRole::Button);
    assert_eq!(button.accessible_enabled(), Some(false));
    sync.set_can_open(true);
}

/// The button outside the sheet: there only while connected, inside the window, and with a
/// problem it opens the sheet instead of syncing.
fn the_button_outside_syncs_or_opens_the_sheet(w: &AppWindow, asked: &Asked) {
    let sync = w.global::<DataSync>();
    sync.set_page(SyncPage::Closed);
    sync.set_signed_in(true);
    sync.set_trouble(false);
    sync.set_can_open(true);
    for (size, page) in [
        ((1536.0, 1000.0), Page::Settings),
        ((800.0, 700.0), Page::Settings),
        ((360.0, 640.0), Page::Workouts),
        ((360.0, 640.0), Page::History),
    ] {
        w.global::<Nav>().set_page(page);
        resize(w, size);
        sync.set_connected(false);
        settle(w);
        assert!(all(w, "Sync now", AccessibleRole::Button).is_empty());
        sync.set_connected(true);
        settle(w);
        let place = rect(&one(w, "Sync now", AccessibleRole::Button));
        assert!(place.0 >= 0.0 && place.2 <= size.0 && place.3 <= size.1);
        asked.borrow_mut().clear();
        press(w, "Sync now");
        assert_eq!(asked.take(), ["now"]);
        sync.set_trouble(true);
        settle(w);
        assert_eq!(rect(&one(w, "Sync problem", AccessibleRole::Button)), place);
        press(w, "Sync problem");
        assert_eq!(asked.take(), ["open"]);
        sync.set_trouble(false);
    }
}

/// On every page, empty, full and with a long problem, inside the window.
fn every_page_has_one_place(w: &AppWindow) {
    let sync = w.global::<DataSync>();
    for size in SIZES {
        resize(w, size);
        let mut place = None;
        for (page, title) in PAGES {
            show(w, page);
            for full in [false, true] {
                sync.set_loaded(full);
                sync.set_devices(rows(if full { 40 } else { 0 }));
                sync.set_gone(rows(if full { 40 } else { 0 }));
                sync.set_code_text(if full { "ABCD EFGH JKLM" } else { "" }.into());
                sync.set_code_left("9:41".into());
                sync.set_headline(if full { "Not everything is synced" } else { "" }.into());
                sync.set_status(if full { LONG } else { "" }.into());
                sync.set_signed_in(!full);
                sync.set_scan_offered(full);
                sync.set_question(if full {
                    texts(&["Whose settings?", "They differ.", "Theirs", "Mine"])
                } else {
                    texts(&[])
                });
                for problem in ["", LONG] {
                    fail(w, SyncError::General, problem);
                    let now = rect(&one(w, title, AccessibleRole::Groupbox));
                    assert_eq!(
                        *place.get_or_insert(now),
                        now,
                        "{size:?}, {page:?}, full {full}, \"{problem}\""
                    );
                    let foot = match page {
                        SyncPage::Connect | SyncPage::Overview => "Close",
                        SyncPage::Recovery => "I wrote it down",
                        _ => "Back",
                    };
                    let button = rect(&one(w, foot, AccessibleRole::Button));
                    assert!(
                        button.0 >= now.0 && button.2 <= now.2 && button.3 <= now.3,
                        "{size:?}, {page:?}: {button:?} in {now:?}"
                    );
                }
            }
        }
        let (left, top, right, bottom) = place.expect("the sheet");
        assert!(
            left >= 0.0 && top >= 0.0 && right <= size.0 && bottom <= size.1,
            "{size:?}: {place:?}"
        );
    }
    sync.set_scan_offered(false);
    sync.set_signed_in(true);
    sync.set_question(texts(&[]));
    fail(w, SyncError::None, "");
    show(w, SyncPage::Closed);
}

fn nothing_moves_on_the_connect_page(w: &AppWindow) {
    let sync = w.global::<DataSync>();
    show(w, SyncPage::Connect);

    // The four ways share a small phone's width.
    resize(w, SIZES[1]);
    let sheet = rect(&one(w, "Sync", AccessibleRole::Groupbox));
    let ways = ["Code", "Link", "Sign in", "New"]
        .map(|way| rect(&one(w, way, AccessibleRole::RadioButton)));
    assert!(
        ways.iter()
            .all(|way| way.0 >= sheet.0 && way.2 <= sheet.2 && way.2 - way.0 > 44.0),
        "{ways:?} in {sheet:?}"
    );

    resize(w, SIZES[0]);
    choose(w, "Sign in");
    let places = |confirm: &str| {
        let mut places = ["Server address", "Account name", "Password", "Six digits"]
            .map(|label| rect(&field(w, label)))
            .to_vec();
        places.extend(["Close", confirm].map(|label| rect(&one(w, label, AccessibleRole::Button))));
        places
    };
    let before = places("Connect");
    let digits = || field(w, "Six digits").accessible_enabled();
    assert_eq!(digits(), Some(false));
    for problem in [
        SyncError::Address,
        SyncError::Name,
        SyncError::Password,
        SyncError::Digits,
        SyncError::General,
    ] {
        fail(w, problem, LONG);
        assert_eq!(places("Connect"), before, "{problem:?}");
    }
    sync.set_digits_wanted(true);
    settle(w);
    assert_eq!(places("Connect"), before, "six digits");
    assert_eq!(digits(), Some(true));
    sync.set_busy(true);
    settle(w);
    assert_eq!(places("Connecting…"), before, "busy");
    for label in ["Close", "Connecting…"] {
        let button = one(w, label, AccessibleRole::Button);
        assert_eq!(button.accessible_enabled(), Some(false), "{label}");
    }
    sync.set_busy(false);
    sync.set_digits_wanted(false);
    fail(w, SyncError::None, "");
    show(w, SyncPage::Closed);
}

fn typed_text_stays(w: &AppWindow, asked: &Asked) {
    let sync = w.global::<DataSync>();
    show(w, SyncPage::Connect);
    type_into(w, "Code", "ABCD");
    type_into(w, "Server address", "https://sync.example");
    choose(w, "Sign in");
    assert_eq!(typed(w, "Server address"), "https://sync.example");
    type_into(w, "Account name", "alex");
    type_into(w, "Password", "correct horse");

    // Hidden, shown, hidden; the field keeps its place.
    let place = rect(&field(w, "Password"));
    assert_eq!(typed(w, "Password"), "", "a hidden password is not told");
    press(w, "Show password");
    assert_eq!(typed(w, "Password"), "correct horse");
    assert_eq!(rect(&field(w, "Password")), place);
    press(w, "Hide password");
    assert_eq!(typed(w, "Password"), "");

    // Enter in the last field connects; the wait and the error leave the text alone.
    let sent = "Password [https://sync.example] [ABCD] [] [alex] [correct horse] []";
    asked.borrow_mut().clear();
    field(w, "Password").mock_single_click(PointerEventButton::Left);
    key(w, Key::Return);
    assert_eq!(asked.take(), [sent]);
    sync.set_busy(true);
    settle(w);
    key(w, Key::Return);
    assert!(asked.borrow().is_empty(), "not twice");
    sync.set_busy(false);
    fail(w, SyncError::Password, "Wrong name or password.");
    assert_eq!(typed(w, "Account name"), "alex");

    // So does another way and back: the fields are made anew.
    choose(w, "Link");
    assert!(all(w, "Password", AccessibleRole::TextInput).is_empty());
    choose(w, "Code");
    assert_eq!(typed(w, "Code"), "ABCD");
    choose(w, "Sign in");
    assert_eq!(typed(w, "Account name"), "alex");
    press(w, "Connect");
    assert_eq!(asked.take(), [sent]);
    fail(w, SyncError::None, "");

    // Connected: the secrets are gone when the page comes again, the address is not.
    show(w, SyncPage::Overview);
    show(w, SyncPage::Connect);
    assert_eq!(typed(w, "Server address"), "https://sync.example");
    press(w, "Connect");
    assert_eq!(
        asked.take(),
        ["Password [https://sync.example] [] [] [alex] [] []"]
    );
    // A closed sheet forgets everything.
    show(w, SyncPage::Closed);
    show(w, SyncPage::Connect);
    assert_eq!(typed(w, "Server address"), "");
    show(w, SyncPage::Closed);
}

/// While the sheet is open, and when the link opens it.
fn an_invite_fills_the_fields(w: &AppWindow) {
    let sync = w.global::<DataSync>();
    let fill = |times: i32, code: &str| {
        sync.set_fill_address("https://sync.example".into());
        sync.set_fill_code(code.into());
        sync.set_filled(times);
    };
    show(w, SyncPage::Connect);
    fill(1, "INVITE");
    settle(w);
    assert_eq!(typed(w, "Invite code"), "INVITE");
    assert_eq!(typed(w, "Server address"), "https://sync.example");
    show(w, SyncPage::Closed);

    fill(2, "SECOND");
    show(w, SyncPage::Connect);
    assert_eq!(typed(w, "Invite code"), "SECOND");
    show(w, SyncPage::Closed);

    // The address alone (a device to connect again) leaves the way as it is.
    fill(3, "");
    show(w, SyncPage::Connect);
    assert_eq!(typed(w, "Server address"), "https://sync.example");
    assert_eq!(typed(w, "Code"), "");
    show(w, SyncPage::Closed);
    sync.set_fill_address("".into());
}

fn a_raised_limit_waits_for_the_treadmill(w: &AppWindow, asked: &Asked) {
    let sync = w.global::<DataSync>();
    let (yes, no) = ("Raise to 18.0 km/h", "Keep 16.0 km/h");
    let row = |w: &AppWindow| rect(&one(w, "Add a device", AccessibleRole::ListItem));
    show(w, SyncPage::Overview);
    let before = row(w);
    sync.set_question(texts(&[
        "Raise the speed limit?",
        "It was raised.",
        yes,
        no,
    ]));
    sync.set_can_answer(false);
    settle(w);
    assert_eq!(row(w), before, "the question moves no row");
    assert_eq!(
        one(w, yes, AccessibleRole::Button).accessible_enabled(),
        Some(false)
    );
    asked.borrow_mut().clear();
    press(w, no);
    sync.set_can_answer(true);
    settle(w);
    press(w, yes);
    assert_eq!(asked.take(), ["answer false", "answer true"]);
    sync.set_question(texts(&[]));
    show(w, SyncPage::Closed);
}

fn back_and_escape_leave_one_thing(w: &AppWindow, asked: &Asked) {
    let sync = w.global::<DataSync>();
    asked.borrow_mut().clear();
    // One page after the other in the same sheet, as the user goes: Escape is still heard.
    for (page, _) in PAGES {
        show(w, page);
        let want: &[&str] = match page {
            SyncPage::Connect | SyncPage::Overview => &["close"],
            // Shown only once: neither loses it.
            SyncPage::Recovery => &[],
            _ => &["back"],
        };
        key(w, Key::Escape);
        assert_eq!(asked.take(), want, "Escape on {page:?}");
        assert!(w.invoke_go_back(), "Back stays in the app on {page:?}");
        assert_eq!(asked.take(), want, "Back on {page:?}");
        assert_eq!(w.global::<Nav>().get_page(), Page::Settings);
    }
    show(w, SyncPage::Recovery);
    press(w, "I wrote it down");
    assert_eq!(asked.take(), ["back"]);

    // A question over the sheet comes first, and is answered with no.
    show(w, SyncPage::Devices);
    sync.set_confirm(texts(&["Remove this device?", "Desk", "Remove", "Cancel"]));
    settle(w);
    key(w, Key::Escape);
    assert_eq!(asked.take(), ["confirm false"]);
    assert!(w.invoke_go_back());
    assert_eq!(asked.take(), ["confirm false"]);
    sync.set_confirm(texts(&[]));
    settle(w);
    key(w, Key::Escape);
    assert_eq!(asked.take(), ["back"], "the sheet has the keyboard again");
    show(w, SyncPage::Closed);
}
