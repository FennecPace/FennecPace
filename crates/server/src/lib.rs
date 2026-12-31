//! The FennecPace server: keeps the records of [`fennecpace_sync::protocol`] for several
//! accounts and hands them to their devices.
//!
//! - [`keys`]: how the data of an account is locked, and why only its user can open it.
//! - [`store`]: accounts, devices and records in one SQLite file.
//! - [`api`]: the requests of the app.
//! - [`backup`]: backups of the whole server, and putting one back.
//! - [`log`]: what happened, for `docker logs` and the web page.
//! - [`manage`]: when backups are made, and the state of the server.
//! - [`web`]: the web page for accounts and backups, and what it asks for.
//! - [`tls`]: the server's own certificate.

pub mod api;
pub mod backup;
pub mod keys;
pub mod log;
pub mod manage;
pub mod store;
pub mod tls;
pub mod web;

use fennecpace_sync::protocol::ErrorCode;

/// The version: a build before a release names its commit, as in the app
/// (`packaging/version.sh`).
pub const VERSION: &str = match option_env!("FENNECPACE_VERSION_LABEL") {
    Some(label) if !label.is_empty() => label,
    _ => env!("CARGO_PKG_VERSION"),
};

/// What can go wrong.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    /// Refused, with what the app is told.
    #[error("refused: {0:?}")]
    Refused(ErrorCode),
    /// The database.
    #[error("the database: {0}")]
    Database(#[from] rusqlite::Error),
    /// Encryption or random numbers: a wrong key, or damaged data.
    #[error("encryption failed")]
    Crypto,
    /// Reading or writing data.
    #[error("{0}")]
    Io(#[from] std::io::Error),
    /// The database is from a newer server.
    #[error("the data is from a newer FennecPace server (version {0}); update this one")]
    Newer(i64),
}

impl From<ErrorCode> for Error {
    fn from(code: ErrorCode) -> Self {
        Self::Refused(code)
    }
}
