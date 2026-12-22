//! The release feed's JSON: one release (`/releases/latest`) or a list (`/releases`).
//!
//! Only what the checker needs is read: tag, page, pre-release and draft marks, and per file
//! its name, download URL and size. Anything above [`MAX_FEED_BYTES`] or with more than
//! [`MAX_ASSETS`] files is refused as a whole.

use semver::Version;
use serde::Deserialize;

use crate::MAX_FEED_BYTES;

/// Most files a release may list.
pub const MAX_ASSETS: usize = 200;

/// Most releases of a list that are looked at.
pub const MAX_RELEASES: usize = 100;

/// One file of a release.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Asset {
    /// File name, as in `SHA256SUMS`.
    pub name: String,
    /// Where it is downloaded (the feed's `browser_download_url`).
    #[serde(rename = "browser_download_url")]
    pub url: String,
    /// Size in bytes as the feed states it.
    pub size: u64,
}

/// One release.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Release {
    /// The tag, `vX.Y.Z` or `vX.Y.Z-SUFFIX`.
    pub tag: String,
    /// Its version (from the tag).
    pub version: Version,
    /// Its web page.
    pub page: String,
    /// A pre-release (a tag with a suffix).
    pub prerelease: bool,
    /// Its files.
    pub assets: Vec<Asset>,
}

impl Release {
    /// The file of this name.
    #[must_use]
    pub fn asset(&self, name: &str) -> Option<&Asset> {
        self.assets.iter().find(|a| a.name == name)
    }

    /// The version as its file names carry it: the tag without its `v` (`0.7.2`).
    #[must_use]
    pub fn label(&self) -> &str {
        self.tag.strip_prefix('v').unwrap_or(&self.tag)
    }
}

/// Why the feed's answer was not taken.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FeedError {
    /// More than [`MAX_FEED_BYTES`], or more than [`MAX_ASSETS`] files.
    TooBig,
    /// Not the expected JSON (truncated, a field missing or of the wrong type).
    Malformed(String),
    /// The tag is not a version.
    BadTag(String),
    /// A draft: never offered.
    Draft,
}

impl std::fmt::Display for FeedError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::TooBig => write!(f, "the answer is too big"),
            Self::Malformed(why) => write!(f, "the answer is not readable: {why}"),
            Self::BadTag(tag) => write!(f, "the tag {tag:?} is not a version"),
            Self::Draft => write!(f, "the release is a draft"),
        }
    }
}

impl std::error::Error for FeedError {}

#[derive(Deserialize)]
struct Raw {
    tag_name: String,
    html_url: String,
    #[serde(default)]
    prerelease: bool,
    #[serde(default)]
    draft: bool,
    assets: Vec<Asset>,
}

impl Raw {
    fn release(self) -> Result<Release, FeedError> {
        if self.draft {
            return Err(FeedError::Draft);
        }
        if self.assets.len() > MAX_ASSETS {
            return Err(FeedError::TooBig);
        }
        let version = crate::version::of_tag(&self.tag_name)
            .ok_or(FeedError::BadTag(self.tag_name.clone()))?;
        Ok(Release {
            tag: self.tag_name,
            page: self.html_url,
            // The tag counts too: a release published without the mark is still a trial one.
            prerelease: self.prerelease || !version.pre.is_empty(),
            version,
            assets: self.assets,
        })
    }
}

fn check_size(body: &[u8]) -> Result<(), FeedError> {
    if u64::try_from(body.len()).map_or(true, |n| n > MAX_FEED_BYTES) {
        return Err(FeedError::TooBig);
    }
    Ok(())
}

/// One release (the answer of `/releases/latest`).
///
/// # Errors
///
/// See [`FeedError`].
pub fn parse_one(body: &[u8]) -> Result<Release, FeedError> {
    check_size(body)?;
    let raw: Raw = serde_json::from_slice(body).map_err(|e| FeedError::Malformed(e.to_string()))?;
    raw.release()
}

/// The newest release of a list (the answer of `/releases`) by version, drafts and
/// unreadable tags left out. `None`: none left.
///
/// # Errors
///
/// See [`FeedError`]; a single broken entry is left out, not an error.
pub fn parse_newest(body: &[u8]) -> Result<Option<Release>, FeedError> {
    check_size(body)?;
    let list: Vec<serde_json::Value> =
        serde_json::from_slice(body).map_err(|e| FeedError::Malformed(e.to_string()))?;
    Ok(list
        .into_iter()
        .take(MAX_RELEASES)
        .filter_map(|v| serde_json::from_value::<Raw>(v).ok()?.release().ok())
        .max_by(|a, b| a.version.cmp(&b.version)))
}

#[cfg(test)]
mod tests {
    #![expect(
        clippy::expect_used,
        clippy::unwrap_used,
        reason = "test code: a failed expectation is a failed test"
    )]

    use super::*;

    const NORMAL: &str = r#"{
        "url": "https://api.github.com/repos/o/r/releases/1",
        "tag_name": "v0.7.2",
        "name": "v0.7.2",
        "html_url": "https://github.com/o/r/releases/tag/v0.7.2",
        "draft": false,
        "prerelease": false,
        "assets": [
            {"name": "fennecpace-0.7.2-linux-x86_64.tar.gz", "size": 1234,
             "browser_download_url": "https://github.com/o/r/releases/download/v0.7.2/fennecpace-0.7.2-linux-x86_64.tar.gz",
             "content_type": "application/gzip"},
            {"name": "SHA256SUMS", "size": 99,
             "browser_download_url": "https://github.com/o/r/releases/download/v0.7.2/SHA256SUMS"}
        ]
    }"#;

    #[test]
    fn a_normal_release_is_read() {
        let r = parse_one(NORMAL.as_bytes()).expect("read");
        assert_eq!(r.tag, "v0.7.2");
        assert_eq!(r.version.to_string(), "0.7.2");
        assert_eq!(r.page, "https://github.com/o/r/releases/tag/v0.7.2");
        assert!(!r.prerelease);
        assert_eq!(r.assets.len(), 2);
        assert_eq!(r.asset("SHA256SUMS").map(|a| a.size), Some(99));
    }

    #[test]
    fn a_release_without_files_is_read() {
        let body = r#"{"tag_name":"v1.0.0","html_url":"https://github.com/o/r","assets":[]}"#;
        let r = parse_one(body.as_bytes()).expect("read");
        assert!(r.assets.is_empty());
    }

    #[test]
    fn a_missing_field_is_malformed() {
        for body in [
            r#"{"html_url":"x","assets":[]}"#,
            r#"{"tag_name":"v1.0.0","assets":[]}"#,
            r#"{"tag_name":"v1.0.0","html_url":"x"}"#,
            r#"{"tag_name":"v1.0.0","html_url":"x","assets":[{"name":"a","size":1}]}"#,
            r#"{"tag_name":1,"html_url":"x","assets":[]}"#,
            r#"{"message":"Not Found"}"#,
        ] {
            assert!(
                matches!(parse_one(body.as_bytes()), Err(FeedError::Malformed(_))),
                "{body}"
            );
        }
    }

    #[test]
    fn a_truncated_answer_is_malformed() {
        let cut = &NORMAL.as_bytes()[..NORMAL.len() / 2];
        assert!(matches!(parse_one(cut), Err(FeedError::Malformed(_))));
        assert!(matches!(parse_one(b""), Err(FeedError::Malformed(_))));
    }

    #[test]
    fn a_huge_answer_is_refused_unread() {
        let mut body = NORMAL.as_bytes().to_vec();
        body.resize(usize::try_from(MAX_FEED_BYTES).unwrap() + 1, b' ');
        assert_eq!(parse_one(&body), Err(FeedError::TooBig));
        // At the limit it is read.
        body.truncate(usize::try_from(MAX_FEED_BYTES).unwrap());
        assert!(parse_one(&body).is_ok());
    }

    #[test]
    fn too_many_files_are_refused() {
        let asset = r#"{"name":"a","size":1,"browser_download_url":"https://github.com/a"}"#;
        let list = vec![asset; MAX_ASSETS + 1].join(",");
        let body = format!(r#"{{"tag_name":"v1.0.0","html_url":"x","assets":[{list}]}}"#);
        assert_eq!(parse_one(body.as_bytes()), Err(FeedError::TooBig));
    }

    #[test]
    fn a_junk_tag_and_a_draft_are_refused() {
        let body = r#"{"tag_name":"nightly","html_url":"x","assets":[]}"#;
        assert!(matches!(
            parse_one(body.as_bytes()),
            Err(FeedError::BadTag(_))
        ));
        let body = r#"{"tag_name":"v1.0.0","html_url":"x","draft":true,"assets":[]}"#;
        assert_eq!(parse_one(body.as_bytes()), Err(FeedError::Draft));
    }

    #[test]
    fn a_tag_with_a_suffix_is_a_pre_release_without_the_mark_too() {
        let body = r#"{"tag_name":"v1.0.0-rc.1","html_url":"x","prerelease":false,"assets":[]}"#;
        assert!(parse_one(body.as_bytes()).expect("read").prerelease);
        let body = r#"{"tag_name":"v1.0.0","html_url":"x","prerelease":true,"assets":[]}"#;
        assert!(parse_one(body.as_bytes()).expect("read").prerelease);
    }

    #[test]
    fn the_newest_of_a_list_wins_by_version() {
        let body = r#"[
            {"tag_name":"v0.7.0","html_url":"a","assets":[]},
            {"tag_name":"v0.8.0-rc.1","html_url":"b","prerelease":true,"assets":[]},
            {"tag_name":"v0.9.0","html_url":"c","draft":true,"assets":[]},
            {"tag_name":"junk","html_url":"d","assets":[]},
            {"broken":true}
        ]"#;
        let r = parse_newest(body.as_bytes()).expect("read").expect("one");
        assert_eq!(r.tag, "v0.8.0-rc.1");
        assert!(r.prerelease);
        assert_eq!(parse_newest(b"[]"), Ok(None));
    }
}
