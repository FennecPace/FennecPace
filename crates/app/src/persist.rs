//! Settings, saved workouts, saved devices and finished runs on disk: small JSON files in the
//! platform config directory, `settings.json` with [`workouts::FILE_NAME`] and
//! [`devices::FILE_NAME`] next to it, and one file per run in [`runs::DIR_NAME`] (see
//! [`workouts`], [`devices`] and [`runs`] for their formats). On Android the directory is the
//! app's internal data directory.
//!
//! - Linux and other Unix: `$XDG_CONFIG_HOME/fennecpace/settings.json`, else
//!   `$HOME/.config/fennecpace/settings.json`.
//! - Windows: `%APPDATA%\FennecPace\settings.json`.
//! - macOS: `$HOME/Library/Application Support/FennecPace/settings.json`.
//! - [`DIR_ENV`] overrides the directory on every platform.
//!
//! A missing file gives the defaults (no saved workouts). A file that cannot be parsed is renamed
//! to `<name>.corrupt` (or `.corrupt-2`, `-3`, ...) before anything is written, so it is never
//! overwritten without a copy; if it cannot be moved aside, or cannot be read, that file is not
//! saved this session. A workouts or devices file from a newer version is not loaded and not
//! overwritten this session either. The settings are the exception: a settings file has no
//! version this app refuses, so one from a newer version is loaded, and the next save rewrites it
//! without the keys this version does not know. Writes go to a temporary file that is then renamed over the old one.
//! Each file is guarded on its own: a corrupt settings file does not stop workouts or devices
//! from being saved.
//!
//! Two windows of the app may be open on the same files. Every save therefore reads the file
//! again, under a lock ([`WRITE_LOCK`]), and merges what another window wrote since
//! ([`merge`]). A file that turned newer or unreadable since the start is left alone, one that
//! turned corrupt is moved aside as at the start.

use std::fs;
use std::io::{self, Write as _};
use std::path::{Path, PathBuf};
use std::time::Duration;

use fennecpace_core::workout::model::Workout;

use crate::ext::{StrExt as _, env_path};
use crate::model::saved::{SavedDevice, SavedDevices};
use crate::model::settings::Settings;

pub mod devices;
pub mod merge;
pub mod runs;
pub mod sync;
pub mod workouts;

/// Overrides the settings directory, for example `FENNECPACE_CONFIG_DIR=/tmp/fennecpace`.
pub const DIR_ENV: &str = "FENNECPACE_CONFIG_DIR";

/// File name inside the directory.
pub const FILE_NAME: &str = "settings.json";

/// Held while a window reads, merges and writes one of the files.
pub const WRITE_LOCK: &str = ".write.lock";

/// How often a save asks for [`WRITE_LOCK`], and how long it waits in between. Short: the
/// caller is the thread that also passes on a Stop.
const LOCK_TRIES: u32 = 20;
const LOCK_WAIT: Duration = Duration::from_millis(5);

/// Suffix of a file being written.
const TEMP: &str = ".tmp";

/// The settings file path for this platform, or `None` if no home or config directory is set.
#[must_use]
pub fn settings_path() -> Option<PathBuf> {
    config_dir().map(|dir| dir.join(FILE_NAME))
}

fn config_dir() -> Option<PathBuf> {
    if let Some(dir) = env_path(DIR_ENV) {
        return Some(dir);
    }
    if cfg!(windows) {
        env_path("APPDATA").map(|d| d.join("FennecPace"))
    } else if cfg!(target_os = "macos") {
        env_path("HOME").map(|d| d.join("Library/Application Support/FennecPace"))
    } else {
        env_path("XDG_CONFIG_HOME")
            .or_else(|| env_path("HOME").map(|d| d.join(".config")))
            .map(|d| d.join("fennecpace"))
    }
}

/// What loading a file found. In every case but `Read` the caller goes on without its content.
#[derive(Debug)]
pub enum Loaded<T> {
    /// The file was read.
    Read(T),
    /// There is no file yet.
    Missing,
    /// The file could not be parsed or holds invalid values. It was moved to `backup`, or, if
    /// `backup` is `None`, it could not be moved and must not be overwritten.
    Corrupt {
        /// Why.
        error: String,
        /// Where the original now is.
        backup: Option<PathBuf>,
    },
    /// The file is from a newer version: not loaded, and must not be overwritten.
    Newer {
        /// The version found.
        version: u64,
    },
    /// The file exists but could not be read (permissions): must not be overwritten.
    Unreadable(io::Error),
}

/// What parsing a file's text gives: its content, or `Err(version)` for a newer format.
type Parsed<T> = Result<Result<T, u64>, String>;

/// Reads the file at `path` and parses it; moves a corrupt one aside. Text that is not UTF-8 is
/// as corrupt as unparsable content.
fn load_with<T>(path: &Path, parse: impl FnOnce(&str) -> Parsed<T>) -> Loaded<T> {
    let corrupt = |error| Loaded::Corrupt {
        error,
        backup: move_aside(path),
    };
    let text = match fs::read_to_string(path) {
        Ok(text) => text,
        Err(e) => {
            return match e.kind() {
                io::ErrorKind::NotFound => Loaded::Missing,
                io::ErrorKind::InvalidData => corrupt(e.to_string()),
                _ => Loaded::Unreadable(e),
            };
        }
    };
    match parse(text.without_bom()) {
        Ok(Ok(content)) => Loaded::Read(content),
        Ok(Err(version)) => Loaded::Newer { version },
        Err(error) => corrupt(error),
    }
}

/// Checks the `version` of a file against the formats from `oldest` to `newest`.
fn check_version(text: &str, oldest: u32, newest: u32) -> Parsed<()> {
    #[derive(serde::Deserialize)]
    struct Envelope {
        version: u64,
    }
    let Envelope { version } = serde_json::from_str(text).map_err(|e| e.to_string())?;
    if version > u64::from(newest) {
        return Ok(Err(version));
    }
    if version < u64::from(oldest) {
        return Err(format!("unknown version {version}"));
    }
    Ok(Ok(()))
}

/// The settings and workouts store. The workouts file lives next to the settings file.
#[derive(Debug, Clone)]
pub struct Store {
    path: Option<PathBuf>,
    settings: Kept<Settings>,
    workouts: Kept<Vec<Workout>>,
    devices: Kept<SavedDevices>,
    /// The finished runs, one file each, in [`runs::DIR_NAME`] next to the settings file.
    runs: runs::Runs,
}

/// One of the files, and the one way it is loaded and saved, so that the rules in the module
/// text hold for each.
#[derive(Debug, Clone)]
struct Kept<T> {
    /// Which file, in words.
    what: &'static str,
    /// Whether saving is allowed: not after a file that could not be read, could not be moved
    /// aside, or is from a newer version.
    writable: bool,
    /// What this window last read from or wrote to the file, to tell its own changes from
    /// another window's. `None`: not read; a save then replaces the file.
    known: Option<T>,
}

impl<T: Clone + Default> Kept<T> {
    const fn new(what: &'static str) -> Self {
        Self {
            what,
            writable: true,
            known: None,
        }
    }

    /// What `read` finds at `path`; the default when the file is missing or cannot be used.
    fn load(&mut self, path: Option<&Path>, read: impl Fn(&Path) -> Loaded<T>) -> (T, Loaded<T>) {
        let Some(path) = path else {
            return (T::default(), Loaded::Missing);
        };
        let loaded = read(path);
        let content = match &loaded {
            Loaded::Read(content) => content.clone(),
            _ => T::default(),
        };
        if matches!(
            loaded,
            Loaded::Corrupt { backup: None, .. } | Loaded::Newer { .. } | Loaded::Unreadable(_)
        ) {
            self.writable = false;
        }
        self.known = Some(content.clone());
        (content, loaded)
    }

    /// Writes `mine` to `path` under the lock; if `read` still finds content there, what
    /// `merge` makes of what was known, `mine` and that content.
    ///
    /// # Errors
    ///
    /// The I/O error, or `PermissionDenied` when saving is blocked to protect a file that
    /// could not be read or moved aside, or that comes from a newer version.
    fn save(
        &mut self,
        path: Option<&Path>,
        mine: T,
        read: impl Fn(&Path) -> Loaded<T>,
        merge: impl FnOnce(&T, &T, &T) -> io::Result<T>,
        write: impl FnOnce(&Path, &T) -> io::Result<()>,
    ) -> io::Result<()> {
        let Some(path) = path else {
            return Ok(());
        };
        let what = self.what;
        if !self.writable {
            return Err(refused(format!(
                "the {what} file could not be used; not overwriting it"
            )));
        }
        let _lock = write_lock(path)?;
        match (&self.known, read(path)) {
            (_, Loaded::Newer { .. }) => {
                return Err(refused(format!("a newer FennecPace wrote the {what} file")));
            }
            (_, Loaded::Corrupt { backup: None, .. }) => {
                return Err(refused(format!("the {what} file is damaged")));
            }
            (_, Loaded::Unreadable(error)) => return Err(error),
            (Some(known), Loaded::Read(theirs)) => write(path, &merge(known, &mine, &theirs)?)?,
            (None, Loaded::Read(_)) | (_, Loaded::Missing | Loaded::Corrupt { .. }) => {
                write(path, &mine)?;
            }
        }
        self.known = Some(mine);
        Ok(())
    }
}

/// The error of a save that would overwrite a file this version must leave alone.
fn refused(why: String) -> io::Error {
    io::Error::new(io::ErrorKind::PermissionDenied, why)
}

/// Takes [`WRITE_LOCK`] in the folder of `path`; it is let go with the file returned. `None`
/// where files cannot be locked at all.
///
/// # Errors
///
/// The folder cannot be made, or another window kept the lock for the whole wait.
fn write_lock(path: &Path) -> io::Result<Option<fs::File>> {
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir)?;
    }
    let Ok(file) = fs::File::create(path.with_file_name(WRITE_LOCK)) else {
        return Ok(None);
    };
    for _ in 0..LOCK_TRIES {
        match file.try_lock() {
            Ok(()) => return Ok(Some(file)),
            Err(fs::TryLockError::WouldBlock) => std::thread::sleep(LOCK_WAIT),
            Err(fs::TryLockError::Error(_)) => return Ok(None),
        }
    }
    Err(io::Error::new(
        io::ErrorKind::WouldBlock,
        "another FennecPace window is saving at the moment",
    ))
}

impl Store {
    /// A store at `path` (the settings file); `None` keeps everything in memory only.
    #[must_use]
    pub fn new(path: Option<PathBuf>) -> Self {
        let runs = runs::Runs::new(
            path.as_deref()
                .and_then(Path::parent)
                .map(|dir| dir.join(runs::DIR_NAME)),
        );
        Self {
            path,
            settings: Kept::new("settings"),
            workouts: Kept::new("workouts"),
            devices: Kept::new("devices"),
            runs,
        }
    }

    /// The finished runs.
    pub fn runs(&mut self) -> &mut runs::Runs {
        &mut self.runs
    }

    /// The file of the sync: [`sync::FILE_NAME`] in the settings file's directory.
    #[must_use]
    pub fn sync_path(&self) -> Option<PathBuf> {
        self.path
            .as_ref()
            .map(|p| p.with_file_name(sync::FILE_NAME))
    }

    /// The devices file: [`devices::FILE_NAME`] in the settings file's directory.
    #[must_use]
    pub fn devices_path(&self) -> Option<PathBuf> {
        self.path
            .as_ref()
            .map(|p| p.with_file_name(devices::FILE_NAME))
    }

    /// Loads the saved devices; none when the file is missing or cannot be used. Never fails.
    pub fn load_devices(&mut self) -> (SavedDevices, devices::Loaded) {
        let path = self.devices_path();
        self.devices.load(path.as_deref(), devices::load)
    }

    /// Saves the devices, merged with what another window wrote since ([`merge::devices`]).
    ///
    /// # Errors
    ///
    /// The I/O error, or `PermissionDenied` when saving is blocked to protect a file that
    /// could not be read or moved aside, or that comes from a newer version.
    pub fn save_devices(&mut self, list: &[SavedDevice]) -> io::Result<()> {
        // As the file will hold it: compared with what is read back.
        let mine = devices::to_text(list)
            .ok()
            .and_then(|text| devices::from_text(&text).ok()?.ok())
            .unwrap_or_else(|| SavedDevices::from_list(list.to_vec()));
        let path = self.devices_path();
        self.devices.save(
            path.as_deref(),
            mine,
            devices::load,
            |known, mine, theirs| Ok(merge::devices(known.list(), mine.list(), theirs.list())),
            |path, devices| devices::save(path, devices.list()),
        )
    }

    /// The workouts file: [`workouts::FILE_NAME`] in the settings file's directory.
    #[must_use]
    pub fn workouts_path(&self) -> Option<PathBuf> {
        self.path
            .as_ref()
            .map(|p| p.with_file_name(workouts::FILE_NAME))
    }

    /// Loads the saved workouts; none when the file is missing or cannot be used. Never fails.
    pub fn load_workouts(&mut self) -> (Vec<Workout>, workouts::Loaded) {
        let path = self.workouts_path();
        self.workouts.load(path.as_deref(), workouts::load)
    }

    /// Saves the workouts, merged with what another window wrote since ([`merge::workouts`]).
    ///
    /// # Errors
    ///
    /// The I/O error, or `PermissionDenied` when saving is blocked to protect a file that
    /// could not be read or moved aside, or that comes from a newer version.
    pub fn save_workouts(&mut self, list: &[Workout]) -> io::Result<()> {
        let path = self.workouts_path();
        self.workouts.save(
            path.as_deref(),
            list.to_vec(),
            workouts::load,
            |known, mine, theirs| Ok(merge::workouts(known, mine, theirs)),
            |path, workouts| workouts::save(path, workouts),
        )
    }

    /// The file path.
    #[must_use]
    pub fn path(&self) -> Option<&Path> {
        self.path.as_deref()
    }

    /// Loads the settings, falling back to the defaults. Never fails.
    pub fn load(&mut self) -> (Settings, Loaded<Settings>) {
        self.settings.load(self.path.as_deref(), load)
    }

    /// Saves the settings, merged with what another window wrote since ([`merge::settings`]).
    ///
    /// # Errors
    ///
    /// The I/O error, or `PermissionDenied` when saving is blocked to protect an unreadable or
    /// corrupt file that could not be moved aside.
    pub fn save(&mut self, settings: &Settings) -> io::Result<()> {
        self.settings.save(
            self.path.as_deref(),
            settings.clone(),
            load,
            |known, mine, theirs| merge::settings(known, mine, theirs).map_err(io::Error::other),
            save,
        )
    }
}

/// Reads and parses the file at `path`.
#[must_use]
pub fn load(path: &Path) -> Loaded<Settings> {
    load_with(path, |text| settings_from_text(text).map(Ok))
}

/// Parses the text of a settings file and repairs what is out of range
/// ([`Settings::sanitized`]: caps, ramp rate, zones, ...). The one way settings are read, from
/// the file at start and from an imported data file.
///
/// # Errors
///
/// The text is not a settings object.
pub fn settings_from_text(text: &str) -> Result<Settings, String> {
    serde_json::from_str::<Settings>(text)
        .map(Settings::sanitized)
        .map_err(|e| e.to_string())
}

/// Renames a corrupt file to the first free `<name>.corrupt[-n]`.
fn move_aside(path: &Path) -> Option<PathBuf> {
    let name = path.file_name()?.to_string_lossy().into_owned();
    (1..=100).find_map(|n| {
        let suffix = if n == 1 {
            ".corrupt".to_owned()
        } else {
            format!(".corrupt-{n}")
        };
        let backup = path.with_file_name(format!("{name}{suffix}"));
        if backup.exists() {
            return None;
        }
        fs::rename(path, &backup).ok().map(|()| backup)
    })
}

/// Writes `content` to `path`: the directory is created, then `<name>.tmp` next to it is written
/// and renamed over the old one.
///
/// # Errors
///
/// Any I/O error; the old file is then left as it was, and no `.tmp` file.
pub(crate) fn write_atomic(path: &Path, content: impl AsRef<[u8]>) -> io::Result<()> {
    write_then_rename(path, content.as_ref(), false)
}

/// As [`write_atomic`], for a file that holds a secret: nobody but the user can read it.
///
/// # Errors
///
/// As [`write_atomic`].
fn write_private(path: &Path, content: impl AsRef<[u8]>) -> io::Result<()> {
    write_then_rename(path, content.as_ref(), true)
}

fn write_then_rename(path: &Path, content: &[u8], private: bool) -> io::Result<()> {
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir)?;
    }
    let temp = path.with_file_name(format!("{}{TEMP}", file_name(path)));
    if private {
        // One that is there keeps the mode it was made with.
        let _ = fs::remove_file(&temp);
    }
    write_synced(&temp, content, private)
        .and_then(|()| fs::rename(&temp, path))
        .inspect_err(|_| {
            // Half a file on a full disk only takes the room the next save needs.
            let _ = fs::remove_file(&temp);
        })
}

/// Writes `content` to `path` and waits until it is on the disk: without that a power cut soon after
/// the rename can leave an empty file under the new name.
fn write_synced(path: &Path, content: &[u8], private: bool) -> io::Result<()> {
    let mut options = fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    if private {
        std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    }
    // On Windows the folder is the user's own.
    #[cfg(not(unix))]
    let _ = private;
    let mut file = options.open(path)?;
    file.write_all(content)?;
    file.sync_all()
}

fn file_name(path: &Path) -> String {
    path.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default()
}

/// An id as the files hold it: 32 hex digits.
fn hex(id: u128) -> String {
    format!("{id:032x}")
}

/// Writes the settings: temporary file, then rename.
///
/// # Errors
///
/// Any I/O error; the old file is then left as it was.
pub fn save(path: &Path, settings: &Settings) -> io::Result<()> {
    let text = serde_json::to_string_pretty(settings).map_err(io::Error::other)?;
    write_atomic(path, &text)
}

#[cfg(test)]
mod tests {
    #![expect(
        clippy::expect_used,
        clippy::panic,
        reason = "test code: a failed expectation is a failed test"
    )]

    use super::*;
    use crate::model::types::Units;
    use crate::model::voice::{VoiceCategory, VoiceMessages};
    use crate::model::zones::HrZones;

    pub(super) fn temp_dir() -> PathBuf {
        crate::test_dir::temp_dir("persist")
    }

    #[test]
    fn missing_file_gives_defaults() {
        let mut store = Store::new(Some(temp_dir().join(FILE_NAME)));
        let (settings, loaded) = store.load();
        assert!(matches!(loaded, Loaded::Missing));
        assert_eq!(settings, Settings::default());
    }

    #[test]
    fn saved_settings_load_back() {
        let path = temp_dir().join("sub").join(FILE_NAME);
        let settings = Settings {
            units: Units::Imperial,
            cap_speed: 1500,
            ramp_rate: 250,
            density: crate::model::types::Density::Touch,
            features: vec!["simulated-treadmill".to_owned()],
            ..Settings::default()
        };
        save(&path, &settings).expect("saved");
        assert!(matches!(load(&path), Loaded::Read(s) if s == settings));
    }

    #[test]
    fn corrupt_file_is_kept_as_backup_and_defaults_are_used() {
        let dir = temp_dir();
        let path = dir.join(FILE_NAME);
        fs::write(&path, "{ not json").expect("written");
        let mut store = Store::new(Some(path.clone()));
        let (settings, loaded) = store.load();
        assert_eq!(settings, Settings::default());
        let Loaded::Corrupt {
            backup: Some(backup),
            ..
        } = loaded
        else {
            panic!("corrupt with backup expected, got {loaded:?}");
        };
        assert_eq!(fs::read_to_string(&backup).expect("backup"), "{ not json");
        assert!(!path.exists());
        // A second corrupt file gets its own backup name.
        fs::write(&path, "{ \"units\": 7 }").expect("written");
        assert!(matches!(
            load(&path),
            Loaded::Corrupt { backup: Some(b), .. } if b.ends_with("settings.json.corrupt-2")
        ));
        // Saving afterwards is allowed: the original is safe.
        store.save(&settings).expect("saved");
    }

    #[test]
    fn non_utf8_file_counts_as_corrupt() {
        let path = temp_dir().join(FILE_NAME);
        fs::write(&path, [0xFF, 0xFE, 0x00]).expect("written");
        assert!(matches!(
            load(&path),
            Loaded::Corrupt {
                backup: Some(_),
                ..
            }
        ));
    }

    #[test]
    fn empty_file_counts_as_corrupt() {
        let path = temp_dir().join(FILE_NAME);
        fs::write(&path, "").expect("written");
        assert!(matches!(load(&path), Loaded::Corrupt { .. }));
    }

    #[test]
    fn partial_file_keeps_defaults_and_unknown_feature_keys() {
        let path = temp_dir().join(FILE_NAME);
        fs::write(
            &path,
            r#"{"units":"imperial","features":["from-the-future"],"extra":1}"#,
        )
        .expect("written");
        let Loaded::Read(settings) = load(&path) else {
            panic!("readable");
        };
        assert_eq!(settings.units, Units::Imperial);
        assert_eq!(settings.cap_speed, Settings::default().cap_speed);
        assert_eq!(settings.features, ["from-the-future"]);
    }

    #[test]
    fn a_file_without_the_safety_notice_key_never_agreed_and_an_agreement_loads_back() {
        let path = temp_dir().join(FILE_NAME);
        fs::write(&path, r#"{"version":2,"units":"metric"}"#).expect("written");
        let Loaded::Read(settings) = load(&path) else {
            panic!("readable");
        };
        assert_eq!(settings.safety_notice, 0);
        assert_eq!(
            Settings::default().safety_notice,
            0,
            "a fresh install never agreed"
        );
        let agreed = Settings {
            safety_notice: 1,
            ..Settings::default()
        };
        save(&path, &agreed).expect("saved");
        assert!(matches!(load(&path), Loaded::Read(s) if s.safety_notice == 1));
    }

    #[test]
    fn a_file_from_before_the_pace_zones_loads_the_default_table_and_zones_load_back() {
        use crate::model::pace_zones::PaceZones;
        let path = temp_dir().join(FILE_NAME);
        fs::write(&path, r#"{"units":"metric","cap-speed":1500}"#).expect("written");
        let Loaded::Read(mut settings) = load(&path) else {
            panic!("readable");
        };
        assert_eq!(settings.cap_speed, 1500);
        assert_eq!(*settings.pace_zones, PaceZones::default());
        settings.pace_zones.set_fast(3, 300);
        settings.pace_zones.add();
        settings.pace_zones.set_threshold_hr(Some(170));
        save(&path, &settings).expect("saved");
        let text = fs::read_to_string(&path).expect("read");
        assert!(text.contains("\"pace-zones\""), "{text}");
        assert!(matches!(load(&path), Loaded::Read(s) if s == settings));
    }

    #[test]
    fn a_file_without_the_profile_key_shows_the_profile() {
        let path = temp_dir().join(FILE_NAME);
        fs::write(&path, r#"{"units":"metric"}"#).expect("written");
        let Loaded::Read(settings) = load(&path) else {
            panic!("readable");
        };
        assert!(!settings.workout_profile_collapsed);
        assert!(!Settings::default().workout_profile_collapsed);
    }

    #[test]
    fn a_folded_profile_loads_back() {
        let path = temp_dir().join(FILE_NAME);
        let settings = Settings {
            workout_profile_collapsed: true,
            ..Settings::default()
        };
        save(&path, &settings).expect("saved");
        let text = fs::read_to_string(&path).expect("read");
        assert!(text.contains(r#""workout-profile-collapsed": true"#));
        assert!(matches!(load(&path), Loaded::Read(s) if s == settings));
    }

    #[test]
    fn a_profile_key_that_is_not_a_bool_counts_as_corrupt() {
        let path = temp_dir().join(FILE_NAME);
        fs::write(&path, r#"{"workout-profile-collapsed":"yes"}"#).expect("written");
        assert!(matches!(load(&path), Loaded::Corrupt { .. }));
    }

    #[test]
    fn an_older_file_without_voice_messages_loads_their_defaults() {
        let path = temp_dir().join(FILE_NAME);
        // Voice cues then needed the flag too (see the migration tests).
        fs::write(
            &path,
            r#"{"units":"metric","voice-cues":true,"features":["voice-cues"]}"#,
        )
        .expect("written");
        let Loaded::Read(settings) = load(&path) else {
            panic!("readable");
        };
        assert!(settings.voice_cues);
        assert_eq!(settings.voice_messages, VoiceMessages::default());
        assert!(!settings.voice_messages.treadmill_changes);
        assert!(settings.voice_messages.connection_lost);
    }

    #[test]
    fn voice_messages_load_back() {
        let path = temp_dir().join(FILE_NAME);
        let mut settings = Settings::default();
        settings
            .voice_messages
            .set(VoiceCategory::TreadmillChanges, true);
        settings
            .voice_messages
            .set(VoiceCategory::ConnectionLost, false);
        save(&path, &settings).expect("saved");
        let text = fs::read_to_string(&path).expect("read");
        assert!(text.contains(r#""voice-messages""#), "{text}");
        assert!(text.contains(r#""treadmill-changes": true"#), "{text}");
        assert!(text.contains(r#""connection-lost": false"#), "{text}");
        assert!(matches!(load(&path), Loaded::Read(s) if s == settings));
    }

    #[test]
    fn a_partial_voice_object_keeps_the_other_defaults_and_ignores_unknown_keys() {
        let path = temp_dir().join(FILE_NAME);
        fs::write(
            &path,
            r#"{"voice-messages":{"next-step":false,"from-the-future":true}}"#,
        )
        .expect("written");
        let Loaded::Read(settings) = load(&path) else {
            panic!("readable");
        };
        let mut expected = VoiceMessages::default();
        expected.set(VoiceCategory::NextStep, false);
        assert_eq!(settings.voice_messages, expected);
    }

    #[test]
    fn an_empty_voice_object_loads_the_defaults() {
        let path = temp_dir().join(FILE_NAME);
        fs::write(&path, r#"{"voice-messages":{}}"#).expect("written");
        assert!(matches!(
            load(&path),
            Loaded::Read(s) if s.voice_messages == VoiceMessages::default()
        ));
    }

    #[test]
    fn a_voice_key_that_is_not_a_bool_counts_as_corrupt() {
        let path = temp_dir().join(FILE_NAME);
        fs::write(&path, r#"{"voice-messages":{"step-start":"yes"}}"#).expect("written");
        assert!(matches!(load(&path), Loaded::Corrupt { .. }));
        fs::write(&path, r#"{"voice-messages":true}"#).expect("written");
        assert!(matches!(load(&path), Loaded::Corrupt { .. }));
    }

    #[test]
    fn an_older_file_without_cue_settings_loads_with_sounds_on() {
        let path = temp_dir().join(FILE_NAME);
        // Written before the cue sounds existed; the two switches were stored already.
        fs::write(
            &path,
            r#"{"units":"metric","lap-sound":false,"countdown-beeps":false}"#,
        )
        .expect("written");
        let Loaded::Read(settings) = load(&path) else {
            panic!("readable");
        };
        assert!(settings.sounds);
        assert_eq!(settings.volume, crate::model::Volume::Normal);
        assert!(!settings.lap_sound);
        assert!(!settings.countdown_beeps);
    }

    #[test]
    fn machine_check_switched_on_while_experimental_loads_and_stays_on() {
        use fennecpace_core::features::Feature;
        let path = temp_dir().join(FILE_NAME);
        // Written when "Check my treadmill" was experimental and switched on by hand.
        fs::write(
            &path,
            r#"{"units":"metric","features":["simulated-treadmill","machine-check"]}"#,
        )
        .expect("written");
        let Loaded::Read(mut settings) = load(&path) else {
            panic!("readable");
        };
        assert!(settings.flags().is_enabled(Feature::MachineCheck));
        // The next change rewrites the lists: on is the default now, so the key is dropped.
        assert!(settings.set_feature("simulated-treadmill", true));
        assert_eq!(settings.features, ["simulated-treadmill"]);
        assert!(settings.features_off.is_empty());
        assert!(settings.flags().is_enabled(Feature::MachineCheck));
    }

    #[test]
    fn cue_settings_load_back() {
        let path = temp_dir().join(FILE_NAME);
        let settings = Settings {
            sounds: false,
            volume: crate::model::Volume::Loud,
            ..Settings::default()
        };
        save(&path, &settings).expect("saved");
        let text = fs::read_to_string(&path).expect("read");
        assert!(text.contains("\"volume\": \"loud\""), "{text}");
        assert!(text.contains("\"sounds\": false"), "{text}");
        let Loaded::Read(loaded) = load(&path) else {
            panic!("readable");
        };
        assert_eq!(loaded, settings);
    }

    #[test]
    fn an_older_file_without_sensor_or_switched_off_features_loads() {
        use fennecpace_core::features::Feature;
        let path = temp_dir().join(FILE_NAME);
        // Written when the zones were experimental and switched on by hand.
        fs::write(
            &path,
            r#"{"units":"metric","features":["simulated-treadmill","heart-rate-zones"]}"#,
        )
        .expect("written");
        let Loaded::Read(settings) = load(&path) else {
            panic!("readable");
        };
        assert_eq!(settings.hr_sensor, None);
        assert!(settings.features_off.is_empty());
        let flags = settings.flags();
        assert!(flags.is_enabled(Feature::HeartRateZones));
        assert!(flags.is_enabled(Feature::HeartRateSensor));
        assert!(flags.is_enabled(Feature::SimulatedTreadmill));
    }

    #[test]
    fn sensor_and_switched_off_features_load_back() {
        use fennecpace_core::features::Feature;
        let path = temp_dir().join(FILE_NAME);
        let settings = Settings {
            hr_sensor: Some("AA:BB:CC:DD:EE:FF".to_owned()),
            features_off: vec!["machine-check".to_owned(), "from-the-future".to_owned()],
            ..Settings::default()
        };
        save(&path, &settings).expect("saved");
        let text = fs::read_to_string(&path).expect("read");
        assert!(text.contains("\"hr-sensor\""), "{text}");
        assert!(text.contains("\"features-off\""), "{text}");
        let Loaded::Read(mut loaded) = load(&path) else {
            panic!("readable");
        };
        assert_eq!(loaded, settings);
        assert!(!loaded.flags().is_enabled(Feature::MachineCheck));
        // Switching a feature keeps the unknown off-key.
        assert!(loaded.set_feature("machine-check", true));
        assert_eq!(loaded.features_off, ["from-the-future"]);
        assert!(loaded.set_feature("machine-check", false));
        assert_eq!(loaded.features_off, ["from-the-future", "machine-check"]);
        assert!(loaded.features.is_empty());
    }

    /// Settings read from an older file (no version) with these flags on and off.
    fn migrated(text: &str) -> Settings {
        let settings = settings_from_text(text).expect("readable");
        assert_eq!(settings.version, crate::model::settings::SETTINGS_VERSION);
        settings
    }

    #[test]
    fn migration_voice_cues_need_flag_and_setting() {
        // (flag on, setting on) -> on. Each other case was "off" in effect, and stays off.
        for (flag, setting, on) in [
            (true, true, true),
            (true, false, false),
            (false, true, false),
            (false, false, false),
        ] {
            let features = if flag { r#"["voice-cues"]"# } else { "[]" };
            let s = migrated(&format!(
                r#"{{"voice-cues":{setting},"features":{features}}}"#
            ));
            assert_eq!(s.voice_cues, on, "flag {flag}, setting {setting}");
            assert!(s.features.is_empty(), "the old key leaves the list");
        }
    }

    #[test]
    fn migration_foot_pod_needs_flag_and_setting() {
        for (flag, setting, on) in [
            (true, true, true),
            (true, false, false),
            (false, true, false),
            (false, false, false),
        ] {
            let features = if flag { r#"["foot-pod"]"# } else { "[]" };
            let s = migrated(&format!(
                r#"{{"foot-pod":{setting},"features":{features}}}"#
            ));
            assert_eq!(s.foot_pod, on, "flag {flag}, setting {setting}");
            assert!(s.features.is_empty());
        }
    }

    #[test]
    fn migration_keep_screen_on_is_off_if_either_was_off() {
        // The flag was preview: on unless its key is in "features-off".
        for (flag_off, setting, on) in [
            (false, true, true),
            (false, false, false),
            (true, true, false),
            (true, false, false),
        ] {
            let off = if flag_off {
                r#"["keep-screen-on"]"#
            } else {
                "[]"
            };
            let s = migrated(&format!(
                r#"{{"keep-screen-on":{setting},"features-off":{off}}}"#
            ));
            assert_eq!(
                s.keep_screen_on, on,
                "flag off {flag_off}, setting {setting}"
            );
            assert!(s.features_off.is_empty());
        }
        // A file without the key: the default, on.
        assert!(migrated("{}").keep_screen_on);
    }

    #[test]
    fn migration_heart_rate_switches_follow_their_old_flags() {
        for (sensor_off, zones_off) in [(false, false), (true, false), (false, true), (true, true)]
        {
            let mut off = Vec::new();
            if sensor_off {
                off.push("\"heart-rate-sensor\"");
            }
            if zones_off {
                off.push("\"heart-rate-zones\"");
            }
            let s = migrated(&format!(r#"{{"features-off":[{}]}}"#, off.join(",")));
            assert_eq!(s.heart_rate_sensors, !sensor_off);
            assert_eq!(
                s.heart_rate_zones, !zones_off,
                "the zones' own choice is kept"
            );
            assert_eq!(s.zones_on(), !sensor_off && !zones_off);
            assert!(s.features_off.is_empty());
        }
        // Zones switched on by hand when they were experimental: on.
        let s = migrated(r#"{"features":["heart-rate-zones"]}"#);
        assert!(s.zones_on());
        assert!(s.features.is_empty());
    }

    #[test]
    fn migration_session_log_needs_flag_and_setting() {
        // Before version 3 the session log was off unless both its flag and its choice were
        // on. What was in effect is kept.
        for (flag, record) in [(true, true), (true, false), (false, true), (false, false)] {
            let features = if flag { r#"["run-log"]"# } else { "[]" };
            let s = migrated(&format!(
                r#"{{"record-logs":{record},"features":{features}}}"#
            ));
            assert_eq!(
                s.record_logs,
                flag && record,
                "flag {flag}, record {record}"
            );
            assert!(
                s.flags()
                    .is_enabled(fennecpace_core::features::Feature::RunLog)
            );
            assert!(s.features.is_empty() && s.features_off.is_empty());
        }
    }

    #[test]
    fn migration_session_log_switched_off_in_version_2_stays_off() {
        let s = migrated(
            r#"{"version":2,"record-logs":false,"features":["from-the-future"],
                "features-off":["run-log","gone"]}"#,
        );
        assert_eq!(s.version, 3);
        assert!(!s.record_logs);
        assert!(
            s.flags()
                .is_enabled(fennecpace_core::features::Feature::RunLog)
        );
        assert_eq!(s.features, ["from-the-future"], "unknown keys stay");
        assert_eq!(s.features_off, ["gone"], "unknown keys stay");
    }

    #[test]
    fn migration_session_log_switched_off_in_version_3_stays_off() {
        let s = migrated(r#"{"version":3,"record-logs":false,"features-off":["run-log"]}"#);
        assert!(!s.record_logs);
        assert!(
            !s.flags()
                .is_enabled(fennecpace_core::features::Feature::RunLog)
        );
        assert_eq!(s.features_off, ["run-log"], "not touched");
    }

    #[test]
    fn migration_session_log_of_a_newer_version_is_kept() {
        let s =
            settings_from_text(r#"{"version":9,"record-logs":false,"features-off":["run-log"]}"#)
                .expect("readable");
        assert_eq!(s.version, 9);
        assert!(!s.record_logs);
        assert_eq!(s.features_off, ["run-log"]);
    }

    #[test]
    fn migration_drops_moved_keys_and_keeps_the_rest() {
        let s = migrated(
            r#"{"features":["simulated-treadmill","machine-check","from-the-future","ramp-lead"],
                "features-off":["quick-button-editor","removed-flag"]}"#,
        );
        assert_eq!(s.features, ["simulated-treadmill", "from-the-future"]);
        assert!(
            s.ramp_lead,
            "a file from before version 1 migrates to 2 as well"
        );
        assert_eq!(s.features_off, ["removed-flag"]);
        let flags = s.flags();
        use fennecpace_core::features::Feature;
        assert!(flags.is_enabled(Feature::MachineCheck), "preview now: on");
        assert!(
            flags.is_enabled(Feature::QuickButtonEditor),
            "stable: always"
        );
    }

    #[test]
    fn migration_ramp_lead_flag_on_switches_the_setting_on() {
        let s = migrated(r#"{"version":1,"features":["simulated-treadmill","ramp-lead"]}"#);
        assert!(s.ramp_lead);
        assert_eq!(
            s.features,
            ["simulated-treadmill"],
            "the old key leaves the list"
        );
    }

    #[test]
    fn migration_ramp_lead_flag_off_or_absent_leaves_the_setting_off() {
        for text in [
            r#"{"version":1}"#,
            r#"{"version":1,"features":[]}"#,
            r#"{"version":1,"features":["simulated-treadmill"]}"#,
            // Stored as "off" it never was (an experiment is off unless listed): no effect.
            r#"{"version":1,"features-off":["ramp-lead"]}"#,
            // A file from before version 1 without the flag.
            "{}",
        ] {
            let s = migrated(text);
            assert!(!s.ramp_lead, "{text}");
        }
        // A new install: off.
        assert!(!Settings::default().ramp_lead);
    }

    #[test]
    fn migration_ramp_lead_keeps_unknown_keys() {
        let s = migrated(
            r#"{"version":1,"features":["from-the-future","ramp-lead","removed-flag"],
                "features-off":["gone"]}"#,
        );
        assert!(s.ramp_lead);
        assert_eq!(s.features, ["from-the-future", "removed-flag"]);
        assert_eq!(s.features_off, ["gone"]);
    }

    #[test]
    fn migration_ramp_lead_leaves_a_migrated_file_untouched() {
        // Version 2: the setting is the one switch; a stray key changes nothing.
        let s = migrated(r#"{"version":2,"ramp-lead":false,"features":["ramp-lead"]}"#);
        assert!(!s.ramp_lead);
        assert_eq!(s.features, ["ramp-lead"], "not touched");
        let s = migrated(r#"{"version":2,"ramp-lead":true}"#);
        assert!(s.ramp_lead);
        assert!(s.features.is_empty());
    }

    #[test]
    fn migration_runs_once() {
        // A file written by this build: nothing is migrated again, so a user's later choice
        // (voice cues on, no flag any more) stays.
        let s = migrated(r#"{"version":2,"voice-cues":true,"features-off":["heart-rate-zones"]}"#);
        assert!(s.voice_cues);
        assert_eq!(s.features_off, ["heart-rate-zones"], "not touched");
        assert!(s.heart_rate_zones);
        // A newer version's number is kept.
        let s = settings_from_text(r#"{"version":7}"#).expect("readable");
        assert_eq!(s.version, 7);
        // A new install starts at the current version: Default is not migrated.
        assert_eq!(Settings::default().sanitized(), Settings::default());
    }

    #[test]
    fn migrated_settings_load_back_unchanged() {
        let dir = temp_dir();
        let path = dir.join(FILE_NAME);
        fs::write(
            &path,
            r#"{"voice-cues":true,"features":["voice-cues"],"features-off":["heart-rate-sensor"]}"#,
        )
        .expect("written");
        let Loaded::Read(first) = load(&path) else {
            panic!("readable");
        };
        save(&path, &first).expect("saved");
        let Loaded::Read(again) = load(&path) else {
            panic!("readable");
        };
        assert_eq!(again, first);
        assert!(again.voice_cues && !again.heart_rate_sensors);
    }

    #[test]
    fn a_null_or_empty_sensor_key_loads() {
        let path = temp_dir().join(FILE_NAME);
        fs::write(&path, r#"{"hr-sensor":null,"features-off":[]}"#).expect("written");
        let Loaded::Read(settings) = load(&path) else {
            panic!("readable");
        };
        assert_eq!(settings.hr_sensor, None);
        fs::write(&path, r#"{"hr-sensor":""}"#).expect("written");
        let Loaded::Read(settings) = load(&path) else {
            panic!("readable");
        };
        assert_eq!(
            settings.sanitized().hr_sensor,
            None,
            "an empty key is no sensor"
        );
    }

    #[test]
    fn a_file_without_heart_rate_zones_loads_the_defaults() {
        let path = temp_dir().join(FILE_NAME);
        fs::write(&path, r#"{"units":"metric","cap-speed":1500}"#).expect("written");
        let Loaded::Read(settings) = load(&path) else {
            panic!("readable");
        };
        assert_eq!(settings.hr_zones, HrZones::default());
        assert_eq!(settings.hr_zones.max, 190);
    }

    #[test]
    fn custom_heart_rate_zones_load_back() {
        let path = temp_dir().join(FILE_NAME);
        let settings = Settings {
            hr_zones: HrZones {
                max: 201,
                custom: Some([90, 110, 130, 150, 201]),
            },
            ..Settings::default()
        };
        save(&path, &settings).expect("saved");
        let text = fs::read_to_string(&path).expect("read");
        assert!(text.contains("\"hr-zones\""), "{text}");
        assert!(matches!(load(&path), Loaded::Read(s) if s == settings));
    }

    #[test]
    fn heart_rate_zones_out_of_range_are_repaired_on_load() {
        let path = temp_dir().join(FILE_NAME);
        for (text, max) in [
            (r#"{"hr-zones":{"max":99}}"#, 100),
            (r#"{"hr-zones":{"max":231}}"#, 230),
            (r#"{"hr-zones":{"max":0}}"#, 100),
        ] {
            fs::write(&path, text).expect("written");
            let Loaded::Read(settings) = load(&path) else {
                panic!("readable: {text}");
            };
            assert_eq!(settings.hr_zones.max, max, "{text}");
        }
        // Zone 5 above the maximum: not valid, back to the defaults.
        fs::write(
            &path,
            r#"{"hr-zones":{"max":150,"custom":[90,100,110,120,151]}}"#,
        )
        .expect("written");
        let Loaded::Read(settings) = load(&path) else {
            panic!("readable");
        };
        assert_eq!(
            settings.hr_zones,
            HrZones {
                max: 150,
                custom: None
            }
        );
    }

    #[test]
    fn out_of_range_values_are_clamped_on_load() {
        let path = temp_dir().join(FILE_NAME);
        fs::write(
            &path,
            r#"{"cap-speed":65535,"cap-incline":-32768,"ramp-rate":0,"auto-lap-custom-m":0}"#,
        )
        .expect("written");
        let Loaded::Read(settings) = load(&path) else {
            panic!("readable");
        };
        assert_eq!(settings.cap_speed, 2500);
        assert_eq!(settings.cap_incline, 0);
        assert_eq!(settings.ramp_rate, 10);
        assert_eq!(settings.auto_lap_custom_m, 100);
        fs::write(&path, r#"{"ramp-rate":65535}"#).expect("written");
        let Loaded::Read(settings) = load(&path) else {
            panic!("readable");
        };
        assert_eq!(settings.ramp_rate, 300);
    }

    #[test]
    fn workouts_live_next_to_the_settings() {
        let dir = temp_dir();
        let store = Store::new(Some(dir.join(FILE_NAME)));
        assert_eq!(store.workouts_path(), Some(dir.join("workouts.json")));
    }

    #[test]
    fn store_round_trips_workouts() {
        let dir = temp_dir();
        let mut store = Store::new(Some(dir.join(FILE_NAME)));
        let (list, loaded) = store.load_workouts();
        assert!(list.is_empty());
        assert!(matches!(loaded, workouts::Loaded::Missing));
        let saved = vec![Workout {
            id: fennecpace_core::workout::model::WorkoutId::from_u128(0x100),
            name: "Mine".to_owned(),
            blocks: Vec::new(),
        }];
        store.save_workouts(&saved).expect("saved");
        let (list, _) = Store::new(Some(dir.join(FILE_NAME))).load_workouts();
        assert_eq!(list, saved);
    }

    #[test]
    fn a_newer_workouts_file_is_never_overwritten() {
        let dir = temp_dir();
        let path = dir.join("workouts.json");
        let text = r#"{"version":7,"workouts":[]}"#;
        fs::write(&path, text).expect("written");
        let mut store = Store::new(Some(dir.join(FILE_NAME)));
        let (list, loaded) = store.load_workouts();
        assert!(list.is_empty());
        assert!(matches!(loaded, workouts::Loaded::Newer { version: 7 }));
        let error = store.save_workouts(&[]).expect_err("blocked");
        assert_eq!(error.kind(), io::ErrorKind::PermissionDenied);
        assert_eq!(fs::read_to_string(&path).expect("kept"), text);
        // Settings are still saved.
        store.save(&Settings::default()).expect("settings saved");
    }

    #[test]
    fn a_corrupt_workouts_file_moved_aside_allows_saving() {
        let dir = temp_dir();
        fs::write(dir.join("workouts.json"), "[").expect("written");
        let mut store = Store::new(Some(dir.join(FILE_NAME)));
        let (list, loaded) = store.load_workouts();
        assert!(list.is_empty());
        assert!(matches!(
            loaded,
            workouts::Loaded::Corrupt {
                backup: Some(_),
                ..
            }
        ));
        store.save_workouts(&[]).expect("saved");
        assert!(dir.join("workouts.json.corrupt").exists());
    }

    #[test]
    fn store_round_trips_devices_next_to_the_settings() {
        use crate::model::saved::{Learned, SavedDevice};
        use crate::model::types::FoundKind;
        let dir = temp_dir();
        let mut store = Store::new(Some(dir.join(FILE_NAME)));
        assert_eq!(store.devices_path(), Some(dir.join("devices.json")));
        let (list, loaded) = store.load_devices();
        assert!(list.list().is_empty());
        assert!(matches!(loaded, devices::Loaded::Missing));
        assert!(
            !dir.join("devices.json").exists(),
            "loading creates nothing"
        );
        let saved = vec![SavedDevice {
            id: "AA:BB".to_owned(),
            kind: FoundKind::HeartRateSensor,
            name: "Strap".to_owned(),
            last_used: fennecpace_core::session::UnixMillis(7),
            learned: Learned::default(),
        }];
        store.save_devices(&saved).expect("saved");
        let (list, _) = Store::new(Some(dir.join(FILE_NAME))).load_devices();
        assert_eq!(list.list(), saved);
    }

    #[test]
    fn a_newer_devices_file_is_never_overwritten() {
        let dir = temp_dir();
        let path = dir.join("devices.json");
        let text = r#"{"version":9,"devices":[]}"#;
        fs::write(&path, text).expect("written");
        let mut store = Store::new(Some(dir.join(FILE_NAME)));
        let (list, loaded) = store.load_devices();
        assert!(list.list().is_empty());
        assert!(matches!(loaded, devices::Loaded::Newer { version: 9 }));
        let error = store.save_devices(&[]).expect_err("blocked");
        assert_eq!(error.kind(), io::ErrorKind::PermissionDenied);
        assert_eq!(fs::read_to_string(&path).expect("kept"), text);
        // Settings and workouts are still saved.
        store.save(&Settings::default()).expect("settings saved");
        store.save_workouts(&[]).expect("workouts saved");
    }

    #[test]
    fn an_unreadable_devices_file_starts_empty_and_is_not_overwritten() {
        let dir = temp_dir();
        // A directory where the file should be: it exists but cannot be read as text.
        fs::create_dir(dir.join("devices.json")).expect("made");
        let mut store = Store::new(Some(dir.join(FILE_NAME)));
        let (list, loaded) = store.load_devices();
        assert!(list.list().is_empty());
        assert!(matches!(loaded, devices::Loaded::Unreadable(_)));
        let error = store.save_devices(&[]).expect_err("blocked");
        assert_eq!(error.kind(), io::ErrorKind::PermissionDenied);
        assert!(dir.join("devices.json").is_dir(), "left as it was");
        // Settings are still saved.
        store.save(&Settings::default()).expect("settings saved");
    }

    #[test]
    fn a_corrupt_devices_file_moved_aside_allows_saving() {
        let dir = temp_dir();
        fs::write(dir.join("devices.json"), "{\"version\":1,\"devi").expect("written");
        let mut store = Store::new(Some(dir.join(FILE_NAME)));
        let (list, loaded) = store.load_devices();
        assert!(list.list().is_empty());
        assert!(matches!(
            loaded,
            devices::Loaded::Corrupt {
                backup: Some(_),
                ..
            }
        ));
        store.save_devices(&[]).expect("saved");
        assert!(dir.join("devices.json.corrupt").exists());
    }

    fn named(id: u128, name: &str) -> Workout {
        Workout {
            id: fennecpace_core::workout::model::WorkoutId::from_u128(id),
            name: name.to_owned(),
            blocks: Vec::new(),
        }
    }

    #[test]
    fn two_windows_keep_each_others_workouts() {
        let path = temp_dir().join(FILE_NAME);
        let (mut a, mut b) = (
            Store::new(Some(path.clone())),
            Store::new(Some(path.clone())),
        );
        a.load_workouts();
        b.load_workouts();
        // Both count their new workouts from the same id.
        a.save_workouts(&[named(1, "A")]).expect("saved");
        b.save_workouts(&[named(1, "B")]).expect("saved");
        a.save_workouts(&[named(1, "A"), named(2, "A2")])
            .expect("saved");
        b.save_workouts(&[named(1, "B")]).expect("saved");
        let names = |path: &Path| {
            let mut names: Vec<String> = Store::new(Some(path.to_owned()))
                .load_workouts()
                .0
                .into_iter()
                .map(|w| w.name)
                .collect();
            names.sort();
            names
        };
        let kept = names(&path);
        assert!(kept.contains(&"B".to_owned()), "{kept:?}");
        assert!(kept.contains(&"A (other window)".to_owned()), "{kept:?}");
        assert!(kept.iter().any(|n| n.starts_with("A2")), "{kept:?}");
        // Saving the same again adds nothing.
        a.save_workouts(&[named(1, "A"), named(2, "A2")])
            .expect("saved");
        b.save_workouts(&[named(1, "B")]).expect("saved");
        assert_eq!(names(&path), kept);
    }

    #[test]
    fn two_windows_keep_each_others_settings_and_devices() {
        use crate::model::types::FoundKind;
        use fennecpace_core::session::UnixMillis;
        let path = temp_dir().join(FILE_NAME);
        let (mut a, mut b) = (
            Store::new(Some(path.clone())),
            Store::new(Some(path.clone())),
        );
        let (mut in_a, _) = a.load();
        let (mut in_b, _) = b.load();
        in_a.cap_speed = 900;
        a.save(&in_a).expect("saved");
        in_b.units = Units::Imperial;
        b.save(&in_b).expect("saved");
        assert!(matches!(
            load(&path),
            Loaded::Read(s) if s.cap_speed == 900 && s.units == Units::Imperial
        ));

        let (mut of_a, _) = a.load_devices();
        let (mut of_b, _) = b.load_devices();
        of_a.remember("a", FoundKind::Treadmill, Some("Belt"), UnixMillis(1));
        a.save_devices(of_a.list()).expect("saved");
        of_b.remember("b", FoundKind::HeartRateSensor, None, UnixMillis(2));
        b.save_devices(of_b.list()).expect("saved");
        a.save_devices(of_a.list()).expect("saved");
        let (list, _) = Store::new(Some(path)).load_devices();
        assert!(list.get("a").is_some() && list.get("b").is_some());
    }

    #[test]
    fn a_file_that_turned_newer_or_corrupt_since_the_start_is_not_lost() {
        let dir = temp_dir();
        let path = dir.join("workouts.json");
        let mut store = Store::new(Some(dir.join(FILE_NAME)));
        store.load_workouts();
        let newer = r#"{"version":7,"workouts":[]}"#;
        fs::write(&path, newer).expect("written");
        let error = store.save_workouts(&[named(1, "A")]).expect_err("refused");
        assert_eq!(error.kind(), io::ErrorKind::PermissionDenied);
        assert_eq!(fs::read_to_string(&path).expect("kept"), newer);
        fs::write(&path, "[").expect("written");
        store.save_workouts(&[named(1, "A")]).expect("saved");
        assert!(dir.join("workouts.json.corrupt").exists());
        // Gone altogether: written anew, with everything this window knows.
        fs::remove_file(&path).expect("removed");
        store.save_workouts(&[named(1, "A")]).expect("saved");
        assert_eq!(store.load_workouts().0, [named(1, "A")]);
    }

    /// How each of the three files is loaded and saved.
    type Save = fn(&mut Store) -> io::Result<()>;
    type Load = fn(&mut Store);
    const FILES: [(&str, Load, Save); 3] = [
        (
            FILE_NAME,
            |s| drop(s.load()),
            |s| s.save(&Settings::default()),
        ),
        (
            workouts::FILE_NAME,
            |s| drop(s.load_workouts()),
            |s| s.save_workouts(&[]),
        ),
        (
            devices::FILE_NAME,
            |s| drop(s.load_devices()),
            |s| s.save_devices(&[]),
        ),
    ];

    /// `spoil` makes the file one that must be left alone: before the start, and again after it.
    fn assert_never_overwritten(
        name: &str,
        load: Load,
        save: Save,
        spoil: impl Fn(&Path),
        intact: impl Fn(&Path) -> bool,
    ) {
        for before_the_start in [true, false] {
            let dir = temp_dir();
            let path = dir.join(name);
            let mut store = Store::new(Some(dir.join(FILE_NAME)));
            if before_the_start {
                spoil(&path);
                load(&mut store);
            } else {
                load(&mut store);
                spoil(&path);
            }
            for _ in 0..2 {
                save(&mut store).expect_err(name);
                assert!(
                    intact(&path),
                    "{name}, before the start: {before_the_start}"
                );
            }
            let temp = path.with_file_name(format!("{name}{TEMP}"));
            assert!(!temp.exists());
        }
    }

    #[test]
    fn an_unreadable_file_is_never_overwritten() {
        for (name, load, save) in FILES {
            // A directory in its place: it is there and cannot be read.
            assert_never_overwritten(
                name,
                load,
                save,
                |path| fs::create_dir(path).expect("made"),
                Path::is_dir,
            );
        }
    }

    #[test]
    fn a_damaged_file_that_cannot_be_moved_aside_is_never_overwritten() {
        for (name, load, save) in FILES {
            assert_never_overwritten(
                name,
                load,
                save,
                |path| {
                    fs::write(path, "{ damaged").expect("written");
                    // Every name for a copy is taken.
                    fs::write(path.with_file_name(format!("{name}.corrupt")), "").expect("made");
                    for n in 2..=100 {
                        let copy = path.with_file_name(format!("{name}.corrupt-{n}"));
                        fs::write(copy, "").expect("made");
                    }
                },
                |path| fs::read_to_string(path).is_ok_and(|text| text == "{ damaged"),
            );
        }
    }

    #[test]
    fn a_newer_file_is_never_overwritten() {
        const NEWER: &str = r#"{"version":99}"#;
        // A newer settings file is loaded (see the module text).
        for (name, load, save) in &FILES[1..] {
            assert_never_overwritten(
                name,
                *load,
                *save,
                |path| fs::write(path, NEWER).expect("written"),
                |path| fs::read_to_string(path).is_ok_and(|text| text == NEWER),
            );
        }
        // The rule itself holds for the settings too, should their format ever refuse one.
        let path = temp_dir().join(FILE_NAME);
        let newer = |_: &Path| Loaded::<Settings>::Newer { version: 99 };
        let merge = |_: &Settings, mine: &Settings, _: &Settings| Ok(mine.clone());
        let write = |_: &Path, _: &Settings| panic!("overwritten");
        for load_first in [true, false] {
            let mut kept = Kept::new("settings");
            if load_first {
                kept.load(Some(&path), newer);
            }
            let error = kept
                .save(Some(&path), Settings::default(), newer, merge, write)
                .expect_err("refused");
            assert_eq!(error.kind(), io::ErrorKind::PermissionDenied);
        }
    }

    #[test]
    fn a_byte_order_mark_does_not_make_a_file_corrupt() {
        let path = temp_dir().join(FILE_NAME);
        fs::write(&path, "\u{feff}{\"units\":\"imperial\"}").expect("written");
        assert!(matches!(load(&path), Loaded::Read(s) if s.units == Units::Imperial));
    }

    #[test]
    fn a_write_that_fails_leaves_no_temporary_file() {
        let dir = temp_dir();
        let path = dir.join(FILE_NAME);
        // A directory cannot be replaced by the finished file.
        fs::create_dir(&path).expect("made");
        write_atomic(&path, "{}").expect_err("refused");
        assert_eq!(fs::read_dir(&dir).expect("listed").count(), 1);
    }

    #[test]
    fn a_save_waits_only_briefly_for_the_other_window() {
        let path = temp_dir().join(FILE_NAME);
        let mut store = Store::new(Some(path.clone()));
        let (settings, _) = store.load();
        let held = write_lock(&path).expect("lock");
        assert!(held.is_some());
        let error = store.save(&settings).expect_err("busy");
        assert_eq!(error.kind(), io::ErrorKind::WouldBlock);
        drop(held);
        store.save(&settings).expect("saved");
    }

    #[test]
    fn store_without_path_keeps_settings_in_memory() {
        let mut store = Store::new(None);
        assert!(matches!(store.load().1, Loaded::Missing));
        store.save(&Settings::default()).expect("nothing to do");
    }
}
