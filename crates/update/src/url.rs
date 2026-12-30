//! Which URLs the updater may fetch or open.
//!
//! Production: HTTPS only, to the feed's host (`api.github.com`), the release pages and
//! download links (`github.com`) and the host a download link redirects to (a subdomain of
//! `githubusercontent.com`). Anything else, plain HTTP included, is refused, also as the
//! target of a redirect.
//!
//! Tests set [`crate::ENV_URL`] to a local server: `http://127.0.0.1:<port>` is then allowed
//! too, and only on that address. An `https://` override adds its own host.

/// The parts of a URL the policy looks at.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Parts<'a> {
    /// `https` or `http`, lower case as written.
    pub scheme: &'a str,
    /// The host, lower-cased.
    pub host: String,
    /// The port, if written.
    pub port: Option<u16>,
    /// Everything from the first `/` after the host (`/` if none).
    pub path: &'a str,
}

/// Splits an absolute `http(s)` URL. `None` for anything else, user info (`user@host`) and
/// hosts with other characters than letters, digits, `.` and `-` included: programs disagree
/// on where a host with a `\` in it ends, so the host checked here might not be the one opened.
#[must_use]
pub fn parts(url: &str) -> Option<Parts<'_>> {
    let (scheme, rest) = url.split_once("://")?;
    if scheme != "https" && scheme != "http" {
        return None;
    }
    let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let (authority, path) = rest.split_at(end);
    if authority.is_empty() || authority.contains('@') || url.chars().any(char::is_whitespace) {
        return None;
    }
    let (host, port) = match authority.rsplit_once(':') {
        Some((host, port)) => (host, Some(port.parse::<u16>().ok()?)),
        None => (authority, None),
    };
    let allowed = |b: u8| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-');
    if host.is_empty() || !host.bytes().all(allowed) {
        return None;
    }
    Some(Parts {
        scheme,
        host: host.to_ascii_lowercase(),
        port,
        path: if path.is_empty() { "/" } else { path },
    })
}

/// Whether a browser would shorten `path`: a segment `.` or `..`, also spelt with `%2e`, or
/// with a `\`, which it takes for a slash.
fn has_dot_segment(path: &str) -> bool {
    let path = path.split(['?', '#']).next().unwrap_or_default();
    path.split(['/', '\\']).any(|segment| {
        let plain = segment.to_ascii_lowercase().replace("%2e", ".");
        plain == "." || plain == ".."
    })
}

/// Why a URL is refused.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Refused {
    /// Not an absolute `http(s)` URL.
    NotAUrl,
    /// Plain HTTP.
    NotHttps,
    /// A host outside the allowed ones.
    Host(String),
}

impl std::fmt::Display for Refused {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NotAUrl => write!(f, "not a web address"),
            Self::NotHttps => write!(f, "not an encrypted (HTTPS) address"),
            Self::Host(host) => write!(f, "{host} is not a release host"),
        }
    }
}

impl std::error::Error for Refused {}

/// Where the feed is and which hosts may be reached.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Policy {
    base: String,
    /// The local test server (`127.0.0.1`) may be reached over plain HTTP.
    loopback: bool,
    /// An extra HTTPS host (an `https://` override).
    extra: Option<String>,
    /// Which hosts are listed.
    hosts: Hosts,
}

/// The services the app fetches from, each with its own hosts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Hosts {
    /// The release feed and its downloads.
    Releases,
    /// The voice downloads ([`Policy::for_voices`]).
    Voices,
    /// The pictures of the map ([`Policy::maps`]).
    Maps,
}

impl Default for Policy {
    fn default() -> Self {
        Self {
            base: crate::API_BASE.to_owned(),
            loopback: false,
            extra: None,
            hosts: Hosts::Releases,
        }
    }
}

impl Policy {
    /// The production feed, or the override in `value` (the value of [`crate::ENV_URL`]) if it
    /// is `https://<host>[...]` or `http://127.0.0.1:<port>`. Any other value is ignored.
    #[must_use]
    pub fn from_env(value: Option<&str>) -> Self {
        let Some(value) = value.map(|v| v.trim_end_matches('/')) else {
            return Self::default();
        };
        match parts(value) {
            Some(p) if p.scheme == "https" => Self {
                base: value.to_owned(),
                loopback: false,
                extra: Some(p.host),
                hosts: Hosts::Releases,
            },
            Some(p) if p.scheme == "http" && p.host == "127.0.0.1" && p.port.is_some() => Self {
                base: value.to_owned(),
                loopback: true,
                extra: None,
                hosts: Hosts::Releases,
            },
            _ => Self::default(),
        }
    }

    /// The feed's newest release (pre-releases and drafts left out).
    #[must_use]
    pub fn latest_url(&self) -> String {
        format!("{}/repos/{}/releases/latest", self.base, crate::REPOSITORY)
    }

    /// The feed's list of releases, pre-releases included.
    #[must_use]
    pub fn list_url(&self) -> String {
        format!(
            "{}/repos/{}/releases?per_page=30",
            self.base,
            crate::REPOSITORY
        )
    }

    /// The same policy for the voice downloads of the voice cues: the voice host
    /// (`huggingface.co`) and its download hosts (`*.huggingface.co`, `*.hf.co`) instead of the
    /// release hosts. The test server of an override stays allowed.
    #[must_use]
    pub fn for_voices(mut self) -> Self {
        self.hosts = Hosts::Voices;
        self
    }

    /// The policy of the voice downloads, without an override.
    #[must_use]
    pub fn voices() -> Self {
        Self::default().for_voices()
    }

    /// The policy of the map's pictures: `tile.openstreetmap.org` alone.
    #[must_use]
    pub fn maps() -> Self {
        Self {
            hosts: Hosts::Maps,
            ..Self::default()
        }
    }

    fn host_allowed(&self, host: &str) -> bool {
        let listed = match self.hosts {
            Hosts::Voices => {
                host == "huggingface.co"
                    || host.ends_with(".huggingface.co")
                    || host.ends_with(".hf.co")
            }
            Hosts::Maps => host == "tile.openstreetmap.org",
            Hosts::Releases => {
                host == "api.github.com"
                    || host == "github.com"
                    || host.ends_with(".githubusercontent.com")
            }
        };
        listed || self.extra.as_deref() == Some(host) || (self.loopback && host == "127.0.0.1")
    }

    /// Whether `url` may be fetched (also as a redirect's target).
    ///
    /// # Errors
    ///
    /// See [`Refused`].
    pub fn check(&self, url: &str) -> Result<(), Refused> {
        let p = parts(url).ok_or(Refused::NotAUrl)?;
        if p.scheme != "https" && !(self.loopback && p.host == "127.0.0.1") {
            return Err(Refused::NotHttps);
        }
        if !self.host_allowed(&p.host) {
            return Err(Refused::Host(p.host));
        }
        Ok(())
    }

    /// Whether `url` is a release page that may be opened in the browser: an allowed URL on
    /// `github.com` whose path is inside the repository and stays there (no `..`, which a
    /// browser follows out of it). Any page of the local test server is.
    #[must_use]
    pub fn page_ok(&self, url: &str) -> bool {
        self.check(url).is_ok()
            && parts(url).is_some_and(|p| {
                let repository = format!("/{}/", crate::REPOSITORY.to_ascii_lowercase());
                (p.host == "github.com"
                    && p.path.to_ascii_lowercase().starts_with(&repository)
                    && !has_dot_segment(p.path))
                    || (self.loopback && p.host == "127.0.0.1")
            })
    }

    /// Whether `url` is the download link of asset `name`: allowed, and its path ends in
    /// `/<name>`.
    #[must_use]
    pub fn asset_ok(&self, url: &str, name: &str) -> bool {
        self.check(url).is_ok()
            && parts(url).is_some_and(|p| {
                let path = p.path.split(['?', '#']).next().unwrap_or_default();
                path.strip_suffix(name).is_some_and(|s| s.ends_with('/'))
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn voice_downloads_reach_only_the_voice_hosts_over_https() {
        let p = Policy::voices();
        assert!(
            p.check("https://huggingface.co/rhasspy/piper-voices/resolve/x/a.onnx")
                .is_ok()
        );
        assert!(
            p.check("https://us.aws.cdn.hf.co/xet-bridge-us/abc")
                .is_ok()
        );
        assert!(p.check("https://cdn-lfs.huggingface.co/x").is_ok());
        assert_eq!(p.check("http://huggingface.co/x"), Err(Refused::NotHttps));
        assert!(p.check("https://github.com/x").is_err());
        assert!(p.check("https://evilhf.co/x").is_err());
        assert!(p.check("https://huggingface.co.evil.com/x").is_err());
        // The release policy does not reach the voice hosts.
        assert!(Policy::default().check("https://huggingface.co/x").is_err());
        // The local test server stays allowed for tests.
        let local = Policy::from_env(Some("http://127.0.0.1:8080")).for_voices();
        assert!(local.check("http://127.0.0.1:8080/a.onnx").is_ok());
        assert!(local.check("https://github.com/x").is_err());
    }

    #[test]
    fn map_pictures_come_from_one_host_over_https() {
        let p = Policy::maps();
        assert!(p.check("https://tile.openstreetmap.org/1/0/0.png").is_ok());
        assert!(p.check("http://tile.openstreetmap.org/1/0/0.png").is_err());
        assert!(p.check("https://openstreetmap.org/x").is_err());
        assert!(p.check("https://github.com/x").is_err());
    }

    #[test]
    fn urls_are_split() {
        let p = parts("https://API.github.com:443/repos/x?a=1").unwrap_or_else(|| unreachable!());
        assert_eq!(p.scheme, "https");
        assert_eq!(p.host, "api.github.com");
        assert_eq!(p.port, Some(443));
        assert_eq!(p.path, "/repos/x?a=1");
        assert_eq!(parts("https://github.com").map(|p| p.path), Some("/"));
        for bad in [
            "github.com/x",
            "ftp://github.com/x",
            "https://",
            "https://user@github.com/x",
            "https://github.com:port/x",
            "https://github.com/a b",
            "https://:443/x",
            "https://example.com\\.githubusercontent.com/x",
            "https://example.com\\.githubusercontent.com:443/x",
            "https://github.com\\example.com/x",
            "https://git_hub.com/x",
            "https://github.com%2eexample.com/x",
            "https://gith\u{fc}b.com/x",
            "https://[::1]/x",
            "https://[::1]:443/x",
        ] {
            assert_eq!(parts(bad), None, "{bad}");
        }
    }

    #[test]
    fn production_allows_the_release_hosts_over_https() {
        let p = Policy::default();
        for ok in [
            "https://api.github.com/repos/FennecPace/FennecPace/releases/latest",
            "https://github.com/FennecPace/FennecPace/releases/download/v1.0.0/x.zip",
            "https://release-assets.githubusercontent.com/github-production-release-asset/1/2?sig=x",
            "https://objects.githubusercontent.com/x",
        ] {
            assert_eq!(p.check(ok), Ok(()), "{ok}");
        }
    }

    #[test]
    fn plain_http_is_refused() {
        let p = Policy::default();
        assert_eq!(
            p.check("http://github.com/FennecPace/FennecPace"),
            Err(Refused::NotHttps)
        );
        assert_eq!(p.check("http://127.0.0.1:8080/x"), Err(Refused::NotHttps));
    }

    #[test]
    fn foreign_hosts_are_refused() {
        let p = Policy::default();
        // A browser takes the backslash for a slash and would open example.com.
        assert_eq!(
            p.check("https://example.com\\.githubusercontent.com/x"),
            Err(Refused::NotAUrl)
        );
        for bad in [
            "https://example.com/x",
            "https://github.com.example.com/x",
            "https://evilgithubusercontent.com/x",
            "https://githubusercontent.com.evil/x",
        ] {
            assert!(matches!(p.check(bad), Err(Refused::Host(_))), "{bad}");
        }
    }

    #[test]
    fn the_test_override_allows_only_loopback_http() {
        let p = Policy::from_env(Some("http://127.0.0.1:4567/"));
        assert_eq!(
            p.latest_url(),
            "http://127.0.0.1:4567/repos/FennecPace/FennecPace/releases/latest"
        );
        assert_eq!(p.check("http://127.0.0.1:9999/x"), Ok(()));
        assert_eq!(p.check("http://localhost:9999/x"), Err(Refused::NotHttps));
        assert_eq!(p.check("http://example.com/x"), Err(Refused::NotHttps));
        // Other overrides are ignored.
        for ignored in [
            "http://example.com:80",
            "http://127.0.0.1",
            "file:///etc",
            "junk",
        ] {
            assert_eq!(
                Policy::from_env(Some(ignored)),
                Policy::default(),
                "{ignored}"
            );
        }
        let https = Policy::from_env(Some("https://mirror.example.org/api"));
        assert_eq!(https.check("https://mirror.example.org/x"), Ok(()));
        assert!(https.check("http://mirror.example.org/x").is_err());
    }

    #[test]
    fn pages_must_be_inside_the_repository() {
        let p = Policy::default();
        assert!(p.page_ok("https://github.com/FennecPace/FennecPace/releases/tag/v0.7.2"));
        assert!(!p.page_ok("https://github.com/someone/else/releases/tag/v0.7.2"));
        assert!(!p.page_ok("https://example.com/FennecPace/FennecPace/"));
        for out in ["..", "%2E%2e", ".%2e", "x\\..\\.."] {
            let url = format!("https://github.com/FennecPace/FennecPace/{out}/../someone/else");
            assert!(!p.page_ok(&url), "{url}");
            let url = format!("https://github.com/FennecPace/FennecPace/{out}");
            assert!(!p.page_ok(&url), "{url}");
        }
        assert!(
            p.page_ok("https://github.com/FennecPace/FennecPace/compare/v0.7.1...v0.7.2?a=/../")
        );
        // A release host, but not the one with the pages.
        for host in ["api.github.com", "objects.githubusercontent.com"] {
            let url = format!("https://{host}/FennecPace/FennecPace/releases/tag/v0.7.2");
            assert_eq!(p.check(&url), Ok(()), "{url}");
            assert!(!p.page_ok(&url), "{url}");
        }
        assert!(!p.page_ok("https://example.com\\.githubusercontent.com/FennecPace/FennecPace/x"));
        // The local test server may serve any page, other hosts get no further with it.
        let local = Policy::from_env(Some("http://127.0.0.1:4567"));
        assert!(local.page_ok("http://127.0.0.1:4567/page"));
        assert!(!local.page_ok("https://github.com/someone/else/"));
    }

    #[test]
    fn asset_links_must_end_in_their_name() {
        let p = Policy::default();
        let url = "https://github.com/FennecPace/FennecPace/releases/download/v1.0.0/a.zip";
        assert!(p.asset_ok(url, "a.zip"));
        assert!(!p.asset_ok(url, "b.zip"));
        assert!(!p.asset_ok("https://github.com/x/aa.zip", "a.zip"));
        assert!(!p.asset_ok("https://example.com/a.zip", "a.zip"));
    }
}
