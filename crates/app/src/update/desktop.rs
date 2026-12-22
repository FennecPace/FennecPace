//! Updates on Linux and Windows.
//!
//! The kind of installation is found at start ([`Desktop::detect`]):
//!
//! - Windows, the setup program's uninstaller (`unins000.exe`) next to the program: the new
//!   setup program is started; the app quits so it can replace the files.
//! - Windows from the zip, Linux from the `.tar.gz`: the program files are replaced in place
//!   ([`super::files`]); "Restart" starts the new program.
//! - Linux AppImage (`$APPIMAGE`): that file is replaced, runnable; "Restart" starts it.
//! - Linux under `/usr` (a `.deb`, `.rpm` or Arch package): nothing is replaced. The package
//!   manager updates it; root is never asked for.
//!
//! Leftovers of an earlier update are removed at start. Nothing here runs a shell: programs
//! are started with their arguments as a list.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;

use fennecpace_update::Kind;
use fennecpace_update::asset::{self, Facts, Os};
use fennecpace_update::checker::Failure;

use super::{Installer, files};

/// Name of the setup program's uninstaller next to the program (Windows).
const UNINSTALLER: &str = "unins000.exe";

/// Name of the probe file that tells whether a folder can be written.
const PROBE: &str = ".fennecpace-write-check";

/// The desktop's updater, if this system has one: Linux and Windows.
#[must_use]
pub fn platform(staging: Option<PathBuf>) -> Option<Arc<dyn Installer>> {
    if cfg!(any(target_os = "linux", target_os = "windows")) {
        Some(Arc::new(Desktop::detect(staging)))
    } else {
        None
    }
}

/// Updates of this program on a desktop.
#[derive(Debug, Clone)]
pub struct Desktop {
    kind: Kind,
    /// The running program file.
    exe: Option<PathBuf>,
    /// The AppImage file, for [`Kind::AppImage`].
    appimage: Option<PathBuf>,
    staging: Option<PathBuf>,
}

/// Whether files can be created in `dir` (a probe file is written and removed).
fn writable(dir: &Path) -> bool {
    let probe = dir.join(PROBE);
    let ok = std::fs::write(&probe, b"").is_ok();
    let _ = std::fs::remove_file(&probe);
    ok
}

impl Desktop {
    /// Finds out how this program was installed, and removes leftovers of an earlier update
    /// and old downloads in `staging`.
    #[must_use]
    pub fn detect(staging: Option<PathBuf>) -> Self {
        let exe = std::env::current_exe()
            .ok()
            .map(|p| p.canonicalize().unwrap_or(p));
        #[cfg(target_os = "linux")]
        let appimage = crate::appimage::own();
        #[cfg(not(target_os = "linux"))]
        let appimage: Option<PathBuf> = None;
        let dir = appimage
            .as_deref()
            .or(exe.as_deref())
            .and_then(Path::parent)
            .map(Path::to_path_buf);
        let under_usr = exe.as_deref().is_some_and(|e| e.starts_with("/usr"));
        let facts = Facts {
            os: Os::of(std::env::consts::OS),
            arch: std::env::consts::ARCH,
            exe: exe.as_deref(),
            appimage: appimage.as_deref(),
            uninstaller: exe
                .as_deref()
                .and_then(Path::parent)
                .is_some_and(|d| d.join(UNINSTALLER).is_file()),
            // A system package's folder is not probed.
            writable: !under_usr && dir.as_deref().is_some_and(writable),
        };
        let kind = asset::kind(&facts);
        let this = Self {
            kind,
            exe,
            appimage,
            staging,
        };
        this.clean_up();
        this
    }

    /// A desktop updater of a known kind (tests).
    #[must_use]
    pub const fn new(
        kind: Kind,
        exe: Option<PathBuf>,
        appimage: Option<PathBuf>,
        staging: Option<PathBuf>,
    ) -> Self {
        Self {
            kind,
            exe,
            appimage,
            staging,
        }
    }

    fn program_dir(&self) -> Option<&Path> {
        self.exe.as_deref().and_then(Path::parent)
    }

    fn clean_up(&self) {
        match self.kind {
            Kind::WindowsArchive | Kind::LinuxArchive | Kind::WindowsSetup => {
                if let Some(dir) = self.program_dir() {
                    files::clean_up(dir, files::names(self.kind));
                }
            }
            Kind::AppImage => {
                if let (Some(dir), Some(name)) = (
                    self.appimage.as_deref().and_then(Path::parent),
                    self.appimage
                        .as_deref()
                        .and_then(Path::file_name)
                        .and_then(|n| n.to_str()),
                ) {
                    files::clean_up(dir, &[name]);
                }
            }
            Kind::SystemPackage | Kind::Android | Kind::ReadOnly | Kind::Unsupported => {}
        }
        if let Some(staging) = &self.staging {
            super::clear_staging(staging);
        }
    }

    /// The program "Restart" starts.
    fn restart_target(&self) -> Option<PathBuf> {
        match self.kind {
            Kind::AppImage => self.appimage.clone(),
            Kind::WindowsArchive | Kind::LinuxArchive => self
                .program_dir()
                .map(|dir| dir.join(files::program(self.kind))),
            _ => None,
        }
    }
}

impl Installer for Desktop {
    fn kind(&self) -> Kind {
        self.kind
    }

    fn staging(&self) -> Option<PathBuf> {
        self.staging.clone()
    }

    fn apply(&self, staged: &Path, name: &str, label: &str) -> Result<(), Failure> {
        let result = match self.kind {
            Kind::WindowsSetup => {
                if !name.ends_with("-setup.exe") {
                    return Err(Failure::Failed);
                }
                // The setup program asks the user and replaces the files once the app quits.
                return Command::new(staged)
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .spawn()
                    .map(drop)
                    .map_err(|_| Failure::Failed);
            }
            Kind::WindowsArchive | Kind::LinuxArchive => {
                let dir = self.program_dir().ok_or(Failure::Failed)?;
                files::apply_archive(staged, self.kind, label, dir)
            }
            Kind::AppImage => {
                let target = self.appimage.as_deref().ok_or(Failure::Failed)?;
                files::replace_file(staged, target)
            }
            Kind::SystemPackage | Kind::Android | Kind::ReadOnly | Kind::Unsupported => {
                Err(Failure::Failed)
            }
        };
        let _ = std::fs::remove_file(staged);
        result
    }

    fn open_page(&self, url: &str) -> Result<(), String> {
        let mut command = if cfg!(windows) {
            let mut c = Command::new("rundll32.exe");
            c.arg("url.dll,FileProtocolHandler").arg(url);
            c
        } else {
            let mut c = Command::new("xdg-open");
            c.arg(url);
            c
        };
        let status = command
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .map_err(|e| e.to_string())?;
        if status.success() {
            Ok(())
        } else {
            Err(format!("the browser could not be started ({status})"))
        }
    }

    fn restart(&self) -> Result<(), String> {
        let target = self
            .restart_target()
            .ok_or_else(|| "nothing to start".to_owned())?;
        Command::new(target)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .map(drop)
            .map_err(|e| e.to_string())
    }
}

#[cfg(test)]
mod tests {
    #![allow(
        clippy::expect_used,
        reason = "test code: a failed expectation is a failed test"
    )]

    use super::*;

    #[test]
    fn a_system_package_or_an_unknown_kind_is_never_changed() {
        let dir =
            std::env::temp_dir().join(format!("fennecpace-update-desktop-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("dir");
        let staged = dir.join("staged");
        std::fs::write(&staged, b"x").expect("staged");
        for kind in [Kind::SystemPackage, Kind::ReadOnly, Kind::Unsupported] {
            let desktop =
                Desktop::new(kind, Some(PathBuf::from("/usr/bin/fennecpace")), None, None);
            assert_eq!(desktop.apply(&staged, "x", "0.7.2"), Err(Failure::Failed));
            assert!(desktop.restart().is_err());
        }
        // The setup kind starts only a setup program.
        let setup = Desktop::new(Kind::WindowsSetup, None, None, None);
        assert_eq!(
            setup.apply(&staged, "fennecpace-0.7.2-windows-x86_64.zip", "0.7.2"),
            Err(Failure::Failed)
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
