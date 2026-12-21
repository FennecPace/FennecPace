//! The system's own file dialogs on the desktop: "Open" for the import of a data file
//! ([`open_data_file`]) and "Save as" for every export ([`save_file`]).
//!
//! - Linux: the XDG desktop portal's file chooser over the session bus (the `dbus` library the
//!   app already links), so the desktop's own dialog opens under Wayland and X11 alike, with no
//!   toolkit linked into the app. A missing bus or portal, a portal without a file chooser and a
//!   dialog that ended in an error all answer [`DialogAnswer::Unavailable`]; the caller then
//!   falls back to what the app did without a dialog.
//! - Windows: the native common item dialog through `rfd`. It reports a dialog that could not
//!   be shown the same as a cancel, so on Windows there is no fallback.
//!
//! Every function here blocks until the user answers: call it from a thread of its own, never
//! from the UI's or the driver's. The dialogs have no parent window; the start folder is the
//! system's choice. A "Save as" dialog asks itself before it replaces a file.

#[cfg(any(target_os = "linux", test))]
use std::path::PathBuf;

use crate::backup::pick::{Picked, PickedFile};
use crate::export::{DialogAnswer, FileKind};

/// A file-type filter of a dialog: its name in the list and the extensions it shows (none:
/// every file).
#[derive(Debug, Clone, PartialEq, Eq)]
struct Filter {
    name: String,
    extensions: Vec<String>,
}

/// The name of the filter that shows every file, next to the file type's.
const ALL_FILES: &str = "All files";

/// The import: one data file, from anywhere on the computer.
#[must_use]
pub fn open_data_file() -> Picked {
    open_file("Import data", DATA_FILES, &["json"])
}

/// The import of workouts: one workout file, from anywhere on the computer.
#[must_use]
pub fn open_workout_file() -> Picked {
    open_file(
        "Import workouts",
        "Workout files",
        &[crate::workout_file::EXTENSION, crate::zwo::EXTENSION],
    )
}

/// The import of a run: one run file, from anywhere on the computer.
#[must_use]
pub fn open_run_file() -> Picked {
    open_file("Import run", RUN_FILES, &[crate::run_file::EXTENSION])
}

/// The filter name of a run file.
const RUN_FILES: &str = "FennecPace run files";
/// The filter name of the user's data file.
const DATA_FILES: &str = "FennecPace data files";
/// The filter name of a workout file.
const WORKOUT_FILES: &str = "FennecPace workout files";

fn open_file(title: &str, files: &str, extensions: &[&str]) -> Picked {
    let filter = Filter {
        name: files.to_owned(),
        extensions: extensions.iter().map(|e| (*e).to_owned()).collect(),
    };
    match platform::open(title, &filter) {
        DialogAnswer::Path(path) => Picked::File(PickedFile {
            name: path.display().to_string(),
            path,
            copy: false,
        }),
        DialogAnswer::Cancelled => Picked::Cancelled,
        DialogAnswer::Unavailable(why) => Picked::Unavailable(why),
    }
}

/// An export: where to save the file of `kind` that the app would call `suggested`.
#[must_use]
pub fn save_file(kind: Option<FileKind>, suggested: &str) -> DialogAnswer {
    platform::save(title(kind), suggested, &filter_for(kind, suggested))
}

/// The title of the "Save as" dialog for a file of `kind`.
fn title(kind: Option<FileKind>) -> &'static str {
    match kind {
        Some(FileKind::Data) => "Export data",
        Some(FileKind::Run) => "Export run",
        Some(FileKind::CheckReport) => "Export check report",
        Some(FileKind::DebugInfo) => "Export debug info",
        Some(FileKind::Workouts) => "Export workouts",
        None => "Save file",
    }
}

/// The filter of the file `name`: by its extension ("FIT files", "ZIP files"); the data file
/// by its own name.
fn filter_for(kind: Option<FileKind>, name: &str) -> Filter {
    let extension = name
        .rsplit_once('.')
        .map(|(_, e)| e.to_owned())
        .unwrap_or_default();
    let name = match kind {
        Some(FileKind::Data) => DATA_FILES.to_owned(),
        Some(FileKind::Workouts) if extension == crate::workout_file::EXTENSION => {
            WORKOUT_FILES.to_owned()
        }
        _ if extension.is_empty() => ALL_FILES.to_owned(),
        _ => format!("{} files", extension.to_uppercase()),
    };
    Filter {
        name,
        extensions: if extension.is_empty() {
            Vec::new()
        } else {
            vec![extension]
        },
    }
}

#[cfg(target_os = "linux")]
mod platform {
    //! The XDG desktop portal's `org.freedesktop.portal.FileChooser`: `OpenFile` or `SaveFile`
    //! returns a request object at once; the user's answer comes later as that request's
    //! `Response` signal (0: chosen, 1: cancelled, 2: ended otherwise).

    use std::sync::atomic::{AtomicU32, Ordering};
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    use dbus::arg::{PropMap, RefArg, Variant};
    use dbus::blocking::Connection;
    use dbus::message::MatchRule;

    use super::{ALL_FILES, DialogAnswer, Filter};

    const PORTAL: &str = "org.freedesktop.portal.Desktop";
    const PORTAL_PATH: &str = "/org/freedesktop/portal/desktop";
    const FILE_CHOOSER: &str = "org.freedesktop.portal.FileChooser";
    const REQUEST: &str = "org.freedesktop.portal.Request";
    /// Longest wait for the portal to take the request; the user's answer has no limit.
    const CALL_TIMEOUT: Duration = Duration::from_secs(25);

    /// Every `Response` heard: the request's path, the code, the chosen files' URIs.
    type Heard = Arc<Mutex<Vec<(String, u32, Vec<String>)>>>;

    /// A portal filter: its name and `(0, glob)` patterns.
    type PortalFilter = (String, Vec<(u32, String)>);

    pub(super) fn open(title: &str, filter: &Filter) -> DialogAnswer {
        answer(ask("OpenFile", title, filter, None))
    }

    pub(super) fn save(title: &str, suggested: &str, filter: &Filter) -> DialogAnswer {
        answer(ask("SaveFile", title, filter, Some(suggested)))
    }

    fn answer(asked: Result<DialogAnswer, String>) -> DialogAnswer {
        asked.unwrap_or_else(DialogAnswer::Unavailable)
    }

    fn ask(
        method: &str,
        title: &str,
        filter: &Filter,
        suggested: Option<&str>,
    ) -> Result<DialogAnswer, String> {
        let conn = Connection::new_session().map_err(|e| format!("no session bus: {e}"))?;
        let token = handle_token();
        let expected = request_path(&conn.unique_name(), &token);
        // Every answer heard, by the request's path; listened for before asking, so none is
        // missed.
        let heard: Heard = Arc::default();
        let into = Arc::clone(&heard);
        conn.add_match(
            MatchRule::new_signal(REQUEST, "Response"),
            move |(code, results): (u32, PropMap), _: &Connection, msg: &dbus::Message| {
                if let (Some(path), Ok(mut heard)) = (msg.path(), into.lock()) {
                    heard.push((path.to_string(), code, uris(&results)));
                }
                true
            },
        )
        .map_err(|e| format!("the portal's answer cannot be heard: {e}"))?;
        let proxy = conn.with_proxy(PORTAL, PORTAL_PATH, CALL_TIMEOUT);
        let (handle,): (dbus::Path<'static>,) = proxy
            .method_call(
                FILE_CHOOSER,
                method,
                ("", title, options(&token, filter, suggested)),
            )
            .map_err(|e| format!("no file chooser portal: {e}"))?;
        // An old portal answers on a path of its own.
        let handle = handle.to_string();
        loop {
            let found = heard
                .lock()
                .map_err(|_| "the portal's answer was lost".to_owned())?
                .iter()
                .find(|(path, _, _)| *path == handle || *path == expected)
                .map(|(_, code, uris)| response(*code, uris));
            if let Some(found) = found {
                return Ok(found);
            }
            conn.process(Duration::from_secs(1))
                .map_err(|e| format!("the portal went away: {e}"))?;
        }
    }

    /// The options of the call: the token, the filters (the file type's first and chosen,
    /// then every file) and, for a save, the suggested name.
    fn options(token: &str, filter: &Filter, suggested: Option<&str>) -> PropMap {
        let own: PortalFilter = (filter.name.clone(), globs(&filter.extensions));
        let all: PortalFilter = (ALL_FILES.to_owned(), vec![(0, "*".to_owned())]);
        let mut options = PropMap::new();
        options.insert(
            "handle_token".to_owned(),
            Variant(Box::new(token.to_owned()) as Box<dyn RefArg>),
        );
        options.insert(
            "current_filter".to_owned(),
            Variant(Box::new(own.clone()) as Box<dyn RefArg>),
        );
        options.insert(
            "filters".to_owned(),
            Variant(Box::new(vec![own, all]) as Box<dyn RefArg>),
        );
        if let Some(name) = suggested {
            options.insert(
                "current_name".to_owned(),
                Variant(Box::new(name.to_owned()) as Box<dyn RefArg>),
            );
        }
        options
    }

    /// `*.json`; every file for no extension.
    pub(super) fn globs(extensions: &[String]) -> Vec<(u32, String)> {
        if extensions.is_empty() {
            vec![(0, "*".to_owned())]
        } else {
            extensions.iter().map(|e| (0, format!("*.{e}"))).collect()
        }
    }

    /// A token for the request's path: letters, digits and `_` only, new for every call.
    fn handle_token() -> String {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        format!(
            "fennecpace_{}_{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        )
    }

    /// Where the portal puts the request of the connection `sender` (`:1.42`) for `token`.
    pub(super) fn request_path(sender: &str, token: &str) -> String {
        format!(
            "{PORTAL_PATH}/request/{}/{token}",
            sender.trim_start_matches(':').replace('.', "_")
        )
    }

    /// The `uris` of a response's results.
    fn uris(results: &PropMap) -> Vec<String> {
        results
            .get("uris")
            .and_then(|v| v.0.as_iter())
            .map(|items| {
                items
                    .filter_map(|item| item.as_str().map(str::to_owned))
                    .collect()
            })
            .unwrap_or_default()
    }

    /// What a `Response` means.
    pub(super) fn response(code: u32, uris: &[String]) -> DialogAnswer {
        match code {
            0 => match uris.first() {
                None => DialogAnswer::Cancelled,
                Some(uri) => super::local_path(uri).map_or_else(
                    || DialogAnswer::Unavailable(format!("not a local file: {uri}")),
                    DialogAnswer::Path,
                ),
            },
            1 => DialogAnswer::Cancelled,
            other => DialogAnswer::Unavailable(format!("the dialog ended with code {other}")),
        }
    }
}

#[cfg(windows)]
mod platform {
    //! The common item dialog (`IFileOpenDialog`, `IFileSaveDialog`) through `rfd`, which runs
    //! it on the calling thread with COM set up for that thread.

    use super::{ALL_FILES, DialogAnswer, Filter};

    fn dialog(title: &str, filter: &Filter) -> rfd::FileDialog {
        let dialog = rfd::FileDialog::new().set_title(title);
        let dialog = if filter.extensions.is_empty() {
            dialog
        } else {
            dialog.add_filter(filter.name.as_str(), &filter.extensions)
        };
        // rfd writes `*.{extension}`: `*` gives `*.*`.
        dialog.add_filter(ALL_FILES, &["*"])
    }

    pub(super) fn open(title: &str, filter: &Filter) -> DialogAnswer {
        dialog(title, filter)
            .pick_file()
            .map_or(DialogAnswer::Cancelled, DialogAnswer::Path)
    }

    pub(super) fn save(title: &str, suggested: &str, filter: &Filter) -> DialogAnswer {
        dialog(title, filter)
            .set_file_name(suggested)
            .save_file()
            .map_or(DialogAnswer::Cancelled, DialogAnswer::Path)
    }
}

/// The path of a `file://` URI, percent escapes decoded; `None` for any other URI.
#[cfg(any(target_os = "linux", test))]
fn local_path(uri: &str) -> Option<PathBuf> {
    let rest = uri.strip_prefix("file://")?;
    // An empty host or `localhost`; the path starts with `/`.
    let rest = rest.strip_prefix("localhost").unwrap_or(rest);
    if !rest.starts_with('/') {
        return None;
    }
    let bytes = rest.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        let escaped = (bytes[i] == b'%')
            .then(|| bytes.get(i + 1..i + 3))
            .flatten()
            .and_then(|hex| std::str::from_utf8(hex).ok())
            .and_then(|hex| u8::from_str_radix(hex, 16).ok());
        match escaped {
            Some(byte) => {
                out.push(byte);
                i += 3;
            }
            None => {
                out.push(bytes[i]);
                i += 1;
            }
        }
    }
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStringExt as _;
        Some(PathBuf::from(std::ffi::OsString::from_vec(out)))
    }
    #[cfg(not(unix))]
    {
        String::from_utf8(out).ok().map(PathBuf::from)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn file_uris_become_paths_with_their_escapes_decoded() {
        assert_eq!(
            local_path("file:///home/me/My%20Files/fennecpace-data-1.json"),
            Some(PathBuf::from("/home/me/My Files/fennecpace-data-1.json"))
        );
        assert_eq!(
            local_path("file://localhost/tmp/a%25b.fit"),
            Some(PathBuf::from("/tmp/a%b.fit"))
        );
        // A stray `%` stays as it is.
        assert_eq!(
            local_path("file:///tmp/100%"),
            Some(PathBuf::from("/tmp/100%"))
        );
        assert_eq!(local_path("https://example.org/a.json"), None);
        assert_eq!(local_path("file://host/a.json"), None);
    }

    #[test]
    fn each_kind_gets_its_title_and_the_filter_of_its_file_type() {
        assert_eq!(title(Some(FileKind::Data)), "Export data");
        assert_eq!(title(Some(FileKind::Run)), "Export run");
        assert_eq!(
            filter_for(Some(FileKind::Run), "fennecpace-run-20261209-0730.fit"),
            Filter {
                name: "FIT files".to_owned(),
                extensions: vec!["fit".to_owned()]
            }
        );
        assert_eq!(
            filter_for(Some(FileKind::Workouts), "hills.zwo"),
            Filter {
                name: "ZWO files".to_owned(),
                extensions: vec!["zwo".to_owned()]
            }
        );
        assert_eq!(
            filter_for(Some(FileKind::Data), "fennecpace-data-20261209-073015.json"),
            Filter {
                name: "FennecPace data files".to_owned(),
                extensions: vec!["json".to_owned()]
            }
        );
        assert_eq!(filter_for(None, "notes").name, ALL_FILES);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn portal_answers_and_request_paths() {
        use platform::{globs, request_path, response};
        assert_eq!(
            request_path(":1.42", "fennecpace_7_0"),
            "/org/freedesktop/portal/desktop/request/1_42/fennecpace_7_0"
        );
        assert_eq!(
            globs(&["fpworkouts".to_owned(), "zwo".to_owned()]),
            [(0, "*.fpworkouts".to_owned()), (0, "*.zwo".to_owned())]
        );
        assert_eq!(globs(&[]), [(0, "*".to_owned())]);
        assert_eq!(
            response(0, &["file:///tmp/a%20b.json".to_owned()]),
            DialogAnswer::Path(PathBuf::from("/tmp/a b.json"))
        );
        assert_eq!(response(0, &[]), DialogAnswer::Cancelled);
        assert_eq!(response(1, &[]), DialogAnswer::Cancelled);
        assert!(matches!(response(2, &[]), DialogAnswer::Unavailable(_)));
        assert!(matches!(
            response(0, &["https://example.org/a.json".to_owned()]),
            DialogAnswer::Unavailable(_)
        ));
    }
}
