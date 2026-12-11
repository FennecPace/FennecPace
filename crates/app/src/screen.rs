//! Keeping the display on during a run. The model only says whether it wants the screen on
//! ([`crate::model::App::screen_on_wanted`], `View::screen_on`); a [`ScreenKeeper`] of the
//! platform does the keeping.
//!
//! - Linux ([`platform`]): the desktop's idle inhibit over D-Bus,
//!   `org.freedesktop.ScreenSaver.Inhibit`, else the desktop portal's
//!   `org.freedesktop.portal.Inhibit` (idle). Both are tied to the D-Bus connection, which is
//!   held while the screen is kept on.
//! - Windows ([`platform`]): `SetThreadExecutionState(ES_CONTINUOUS | ES_DISPLAY_REQUIRED)`.
//!   The state belongs to the calling thread, so the keeper is only ever called from the one
//!   thread of [`ScreenLink`].
//! - Android: the platform crate implements [`ScreenKeeper`] itself (the activity window's
//!   `FLAG_KEEP_SCREEN_ON`).
//!
//! A failure is never an error for the run: it is written to stderr once and the run goes on.
//! Nothing here reaches the treadmill.

use std::fmt::Debug;
use std::sync::Arc;
use std::sync::mpsc::{self, Sender};

/// Keeps the display on, or lets it dim again.
pub trait ScreenKeeper: Debug + Send + Sync {
    /// Keeps the display on (`true`) or releases it (`false`). Called only when the wanted
    /// state changes, always from the same thread.
    ///
    /// # Errors
    ///
    /// Why the system did not take it, in plain words. The caller only reports it.
    fn keep_on(&self, on: bool) -> Result<(), String>;
}

/// The keeper of this platform, `None` where none is built (the setting then says so).
#[must_use]
pub fn platform() -> Option<Arc<dyn ScreenKeeper>> {
    #[cfg(target_os = "linux")]
    {
        Some(Arc::new(linux::Inhibitor::default()))
    }
    #[cfg(windows)]
    {
        Some(Arc::new(windows::ExecutionState))
    }
    #[cfg(not(any(target_os = "linux", windows)))]
    {
        None
    }
}

/// Applies the wanted state to a keeper: only changes reach it, and a failure is reported
/// once per change and otherwise ignored.
#[derive(Debug)]
pub struct ScreenGuard {
    keeper: Arc<dyn ScreenKeeper>,
    /// What was last asked of the keeper, whether or not it took it.
    applied: bool,
}

impl ScreenGuard {
    /// A guard that has asked nothing yet: the display is as the system keeps it.
    #[must_use]
    pub fn new(keeper: Arc<dyn ScreenKeeper>) -> Self {
        Self {
            keeper,
            applied: false,
        }
    }

    /// Asks the keeper for `on` if that differs from the last request. A refusal is written
    /// to stderr and not retried until the wanted state changes again (views come many times
    /// a second). Returns the refusal, for tests.
    pub fn want(&mut self, on: bool) -> Option<String> {
        if on == self.applied {
            return None;
        }
        self.applied = on;
        match self.keeper.keep_on(on) {
            Ok(()) => None,
            Err(reason) => {
                let what = if on {
                    "could not keep the screen on"
                } else {
                    "could not let the screen dim again"
                };
                eprintln!("fennecpace: {what}: {reason}");
                Some(reason)
            }
        }
    }
}

impl Drop for ScreenGuard {
    /// Lets the display dim again when the app ends.
    fn drop(&mut self) {
        let _ = self.want(false);
    }
}

/// The wanted state, handed to a thread of its own that owns the [`ScreenGuard`]: a D-Bus
/// call never holds up the controller, and the Windows execution state stays on one thread.
/// Dropping it ends the thread, which releases the screen.
#[derive(Debug)]
pub struct ScreenLink {
    tx: Sender<bool>,
    sent: bool,
}

impl ScreenLink {
    /// Starts the keeper's thread.
    ///
    /// # Errors
    ///
    /// The thread could not be spawned.
    pub fn spawn(keeper: Arc<dyn ScreenKeeper>) -> std::io::Result<Self> {
        let (tx, rx) = mpsc::channel::<bool>();
        std::thread::Builder::new()
            .name("fennecpace-screen".to_owned())
            .spawn(move || {
                let mut guard = ScreenGuard::new(keeper);
                while let Ok(on) = rx.recv() {
                    let _ = guard.want(on);
                }
                // The guard's drop releases the screen.
            })?;
        Ok(Self { tx, sent: false })
    }

    /// Passes the wanted state on when it changed. Never blocks.
    pub fn want(&mut self, on: bool) {
        if on != self.sent && self.tx.send(on).is_ok() {
            self.sent = on;
        }
    }
}

#[cfg(target_os = "linux")]
mod linux {
    //! The desktop's idle inhibit over the session bus.

    use std::sync::{Mutex, PoisonError};
    use std::time::Duration;

    use dbus::Path;
    use dbus::arg::PropMap;
    use dbus::blocking::SyncConnection;

    /// How long one D-Bus call may take.
    const TIMEOUT: Duration = Duration::from_secs(2);
    /// Shown by desktops that list who keeps the screen on.
    const APP: &str = "FennecPace";
    const REASON: &str = "A run is in progress";

    /// An inhibit in force. The connection is held: the desktop drops the inhibit when it
    /// closes.
    enum Held {
        ScreenSaver {
            connection: SyncConnection,
            cookie: u32,
        },
        Portal {
            connection: SyncConnection,
            request: Path<'static>,
        },
    }

    /// Inhibits idle through `org.freedesktop.ScreenSaver`, else through the portal.
    #[derive(Default)]
    pub struct Inhibitor {
        held: Mutex<Option<Held>>,
    }

    impl std::fmt::Debug for Inhibitor {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            let held = self
                .held
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .is_some();
            f.debug_struct("Inhibitor").field("held", &held).finish()
        }
    }

    impl super::ScreenKeeper for Inhibitor {
        fn keep_on(&self, on: bool) -> Result<(), String> {
            let mut held = self.held.lock().unwrap_or_else(PoisonError::into_inner);
            match (on, held.take()) {
                (true, Some(already)) => {
                    *held = Some(already);
                    Ok(())
                }
                (true, None) => {
                    *held = Some(inhibit()?);
                    Ok(())
                }
                (false, Some(inhibit)) => release(inhibit),
                (false, None) => Ok(()),
            }
        }
    }

    fn inhibit() -> Result<Held, String> {
        let connection = SyncConnection::new_session().map_err(|e| e.to_string())?;
        let saver = connection.with_proxy(
            "org.freedesktop.ScreenSaver",
            "/org/freedesktop/ScreenSaver",
            TIMEOUT,
        );
        let first = match saver.method_call::<(u32,), _, _, _>(
            "org.freedesktop.ScreenSaver",
            "Inhibit",
            (APP, REASON),
        ) {
            Ok((cookie,)) => return Ok(Held::ScreenSaver { connection, cookie }),
            Err(error) => error.to_string(),
        };
        let portal = connection.with_proxy(
            "org.freedesktop.portal.Desktop",
            "/org/freedesktop/portal/desktop",
            TIMEOUT,
        );
        let mut options = PropMap::new();
        options.insert(
            "reason".to_owned(),
            dbus::arg::Variant(Box::new(REASON.to_owned())),
        );
        // Flag 8: idle (the screen blanks or locks).
        match portal.method_call::<(Path<'static>,), _, _, _>(
            "org.freedesktop.portal.Inhibit",
            "Inhibit",
            ("", 8_u32, options),
        ) {
            Ok((request,)) => Ok(Held::Portal {
                connection,
                request,
            }),
            Err(error) => Err(format!("screen saver: {first}; portal: {error}")),
        }
    }

    fn release(held: Held) -> Result<(), String> {
        // Dropping the connection afterwards ends the inhibit in any case.
        let result = match &held {
            Held::ScreenSaver { connection, cookie } => connection
                .with_proxy(
                    "org.freedesktop.ScreenSaver",
                    "/org/freedesktop/ScreenSaver",
                    TIMEOUT,
                )
                .method_call::<(), _, _, _>("org.freedesktop.ScreenSaver", "UnInhibit", (*cookie,)),
            Held::Portal {
                connection,
                request,
            } => connection
                .with_proxy("org.freedesktop.portal.Desktop", request.clone(), TIMEOUT)
                .method_call::<(), _, _, _>("org.freedesktop.portal.Request", "Close", ()),
        };
        drop(held);
        result.map_err(|e| e.to_string())
    }
}

#[cfg(windows)]
mod windows {
    //! The thread execution state.

    use windows_sys::Win32::System::Power::{
        ES_CONTINUOUS, ES_DISPLAY_REQUIRED, SetThreadExecutionState,
    };

    /// Keeps the display on through the execution state of the calling thread.
    #[derive(Debug)]
    pub struct ExecutionState;

    impl super::ScreenKeeper for ExecutionState {
        fn keep_on(&self, on: bool) -> Result<(), String> {
            let flags = if on {
                ES_CONTINUOUS | ES_DISPLAY_REQUIRED
            } else {
                ES_CONTINUOUS
            };
            // SAFETY: a plain system call with flag bits; no memory is passed.
            #[allow(unsafe_code, reason = "a system call without pointers")]
            let previous = unsafe { SetThreadExecutionState(flags) };
            if previous == 0 {
                Err("the system refused the request".to_owned())
            } else {
                Ok(())
            }
        }
    }
}

#[cfg(test)]
#[expect(
    clippy::expect_used,
    reason = "test code: a failed expectation is a failed test"
)]
mod tests {
    use std::sync::{Mutex, PoisonError};

    use super::*;

    /// Records every request; refuses them all when `refuse` is set.
    #[derive(Debug, Default)]
    struct Fake {
        calls: Mutex<Vec<bool>>,
        refuse: bool,
    }

    impl Fake {
        fn calls(&self) -> Vec<bool> {
            self.calls
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .clone()
        }
    }

    impl ScreenKeeper for Fake {
        fn keep_on(&self, on: bool) -> Result<(), String> {
            self.calls
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .push(on);
            if self.refuse {
                Err("no screen saver".to_owned())
            } else {
                Ok(())
            }
        }
    }

    #[test]
    fn only_changes_reach_the_keeper() {
        let fake = Arc::new(Fake::default());
        let mut guard = ScreenGuard::new(fake.clone());
        // Off at the start is what the system does anyway: nothing is asked.
        assert_eq!(guard.want(false), None);
        assert_eq!(guard.want(true), None);
        assert_eq!(guard.want(true), None);
        assert_eq!(guard.want(false), None);
        assert_eq!(fake.calls(), [true, false]);
    }

    #[test]
    fn a_refusal_is_reported_once_and_not_retried_for_the_same_state() {
        let fake = Arc::new(Fake {
            refuse: true,
            ..Fake::default()
        });
        let mut guard = ScreenGuard::new(fake.clone());
        assert_eq!(guard.want(true), Some("no screen saver".to_owned()));
        assert_eq!(guard.want(true), None);
        // The next change is asked again.
        assert_eq!(guard.want(false), Some("no screen saver".to_owned()));
        assert_eq!(fake.calls(), [true, false]);
    }

    #[test]
    fn dropping_the_guard_releases_the_screen() {
        let fake = Arc::new(Fake::default());
        let mut guard = ScreenGuard::new(fake.clone());
        let _ = guard.want(true);
        drop(guard);
        assert_eq!(fake.calls(), [true, false]);
        // Nothing held: nothing to release.
        drop(ScreenGuard::new(fake.clone()));
        assert_eq!(fake.calls(), [true, false]);
    }

    #[test]
    fn the_link_passes_changes_to_its_thread_and_releases_when_dropped() {
        let fake = Arc::new(Fake {
            refuse: true,
            ..Fake::default()
        });
        let mut link = ScreenLink::spawn(fake.clone()).expect("spawned");
        link.want(true);
        link.want(true);
        drop(link);
        // The thread ends after the channel closes; wait for it a bounded time.
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while fake.calls().len() < 2 && std::time::Instant::now() < deadline {
            std::thread::yield_now();
        }
        // A refusing keeper changes nothing for the caller: no panic, no retry.
        assert_eq!(fake.calls(), [true, false]);
    }
}
