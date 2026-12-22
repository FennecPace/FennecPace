//! "About" in Settings: the version and the update checker.
//!
//! The model owns the [`Checker`] of `fennecpace-update` and passes time, the user's taps and
//! the updater thread's reports to it; its effects go to the driver as
//! [`Command::Update`]. What blocks an update is decided here ([`App::update_blocked`]): an
//! open run, a check of a treadmill, a close under way, or a connected treadmill whose belt
//! moves or has not reported its speed yet. The check itself is harmless and runs anyway.
//!
//! Nothing here touches the belt controller.

use fennecpace_update::checker::Input as CheckerInput;
use fennecpace_update::url::Policy;
use fennecpace_update::{Checker, Effect, Kind};

use super::toasts::ToastKey;
use super::types::Command;
use super::view::{ToastTone, UpdateView};
use super::{App, Closing, Link};
use crate::update::Report;

impl App {
    /// The same model with an update checker for this kind of installation and feed. Without
    /// one (the default) nothing is checked and only the version is shown.
    #[must_use]
    pub fn with_updates(mut self, kind: Kind, policy: Policy) -> Self {
        self.updates = Some(Checker::new(
            crate::update::running_version(),
            kind,
            policy,
            self.settings.check_updates,
        ));
        self
    }

    /// The same model for a copy an app store updates: no checker, no update controls.
    #[must_use]
    pub fn updated_by_store(mut self) -> Self {
        self.from_store = true;
        self
    }

    /// Nothing may be installed and the app may not restart: a run is open (also its
    /// summary's stop sequence), a treadmill is being checked, the window is closing, or a
    /// treadmill is connected and its belt moves or has not said that it stands.
    #[must_use]
    pub fn update_blocked(&self) -> bool {
        let connected = self.link != Link::Idle;
        let belt_still = self
            .belt
            .machine()
            .measured_speed()
            .is_some_and(|s| s.centi_kmh() == 0);
        self.run.is_some()
            || self.check.is_open()
            || self.closing != Closing::No
            || (connected && !belt_still)
    }

    fn update_effects(&mut self, effects: Vec<Effect>) {
        for effect in effects {
            self.out.push(Command::Update(effect));
        }
    }

    fn feed_update(&mut self, input: CheckerInput) {
        if let Some(checker) = self.updates.as_mut() {
            let effects = checker.handle(input);
            self.update_effects(effects);
        }
    }

    /// Time passed (from [`App::tick`]).
    pub(super) fn update_tick(&mut self, elapsed: std::time::Duration) {
        self.uptime = self.uptime.saturating_add(elapsed);
        self.feed_update(CheckerInput::Tick(self.uptime));
    }

    /// The switch "Check for updates".
    pub(super) fn set_check_updates(&mut self, on: bool) {
        self.change_settings(|s| s.check_updates = on);
        self.feed_update(CheckerInput::SetEnabled(on));
    }

    /// "Check now".
    pub(super) fn check_for_updates(&mut self) {
        self.feed_update(CheckerInput::CheckNow);
    }

    /// "Update now", or "Restart" once installed. Refused while [`Self::update_blocked`].
    pub(super) fn update_now(&mut self) {
        let blocked = self.update_blocked();
        self.feed_update(CheckerInput::UpdateNow { blocked });
    }

    /// "Release page".
    pub(super) fn open_release_page(&mut self) {
        if let Some(page) = self.updates.as_ref().and_then(Checker::page) {
            self.out.push(Command::OpenReleasePage(page.to_owned()));
        }
    }

    /// A report of the updater thread.
    pub(super) fn update_report(&mut self, report: Report) {
        match report {
            Report::Checked(result) => self.feed_update(CheckerInput::Checked(result)),
            Report::Progress(done, total) => {
                self.feed_update(CheckerInput::Progress { done, total });
            }
            Report::Downloaded(result) => {
                let blocked = self.update_blocked();
                self.feed_update(CheckerInput::Downloaded { result, blocked });
            }
            Report::Applied(result) => {
                let ok = result.is_ok();
                self.feed_update(CheckerInput::Applied(result));
                // The setup program replaces the files once the app is gone.
                if ok && self.updates.as_ref().map(Checker::kind) == Some(Kind::WindowsSetup) {
                    self.quit_for_update();
                }
            }
            Report::Restarted(Ok(())) => self.quit_for_update(),
            Report::Restarted(Err(reason)) => self.toasts.push(
                ToastKey::Update,
                "Could not restart",
                &reason,
                ToastTone::Warning,
            ),
            Report::PageFailed(reason) => self.toasts.push(
                ToastKey::Update,
                "Could not open the page",
                &reason,
                ToastTone::Warning,
            ),
        }
    }

    /// Closes the window for an update, as a close without a run would. Never during a run:
    /// the close then asks as usual.
    fn quit_for_update(&mut self) {
        if !self.update_blocked() {
            self.closing = Closing::Done(super::CloseOutcome::NoRun);
        }
    }

    pub(super) fn update_view(&self) -> UpdateView {
        let version = crate::update::shown_version();
        let Some(checker) = self.updates.as_ref() else {
            return UpdateView {
                version,
                enabled: self.settings.check_updates,
                from_store: self.from_store,
                ..UpdateView::default()
            };
        };
        let blocked = self.update_blocked();
        UpdateView {
            version,
            enabled: checker.enabled(),
            line: checker.line(),
            note: checker.note(blocked),
            can_check: checker.can_check(),
            has_page: checker.page().is_some(),
            can_update: checker.can_update(blocked),
            restart: checker.restart_offered(),
            from_store: false,
        }
    }
}
