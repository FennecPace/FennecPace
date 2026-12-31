//! Informational toasts on fed time.
//!
//! Notices come in two classes. Blocking ones (a failed command: every write is acknowledged or
//! surfaced; "stop on the console"; an unusable device) stay in the command banner or
//! their sheet until the user acts; the console message of a workout, which has buttons, goes by
//! itself after [`BASE_LIFETIME`] all the same. Informational ones (a target limited, an intent refused,
//! pause holds the timer only, a console change in a free run, a pending ramp rate, a failed
//! connect) become toasts here.
//!
//! A toast lives [`BASE_LIFETIME`] plus [`PER_EXTRA_CHAR`] for every character of title and
//! message beyond [`FREE_CHARS`], at most [`MAX_LIFETIME`]; it is gone once its age reaches the
//! lifetime. Time is what [`Toasts::tick`] is fed (the model's `Input::Tick`), not a UI timer,
//! and stands still for a held (hovered) toast. A notice of a [`ToastKey`] that is shown already
//! replaces it in place: same id, new text, timer reset. At most [`MAX_SHOWN`] are shown; a
//! fourth drops the oldest. [`Toasts::recent`] keeps the last [`MAX_RECENT`] informational
//! notices of the session, newest first, one entry per key and text.

use std::collections::VecDeque;
use std::time::Duration;

use super::view::{self, ToastTone};

/// Lifetime of a short toast.
pub const BASE_LIFETIME: Duration = Duration::from_secs(5);
/// Characters of title plus message that fit in [`BASE_LIFETIME`].
pub const FREE_CHARS: usize = 60;
/// Extra lifetime per character beyond [`FREE_CHARS`].
pub const PER_EXTRA_CHAR: Duration = Duration::from_millis(50);
/// Longest lifetime.
pub const MAX_LIFETIME: Duration = Duration::from_secs(10);
/// How long a delete can be undone: the notice with "Undo" goes by itself then.
pub const UNDO_LIFETIME: Duration = Duration::from_secs(10);
/// Most toasts shown at once.
pub const MAX_SHOWN: usize = 3;
/// Length of the recent list.
pub const MAX_RECENT: usize = 10;

/// Which axis a notice is about.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Axis {
    /// Belt speed.
    Speed,
    /// Incline.
    Incline,
}

impl Axis {
    /// "Speed" or "Incline", for notices.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Speed => "Speed",
            Self::Incline => "Incline",
        }
    }
}

/// The kind of an informational notice. A new notice replaces a shown one of the same key.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ToastKey {
    /// A request was clamped to a cap or the machine range.
    TargetLimited(Axis),
    /// A request led to no write (no control, not supported, stopping, ...).
    Refused(Axis),
    /// Pause holds the timer only; the belt keeps moving.
    PauseTimerOnly,
    /// The console changed a target during a free run; the app follows.
    ConsoleChange,
    /// The link came back and the run went on without a question.
    CarriedOn,
    /// The user's connect failed.
    ConnectFailed,
    /// The user's connect of a heart-rate sensor failed.
    SensorConnectFailed,
    /// The FIT export of a finished run (setting "Export a FIT file when a run is finished").
    RunExport,
    /// The update checker could not open the release page or restart the app.
    Update,
    /// The settings file, the saved workouts or the saved devices could not be written.
    SettingsNotSaved,
    /// A file could not be read at the start. By title: one for each file.
    Startup(&'static str),
    /// A transfer link was refused: why nothing is received.
    Transfer,
    /// The sync with a server needs the user, or a link to one was refused.
    Sync,
    /// A workout file was exported or imported, or could not be.
    WorkoutFile,
    /// A run file was imported, or could not be.
    RunFile,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Shown {
    id: i32,
    key: ToastKey,
    title: String,
    message: String,
    tone: ToastTone,
    age: Duration,
    lifetime: Duration,
    held: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Recent {
    key: ToastKey,
    toast: view::Toast,
}

/// The toasts and the recent list. See the [module documentation](self).
#[derive(Debug, Clone, Default)]
pub struct Toasts {
    shown: Vec<Shown>,
    recent: VecDeque<Recent>,
    last_id: i32,
}

/// How long a toast with this text lives.
#[must_use]
pub fn lifetime(title: &str, message: &str) -> Duration {
    let chars = title
        .chars()
        .count()
        .saturating_add(message.chars().count());
    let extra = u32::try_from(chars.saturating_sub(FREE_CHARS)).unwrap_or(u32::MAX);
    BASE_LIFETIME
        .saturating_add(PER_EXTRA_CHAR.saturating_mul(extra))
        .min(MAX_LIFETIME)
}

impl Toasts {
    /// Shows an informational notice and records it in the recent list.
    pub fn push(&mut self, key: ToastKey, title: &str, message: &str, tone: ToastTone) {
        let lifetime = lifetime(title, message);
        let id = if let Some(shown) = self.shown.iter_mut().find(|s| s.key == key) {
            title.clone_into(&mut shown.title);
            message.clone_into(&mut shown.message);
            shown.tone = tone;
            shown.age = Duration::ZERO;
            shown.lifetime = lifetime;
            shown.id
        } else {
            self.last_id = self.last_id.checked_add(1).unwrap_or(1);
            if self.shown.len() >= MAX_SHOWN {
                self.shown.remove(0);
            }
            self.shown.push(Shown {
                id: self.last_id,
                key,
                title: title.to_owned(),
                message: message.to_owned(),
                tone,
                age: Duration::ZERO,
                lifetime,
                held: false,
            });
            self.last_id
        };
        self.recent
            .retain(|r| !(r.key == key && r.toast.title == title && r.toast.message == message));
        self.recent.push_front(Recent {
            key,
            toast: view::Toast {
                id,
                title: title.to_owned(),
                message: message.to_owned(),
                tone,
            },
        });
        self.recent.truncate(MAX_RECENT);
    }

    /// Time passed: toasts that are not held age; those at their lifetime go.
    pub fn tick(&mut self, elapsed: Duration) {
        for shown in self.shown.iter_mut().filter(|s| !s.held) {
            shown.age = shown.age.saturating_add(elapsed);
        }
        self.shown.retain(|s| s.age < s.lifetime);
    }

    /// Hides a toast. Unknown ids are ignored.
    pub fn dismiss(&mut self, id: i32) {
        self.shown.retain(|s| s.id != id);
    }

    /// Holds (pointer over it) or releases a toast's timer.
    pub fn hold(&mut self, id: i32, held: bool) {
        if let Some(shown) = self.shown.iter_mut().find(|s| s.id == id) {
            shown.held = held;
        }
    }

    /// Removes the toast of `key`, if shown: a blocking notice about the same thing came.
    pub fn remove(&mut self, key: ToastKey) {
        self.shown.retain(|s| s.key != key);
    }

    /// Whether a toast of `key` is shown.
    #[must_use]
    pub fn shows(&self, key: ToastKey) -> bool {
        self.shown.iter().any(|s| s.key == key)
    }

    /// The toasts shown, oldest first.
    #[must_use]
    pub fn view(&self) -> Vec<view::Toast> {
        self.shown
            .iter()
            .map(|s| view::Toast {
                id: s.id,
                title: s.title.clone(),
                message: s.message.clone(),
                tone: s.tone,
            })
            .collect()
    }

    /// The recent list, newest first.
    #[must_use]
    pub fn recent(&self) -> Vec<view::Toast> {
        self.recent.iter().map(|r| r.toast.clone()).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const KEY: ToastKey = ToastKey::PauseTimerOnly;

    fn short(toasts: &mut Toasts, key: ToastKey, title: &str) {
        toasts.push(key, title, "", ToastTone::Info);
    }

    #[test]
    fn short_toast_is_shown_just_before_its_lifetime_and_gone_at_it() {
        let mut toasts = Toasts::default();
        short(&mut toasts, KEY, "Short");
        toasts.tick(BASE_LIFETIME - Duration::from_millis(1));
        assert_eq!(toasts.view().len(), 1);
        toasts.tick(Duration::from_millis(1));
        assert!(toasts.view().is_empty());
    }

    #[test]
    fn longer_text_lives_longer_up_to_the_maximum() {
        assert_eq!(lifetime(&"x".repeat(FREE_CHARS), ""), BASE_LIFETIME);
        assert_eq!(
            lifetime(&"x".repeat(FREE_CHARS), "y"),
            BASE_LIFETIME + PER_EXTRA_CHAR
        );
        // 100 extra characters: 5 s more, exactly the maximum.
        assert_eq!(lifetime(&"x".repeat(FREE_CHARS + 100), ""), MAX_LIFETIME);
        assert_eq!(lifetime(&"x".repeat(10_000), ""), MAX_LIFETIME);
        let mut toasts = Toasts::default();
        toasts.push(KEY, &"x".repeat(FREE_CHARS + 20), "", ToastTone::Info);
        toasts.tick(BASE_LIFETIME);
        assert_eq!(
            toasts.view().len(),
            1,
            "still there after the base lifetime"
        );
        toasts.tick(Duration::from_secs(1));
        assert!(toasts.view().is_empty());
    }

    #[test]
    fn same_key_replaces_in_place_and_resets_the_timer() {
        let mut toasts = Toasts::default();
        short(&mut toasts, KEY, "First");
        short(&mut toasts, ToastKey::ConnectFailed, "Other");
        let id = toasts.view()[0].id;
        toasts.tick(Duration::from_secs(4));
        short(&mut toasts, KEY, "Second");
        let view = toasts.view();
        assert_eq!(view.len(), 2, "the count stays");
        assert_eq!((view[0].id, view[0].title.as_str()), (id, "Second"));
        toasts.tick(Duration::from_secs(4));
        assert_eq!(
            toasts.view().len(),
            1,
            "the other one expired, the replaced one did not"
        );
    }

    #[test]
    fn at_most_three_are_shown_and_the_oldest_drops() {
        let mut toasts = Toasts::default();
        short(&mut toasts, ToastKey::PauseTimerOnly, "1");
        short(&mut toasts, ToastKey::ConnectFailed, "2");
        short(&mut toasts, ToastKey::ConsoleChange, "3");
        short(&mut toasts, ToastKey::Refused(Axis::Speed), "4");
        let titles: Vec<String> = toasts.view().into_iter().map(|t| t.title).collect();
        assert_eq!(titles, ["2", "3", "4"]);
    }

    #[test]
    fn a_held_toast_does_not_age() {
        let mut toasts = Toasts::default();
        short(&mut toasts, KEY, "Held");
        let id = toasts.view()[0].id;
        toasts.hold(id, true);
        toasts.tick(Duration::from_secs(60));
        assert_eq!(toasts.view().len(), 1);
        toasts.hold(id, false);
        toasts.tick(BASE_LIFETIME);
        assert!(toasts.view().is_empty());
    }

    #[test]
    fn dismiss_removes_only_that_toast() {
        let mut toasts = Toasts::default();
        short(&mut toasts, KEY, "A");
        short(&mut toasts, ToastKey::ConnectFailed, "B");
        let id = toasts.view()[0].id;
        toasts.dismiss(id);
        toasts.dismiss(-7);
        assert_eq!(toasts.view().len(), 1);
        assert_eq!(toasts.view()[0].title, "B");
    }

    #[test]
    fn recent_is_newest_first_without_duplicates_and_capped() {
        let mut toasts = Toasts::default();
        for n in 0..12 {
            short(&mut toasts, ToastKey::ConnectFailed, &format!("{n}"));
        }
        let recent = toasts.recent();
        assert_eq!(recent.len(), MAX_RECENT);
        assert_eq!(recent[0].title, "11");
        assert_eq!(recent[9].title, "2");
        short(&mut toasts, ToastKey::ConnectFailed, "5");
        let recent = toasts.recent();
        assert_eq!(recent.len(), MAX_RECENT);
        assert_eq!(recent[0].title, "5", "moved to the top");
        assert_eq!(recent.iter().filter(|t| t.title == "5").count(), 1);
        // Expired toasts stay in the recent list.
        toasts.tick(MAX_LIFETIME);
        assert!(toasts.view().is_empty());
        assert_eq!(toasts.recent().len(), MAX_RECENT);
    }
}
