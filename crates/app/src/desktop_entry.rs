//! A desktop entry for a program that was not installed by a package (Linux).
//!
//! A Wayland desktop finds a window's icon and name through the desktop entry named like the
//! window's app id (`fennecpace.desktop`). A package installs that file; a program unpacked
//! from an archive, or an AppImage, has none, so the window shows the desktop's fallback icon
//! and the program is missing from the launcher. At start this module writes the entry and the
//! icon into the user's own data directory, unless an entry is already there.
//!
//! Rules:
//! - An entry in a system directory (a package's) wins: nothing is written, and an entry this
//!   module wrote earlier is removed. The user's directory is read before the system's, so a
//!   left-over entry would hide the package's and keep starting a program that may be gone.
//! - Only an entry this module wrote (marked with [`MARK`]) is ever rewritten, and only when
//!   the program has moved.
//! - Every failure is silent: a missing icon is not worth a message.

use std::path::{Path, PathBuf};

/// File name of the entry: the window's app id plus `.desktop`.
const ENTRY: &str = "fennecpace.desktop";
/// Marks an entry written here, as a key of the entry.
const MARK: &str = "X-FennecPace-Written-By-App=true";
/// The icon written beside the entry, under the name the entry asks for.
const ICON: &[u8] = include_bytes!("../../../packaging/icons/hicolor/256x256/fennecpace.png");
const ICON_PATH: &str = "icons/hicolor/256x256/apps/fennecpace.png";

/// Where the directories come from; the environment in the app, fixed values in tests.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Places {
    /// The user's data directory (`$XDG_DATA_HOME`, else `~/.local/share`).
    pub user_data: PathBuf,
    /// The system data directories (`$XDG_DATA_DIRS`, else the two usual ones).
    pub system_data: Vec<PathBuf>,
    /// What the entry starts: the AppImage when run as one, else this program file.
    pub program: PathBuf,
}

impl Places {
    /// From the environment; `None` without a home directory or a program path.
    #[must_use]
    pub fn from_env() -> Option<Self> {
        let var = |name: &str| std::env::var_os(name).filter(|v| !v.is_empty());
        let user_data = match var("XDG_DATA_HOME") {
            Some(dir) => PathBuf::from(dir),
            None => PathBuf::from(var("HOME")?).join(".local/share"),
        };
        let system_data = match var("XDG_DATA_DIRS") {
            Some(dirs) => std::env::split_paths(&dirs).collect(),
            None => vec![
                PathBuf::from("/usr/local/share"),
                PathBuf::from("/usr/share"),
            ],
        };
        let program = match var("APPIMAGE") {
            Some(image) => PathBuf::from(image),
            None => std::env::current_exe().ok()?,
        };
        Some(Self {
            user_data,
            system_data,
            program,
        })
    }
}

/// What [`ensure`] did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    /// A package's entry, or one the user made, is there: nothing written.
    Present,
    /// The entry this module wrote earlier still points at the program: nothing written.
    Current,
    /// Entry and icon written.
    Written,
    /// Could not write (read-only home, odd path): nothing changed that matters.
    Failed,
}

/// The entry's text for `program`.
///
/// `None` when the path cannot be put into an `Exec` line safely (not UTF-8, or it holds a
/// quote, backslash, dollar sign, backtick or line break).
fn entry_text(program: &Path) -> Option<String> {
    let path = program.to_str()?;
    if !program.is_absolute() || path.chars().any(|c| "\"\\$`\n\r".contains(c)) {
        return None;
    }
    // "%" is a field code in Exec and is written twice.
    let exec = path.replace('%', "%%");
    Some(format!(
        "[Desktop Entry]\n\
         Type=Application\n\
         Name=FennecPace\n\
         GenericName=Treadmill Control\n\
         Comment=Control an FTMS treadmill over Bluetooth\n\
         Exec=\"{exec}\"\n\
         Icon=fennecpace\n\
         Terminal=false\n\
         Categories=Utility;\n\
         Keywords=treadmill;running;walking;fitness;workout;Bluetooth;FTMS;\n\
         StartupNotify=true\n\
         StartupWMClass=fennecpace\n\
         {MARK}\n"
    ))
}

/// Writes the desktop entry and its icon into the user's data directory when the program has
/// none. See the module text for the rules.
pub fn ensure(places: &Places) -> Outcome {
    let entry = places.user_data.join("applications").join(ENTRY);
    if places
        .system_data
        .iter()
        .any(|dir| dir.join("applications").join(ENTRY).is_file())
    {
        // Ours from an earlier, unpacked copy: it would hide the package's entry.
        if std::fs::read_to_string(&entry).is_ok_and(|old| old.lines().any(|line| line == MARK)) {
            let _ = std::fs::remove_file(&entry);
        }
        return Outcome::Present;
    }
    let Some(text) = entry_text(&places.program) else {
        return Outcome::Failed;
    };
    match std::fs::read_to_string(&entry) {
        Ok(old) if old == text => return Outcome::Current,
        // Someone else's file under our name: theirs to keep.
        Ok(old) if !old.lines().any(|line| line == MARK) => return Outcome::Present,
        _ => {}
    }
    let icon = places.user_data.join(ICON_PATH);
    let write = |path: &Path, bytes: &[u8]| -> std::io::Result<()> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        std::fs::write(path, bytes)
    };
    // The icon first: an entry without its icon would show the fallback icon for good.
    if write(&icon, ICON).is_err() || write(&entry, text.as_bytes()).is_err() {
        return Outcome::Failed;
    }
    Outcome::Written
}

#[cfg(test)]
mod tests {
    #![expect(
        clippy::expect_used,
        reason = "test code: a failed expectation is a failed test"
    )]

    use super::*;

    fn places(name: &str) -> Places {
        let root = std::env::temp_dir().join(format!(
            "fennecpace-desktop-entry-{name}-{}",
            std::process::id()
        ));
        // Left over from an earlier run with the same process id: start clean.
        let _ = std::fs::remove_dir_all(&root);
        Places {
            user_data: root.join("user"),
            system_data: vec![root.join("system")],
            program: root.join("bin/fennecpace"),
        }
    }

    fn entry(places: &Places) -> PathBuf {
        places.user_data.join("applications").join(ENTRY)
    }

    #[test]
    fn writes_the_entry_and_the_icon_once() {
        let places = places("once");
        assert_eq!(ensure(&places), Outcome::Written);
        let text = std::fs::read_to_string(entry(&places)).expect("entry");
        assert!(text.contains(&format!("Exec=\"{}\"\n", places.program.display())));
        assert!(text.contains("Icon=fennecpace\n"));
        assert!(text.contains("StartupWMClass=fennecpace\n"));
        assert_eq!(
            std::fs::read(places.user_data.join(ICON_PATH)).expect("icon"),
            ICON
        );
        assert_eq!(ensure(&places), Outcome::Current);
    }

    #[test]
    fn a_packages_entry_wins() {
        let places = places("package");
        let dir = places.system_data[0].join("applications");
        std::fs::create_dir_all(&dir).expect("dir");
        std::fs::write(dir.join(ENTRY), "[Desktop Entry]\n").expect("write");
        assert_eq!(ensure(&places), Outcome::Present);
        assert!(!entry(&places).exists());
    }

    #[test]
    fn a_packages_entry_replaces_the_one_written_for_an_unpacked_copy() {
        let places = places("package-after-archive");
        assert_eq!(ensure(&places), Outcome::Written);
        let dir = places.system_data[0].join("applications");
        std::fs::create_dir_all(&dir).expect("dir");
        std::fs::write(dir.join(ENTRY), "[Desktop Entry]\n").expect("write");
        assert_eq!(ensure(&places), Outcome::Present);
        assert!(!entry(&places).exists());
        // The icon stays: the package's entry asks for the same name.
        assert!(places.user_data.join(ICON_PATH).exists());
    }

    #[test]
    fn a_packages_entry_leaves_the_users_own_entry_alone() {
        let places = places("package-and-own");
        let path = entry(&places);
        std::fs::create_dir_all(path.parent().expect("parent")).expect("dir");
        std::fs::write(&path, "[Desktop Entry]\nExec=mine\n").expect("write");
        let dir = places.system_data[0].join("applications");
        std::fs::create_dir_all(&dir).expect("dir");
        std::fs::write(dir.join(ENTRY), "[Desktop Entry]\n").expect("write");
        assert_eq!(ensure(&places), Outcome::Present);
        assert_eq!(
            std::fs::read_to_string(&path).expect("entry"),
            "[Desktop Entry]\nExec=mine\n"
        );
    }

    #[test]
    fn an_entry_of_the_users_own_is_kept() {
        let places = places("own");
        let path = entry(&places);
        std::fs::create_dir_all(path.parent().expect("parent")).expect("dir");
        std::fs::write(&path, "[Desktop Entry]\nExec=mine\n").expect("write");
        assert_eq!(ensure(&places), Outcome::Present);
        assert_eq!(
            std::fs::read_to_string(&path).expect("entry"),
            "[Desktop Entry]\nExec=mine\n"
        );
    }

    #[test]
    fn a_moved_program_gets_its_entry_rewritten() {
        let mut places = places("moved");
        assert_eq!(ensure(&places), Outcome::Written);
        places.program = places.program.with_file_name("elsewhere");
        assert_eq!(ensure(&places), Outcome::Written);
        let text = std::fs::read_to_string(entry(&places)).expect("entry");
        assert!(text.contains("elsewhere\"\n"));
    }

    #[test]
    fn a_path_that_cannot_be_quoted_writes_nothing() {
        for bad in ["/opt/a\"b/fennecpace", "/opt/a$b/fennecpace", "relative"] {
            let mut places = places("quote");
            places.program = PathBuf::from(bad);
            assert_eq!(ensure(&places), Outcome::Failed, "{bad}");
            assert!(!entry(&places).exists(), "{bad}");
        }
    }

    #[test]
    fn a_percent_sign_is_doubled_and_a_space_is_kept() {
        let text = entry_text(Path::new("/opt/my apps/50%/fennecpace")).expect("text");
        assert!(text.contains("Exec=\"/opt/my apps/50%%/fennecpace\"\n"));
    }

    #[test]
    fn a_data_directory_that_cannot_be_made_fails_quietly() {
        let mut places = places("readonly");
        // A file where the directory should be.
        std::fs::create_dir_all(places.user_data.parent().expect("parent")).expect("dir");
        std::fs::write(&places.user_data, "file").expect("write");
        assert_eq!(ensure(&places), Outcome::Failed);
        places.user_data = PathBuf::from("/proc/fennecpace-none");
        assert_eq!(ensure(&places), Outcome::Failed);
    }
}
