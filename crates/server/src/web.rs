//! The server's web page: accounts, backups and one's own account in a browser.
//!
//! The page is three files built into the program. It signs in like a device
//! ([`crate::store::WEB`]) and asks for the same things as the app under
//! [`BASE`](fennecpace_sync::protocol::BASE), and for what is here under `/web` and `/admin`.
//! Nothing under `/admin` opens an account's key: an administrator sees names, sizes and times,
//! never what is in another account.

use std::collections::BTreeMap;
use std::sync::Arc;

use axum::Router;
use axum::body::{Body, Bytes};
use axum::extract::{DefaultBodyLimit, State};
use axum::http::{HeaderMap, HeaderValue, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use fennecpace_sync::link::{Link, Purpose, address};
use fennecpace_sync::password::Rules;
use fennecpace_sync::protocol::{BASE, ErrorCode};
use http_body_util::BodyExt as _;
use qrcode::{Color, EcLevel, QrCode};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use tokio::io::AsyncWriteExt as _;
use tokio_util::io::ReaderStream;

use crate::Error;
use crate::api::{Answer, Nothing, Shared, enrolling, open, sender, signed};
use crate::manage::{Failure, Manage, Schedule};
use crate::store::{AccountRow, ChangeLook, Look, Store};

/// Only the page's own files run or load, and no other page can frame it.
const POLICY: &str = "default-src 'none'; script-src 'self'; style-src 'self'; img-src 'self'; \
                      connect-src 'self'; form-action 'none'; base-uri 'none'; \
                      frame-ancestors 'none'";

/// Light modules around a QR code.
const QUIET: usize = 4;

fn file(kind: &'static str, content: &'static str) -> Response {
    (
        [
            (header::CONTENT_TYPE, kind),
            (header::CACHE_CONTROL, "no-cache"),
            (header::CONTENT_SECURITY_POLICY, POLICY),
            (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
            (header::REFERRER_POLICY, "no-referrer"),
        ],
        content,
    )
        .into_response()
}

/// What the page needs before anyone signed in.
#[derive(Serialize)]
struct Start {
    /// There is no account yet.
    new: bool,
    version: &'static str,
}

/// The signed-in account.
#[derive(Serialize)]
struct Me {
    username: String,
    admin: bool,
    second_factor: bool,
    /// Whether the server asks every account for one.
    second_factor_required: bool,
    /// How many records of each kind it has.
    records: BTreeMap<String, u64>,
    /// Its picture, a JPEG file in Base64.
    picture: Option<String>,
    /// How it wants times to be shown.
    look: Look,
}

/// A text to be shown as a QR code: as it is, or the link with a code of this server.
#[derive(Deserialize)]
#[serde(rename_all = "kebab-case")]
enum Shown {
    Text(String),
    Device { code: String, address: String },
    Invite { code: String, address: String },
}

/// A QR code as the path of an SVG picture, `side` modules wide with its light border.
#[derive(Serialize)]
struct Picture {
    text: String,
    side: usize,
    path: String,
}

fn picture(shown: Shown, manage: &Manage) -> Result<Picture, Error> {
    let link = |purpose, code, browser: &str| {
        let address = manage
            .address
            .clone()
            .or_else(|| address(browser))
            .ok_or(ErrorCode::BadRequest)?;
        Ok::<_, Error>(
            Link {
                purpose,
                code,
                fingerprint: manage.fingerprint,
                address,
            }
            .to_text(),
        )
    };
    let text = match shown {
        Shown::Text(text) => text,
        Shown::Device { code, address } => link(Purpose::Device, code, &address)?,
        Shown::Invite { code, address } => link(Purpose::Invite, code, &address)?,
    };
    let code = QrCode::with_error_correction_level(text.as_bytes(), EcLevel::M)
        .map_err(|_| ErrorCode::TooBig)?;
    let width = code.width();
    let mut path = String::new();
    for (at, color) in code.to_colors().into_iter().enumerate() {
        if color == Color::Dark {
            let (x, y) = (at % width + QUIET, at / width + QUIET);
            path.push_str(&format!("M{x} {y}h1v1h-1z"));
        }
    }
    Ok(Picture {
        text,
        side: width + 2 * QUIET,
        path,
    })
}

#[derive(Serialize)]
struct BackupFile {
    name: String,
    bytes: u64,
}

/// The server, for its administrator.
#[derive(Serialize)]
struct Status {
    version: &'static str,
    started_ms: u64,
    now_ms: u64,
    address: Option<String>,
    bytes: u64,
    accounts: Vec<AccountRow>,
    /// Whether a passphrase is set, without which none are made.
    backups_on: bool,
    backups: Vec<BackupFile>,
    failure: Option<Failure>,
    schedule: Schedule,
}

fn status(store: &Store, manage: &Manage, now_ms: u64) -> Result<Status, Error> {
    let failure = manage
        .failure
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clone();
    let (backups, unreadable) = match manage.list() {
        Ok(list) => (list, None),
        Err(error) => (
            Vec::new(),
            manage.passphrase.is_some().then(|| Failure {
                at_ms: now_ms,
                why: error.to_string(),
            }),
        ),
    };
    Ok(Status {
        version: crate::VERSION,
        started_ms: manage.started_ms,
        now_ms,
        address: manage.address.clone(),
        bytes: store.bytes()?,
        accounts: store.accounts()?,
        backups_on: manage.passphrase.is_some(),
        backups: backups
            .into_iter()
            .map(|(name, bytes)| BackupFile { name, bytes })
            .collect(),
        failure: failure.or(unreadable),
        schedule: manage.schedule(store)?,
    })
}

/// What an administrator changes in an account; what is left out stays.
#[derive(Deserialize)]
struct ChangeAccount {
    id: i64,
    admin: Option<bool>,
    locked: Option<bool>,
}

/// Whether every account needs a second factor.
#[derive(Deserialize)]
struct Require {
    on: bool,
}

#[derive(Deserialize)]
struct DeleteAccount {
    id: i64,
}

/// Which backup: one of the list, or the uploaded one.
#[derive(Deserialize)]
struct Which {
    name: Option<String>,
    passphrase: Option<String>,
}

#[derive(Serialize)]
struct Restored {
    /// The backup may have brought another certificate, which is used from the next start.
    restart: bool,
}

type StateOf = State<Shared>;

/// A request of an administrator.
async fn admin<T: DeserializeOwned, A: Serialize + Send + 'static>(
    shared: Shared,
    headers: HeaderMap,
    body: Bytes,
    work: impl FnOnce(&mut Store, &Manage, T, u64) -> Result<A, Error> + Send + 'static,
) -> Answer {
    let manage = Arc::clone(&shared.manage);
    signed(shared, headers, body, move |store, who, request, now| {
        store.managing(&who)?;
        store.act_as(Some(who.name()));
        let answer = work(store, &manage, request, now);
        store.act_as(None);
        answer
    })
    .await
}

/// The same check, for answers and requests that are files.
async fn check_admin(shared: &Shared, headers: HeaderMap) -> Result<(), Error> {
    shared
        .with(move |store, now| {
            let who = sender(store, &headers, now)?;
            store.managing(&who)
        })
        .await
}

async fn download(State(shared): StateOf, headers: HeaderMap, body: Bytes) -> Answer {
    check_admin(&shared, headers).await?;
    let name = serde_json::from_slice::<Which>(&body)
        .ok()
        .and_then(|which| which.name)
        .ok_or(ErrorCode::BadRequest)?;
    let file = tokio::fs::File::open(shared.manage.path_of(&name)?).await?;
    let length = file.metadata().await?.len();
    let mut answer = Body::from_stream(ReaderStream::new(file)).into_response();
    let headers = answer.headers_mut();
    headers.insert(header::CONTENT_LENGTH, length.into());
    headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/octet-stream"),
    );
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    Ok(answer)
}

/// Takes the picture of one's own account: a JPEG file, or nothing to take it away.
async fn own_picture(State(shared): StateOf, headers: HeaderMap, body: Bytes) -> Answer {
    shared
        .with(move |store, now| {
            let who = sender(store, &headers, now)?;
            store.set_picture(&who, &body)
        })
        .await?;
    Ok(axum::Json(()).into_response())
}

/// Takes a backup file for [`Manage::restore`].
async fn upload(State(shared): StateOf, headers: HeaderMap, mut body: Body) -> Answer {
    check_admin(&shared, headers).await?;
    let mut file = tokio::fs::File::create(shared.manage.uploaded()).await?;
    while let Some(frame) = body.frame().await {
        let frame = frame.map_err(|_| ErrorCode::BadRequest)?;
        if let Some(data) = frame.data_ref() {
            file.write_all(data).await?;
        }
    }
    file.sync_all().await?;
    Ok(axum::Json(()).into_response())
}

/// One route: `$path: Type => |store, manage, request, now| answer`, for administrators.
macro_rules! admin_routes {
    ($router:expr; $($path:literal: $request:ty => $work:expr;)*) => {
        $router$(.route(&format!("{BASE}/admin{}", $path), post(
            |State(shared): StateOf, headers: HeaderMap, body: Bytes| {
                admin::<$request, _>(shared, headers, body, $work)
            },
        )))*
    };
}

/// The page and its requests.
pub(crate) fn routes() -> Router<Shared> {
    let page = Router::new()
        .route(
            "/",
            get(|| async { file("text/html; charset=utf-8", include_str!("../web/page.html")) }),
        )
        .route(
            "/page.css",
            get(|| async { file("text/css; charset=utf-8", include_str!("../web/page.css")) }),
        )
        .route(
            "/page.js",
            get(|| async {
                file(
                    "text/javascript; charset=utf-8",
                    include_str!("../web/page.js"),
                )
            }),
        )
        .route(
            "/icon.svg",
            get(|| async { file("image/svg+xml", include_str!("../web/icon.svg")) }),
        )
        .route(
            &format!("{BASE}/web/start"),
            post(|State(shared): StateOf, body: Bytes| {
                open(shared, body, |store, _: Nothing, _| {
                    Ok(Start {
                        new: store.is_new()?,
                        version: crate::VERSION,
                    })
                })
            }),
        )
        .route(
            &format!("{BASE}/web/me"),
            post(|State(shared): StateOf, headers: HeaderMap, body: Bytes| {
                enrolling(shared, headers, body, |store, who, _: Nothing, _| {
                    Ok(Me {
                        username: who.name().to_owned(),
                        admin: who.is_admin(),
                        second_factor: store.has_second_factor(&who)?,
                        second_factor_required: store.second_factor_required()?,
                        records: store.counts(&who)?,
                        picture: store.picture(&who)?,
                        look: store.look(&who)?,
                    })
                })
            }),
        )
        .route(
            &format!("{BASE}/web/picture"),
            post(|State(shared): StateOf, headers: HeaderMap, body: Bytes| {
                let manage = Arc::clone(&shared.manage);
                enrolling(shared, headers, body, move |_, _, shown: Shown, _| {
                    picture(shown, &manage)
                })
            }),
        )
        .route(&format!("{BASE}/web/own-picture"), post(own_picture))
        .route(
            &format!("{BASE}/web/keep"),
            post(|State(shared): StateOf, headers: HeaderMap, body: Bytes| {
                enrolling(shared, headers, body, |store, who, _: Nothing, _| {
                    store.keep(&who)
                })
            }),
        )
        .route(
            &format!("{BASE}/web/look"),
            post(|State(shared): StateOf, headers: HeaderMap, body: Bytes| {
                enrolling(
                    shared,
                    headers,
                    body,
                    |store, who, change: ChangeLook, _| store.change_look(&who, change),
                )
            }),
        )
        .route(&format!("{BASE}/admin/backup/download"), post(download))
        .route(
            &format!("{BASE}/admin/backup/upload"),
            post(upload).layer(DefaultBodyLimit::disable()),
        );
    admin_routes! { page;
        "/status": Nothing => |store, manage, _, now| status(store, manage, now);
        "/log": Nothing => |_, _, _, _| Ok(crate::log::entries());
        "/invite": Nothing => |store, _, _, now| store.invite(now);
        "/account": ChangeAccount => |store, _, change, _| {
            if let Some(admin) = change.admin {
                store.set_admin(change.id, admin)?;
            }
            if let Some(locked) = change.locked {
                store.set_locked(change.id, locked)?;
            }
            Ok(())
        };
        "/account/delete": DeleteAccount => |store, _, account, _| {
            store.delete_account(account.id)
        };
        "/backup/new": Nothing => |store, manage, _, now| manage.back_up(store, now);
        "/backup/passphrase": Nothing => |_, manage, _, _| {
            manage.passphrase.clone().ok_or_else(|| ErrorCode::NotAllowed.into())
        };
        "/backup/delete": Which => |store, manage, which, _| {
            manage.delete(store, which.name.as_deref().unwrap_or_default())
        };
        "/backup/check": Which => |_, manage, which, _| {
            manage.check(which.name.as_deref(), which.passphrase.as_deref())
        };
        "/backup/restore": Which => |store, manage, which, _| {
            manage.restore(store, which.name.as_deref(), which.passphrase.as_deref())?;
            Ok(Restored { restart: manage.fingerprint.is_some() })
        };
        "/require-second-factor": Require => |store, _, request, _| {
            store.require_second_factor(request.on)
        };
        "/password-rules": Rules => |store, _, rules, _| store.set_password_rules(rules);
        "/backup/schedule": Schedule => |store, manage, schedule, _| {
            manage.set_schedule(store, schedule)
        };
    }
}
