//! Where voice cues are said. The model hands over a sentence ([`crate::model::voice`]); the
//! platform decides how it is spoken.
//!
//! - Linux: a speech program found on `PATH` at start ([`helper`]): `spd-say`
//!   (speech-dispatcher), else `espeak-ng`, else `espeak`. Without one, [`Missing`] says what to
//!   install and Settings shows that in place of the switch's description.
//! - Windows: the system's SAPI voice ([`sapi`]) on a thread of its own.
//! - Android: the platform crate implements [`Speaker`] itself, with the system's text to
//!   speech in the activity.
//! - Elsewhere [`NoSpeech`]: unavailable, so Settings shows the voice cues switch disabled and
//!   the model says nothing.
//!
//! Speech is output only. Nothing a speaker answers goes back to the model: [`Voice`] reports a
//! failure once on stderr and carries on, so a missing or failing engine never touches a run.
//!
//! Every desktop engine runs on its own thread behind a [`worker::Worker`]: `speak` only posts
//! the sentence and returns, and a newer sentence replaces one that is still waiting or being
//! said. Text goes through [`prepare`] first: control characters become spaces, empty text says
//! nothing, and text past [`MAX_CHARS`] is cut there.

use std::fmt::Debug;
use std::sync::Arc;

#[cfg(target_os = "linux")]
pub mod helper;
#[cfg(windows)]
mod sapi;
mod worker;

/// The most characters one sentence may have; the rest is dropped. A voice cue is one short
/// sentence (well under 100 characters); the limit only keeps a runaway string from becoming a
/// minutes-long speech or an over-long program argument.
pub const MAX_CHARS: usize = 1000;

/// Says sentences. Called on the driver thread: it must not block for long.
pub trait Speaker: Debug + Send + Sync {
    /// Whether this platform can speak at all. Fixed for the life of the app.
    fn available(&self) -> bool;

    /// Says `text`, cutting off whatever is still being said.
    ///
    /// # Errors
    ///
    /// Why it could not be said, in plain words.
    fn speak(&self, text: &str) -> Result<(), String>;

    /// Stops speaking at once.
    ///
    /// # Errors
    ///
    /// Why it could not be stopped, in plain words.
    fn stop(&self) -> Result<(), String>;

    /// When unavailable: what the user can install to get speech, in plain words. `None`: nothing
    /// to install (Settings then says it is not available on this device).
    fn install_hint(&self) -> Option<String> {
        None
    }
}

/// The speaker of this platform: the desktop's engine when one is there.
#[must_use]
pub fn platform() -> Arc<dyn Speaker> {
    #[cfg(target_os = "linux")]
    {
        helper::platform(std::env::var_os("PATH").as_deref())
    }
    #[cfg(windows)]
    {
        sapi::platform()
    }
    #[cfg(not(any(target_os = "linux", windows)))]
    {
        Arc::new(NoSpeech)
    }
}

/// The text an engine gets for `text`: control characters (line breaks, NUL) as spaces, outer
/// space trimmed, at most [`MAX_CHARS`] characters. `None` when nothing is left to say.
#[must_use]
pub fn prepare(text: &str) -> Option<String> {
    let clean: String = text
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .take(MAX_CHARS)
        .collect();
    let clean = clean.trim();
    (!clean.is_empty()).then(|| clean.to_owned())
}

/// Whether a SAPI voice's `Language` attribute (hexadecimal language ids separated by `;`,
/// such as `"409"` or `"809;9"`) lists English: primary language id 0x09 in the low ten bits.
#[cfg(any(windows, test))]
fn lists_english(ids: &str) -> bool {
    ids.split(';')
        .filter_map(|id| u32::from_str_radix(id.trim(), 16).ok())
        .any(|id| id & 0x3ff == 0x09)
}

/// A platform whose speech engine is missing: unavailable, with what to install.
#[derive(Debug, Clone)]
pub struct Missing {
    /// What to install, in plain words.
    pub hint: String,
}

impl Speaker for Missing {
    fn available(&self) -> bool {
        false
    }

    fn speak(&self, _text: &str) -> Result<(), String> {
        Err(self.hint.clone())
    }

    fn stop(&self) -> Result<(), String> {
        Ok(())
    }

    fn install_hint(&self) -> Option<String> {
        Some(self.hint.clone())
    }
}

/// The speaker of a platform without a speech engine: unavailable, says nothing.
#[derive(Debug, Clone, Copy, Default)]
pub struct NoSpeech;

impl Speaker for NoSpeech {
    fn available(&self) -> bool {
        false
    }

    fn speak(&self, _text: &str) -> Result<(), String> {
        Err("this device has no speech engine".to_owned())
    }

    fn stop(&self) -> Result<(), String> {
        Ok(())
    }
}

/// The driver's side of a [`Speaker`]: never fails, reports the first failure on stderr.
#[derive(Debug)]
pub struct Voice {
    speaker: Arc<dyn Speaker>,
    reported: bool,
}

impl Voice {
    /// Says through `speaker`.
    #[must_use]
    pub fn new(speaker: Arc<dyn Speaker>) -> Self {
        Self {
            speaker,
            reported: false,
        }
    }

    /// Says `text`. A failure is reported once and otherwise ignored.
    pub fn speak(&mut self, text: &str) {
        let result = self.speaker.speak(text);
        self.report(result);
    }

    /// Stops speaking. A failure is reported once and otherwise ignored.
    pub fn stop(&mut self) {
        let result = self.speaker.stop();
        self.report(result);
    }

    /// Whether a failure has been reported.
    #[must_use]
    pub const fn failed(&self) -> bool {
        self.reported
    }

    fn report(&mut self, result: Result<(), String>) {
        if let Err(error) = result
            && !std::mem::replace(&mut self.reported, true)
        {
            eprintln!("fennecpace: voice cues: {error}");
        }
    }
}

#[cfg(test)]
mod tests {
    #![expect(
        clippy::expect_used,
        reason = "test code: a failed expectation is a failed test"
    )]

    use std::sync::Mutex;

    use super::*;

    /// A speaker that fails every call and counts them.
    #[derive(Debug, Default)]
    struct Broken {
        calls: Mutex<u32>,
    }

    impl Speaker for Broken {
        fn available(&self) -> bool {
            true
        }

        fn speak(&self, _text: &str) -> Result<(), String> {
            *self.calls.lock().expect("lock") += 1;
            Err("engine gone".to_owned())
        }

        fn stop(&self) -> Result<(), String> {
            *self.calls.lock().expect("lock") += 1;
            Err("engine gone".to_owned())
        }
    }

    #[test]
    fn no_speech_is_unavailable() {
        assert!(!NoSpeech.available());
        assert!(NoSpeech.speak("Workout complete.").is_err());
        assert_eq!(NoSpeech.stop(), Ok(()));
    }

    #[test]
    fn a_missing_engine_says_what_to_install() {
        let missing = Missing {
            hint: "Install espeak-ng.".to_owned(),
        };
        assert!(!missing.available());
        assert_eq!(
            missing.install_hint().as_deref(),
            Some("Install espeak-ng.")
        );
        assert!(missing.speak("Workout complete.").is_err());
        assert_eq!(missing.stop(), Ok(()));
        assert_eq!(NoSpeech.install_hint(), None);
    }

    #[test]
    fn text_is_cleaned_before_it_is_said() {
        assert_eq!(
            prepare("  Next: finish.\n").as_deref(),
            Some("Next: finish.")
        );
        // Quotes and leading dashes stay as they are: no shell and no option parsing sees them.
        assert_eq!(
            prepare("--say \"it's\" -v").as_deref(),
            Some("--say \"it's\" -v")
        );
        assert_eq!(prepare("a\0b\tc").as_deref(), Some("a b c"));
    }

    #[test]
    fn english_voices_are_told_by_their_language_ids() {
        for english in ["409", "809", "c09", "1009", "409;9", "407;409", " 409 "] {
            assert!(lists_english(english), "{english}");
        }
        for other in ["407", "40c", "", "x", "409x", ";"] {
            assert!(!lists_english(other), "{other}");
        }
    }

    #[test]
    fn empty_text_says_nothing() {
        assert_eq!(prepare(""), None);
        assert_eq!(prepare(" \n\t "), None);
    }

    #[test]
    fn text_is_cut_at_the_limit_on_a_character() {
        let at = "é".repeat(MAX_CHARS);
        assert_eq!(prepare(&at).as_deref(), Some(at.as_str()));
        let past = "é".repeat(MAX_CHARS + 1);
        assert_eq!(prepare(&past).map(|t| t.chars().count()), Some(MAX_CHARS));
    }

    #[test]
    fn a_failing_speaker_is_reported_once_and_keeps_being_called() {
        let broken = Arc::new(Broken::default());
        let mut voice = Voice::new(Arc::clone(&broken) as Arc<dyn Speaker>);
        assert!(!voice.failed());
        voice.speak("Next: finish.");
        assert!(voice.failed());
        voice.stop();
        voice.speak("Workout complete.");
        // Every call still reaches the speaker: a later sentence may work again.
        assert_eq!(*broken.calls.lock().expect("lock"), 3);
    }
}
