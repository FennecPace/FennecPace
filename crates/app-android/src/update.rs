//! Updates on Android: the APK of a newer release goes to the system installer.
//!
//! The app's update checker downloads the release's APK into `files/updates/` (the app's own
//! storage; no permission needed) and checks it against `SHA256SUMS` first. Then
//! `MainActivity.installUpdate` hands it to the system installer through the app's
//! `FileProvider` (`res/xml/report_paths.xml` shares `files/updates/` too); the user confirms
//! in the system's dialog. Every build is signed with the one release key, so the new APK
//! installs over this one. The first time, Android asks the user to allow installs from this
//! app (`REQUEST_INSTALL_PACKAGES`); the activity opens that setting instead, and the next tap
//! on "Update now" goes on.
//!
//! The build for an app store (feature `store`) does none of this: the store updates the app,
//! its manifest has no `REQUEST_INSTALL_PACKAGES`, and only pages are opened here.
//!
//! "Release page" opens the page through `MainActivity.openUrl` in the system's browser.

use std::path::{Path, PathBuf};

use fennecpace::update::Installer;
use fennecpace_update::Kind;
use fennecpace_update::asset::{self, Facts, Os};
use fennecpace_update::checker::Failure;
use jni::jni_str;
use slint::android::AndroidApp;

use crate::activity::Activity;

/// Hands a checked APK to the system installer.
#[derive(Debug)]
pub struct ApkInstaller {
    activity: Activity,
    staging: Option<PathBuf>,
    kind: Kind,
}

impl ApkInstaller {
    /// The installer of this app; old downloads in `files/updates/` are removed.
    pub fn new(app: AndroidApp) -> Self {
        let staging = app
            .internal_data_path()
            .map(|dir| dir.join(fennecpace::update::STAGING_DIR));
        if let Some(dir) = &staging {
            fennecpace::update::clear_staging(dir);
        }
        let kind = asset::kind(&Facts {
            os: Os::Android,
            arch: std::env::consts::ARCH,
            exe: None,
            appimage: None,
            uninstaller: false,
            writable: true,
        });
        Self {
            activity: Activity(app),
            staging,
            kind,
        }
    }
}

impl Installer for ApkInstaller {
    fn kind(&self) -> Kind {
        self.kind
    }

    fn staging(&self) -> Option<PathBuf> {
        self.staging.clone()
    }

    fn apply(&self, staged: &Path, name: &str, _label: &str) -> Result<(), Failure> {
        if self.store_updates() || self.kind != Kind::Android || !name.ends_with(".apk") {
            return Err(Failure::Failed);
        }
        let path = staged.to_str().ok_or(Failure::Failed)?;
        self.activity
            .call_with_text(jni_str!("installUpdate"), path)
            .map_err(|_| Failure::Failed)
    }

    fn open_page(&self, url: &str) -> Result<(), String> {
        self.activity
            .call_with_text(jni_str!("openUrl"), url)
            .map_err(|e| e.to_string())
    }

    fn restart(&self) -> Result<(), String> {
        Err("the system installer restarts the app".to_owned())
    }

    fn store_updates(&self) -> bool {
        cfg!(feature = "store")
    }
}
