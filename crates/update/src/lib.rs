//! The update checker of FennecPace, without I/O.
//!
//! The app asks the project's release feed for the newest release, compares its version with
//! the running one, and on the user's tap downloads the file for this kind of installation,
//! checks it against the release's signed `SHA256SUMS` and puts it in place. This crate holds every
//! decision of that; the app does the HTTP requests, the file work and the hand-over to the
//! system installer behind small interfaces of its own.
//!
//! - [`version`]: release tags against the running version (semantic versioning).
//! - [`release`]: the release feed's JSON, read with limits.
//! - [`asset`]: the kind of installation ([`Kind`], decided from facts passed in) and the file
//!   of a release that fits it.
//! - [`signature`]: the signature of `SHA256SUMS`, checked with the release keys built into
//!   the app ([`signature::verified`]).
//! - [`sums`]: `SHA256SUMS` and the one place that decides whether a downloaded file is trusted
//!   ([`sums::trusted`]), which takes only sums whose signature was checked.
//! - [`url`]: which URLs may be fetched: HTTPS to the feed's and the download hosts only.
//! - [`checker`]: the schedule and the states (events in, effects out, time passed in).
//!
//! Nothing about the user or the device is sent: a request carries only a generic
//! `User-Agent` ([`user_agent`]).

pub mod asset;
pub mod checker;
pub mod release;
pub mod signature;
pub mod sums;
pub mod url;
pub mod version;

pub use asset::Kind;
pub use checker::{Checker, Effect, Input, Status};
pub use release::{Asset, Release};

use std::time::Duration;

/// The repository whose releases are the updates.
pub const REPOSITORY: &str = "FennecPace/FennecPace";

/// Where the release feed is asked. One constant; [`ENV_URL`] replaces it for tests.
pub const API_BASE: &str = "https://api.github.com";

/// Environment variable that replaces [`API_BASE`] (tests run a local server). Only an
/// `https://` URL or `http://127.0.0.1:<port>` is taken; see [`url::Policy::from_env`].
pub const ENV_URL: &str = "FENNECPACE_UPDATE_URL";

/// Time between two automatic checks while the app runs.
pub const INTERVAL: Duration = Duration::from_secs(2 * 60 * 60);

/// Longest wait after failed checks: the wait doubles from [`INTERVAL`] up to this.
pub const MAX_BACKOFF: Duration = Duration::from_secs(24 * 60 * 60);

/// Largest answer of the release feed that is read.
pub const MAX_FEED_BYTES: u64 = 1024 * 1024;

/// Largest `SHA256SUMS` that is read.
pub const MAX_SUMS_BYTES: u64 = 64 * 1024;

/// Largest download: every package is far below (tens of megabytes).
pub const MAX_DOWNLOAD_BYTES: u64 = 400 * 1024 * 1024;

/// Name of the checksum file of a release.
pub const SUMS_NAME: &str = "SHA256SUMS";

pub use signature::{MAX_SIGNATURE_BYTES, SIGNATURE_NAME};

/// The only thing a request says about its sender.
#[must_use]
pub fn user_agent(version: &str) -> String {
    format!("FennecPace/{version}")
}
