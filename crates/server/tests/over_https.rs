//! Two devices and the server, over HTTPS as in use.

#![expect(
    clippy::expect_used,
    clippy::panic,
    reason = "test code: a failed expectation is a failed test"
)]

use std::net::TcpListener;
use std::sync::atomic::{AtomicU32, Ordering};

use axum_server::tls_rustls::RustlsConfig;
use fennecpace_server::{api, keys::second_factor, manage::Manage, store::Store, tls};
use fennecpace_sync::protocol::{
    Changes, DeviceInfo, ErrorCode, Key, PairingCode, Refusal, Registered, Session, Write,
    WriteResponse, Written, kind,
};
use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::Value;
use ureq::tls::{Certificate, RootCerts, TlsConfig};

struct Client {
    agent: ureq::Agent,
    base: String,
}

impl Client {
    fn post<A: DeserializeOwned>(
        &self,
        path: &str,
        token: Option<&str>,
        request: &impl Serialize,
    ) -> Result<A, (u16, ErrorCode)> {
        let mut call = self.agent.post(format!("{}{path}", self.base));
        if let Some(token) = token {
            call = call.header("Authorization", format!("Bearer {token}"));
        }
        let body = serde_json::to_vec(request).expect("json");
        let mut answer = call.send(&body[..]).expect("answered");
        let text = answer.body_mut().read_to_string().expect("text");
        if answer.status().is_success() {
            Ok(serde_json::from_str(&text).expect("the answer"))
        } else {
            let refusal: Refusal = serde_json::from_str(&text).expect("a refusal");
            Err((answer.status().as_u16(), refusal.error))
        }
    }
}

/// A server on a free port, and a client that trusts its certificate.
#[expect(
    deprecated,
    reason = "ring everywhere, as in the app: the other provider needs a C build system"
)]
fn start(setup: &str, store: Store, manage: Manage) -> Client {
    static NUMBER: AtomicU32 = AtomicU32::new(0);
    let number = NUMBER.fetch_add(1, Ordering::Relaxed);
    let dir =
        std::env::temp_dir().join(format!("fennecpace-https-{}-{number}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("folder");
    let identity = tls::identity(&dir).expect("certificate");
    let again = tls::identity(&dir).expect("certificate");
    assert_eq!(identity.fingerprint, again.fingerprint, "made once");
    let pem = std::fs::read(dir.join("certificate.pem")).expect("pem");
    std::fs::remove_dir_all(&dir).expect("removed");

    let listener = TcpListener::bind("127.0.0.1:0").expect("port");
    listener.set_nonblocking(true).expect("nonblocking");
    let port = listener.local_addr().expect("address").port();
    let app = api::router(api::Shared::new(store, setup, manage));
    std::thread::spawn(move || {
        tokio::runtime::Runtime::new()
            .expect("runtime")
            .block_on(async {
                axum_server::from_tcp_rustls(listener, RustlsConfig::from_config(identity.config))
                    .expect("listening")
                    .serve(app.into_make_service())
                    .await
                    .expect("served");
            });
    });
    // The certificate names "fennecpace": the address in the test is not checked by name here,
    // as the app does not either; it compares the fingerprint.
    let roots = RootCerts::new_with_certs(&[Certificate::from_pem(&pem).expect("certificate")]);
    let tls = TlsConfig::builder()
        .root_certs(roots)
        .disable_verification(true)
        .unversioned_rustls_crypto_provider(std::sync::Arc::new(
            rustls::crypto::ring::default_provider(),
        ))
        .build();
    let agent = ureq::Agent::config_builder()
        .tls_config(tls)
        .http_status_as_error(false)
        .build()
        .into();
    Client {
        agent,
        base: format!("https://127.0.0.1:{port}/v1"),
    }
}

fn device(name: &str) -> DeviceInfo {
    DeviceInfo {
        name: name.to_owned(),
        platform: "linux".to_owned(),
        install: None,
    }
}

#[test]
fn a_desktop_registers_adds_a_phone_and_both_see_the_same() {
    let client = start(
        "SETUPCODE",
        Store::in_memory().expect("store"),
        Manage::default(),
    );
    let register = |invite: &str| {
        serde_json::json!({
            "invite": invite, "username": "ada", "password": "Two bananas & 1 kiwi",
            "device": device("desktop"),
        })
    };
    assert_eq!(
        client
            .post::<Registered>("/register", None, &register("WRONG"))
            .err(),
        Some((410, ErrorCode::CodeExpired))
    );
    let desktop = client
        .post::<Registered>("/register", None, &register("setup-code"))
        .unwrap_or_else(|e| panic!("registered: {e:?}"))
        .session;
    assert!(desktop.admin);
    let none = serde_json::json!({});
    let code: PairingCode = client
        .post("/pairing/new", Some(&desktop.token), &none)
        .unwrap_or_else(|e| panic!("a code: {e:?}"));
    let phone: Session = client
        .post(
            "/pairing/use",
            None,
            &serde_json::json!({"code": code.code, "device": device("phone")}),
        )
        .unwrap_or_else(|e| panic!("added: {e:?}"));

    let empty: Changes = client
        .post(
            "/changes",
            Some(&desktop.token),
            &serde_json::json!({"since": 0}),
        )
        .expect("changes");
    let write = Write {
        key: Key::new(kind::WORKOUT, "a1"),
        base_rev: 0,
        changed_ms: 1,
        body: Some("hills".to_owned()),
    };
    let stored: WriteResponse = client
        .post(
            "/write",
            Some(&desktop.token),
            &serde_json::json!({"epoch": empty.epoch, "writes": [write]}),
        )
        .expect("written");
    assert_eq!(stored.results, [Written::Stored(1)]);
    let page: Changes = client
        .post(
            "/changes",
            Some(&phone.token),
            &serde_json::json!({"since": 0}),
        )
        .expect("changes");
    assert_eq!(page.records[0].body.as_deref(), Some("hills"));

    // Without a token, with a wrong one, and with nonsense.
    for token in [None, Some("nobody")] {
        assert_eq!(
            client.post::<Changes>("/changes", token, &none).err(),
            Some((401, ErrorCode::SignedOut))
        );
    }
    assert_eq!(
        client
            .post::<Changes>("/changes", Some(&phone.token), &none)
            .err(),
        Some((400, ErrorCode::BadRequest))
    );
}

/// Six digits of the authenticator app for this secret, now.
fn digits(secret: &str) -> String {
    let (mut bytes, mut bits, mut held) = (Vec::new(), 0, 0_u32);
    for letter in secret.bytes() {
        let value = match letter {
            b'A'..=b'Z' => letter - b'A',
            _ => letter - b'2' + 26,
        };
        held = held << 5 | u32::from(value);
        bits += 5;
        if bits >= 8 {
            bits -= 8;
            bytes.push(u8::try_from(held >> bits & 0xff).expect("a byte"));
        }
    }
    second_factor::code_at(&bytes, api::now_ms() / 1000 / second_factor::STEP)
}

#[test]
fn an_administrator_with_a_second_factor_backs_up_and_restores_in_the_browser() {
    let dir = std::env::temp_dir().join(format!("fennecpace-web-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("folder");
    let client = start(
        "SETUPCODE",
        Store::open(&dir.join("fennecpace.db")).expect("store"),
        Manage {
            data: dir.clone(),
            folder: dir.clone(),
            passphrase: Some("a long passphrase".to_owned()),
            ..Manage::default()
        },
    );
    let none = serde_json::json!({});
    let register = |invite: &str, name: &str| -> Registered {
        client
            .post(
                "/register",
                None,
                &serde_json::json!({
                    "invite": invite, "username": name, "password": "Two bananas & 1 kiwi",
                    "device": {"name": "Browser", "platform": "web"},
                }),
            )
            .unwrap_or_else(|e| panic!("{name}: {e:?}"))
    };
    let ada = register("SETUPCODE", "ada").session.token;
    let bearer = format!("Bearer {ada}");
    let ada = Some(ada.as_str());
    let refused = Some((403, ErrorCode::NotAllowed));

    client
        .post::<Value>("/admin/status", ada, &none)
        .expect("an administrator with a password only");
    let factor: Value = client
        .post("/second-factor/new", ada, &none)
        .expect("a secret");
    let code = digits(factor["secret"].as_str().expect("secret"));
    client
        .post::<Value>(
            "/second-factor/confirm",
            ada,
            &serde_json::json!({"code": code}),
        )
        .expect("switched on");

    let invite: String = client.post("/admin/invite", ada, &none).expect("invite");
    let picture: Value = client
        .post(
            "/web/picture",
            ada,
            &serde_json::json!({"invite": {"code": invite, "address": "https://nas.local"}}),
        )
        .expect("a picture");
    assert_eq!(
        picture["text"],
        format!("fennecpace://join?1/{invite}/-/https://nas.local")
    );
    let bob = register(&invite, "bob").session.token;
    let shown: String = client
        .post("/admin/backup/passphrase", ada, &none)
        .expect("shown");
    assert_eq!(shown, "a long passphrase");
    let rules: Value = client.post("/password-rules", None, &none).expect("rules");
    assert_eq!(rules["length"], 12);
    assert_eq!(
        client
            .post::<Value>("/admin/password-rules", Some(&bob), &rules)
            .err(),
        refused
    );
    client
        .post::<Value>("/admin/password-rules", ada, &rules)
        .expect("saved");
    for path in [
        "/admin/status",
        "/admin/invite",
        "/admin/backup/new",
        "/admin/backup/passphrase",
        "/admin/backup/delete",
        "/admin/backup/download",
        "/admin/backup/upload",
    ] {
        assert_eq!(
            client.post::<Value>(path, Some(&bob), &none).err(),
            refused,
            "{path}"
        );
        assert_eq!(
            client.post::<Value>(path, None, &none).err(),
            Some((401, ErrorCode::SignedOut)),
            "{path}"
        );
    }

    let name: String = client.post("/admin/backup/new", ada, &none).expect("made");
    let status: Value = client.post("/admin/status", ada, &none).expect("status");
    assert_eq!(status["backups"][0]["name"], name);
    let bob_id = status["accounts"][1]["id"].clone();
    let count = |after: &str| {
        let status: Value = client.post("/admin/status", ada, &none).expect("status");
        assert_eq!(
            status["accounts"].as_array().map(Vec::len),
            Some(if after == "deleted" { 1 } else { 2 }),
            "{after}"
        );
    };
    let delete = || {
        client
            .post::<Value>(
                "/admin/account/delete",
                ada,
                &serde_json::json!({"id": bob_id}),
            )
            .expect("deleted");
        count("deleted");
    };
    delete();
    client
        .post::<Value>(
            "/admin/backup/restore",
            ada,
            &serde_json::json!({"name": name}),
        )
        .expect("restored");
    count("restored from the list");

    // The same from a file, as on a new server.
    delete();
    let file = std::fs::read(dir.join(&name)).expect("the backup");
    let upload = |bytes: &[u8]| {
        let status = client
            .agent
            .post(format!("{}/admin/backup/upload", client.base))
            .header("Authorization", &bearer)
            .send(bytes)
            .expect("answered")
            .status();
        assert!(status.is_success());
    };
    let restore = serde_json::json!({"passphrase": ""});
    upload(&file[..file.len() - 1]);
    assert_eq!(
        client
            .post::<Value>("/admin/backup/restore", ada, &restore)
            .err(),
        Some((400, ErrorCode::BackupUnreadable))
    );
    count("deleted");
    upload(&file);
    client
        .post::<Value>("/admin/backup/restore", ada, &restore)
        .expect("restored");
    count("restored from a file");
    std::fs::remove_dir_all(&dir).expect("removed");
}

#[test]
fn the_page_runs_nothing_but_its_own_files() {
    let client = start(
        "SETUPCODE",
        Store::in_memory().expect("store"),
        Manage::default(),
    );
    let root = client.base.trim_end_matches("/v1");
    for (path, kind) in [
        ("/", "text/html"),
        ("/page.css", "text/css"),
        ("/page.js", "text/javascript"),
        ("/icon.svg", "image/svg+xml"),
    ] {
        let answer = client
            .agent
            .get(format!("{root}{path}"))
            .call()
            .expect("answered");
        let header = |name: &str| {
            answer
                .headers()
                .get(name)
                .and_then(|v| v.to_str().ok())
                .unwrap_or_default()
                .to_owned()
        };
        assert!(answer.status().is_success(), "{path}");
        assert!(header("content-type").starts_with(kind), "{path}");
        assert!(header("content-security-policy").contains("script-src 'self'"));
    }
}
