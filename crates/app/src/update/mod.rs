//! The update checker's I/O: the release feed over HTTPS, the download and its check, and
//! the platform's way to put an update in place ([`Installer`]).
//!
//! Every decision is in `fennecpace-update`; the model owns its [`Checker`] and turns its
//! effects into [`crate::model::Command::Update`]. The driver runs each request on a thread
//! of its own ([`spawn`]), so a slow or dead network never holds the driver, the UI or the
//! start of the app.
//!
//! Without an [`Installer`] (tests, a platform without one) the app never asks the network:
//! Settings shows the version and nothing else works.
//!
//! [`Checker`]: fennecpace_update::Checker

pub mod desktop;
pub mod files;
pub mod http;
#[cfg(test)]
mod tests;

use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use fennecpace_update::checker::{CheckError, Failure};
use fennecpace_update::release::{self, Asset, Release};
use fennecpace_update::signature::{self, PublicKey};
use fennecpace_update::url::Policy;
use fennecpace_update::{Effect, Kind, sums};

pub use http::{Client, HttpError};

use crate::background::on_own_thread;

/// Name of the folder downloads go to, next to the settings file (desktop) or in the app's
/// files (Android).
pub const STAGING_DIR: &str = "updates";

/// Accept header of a feed request.
const FEED_ACCEPT: &str = "application/vnd.github+json";

/// The version of this build, as the updater compares it.
#[must_use]
pub fn running_version() -> semver::Version {
    fennecpace_update::version::running(
        env!("CARGO_PKG_VERSION"),
        option_env!("FENNECPACE_VERSION_LABEL"),
    )
    .unwrap_or_else(|| semver::Version::new(0, 0, 0))
}

/// The version shown in Settings: `v0.7.0`, or `v0.7.1-pre.4.g8777c2e` for a build between
/// two releases.
#[must_use]
pub fn shown_version() -> String {
    format!("v{}", running_version())
}

/// The version of this build for reports, logs and exported files: the label the packaging
/// gave it (`FENNECPACE_VERSION_LABEL`, from `packaging/version.sh`), else the workspace
/// version. A build between two releases must be told from the release before it.
#[must_use]
pub fn build_version() -> &'static str {
    static VERSION: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    VERSION.get_or_init(|| running_version().to_string())
}

/// What a platform does to put an update in place. Called on an updater thread, never on the
/// UI or the driver thread.
pub trait Installer: Send + Sync + std::fmt::Debug {
    /// How this copy was installed.
    fn kind(&self) -> Kind;

    /// The folder downloads go to (the app's own); `None`: no updates.
    fn staging(&self) -> Option<PathBuf>;

    /// Puts the checked file `staged` (release file `name` of release `label`) in place, or
    /// hands it to the system's installer.
    ///
    /// # Errors
    ///
    /// [`Failure::Damaged`] if the file is not what it should be, [`Failure::Failed`]
    /// otherwise. Either way the installed program is unchanged.
    fn apply(&self, staged: &Path, name: &str, label: &str) -> Result<(), Failure>;

    /// Opens `url` (a release page) in the system's browser.
    ///
    /// # Errors
    ///
    /// Why it could not be opened.
    fn open_page(&self, url: &str) -> Result<(), String>;

    /// Starts the installed (new) program. The app quits afterwards.
    ///
    /// # Errors
    ///
    /// Why it could not be started.
    fn restart(&self) -> Result<(), String>;

    /// An app store installed this copy and updates it: the app asks no release feed and offers
    /// no update itself. Only [`Self::open_page`] is used then.
    fn store_updates(&self) -> bool {
        false
    }
}

/// What the updater thread reports back to the driver.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Report {
    /// The answer of a check.
    Checked(Result<Option<Release>, CheckError>),
    /// Bytes downloaded so far, of `total`.
    Progress(u64, u64),
    /// The download, checked, or why not.
    Downloaded(Result<PathBuf, Failure>),
    /// The apply step.
    Applied(Result<(), Failure>),
    /// The restart was started, or why not.
    Restarted(Result<(), String>),
    /// The release page or the Discord invitation could not be opened.
    PageFailed(String),
}

/// The invitation to the project's Discord server; the README and the help page link it too.
const DISCORD: &str = "https://discord.gg/kYWrNeAkaa";

/// The updater's side of the driver: the platform, the HTTP client and the keys a release
/// must be signed with.
#[derive(Debug, Clone)]
pub struct Updates {
    installer: Arc<dyn Installer>,
    client: Client,
    keys: &'static [PublicKey],
    /// The download that passed its check, and its sum: the only file that is ever applied,
    /// and only while it still has that sum (it may wait on disk until a run is over).
    checked: Arc<Mutex<Option<(PathBuf, sums::Sum)>>>,
}

impl Updates {
    /// Updates through `installer`, with the feed of [`fennecpace_update::ENV_URL`] or the
    /// production one.
    #[must_use]
    pub fn new(installer: Arc<dyn Installer>) -> Self {
        let policy = Policy::from_env(std::env::var(fennecpace_update::ENV_URL).ok().as_deref());
        Self::with_policy(installer, policy)
    }

    /// Updates through `installer` from the feed of `policy`.
    #[must_use]
    pub fn with_policy(installer: Arc<dyn Installer>, policy: Policy) -> Self {
        let agent = fennecpace_update::user_agent(&running_version().to_string());
        Self {
            installer,
            client: Client::new(policy, agent),
            keys: signature::RELEASE_KEYS,
            checked: Arc::default(),
        }
    }

    /// The same, trusting `keys` instead of the project's: tests sign with a key of their own.
    #[cfg(test)]
    fn trusting(mut self, keys: &'static [PublicKey]) -> Self {
        self.keys = keys;
        self
    }

    /// The kind of installation.
    #[must_use]
    pub fn kind(&self) -> Kind {
        self.installer.kind()
    }

    /// An app store updates this copy (see [`Installer::store_updates`]).
    #[must_use]
    pub fn store_updates(&self) -> bool {
        self.installer.store_updates()
    }

    /// The feed's policy.
    #[must_use]
    pub const fn policy(&self) -> &Policy {
        self.client.policy()
    }

    /// Does `effect` on a thread of its own and reports through `report` (from that thread);
    /// the last report always comes. Returns at once.
    pub fn spawn(&self, effect: Effect, report: impl Fn(Report) + Clone + Send + 'static) {
        let this = self.clone();
        let failure = failure_of(&effect);
        let progress = report.clone();
        on_own_thread(
            "fennecpace-update",
            move || this.perform(effect, &progress),
            report,
            move |why| {
                eprintln!("fennecpace: the updater: {why}");
                failure
            },
        );
    }

    /// Opens a release page, on a thread of its own.
    pub fn open_page(&self, url: String, report: impl Fn(Report) + Send + 'static) {
        if self.policy().page_ok(&url) {
            self.browse(url, report);
        }
    }

    /// Opens the invitation to the project's Discord server, on a thread of its own.
    pub fn open_discord(&self, report: impl Fn(Report) + Send + 'static) {
        self.browse(DISCORD.to_owned(), report);
    }

    /// Opens the page of the user's own sync server, on a thread of its own.
    pub fn open_server(&self, url: String, report: impl Fn(Report) + Send + 'static) {
        self.browse(url, report);
    }

    fn browse(&self, url: String, report: impl Fn(Report) + Send + 'static) {
        let installer = Arc::clone(&self.installer);
        on_own_thread(
            "fennecpace-update-page",
            move || installer.open_page(&url),
            move |opened| {
                if let Err(reason) = opened {
                    report(Report::PageFailed(reason));
                }
            },
            Err,
        );
    }

    /// Does `effect` and gives its last report; `progress` gets the ones before it.
    fn perform(&self, effect: Effect, progress: &dyn Fn(Report)) -> Report {
        match effect {
            Effect::Check { url, list } => Report::Checked(check(&self.client, &url, list)),
            Effect::Download {
                file,
                sums,
                signature,
                ..
            } => {
                let from = SignedSums {
                    sums: &sums,
                    signature: &signature,
                    keys: self.keys,
                };
                let result = match self.installer.staging() {
                    Some(dir) => download(&self.client, &file, &from, &dir, &mut |done| {
                        progress(Report::Progress(done, file.size));
                    }),
                    None => Err(Failure::Failed),
                };
                let mut checked = self.checked.lock().unwrap_or_else(PoisonError::into_inner);
                *checked = result.as_ref().ok().cloned();
                drop(checked);
                Report::Downloaded(result.map(|(path, _)| path))
            }
            Effect::Apply {
                staged,
                name,
                label,
            } => {
                let result = if self.still_checked(&staged) {
                    self.installer.apply(&staged, &name, &label)
                } else {
                    let _ = std::fs::remove_file(&staged);
                    Err(Failure::Damaged)
                };
                Report::Applied(result)
            }
            Effect::Restart => Report::Restarted(self.installer.restart()),
        }
    }
}

/// The last report of an `effect` that could not be done at all.
fn failure_of(effect: &Effect) -> Report {
    match effect {
        Effect::Check { .. } => Report::Checked(Err(CheckError::Failed)),
        Effect::Download { .. } => Report::Downloaded(Err(Failure::Failed)),
        Effect::Apply { .. } => Report::Applied(Err(Failure::Failed)),
        Effect::Restart => Report::Restarted(Err("the new version did not start".to_owned())),
    }
}

impl Updates {
    /// Whether `staged` is the download that was checked, unchanged since.
    fn still_checked(&self, staged: &Path) -> bool {
        let checked = self
            .checked
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        checked.is_some_and(|(path, sum)| {
            path == staged && sum_of_file(staged).is_ok_and(|now| now == sum)
        })
    }
}

/// The SHA-256 of the file at `path`.
fn sum_of_file(path: &Path) -> std::io::Result<sums::Sum> {
    let mut file = std::fs::File::open(path)?;
    let mut hasher = sums::Hasher::new();
    let mut buffer = vec![0u8; 64 * 1024];
    loop {
        match file.read(&mut buffer) {
            Ok(0) => return Ok(hasher.finish()),
            Ok(n) => hasher.update(&buffer[..n]),
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
            Err(e) => return Err(e),
        }
    }
}

/// Asks the feed at `url` (a list if `list`).
///
/// # Errors
///
/// [`CheckError::RateLimited`] for a refusal for now (403 or 429 with the rate limit used
/// up), [`CheckError::Failed`] for anything else but "no release" (404), which is `Ok(None)`.
pub fn check(client: &Client, url: &str, list: bool) -> Result<Option<Release>, CheckError> {
    match client.fetch(url, FEED_ACCEPT, fennecpace_update::MAX_FEED_BYTES) {
        Ok(body) if list => release::parse_newest(&body).map_err(|_| CheckError::Failed),
        Ok(body) => release::parse_one(&body)
            .map(Some)
            .map_err(|_| CheckError::Failed),
        Err(HttpError::Status { code: 404, .. }) => Ok(None),
        Err(HttpError::Status {
            code: 403 | 429,
            retry_after,
            rate_limited: true,
        }) => Err(CheckError::RateLimited { retry_after }),
        Err(_) => Err(CheckError::Failed),
    }
}

/// Writes through to a file and hashes what it writes. Fails the write once `cancel` is set.
struct Hashing<'a> {
    file: &'a mut std::fs::File,
    hasher: sums::Hasher,
    cancel: Option<&'a AtomicBool>,
}

impl Write for Hashing<'_> {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        if self.cancel.is_some_and(|c| c.load(Ordering::Relaxed)) {
            // Not `Interrupted`: `write_all` would try that again for ever.
            return Err(std::io::Error::other("cancelled"));
        }
        let n = self.file.write(buf)?;
        self.hasher.update(&buf[..n]);
        Ok(n)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        self.file.flush()
    }
}

/// Where the sums of a release come from and whose signature makes them trusted.
#[derive(Debug, Clone, Copy)]
pub struct SignedSums<'a> {
    /// The release's `SHA256SUMS`.
    pub sums: &'a Asset,
    /// The release's `SHA256SUMS.asc`.
    pub signature: &'a Asset,
    /// The keys one of which must have signed the sums.
    pub keys: &'a [PublicKey],
}

/// Downloads `file` of a release into `dir` and checks it: the release's sums against their
/// signature first (before anything big is fetched), then the file against the sums. Returns
/// the checked file and its sum. Nothing installed is touched.
///
/// # Errors
///
/// [`Failure::Damaged`]: the sums are not signed by one of the keys, or the file does not
/// match them, is not listed, was cut short or is bigger than allowed (the partial file is
/// removed). [`Failure::Failed`]: the network or the disk failed, or a link is not one of the
/// release's.
pub fn download(
    client: &Client,
    file: &Asset,
    from: &SignedSums<'_>,
    dir: &Path,
    progress: &mut dyn FnMut(u64),
) -> Result<(PathBuf, sums::Sum), Failure> {
    let (sums, signature) = (from.sums, from.signature);
    let policy = client.policy();
    if !policy.asset_ok(&file.url, &file.name)
        || !policy.asset_ok(&sums.url, &sums.name)
        || !policy.asset_ok(&signature.url, &signature.name)
    {
        return Err(Failure::Failed);
    }
    // Only a plain file name is written: no folder in it.
    if file.name.contains(['/', '\\']) || file.name.starts_with('.') {
        return Err(Failure::Failed);
    }
    if file.size > fennecpace_update::MAX_DOWNLOAD_BYTES {
        return Err(Failure::Damaged);
    }
    let small = |asset: &Asset, max: u64| {
        client
            .fetch(&asset.url, "text/plain", max)
            .map_err(|e| match e {
                HttpError::TooBig => Failure::Damaged,
                _ => Failure::Failed,
            })
    };
    let listed = small(sums, fennecpace_update::MAX_SUMS_BYTES)?;
    let signed_by = small(signature, fennecpace_update::MAX_SIGNATURE_BYTES)?;
    let signed_by = String::from_utf8(signed_by).map_err(|_| Failure::Damaged)?;
    let listed =
        signature::verified(&listed, &signed_by, from.keys).map_err(|_| Failure::Damaged)?;
    std::fs::create_dir_all(dir).map_err(|_| Failure::Failed)?;
    let part = dir.join(format!("{}.part", file.name));
    let done = dir.join(&file.name);
    let result =
        fetch_to(client, &file.url, file.size, &part, None, progress).and_then(|(size, digest)| {
            sums::trusted(&listed, &file.name, &digest, size, file.size)
                .map_err(|_| Failure::Damaged)?;
            std::fs::rename(&part, &done).map_err(|_| Failure::Failed)?;
            Ok(digest)
        });
    match result {
        Ok(digest) => Ok((done, digest)),
        Err(failure) => {
            let _ = std::fs::remove_file(&part);
            Err(failure)
        }
    }
}

/// Downloads `url` (at most `max` bytes) into the file `part`, synced to disk, and returns its
/// size and SHA-256. The one download of the app: updates and the voices of the voice cues.
/// The caller checks the result and removes `part` on any failure. A set `cancel` stops the
/// download at the next block.
///
/// # Errors
///
/// [`Failure::Damaged`]: cut short or bigger than `max`. [`Failure::Failed`]: the network,
/// the disk, a refused URL, or cancelled.
pub fn fetch_to(
    client: &Client,
    url: &str,
    max: u64,
    part: &Path,
    cancel: Option<&AtomicBool>,
    progress: &mut dyn FnMut(u64),
) -> Result<(u64, sums::Sum), Failure> {
    let mut out = std::fs::File::create(part).map_err(|_| Failure::Failed)?;
    let mut hashing = Hashing {
        file: &mut out,
        hasher: sums::Hasher::new(),
        cancel,
    };
    let size = client
        .download(url, max, &mut hashing, progress)
        .map_err(|e| match e {
            HttpError::TooBig | HttpError::Cut(_) => Failure::Damaged,
            _ => Failure::Failed,
        })?;
    let digest = hashing.hasher.finish();
    out.sync_all().map_err(|_| Failure::Failed)?;
    Ok((size, digest))
}

/// Removes the files in the staging folder `dir` (downloads of an earlier session). Folders
/// in it are left alone.
pub fn clear_staging(dir: &Path) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.filter_map(Result::ok) {
        if entry.file_type().is_ok_and(|t| t.is_file()) {
            let _ = std::fs::remove_file(entry.path());
        }
    }
}
