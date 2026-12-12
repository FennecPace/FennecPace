//! Release tags against the running version.
//!
//! Tags are `vX.Y.Z` or `vX.Y.Z-SUFFIX` (`v0.2.0-rc.1`, see `packaging/version.sh`); they
//! compare by semantic versioning, so a pre-release sorts before its release. A development
//! build (label `dev-<sha8>`) counts as its workspace version.

use semver::Version;

/// The version of a tag (`v0.7.2`, `v0.7.2-rc.1`; the `v` may be missing). `None` for
/// anything else; such a release is never offered.
#[must_use]
pub fn of_tag(tag: &str) -> Option<Version> {
    let text = tag.strip_prefix('v').unwrap_or(tag);
    // A sane length: a tag is short.
    if text.is_empty() || text.len() > 64 {
        return None;
    }
    let version = Version::parse(text).ok()?;
    // Build metadata plays no part in a release tag.
    version.build.is_empty().then_some(version)
}

/// The running version: the workspace version `workspace` (`CARGO_PKG_VERSION`), or the
/// build's label if it names a version (`0.2.0-rc.1`). A development label (`dev-<sha8>`), a
/// missing or unreadable one gives the workspace version.
#[must_use]
pub fn running(workspace: &str, label: Option<&str>) -> Option<Version> {
    let base = Version::parse(workspace).ok()?;
    let labelled = label
        .filter(|l| !l.starts_with("dev-"))
        .and_then(of_tag)
        // A label of another version than the workspace's is not this build's.
        .filter(|v| (v.major, v.minor, v.patch) == (base.major, base.minor, base.patch));
    Some(labelled.unwrap_or(base))
}

/// Whether `candidate` is an update for `running`: strictly newer. Equal or older is not.
#[must_use]
pub fn is_newer(candidate: &Version, running: &Version) -> bool {
    candidate > running
}

/// The version as shown: `0.7.2`, `0.7.2-rc.1`.
#[must_use]
pub fn shown(version: &Version) -> String {
    version.to_string()
}

#[cfg(test)]
mod tests {
    #![expect(
        clippy::expect_used,
        reason = "test code: a failed expectation is a failed test"
    )]

    use super::*;

    fn v(text: &str) -> Version {
        of_tag(text).expect("a tag")
    }

    #[test]
    fn a_newer_release_is_an_update() {
        assert!(is_newer(&v("v0.7.2"), &v("0.7.0")));
        assert!(is_newer(&v("v1.0.0"), &v("0.99.99")));
    }

    #[test]
    fn an_equal_release_is_not() {
        assert!(!is_newer(&v("v0.7.0"), &v("0.7.0")));
    }

    #[test]
    fn an_older_release_is_not() {
        assert!(!is_newer(&v("v0.6.9"), &v("0.7.0")));
    }

    #[test]
    fn a_pre_release_sorts_before_its_release() {
        assert!(!is_newer(&v("v0.7.0-rc.1"), &v("0.7.0")));
        assert!(is_newer(&v("v0.7.0"), &v("0.7.0-rc.1")));
        assert!(is_newer(&v("v0.7.0-rc.2"), &v("0.7.0-rc.1")));
        // A pre-release of a later version is newer than this release.
        assert!(is_newer(&v("v0.8.0-rc.1"), &v("0.7.0")));
    }

    #[test]
    fn junk_tags_are_no_version() {
        for tag in [
            "",
            "v",
            "latest",
            "v1.2",
            "v1.2.3.4",
            "v01.2.3",
            "v1.2.3+build",
            "1.2.3 ",
        ] {
            assert_eq!(of_tag(tag), None, "{tag:?}");
        }
        assert_eq!(of_tag(&format!("v1.2.3-{}", "a".repeat(80))), None);
    }

    #[test]
    fn the_v_is_optional() {
        assert_eq!(of_tag("0.7.2"), of_tag("v0.7.2"));
    }

    #[test]
    fn a_dev_build_counts_as_its_workspace_version() {
        assert_eq!(running("0.7.0", Some("dev-1bc23ec0")), Some(v("0.7.0")));
        assert_eq!(running("0.7.0", None), Some(v("0.7.0")));
        assert_eq!(running("0.7.0", Some("junk")), Some(v("0.7.0")));
    }

    #[test]
    fn a_pre_release_label_is_kept() {
        assert_eq!(running("0.7.0", Some("0.7.0-rc.1")), Some(v("0.7.0-rc.1")));
        // Not this build's version: the workspace's wins.
        assert_eq!(running("0.7.0", Some("0.8.0-rc.1")), Some(v("0.7.0")));
    }

    #[test]
    fn an_unreadable_workspace_version_is_none() {
        assert_eq!(running("x", None), None);
    }
}
