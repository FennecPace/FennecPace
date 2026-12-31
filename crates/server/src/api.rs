//! What the app asks for: the protocol of [`fennecpace_sync::protocol`] over HTTP.

use std::sync::{Arc, Mutex, PoisonError};
use std::time::{SystemTime, UNIX_EPOCH};

use axum::Router;
use axum::body::Bytes;
use axum::extract::{DefaultBodyLimit, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use fennecpace_sync::protocol::{
    BASE, ChangesRequest, Code, ErrorCode, MAX_MESSAGE_BYTES, NewPassword, Recover, Refusal,
    Register, RemoveDevice, RenameDevice, SignIn, UsePairing, WriteRequest,
};
use serde::Serialize;
use serde::de::DeserializeOwned;

use crate::Error;
use crate::manage::Manage;
use crate::store::{Signed, Store};

/// The store, shared by all requests. One at a time: SQLite writes one at a time anyway, and a
/// household does not notice.
#[derive(Clone)]
pub struct Shared {
    store: Arc<Mutex<Store>>,
    /// The code of the first start, while there is no account.
    setup: Arc<str>,
    pub(crate) manage: Arc<Manage>,
}

impl Shared {
    /// Around `store`; `setup` is the code that makes the first account.
    #[must_use]
    pub fn new(store: Store, setup: &str, manage: Manage) -> Self {
        Self {
            store: Arc::new(Mutex::new(store)),
            setup: setup.into(),
            manage: Arc::new(manage),
        }
    }

    /// Runs `work` with the store, off the threads that serve requests.
    ///
    /// # Errors
    ///
    /// What `work` returns.
    pub async fn with<T: Send + 'static>(
        &self,
        work: impl FnOnce(&mut Store, u64) -> Result<T, Error> + Send + 'static,
    ) -> Result<T, Error> {
        let store = Arc::clone(&self.store);
        tokio::task::spawn_blocking(move || {
            let mut store = store.lock().unwrap_or_else(PoisonError::into_inner);
            work(&mut store, now_ms())
        })
        .await
        .map_err(|_| Error::from(ErrorCode::Internal))?
    }
}

/// Unix milliseconds.
#[must_use]
pub fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .ok()
        .and_then(|since| u64::try_from(since.as_millis()).ok())
        .unwrap_or(0)
}

impl IntoResponse for Error {
    fn into_response(self) -> Response {
        let error = match self {
            Self::Refused(code) => code,
            other => {
                crate::log::error(&other.to_string());
                ErrorCode::Internal
            }
        };
        let status = match error {
            ErrorCode::WrongCredentials | ErrorCode::SecondFactor | ErrorCode::SignedOut => {
                StatusCode::UNAUTHORIZED
            }
            ErrorCode::Locked | ErrorCode::NotAllowed | ErrorCode::SecondFactorMissing => {
                StatusCode::FORBIDDEN
            }
            ErrorCode::CodeExpired => StatusCode::GONE,
            ErrorCode::NameTaken | ErrorCode::OtherEpoch => StatusCode::CONFLICT,
            ErrorCode::TooManyTries => StatusCode::TOO_MANY_REQUESTS,
            ErrorCode::TooBig => StatusCode::PAYLOAD_TOO_LARGE,
            ErrorCode::Internal => StatusCode::INTERNAL_SERVER_ERROR,
            ErrorCode::BadRequest | ErrorCode::BackupUnreadable | ErrorCode::Unknown => {
                StatusCode::BAD_REQUEST
            }
        };
        (status, json(&Refusal { error })).into_response()
    }
}

fn json(value: &impl Serialize) -> Response {
    match serde_json::to_vec(value) {
        Ok(body) => (
            [
                (header::CONTENT_TYPE, "application/json"),
                (header::CACHE_CONTROL, "no-store"),
            ],
            body,
        )
            .into_response(),
        Err(_) => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
    }
}

fn read<T: DeserializeOwned>(body: &Bytes) -> Result<T, Error> {
    serde_json::from_slice(body).map_err(|_| ErrorCode::BadRequest.into())
}

pub(crate) type Answer = Result<Response, Error>;

/// A request anyone may send.
pub(crate) async fn open<T: DeserializeOwned, A: Serialize + Send + 'static>(
    shared: Shared,
    body: Bytes,
    work: impl FnOnce(&mut Store, T, u64) -> Result<A, Error> + Send + 'static,
) -> Answer {
    let answer = shared
        .with(move |store, now| work(store, read(&body)?, now))
        .await?;
    Ok(json(&answer))
}

/// A request of a signed-in device whose account has the second factor the server may ask for.
pub(crate) async fn signed<T: DeserializeOwned, A: Serialize + Send + 'static>(
    shared: Shared,
    headers: HeaderMap,
    body: Bytes,
    work: impl FnOnce(&mut Store, Signed, T, u64) -> Result<A, Error> + Send + 'static,
) -> Answer {
    enrolling(shared, headers, body, |store, who, request, now| {
        if store.lacks_second_factor(&who)? {
            return Err(ErrorCode::SecondFactorMissing.into());
        }
        work(store, who, request, now)
    })
    .await
}

/// A request of any signed-in device: only what setting up a second factor needs, and
/// signing out or leaving.
pub(crate) async fn enrolling<T: DeserializeOwned, A: Serialize + Send + 'static>(
    shared: Shared,
    headers: HeaderMap,
    body: Bytes,
    work: impl FnOnce(&mut Store, Signed, T, u64) -> Result<A, Error> + Send + 'static,
) -> Answer {
    let answer = shared
        .with(move |store, now| {
            let who = sender(store, &headers, now)?;
            work(store, who, read(&body)?, now)
        })
        .await?;
    Ok(json(&answer))
}

/// The signed-in device that sent a request with these headers.
pub(crate) fn sender(store: &Store, headers: &HeaderMap, now: u64) -> Result<Signed, Error> {
    let token = headers
        .get(header::AUTHORIZATION)
        .and_then(|value| value.to_str().ok()?.strip_prefix("Bearer "))
        .ok_or(ErrorCode::SignedOut)?;
    store.signed(token, now)
}

/// A request without content still sends `{}`.
#[derive(serde::Deserialize)]
pub(crate) struct Nothing {}

/// One route: `$path => |store, who, request: Type, now| answer`, with `who` for a signed-in
/// device only.
macro_rules! routes {
    ($(open $path:literal: $request:ty => $open:expr;)* $(signed $signed_path:literal: $signed_request:ty => $signed:expr;)* $(enrolling $any_path:literal: $any_request:ty => $any:expr;)*) => {
        Router::new()
            $(.route(&format!("{BASE}{}", $path), post(
                |State(shared): State<Shared>, body: Bytes| open::<$request, _>(shared, body, $open),
            )))*
            $(.route(&format!("{BASE}{}", $signed_path), post(
                |State(shared): State<Shared>, headers: HeaderMap, body: Bytes| {
                    signed::<$signed_request, _>(shared, headers, body, $signed)
                },
            )))*
            $(.route(&format!("{BASE}{}", $any_path), post(
                |State(shared): State<Shared>, headers: HeaderMap, body: Bytes| {
                    enrolling::<$any_request, _>(shared, headers, body, $any)
                },
            )))*
    };
}

/// Every route of the protocol.
pub fn router(shared: Shared) -> Router {
    let setup = Arc::clone(&shared.setup);
    routes! {
        open "/sign-in": SignIn => |store, request, now| store.sign_in(&request, now);
        open "/password-rules": Nothing => |store, _, _| store.password_rules();
        open "/recover": Recover => |store, request, now| store.recover(&request, now);
        open "/pairing/use": UsePairing => |store, request, now| {
            store.use_pairing(&request.code, &request.device, now)
        };
        signed "/changes": ChangesRequest => |store, who, request, _| {
            store.changes(&who, request.since)
        };
        signed "/write": WriteRequest => |store, who, request, now| {
            store.write(&who, &request, now)
        };
        signed "/pairing/new": Nothing => |store, who, _, now| store.new_pairing(who, now);
        signed "/devices/rename": RenameDevice => |store, who, request, _| {
            store.rename_device(&who, &request.id, &request.name)
        };
        signed "/password": NewPassword => |store, who, request, _| {
            store.change_password(&who, &request.password)
        };
        signed "/recovery/new": Nothing => |store, who, _, _| store.change_recovery(&who);
        signed "/second-factor/off": Code => |store, who, request, now| {
            store.confirm_second_factor(&who, &request.code, false, now)
        };
        signed "/trash": Nothing => |store, who, _, _| store.trash(&who);
        enrolling "/second-factor/new": Nothing => |store, who, _, _| {
            store.new_second_factor(&who)
        };
        enrolling "/second-factor/confirm": Code => |store, who, request, now| {
            store.confirm_second_factor(&who, &request.code, true, now)
        };
        enrolling "/devices": Nothing => |store, who, _, _| store.devices(&who);
        enrolling "/devices/remove": RemoveDevice => |store, who, request, _| {
            store.remove_device(&who, &request.id)
        };
        enrolling "/account/delete": Nothing => |store, who, _, _| store.delete_own(&who);
    }
    .route(
        &format!("{BASE}/register"),
        post(move |State(shared): State<Shared>, body: Bytes| {
            open::<Register, _>(shared, body, move |store, request, now| {
                let first = crate::keys::same(
                    crate::keys::typed_code(&request.invite).as_bytes(),
                    setup.as_bytes(),
                );
                store.register(&request, first, now)
            })
        }),
    )
    .layer(DefaultBodyLimit::max(MAX_MESSAGE_BYTES))
    .merge(crate::web::routes())
    .with_state(shared)
}
