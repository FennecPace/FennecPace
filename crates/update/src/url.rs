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

/// Splits an absolute `http(s)` URL. `None` for anything else, user info (`user@host`)
/// included.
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
        Some((host, port)) if !host.contains(']') || host.ends_with(']') => {
            (host, Some(port.parse::<u16>().ok()?))
        }
        _ => (authority, None),
    };
    if host.is_empty() {
        return None;
    }
    Some(Parts {
        scheme,
        host: host.to_ascii_lowercase(),
        port,
        path: if path.is_empty() { "/" } else { path },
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
}

impl Default for Policy {
    fn default() -> Self {
        Self {
            base: crate::API_BASE.to_owned(),
            loopback: false,
            extra: None,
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
            },
            Some(p) if p.scheme == "http" && p.host == "127.0.0.1" && p.port.is_some() => Self {
                base: value.to_owned(),
                loopback: true,
                extra: None,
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

    fn host_allowed(&self, host: &str) -> bool {
        host == "api.github.com"
            || host == "github.com"
            || host.ends_with(".githubusercontent.com")
            || self.extra.as_deref() == Some(host)
            || (self.loopback && host == "127.0.0.1")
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

    /// Whether `url` is a release page that may be opened in the browser: an allowed URL whose
    /// path is inside the repository.
    #[must_use]
    pub fn page_ok(&self, url: &str) -> bool {
        self.check(url).is_ok()
            && parts(url).is_some_and(|p| {
                p.path
                    .to_ascii_lowercase()
                    .starts_with(&format!("/{}/", crate::REPOSITORY.to_ascii_lowercase()))
                    || self.loopback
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
        ] {
            assert_eq!(parts(bad), None, "{bad}");
        }
    }

    #[test]
    fn production_allows_the_release_hosts_over_https() {
        let p = Policy::default();
        for ok in [
            "https://api.github.com/repos/Dardrai/FennecPace/releases/latest",
            "https://github.com/Dardrai/FennecPace/releases/download/v1.0.0/x.zip",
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
            p.check("http://github.com/Dardrai/FennecPace"),
            Err(Refused::NotHttps)
        );
        assert_eq!(p.check("http://127.0.0.1:8080/x"), Err(Refused::NotHttps));
    }

    #[test]
    fn foreign_hosts_are_refused() {
        let p = Policy::default();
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
            "http://127.0.0.1:4567/repos/Dardrai/FennecPace/releases/latest"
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
        assert!(p.page_ok("https://github.com/Dardrai/FennecPace/releases/tag/v0.7.2"));
        assert!(!p.page_ok("https://github.com/someone/else/releases/tag/v0.7.2"));
        assert!(!p.page_ok("https://example.com/Dardrai/FennecPace/"));
    }

    #[test]
    fn asset_links_must_end_in_their_name() {
        let p = Policy::default();
        let url = "https://github.com/Dardrai/FennecPace/releases/download/v1.0.0/a.zip";
        assert!(p.asset_ok(url, "a.zip"));
        assert!(!p.asset_ok(url, "b.zip"));
        assert!(!p.asset_ok("https://github.com/x/aa.zip", "a.zip"));
        assert!(!p.asset_ok("https://example.com/a.zip", "a.zip"));
    }
}
