//! Extension traits: small methods on types of the standard library that several modules need.
//! Import the trait (`use crate::ext::StrExt as _;`) and call the method on the value.

use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use fennecpace_core::session::UnixMillis;

/// Methods on text.
pub trait StrExt {
    /// The text with its first letter in upper case.
    fn capitalized(&self) -> String;

    /// Whether this file name ends in `.extension`, in any case, after at least one letter.
    fn has_extension(&self, extension: &str) -> bool;

    /// The text without the byte-order mark some editors put at its start.
    fn without_bom(&self) -> &str;
}

impl StrExt for str {
    fn capitalized(&self) -> String {
        let mut chars = self.chars();
        chars.next().map_or_else(String::new, |first| {
            first.to_uppercase().chain(chars).collect()
        })
    }

    fn has_extension(&self, extension: &str) -> bool {
        self.rsplit_once('.')
            .is_some_and(|(stem, ext)| !stem.is_empty() && ext.eq_ignore_ascii_case(extension))
    }

    fn without_bom(&self) -> &str {
        self.strip_prefix('\u{feff}').unwrap_or(self)
    }
}

/// Methods on a time of the system's clock.
pub trait SystemTimeExt {
    /// Milliseconds since the Unix epoch; `None` for a time before it.
    fn unix_millis(self) -> Option<UnixMillis>;

    /// Whole seconds since the Unix epoch; `None` for a time before it.
    fn unix_secs(self) -> Option<u64>;
}

impl SystemTimeExt for SystemTime {
    fn unix_millis(self) -> Option<UnixMillis> {
        let since = self.duration_since(UNIX_EPOCH).ok()?;
        Some(UnixMillis(since.whole_millis()))
    }

    fn unix_secs(self) -> Option<u64> {
        Some(self.duration_since(UNIX_EPOCH).ok()?.as_secs())
    }
}

/// Methods on a length of time.
pub trait DurationExt {
    /// Whole milliseconds, at most `u64::MAX`.
    fn whole_millis(self) -> u64;
}

impl DurationExt for Duration {
    fn whole_millis(self) -> u64 {
        fennecpace_scan::time::millis(self)
    }
}

/// Methods on the path of a file the user picked.
pub trait PathExt {
    /// The file's text without a byte-order mark, if it has at most `max` bytes.
    ///
    /// # Errors
    ///
    /// It cannot be read, is too big for `what` ("a run file"), or is not UTF-8 (`not_text`);
    /// in plain words.
    fn read_text(&self, max: u64, what: &str, not_text: &str) -> Result<String, String>;
}

impl PathExt for Path {
    fn read_text(&self, max: u64, what: &str, not_text: &str) -> Result<String, String> {
        const KB: u64 = 1024;
        const MB: u64 = 1024 * KB;
        let size = fs::metadata(self).map_err(|e| e.to_string())?.len();
        if size > max {
            let (unit, name) = if max > MB { (MB, "MB") } else { (KB, "kB") };
            return Err(format!(
                "the file is too big for {what} ({} {name}; at most {} {name})",
                size.div_ceil(unit),
                max / unit
            ));
        }
        let bytes = fs::read(self).map_err(|e| e.to_string())?;
        let text = String::from_utf8(bytes).map_err(|_| not_text.to_owned())?;
        Ok(match text.strip_prefix('\u{feff}') {
            Some(rest) => rest.to_owned(),
            None => text,
        })
    }
}

/// The absolute path in the environment variable `name`; `None` if it is not set or relative.
#[must_use]
pub fn env_path(name: &str) -> Option<PathBuf> {
    std::env::var_os(name)
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn capitalized_changes_the_first_letter_only() {
        assert_eq!("".capitalized(), "");
        assert_eq!("one RUN".capitalized(), "One RUN");
        assert_eq!("über".capitalized(), "Über");
        assert_eq!("2 runs".capitalized(), "2 runs");
    }

    #[test]
    fn unix_millis_starts_at_the_epoch() {
        let at = |ms| UNIX_EPOCH + Duration::from_millis(ms);
        assert_eq!(at(0).unix_millis(), Some(UnixMillis(0)));
        assert_eq!(at(1_500).unix_millis(), Some(UnixMillis(1_500)));
        let before = UNIX_EPOCH - Duration::from_millis(1);
        assert_eq!(before.unix_millis(), None);
        assert_eq!(at(1_999).unix_secs(), Some(1));
        assert_eq!(before.unix_secs(), None);
    }

    #[test]
    fn whole_millis_saturate() {
        assert_eq!(Duration::from_micros(1_999).whole_millis(), 1);
        assert_eq!(Duration::MAX.whole_millis(), u64::MAX);
    }

    #[test]
    fn an_extension_counts_in_any_case_and_only_after_a_name() {
        assert!("Race.ZWO".has_extension("zwo"));
        assert!("a.b.zwo".has_extension("zwo"));
        assert!(!".zwo".has_extension("zwo"));
        assert!(!"zwo".has_extension("zwo"));
        assert!(!"race.zwo.txt".has_extension("zwo"));
    }

    #[test]
    fn one_byte_order_mark_is_taken_off_the_start() {
        assert_eq!("\u{feff}{}".without_bom(), "{}");
        assert_eq!("{}\u{feff}".without_bom(), "{}\u{feff}");
        assert_eq!("".without_bom(), "");
    }
}
