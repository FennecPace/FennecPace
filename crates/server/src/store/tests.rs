#![expect(
    clippy::expect_used,
    clippy::panic,
    reason = "test code: a failed expectation is a failed test"
)]

use fennecpace_sync::protocol::{Write, kind};

use super::*;

const NOW: u64 = 1_800_000_000_000;
const PASSWORD: &str = "Two bananas & 1 kiwi";

fn device(name: &str) -> DeviceInfo {
    DeviceInfo {
        name: name.to_owned(),
        platform: "linux".to_owned(),
        install: None,
    }
}

fn refused<T>(result: Result<T, Error>) -> ErrorCode {
    match result {
        Err(Error::Refused(code)) => code,
        Err(other) => panic!("another error: {other}"),
        Ok(_) => panic!("not refused"),
    }
}

fn registration(invite: &str, name: &str) -> Register {
    Register {
        invite: invite.to_owned(),
        username: name.to_owned(),
        password: PASSWORD.to_owned(),
        device: device("first"),
    }
}

fn sign_in(name: &str, password: &str, code: Option<&str>) -> SignIn {
    SignIn {
        username: name.to_owned(),
        password: password.to_owned(),
        code: code.map(str::to_owned),
        device: device("other"),
    }
}

/// A store with the administrator "ada" and the user "bob", and what they got.
fn two() -> (Store, Registered, Registered) {
    let mut store = Store::in_memory().expect("store");
    let ada = store
        .register(&registration("", "ada"), true, NOW)
        .expect("first");
    let invite = store.invite(NOW).expect("invite");
    let bob = store
        .register(&registration(&invite, "bob"), false, NOW)
        .expect("second");
    (store, ada, bob)
}

/// The secret of the authenticator app of this account.
fn factor_of(store: &Store, who: &Signed) -> Vec<u8> {
    let sealed: Vec<u8> = store
        .db
        .query_row(
            "SELECT second_factor FROM accounts WHERE id = ?1",
            [who.account],
            |r| r.get(0),
        )
        .expect("sealed");
    let place = format!("{}/second", who.account);
    who.key.data().open(&place, &sealed).expect("secret")
}

fn who(store: &Store, of: &Session) -> Signed {
    store.signed(&of.token, NOW).expect("signed in")
}

fn write(store: &mut Store, of: &Session, id: &str, base: u64, body: Option<&str>) -> Written {
    let request = WriteRequest {
        epoch: store.account_epoch(&who(store, of)).expect("epoch"),
        writes: vec![Write {
            key: Key::new(kind::WORKOUT, id),
            base_rev: base,
            changed_ms: 5,
            body: body.map(str::to_owned),
        }],
    };
    let who = who(store, of);
    store.write(&who, &request, NOW).expect("written").results[0]
}

#[test]
fn the_first_account_manages_the_server_and_others_need_an_invite() {
    let (mut store, ada, bob) = two();
    assert!(ada.session.admin && !bob.session.admin);
    // Once there is an account, the way of the first one is closed.
    assert_eq!(
        refused(store.register(&registration("", "eve"), true, NOW)),
        ErrorCode::CodeExpired
    );
    let invite = store.invite(NOW).expect("invite");
    let late = NOW + INVITE_DAYS * DAY_MS + 1;
    assert_eq!(
        refused(store.register(&registration(&invite, "eve"), false, late)),
        ErrorCode::CodeExpired
    );
    assert_eq!(
        refused(store.register(&registration(&invite, "BOB"), false, NOW)),
        ErrorCode::NameTaken
    );
    store
        .register(&registration(&invite, "eve"), false, NOW)
        .expect("the invite is still good");
    assert_eq!(
        refused(store.register(&registration(&invite, "eve2"), false, NOW)),
        ErrorCode::CodeExpired,
        "once"
    );
}

#[test]
fn an_account_counts_its_own_records_and_not_the_deleted_ones() {
    let (mut store, ada, bob) = two();
    let (ada, bob) = (ada.session, bob.session);
    write(&mut store, &ada, "a", 0, Some("{}"));
    let gone = write(&mut store, &ada, "b", 0, Some("{}"));
    let Written::Stored(rev) = gone else {
        panic!("{gone:?}");
    };
    write(&mut store, &ada, "b", rev, None);
    let counts = store.counts(&who(&store, &ada)).expect("counts");
    assert_eq!(counts, [(kind::WORKOUT.to_owned(), 1)].into());
    assert!(store.counts(&who(&store, &bob)).expect("counts").is_empty());
}

#[test]
fn the_password_rules_can_be_changed() {
    let (mut store, _, bob) = two();
    let bob = who(&store, &bob.session);
    assert_eq!(
        refused(store.change_password(&bob, "bananas")),
        ErrorCode::NotAllowed
    );
    let loose = Rules {
        length: 8,
        cases: false,
        digit: false,
        symbol: false,
        hard_to_guess: false,
    };
    let short = Rules { length: 7, ..loose };
    assert_eq!(
        refused(store.set_password_rules(short)),
        ErrorCode::BadRequest
    );
    store.set_password_rules(loose).expect("changed");
    assert_eq!(store.password_rules().expect("rules"), loose);
    store
        .change_password(&bob, "bananass")
        .expect("by the new rules");
    // Whoever has a password keeps it when the rules get stricter.
    store.set_password_rules(Rules::default()).expect("changed");
    store
        .sign_in(&sign_in("bob", "bananass", None), NOW)
        .expect("signed in");
}

#[test]
fn a_server_can_ask_every_account_for_a_second_factor() {
    let (mut store, ada, bob) = two();
    let ada = who(&store, &ada.session);
    let bob = who(&store, &bob.session);
    assert!(!store.lacks_second_factor(&bob).expect("off at first"));
    store.managing(&ada).expect("a password is enough");
    store.require_second_factor(true).expect("required");
    assert_eq!(
        refused(store.managing(&ada)),
        ErrorCode::SecondFactorMissing
    );
    assert_eq!(refused(store.managing(&bob)), ErrorCode::NotAllowed);
    store.require_second_factor(false).expect("no longer");
    store.new_second_factor(&ada).expect("secret");
    let secret = factor_of(&store, &ada);
    let code = |at: u64| second_factor::code_at(&secret, at / 30_000);
    store
        .confirm_second_factor(&ada, &code(NOW), true, NOW)
        .expect("on");
    store.require_second_factor(true).expect("required");
    store.managing(&ada).expect("ada has one");
    assert!(store.lacks_second_factor(&bob).expect("bob has none"));
    assert!(!store.lacks_second_factor(&ada).expect("ada has one"));
    let later = NOW + 60_000;
    assert_eq!(
        refused(store.confirm_second_factor(&ada, &code(later), false, later)),
        ErrorCode::NotAllowed
    );
    store.require_second_factor(false).expect("no longer");
    assert!(!store.lacks_second_factor(&bob).expect("off again"));
    store
        .confirm_second_factor(&ada, &code(later), false, later)
        .expect("off");
}

#[test]
fn the_log_names_accounts_and_not_what_was_typed() {
    let (mut store, _, _) = two();
    for name in ["bob", "My-Password-1"] {
        assert!(store.sign_in(&sign_in(name, "wrong", None), NOW).is_err());
    }
    let texts: Vec<String> = log::entries().into_iter().map(|e| e.text).collect();
    assert!(texts.iter().any(|t| t == "Wrong password or code for bob"));
    assert!(
        texts
            .iter()
            .any(|t| t == "Sign-in tried with a name nobody has")
    );
    assert!(!texts.iter().any(|t| t.contains("My-Password-1")));
}

#[test]
fn names_and_passwords_have_rules() {
    let mut store = Store::in_memory().expect("store");
    for (name, password) in [
        ("", PASSWORD),
        ("a b", PASSWORD),
        (&"a".repeat(33)[..], PASSWORD),
        ("ada", "asdasdasd1"),
        ("ada", &"x".repeat(201)[..]),
    ] {
        let request = Register {
            password: password.to_owned(),
            ..registration("", name)
        };
        assert_eq!(
            refused(store.register(&request, true, NOW)),
            ErrorCode::NotAllowed
        );
    }
}

#[test]
fn a_record_goes_to_the_other_device_and_to_nobody_else() {
    let (mut store, ada, bob) = two();
    assert_eq!(
        write(&mut store, &ada.session, "w1", 0, Some("hills")),
        Written::Stored(1)
    );
    let phone = store
        .sign_in(&sign_in("ada", PASSWORD, None), NOW)
        .expect("signed in");
    let page = store.changes(&who(&store, &phone), 0).expect("changes");
    assert_eq!(page.records.len(), 1);
    assert_eq!(page.records[0].body.as_deref(), Some("hills"));
    assert_eq!((page.until, page.more), (1, false));
    let bobs = store
        .changes(&who(&store, &bob.session), 0)
        .expect("changes");
    assert!(bobs.records.is_empty());
}

#[test]
fn nothing_in_the_database_opens_an_account() {
    let (mut store, ada, bob) = two();
    let secret = "bobs hidden workout ".repeat(20);
    write(&mut store, &bob.session, "w1", 0, Some(&secret));
    let bobs: i64 = who(&store, &bob.session).account;
    // The administrator's key does not open it, even with the stored bytes at hand.
    let sealed: Vec<u8> = store
        .db
        .query_row("SELECT body FROM records", [], |row| row.get(0))
        .expect("body");
    let ada_who = who(&store, &ada.session);
    let at = place(bobs, &Key::new(kind::WORKOUT, "w1"));
    assert!(ada_who.key.data().open(&at, &sealed).is_err());
    // Nor does anything stored: no column holds a token, a password, a code or the content.
    let dir = std::env::temp_dir().join(format!("fennecpace-server-{}.db", std::process::id()));
    let _ = std::fs::remove_file(&dir);
    store
        .db
        .execute("VACUUM INTO ?1", [dir.to_string_lossy()])
        .expect("copied");
    let bytes = std::fs::read(&dir).expect("read");
    std::fs::remove_file(&dir).expect("removed");
    for hidden in [
        secret.as_str(),
        "hidden workout",
        PASSWORD,
        &bob.session.token,
        &bob.recovery,
    ] {
        assert!(
            !bytes
                .windows(hidden.len())
                .any(|part| part == hidden.as_bytes()),
            "{hidden} is readable in the file"
        );
    }
}

#[test]
fn a_write_on_an_old_revision_is_a_conflict_and_changes_nothing() {
    let (mut store, ada, _) = two();
    write(&mut store, &ada.session, "w1", 0, Some("one"));
    write(&mut store, &ada.session, "w1", 1, Some("two"));
    assert_eq!(
        write(&mut store, &ada.session, "w1", 1, Some("three")),
        Written::Conflict
    );
    assert_eq!(
        write(&mut store, &ada.session, "w1", 0, None),
        Written::Conflict
    );
    let page = store
        .changes(&who(&store, &ada.session), 1)
        .expect("changes");
    assert_eq!(page.records[0].body.as_deref(), Some("two"));
}

#[test]
fn a_write_is_refused_as_a_whole() {
    let (mut store, ada, _) = two();
    let good = Write {
        key: Key::new(kind::WORKOUT, "a"),
        base_rev: 0,
        changed_ms: 1,
        body: Some("x".to_owned()),
    };
    let bad = Write {
        key: Key::new(kind::WORKOUT, "../a"),
        ..good.clone()
    };
    let big = Write {
        body: Some("x".repeat(MAX_RECORD_BYTES + 1)),
        ..good.clone()
    };
    let ada = who(&store, &ada.session);
    let epoch = store.account_epoch(&ada).expect("epoch");
    for (epoch, writes, why) in [
        (
            epoch.clone(),
            vec![good.clone(), bad],
            ErrorCode::BadRequest,
        ),
        (epoch, vec![good.clone(), big], ErrorCode::TooBig),
        ("other.data".to_owned(), vec![good], ErrorCode::OtherEpoch),
    ] {
        let request = WriteRequest { epoch, writes };
        assert_eq!(refused(store.write(&ada, &request, NOW)), why);
    }
    assert!(store.changes(&ada, 0).expect("changes").records.is_empty());
}

#[test]
fn changes_come_in_pages() {
    let (mut store, ada, _) = two();
    let body = "x".repeat(PAGE_BYTES / 2);
    for id in ["1", "2", "3", "4", "5"] {
        write(&mut store, &ada.session, id, 0, Some(&body));
    }
    let ada = who(&store, &ada.session);
    let (mut since, mut ids) = (0, Vec::new());
    for page_no in 1.. {
        let page = store.changes(&ada, since).expect("changes");
        ids.extend(page.records.iter().map(|r| r.key.id.clone()));
        since = page.until;
        if !page.more {
            assert_eq!(page_no, 3);
            break;
        }
    }
    assert_eq!(ids, ["1", "2", "3", "4", "5"]);
}

#[test]
fn what_is_deleted_stays_a_tombstone_and_waits_in_the_trash() {
    let (mut store, ada, _) = two();
    write(&mut store, &ada.session, "w1", 0, Some("hills"));
    write(&mut store, &ada.session, "w1", 1, None);
    let signed = who(&store, &ada.session);
    let page = store.changes(&signed, 1).expect("changes");
    assert_eq!(page.records[0].body, None);
    let trash = store.trash(&signed).expect("trash");
    assert_eq!((trash.len(), trash[0].body.as_str()), (1, "hills"));
    let days = TRASH_DAYS * DAY_MS;
    assert_eq!(store.empty_old_trash(NOW + days).expect("kept"), 0);
    // Written again, it is no longer in the trash.
    write(&mut store, &ada.session, "w1", 2, Some("hills"));
    assert!(store.trash(&signed).expect("trash").is_empty());
    write(&mut store, &ada.session, "w1", 3, None);
    assert_eq!(store.empty_old_trash(NOW + days + 1).expect("gone"), 1);
}

#[test]
fn a_pairing_code_adds_one_device_in_time() {
    let (mut store, ada, _) = two();
    write(&mut store, &ada.session, "w1", 0, Some("hills"));
    let signed = who(&store, &ada.session);
    let code = store.new_pairing(signed, NOW).expect("code").code;
    let typed = code.to_lowercase();
    let phone = store
        .use_pairing(&typed, &device("phone"), NOW)
        .expect("added");
    assert_eq!(phone.username, "ada");
    let page = store.changes(&who(&store, &phone), 0).expect("changes");
    assert_eq!(page.records[0].body.as_deref(), Some("hills"));
    assert_eq!(
        refused(store.use_pairing(&code, &device("x"), NOW)),
        ErrorCode::CodeExpired
    );
    let signed = who(&store, &ada.session);
    let code = store.new_pairing(signed, NOW).expect("code").code;
    let late = NOW + PAIRING_SECONDS * 1000 + 1;
    assert_eq!(
        refused(store.use_pairing(&code, &device("x"), late)),
        ErrorCode::CodeExpired
    );
}

#[test]
fn a_removed_device_is_signed_out_and_the_others_are_not() {
    let (mut store, ada, bob) = two();
    let phone = store
        .sign_in(&sign_in("ada", PASSWORD, None), NOW)
        .expect("signed in");
    let signed = who(&store, &ada.session);
    let devices = store.devices(&signed).expect("devices");
    assert_eq!(devices.len(), 2);
    let other = devices.iter().find(|d| !d.this).expect("the phone");
    // Another account cannot remove it.
    let bob = who(&store, &bob.session);
    store.remove_device(&bob, &other.id).expect("ignored");
    store
        .rename_device(&bob, &other.id, "Mine")
        .expect("ignored");
    let name = |store: &Store| {
        let devices = store.devices(&signed).expect("devices");
        let found = devices.into_iter().find(|d| d.id == other.id);
        found.expect("still there").info.name
    };
    assert_eq!(name(&store), other.info.name);
    store
        .rename_device(&signed, &other.id, &format!(" {} ", "x".repeat(61)))
        .expect("renamed");
    assert_eq!(name(&store), "x".repeat(60));
    assert_eq!(
        refused(store.rename_device(&signed, &other.id, "  ")),
        ErrorCode::BadRequest
    );
    assert!(store.signed(&phone.token, NOW).is_ok());
    store.remove_device(&signed, &other.id).expect("removed");
    assert_eq!(
        refused(store.signed(&phone.token, NOW)),
        ErrorCode::SignedOut
    );
    assert!(store.signed(&ada.session.token, NOW).is_ok());
}

#[test]
fn a_forgotten_password_is_replaced_from_a_device_or_with_the_recovery_code() {
    let (mut store, ada, _) = two();
    write(&mut store, &ada.session, "w1", 0, Some("hills"));
    let signed = who(&store, &ada.session);
    store
        .change_password(&signed, "Five olives & 6 nuts")
        .expect("changed");
    assert_eq!(
        refused(store.sign_in(&sign_in("ada", PASSWORD, None), NOW)),
        ErrorCode::WrongCredentials
    );
    let request = Recover {
        username: "ada".to_owned(),
        recovery: ada.recovery.to_lowercase(),
        password: "Three plums & 2 figs".to_owned(),
        device: device("new"),
    };
    let back = store.recover(&request, NOW).expect("recovered");
    let page = store
        .changes(&who(&store, &back.session), 0)
        .expect("changes");
    assert_eq!(page.records[0].body.as_deref(), Some("hills"));
    assert_eq!(
        refused(store.recover(&request, NOW)),
        ErrorCode::WrongCredentials,
        "the code is used up"
    );
    assert_ne!(back.recovery, ada.recovery);
    store
        .sign_in(&sign_in("ADA", "Three plums & 2 figs", None), NOW)
        .expect("the new one works");
}

#[test]
fn wrong_passwords_make_the_name_wait() {
    let (mut store, _, _) = two();
    let wrong = sign_in("ada", "wrong password", None);
    for _ in 0..FREE_TRIES {
        assert_eq!(
            refused(store.sign_in(&wrong, NOW)),
            ErrorCode::WrongCredentials
        );
    }
    let right = sign_in("ada", PASSWORD, None);
    assert_eq!(refused(store.sign_in(&right, NOW)), ErrorCode::TooManyTries);
    // Others are not kept out, and the wait ends.
    assert!(store.sign_in(&sign_in("bob", PASSWORD, None), NOW).is_ok());
    assert!(store.sign_in(&right, NOW + 1001).is_ok());
    assert!(store.sign_in(&right, NOW + 1002).is_ok(), "counted anew");
}

#[test]
fn the_second_factor_is_asked_for_at_the_password_only() {
    let (mut store, ada, _) = two();
    let signed = who(&store, &ada.session);
    let made = store.new_second_factor(&signed).expect("secret");
    assert!(made.link.contains(&made.secret));
    // Not in force before a right code.
    assert!(store.sign_in(&sign_in("ada", PASSWORD, None), NOW).is_ok());
    let secret = factor_of(&store, &signed);
    let code = |at: u64| second_factor::code_at(&secret, at / 30_000);
    assert_eq!(
        refused(store.confirm_second_factor(&signed, "abcdef", true, NOW)),
        ErrorCode::SecondFactor
    );
    store
        .confirm_second_factor(&signed, &code(NOW), true, NOW)
        .expect("on");
    assert_eq!(
        refused(store.sign_in(&sign_in("ada", PASSWORD, None), NOW)),
        ErrorCode::SecondFactor
    );
    // The code that switched it on does not count again; a later one does.
    let used = code(NOW);
    assert_eq!(
        refused(store.sign_in(&sign_in("ada", PASSWORD, Some(&used)), NOW)),
        ErrorCode::SecondFactor
    );
    let later = NOW + 90_000;
    store
        .sign_in(&sign_in("ada", PASSWORD, Some(&code(later))), later)
        .expect("in");
    // Signed-in devices and the code from one of them need none.
    let signed = who(&store, &ada.session);
    assert_eq!(
        refused(store.new_second_factor(&signed)),
        ErrorCode::NotAllowed,
        "not replaced while it is on"
    );
    let pairing = store.new_pairing(signed, NOW).expect("code").code;
    store
        .use_pairing(&pairing, &device("phone"), NOW)
        .expect("added");
}

#[test]
fn an_administrator_sees_sizes_and_can_lock_and_delete_others() {
    let (mut store, ada, bob) = two();
    write(&mut store, &bob.session, "w1", 0, Some("hills"));
    let rows = store.accounts().expect("rows");
    assert_eq!(rows.len(), 2);
    let row = &rows[1];
    assert_eq!(
        (row.name.as_str(), row.admin, row.devices),
        ("bob", false, 1)
    );
    assert!(row.bytes > 0 && row.seen_ms == Some(NOW));
    let bobs = row.id;
    let adas = rows[0].id;
    store.set_locked(bobs, true).expect("locked");
    assert_eq!(
        refused(store.signed(&bob.session.token, NOW)),
        ErrorCode::Locked
    );
    assert_eq!(
        refused(store.sign_in(&sign_in("bob", PASSWORD, None), NOW)),
        ErrorCode::Locked
    );
    store.set_locked(bobs, false).expect("open");
    assert!(store.signed(&bob.session.token, NOW).is_ok());
    // Somebody must be left to manage the server.
    for result in [
        store.set_admin(adas, false),
        store.set_locked(adas, true),
        store.delete_account(adas),
    ] {
        assert_eq!(refused(result), ErrorCode::NotAllowed);
    }
    store.set_admin(bobs, true).expect("two of them");
    store.set_admin(adas, false).expect("one is left");
    assert!(!who(&store, &ada.session).is_admin());
    store.delete_account(adas).expect("deleted");
    assert_eq!(
        refused(store.signed(&ada.session.token, NOW)),
        ErrorCode::SignedOut
    );
    let signed = who(&store, &bob.session);
    store.delete_own(&signed).expect("the last one may go");
    assert!(store.is_new().expect("empty"));
    let left: i64 = store
        .db
        .query_row("SELECT COUNT(*) FROM records", [], |row| row.get(0))
        .expect("count");
    assert_eq!(left, 0);
}

#[test]
fn a_restored_backup_is_other_data_of_the_same_server_with_higher_revisions() {
    let (mut store, ada, _) = two();
    write(&mut store, &ada.session, "w1", 0, Some("one"));
    let before = store.epoch().expect("epoch");
    store.was_restored().expect("restored");
    let after = store.epoch().expect("epoch");
    assert_ne!(before, after);
    assert_eq!(before.split('.').next(), after.split('.').next());
    assert_eq!(
        write(&mut store, &ada.session, "w1", 1, Some("two")),
        Written::Stored(RESTORE_JUMP + 2)
    );
}

#[test]
fn every_account_is_other_data_and_a_restored_one_is_the_same_place() {
    let (mut store, ada, bob) = two();
    let server = |epoch: &str| epoch.split('.').next().map(str::to_owned);
    let epoch = |store: &Store, of| store.account_epoch(&who(store, of)).expect("epoch");
    let before = epoch(&store, &ada.session);
    assert_ne!(server(&before), server(&epoch(&store, &bob.session)));
    store.was_restored().expect("restored");
    let after = epoch(&store, &ada.session);
    assert_ne!(before, after);
    assert_eq!(server(&before), server(&after));
}

#[test]
fn a_browser_is_signed_out_when_idle_and_a_device_is_not() {
    let (mut store, ada, _) = two();
    let browser = SignIn {
        device: DeviceInfo {
            name: "Browser".to_owned(),
            platform: WEB.to_owned(),
            install: None,
        },
        ..sign_in("ada", PASSWORD, None)
    };
    let browser = store.sign_in(&browser, NOW).expect("signed in").token;
    let later = NOW + WEB_IDLE_MS;
    assert!(store.signed(&browser, later).is_ok(), "just in time");
    assert!(
        store.signed(&browser, later + WEB_IDLE_MS).is_ok(),
        "used since"
    );
    assert_eq!(
        refused(store.signed(&browser, later + 2 * WEB_IDLE_MS + 1)),
        ErrorCode::SignedOut
    );
    assert!(store.signed(&ada.session.token, NOW + 400 * DAY_MS).is_ok());
}

#[test]
fn a_device_that_signs_in_again_keeps_its_one_place() {
    let (mut store, ada, bob) = two();
    let on = |install: Option<&str>, name: &str, platform: &str| DeviceInfo {
        name: name.to_owned(),
        platform: platform.to_owned(),
        install: install.map(str::to_owned),
    };
    let enter = |store: &mut Store, account: &str, device: DeviceInfo| {
        let request = SignIn {
            device,
            ..sign_in(account, PASSWORD, None)
        };
        store.sign_in(&request, NOW).expect("signed in")
    };
    let names = |store: &Store, session: &Session| {
        let mut names: Vec<_> = store
            .devices(&who(store, session))
            .expect("devices")
            .into_iter()
            .map(|d| d.info.name)
            .collect();
        names.sort();
        names
    };
    // From before devices were recognised: those of browsers go, the app's stays.
    enter(&mut store, "ada", on(None, "Firefox", WEB));
    enter(&mut store, "ada", on(None, "Firefox", WEB));
    enter(&mut store, "ada", on(None, "pc", "linux"));
    let first = enter(&mut store, "ada", on(Some("a"), "Firefox", WEB));
    assert_eq!(names(&store, &ada.session), ["Firefox", "first", "pc"]);
    let signed = who(&store, &first);
    store
        .rename_device(&signed, &signed.device, "Kitchen")
        .expect("renamed");
    let again = enter(&mut store, "ada", on(Some("a"), "Firefox", WEB));
    assert_eq!(names(&store, &again), ["Kitchen", "first", "pc"]);
    assert_eq!(
        refused(store.signed(&first.token, NOW)),
        ErrorCode::SignedOut
    );
    // Another browser of the same name, the same one in another account, and one that says
    // nothing are devices of their own.
    enter(&mut store, "ada", on(Some("b"), "Firefox", WEB));
    enter(&mut store, "bob", on(Some("a"), "Firefox", WEB));
    enter(&mut store, "ada", on(Some(""), "tablet", "android"));
    enter(&mut store, "ada", on(Some(""), "tablet", "android"));
    assert_eq!(
        names(&store, &again),
        ["Firefox", "Kitchen", "first", "pc", "tablet", "tablet"]
    );
    assert_eq!(names(&store, &bob.session), ["Firefox", "first"]);
}

#[test]
fn a_browser_to_be_remembered_stays_signed_in_for_longer() {
    let (mut store, _, _) = two();
    let mut browser = || {
        let sign_in = SignIn {
            device: DeviceInfo {
                name: "Browser".to_owned(),
                platform: WEB.to_owned(),
                install: None,
            },
            ..sign_in("ada", PASSWORD, None)
        };
        store.sign_in(&sign_in, NOW).expect("signed in").token
    };
    let (kept, other) = (browser(), browser());
    let who = store.signed(&kept, NOW).expect("in");
    store.keep(&who).expect("kept");
    store.keep(&who).expect("twice is no error");
    let later = NOW + WEB_KEPT_MS;
    assert!(store.signed(&kept, later).is_ok(), "just in time");
    assert_eq!(refused(store.signed(&other, later)), ErrorCode::SignedOut);
    assert!(
        store.signed(&kept, later + WEB_KEPT_MS).is_ok(),
        "used since"
    );
    assert_eq!(
        refused(store.signed(&kept, later + 2 * WEB_KEPT_MS + 1)),
        ErrorCode::SignedOut
    );
    let left: i64 = store
        .db
        .query_row("SELECT COUNT(*) FROM kept", [], |row| row.get(0))
        .expect("count");
    assert_eq!(left, 0);
}

#[test]
fn a_picture_is_the_accounts_own_and_goes_with_it() {
    let (mut store, ada, bob) = two();
    let (ada, bob) = (who(&store, &ada.session), who(&store, &bob.session));
    let jpeg = |bytes: usize| {
        let mut jpeg = vec![0; bytes];
        jpeg[..3].copy_from_slice(&[0xFF, 0xD8, 0xFF]);
        jpeg
    };
    store.set_picture(&ada, &jpeg(3)).expect("set");
    assert_eq!(store.picture(&ada).expect("read").as_deref(), Some("/9j/"));
    assert_eq!(store.picture(&bob).expect("read"), None);
    let rows = store.accounts().expect("rows");
    assert_eq!(rows[0].picture.as_deref(), Some("/9j/"));
    assert_eq!(rows[1].picture, None);

    store
        .set_picture(&bob, &jpeg(MAX_PICTURE_BYTES))
        .expect("largest");
    assert_eq!(
        refused(store.set_picture(&bob, &jpeg(MAX_PICTURE_BYTES + 1))),
        ErrorCode::TooBig
    );
    assert_eq!(
        refused(store.set_picture(&bob, b"<svg/>")),
        ErrorCode::BadRequest
    );
    store.set_picture(&ada, &[]).expect("taken away");
    assert_eq!(store.picture(&ada).expect("read"), None);
    store.delete_own(&bob).expect("deleted");
    let left: i64 = store
        .db
        .query_row("SELECT COUNT(*) FROM pictures", [], |row| row.get(0))
        .expect("count");
    assert_eq!(left, 0);
}

#[test]
fn a_database_from_before_the_later_tables_gets_them() {
    let store = Store::in_memory().expect("store");
    store
        .db
        .execute_batch("DROP TABLE pictures; DROP TABLE looks; DROP TABLE kept")
        .expect("as before");
    let store = Store::with(store.db).expect("opened again");
    assert!(store.accounts().expect("rows").is_empty());
}

#[test]
fn how_times_are_shown_is_the_accounts_own_and_changes_one_by_one() {
    let (mut store, ada, bob) = two();
    let (ada, bob) = (who(&store, &ada.session), who(&store, &bob.session));
    let change = |json: &str| serde_json::from_str::<ChangeLook>(json).expect("a change");
    let look = |date: &str, clock: &str, zone: &str| Look {
        date: date.into(),
        clock: clock.into(),
        zone: zone.into(),
    };
    assert_eq!(store.look(&ada).expect("read"), Look::default());
    for json in [r#"{"date":"dots"}"#, r#"{"zone":"Europe/Zurich"}"#, "{}"] {
        store.change_look(&ada, change(json)).expect("changed");
    }
    // Another browser of the account changes the clock and leaves the rest as it is.
    store
        .change_look(&ada, change(r#"{"clock":"12"}"#))
        .expect("changed");
    let chosen = look("dots", "12", "Europe/Zurich");
    assert_eq!(store.look(&ada).expect("read"), chosen);
    assert_eq!(store.look(&bob).expect("read"), Look::default());

    let zone = |length: usize| change(&format!(r#"{{"zone":"{}"}}"#, "a".repeat(length)));
    store.change_look(&bob, zone(MAX_ZONE)).expect("longest");
    for wrong in [
        zone(MAX_ZONE + 1),
        change(r#"{"zone":"<b>"}"#),
        change(r#"{"date":"roman"}"#),
        change(r#"{"clock":"13"}"#),
    ] {
        assert_eq!(
            refused(store.change_look(&ada, wrong)),
            ErrorCode::BadRequest
        );
    }
    assert_eq!(store.look(&ada).expect("read"), chosen);
    // Back to the zone of the device.
    store
        .change_look(&ada, change(r#"{"zone":""}"#))
        .expect("changed");
    assert_eq!(store.look(&ada).expect("read"), look("dots", "12", ""));
    store.delete_own(&bob).expect("deleted");
    let left: i64 = store
        .db
        .query_row("SELECT COUNT(*) FROM looks", [], |row| row.get(0))
        .expect("count");
    assert_eq!(left, 1);
}

#[test]
fn when_a_device_was_here_is_stored_by_the_minute() {
    let (store, ada, _) = two();
    let seen = |after: u64| {
        store.signed(&ada.session.token, NOW + after).expect("in");
        store.accounts().expect("rows")[0]
            .seen_ms
            .map(|at| at - NOW)
    };
    assert_eq!(seen(SEEN_STEP_MS - 1), Some(0));
    assert_eq!(seen(SEEN_STEP_MS), Some(SEEN_STEP_MS));
}
