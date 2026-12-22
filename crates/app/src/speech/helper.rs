//! Speech on Linux through a speech program found on `PATH` at start, so the build needs no
//! speech library: `spd-say` (speech-dispatcher), else `espeak-ng`, else `espeak`.
//!
//! - The text is the last argument, after `--`, never through a shell: quotes, `$` and a
//!   leading dash reach the program as they are. Both programs read it as plain text (SSML only
//!   with `-x` / `-m`, which are never passed). English is asked for (`-l en` / `-v en`).
//! - At most one program runs. A new sentence ends the one still running (killed and reaped)
//!   and starts its own: the newest sentence wins, as on Android. With `spd-say` the program
//!   only hands the text to the speech-dispatcher server and exits; the server's `text`
//!   priority (spd-say's default) says only the latest of such messages. Stopping ends our
//!   program but sends no stop to the server: `spd-say -S` / `-C` act on every client of the
//!   server (a screen reader too), so a sentence already handed over is finished.
//! - A finished program is reaped while idle ([`Engine::tick`]); one that exits with a failure
//!   is reported once through [`super::Voice`].

use std::ffi::{OsStr, OsString};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::Arc;

use super::worker::{Engine, Worker};
use super::{Missing, NoSpeech, Speaker};

/// What Settings says when no speech program is installed.
pub const INSTALL_HINT: &str = "Needs a speech program: install speech-dispatcher (spd-say) or \
                                espeak-ng, then restart the app.";

/// A speech program the app can run.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Helper {
    /// `spd-say`, the client of speech-dispatcher: the user's chosen voice and engine.
    SpdSay,
    /// `espeak-ng`.
    EspeakNg,
    /// `espeak`, the older one.
    Espeak,
}

impl Helper {
    /// In the order they are looked for: the first one installed is used.
    pub const PREFERRED: [Self; 3] = [Self::SpdSay, Self::EspeakNg, Self::Espeak];

    /// The program's file name.
    #[must_use]
    pub const fn program(self) -> &'static str {
        match self {
            Self::SpdSay => "spd-say",
            Self::EspeakNg => "espeak-ng",
            Self::Espeak => "espeak",
        }
    }

    /// The arguments that say `text` in English: the language option, `--`, then the text as
    /// one argument.
    #[must_use]
    pub fn args(self, text: &str) -> Vec<OsString> {
        let language = match self {
            Self::SpdSay => ["-l", "en"],
            Self::EspeakNg | Self::Espeak => ["-v", "en"],
        };
        language
            .into_iter()
            .chain(["--", text])
            .map(OsString::from)
            .collect()
    }
}

/// The first of [`Helper::PREFERRED`] installed in a folder of `path` (a `PATH` value), and
/// where. Within one helper the earlier folder wins. Only absolute folders count (no `.` or
/// empty entry: nothing is run from the working directory), and only an executable file.
#[must_use]
pub fn find(path: Option<&OsStr>) -> Option<(Helper, PathBuf)> {
    let folders: Vec<PathBuf> = path
        .map(|p| {
            std::env::split_paths(p)
                .filter(|d| d.is_absolute())
                .collect()
        })
        .unwrap_or_default();
    Helper::PREFERRED.into_iter().find_map(|helper| {
        folders
            .iter()
            .map(|folder| folder.join(helper.program()))
            .find(|candidate| runnable(candidate))
            .map(|candidate| (helper, candidate))
    })
}

fn runnable(path: &Path) -> bool {
    std::fs::metadata(path).is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
}

/// The speaker for `path` (a `PATH` value): a speech program on its own thread, or
/// [`Missing`] with [`INSTALL_HINT`] when none is installed.
#[must_use]
pub fn platform(path: Option<&OsStr>) -> Arc<dyn Speaker> {
    let Some((helper, program)) = find(path) else {
        return Arc::new(Missing {
            hint: INSTALL_HINT.to_owned(),
        });
    };
    match Worker::spawn("fennecpace-speech", move || {
        Ok(Program::new(helper, program))
    }) {
        Ok(worker) => Arc::new(worker),
        Err(error) => {
            eprintln!("fennecpace: voice cues: {error}");
            Arc::new(NoSpeech)
        }
    }
}

/// A speech program and the one copy of it that may be running.
#[derive(Debug)]
struct Program {
    helper: Helper,
    path: PathBuf,
    running: Option<Child>,
}

impl Program {
    const fn new(helper: Helper, path: PathBuf) -> Self {
        Self {
            helper,
            path,
            running: None,
        }
    }

    /// Ends the running program: reaps it if it finished (its failure is returned), otherwise
    /// kills it and waits for it.
    fn end(&mut self) -> Result<(), String> {
        let Some(mut child) = self.running.take() else {
            return Ok(());
        };
        match child.try_wait() {
            Ok(Some(status)) => self.check(status),
            Ok(None) | Err(_) => {
                // Already gone or not ours to kill any more: the wait reaps it either way.
                let _ = child.kill();
                let _ = child.wait();
                Ok(())
            }
        }
    }

    fn check(&self, status: ExitStatus) -> Result<(), String> {
        if status.success() {
            Ok(())
        } else {
            Err(format!("{} failed ({status})", self.helper.program()))
        }
    }
}

impl Engine for Program {
    fn say(&mut self, text: &str) -> Result<(), String> {
        let earlier = self.end();
        let child = Command::new(&self.path)
            .args(self.helper.args(text))
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| format!("{} could not start: {e}", self.path.display()))?;
        self.running = Some(child);
        earlier
    }

    fn hush(&mut self) -> Result<(), String> {
        self.end()
    }

    fn tick(&mut self) -> Result<(), String> {
        let Some(child) = self.running.as_mut() else {
            return Ok(());
        };
        match child.try_wait() {
            Ok(None) => Ok(()),
            Ok(Some(status)) => {
                self.running = None;
                self.check(status)
            }
            Err(error) => {
                self.running = None;
                Err(format!("{} vanished: {error}", self.helper.program()))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    #![expect(
        clippy::expect_used,
        reason = "test code: a failed expectation is a failed test"
    )]

    use std::sync::atomic::{AtomicU32, Ordering};
    use std::time::{Duration, Instant};

    use super::*;

    /// A fresh empty folder under the system's temporary folder.
    fn folder(name: &str) -> PathBuf {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let dir = std::env::temp_dir().join(format!(
            "fennecpace-speech-{}-{}-{name}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("temp folder");
        dir
    }

    /// Writes an executable shell script `name` into `dir`.
    ///
    /// A shell of its own writes it: a file this process has open for writing is inherited by
    /// a program another test starts at that moment, and running the script then fails with
    /// "Text file busy".
    fn script(dir: &Path, name: &str, body: &str) -> PathBuf {
        let path = dir.join(name);
        let status = Command::new("/bin/sh")
            .args([
                "-c",
                "printf '%s' \"$1\" > \"$2\" && chmod 755 \"$2\"",
                "sh",
            ])
            .arg(format!("#!/bin/sh\n{body}\n"))
            .arg(&path)
            .status()
            .expect("a shell");
        assert!(status.success(), "write script");
        path
    }

    fn path_of(folders: &[&Path]) -> OsString {
        std::env::join_paths(folders).expect("join")
    }

    /// Ticks `program` until its child is gone (at most 5 s) and returns the last result.
    fn finish(program: &mut Program) -> Result<(), String> {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            let result = program.tick();
            if program.running.is_none() || Instant::now() > deadline {
                return result;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    fn the_first_preferred_helper_wins_over_folder_order() {
        let a = folder("a");
        let b = folder("b");
        script(&a, "espeak", "exit 0");
        script(&b, "espeak-ng", "exit 0");
        let spd = script(&b, "spd-say", "exit 0");
        assert_eq!(find(Some(&path_of(&[&a, &b]))), Some((Helper::SpdSay, spd)));
    }

    #[test]
    fn the_earlier_folder_wins_for_the_same_helper() {
        let a = folder("a");
        let b = folder("b");
        let first = script(&a, "espeak-ng", "exit 0");
        script(&b, "espeak-ng", "exit 0");
        assert_eq!(
            find(Some(&path_of(&[&a, &b]))),
            Some((Helper::EspeakNg, first))
        );
    }

    #[test]
    fn espeak_is_the_last_resort() {
        let a = folder("a");
        let espeak = script(&a, "espeak", "exit 0");
        assert_eq!(find(Some(&path_of(&[&a]))), Some((Helper::Espeak, espeak)));
    }

    #[test]
    fn files_that_cannot_run_and_relative_folders_do_not_count() {
        let a = folder("a");
        std::fs::write(a.join("spd-say"), "not executable").expect("write");
        std::fs::create_dir(a.join("espeak-ng")).expect("dir");
        assert_eq!(find(Some(&path_of(&[&a]))), None);
        // A relative entry would run whatever sits in the working directory.
        assert_eq!(find(Some(OsStr::new("bin:.:"))), None);
    }

    #[test]
    fn without_a_helper_speech_is_unavailable_and_says_what_to_install() {
        let empty = folder("empty");
        for path in [None, Some(path_of(&[&empty]))] {
            let speaker = platform(path.as_deref());
            assert!(!speaker.available());
            assert_eq!(speaker.install_hint().as_deref(), Some(INSTALL_HINT));
        }
        assert!(INSTALL_HINT.contains("speech-dispatcher") && INSTALL_HINT.contains("espeak-ng"));
    }

    #[test]
    fn with_a_helper_speech_is_available() {
        let a = folder("a");
        script(&a, "espeak-ng", "exit 0");
        let speaker = platform(Some(&path_of(&[&a])));
        assert!(speaker.available());
        assert_eq!(speaker.install_hint(), None);
        assert_eq!(speaker.speak("Workout complete."), Ok(()));
        assert_eq!(speaker.stop(), Ok(()));
    }

    #[test]
    fn arguments_ask_for_english_and_end_options_before_the_text() {
        assert_eq!(
            Helper::SpdSay.args("Next: finish."),
            ["-l", "en", "--", "Next: finish."]
        );
        assert_eq!(Helper::EspeakNg.args("-v de"), ["-v", "en", "--", "-v de"]);
        assert_eq!(Helper::Espeak.args(""), ["-v", "en", "--", ""]);
    }

    #[test]
    fn the_text_reaches_the_program_as_one_argument() {
        let dir = folder("args");
        let out = dir.join("out");
        let fake = script(
            &dir,
            "espeak-ng",
            &format!("printf '%s\\n' \"$@\" > '{}'", out.display()),
        );
        let mut program = Program::new(Helper::EspeakNg, fake);
        let text = "--rm \"it's\" $HOME `id` ; ok";
        assert_eq!(program.say(text), Ok(()));
        assert_eq!(finish(&mut program), Ok(()));
        let written = std::fs::read_to_string(&out).expect("output");
        assert_eq!(written, format!("-v\nen\n--\n{text}\n"));
    }

    #[test]
    fn a_long_sentence_is_one_argument_too() {
        let dir = folder("long");
        let out = dir.join("out");
        let fake = script(
            &dir,
            "spd-say",
            &format!("printf '%s' \"$4\" > '{}'", out.display()),
        );
        let mut program = Program::new(Helper::SpdSay, fake);
        let text = super::super::prepare(&"x".repeat(5000)).expect("text");
        assert_eq!(program.say(&text), Ok(()));
        assert_eq!(finish(&mut program), Ok(()));
        let written = std::fs::read_to_string(&out).expect("output");
        assert_eq!(written.len(), super::super::MAX_CHARS);
    }

    #[test]
    fn a_failing_helper_is_reported() {
        let dir = folder("fail");
        let fake = script(&dir, "espeak-ng", "exit 3");
        let mut program = Program::new(Helper::EspeakNg, fake);
        assert_eq!(program.say("Next: finish."), Ok(()));
        let result = finish(&mut program);
        assert!(
            result
                .as_ref()
                .is_err_and(|e| e.contains("espeak-ng failed")),
            "{result:?}"
        );
        // Reported once: the next tick has nothing left.
        assert_eq!(program.tick(), Ok(()));
    }

    #[test]
    fn a_helper_that_cannot_start_is_reported() {
        let dir = folder("gone");
        let mut program = Program::new(Helper::EspeakNg, dir.join("espeak-ng"));
        let result = program.say("Next: finish.");
        assert!(
            result
                .as_ref()
                .is_err_and(|e| e.contains("could not start")),
            "{result:?}"
        );
    }

    #[test]
    fn a_new_sentence_ends_and_reaps_the_running_program() {
        let dir = folder("slow");
        let fake = script(&dir, "espeak-ng", "exec sleep 30");
        let mut program = Program::new(Helper::EspeakNg, fake);
        program.say("one").expect("started");
        let first = program.running.as_ref().expect("running").id();
        program.say("two").expect("started");
        // Killed and waited for: no process (not even a zombie) is left under that id.
        assert!(!Path::new(&format!("/proc/{first}")).exists());
        let second = program.running.as_ref().expect("running").id();
        assert_ne!(first, second);
        assert_eq!(program.hush(), Ok(()));
        assert!(program.running.is_none());
        assert!(!Path::new(&format!("/proc/{second}")).exists());
    }
}
