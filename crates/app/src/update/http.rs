//! HTTPS requests: the release feed, downloads and the pictures of the map.
//!
//! Redirects are followed here, one at a time, and every target is checked against the
//! [`Policy`] first: a download link of the release host redirects to its download host, which
//! is allowed; anything else (another host, plain HTTP) is refused. Each request sends only a
//! generic `User-Agent` and an `Accept` header: no cookies, no ids, no settings.

use std::io::{Read, Write};
use std::time::Duration;

use fennecpace_update::url::Policy;

use crate::ext::SystemTimeExt as _;

/// Most redirects followed for one request.
const MAX_HOPS: usize = 5;

/// Connect timeout of every request.
const CONNECT: Duration = Duration::from_secs(15);

/// Whole-request limit of a feed request.
const FEED_LIMIT: Duration = Duration::from_secs(30);

/// Whole-request limit of a download.
const DOWNLOAD_LIMIT: Duration = Duration::from_secs(30 * 60);

/// Why a request failed.
#[derive(Debug)]
pub enum HttpError {
    /// The URL or a redirect target is not allowed.
    Refused(fennecpace_update::url::Refused),
    /// The server answered with this status (after redirects).
    Status {
        /// The status code.
        code: u16,
        /// `Retry-After` in seconds, or the time to the rate limit's reset, if given.
        retry_after: Option<Duration>,
        /// The rate limit is used up (`x-ratelimit-remaining: 0`).
        rate_limited: bool,
    },
    /// More than [`MAX_HOPS`] redirects, or one without a target.
    Redirects,
    /// More bytes than allowed.
    TooBig,
    /// The body broke off (or timed out) while it was read.
    Cut(String),
    /// Network, TLS, timeout, or the file could not be written.
    Io(String),
}

impl std::fmt::Display for HttpError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Refused(why) => write!(f, "refused: {why}"),
            Self::Status { code, .. } => write!(f, "the server answered {code}"),
            Self::Redirects => write!(f, "too many redirects"),
            Self::TooBig => write!(f, "the answer is too big"),
            Self::Cut(why) => write!(f, "the download broke off: {why}"),
            Self::Io(why) => write!(f, "{why}"),
        }
    }
}

impl std::error::Error for HttpError {}

/// A client for these requests. Its connections are kept for the next request, also by its
/// clones.
#[derive(Debug, Clone)]
pub struct Client {
    policy: Policy,
    agent: ureq::Agent,
}

/// What [`Client::get`] does with the body.
enum Sink<'a> {
    Bytes(&'a mut Vec<u8>),
    File(&'a mut dyn Write, &'a mut dyn FnMut(u64)),
}

impl Client {
    /// A client that keeps to `policy` and names itself with `user_agent`.
    #[must_use]
    pub fn new(policy: Policy, user_agent: String) -> Self {
        Self {
            policy,
            agent: config(user_agent).into(),
        }
    }

    /// The policy in force.
    #[must_use]
    pub const fn policy(&self) -> &Policy {
        &self.policy
    }

    /// The body of `url` as bytes, at most `max` of them.
    ///
    /// # Errors
    ///
    /// See [`HttpError`].
    pub fn fetch(&self, url: &str, accept: &str, max: u64) -> Result<Vec<u8>, HttpError> {
        let mut bytes = Vec::new();
        self.get(url, accept, max, FEED_LIMIT, Sink::Bytes(&mut bytes))?;
        Ok(bytes)
    }

    /// Writes the body of `url` to `out`, at most `max` bytes, reporting the bytes so far.
    /// Returns the number written.
    ///
    /// # Errors
    ///
    /// See [`HttpError`].
    pub fn download(
        &self,
        url: &str,
        max: u64,
        out: &mut dyn Write,
        progress: &mut dyn FnMut(u64),
    ) -> Result<u64, HttpError> {
        self.get(
            url,
            "application/octet-stream",
            max,
            DOWNLOAD_LIMIT,
            Sink::File(out, progress),
        )
    }

    fn get(
        &self,
        url: &str,
        accept: &str,
        max: u64,
        limit: Duration,
        sink: Sink<'_>,
    ) -> Result<u64, HttpError> {
        let mut current = url.to_owned();
        for _ in 0..=MAX_HOPS {
            self.policy.check(&current).map_err(HttpError::Refused)?;
            let mut response = self
                .agent
                .get(&current)
                .header("Accept", accept)
                .config()
                .timeout_global(Some(limit))
                .build()
                .call()
                .map_err(|e| HttpError::Io(e.to_string()))?;
            let status = response.status().as_u16();
            if (300..400).contains(&status) {
                let target = response
                    .headers()
                    .get("location")
                    .and_then(|v| v.to_str().ok())
                    .ok_or(HttpError::Redirects)?;
                current = resolve(&current, target).ok_or(HttpError::Redirects)?;
                continue;
            }
            if status != 200 {
                let header = |name: &str| {
                    response
                        .headers()
                        .get(name)
                        .and_then(|v| v.to_str().ok())
                        .and_then(|v| v.trim().parse::<u64>().ok())
                };
                let retry_after = header("retry-after").map(Duration::from_secs).or_else(|| {
                    let reset = header("x-ratelimit-reset")?;
                    let now = std::time::SystemTime::now().unix_secs()?;
                    Some(Duration::from_secs(reset.saturating_sub(now)))
                });
                return Err(HttpError::Status {
                    code: status,
                    retry_after,
                    rate_limited: status == 429 || header("x-ratelimit-remaining") == Some(0),
                });
            }
            if response
                .body()
                .content_length()
                .is_some_and(|length| length > max)
            {
                return Err(HttpError::TooBig);
            }
            let reader = response.body_mut().with_config().limit(max).reader();
            return match sink {
                Sink::Bytes(bytes) => {
                    let mut reader = reader;
                    reader.read_to_end(bytes).map_err(too_big_or_io)?;
                    Ok(u64::try_from(bytes.len()).unwrap_or(u64::MAX))
                }
                Sink::File(out, progress) => copy(reader, out, progress),
            };
        }
        Err(HttpError::Redirects)
    }
}

/// What every HTTPS client of the app has in common: no redirects by itself, certificates
/// checked as browsers do.
// rustls marks its ring provider deprecated (no post-quantum key exchange). It needs no C
// build system, unlike the default provider, and plain TLS 1.3 / 1.2 is enough here.
#[allow(
    deprecated,
    reason = "ring keeps the Windows and Android builds free of cmake and NASM"
)]
pub(crate) fn config(user_agent: String) -> ureq::config::Config {
    ureq::Agent::config_builder()
        .max_redirects(0)
        .http_status_as_error(false)
        .https_only(false)
        .timeout_connect(Some(CONNECT))
        .user_agent(user_agent)
        .tls_config(
            ureq::tls::TlsConfig::builder()
                .provider(ureq::tls::TlsProvider::Rustls)
                .root_certs(ureq::tls::RootCerts::WebPki)
                .unversioned_rustls_crypto_provider(std::sync::Arc::new(
                    rustls::crypto::ring::default_provider(),
                ))
                .build(),
        )
        .build()
}

fn too_big_or_io(error: std::io::Error) -> HttpError {
    if error
        .get_ref()
        .and_then(|e| e.downcast_ref::<ureq::Error>())
        .is_some_and(|e| matches!(e, ureq::Error::BodyExceedsLimit(_)))
    {
        HttpError::TooBig
    } else {
        HttpError::Cut(error.to_string())
    }
}

fn copy(
    mut reader: impl Read,
    out: &mut dyn Write,
    progress: &mut dyn FnMut(u64),
) -> Result<u64, HttpError> {
    let mut buffer = vec![0u8; 64 * 1024];
    let mut total: u64 = 0;
    loop {
        let n = reader.read(&mut buffer).map_err(too_big_or_io)?;
        if n == 0 {
            break;
        }
        out.write_all(&buffer[..n])
            .map_err(|e| HttpError::Io(e.to_string()))?;
        total = total.saturating_add(u64::try_from(n).unwrap_or(u64::MAX));
        progress(total);
    }
    out.flush().map_err(|e| HttpError::Io(e.to_string()))?;
    Ok(total)
}

/// A redirect's `Location` against the URL it came from: absolute, scheme-relative (`//host`)
/// or a path on the same host.
fn resolve(base: &str, location: &str) -> Option<String> {
    // Only at the start: a path may carry another address in its query.
    if location.starts_with("https://") || location.starts_with("http://") {
        return Some(location.to_owned());
    }
    let (scheme, rest) = base.split_once("://")?;
    if let Some(rest) = location.strip_prefix("//") {
        return Some(format!("{scheme}://{rest}"));
    }
    if location.starts_with('/') {
        let authority = rest.split(['/', '?', '#']).next()?;
        return Some(format!("{scheme}://{authority}{location}"));
    }
    None
}

#[cfg(test)]
mod tests {
    use super::resolve;

    #[test]
    fn redirect_targets_are_resolved() {
        let base = "https://github.com/o/r/releases/download/v1/a.zip";
        assert_eq!(
            resolve(base, "https://objects.githubusercontent.com/x").as_deref(),
            Some("https://objects.githubusercontent.com/x")
        );
        assert_eq!(
            resolve(base, "//example.com/x").as_deref(),
            Some("https://example.com/x")
        );
        assert_eq!(
            resolve(base, "/other").as_deref(),
            Some("https://github.com/other")
        );
        assert_eq!(
            resolve(base, "/login?back=https://github.com/x").as_deref(),
            Some("https://github.com/login?back=https://github.com/x")
        );
        assert_eq!(resolve(base, "relative"), None);
        assert_eq!(resolve(base, "ftp://github.com/x"), None);
    }
}
