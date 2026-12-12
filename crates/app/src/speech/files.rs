//! Where the built-in voice's files are.
//!
//! The packages put one folder `voice` beside the program or into the package's data folder,
//! holding the voice model, its settings, the inference runtime library and the licence notices:
//!
//! | Package | Folder |
//! |---|---|
//! | `.zip` (Windows), `.tar.gz` (Linux), Windows setup | `voice` beside the program |
//! | `.deb`, `.rpm`, Arch, AppImage | `../lib/fennecpace/voice` from the program (`/usr/lib/…`) |
//!
//! The system packages use the package's private folder under `lib`, not `share`: the runtime
//! library in the folder is machine code.
//!
//! [`candidates`] lists the folders in the order they are tried; [`ENV_VAR`] names one ahead
//! of them, for development. The first folder holding all three files wins ([`find`]).

use std::ffi::OsStr;
use std::path::{Path, PathBuf};

/// A folder to use before every other: `FENNECPACE_VOICE_DIR=/path/to/voice`.
pub const ENV_VAR: &str = "FENNECPACE_VOICE_DIR";

/// The voice model (ONNX).
pub const MODEL: &str = "voice.onnx";

/// The voice's settings: phoneme ids, sample rate, inference scales.
pub const CONFIG: &str = "voice.onnx.json";

/// The inference runtime, loaded at run time.
#[cfg(windows)]
pub const RUNTIME: &str = "onnxruntime.dll";
/// The inference runtime, loaded at run time.
#[cfg(not(windows))]
pub const RUNTIME: &str = "libonnxruntime.so";

/// A folder holding the voice's files.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VoiceFiles {
    /// The folder.
    pub dir: PathBuf,
}

impl VoiceFiles {
    /// The voice model.
    #[must_use]
    pub fn model(&self) -> PathBuf {
        self.dir.join(MODEL)
    }

    /// The voice's settings.
    #[must_use]
    pub fn config(&self) -> PathBuf {
        self.dir.join(CONFIG)
    }

    /// The inference runtime library.
    #[must_use]
    pub fn runtime(&self) -> PathBuf {
        self.dir.join(RUNTIME)
    }

    /// Whether all three files are there.
    #[must_use]
    pub fn complete(&self) -> bool {
        [self.model(), self.config(), self.runtime()]
            .iter()
            .all(|p| p.is_file())
    }
}

/// The folders to look in, in order: [`ENV_VAR`] (`env`), then `voice` beside the program
/// (`exe`, the program file), then the package folder relative to the program (`lib`, then
/// `share`), then (Linux) the system's package folders.
#[must_use]
pub fn candidates(env: Option<&OsStr>, exe: Option<&Path>) -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    if let Some(dir) = env.filter(|d| !d.is_empty()) {
        dirs.push(PathBuf::from(dir));
    }
    if let Some(bin) = exe.and_then(Path::parent) {
        dirs.push(bin.join("voice"));
        if let Some(prefix) = bin.parent() {
            for data in ["lib", "share"] {
                dirs.push(prefix.join(data).join("fennecpace").join("voice"));
            }
        }
    }
    if cfg!(target_os = "linux") {
        for fixed in [
            "/usr/lib/fennecpace/voice",
            "/usr/local/lib/fennecpace/voice",
        ] {
            let fixed = PathBuf::from(fixed);
            if !dirs.contains(&fixed) {
                dirs.push(fixed);
            }
        }
    }
    dirs
}

/// The first of `dirs` that holds the whole voice.
#[must_use]
pub fn find(dirs: Vec<PathBuf>) -> Option<VoiceFiles> {
    dirs.into_iter()
        .map(|dir| VoiceFiles { dir })
        .find(VoiceFiles::complete)
}

/// The voice of this installation: [`find`] over [`candidates`] of this process.
#[must_use]
pub fn installed() -> Option<VoiceFiles> {
    let env = std::env::var_os(ENV_VAR);
    let exe = std::env::current_exe().ok();
    find(candidates(env.as_deref(), exe.as_deref()))
}

#[cfg(test)]
mod tests {
    #![expect(
        clippy::expect_used,
        reason = "test code: a failed expectation is a failed test"
    )]

    use super::*;

    /// A fresh, empty folder for one test.
    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "fennecpace-voice-files-{}-{name}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).expect("scratch folder");
        dir
    }

    fn fill(dir: &Path, files: &[&str]) {
        std::fs::create_dir_all(dir).expect("folder");
        for file in files {
            std::fs::write(dir.join(file), b"x").expect("file");
        }
    }

    #[test]
    fn the_override_comes_first_then_beside_the_program_then_the_package_data() {
        let dirs = candidates(
            Some(OsStr::new("/dev/voice")),
            Some(Path::new("/opt/fp/bin/fennecpace")),
        );
        assert_eq!(dirs[0], PathBuf::from("/dev/voice"));
        assert_eq!(dirs[1], PathBuf::from("/opt/fp/bin/voice"));
        assert_eq!(dirs[2], PathBuf::from("/opt/fp/lib/fennecpace/voice"));
        assert_eq!(dirs[3], PathBuf::from("/opt/fp/share/fennecpace/voice"));
        if cfg!(target_os = "linux") {
            assert_eq!(
                dirs[4..],
                [
                    PathBuf::from("/usr/lib/fennecpace/voice"),
                    PathBuf::from("/usr/local/lib/fennecpace/voice"),
                ]
            );
        } else {
            assert_eq!(dirs.len(), 4);
        }
    }

    #[test]
    fn an_empty_override_or_no_program_path_is_skipped() {
        let dirs = candidates(Some(OsStr::new("")), None);
        assert!(dirs.iter().all(|d| d.is_absolute()));
        assert!(!dirs.contains(&PathBuf::new()));
    }

    #[test]
    fn a_system_package_finds_its_data_folder_once() {
        // /usr/bin/fennecpace: the relative data folder is the fixed one; it is listed once.
        let dirs = candidates(None, Some(Path::new("/usr/bin/fennecpace")));
        let usr = PathBuf::from("/usr/lib/fennecpace/voice");
        assert_eq!(dirs.iter().filter(|d| **d == usr).count(), 1);
        assert_eq!(dirs[0], PathBuf::from("/usr/bin/voice"));
    }

    #[test]
    fn the_first_complete_folder_wins() {
        let root = scratch("first");
        let partial = root.join("partial");
        let whole = root.join("whole");
        let later = root.join("later");
        fill(&partial, &[MODEL, CONFIG]);
        fill(&whole, &[MODEL, CONFIG, RUNTIME]);
        fill(&later, &[MODEL, CONFIG, RUNTIME]);
        let found = find(vec![root.join("missing"), partial, whole.clone(), later]);
        assert_eq!(found, Some(VoiceFiles { dir: whole }));
    }

    #[test]
    fn no_complete_folder_finds_nothing() {
        let root = scratch("none");
        fill(&root.join("a"), &[MODEL, RUNTIME]);
        fill(&root.join("b"), &[CONFIG]);
        assert_eq!(find(vec![root.join("a"), root.join("b")]), None);
        assert_eq!(find(Vec::new()), None);
    }

    #[test]
    fn a_folder_named_like_a_file_does_not_count() {
        let root = scratch("dirs");
        let dir = root.join("v");
        fill(&dir, &[MODEL, CONFIG]);
        std::fs::create_dir_all(dir.join(RUNTIME)).expect("folder");
        assert_eq!(find(vec![dir]), None);
    }
}
