//! The kind of installation and the file of a release that fits it.
//!
//! File names as CI publishes them (`packaging/README.md`), with `<label>` the tag without
//! its `v`:
//!
//! | Kind | File |
//! |---|---|
//! | [`Kind::WindowsSetup`] | `fennecpace-<label>-windows-x86_64-setup.exe` |
//! | [`Kind::WindowsArchive`] | `fennecpace-<label>-windows-x86_64.zip` |
//! | [`Kind::LinuxArchive`] | `fennecpace-<label>-linux-x86_64.tar.gz` |
//! | [`Kind::AppImage`] | `fennecpace-<label>-x86_64.AppImage` |
//! | [`Kind::Android`] | `fennecpace-<label>-android-arm64.apk` |
//!
//! A system package (`.deb`, `.rpm`, Arch) is updated by the package manager, never here.

use std::path::Path;

use crate::release::{Asset, Release};

/// How this copy of the app was installed, which decides what "Update now" does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// Windows, by the setup program: the new setup program is started.
    WindowsSetup,
    /// Windows, from the zip: the program files are replaced in place.
    WindowsArchive,
    /// Linux, from the `.tar.gz`: the program files are replaced in place.
    LinuxArchive,
    /// Linux, an AppImage (`$APPIMAGE`): that file is replaced.
    AppImage,
    /// Linux, from a system package (under `/usr`): the package manager updates it.
    SystemPackage,
    /// Android: the APK goes to the system installer.
    Android,
    /// The program's place cannot be written: only the release page is offered.
    ReadOnly,
    /// No file is published for this system (another processor, another system).
    Unsupported,
}

impl Kind {
    /// "Update now" can do something for this kind.
    #[must_use]
    pub const fn updates_in_place(self) -> bool {
        matches!(
            self,
            Self::WindowsSetup
                | Self::WindowsArchive
                | Self::LinuxArchive
                | Self::AppImage
                | Self::Android
        )
    }

    /// After the update the app has to be started again (the files were replaced under it).
    #[must_use]
    pub const fn needs_restart(self) -> bool {
        matches!(
            self,
            Self::WindowsArchive | Self::LinuxArchive | Self::AppImage
        )
    }

    /// The name of this kind's file in the release of `label` (`0.7.2`, `0.7.2-rc.1`).
    #[must_use]
    pub fn file_name(self, label: &str) -> Option<String> {
        match self {
            Self::WindowsSetup => Some(format!("fennecpace-{label}-windows-x86_64-setup.exe")),
            Self::WindowsArchive => Some(format!("fennecpace-{label}-windows-x86_64.zip")),
            Self::LinuxArchive => Some(format!("fennecpace-{label}-linux-x86_64.tar.gz")),
            Self::AppImage => Some(format!("fennecpace-{label}-x86_64.AppImage")),
            Self::Android => Some(format!("fennecpace-{label}-android-arm64.apk")),
            Self::SystemPackage | Self::ReadOnly | Self::Unsupported => None,
        }
    }

    /// The archive's folder (`fennecpace-<label>-linux-x86_64/`), for the archive kinds.
    #[must_use]
    pub fn archive_folder(self, label: &str) -> Option<String> {
        match self {
            Self::WindowsArchive => Some(format!("fennecpace-{label}-windows-x86_64")),
            Self::LinuxArchive => Some(format!("fennecpace-{label}-linux-x86_64")),
            _ => None,
        }
    }
}

/// What is fetched to install a release: its file for this kind of installation, its
/// `SHA256SUMS` and the signature of that.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Picked<'a> {
    /// The release's file for this kind.
    pub file: &'a Asset,
    /// The release's `SHA256SUMS`.
    pub sums: &'a Asset,
    /// The release's `SHA256SUMS.asc`.
    pub signature: &'a Asset,
}

/// The files of `release` for `kind`. `None` if one of the three is missing: nothing is
/// downloaded then. A release without a signature is never installed.
#[must_use]
pub fn pick(release: &Release, kind: Kind) -> Option<Picked<'_>> {
    let label = release.tag.strip_prefix('v').unwrap_or(&release.tag);
    Some(Picked {
        file: release.asset(&kind.file_name(label)?)?,
        sums: release.asset(crate::SUMS_NAME)?,
        signature: release.asset(crate::SIGNATURE_NAME)?,
    })
}

/// The operating system, as far as updates care.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Os {
    /// Windows.
    Windows,
    /// Linux (not Android).
    Linux,
    /// Android.
    Android,
    /// Anything else.
    Other,
}

impl Os {
    /// From `std::env::consts::OS`.
    #[must_use]
    pub fn of(name: &str) -> Self {
        match name {
            "windows" => Self::Windows,
            "linux" => Self::Linux,
            "android" => Self::Android,
            _ => Self::Other,
        }
    }
}

/// What the app found out about itself at start, to decide its [`Kind`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Facts<'a> {
    /// The system.
    pub os: Os,
    /// `std::env::consts::ARCH`.
    pub arch: &'a str,
    /// The running program file (on Linux and Windows).
    pub exe: Option<&'a Path>,
    /// `$APPIMAGE`, if set (Linux).
    pub appimage: Option<&'a Path>,
    /// The setup program's uninstaller lies next to the program (Windows).
    pub uninstaller: bool,
    /// The folder of the program (of the AppImage file, for an AppImage) can be written.
    pub writable: bool,
}

/// The kind of installation these facts describe.
#[must_use]
pub fn kind(facts: &Facts<'_>) -> Kind {
    match facts.os {
        Os::Android => {
            if facts.arch == "aarch64" {
                Kind::Android
            } else {
                Kind::Unsupported
            }
        }
        _ if facts.arch != "x86_64" => Kind::Unsupported,
        Os::Linux => {
            if facts.appimage.is_some() {
                if facts.writable {
                    Kind::AppImage
                } else {
                    Kind::ReadOnly
                }
            } else if facts.exe.is_none_or(|exe| exe.starts_with("/usr")) {
                Kind::SystemPackage
            } else if facts.writable {
                Kind::LinuxArchive
            } else {
                Kind::ReadOnly
            }
        }
        Os::Windows => match (facts.exe.is_some(), facts.uninstaller, facts.writable) {
            (false, _, _) => Kind::ReadOnly,
            (true, true, _) => Kind::WindowsSetup,
            (true, false, true) => Kind::WindowsArchive,
            (true, false, false) => Kind::ReadOnly,
        },
        Os::Other => Kind::Unsupported,
    }
}

#[cfg(test)]
mod tests {
    #![expect(
        clippy::expect_used,
        reason = "test code: a failed expectation is a failed test"
    )]

    use super::*;
    use crate::release::parse_one;

    fn release() -> Release {
        let names = [
            "fennecpace-0.7.2-linux-x86_64.tar.gz",
            "fennecpace_0.7.2_amd64.deb",
            "fennecpace-0.7.2-x86_64.AppImage",
            "fennecpace-0.7.2-1-x86_64.pkg.tar.zst",
            "fennecpace-0.7.2-1.x86_64.rpm",
            "fennecpace-0.7.2-windows-x86_64.zip",
            "fennecpace-0.7.2-windows-x86_64-setup.exe",
            "fennecpace-0.7.2-android-arm64.apk",
            "SHA256SUMS",
            "SHA256SUMS.asc",
        ];
        let assets: Vec<String> = names
            .iter()
            .map(|n| {
                format!(
                    r#"{{"name":"{n}","size":1,"browser_download_url":"https://github.com/r/{n}"}}"#
                )
            })
            .collect();
        let body = format!(
            r#"{{"tag_name":"v0.7.2","html_url":"https://github.com/r","assets":[{}]}}"#,
            assets.join(",")
        );
        parse_one(body.as_bytes()).expect("release")
    }

    #[test]
    fn each_kind_gets_its_file() {
        let r = release();
        for (kind, name) in [
            (
                Kind::WindowsSetup,
                "fennecpace-0.7.2-windows-x86_64-setup.exe",
            ),
            (Kind::WindowsArchive, "fennecpace-0.7.2-windows-x86_64.zip"),
            (Kind::LinuxArchive, "fennecpace-0.7.2-linux-x86_64.tar.gz"),
            (Kind::AppImage, "fennecpace-0.7.2-x86_64.AppImage"),
            (Kind::Android, "fennecpace-0.7.2-android-arm64.apk"),
        ] {
            let picked = pick(&r, kind).expect("a file");
            assert_eq!(picked.file.name, name);
            assert_eq!(picked.sums.name, "SHA256SUMS");
            assert_eq!(picked.signature.name, "SHA256SUMS.asc");
        }
    }

    #[test]
    fn kinds_without_a_file_get_none() {
        let r = release();
        for kind in [Kind::SystemPackage, Kind::ReadOnly, Kind::Unsupported] {
            assert_eq!(pick(&r, kind), None, "{kind:?}");
        }
    }

    #[test]
    fn no_matching_file_or_no_sums_gives_none() {
        let mut r = release();
        r.assets.retain(|a| !a.name.ends_with(".apk"));
        assert_eq!(pick(&r, Kind::Android), None);
        r.assets.retain(|a| a.name != "SHA256SUMS");
        assert_eq!(pick(&r, Kind::LinuxArchive), None);
    }

    #[test]
    fn a_release_without_a_signature_gives_none() {
        let mut r = release();
        r.assets.retain(|a| a.name != "SHA256SUMS.asc");
        for kind in [Kind::Android, Kind::LinuxArchive, Kind::WindowsSetup] {
            assert_eq!(pick(&r, kind), None, "{kind:?}");
        }
    }

    #[test]
    fn a_pre_release_label_keeps_its_suffix() {
        assert_eq!(
            Kind::LinuxArchive.file_name("0.8.0-rc.1").as_deref(),
            Some("fennecpace-0.8.0-rc.1-linux-x86_64.tar.gz")
        );
    }

    fn facts(os: Os) -> Facts<'static> {
        Facts {
            os,
            arch: "x86_64",
            exe: Some(Path::new("/home/u/fennecpace/fennecpace")),
            appimage: None,
            uninstaller: false,
            writable: true,
        }
    }

    #[test]
    fn linux_kinds() {
        assert_eq!(kind(&facts(Os::Linux)), Kind::LinuxArchive);
        let appimage = Facts {
            appimage: Some(Path::new("/home/u/FennecPace.AppImage")),
            exe: Some(Path::new("/tmp/.mount_x/usr/bin/fennecpace")),
            ..facts(Os::Linux)
        };
        assert_eq!(kind(&appimage), Kind::AppImage);
        assert_eq!(
            kind(&Facts {
                writable: false,
                ..appimage
            }),
            Kind::ReadOnly
        );
        let package = Facts {
            exe: Some(Path::new("/usr/bin/fennecpace")),
            ..facts(Os::Linux)
        };
        assert_eq!(kind(&package), Kind::SystemPackage);
        assert_eq!(
            kind(&Facts {
                writable: false,
                ..facts(Os::Linux)
            }),
            Kind::ReadOnly
        );
    }

    #[test]
    fn windows_kinds() {
        let exe = Some(Path::new(
            r"C:\Users\u\AppData\Local\Programs\FennecPace\fennecpace.exe",
        ));
        let setup = Facts {
            exe,
            uninstaller: true,
            ..facts(Os::Windows)
        };
        assert_eq!(kind(&setup), Kind::WindowsSetup);
        assert_eq!(
            kind(&Facts {
                uninstaller: false,
                ..setup.clone()
            }),
            Kind::WindowsArchive
        );
        assert_eq!(
            kind(&Facts {
                uninstaller: false,
                writable: false,
                ..setup
            }),
            Kind::ReadOnly
        );
    }

    #[test]
    fn android_and_other_systems() {
        let android = Facts {
            arch: "aarch64",
            exe: None,
            ..facts(Os::Android)
        };
        assert_eq!(kind(&android), Kind::Android);
        assert_eq!(
            kind(&Facts {
                arch: "x86_64",
                ..android
            }),
            Kind::Unsupported
        );
        assert_eq!(
            kind(&Facts {
                arch: "aarch64",
                ..facts(Os::Linux)
            }),
            Kind::Unsupported
        );
        assert_eq!(kind(&facts(Os::Other)), Kind::Unsupported);
    }
}
