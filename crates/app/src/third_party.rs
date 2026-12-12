//! The third-party software in the program, for Settings, About, "Licences", part
//! "Libraries": the list built into the program, filtered as the user types, and the file
//! with every licence text that ships beside it.
//!
//! The list is `packaging/licences/libraries.tsv`, generated from Cargo.lock by
//! `packaging/licences/generate.py` (CI fails when it is out of date). Each line names the
//! platforms whose program contains the part; this program shows its own platform's lines,
//! without the system libraries it only links (those are in the full file). The full file,
//! `THIRD-PARTY-LICENSES.txt`, is in every package: beside the program (archives, Windows),
//! under `share/doc/fennecpace` (Debian package, AppImage) or `share/licenses/fennecpace`
//! (Arch and RPM packages) next to the `bin` folder, and among the APK's assets, which the
//! Android crate hands to the share sheet ([`set_opener`]).

use std::path::{Path, PathBuf};
use std::rc::Rc;

use slint::{ComponentHandle, ModelRc, SharedString, VecModel};

use crate::ui;

/// The list as built into the program.
pub const LIBRARIES: &str = include_str!("../../../packaging/licences/libraries.tsv");

/// The name of the file with every licence text.
pub const FILE_NAME: &str = "THIRD-PARTY-LICENSES.txt";

/// One part of the list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Library {
    /// Crate or component name.
    pub name: String,
    /// Its version ("system" for a system library).
    pub version: String,
    /// The platforms whose program holds it: `L` Linux, `W` Windows, `A` Android.
    pub platforms: String,
    /// The licence FennecPace uses (one of a choice, or every licence that applies together).
    pub licence: String,
    /// The licence expression of the part, as it states it.
    pub expression: String,
    /// `crate`, `bundled` (shipped, not through Cargo) or `system` (linked, not shipped).
    pub kind: String,
    /// Where its source is.
    pub url: String,
}

/// The lines of `text` (the format of [`LIBRARIES`]); comment lines start with `#`.
///
/// # Errors
///
/// A line without exactly seven tab-separated fields, or with an empty name, version,
/// platform set or licence; the message names the line.
pub fn parse(text: &str) -> Result<Vec<Library>, String> {
    let mut list = Vec::new();
    for (number, line) in text.lines().enumerate() {
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let fields: Vec<&str> = line.split('\t').collect();
        let [name, version, platforms, licence, expression, kind, url] = fields[..] else {
            return Err(format!(
                "line {}: {} fields, expected 7",
                number + 1,
                fields.len()
            ));
        };
        if [name, version, platforms, licence]
            .iter()
            .any(|f| f.is_empty())
        {
            return Err(format!("line {}: an empty field", number + 1));
        }
        list.push(Library {
            name: name.to_owned(),
            version: version.to_owned(),
            platforms: platforms.to_owned(),
            licence: licence.to_owned(),
            expression: expression.to_owned(),
            kind: kind.to_owned(),
            url: url.to_owned(),
        });
    }
    Ok(list)
}

/// This program's platform letter in the list.
#[must_use]
pub const fn platform() -> char {
    if cfg!(target_os = "android") {
        'A'
    } else if cfg!(windows) {
        'W'
    } else {
        'L'
    }
}

/// The parts of `list` that the program of `platform` contains (system libraries left out),
/// in the list's order.
#[must_use]
pub fn shipped(list: &[Library], platform: char) -> Vec<Library> {
    list.iter()
        .filter(|l| l.kind != "system" && l.platforms.contains(platform))
        .cloned()
        .collect()
}

/// One line on `list`: how many libraries, and how many under each of the three most common
/// licences ("412 libraries: MIT 296, Unicode-3.0 22, Apache-2.0 18; 76 under 9 other
/// licences.").
#[must_use]
pub fn summary(list: &[Library]) -> String {
    if list.is_empty() {
        return "No libraries listed.".to_owned();
    }
    let mut counts: Vec<(&str, usize)> = Vec::new();
    for l in list {
        match counts.iter_mut().find(|(name, _)| *name == l.licence) {
            Some((_, n)) => *n += 1,
            None => counts.push((&l.licence, 1)),
        }
    }
    counts.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(b.0)));
    let top: Vec<String> = counts
        .iter()
        .take(3)
        .map(|(name, n)| format!("{name} {n}"))
        .collect();
    let rest: usize = counts.iter().skip(3).map(|(_, n)| n).sum();
    let others = counts.len().saturating_sub(3);
    let tail = match others {
        0 => String::new(),
        1 => format!("; {rest} under 1 other licence"),
        _ => format!("; {rest} under {others} other licences"),
    };
    let noun = if list.len() == 1 {
        "library"
    } else {
        "libraries"
    };
    format!("{} {noun}: {}{tail}.", list.len(), top.join(", "))
}

/// The parts whose name, version or the licence we use hold every word of `query` (any
/// order, any case), so a licence's name lists what the summary counts under it; all of them
/// for a query without words.
#[must_use]
pub fn matching<'a>(list: &'a [Library], query: &str) -> Vec<&'a Library> {
    if query.split_whitespace().next().is_none() {
        return list.iter().collect();
    }
    list.iter()
        .filter(|l| {
            crate::search::matches(query, &format!("{} {} {}", l.name, l.version, l.licence))
        })
        .collect()
}

/// Where the full file may be, for a program at `exe`: beside it, then the documentation and
/// licence folders of a package that installs it in a `bin` folder.
#[must_use]
pub fn file_candidates(exe: Option<&Path>) -> Vec<PathBuf> {
    let Some(dir) = exe.and_then(Path::parent) else {
        return Vec::new();
    };
    let mut found = vec![dir.join(FILE_NAME)];
    if let Some(prefix) = dir.parent() {
        found.push(prefix.join("share/doc/fennecpace").join(FILE_NAME));
        found.push(prefix.join("share/licenses/fennecpace").join(FILE_NAME));
    }
    found
}

/// The full file of this installation, if it is where a package puts it (a debug build run
/// from the source tree also finds the committed one); on Android `None` (it is an asset
/// there, see [`set_opener`]).
#[must_use]
pub fn installed_file() -> Option<PathBuf> {
    if cfg!(target_os = "android") {
        return None;
    }
    let exe = std::env::current_exe().ok();
    let mut candidates = file_candidates(exe.as_deref());
    if cfg!(debug_assertions) {
        candidates.push(
            Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../packaging/licences")
                .join(FILE_NAME),
        );
    }
    candidates.into_iter().find(|p| p.is_file())
}

/// The line under the list that says where the full file is.
#[must_use]
pub fn file_note(found: Option<&Path>) -> String {
    match found {
        Some(path) => format!("Every licence text: {}", path.display()),
        None => format!("Every licence text: {FILE_NAME}, in the package beside the program."),
    }
}

/// Fills the "Libraries" part of `window` with this platform's list and makes its filter and
/// its Open button work. On the desktop Open shows the installed file with the system's
/// viewer; without one the button is disabled.
pub fn show(window: &ui::AppWindow) {
    let list = match parse(LIBRARIES) {
        Ok(list) => shipped(&list, platform()),
        Err(error) => {
            eprintln!("fennecpace: the built-in list of libraries is damaged: {error}");
            Vec::new()
        }
    };
    let settings = window.global::<ui::Settings>();
    settings.set_licence_summary(summary(&list).into());
    let list = Rc::new(list);
    set_rows(window, &list, "");
    let weak = window.as_weak();
    let all = Rc::clone(&list);
    settings.on_licence_filter(move |query| {
        if let Some(window) = weak.upgrade() {
            set_rows(&window, &all, &query);
        }
    });
    let file = installed_file();
    settings.set_licence_file(file_note(file.as_deref()).into());
    settings.set_licence_can_open(file.is_some());
    if let Some(file) = file {
        let weak = window.as_weak();
        settings.on_open_licence_file(move || {
            if let Err(error) = open_file(&file)
                && let Some(window) = weak.upgrade()
            {
                window
                    .global::<ui::Settings>()
                    .set_licence_file(format!("Could not open the file: {error}").into());
            }
        });
    }
}

/// Replaces what the Open button does, with `label` on it: on Android, hand the APK's copy of
/// the file to the share sheet. `open` returns a line for the user on failure.
pub fn set_opener(
    window: &ui::AppWindow,
    label: &str,
    note: &str,
    open: impl Fn() -> Result<(), String> + 'static,
) {
    let settings = window.global::<ui::Settings>();
    settings.set_licence_open_label(label.into());
    settings.set_licence_file(note.into());
    settings.set_licence_can_open(true);
    let weak = window.as_weak();
    settings.on_open_licence_file(move || {
        if let Err(error) = open()
            && let Some(window) = weak.upgrade()
        {
            window
                .global::<ui::Settings>()
                .set_licence_file(error.into());
        }
    });
}

fn set_rows(window: &ui::AppWindow, list: &[Library], query: &str) {
    let rows: Vec<ui::LicenceRow> = matching(list, query)
        .into_iter()
        .map(|l| ui::LicenceRow {
            name: SharedString::from(l.name.as_str()),
            detail: SharedString::from(format!("{} · {}", l.version, l.licence)),
        })
        .collect();
    window
        .global::<ui::Settings>()
        .set_licence_rows(ModelRc::new(VecModel::from(rows)));
}

/// Shows `path` with the system's program for text files; does not wait for it.
fn open_file(path: &Path) -> Result<(), String> {
    use std::process::{Command, Stdio};
    let mut command = if cfg!(windows) {
        let mut c = Command::new("rundll32.exe");
        c.arg("url.dll,FileProtocolHandler").arg(path);
        c
    } else {
        let mut c = Command::new("xdg-open");
        c.arg(path);
        c
    };
    let mut child = command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| e.to_string())?;
    // Reaped in the background, so no zombie is left.
    std::thread::spawn(move || child.wait());
    Ok(())
}

#[cfg(test)]
mod tests {
    #![expect(
        clippy::expect_used,
        reason = "test code: a failed expectation is a failed test"
    )]

    use super::*;

    fn lib(name: &str, licence: &str) -> Library {
        Library {
            name: name.to_owned(),
            version: "1.0.0".to_owned(),
            platforms: "LWA".to_owned(),
            licence: licence.to_owned(),
            expression: licence.to_owned(),
            kind: "crate".to_owned(),
            url: String::new(),
        }
    }

    #[test]
    fn the_built_in_list_parses_and_is_sorted() {
        let list = parse(LIBRARIES).expect("parses");
        assert!(list.len() > 100, "only {} parts", list.len());
        let keys: Vec<String> = list.iter().map(|l| l.name.to_lowercase()).collect();
        let mut sorted = keys.clone();
        sorted.sort();
        assert_eq!(keys, sorted, "sorted by name, any case");
        for l in &list {
            assert!(
                l.platforms.chars().all(|c| "LWA".contains(c)),
                "{}: {}",
                l.name,
                l.platforms
            );
            assert!(["crate", "bundled", "system"].contains(&l.kind.as_str()));
        }
    }

    #[test]
    fn every_platform_has_its_parts_and_the_toolkit_under_the_gpl() {
        let list = parse(LIBRARIES).expect("parses");
        for p in ['L', 'W', 'A'] {
            let shipped = shipped(&list, p);
            assert!(shipped.len() > 100, "{p}: {}", shipped.len());
            assert!(shipped.iter().all(|l| l.kind != "system"));
            assert!(
                shipped
                    .iter()
                    .any(|l| l.name == "slint" && l.licence == "GPL-3.0-only"),
                "{p}"
            );
        }
        // System libraries are only in the full file.
        assert!(list.iter().any(|l| l.kind == "system"));
    }

    #[test]
    fn a_bad_line_is_an_error_that_names_it() {
        assert_eq!(parse("# head\n\n").expect("empty"), Vec::new());
        assert_eq!(
            parse("# head\na\t1\tL\tMIT\tMIT\tcrate").expect_err("six fields"),
            "line 2: 6 fields, expected 7"
        );
        assert_eq!(
            parse("a\t1\t\tMIT\tMIT\tcrate\tu").expect_err("no platform"),
            "line 1: an empty field"
        );
    }

    #[test]
    fn the_summary_names_the_three_largest_licences() {
        let list = [
            lib("a", "MIT"),
            lib("b", "MIT"),
            lib("c", "Apache-2.0"),
            lib("d", "ISC"),
            lib("e", "Zlib"),
            lib("f", "BSD-3-Clause"),
        ];
        assert_eq!(
            summary(&list),
            "6 libraries: MIT 2, Apache-2.0 1, BSD-3-Clause 1; 2 under 2 other licences."
        );
        assert_eq!(summary(&list[..1]), "1 library: MIT 1.");
        assert_eq!(
            summary(&list[..4]),
            "4 libraries: MIT 2, Apache-2.0 1, ISC 1."
        );
        assert_eq!(
            summary(&list[2..]),
            "4 libraries: Apache-2.0 1, BSD-3-Clause 1, ISC 1; 1 under 1 other licence."
        );
        assert_eq!(summary(&[]), "No libraries listed.");
    }

    #[test]
    fn the_filter_reads_name_version_and_licence() {
        let list = [lib("serde", "MIT"), lib("ring", "Apache-2.0 AND ISC")];
        assert_eq!(matching(&list, "").len(), 2);
        assert_eq!(matching(&list, "   ").len(), 2);
        assert_eq!(matching(&list, "SER")[0].name, "serde");
        assert_eq!(matching(&list, "isc apache")[0].name, "ring");
        assert_eq!(matching(&list, "1.0.0").len(), 2);
        assert!(matching(&list, "gpl").is_empty());
        // The licence we use, not one only offered.
        let mut dual = lib("dual", "MIT");
        dual.expression = "MIT OR Apache-2.0".to_owned();
        assert!(matching(&[dual], "apache").is_empty());
    }

    #[test]
    fn the_file_is_looked_for_beside_the_program_then_in_the_package_folders() {
        assert!(file_candidates(None).is_empty());
        let found = file_candidates(Some(Path::new("/usr/bin/fennecpace")));
        assert_eq!(
            found,
            [
                PathBuf::from("/usr/bin/THIRD-PARTY-LICENSES.txt"),
                PathBuf::from("/usr/share/doc/fennecpace/THIRD-PARTY-LICENSES.txt"),
                PathBuf::from("/usr/share/licenses/fennecpace/THIRD-PARTY-LICENSES.txt"),
            ]
        );
        assert_eq!(
            file_note(None),
            "Every licence text: THIRD-PARTY-LICENSES.txt, in the package beside the program."
        );
    }
}
