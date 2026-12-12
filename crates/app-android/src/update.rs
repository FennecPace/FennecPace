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
//! "Release page" opens the page through `MainActivity.openUrl` in the system's browser.

use std::path::{Path, PathBuf};

use fennecpace::update::Installer;
use fennecpace_update::Kind;
use fennecpace_update::asset::{self, Facts, Os};
use fennecpace_update::checker::Failure;
use jni::objects::{JObject, JValue};
use jni::{jni_sig, jni_str};
use slint::android::AndroidApp;

/// Hands a checked APK to the system installer.
pub struct ApkInstaller {
    app: AndroidApp,
    staging: Option<PathBuf>,
    kind: Kind,
}

impl std::fmt::Debug for ApkInstaller {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ApkInstaller")
            .field("staging", &self.staging)
            .field("kind", &self.kind)
            .finish_non_exhaustive()
    }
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
        Self { app, staging, kind }
    }
}

/// Calls `MainActivity.<method>(String)` with `text`. Runs on an updater thread.
fn call_with_string(app: &AndroidApp, method: &'static str, text: &str) -> jni::errors::Result<()> {
    let activity = app.activity_as_ptr().cast::<jni::sys::_jobject>();
    jni::JavaVM::singleton()?.attach_current_thread(|env| {
        // SAFETY: as in `android::share_file`: the glue keeps a global reference to the
        // activity until `onDestroy` has been handled, and the controller is shut down before
        // the event loop's thread returns.
        #[allow(
            unsafe_code,
            reason = "the activity is only available as a raw reference"
        )]
        let activity = unsafe { env.as_cast_raw::<JObject>(&activity)? };
        let text = env.new_string(text)?;
        let name = match method {
            "installUpdate" => jni_str!("installUpdate"),
            _ => jni_str!("openUrl"),
        };
        env.call_method(
            &*activity,
            name,
            jni_sig!("(Ljava/lang/String;)V"),
            &[JValue::Object(&text)],
        )?;
        Ok(())
    })
}

impl Installer for ApkInstaller {
    fn kind(&self) -> Kind {
        self.kind
    }

    fn staging(&self) -> Option<PathBuf> {
        self.staging.clone()
    }

    fn apply(&self, staged: &Path, name: &str, _label: &str) -> Result<(), Failure> {
        if self.kind != Kind::Android || !name.ends_with(".apk") {
            return Err(Failure::Failed);
        }
        let path = staged.to_str().ok_or(Failure::Failed)?;
        call_with_string(&self.app, "installUpdate", path).map_err(|_| Failure::Failed)
    }

    fn open_page(&self, url: &str) -> Result<(), String> {
        call_with_string(&self.app, "openUrl", url).map_err(|e| e.to_string())
    }

    fn restart(&self) -> Result<(), String> {
        Err("the system installer restarts the app".to_owned())
    }
}
