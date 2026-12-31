//! The text in the QR code that adds a device: where the server is, how to recognise it, and a
//! code that signs the device in once.
//!
//! ```text
//! fennecpace://sync?1/<code>/<fingerprint or ->/<address>
//! ```
//!
//! The same form with an invite ([`Purpose::Invite`], `fennecpace://join?...`) is what the
//! server shows for a new account. The address stands last and as it is, so it may hold any
//! character of a web address.

use std::fmt::Write as _;

/// The SHA-256 of a server's certificate, by which the app knows it again. `None` in a link: the
/// certificate is checked the way browsers do (a server behind a name of its own).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Fingerprint(pub [u8; 32]);

impl Fingerprint {
    /// In 64 hex digits.
    #[must_use]
    pub fn to_hex(self) -> String {
        self.0.iter().fold(String::new(), |mut text, byte| {
            let _ = write!(text, "{byte:02x}");
            text
        })
    }

    /// From 64 hex digits, in either case, `:` and spaces between them ignored.
    #[must_use]
    pub fn from_hex(text: &str) -> Option<Self> {
        let digits: Vec<u8> = text
            .chars()
            .filter(|c| !matches!(c, ':' | ' '))
            .map(|c| c.to_digit(16).and_then(|d| u8::try_from(d).ok()))
            .collect::<Option<_>>()?;
        let bytes: Vec<u8> = digits
            .as_chunks::<2>()
            .0
            .iter()
            .map(|[high, low]| high << 4 | low)
            .collect();
        (digits.len() == 64).then_some(())?;
        bytes.try_into().ok().map(Self)
    }
}

/// What the code in a link is for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Purpose {
    /// Signs one more device in to an account.
    Device,
    /// Makes a new account.
    Invite,
}

impl Purpose {
    const fn prefix(self) -> &'static str {
        match self {
            Self::Device => "fennecpace://sync?",
            Self::Invite => "fennecpace://join?",
        }
    }
}

/// A link, read or to be shown.
#[derive(Clone, PartialEq, Eq)]
pub struct Link {
    /// What the code does.
    pub purpose: Purpose,
    /// The code. A secret while it is valid: [`Link`] has no `Debug`.
    pub code: String,
    /// The certificate to expect.
    pub fingerprint: Option<Fingerprint>,
    /// The server, as [`address`] gives it back.
    pub address: String,
}

/// The only version of the link.
const VERSION: &str = "1";

/// Longest text read as a link.
pub const MAX_LINK_BYTES: usize = 512;

impl Link {
    /// The text of the QR code.
    #[must_use]
    pub fn to_text(&self) -> String {
        let print = self
            .fingerprint
            .map_or_else(|| "-".to_owned(), Fingerprint::to_hex);
        format!(
            "{}{VERSION}/{}/{print}/{}",
            self.purpose.prefix(),
            self.code,
            self.address
        )
    }

    /// Reads a link; `None`: not one of this version.
    #[must_use]
    pub fn parse(text: &str) -> Option<Self> {
        if text.len() > MAX_LINK_BYTES {
            return None;
        }
        let (purpose, rest) = [Purpose::Device, Purpose::Invite]
            .into_iter()
            .find_map(|p| Some((p, text.trim().strip_prefix(p.prefix())?)))?;
        let mut parts = rest.splitn(4, '/');
        if parts.next()? != VERSION {
            return None;
        }
        let code = parts.next()?;
        if !(1..=64).contains(&code.len()) || !code.bytes().all(|b| b.is_ascii_alphanumeric()) {
            return None;
        }
        let fingerprint = match parts.next()? {
            "-" => None,
            print => Some(Fingerprint::from_hex(print)?),
        };
        Some(Self {
            purpose,
            code: code.to_owned(),
            fingerprint,
            address: address(parts.next()?)?,
        })
    }
}

/// A typed server address in one form: `https://name[:port][/path]`, without a `/` at the end.
/// `None`: no address, or `http://`, which would send the data readable.
#[must_use]
pub fn address(typed: &str) -> Option<String> {
    let typed = typed.trim();
    let rest = match typed.split_once("://") {
        Some((scheme, rest)) => scheme.eq_ignore_ascii_case("https").then_some(rest)?,
        None => typed,
    }
    .trim_end_matches('/');
    let plain = |c: char| c.is_ascii_graphic() && !matches!(c, '@' | '?' | '#' | '\\' | '"');
    let host = rest.split('/').next().unwrap_or_default();
    (!host.is_empty() && !host.starts_with(':') && rest.chars().all(plain))
        .then(|| format!("https://{rest}"))
}

#[cfg(test)]
mod tests {
    #![expect(clippy::expect_used, reason = "test code")]
    use super::*;

    fn link(fingerprint: Option<Fingerprint>) -> Link {
        Link {
            purpose: Purpose::Device,
            code: "K7QX2M".to_owned(),
            fingerprint,
            address: "https://192.168.1.20:8443/fp".to_owned(),
        }
    }

    #[test]
    fn a_link_reads_back_with_and_without_a_fingerprint() {
        for print in [None, Some(Fingerprint([0xa5; 32]))] {
            let text = link(print).to_text();
            assert!(text.len() < MAX_LINK_BYTES);
            assert!(Link::parse(&text) == Some(link(print)), "{text}");
        }
        let invite = Link {
            purpose: Purpose::Invite,
            ..link(None)
        };
        assert!(Link::parse(&invite.to_text()) == Some(invite));
    }

    #[test]
    fn anything_else_is_no_link() {
        let print = "ab".repeat(32);
        for bad in [
            String::new(),
            "fennecpace://data?1/A/-/https://a".to_owned(),
            "fennecpace://sync?2/A/-/https://a".to_owned(),
            "fennecpace://sync?1//-/https://a".to_owned(),
            "fennecpace://sync?1/A;B/-/https://a".to_owned(),
            "fennecpace://sync?1/A/ab/https://a".to_owned(),
            format!("fennecpace://sync?1/A/{print}"),
            format!("fennecpace://sync?1/A/{print}/http://a"),
            format!("fennecpace://sync?1/A/-/https://{}", "a".repeat(600)),
        ] {
            assert!(Link::parse(&bad).is_none(), "{bad}");
        }
    }

    #[test]
    fn a_typed_address_gets_one_form() {
        for (typed, is) in [
            ("nas.local:8443", Some("https://nas.local:8443")),
            (" HTTPS://nas.local/ ", Some("https://nas.local")),
            ("https://[fd00::1]:8443", Some("https://[fd00::1]:8443")),
            ("http://nas.local", None),
            ("https://user@nas", None),
            ("https://", None),
            (":8443", None),
            ("two words", None),
        ] {
            assert_eq!(address(typed).as_deref(), is, "{typed}");
        }
    }

    #[test]
    fn a_fingerprint_is_64_hex_digits() {
        let print = Fingerprint([0x1f; 32]);
        assert_eq!(Fingerprint::from_hex(&print.to_hex()), Some(print));
        assert_eq!(Fingerprint::from_hex(&["1F"; 32].join(":")), Some(print));
        for bad in [
            String::new(),
            "1f".repeat(31),
            "1f".repeat(33),
            "zz".repeat(32),
        ] {
            assert_eq!(Fingerprint::from_hex(&bad), None);
        }
        assert_eq!(Fingerprint::from_hex(&"1".repeat(65)), None);
        let _ = Fingerprint::from_hex(&"é".repeat(32));
        Link::parse(&link(Some(print)).to_text()).expect("reads");
    }
}
