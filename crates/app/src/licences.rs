//! The licence notice shown in Settings, About, "Licences": the voices of the voice cues and
//! the libraries the built-in voice needs, with their licences and attribution lines.
//!
//! The text is `packaging/voice/NOTICE.txt`. The desktop packages ship it in the voice folder
//! with the runtime's licence appended ([`NOTICE`] there, found as the built-in voice is), and
//! that copy is shown when it is there; otherwise the text built into the program
//! ([`EMBEDDED`]). On Android the app shows the APK's asset (built from the same file, see
//! `fennecpace-android`) through [`show`].

use std::path::{Path, PathBuf};

use slint::ComponentHandle;

use crate::ui;

/// The name of the notice in the voice folder.
pub const NOTICE: &str = "NOTICE.txt";

/// The notice as built into the program.
pub const EMBEDDED: &str = include_str!("../../../packaging/voice/NOTICE.txt");

/// The notice of the first of `dirs` that holds one and can be read; otherwise
/// [`EMBEDDED`].
#[must_use]
pub fn from_dirs(dirs: &[PathBuf]) -> String {
    dirs.iter()
        .find_map(|dir| read(&dir.join(NOTICE)))
        .unwrap_or_else(|| EMBEDDED.to_owned())
}

fn read(path: &Path) -> Option<String> {
    std::fs::read_to_string(path)
        .ok()
        .filter(|text| !text.trim().is_empty())
}

/// The notice of this installation: the voice folder's, looked for where the built-in voice
/// is ([`crate::speech::files::candidates`]); otherwise [`EMBEDDED`]. On Android always
/// [`EMBEDDED`] (the app replaces it with its asset).
#[must_use]
pub fn installed() -> String {
    if cfg!(target_os = "android") {
        return EMBEDDED.to_owned();
    }
    let env = std::env::var_os(crate::speech::files::ENV_VAR);
    let exe = std::env::current_exe().ok();
    from_dirs(&crate::speech::files::candidates(
        env.as_deref(),
        exe.as_deref(),
    ))
}

/// Shows `text` as the notice of `window`, its paragraphs [`reflow`]ed for the window's width.
pub fn show(window: &ui::AppWindow, text: &str) {
    window
        .global::<ui::Settings>()
        .set_licences(reflow(text).into());
}

/// The notice as the app shows it: the file's line breaks inside a paragraph are taken out, so
/// the text wraps at the sheet's width. A blank line ends a paragraph, a line starting with
/// "- " starts a list item, and a heading keeps its line with a blank line under it; the lines
/// of `-` or `=` under a heading are left out.
#[must_use]
pub fn reflow(text: &str) -> String {
    let mut out = String::new();
    let mut open = false;
    for line in text.lines() {
        let line = line.trim_end();
        let trimmed = line.trim_start();
        if trimmed.is_empty() {
            if open {
                out.push_str("\n\n");
            }
            open = false;
            continue;
        }
        if trimmed.chars().all(|c| c == '-' || c == '=') {
            // A heading's underline: the heading stands on its own, a blank line under it.
            if open {
                out.push_str("\n\n");
            }
            open = false;
            continue;
        }
        let item = trimmed.starts_with("- ");
        if open && !item && !out.ends_with('\n') {
            out.push(' ');
            out.push_str(trimmed);
        } else {
            if !out.is_empty() && !out.ends_with('\n') {
                out.push('\n');
            }
            out.push_str(trimmed);
            open = true;
        }
    }
    out.trim_end().to_owned()
}

#[cfg(test)]
mod tests {
    #![expect(
        clippy::expect_used,
        reason = "test code: a failed expectation is a failed test"
    )]

    use super::*;
    use crate::model::voices::VOICES;

    #[test]
    fn the_notice_names_every_voice_with_its_licence_and_attribution() {
        for voice in VOICES {
            let Some(files) = voice.files else {
                continue;
            };
            let name = format!("\"{}\"", voice.label);
            assert!(EMBEDDED.contains(&name), "{name} missing");
            // The voice id, as the file is called at the source.
            let id = files
                .model
                .path
                .rsplit('/')
                .next()
                .and_then(|f| f.strip_suffix(".onnx"))
                .expect("model file");
            assert!(EMBEDDED.contains(id), "{id} missing");
            if let Some(line) = voice.attribution {
                let flat = EMBEDDED.split_whitespace().collect::<Vec<_>>().join(" ");
                assert!(
                    flat.contains(line),
                    "attribution of {} missing",
                    voice.label
                );
            }
        }
        for licence in ["CC0 1.0", "public domain", "CC BY 4.0", "MIT"] {
            assert!(EMBEDDED.contains(licence), "{licence}");
        }
    }

    #[test]
    fn paragraphs_are_joined_and_headings_and_items_keep_their_lines() {
        let text = "Title\n=====\n\nOne line\nand its rest.\n\nHead\n----\n- an item\n  goes on\n- another\n\n\nEnd.\n";
        assert_eq!(
            reflow(text),
            "Title\n\nOne line and its rest.\n\nHead\n\n- an item goes on\n- another\n\nEnd."
        );
        assert_eq!(reflow(""), "");
        assert_eq!(reflow("\n\n"), "");
        // Every word of the notice is still there, in order.
        let words = |t: &str| {
            t.split_whitespace()
                .filter(|w| !w.chars().all(|c| c == '-' || c == '='))
                .map(str::to_owned)
                .collect::<Vec<_>>()
        };
        assert_eq!(words(&reflow(EMBEDDED)), words(EMBEDDED));
    }

    #[test]
    fn the_voice_folders_notice_wins_and_the_built_in_one_is_the_fallback() {
        let dir = std::env::temp_dir().join(format!(
            "fennecpace-licences-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_nanos())
        ));
        let empty = dir.join("empty");
        let full = dir.join("full");
        std::fs::create_dir_all(&empty).expect("dir");
        std::fs::create_dir_all(&full).expect("dir");
        std::fs::write(empty.join(NOTICE), "  \n").expect("write");
        std::fs::write(full.join(NOTICE), "the shipped notice").expect("write");
        assert_eq!(from_dirs(&[]), EMBEDDED);
        assert_eq!(from_dirs(std::slice::from_ref(&empty)), EMBEDDED);
        assert_eq!(
            from_dirs(&[dir.join("missing"), empty, full]),
            "the shipped notice"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
