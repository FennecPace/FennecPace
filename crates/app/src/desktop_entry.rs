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
//!
//! The entry says the program opens workout files (`MimeType`, `%f`); the file type itself
//! comes from [`MIME`] (the same file the packages install), written by [`ensure_mime`] into
//! the user's `mime/packages/` under the same rules, and the user's MIME database is brought
//! up to date with `update-mime-database` where it is installed.

use std::path::{Path, PathBuf};

use crate::ext::env_path;

/// File name of the entry: the window's app id plus `.desktop`.
const ENTRY: &str = "fennecpace.desktop";
/// Marks an entry written here, as a key of the entry.
const MARK: &str = "X-FennecPace-Written-By-App=true";
/// The icon written beside the entry, under the name the entry asks for.
const ICON: &[u8] = include_bytes!("../../../packaging/icons/hicolor/256x256/fennecpace.png");
const ICON_PATH: &str = "icons/hicolor/256x256/apps/fennecpace.png";
/// The workout file type (shared-mime-info), as every package installs it.
pub const MIME: &str = include_str!("../../../packaging/linux/fennecpace.xml");
/// Marks [`MIME`] (and an older version of it) as the file written here.
const MIME_MARK: &str = "<!-- FennecPace workout files";
/// Where [`MIME`] goes, below a data directory.
const MIME_PATH: &str = "mime/packages/fennecpace.xml";
/// The type the entry opens.
pub const MIME_TYPE: &str = "application/x-fennecpace-workouts";
/// The type of a run file ([`crate::run_file`]), in the same [`MIME`] file.
pub const RUN_MIME_TYPE: &str = "application/x-fennecpace-run";

/// The type of a `.zwo` workout file ([`crate::zwo`]), in the same [`MIME`] file.
pub const ZWO_MIME_TYPE: &str = "application/x-zwo";

/// The type of a `.gpx` file ([`crate::gpx`]), which the system knows already.
pub const GPX_MIME_TYPE: &str = "application/gpx+xml";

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
        // A relative path counts as not set (XDG Base Directory Specification).
        let user_data = match env_path("XDG_DATA_HOME") {
            Some(dir) => dir,
            None => env_path("HOME")?.join(".local/share"),
        };
        let system_data = match std::env::var_os("XDG_DATA_DIRS").filter(|v| !v.is_empty()) {
            Some(dirs) => std::env::split_paths(&dirs).collect(),
            None => vec![
                PathBuf::from("/usr/local/share"),
                PathBuf::from("/usr/share"),
            ],
        };
        let program = match crate::appimage::own() {
            Some(image) => image,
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
         Exec=\"{exec}\" %f\n\
         Icon=fennecpace\n\
         Terminal=false\n\
         Categories=Utility;\n\
         Keywords=treadmill;running;walking;fitness;workout;Bluetooth;FTMS;\n\
         StartupNotify=true\n\
         StartupWMClass=fennecpace\n\
         MimeType={MIME_TYPE};{RUN_MIME_TYPE};{ZWO_MIME_TYPE};{GPX_MIME_TYPE};\n\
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

/// Writes the workout file type into the user's data directory when no package brought it
/// (the same rule as for the entry: a package's file wins, and one written here earlier is
/// removed then), and calls `refresh` with the user's `mime` folder after any change.
/// Returns whether the user's file is there afterwards.
pub fn ensure_mime(places: &Places, refresh: &dyn Fn(&Path)) -> bool {
    let file = places.user_data.join(MIME_PATH);
    let mime_dir = places.user_data.join("mime");
    let ours = |text: &str| text.contains(MIME_MARK);
    if places
        .system_data
        .iter()
        .any(|dir| dir.join(MIME_PATH).is_file())
    {
        if std::fs::read_to_string(&file).is_ok_and(|old| ours(&old))
            && std::fs::remove_file(&file).is_ok()
        {
            refresh(&mime_dir);
        }
        return false;
    }
    // Up to date, or someone else's file under our name: theirs to keep. Ours from an older
    // version is written again.
    if let Ok(old) = std::fs::read_to_string(&file)
        && (old == MIME || !ours(&old))
    {
        return true;
    }
    let written = file
        .parent()
        .is_some_and(|dir| std::fs::create_dir_all(dir).is_ok())
        && std::fs::write(&file, MIME).is_ok();
    if written {
        refresh(&mime_dir);
    }
    written
}

/// Runs `update-mime-database` on `mime_dir`, if it is installed; any failure is ignored.
pub fn refresh_mime(mime_dir: &Path) {
    let _ = std::process::Command::new("update-mime-database")
        .arg(mime_dir)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status();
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
        assert!(text.contains(&format!("Exec=\"{}\" %f\n", places.program.display())));
        assert!(text.contains(
            "MimeType=application/x-fennecpace-workouts;application/x-fennecpace-run;application/x-zwo;application/gpx+xml;\n"
        ));
        // The packages' entry opens the same types.
        let packaged = include_str!("../../../packaging/linux/fennecpace.desktop");
        let types = |text: &str| {
            text.lines()
                .find(|line| line.starts_with("MimeType="))
                .map(str::to_owned)
        };
        assert_eq!(types(packaged), types(&text));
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
        assert!(text.contains("elsewhere\" %f\n"));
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
        assert!(text.contains("Exec=\"/opt/my apps/50%%/fennecpace\" %f\n"));
    }

    #[test]
    fn an_entry_written_before_files_opened_is_brought_up_to_date() {
        let places = places("before-mime");
        let path = entry(&places);
        std::fs::create_dir_all(path.parent().expect("parent")).expect("dir");
        let old = format!(
            "[Desktop Entry]\nExec=\"{}\"\n{MARK}\n",
            places.program.display()
        );
        std::fs::write(&path, old).expect("write");
        assert_eq!(ensure(&places), Outcome::Written);
        assert!(
            std::fs::read_to_string(&path)
                .expect("entry")
                .contains("MimeType=")
        );
    }

    /// Counts the calls of the refresh.
    fn counter() -> (std::rc::Rc<std::cell::Cell<u32>>, impl Fn(&Path)) {
        let calls = std::rc::Rc::new(std::cell::Cell::new(0));
        let seen = std::rc::Rc::clone(&calls);
        (calls, move |_: &Path| seen.set(seen.get() + 1))
    }

    #[test]
    fn the_file_type_is_written_once_and_refreshed_once() {
        let places = places("mime-once");
        let (calls, refresh) = counter();
        assert!(ensure_mime(&places, &refresh));
        assert_eq!(
            std::fs::read_to_string(places.user_data.join(MIME_PATH)).expect("mime"),
            MIME
        );
        assert_eq!(calls.get(), 1);
        assert!(ensure_mime(&places, &refresh));
        assert_eq!(calls.get(), 1, "nothing changed, nothing refreshed");
    }

    #[test]
    fn the_file_type_names_the_glob_the_parent_and_the_type_of_the_entry() {
        assert!(MIME.contains(&format!("<mime-type type=\"{MIME_TYPE}\">")));
        assert!(MIME.contains("<glob pattern=\"*.fpworkouts\"/>"));
        assert!(MIME.contains(&format!("<mime-type type=\"{RUN_MIME_TYPE}\">")));
        assert!(MIME.contains("<glob pattern=\"*.fprun\"/>"));
        assert!(MIME.contains(&format!("<mime-type type=\"{ZWO_MIME_TYPE}\">")));
        assert!(MIME.contains("<glob pattern=\"*.zwo\"/>"));
        assert!(MIME.contains("<sub-class-of type=\"application/json\"/>"));
        let packaged = include_str!("../../../packaging/linux/fennecpace.desktop");
        assert!(packaged.contains(&format!(
            "MimeType={MIME_TYPE};{RUN_MIME_TYPE};{ZWO_MIME_TYPE};{GPX_MIME_TYPE};\n"
        )));
        assert!(packaged.contains("Exec=fennecpace %f\n"));
    }

    #[test]
    fn a_packages_file_type_wins_and_ours_is_removed() {
        let places = places("mime-package");
        let (calls, refresh) = counter();
        assert!(ensure_mime(&places, &refresh));
        let system = places.system_data[0].join(MIME_PATH);
        std::fs::create_dir_all(system.parent().expect("parent")).expect("dir");
        std::fs::write(&system, MIME).expect("write");
        assert!(!ensure_mime(&places, &refresh));
        assert!(!places.user_data.join(MIME_PATH).exists());
        assert_eq!(calls.get(), 2, "written, then removed");
    }

    #[test]
    fn an_older_file_type_of_ours_is_written_again() {
        let places = places("mime-older");
        let path = places.user_data.join(MIME_PATH);
        std::fs::create_dir_all(path.parent().expect("parent")).expect("dir");
        std::fs::write(&path, format!("{MIME_MARK} -->\n<mime-info/>")).expect("write");
        let (calls, refresh) = counter();
        assert!(ensure_mime(&places, &refresh));
        assert_eq!(std::fs::read_to_string(&path).expect("mime"), MIME);
        assert_eq!(calls.get(), 1);
    }

    #[test]
    fn a_users_own_file_type_is_kept() {
        let places = places("mime-own");
        let path = places.user_data.join(MIME_PATH);
        std::fs::create_dir_all(path.parent().expect("parent")).expect("dir");
        std::fs::write(&path, "<mime-info/>").expect("write");
        let (calls, refresh) = counter();
        assert!(ensure_mime(&places, &refresh));
        assert_eq!(
            std::fs::read_to_string(&path).expect("kept"),
            "<mime-info/>"
        );
        assert_eq!(calls.get(), 0);
        // And a package's does not remove it either.
        let system = places.system_data[0].join(MIME_PATH);
        std::fs::create_dir_all(system.parent().expect("parent")).expect("dir");
        std::fs::write(&system, MIME).expect("write");
        assert!(!ensure_mime(&places, &refresh));
        assert_eq!(
            std::fs::read_to_string(&path).expect("kept"),
            "<mime-info/>"
        );
    }

    #[test]
    fn a_data_directory_that_cannot_be_made_writes_no_file_type() {
        let mut places = places("mime-readonly");
        places.user_data = PathBuf::from("/proc/fennecpace-none");
        let (calls, refresh) = counter();
        assert!(!ensure_mime(&places, &refresh));
        assert_eq!(calls.get(), 0);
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
