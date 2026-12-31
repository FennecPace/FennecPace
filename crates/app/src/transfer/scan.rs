//! "Scan codes": the app's own camera scanner, where the platform has one (Android with a
//! camera; Linux and Windows with a camera of the computer, see [`super::webcam`]). On a
//! phone it is a second way in beside the phone's camera app; both hand the same link text
//! to the same collector ([`super::collect`]), so one set may even be scanned partly each way.
//!
//! The platform part is thin: it opens the camera, decodes QR codes one after another and
//! shows a line of text. Every decision is made here or in the model:
//!
//! - which decoded texts go on at all ([`is_link`]: the app's scheme, any case; anything
//!   else is dropped without a word),
//! - which of them are the code still in view, decoded again frame after frame ([`Debounce`]),
//! - what the scanner shows for each part and whether it closes ([`ScanAnswer`], made by the
//!   model from what the collector did),
//! - what the platform's reports mean ([`ScanEvent::from_code`]).
//!
//! The scanner holds no data: a decoded text is handed on at once, and the debounce keeps only
//! a checksum of the last one. Nothing here logs a link.

use std::fmt::Debug;
use std::time::{Duration, Instant};

use super::link::SCHEME;

/// The same text decoded again within this time after its last decode is the code still in
/// view, not a new scan. Each decode of it starts the time again, so a code held in front of
/// the camera answers once; taken away and shown again after this long it answers again, with
/// the count only: the sender's pages come round, so a code seen twice is no mistake.
pub const REPEAT: Duration = Duration::from_secs(3);

/// Whether a decoded text is meant for the app: it starts with the app's link scheme and
/// `://`, in any case. Only those go to the collector; a parsed link says what is wrong with
/// one of them.
#[must_use]
pub fn is_link(text: &str) -> bool {
    let head = text.as_bytes().get(..SCHEME.len() + 3);
    head.is_some_and(|head| {
        head[..SCHEME.len()].eq_ignore_ascii_case(SCHEME.as_bytes())
            && &head[SCHEME.len()..] == b"://"
    })
}

/// Keeps the code in view from answering on every frame: remembers a checksum of the last text
/// that went on and when it was last decoded.
#[derive(Debug, Clone, Default)]
pub struct Debounce {
    last: Option<(u32, usize, Instant)>,
}

impl Debounce {
    /// Whether `text`, decoded `now`, goes on: not when it is the last text and was decoded
    /// less than [`REPEAT`] ago. Either way `now` is its newest decode.
    pub fn admit(&mut self, text: &str, now: Instant) -> bool {
        let key = (super::checksum(text.as_bytes()), text.len());
        let repeat = self.last.is_some_and(|(sum, len, at)| {
            (sum, len) == key && now.saturating_duration_since(at) < REPEAT
        });
        self.last = Some((key.0, key.1, now));
        !repeat
    }

    /// Forgets the last text: a scanner opened anew answers its first code at once.
    pub fn reset(&mut self) {
        self.last = None;
    }
}

/// What the scanner shows for a decoded code, and whether it closes. Made by the model from
/// what the collector did; the platform shows `line` in its fixed place and closes on
/// `finish`. Never holds the link or the data.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScanAnswer {
    /// One line: "2 of 3 scanned" (also for a code scanned before), or why the code was not
    /// taken.
    pub line: String,
    /// The scanner closes: the set is complete (the import's confirmation follows in the
    /// app), or nothing can be received now (the app says why).
    pub finish: bool,
}

/// Why the scanner closed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Closed {
    /// Its Cancel button.
    Cancelled,
    /// The system's Back.
    Back,
    /// It was told to ([`ScanAnswer::finish`]).
    Finished,
    /// The camera could not be opened or failed while scanning.
    CameraFailed,
    /// Escape on the keyboard (the computer's scanner sheet).
    Escape,
    /// The app was closed with the scanner open (the window closed, the app ended).
    AppClosed,
}

impl Closed {
    /// The session log's words.
    #[must_use]
    pub const fn note(self) -> &'static str {
        match self {
            Self::Cancelled => "cancelled",
            Self::Back => "Back",
            Self::Finished => "the app closed it",
            Self::CameraFailed => "the camera failed",
            Self::Escape => "Escape",
            Self::AppClosed => "the app was closed",
        }
    }
}

/// What the platform reports about its scanner.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ScanEvent {
    /// The scanner is open and the camera runs.
    Opened,
    /// The user refused the camera; `for_good`: and said not to be asked again (the system
    /// asks no more, only its settings can allow it).
    Denied {
        /// "Do not ask again", or the system refuses without asking.
        for_good: bool,
    },
    /// The scanner closed.
    Closed(Closed),
    /// The scanner could not even be asked to open: why, in plain words (no data).
    Failed(String),
    /// The computer's scanner started a camera: its name and the size of its pictures. Said
    /// once each time a camera starts, for the session log.
    Started {
        /// The camera's name as the system gives it.
        camera: String,
        /// Pixels a picture.
        width: u32,
        /// Pixels a picture.
        height: u32,
    },
    /// The computer's scanner cannot use the camera; it stays open and says why itself. With
    /// the system's words for the log (an error number or code, never data).
    Trouble(Trouble, String),
    /// Whether the computer's scanner has a camera now (listed at start, when the receive
    /// sheet opens and when the scanner opens): "Scan codes" is offered only with one.
    Available(bool),
}

/// Why the computer's scanner cannot use a camera.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Trouble {
    /// The system lists no camera.
    NoCamera,
    /// Another program has the camera.
    InUse,
    /// The system does not let the app use the camera (the privacy setting on Windows, the
    /// device's permissions on Linux).
    Refused,
    /// The camera went away while scanning (unplugged, switched off, taken by the system).
    Lost,
    /// The camera gives its pictures only in formats the app cannot read.
    Format,
    /// The camera is read through programs of the system that are not installed (Linux).
    Programs,
    /// Anything else: the camera gives no picture the app can read.
    Failed,
}

impl Trouble {
    /// The session log's words.
    #[must_use]
    pub const fn note(self) -> &'static str {
        match self {
            Self::NoCamera => "no camera found",
            Self::InUse => "the camera is in use by another program",
            Self::Refused => "the system refused the camera",
            Self::Lost => "the camera was lost while scanning",
            Self::Format => "the camera gives only formats the app cannot read",
            Self::Programs => "the programs that read the camera are not installed",
            Self::Failed => "the camera gave no usable picture",
        }
    }
}

impl ScanEvent {
    /// The event a platform reports by number (`CodeScan.EVENT_*` in the Android app):
    /// 1 opened, 2 denied, 3 denied for good, 4 cancelled, 5 Back, 6 finished, 7 camera failed.
    /// `None` for any other number.
    #[must_use]
    pub const fn from_code(code: i32) -> Option<Self> {
        Some(match code {
            1 => Self::Opened,
            2 => Self::Denied { for_good: false },
            3 => Self::Denied { for_good: true },
            4 => Self::Closed(Closed::Cancelled),
            5 => Self::Closed(Closed::Back),
            6 => Self::Closed(Closed::Finished),
            7 => Self::Closed(Closed::CameraFailed),
            _ => return None,
        })
    }
}

/// A platform's camera scanner. Called on the driver thread: no call may block for long.
pub trait CodeScanner: Debug + Send + Sync {
    /// Opens the scanner: asks for the camera permission first where it is not granted yet.
    /// Whatever follows is reported back as [`ScanEvent`]s, each decoded code as text.
    ///
    /// # Errors
    ///
    /// Why it could not even be asked to open, in plain words.
    fn open(&self) -> Result<(), String>;

    /// Shows `answer` in the open scanner (and closes it on `finish`). Dropped when no
    /// scanner is open.
    fn answer(&self, answer: &ScanAnswer);

    /// Whether "Scan codes" is offered at start. A phone's scanner exists only with a camera;
    /// the computer's says so later ([`ScanEvent::Available`]).
    fn available(&self) -> bool {
        true
    }

    /// Asks again whether there is a camera (the receive sheet opened), answered with
    /// [`ScanEvent::Available`]. Where the answer cannot change (a phone), nothing.
    fn recheck(&self) {}

    /// The app is closing: an open scanner closes and its camera with it. Nothing on a phone,
    /// whose scanner closes with the app's activity.
    fn shutdown(&self) {}
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_texts_with_the_apps_scheme_go_on_in_any_case() {
        assert!(is_link("fennecpace://data?1ABC"));
        assert!(is_link("FennecPace://DATA?1ABC"));
        assert!(is_link("FENNECPACE://receive?v=1"));
        // Exactly the scheme and its separator, nothing after it: still the app's (the parser
        // says what is wrong with it).
        assert!(is_link("fennecpace://"));
        assert!(!is_link("fennecpace:/"));
        assert!(!is_link("fennecpace:data"));
        assert!(!is_link("fennecpaces://data?1"));
        assert!(!is_link(" fennecpace://data?1"));
        assert!(!is_link("https://example.com/fennecpace://"));
        assert!(!is_link("WIFI:S:home;T:WPA;P:secret;;"));
        assert!(!is_link(""));
    }

    #[test]
    fn a_text_that_is_cut_inside_a_character_is_no_link() {
        // A multi-byte character where the separator would be: no panic, no link.
        assert!(!is_link("fennecpace:\u{e9}"));
        assert!(!is_link("\u{e9}\u{e9}\u{e9}\u{e9}\u{e9}\u{e9}\u{e9}"));
    }

    #[test]
    fn the_code_in_view_answers_once() {
        let start = Instant::now();
        let mut gate = Debounce::default();
        assert!(gate.admit("fennecpace://data?1A", start));
        // Frame after frame while it stays in view, for longer than the time in all.
        for frame in 1..=40 {
            let now = start + Duration::from_millis(100 * frame);
            assert!(!gate.admit("fennecpace://data?1A", now), "frame {frame}");
        }
    }

    #[test]
    fn the_same_code_answers_again_once_it_was_away_for_the_time() {
        let start = Instant::now();
        let mut gate = Debounce::default();
        assert!(gate.admit("fennecpace://data?1A", start));
        assert!(!gate.admit(
            "fennecpace://data?1A",
            start + REPEAT - Duration::from_millis(1)
        ));
        let later = start + REPEAT - Duration::from_millis(1);
        assert!(gate.admit("fennecpace://data?1A", later + REPEAT));
    }

    #[test]
    fn another_code_answers_at_once_and_the_first_again_after_it() {
        let start = Instant::now();
        let mut gate = Debounce::default();
        assert!(gate.admit("fennecpace://data?1A", start));
        assert!(gate.admit("fennecpace://data?1B", start + Duration::from_millis(10)));
        assert!(gate.admit("fennecpace://data?1A", start + Duration::from_millis(20)));
    }

    #[test]
    fn a_reset_scanner_answers_its_first_code_at_once() {
        let start = Instant::now();
        let mut gate = Debounce::default();
        assert!(gate.admit("fennecpace://data?1A", start));
        gate.reset();
        assert!(gate.admit("fennecpace://data?1A", start + Duration::from_millis(10)));
    }

    #[test]
    fn a_clock_that_goes_back_does_not_let_a_repeat_through() {
        let start = Instant::now() + Duration::from_secs(10);
        let mut gate = Debounce::default();
        assert!(gate.admit("fennecpace://data?1A", start));
        assert!(!gate.admit("fennecpace://data?1A", start - Duration::from_secs(5)));
    }

    #[test]
    fn the_platforms_numbers_name_the_events_and_nothing_else() {
        assert_eq!(ScanEvent::from_code(1), Some(ScanEvent::Opened));
        assert_eq!(
            ScanEvent::from_code(2),
            Some(ScanEvent::Denied { for_good: false })
        );
        assert_eq!(
            ScanEvent::from_code(3),
            Some(ScanEvent::Denied { for_good: true })
        );
        assert_eq!(
            ScanEvent::from_code(4),
            Some(ScanEvent::Closed(Closed::Cancelled))
        );
        assert_eq!(
            ScanEvent::from_code(5),
            Some(ScanEvent::Closed(Closed::Back))
        );
        assert_eq!(
            ScanEvent::from_code(6),
            Some(ScanEvent::Closed(Closed::Finished))
        );
        assert_eq!(
            ScanEvent::from_code(7),
            Some(ScanEvent::Closed(Closed::CameraFailed))
        );
        for code in [i32::MIN, -1, 0, 8, i32::MAX] {
            assert_eq!(ScanEvent::from_code(code), None, "{code}");
        }
    }
}
