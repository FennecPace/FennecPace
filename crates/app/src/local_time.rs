//! The offset of local time from UTC, from the platform: the edge that hands the model its
//! [`UtcOffset`] values (see [`crate::model::local_time`]). The model never asks a clock or a
//! time zone database itself.
//!
//! - Linux and Windows: [`SystemZone`], the system's zone through `chrono`'s `Local` (Linux:
//!   `TZ` or `/etc/localtime` with the system's zone files; Windows: the system's time zone
//!   rules). `chrono` is in the build anyway (the UI toolkit uses it), so this adds no crate.
//! - Android: the app gives its own [`Zone`] (`java.util.TimeZone` through JNI, in
//!   `crates/app-android`).
//!
//! The offset asked for is always the one at a given instant, so that a run keeps the offset
//! of its start, daylight saving included, whatever the offset is now.

/// The instant type of [`Zone::offset_at`], for platforms that bring their own zone.
pub use fennecpace_core::session::UnixMillis;

/// The offset type of [`Zone::offset_at`].
pub use crate::model::local_time::UtcOffset;

/// Where the offset of local time comes from.
pub trait Zone: Send + Sync + std::fmt::Debug {
    /// The offset of local time from UTC at `at`; `None` if the platform cannot tell (the app
    /// then shows UTC, marked as such).
    fn offset_at(&self, at: UnixMillis) -> Option<UtcOffset>;
}

/// No zone known: every offset is unknown.
#[derive(Debug, Clone, Copy, Default)]
pub struct NoZone;

impl Zone for NoZone {
    fn offset_at(&self, _at: UnixMillis) -> Option<UtcOffset> {
        None
    }
}

/// The system's time zone on Linux and Windows.
#[cfg(any(windows, target_os = "linux"))]
#[derive(Debug, Clone, Copy, Default)]
pub struct SystemZone;

#[cfg(any(windows, target_os = "linux"))]
impl Zone for SystemZone {
    fn offset_at(&self, at: UnixMillis) -> Option<UtcOffset> {
        use chrono::{Offset as _, TimeZone as _};
        let ms = i64::try_from(at.0).ok()?;
        let utc = chrono::DateTime::from_timestamp_millis(ms)?.naive_utc();
        let offset = chrono::Local.offset_from_utc_datetime(&utc).fix();
        UtcOffset::from_seconds(offset.local_minus_utc())
    }
}

/// This platform's zone: [`SystemZone`] on Linux and Windows; elsewhere none (Android brings
/// its own).
#[must_use]
pub fn platform() -> std::sync::Arc<dyn Zone> {
    #[cfg(any(windows, target_os = "linux"))]
    {
        std::sync::Arc::new(SystemZone)
    }
    #[cfg(not(any(windows, target_os = "linux")))]
    {
        std::sync::Arc::new(NoZone)
    }
}

#[cfg(all(test, any(windows, target_os = "linux")))]
mod tests {
    use super::*;

    #[test]
    fn the_system_zone_answers_within_the_bounds() {
        // Whatever zone the machine running the tests is in, the answer is an offset.
        let now = UnixMillis(1_796_801_415_000);
        assert!(SystemZone.offset_at(now).is_some());
        assert!(SystemZone.offset_at(UnixMillis(0)).is_some());
        // Beyond what the library can represent: unknown, never a panic.
        assert_eq!(SystemZone.offset_at(UnixMillis(u64::MAX)), None);
    }
}
