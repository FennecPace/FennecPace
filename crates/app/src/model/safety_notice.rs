//! The safety notice: shown over the whole app at the first start, and once more whenever its
//! text changes, until the user taps "I understand and agree".
//!
//! # Versions
//!
//! The notice has a version, [`VERSION`]. The settings store the version the user agreed to on
//! this device ([`super::settings::Settings::safety_notice`], 0 or absent: never). At start the
//! notice is due when that is lower than [`VERSION`]; a higher stored version (an older app
//! after a newer one) counts as agreed.
//!
//! **Whoever changes any text of the notice raises [`VERSION`] by one** and pins the new
//! digest in the test `the_text_of_each_version_is_pinned`: a changed text with an unchanged
//! version fails that test. Both variants of the third point ([`POINT_CHECK`] and
//! [`POINT_TRY`]) and the buttons belong to the same version.
//!
//! # While it is up
//!
//! The model refuses everything but a short list of harmless intents ([`allowed`]): nothing
//! connects a treadmill or the simulator, no run or workout starts, "Check my treadmill" and
//! its control test do not start, no setting changes. Scanning may go on (it moves nothing).
//! Stop is always passed on. The notice is never shown while a run is open: it can only be due
//! from the start of the app, and while it is due no run can be opened.
//!
//! The agreement belongs to this device: a data export does not carry it and an import keeps
//! this device's own (see [`crate::backup`]).

use super::App;
use super::toasts::ToastKey;
use super::types::{Command, UiIntent};
use super::view::ToastTone;

/// Version of the notice's text. Raise it with every change of any text below (see the module
/// documentation), and pin the new digest in the test.
pub const VERSION: u32 = 1;

/// Title of the sheet.
pub const TITLE: &str = "Before you run";

/// The line under the title.
pub const LEAD: &str = "FennecPace controls a treadmill. It changes the belt's speed and the \
                        incline. A moving belt can hurt you.";

/// Point 1.
pub const POINT_KEY: &str = "Clip on the safety key. It is the one stop that always works.";
/// Point 2.
pub const POINT_REACH: &str = "Stay within reach of the console. If the app or the connection \
                               fails, stop the belt there.";
/// Point 3 while "Check my treadmill" (feature `machine-check`) is on.
pub const POINT_CHECK: &str = "Before your first run, use \"Check my treadmill\" while standing \
                               beside the belt.";
/// Point 3 while "Check my treadmill" is off: it names no function the user cannot find.
pub const POINT_TRY: &str = "Before your first run, try the app while standing beside the belt.";
/// Point 4.
pub const POINT_LIMITS: &str = "Set your own limits for speed and incline in Settings.";
/// Point 5.
pub const POINT_WARRANTY: &str =
    "FennecPace comes without any warranty. You use it at your own risk.";

/// The button that agrees (the primary one).
pub const AGREE: &str = "I understand and agree";
/// The desktop's second button: closes the app.
pub const QUIT: &str = "Quit";
/// The only button of the notice opened again from Settings.
pub const CLOSE: &str = "Close";

/// The five points, in order; the third depends on whether "Check my treadmill" is on.
#[must_use]
pub const fn points(machine_check: bool) -> [&'static str; 5] {
    [
        POINT_KEY,
        POINT_REACH,
        if machine_check {
            POINT_CHECK
        } else {
            POINT_TRY
        },
        POINT_LIMITS,
        POINT_WARRANTY,
    ]
}

/// Whether the notice is due for a user who agreed to version `agreed` (0: never).
#[must_use]
pub const fn due(agreed: u32) -> bool {
    agreed < VERSION
}

/// What may be done while the notice is up: agree, close the app, Stop (always), the toasts
/// and the command notice, and scanning (it moves nothing). Everything else is refused.
#[must_use]
pub const fn allowed(intent: &UiIntent) -> bool {
    matches!(
        intent,
        UiIntent::AgreeSafetyNotice
            | UiIntent::Stop
            | UiIntent::CloseRequested
            | UiIntent::ConfirmClose
            | UiIntent::LeaveUnattended
            | UiIntent::CancelClose
            | UiIntent::DismissToast(_)
            | UiIntent::HoldToast(..)
            | UiIntent::DismissCommandFailure
            | UiIntent::StartScan
            | UiIntent::StopScan
    )
}

/// Where the notice stands in this session.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Notice {
    /// It is up: due at start and not agreed to yet in this session.
    pub due: bool,
    /// The session log noted that it is shown.
    pub logged: bool,
    /// The agreement is being written: the version stored before, to go back to if the write
    /// fails.
    pub writing: Option<u32>,
}

impl Notice {
    /// The notice for a user who agreed to version `agreed`.
    #[must_use]
    pub const fn at_start(agreed: u32) -> Self {
        Self {
            due: due(agreed),
            logged: false,
            writing: None,
        }
    }
}

impl App {
    /// Whether the safety notice is up: due from the start and not agreed to in this session.
    /// Never while a run is open (none can be opened while it is due).
    #[must_use]
    pub const fn safety_notice_shown(&self) -> bool {
        self.safety.due && self.run.is_none()
    }

    /// "I understand and agree": the notice goes, and its version is written to the settings
    /// file at once ([`Command::SaveAgreement`]; the answer is [`Self::agreement_saved`]).
    pub(super) fn agree_safety_notice(&mut self) {
        if !self.safety.due {
            return;
        }
        self.safety.due = false;
        self.safety.writing = Some(self.settings.safety_notice);
        // A newer version agreed to before (an older app after a newer one) is kept.
        self.settings.safety_notice = self.settings.safety_notice.max(VERSION);
        self.journal.safety_notice(&true, &VERSION);
        self.out.push(Command::SaveAgreement(self.settings.clone()));
    }

    /// The store's answer to the agreement. On a failure the notice stays away for this
    /// session, a toast says the agreement was not saved, and the version in force goes back
    /// to the one before, so no later write stores it: the notice shows at the next start.
    pub(super) fn agreement_saved(&mut self, result: Result<(), String>) {
        let Some(before) = self.safety.writing.take() else {
            return;
        };
        if let Err(why) = result {
            self.settings.safety_notice = before;
            self.toasts.push(
                ToastKey::SettingsNotSaved,
                "Agreement not saved",
                &format!("The safety notice will show again at the next start. ({why})"),
                ToastTone::Warning,
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// FNV-1a, 64 bit: a digest with no dependency, stable across platforms and Rust versions.
    fn digest(text: &str) -> u64 {
        text.bytes().fold(0xcbf2_9ce4_8422_2325, |hash, byte| {
            (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3)
        })
    }

    /// Every text of the notice, both variants, one per line.
    fn all_text() -> String {
        let mut lines = vec![TITLE, LEAD];
        lines.extend(points(true));
        lines.push(POINT_TRY);
        lines.extend([AGREE, QUIT, CLOSE]);
        lines.join("\n")
    }

    /// The digest of the notice's text, per version. Add a line when the version is raised.
    const PINNED: &[(u32, u64)] = &[(1, 0x2d6b_14fd_b2ac_06a7)];

    #[test]
    fn the_text_of_each_version_is_pinned() {
        let pinned = PINNED.iter().find(|(v, _)| *v == VERSION).map(|(_, d)| *d);
        let now = digest(&all_text());
        assert_eq!(
            pinned,
            Some(now),
            "the safety notice's text changed (digest {now:#018x}) but its version did not: \
             raise the version (safety_notice::VERSION, now {VERSION}) and pin the new digest \
             for it here"
        );
    }

    #[test]
    fn the_texts_are_the_owners_words() {
        assert_eq!(TITLE, "Before you run");
        assert_eq!(
            LEAD,
            "FennecPace controls a treadmill. It changes the belt's speed and the incline. A \
             moving belt can hurt you."
        );
        assert_eq!(
            points(true),
            [
                "Clip on the safety key. It is the one stop that always works.",
                "Stay within reach of the console. If the app or the connection fails, stop the \
                 belt there.",
                "Before your first run, use \"Check my treadmill\" while standing beside the belt.",
                "Set your own limits for speed and incline in Settings.",
                "FennecPace comes without any warranty. You use it at your own risk.",
            ]
        );
        let without_check = points(false);
        assert_eq!(
            without_check[2],
            "Before your first run, try the app while standing beside the belt."
        );
        assert_eq!(without_check[..2], points(true)[..2]);
        assert_eq!(without_check[3..], points(true)[3..]);
        assert_eq!(
            (AGREE, QUIT, CLOSE),
            ("I understand and agree", "Quit", "Close")
        );
    }

    #[test]
    fn due_below_the_version_only() {
        assert!(due(0));
        assert!(due(VERSION - 1));
        assert!(!due(VERSION));
        // A downgrade: agreed to a newer notice.
        assert!(!due(VERSION + 1));
    }
}
