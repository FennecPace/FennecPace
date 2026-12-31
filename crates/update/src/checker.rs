//! The schedule and the states of the update checker: events in, effects out, time passed in.
//!
//! - A check runs at start (the first [`Input::Tick`]) and then every [`INTERVAL`] while the
//!   app runs, only while the user's switch is on. "Check now" runs one at any time.
//! - A failed check waits longer each time: [`INTERVAL`], doubled per failure up to
//!   [`MAX_BACKOFF`], or longer if the feed asked for it. Only one check is under way at a
//!   time; nothing is retried at once.
//! - A failed or empty automatic check changes nothing on screen; after "Check now" it says
//!   "Could not check for updates."
//! - An update is downloaded and applied only on the user's tap ([`Input::UpdateNow`]) and
//!   never while the app says it is blocked (a run is open or the belt moves). A download that
//!   finishes while blocked waits for the next tap.

use std::path::PathBuf;
use std::time::Duration;

use semver::Version;

use crate::asset::{self, Kind};
use crate::release::{Asset, Release};
use crate::url::Policy;
use crate::{INTERVAL, MAX_BACKOFF};

/// What the status line says.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Status {
    /// Nothing checked yet (or only quietly failed).
    Unknown,
    /// A check is under way.
    Checking,
    /// The newest release is not newer than this version.
    UpToDate,
    /// The last "Check now" got no answer, or no release.
    CouldNotCheck,
    /// A newer release is out.
    Available,
    /// The update is being downloaded.
    Downloading {
        /// 0 to 100.
        percent: u8,
    },
    /// Downloaded and checked; waits for a tap (the run that blocked it is over).
    Ready,
    /// The downloaded update is being put in place.
    Installing,
    /// Put in place; the app has to be started again.
    Installed,
    /// Handed to the system's installer or the setup program.
    Handed,
    /// The download did not match `SHA256SUMS` (or was cut, or too big). Nothing was changed.
    Damaged,
    /// The update failed otherwise. Nothing was changed.
    Failed,
}

/// Why a check failed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CheckError {
    /// No answer, an error status, an unreadable answer.
    Failed,
    /// The feed refused for now (rate limit); it may say how long to wait.
    RateLimited {
        /// The wait it asked for.
        retry_after: Option<Duration>,
    },
}

/// Why a download or the apply step failed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Failure {
    /// The file is not the one listed (sum, size, cut, too big, not the expected archive).
    Damaged,
    /// Anything else: network, disk, the installer did not start.
    Failed,
}

/// One event for the checker.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Input {
    /// Time passed: `now` is the time since the app started (monotonic).
    Tick(Duration),
    /// The user's switch "Check for updates".
    SetEnabled(bool),
    /// "Check now".
    CheckNow,
    /// The answer to [`Effect::Check`]: the release found (`None`: the feed has none).
    Checked(Result<Option<Release>, CheckError>),
    /// "Update now" (or "Restart", once installed). `blocked`: a run is open or the belt moves.
    UpdateNow {
        /// Nothing may be installed now.
        blocked: bool,
    },
    /// Bytes of the download so far.
    Progress {
        /// Received.
        done: u64,
        /// Expected.
        total: u64,
    },
    /// The answer to [`Effect::Download`]: the checked file, ready to apply.
    Downloaded {
        /// Where the trusted file waits.
        result: Result<PathBuf, Failure>,
        /// Nothing may be installed now.
        blocked: bool,
    },
    /// The answer to [`Effect::Apply`].
    Applied(Result<(), Failure>),
}

/// What the app has to do.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Effect {
    /// Ask the feed at `url` (a single release, or a list if `list`), report
    /// [`Input::Checked`].
    Check {
        /// The feed address.
        url: String,
        /// The answer is a list (pre-releases included).
        list: bool,
    },
    /// Download `file`, check `sums` against `signature` ([`crate::signature::verified`]) and
    /// the file against the sums ([`crate::sums::trusted`]), report
    /// [`Input::Progress`] and [`Input::Downloaded`]. Nothing is replaced yet.
    Download {
        /// The release's file for this kind.
        file: Asset,
        /// The release's `SHA256SUMS`.
        sums: Asset,
        /// The release's `SHA256SUMS.asc`, the signature of the sums.
        signature: Asset,
        /// The release's label (`0.7.2`), for the archive's folder name.
        label: String,
    },
    /// Put the checked file in place (or hand it to the installer), report [`Input::Applied`].
    Apply {
        /// The checked file.
        staged: PathBuf,
        /// Its name in the release.
        name: String,
        /// The release's label.
        label: String,
    },
    /// Start the new version and quit.
    Restart,
}

/// The update checker. See the [module documentation](self).
#[derive(Debug, Clone)]
pub struct Checker {
    running: Version,
    kind: Kind,
    policy: Policy,
    enabled: bool,
    now: Duration,
    /// When the next automatic check is due; `None`: at the next tick.
    next: Option<Duration>,
    failures: u32,
    /// A check is under way.
    in_flight: bool,
    /// The check under way was asked for by the user.
    manual: bool,
    /// The status before the check under way, shown again if it fails quietly.
    before: Status,
    status: Status,
    /// The newest release the feed named, newer or not.
    latest: Option<Release>,
    /// The newest release that is newer than this version.
    offer: Option<Release>,
    /// A checked download waiting to be applied.
    staged: Option<PathBuf>,
}

impl Checker {
    /// A checker for this running version and kind of installation, with the user's switch.
    #[must_use]
    pub fn new(running: Version, kind: Kind, policy: Policy, enabled: bool) -> Self {
        Self {
            running,
            kind,
            policy,
            enabled,
            now: Duration::ZERO,
            next: None,
            failures: 0,
            in_flight: false,
            manual: false,
            before: Status::Unknown,
            status: Status::Unknown,
            latest: None,
            offer: None,
            staged: None,
        }
    }

    /// Takes one event; returns what to do.
    pub fn handle(&mut self, input: Input) -> Vec<Effect> {
        let mut out = Vec::new();
        match input {
            Input::Tick(now) => {
                self.now = now;
                if self.enabled && self.idle() && self.next.is_none_or(|due| now >= due) {
                    out.push(self.start_check(false));
                }
            }
            Input::SetEnabled(on) => self.enabled = on,
            Input::CheckNow => {
                if self.idle() {
                    out.push(self.start_check(true));
                }
            }
            Input::Checked(result) => self.checked(result),
            Input::UpdateNow { blocked } => {
                if let Some(effect) = self.update_now(blocked) {
                    out.push(effect);
                }
            }
            Input::Progress { done, total } => {
                if let Status::Downloading { .. } = self.status {
                    let percent = if total == 0 {
                        0
                    } else {
                        (u128::from(done.min(total)) * 100 / u128::from(total)) as u8
                    };
                    self.status = Status::Downloading { percent };
                }
            }
            Input::Downloaded { result, blocked } => {
                if matches!(self.status, Status::Downloading { .. }) {
                    match result {
                        Ok(staged) => {
                            self.staged = Some(staged);
                            self.status = Status::Ready;
                            if let Some(effect) = self.apply(blocked) {
                                out.push(effect);
                            }
                        }
                        Err(failure) => self.status = Self::failed(failure),
                    }
                }
            }
            Input::Applied(result) => {
                if self.status == Status::Installing {
                    self.staged = None;
                    self.status = match result {
                        Ok(()) if self.kind.needs_restart() => Status::Installed,
                        Ok(()) => Status::Handed,
                        Err(failure) => Self::failed(failure),
                    };
                }
            }
        }
        out
    }

    const fn failed(failure: Failure) -> Status {
        match failure {
            Failure::Damaged => Status::Damaged,
            Failure::Failed => Status::Failed,
        }
    }

    /// Nothing under way: no check, no download, no install, and no restart pending.
    fn idle(&self) -> bool {
        !self.in_flight
            && !matches!(
                self.status,
                Status::Downloading { .. } | Status::Installing | Status::Installed
            )
    }

    fn start_check(&mut self, manual: bool) -> Effect {
        self.in_flight = true;
        self.manual = manual;
        self.before = self.status;
        self.status = Status::Checking;
        // A pre-release build also looks at pre-releases; a release build only at releases.
        let list = !self.running.pre.is_empty();
        Effect::Check {
            url: if list {
                self.policy.list_url()
            } else {
                self.policy.latest_url()
            },
            list,
        }
    }

    fn checked(&mut self, result: Result<Option<Release>, CheckError>) {
        if !self.in_flight {
            return;
        }
        self.in_flight = false;
        let quiet = if self.manual {
            Status::CouldNotCheck
        } else {
            self.before
        };
        match result {
            Ok(Some(release)) => {
                self.failures = 0;
                self.next = Some(self.now.saturating_add(INTERVAL));
                let newer = crate::version::is_newer(&release.version, &self.running)
                    && (!release.prerelease || !self.running.pre.is_empty());
                // A download that waits for its tap is kept while it is still the newest.
                let same = self.offer.as_ref().is_some_and(|o| o.tag == release.tag);
                if !(newer && same) {
                    self.staged = None;
                }
                self.offer = newer.then(|| release.clone());
                self.latest = Some(release);
                self.status = if !newer {
                    Status::UpToDate
                } else if self.staged.is_some() {
                    Status::Ready
                } else {
                    Status::Available
                };
            }
            Ok(None) => {
                self.failures = 0;
                self.next = Some(self.now.saturating_add(INTERVAL));
                self.status = quiet;
            }
            Err(error) => {
                self.failures = self.failures.saturating_add(1);
                let doubled = INTERVAL
                    .saturating_mul(1u32 << self.failures.saturating_sub(1).min(16))
                    .min(MAX_BACKOFF);
                let asked = match error {
                    CheckError::RateLimited {
                        retry_after: Some(wait),
                    } => wait.min(MAX_BACKOFF),
                    CheckError::RateLimited { retry_after: None } | CheckError::Failed => {
                        Duration::ZERO
                    }
                };
                self.next = Some(self.now.saturating_add(doubled.max(asked)));
                self.status = quiet;
            }
        }
    }

    /// The offered release's file, sums and signature for this kind, if it has them all.
    fn files(&self) -> Option<(&Release, asset::Picked<'_>)> {
        let offer = self.offer.as_ref()?;
        if !self.kind.updates_in_place() {
            return None;
        }
        let picked = asset::pick(offer, self.kind)?;
        self.policy
            .asset_ok(&picked.file.url, &picked.file.name)
            .then_some((offer, picked))
    }

    /// The offered release lacks the signature of its sums: it is shown, never installed.
    fn unsigned(&self) -> bool {
        self.offer
            .as_ref()
            .is_some_and(|offer| offer.asset(crate::SIGNATURE_NAME).is_none())
    }

    fn update_now(&mut self, blocked: bool) -> Option<Effect> {
        if blocked {
            return None;
        }
        if self.status == Status::Installed {
            return Some(Effect::Restart);
        }
        if !self.can_update(false) {
            return None;
        }
        // Also after a check that failed in between: what was downloaded and checked is still
        // there, and gone (`None`) once it was applied or a newer release is out.
        if self.staged.is_some() {
            return self.apply(false);
        }
        let (release, picked) = self.files()?;
        let effect = Effect::Download {
            file: picked.file.clone(),
            sums: picked.sums.clone(),
            signature: picked.signature.clone(),
            label: release.label().to_owned(),
        };
        self.status = Status::Downloading { percent: 0 };
        Some(effect)
    }

    fn apply(&mut self, blocked: bool) -> Option<Effect> {
        if blocked {
            return None;
        }
        let staged = self.staged.clone()?;
        let (release, picked) = self.files()?;
        let effect = Effect::Apply {
            staged,
            name: picked.file.name.clone(),
            label: release.label().to_owned(),
        };
        self.status = Status::Installing;
        Some(effect)
    }

    /// The status line's state.
    #[must_use]
    pub const fn status(&self) -> Status {
        self.status
    }

    /// The user's switch.
    #[must_use]
    pub const fn enabled(&self) -> bool {
        self.enabled
    }

    /// The kind of installation.
    #[must_use]
    pub const fn kind(&self) -> Kind {
        self.kind
    }

    /// The offered (newer) release.
    #[must_use]
    pub const fn offer(&self) -> Option<&Release> {
        self.offer.as_ref()
    }

    /// When the next automatic check is due (time since start); `None`: at the next tick.
    #[must_use]
    pub const fn next_check(&self) -> Option<Duration> {
        self.next
    }

    /// The page "Release page" opens: the offered release's, else the newest one's. Only a
    /// page inside the repository.
    #[must_use]
    pub fn page(&self) -> Option<&str> {
        self.offer
            .as_ref()
            .or(self.latest.as_ref())
            .map(|r| r.page.as_str())
            .filter(|p| self.policy.page_ok(p))
    }

    /// "Check now" does something.
    #[must_use]
    pub fn can_check(&self) -> bool {
        self.idle()
    }

    /// "Update now" does something now (or "Restart", see [`Self::restart_offered`]).
    #[must_use]
    pub fn can_update(&self, blocked: bool) -> bool {
        if blocked {
            return false;
        }
        match self.status {
            Status::Installed | Status::Ready => true,
            Status::Checking | Status::Downloading { .. } | Status::Installing => false,
            Status::Unknown
            | Status::UpToDate
            | Status::CouldNotCheck
            | Status::Available
            | Status::Handed
            | Status::Damaged
            | Status::Failed => self.files().is_some(),
        }
    }

    /// The update is in place and "Restart" replaces "Update now".
    #[must_use]
    pub fn restart_offered(&self) -> bool {
        self.status == Status::Installed
    }

    /// The status line.
    #[must_use]
    pub fn line(&self) -> String {
        let version = self
            .offer
            .as_ref()
            .map(|r| crate::version::shown(&r.version))
            .unwrap_or_default();
        match self.status {
            Status::Unknown => String::new(),
            Status::Checking => "Checking…".to_owned(),
            Status::UpToDate => "Up to date.".to_owned(),
            Status::CouldNotCheck => "Could not check for updates.".to_owned(),
            Status::Available => format!("Version {version} is available."),
            Status::Downloading { percent } => format!("Downloading… {percent} %"),
            Status::Ready => format!("Version {version} is downloaded."),
            Status::Installing => "Installing…".to_owned(),
            Status::Installed => format!("Version {version} is installed."),
            Status::Handed => "Finish in the installer.".to_owned(),
            Status::Damaged => "The download was damaged.".to_owned(),
            Status::Failed => "The update failed.".to_owned(),
        }
    }

    /// The line under it: what stands in the way, or what comes next. Empty: nothing.
    #[must_use]
    pub fn note(&self, blocked: bool) -> String {
        let text = match self.status {
            Status::Damaged | Status::Failed => "Nothing was changed.",
            Status::Installed if blocked => "Finish the run first.",
            Status::Installed => "Restart to use it.",
            Status::Checking | Status::Downloading { .. } | Status::Installing => "",
            _ if self.offer.is_none() => "",
            _ => match self.kind {
                Kind::SystemPackage => {
                    "Get the new package from the release page or your package manager."
                }
                Kind::ReadOnly => "The program folder cannot be written.",
                Kind::Unsupported => "No file for this system.",
                _ if self.unsigned() => "This release is not signed.",
                _ if self.files().is_none() => "No file for this system.",
                _ if blocked => "Finish the run first.",
                _ => "",
            },
        };
        text.to_owned()
    }
}

#[cfg(test)]
mod tests {
    #![allow(
        clippy::expect_used,
        clippy::panic,
        reason = "test code: a failed expectation is a failed test"
    )]

    use super::*;
    use crate::release::parse_one;

    const MIN: Duration = Duration::from_secs(60);

    fn release(tag: &str) -> Release {
        let label = tag.trim_start_matches('v');
        let body = format!(
            r#"{{"tag_name":"{tag}","html_url":"https://github.com/FennecPace/FennecPace/releases/tag/{tag}",
               "prerelease":{},"assets":[
               {{"name":"fennecpace-{label}-linux-x86_64.tar.gz","size":10,
                 "browser_download_url":"https://github.com/FennecPace/FennecPace/releases/download/{tag}/fennecpace-{label}-linux-x86_64.tar.gz"}},
               {{"name":"SHA256SUMS","size":100,
                 "browser_download_url":"https://github.com/FennecPace/FennecPace/releases/download/{tag}/SHA256SUMS"}},
               {{"name":"SHA256SUMS.asc","size":228,
                 "browser_download_url":"https://github.com/FennecPace/FennecPace/releases/download/{tag}/SHA256SUMS.asc"}}]}}"#,
            tag.contains('-')
        );
        parse_one(body.as_bytes()).expect("release")
    }

    fn checker(kind: Kind) -> Checker {
        Checker::new(Version::new(0, 7, 0), kind, Policy::default(), true)
    }

    fn is_check(effects: &[Effect]) -> bool {
        matches!(effects, [Effect::Check { .. }])
    }

    /// A checker that found `tag`.
    fn found(kind: Kind, tag: &str) -> Checker {
        let mut c = checker(kind);
        assert!(is_check(&c.handle(Input::Tick(Duration::ZERO))));
        c.handle(Input::Checked(Ok(Some(release(tag)))));
        c
    }

    #[test]
    fn it_checks_at_start_and_then_every_two_hours() {
        let mut c = checker(Kind::LinuxArchive);
        let first = c.handle(Input::Tick(Duration::ZERO));
        assert_eq!(
            first,
            vec![Effect::Check {
                url: "https://api.github.com/repos/FennecPace/FennecPace/releases/latest"
                    .to_owned(),
                list: false
            }]
        );
        assert_eq!(c.status(), Status::Checking);
        // One check at a time.
        assert!(c.handle(Input::Tick(MIN)).is_empty());
        assert!(c.handle(Input::CheckNow).is_empty());
        c.handle(Input::Checked(Ok(Some(release("v0.7.0")))));
        assert_eq!(c.status(), Status::UpToDate);
        assert!(c.handle(Input::Tick(INTERVAL)).is_empty());
        assert!(is_check(&c.handle(Input::Tick(INTERVAL + MIN))));
    }

    #[test]
    fn nothing_is_checked_while_switched_off() {
        let mut c = Checker::new(
            Version::new(0, 7, 0),
            Kind::LinuxArchive,
            Policy::default(),
            false,
        );
        assert!(c.handle(Input::Tick(Duration::ZERO)).is_empty());
        assert!(c.handle(Input::Tick(INTERVAL * 5)).is_empty());
        // Switched on: the check is due at once.
        c.handle(Input::SetEnabled(true));
        assert!(is_check(&c.handle(Input::Tick(INTERVAL * 5))));
        c.handle(Input::Checked(Ok(None)));
        c.handle(Input::SetEnabled(false));
        assert!(c.handle(Input::Tick(INTERVAL * 100)).is_empty());
    }

    #[test]
    fn check_now_works_with_the_switch_off_and_says_when_it_failed() {
        let mut c = Checker::new(
            Version::new(0, 7, 0),
            Kind::LinuxArchive,
            Policy::default(),
            false,
        );
        assert!(is_check(&c.handle(Input::CheckNow)));
        c.handle(Input::Checked(Err(CheckError::Failed)));
        assert_eq!(c.status(), Status::CouldNotCheck);
        assert_eq!(c.line(), "Could not check for updates.");
        // No release at all (the feed answered 404) says the same after a manual check.
        c.handle(Input::CheckNow);
        c.handle(Input::Checked(Ok(None)));
        assert_eq!(c.status(), Status::CouldNotCheck);
    }

    #[test]
    fn an_automatic_check_fails_quietly() {
        let mut c = checker(Kind::LinuxArchive);
        c.handle(Input::Tick(Duration::ZERO));
        c.handle(Input::Checked(Ok(None)));
        assert_eq!(c.status(), Status::Unknown);
        assert_eq!(c.line(), "");
        c.handle(Input::Tick(INTERVAL));
        c.handle(Input::Checked(Err(CheckError::Failed)));
        assert_eq!(c.status(), Status::Unknown);
    }

    #[test]
    fn failures_back_off_up_to_a_day() {
        let mut c = checker(Kind::LinuxArchive);
        let mut now = Duration::ZERO;
        let mut waits = Vec::new();
        for _ in 0..7 {
            assert!(is_check(&c.handle(Input::Tick(now))), "due at {now:?}");
            c.handle(Input::Checked(Err(CheckError::Failed)));
            let due = c.next_check().expect("scheduled");
            waits.push((due - now).as_secs() / 3600);
            // Not a moment before.
            assert!(c.handle(Input::Tick(due - MIN)).is_empty());
            now = due;
        }
        assert_eq!(waits, vec![2, 4, 8, 16, 24, 24, 24]);
        // A success resets the wait.
        c.handle(Input::Tick(now));
        c.handle(Input::Checked(Ok(Some(release("v0.7.0")))));
        assert_eq!(c.next_check(), Some(now + INTERVAL));
    }

    #[test]
    fn a_rate_limit_waits_as_long_as_asked() {
        let mut c = checker(Kind::LinuxArchive);
        c.handle(Input::Tick(Duration::ZERO));
        c.handle(Input::Checked(Err(CheckError::RateLimited {
            retry_after: Some(INTERVAL * 3),
        })));
        assert_eq!(c.next_check(), Some(INTERVAL * 3));
        c.handle(Input::Tick(INTERVAL * 3));
        c.handle(Input::Checked(Err(CheckError::RateLimited {
            retry_after: Some(Duration::from_secs(10 * 24 * 3600)),
        })));
        assert_eq!(c.next_check(), Some(INTERVAL * 3 + MAX_BACKOFF));
    }

    #[test]
    fn a_newer_release_is_offered() {
        let c = found(Kind::LinuxArchive, "v0.7.2");
        assert_eq!(c.status(), Status::Available);
        assert_eq!(c.line(), "Version 0.7.2 is available.");
        assert!(c.can_update(false));
        assert_eq!(
            c.page(),
            Some("https://github.com/FennecPace/FennecPace/releases/tag/v0.7.2")
        );
        assert_eq!(c.note(false), "");
    }

    #[test]
    fn an_equal_or_older_release_is_up_to_date() {
        for tag in ["v0.7.0", "v0.6.0"] {
            let c = found(Kind::LinuxArchive, tag);
            assert_eq!(c.status(), Status::UpToDate);
            assert!(!c.can_update(false));
            // Its page still opens.
            assert!(c.page().is_some());
        }
    }

    #[test]
    fn a_release_build_ignores_pre_releases_and_a_pre_release_build_asks_the_list() {
        let c = found(Kind::LinuxArchive, "v0.8.0-rc.1");
        assert_eq!(c.status(), Status::UpToDate);
        let mut pre = Checker::new(
            Version::parse("0.7.0-rc.1").expect("version"),
            Kind::LinuxArchive,
            Policy::default(),
            true,
        );
        let effects = pre.handle(Input::Tick(Duration::ZERO));
        assert!(
            matches!(&effects[..], [Effect::Check { list: true, url }] if url.contains("/releases?"))
        );
        pre.handle(Input::Checked(Ok(Some(release("v0.7.0-rc.2")))));
        assert_eq!(pre.status(), Status::Available);
    }

    #[test]
    fn update_now_downloads_then_applies_then_offers_restart() {
        let mut c = found(Kind::LinuxArchive, "v0.7.2");
        let effects = c.handle(Input::UpdateNow { blocked: false });
        let [
            Effect::Download {
                file,
                sums,
                signature,
                label,
            },
        ] = &effects[..]
        else {
            panic!("{effects:?}");
        };
        assert_eq!(file.name, "fennecpace-0.7.2-linux-x86_64.tar.gz");
        assert_eq!(sums.name, "SHA256SUMS");
        assert_eq!(signature.name, "SHA256SUMS.asc");
        assert_eq!(label, "0.7.2");
        c.handle(Input::Progress {
            done: 42,
            total: 100,
        });
        assert_eq!(c.line(), "Downloading… 42 %");
        // No second download, no check meanwhile.
        assert!(c.handle(Input::UpdateNow { blocked: false }).is_empty());
        assert!(c.handle(Input::CheckNow).is_empty());
        let effects = c.handle(Input::Downloaded {
            result: Ok(PathBuf::from("/tmp/staged")),
            blocked: false,
        });
        assert!(
            matches!(&effects[..], [Effect::Apply { name, .. }] if name == "fennecpace-0.7.2-linux-x86_64.tar.gz")
        );
        assert_eq!(c.status(), Status::Installing);
        c.handle(Input::Applied(Ok(())));
        assert_eq!(c.status(), Status::Installed);
        assert!(c.restart_offered());
        assert_eq!(c.note(false), "Restart to use it.");
        // No automatic check after an install: the next start checks.
        assert!(c.handle(Input::Tick(INTERVAL * 10)).is_empty());
        assert_eq!(
            c.handle(Input::UpdateNow { blocked: false }),
            vec![Effect::Restart]
        );
    }

    #[test]
    fn a_run_blocks_install_and_restart() {
        let mut c = found(Kind::LinuxArchive, "v0.7.2");
        assert!(!c.can_update(true));
        assert_eq!(c.note(true), "Finish the run first.");
        assert!(c.handle(Input::UpdateNow { blocked: true }).is_empty());
        assert_eq!(c.status(), Status::Available);
        // A download that ends while a run started waits for the next tap.
        c.handle(Input::UpdateNow { blocked: false });
        let effects = c.handle(Input::Downloaded {
            result: Ok(PathBuf::from("/tmp/staged")),
            blocked: true,
        });
        assert!(effects.is_empty());
        assert_eq!(c.status(), Status::Ready);
        assert!(c.handle(Input::UpdateNow { blocked: true }).is_empty());
        assert!(matches!(
            &c.handle(Input::UpdateNow { blocked: false })[..],
            [Effect::Apply { .. }]
        ));
        c.handle(Input::Applied(Ok(())));
        assert!(c.handle(Input::UpdateNow { blocked: true }).is_empty());
        assert_eq!(c.note(true), "Finish the run first.");
    }

    #[test]
    fn a_waiting_download_outlives_a_check_until_a_newer_release_is_out() {
        let mut c = found(Kind::LinuxArchive, "v0.7.2");
        c.handle(Input::UpdateNow { blocked: false });
        c.handle(Input::Downloaded {
            result: Ok(PathBuf::from("/tmp/staged")),
            blocked: true,
        });
        assert!(is_check(&c.handle(Input::Tick(INTERVAL))));
        c.handle(Input::Checked(Ok(Some(release("v0.7.2")))));
        assert_eq!(c.status(), Status::Ready);
        assert!(is_check(&c.handle(Input::CheckNow)));
        c.handle(Input::Checked(Ok(Some(release("v0.7.3")))));
        assert_eq!(c.status(), Status::Available);
        assert!(matches!(
            &c.handle(Input::UpdateNow { blocked: false })[..],
            [Effect::Download { label, .. }] if label == "0.7.3"
        ));
    }

    #[test]
    fn a_waiting_download_outlives_a_check_that_fails() {
        for answer in [Err(CheckError::Failed), Ok(None)] {
            let mut c = found(Kind::LinuxArchive, "v0.7.2");
            c.handle(Input::UpdateNow { blocked: false });
            c.handle(Input::Downloaded {
                result: Ok(PathBuf::from("/tmp/staged")),
                blocked: true,
            });
            assert!(is_check(&c.handle(Input::CheckNow)));
            // Not while the check runs.
            assert!(c.handle(Input::UpdateNow { blocked: false }).is_empty());
            c.handle(Input::Checked(answer));
            assert_eq!(c.status(), Status::CouldNotCheck);
            assert!(matches!(
                &c.handle(Input::UpdateNow { blocked: false })[..],
                [Effect::Apply { staged, .. }] if staged == &PathBuf::from("/tmp/staged")
            ));
            // Applying it failed: the next try downloads again instead of using the same file.
            c.handle(Input::Applied(Err(Failure::Damaged)));
            assert!(matches!(
                &c.handle(Input::UpdateNow { blocked: false })[..],
                [Effect::Download { .. }]
            ));
        }
    }

    #[test]
    fn a_damaged_download_changes_nothing() {
        let mut c = found(Kind::LinuxArchive, "v0.7.2");
        c.handle(Input::UpdateNow { blocked: false });
        let effects = c.handle(Input::Downloaded {
            result: Err(Failure::Damaged),
            blocked: false,
        });
        assert!(effects.is_empty(), "nothing is applied");
        assert_eq!(c.status(), Status::Damaged);
        assert_eq!(c.line(), "The download was damaged.");
        assert_eq!(c.note(false), "Nothing was changed.");
        // It may be tried again.
        assert!(c.can_update(false));
    }

    #[test]
    fn kinds_without_an_in_place_update_only_get_the_page() {
        for (kind, note) in [
            (
                Kind::SystemPackage,
                "Get the new package from the release page or your package manager.",
            ),
            (Kind::ReadOnly, "The program folder cannot be written."),
            (Kind::Unsupported, "No file for this system."),
            (Kind::AppImage, "No file for this system."),
        ] {
            let mut c = found(kind, "v0.7.2");
            assert_eq!(c.status(), Status::Available);
            assert!(!c.can_update(false), "{kind:?}");
            assert_eq!(c.note(false), note, "{kind:?}");
            assert!(c.handle(Input::UpdateNow { blocked: false }).is_empty());
            assert!(c.page().is_some());
        }
    }

    #[test]
    fn a_release_without_a_signature_is_shown_and_never_installed() {
        let mut c = found(Kind::LinuxArchive, "v0.7.2");
        c.offer = c.offer.take().map(|mut r| {
            r.assets.retain(|a| a.name != "SHA256SUMS.asc");
            r
        });
        assert_eq!(c.status(), Status::Available);
        assert!(!c.can_update(false));
        assert_eq!(c.note(false), "This release is not signed.");
        assert!(c.handle(Input::UpdateNow { blocked: false }).is_empty());
        assert!(c.page().is_some());
    }

    #[test]
    fn a_handed_install_may_be_tried_again() {
        let mut c = found(Kind::Android, "v0.7.2");
        // The test release has no APK.
        assert!(!c.can_update(false));
        let mut c2 = found(Kind::LinuxArchive, "v0.7.2");
        c2.kind = Kind::WindowsSetup;
        c2.offer = c2.offer.take().map(|mut r| {
            r.assets[0].name = "fennecpace-0.7.2-windows-x86_64-setup.exe".to_owned();
            r.assets[0].url = format!(
                "https://github.com/FennecPace/FennecPace/releases/download/v0.7.2/{}",
                r.assets[0].name
            );
            r
        });
        c2.handle(Input::UpdateNow { blocked: false });
        c2.handle(Input::Downloaded {
            result: Ok(PathBuf::from("/tmp/setup.exe")),
            blocked: false,
        });
        c2.handle(Input::Applied(Ok(())));
        assert_eq!(c2.status(), Status::Handed);
        assert!(!c2.restart_offered());
        assert!(c2.can_update(false));
        c.handle(Input::CheckNow);
    }

    #[test]
    fn an_asset_link_off_the_release_hosts_is_not_downloaded() {
        let mut c = found(Kind::LinuxArchive, "v0.7.2");
        if let Some(r) = c.offer.as_mut() {
            r.assets[0].url = "https://example.com/fennecpace-0.7.2-linux-x86_64.tar.gz".to_owned();
        }
        assert!(!c.can_update(false));
        assert!(c.handle(Input::UpdateNow { blocked: false }).is_empty());
    }

    #[test]
    fn a_late_answer_is_ignored() {
        let mut c = checker(Kind::LinuxArchive);
        c.handle(Input::Checked(Ok(Some(release("v0.7.2")))));
        assert_eq!(c.status(), Status::Unknown);
        c.handle(Input::Applied(Ok(())));
        assert_eq!(c.status(), Status::Unknown);
    }

    #[test]
    fn progress_is_clamped() {
        let mut c = found(Kind::LinuxArchive, "v0.7.2");
        c.handle(Input::UpdateNow { blocked: false });
        c.handle(Input::Progress {
            done: 500,
            total: 100,
        });
        assert_eq!(c.status(), Status::Downloading { percent: 100 });
        c.handle(Input::Progress { done: 5, total: 0 });
        assert_eq!(c.status(), Status::Downloading { percent: 0 });
        c.handle(Input::Progress {
            done: u64::MAX,
            total: u64::MAX,
        });
        assert_eq!(c.status(), Status::Downloading { percent: 100 });
    }
}
