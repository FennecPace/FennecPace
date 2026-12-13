//! The link in the QR code: where the offering device listens, and the secret.
//!
//! ```text
//! fennecpace://receive?v=1&a=192.168.1.20:47231&k=<43 characters, base64url of 32 bytes>
//! ```
//!
//! A link is input from anywhere (a printed code, a web page, another app), so [`Link::parse`]
//! accepts exactly this shape and nothing else: the three parameters once each in any order,
//! no others, no escapes, no spaces, at most [`MAX_LINK_BYTES`]. The address must be written as
//! a number (IPv4, or IPv6 in brackets) and pass [`allowed`]; a host name does not parse.

use std::fmt;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};

/// What every link starts with.
pub const PREFIX: &str = "fennecpace://receive?";

/// The scheme, as registered with the phone's system.
pub const SCHEME: &str = "fennecpace";

/// The only version of the link and of the protocol behind it.
pub const VERSION: &str = "1";

/// Longest link read. An IPv6 link is about 120 bytes.
pub const MAX_LINK_BYTES: usize = 160;

/// Bytes of the secret.
pub const SECRET_LEN: usize = 32;

/// Characters of the secret in the link: base64url without padding.
const SECRET_CHARS: usize = 43;

/// Lowest port a link may name: no well-known service of another device.
pub const MIN_PORT: u16 = 1024;

/// The secret of one offer. Prints without its bytes.
#[derive(Clone, PartialEq, Eq)]
pub struct Secret([u8; SECRET_LEN]);

impl Secret {
    /// A secret of these bytes: random ones (see `send`).
    #[must_use]
    pub const fn from_bytes(bytes: [u8; SECRET_LEN]) -> Self {
        Self(bytes)
    }

    /// The bytes, for the key derivation only.
    #[must_use]
    pub(super) const fn bytes(&self) -> &[u8; SECRET_LEN] {
        &self.0
    }
}

impl fmt::Debug for Secret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Secret(..)")
    }
}

/// A link as text, with the secret in it: what the QR code shows and what a scan hands over.
/// Prints without its content, so it can sit in views, intents and logs of them.
#[derive(Clone, PartialEq, Eq, Default)]
pub struct LinkText(String);

impl LinkText {
    /// Wraps text that is, or claims to be, a link.
    #[must_use]
    pub fn new(text: impl Into<String>) -> Self {
        Self(text.into())
    }

    /// The text with the secret: for the QR code and the parser only.
    #[must_use]
    pub fn expose(&self) -> &str {
        &self.0
    }

    /// Whether there is no text.
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

impl fmt::Debug for LinkText {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "LinkText({} bytes)", self.0.len())
    }
}

/// A checked link. Prints its address, never its secret.
#[derive(Clone, PartialEq, Eq)]
pub struct Link {
    addr: SocketAddr,
    secret: Secret,
}

impl fmt::Debug for Link {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Link")
            .field("addr", &self.addr)
            .finish_non_exhaustive()
    }
}

/// Why a text is not a usable link.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LinkError {
    /// No text.
    Empty,
    /// More than [`MAX_LINK_BYTES`].
    TooLong,
    /// Not a `fennecpace://receive?` link.
    NotALink,
    /// A parameter is missing, doubled, unknown or misspelt.
    Malformed,
    /// A version this app does not know.
    Version,
    /// The address is not a number, or its port is below [`MIN_PORT`].
    Address,
    /// The address is not on a local network (see [`allowed`]).
    NotLocal,
}

impl fmt::Display for LinkError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Empty => "There is no link.",
            Self::TooLong | Self::NotALink | Self::Malformed | Self::Address => {
                "This is not a FennecPace transfer link."
            }
            Self::Version => {
                "This link comes from a newer FennecPace. Update the app on this device first."
            }
            Self::NotLocal => {
                "This link does not point to a device on your local network. Nothing was fetched."
            }
        })
    }
}

impl std::error::Error for LinkError {}

/// Whether the receiving side may connect to `ip`: private (RFC 1918), link-local
/// (169.254.0.0/16, fe80::/10), unique local (fc00::/7) and loopback addresses only. Every
/// public address is refused, and so is an IPv4 address wrapped in IPv6.
#[must_use]
pub const fn allowed(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => allowed_v4(v4),
        IpAddr::V6(v6) => allowed_v6(v6),
    }
}

const fn allowed_v4(ip: Ipv4Addr) -> bool {
    ip.is_private() || ip.is_loopback() || ip.is_link_local()
}

const fn allowed_v6(ip: Ipv6Addr) -> bool {
    let first = ip.segments()[0];
    ip.is_loopback() || first & 0xfe00 == 0xfc00 || first & 0xffc0 == 0xfe80
}

impl Link {
    /// A link to `addr` with `secret`; `None` if `addr` is not one a receiver would accept.
    #[must_use]
    pub fn new(addr: SocketAddr, secret: Secret) -> Option<Self> {
        (allowed(addr.ip()) && addr.port() >= MIN_PORT).then_some(Self { addr, secret })
    }

    /// A link to any address, to show that the fetching side checks it again.
    #[cfg(test)]
    pub(super) const fn unchecked(addr: SocketAddr, secret: Secret) -> Self {
        Self { addr, secret }
    }

    /// Where the offering device listens.
    #[must_use]
    pub const fn addr(&self) -> SocketAddr {
        self.addr
    }

    /// The offering device's address without the port, as shown to the user.
    #[must_use]
    pub fn host(&self) -> String {
        self.addr.ip().to_string()
    }

    /// The offer's secret.
    #[must_use]
    pub const fn secret(&self) -> &Secret {
        &self.secret
    }

    /// The link as text, for the QR code.
    #[must_use]
    pub fn to_text(&self) -> LinkText {
        LinkText(format!(
            "{PREFIX}v={VERSION}&a={}&k={}",
            self.addr,
            encode(&self.secret.0)
        ))
    }

    /// Reads a link.
    ///
    /// # Errors
    ///
    /// The text is not exactly a link of the shape above, or its address is not local.
    pub fn parse(text: &str) -> Result<Self, LinkError> {
        if text.is_empty() {
            return Err(LinkError::Empty);
        }
        if text.len() > MAX_LINK_BYTES {
            return Err(LinkError::TooLong);
        }
        let query = text.strip_prefix(PREFIX).ok_or(LinkError::NotALink)?;
        // Printable ASCII only: no spaces, no control characters, nothing to normalise.
        if !query.bytes().all(|b| b.is_ascii_graphic()) {
            return Err(LinkError::Malformed);
        }
        let (mut version, mut addr, mut key) = (None, None, None);
        for pair in query.split('&') {
            let (name, value) = pair.split_once('=').ok_or(LinkError::Malformed)?;
            let slot = match name {
                "v" => &mut version,
                "a" => &mut addr,
                "k" => &mut key,
                _ => return Err(LinkError::Malformed),
            };
            if slot.replace(value).is_some() {
                return Err(LinkError::Malformed);
            }
        }
        let (Some(version), Some(addr), Some(key)) = (version, addr, key) else {
            return Err(LinkError::Malformed);
        };
        if version != VERSION {
            // A number is a version of ours, anything else is no link.
            return Err(
                if !version.is_empty() && version.bytes().all(|b| b.is_ascii_digit()) {
                    LinkError::Version
                } else {
                    LinkError::Malformed
                },
            );
        }
        let secret = decode(key).ok_or(LinkError::Malformed)?;
        // Digits, dots, colons and brackets: the characters of a numeric address. A scope
        // ("%eth0") or a name never reaches the parser.
        if !addr
            .bytes()
            .all(|b| b.is_ascii_hexdigit() || matches!(b, b'.' | b':' | b'[' | b']'))
        {
            return Err(LinkError::Address);
        }
        let addr: SocketAddr = addr.parse().map_err(|_| LinkError::Address)?;
        if addr.port() < MIN_PORT {
            return Err(LinkError::Address);
        }
        if !allowed(addr.ip()) {
            return Err(LinkError::NotLocal);
        }
        Ok(Self {
            addr,
            secret: Secret(secret),
        })
    }
}

const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";

/// Base64url without padding (RFC 4648, section 5) of the secret.
fn encode(bytes: &[u8; SECRET_LEN]) -> String {
    let mut out = String::with_capacity(SECRET_CHARS);
    for chunk in bytes.chunks(3) {
        let mut group = [0_u8; 3];
        group[..chunk.len()].copy_from_slice(chunk);
        let n = u32::from(group[0]) << 16 | u32::from(group[1]) << 8 | u32::from(group[2]);
        // One character more than bytes in the chunk.
        for i in 0..=chunk.len() {
            let six = (n >> (18 - 6 * i)) & 0x3f;
            out.push(char::from(ALPHABET[six as usize]));
        }
    }
    out
}

/// The secret from its 43 characters; `None` for any other length, a character outside the
/// alphabet, or a last character with bits that belong to no byte (one spelling per secret).
fn decode(text: &str) -> Option<[u8; SECRET_LEN]> {
    let text = text.as_bytes();
    if text.len() != SECRET_CHARS {
        return None;
    }
    let mut out = [0_u8; SECRET_LEN];
    let mut at = 0;
    for chunk in text.chunks(4) {
        let mut n = 0_u32;
        for (i, &c) in chunk.iter().enumerate() {
            let six = ALPHABET.iter().position(|&a| a == c)?;
            n |= u32::try_from(six).ok()? << (18 - 6 * i);
        }
        let bytes = n.to_be_bytes();
        // Four characters give three bytes; the last three give two.
        let count = chunk.len() - 1;
        if count < 3 && bytes[1 + count..].iter().any(|&b| b != 0) {
            return None;
        }
        out.get_mut(at..at + count)?
            .copy_from_slice(&bytes[1..=count]);
        at += count;
    }
    (at == SECRET_LEN).then_some(out)
}

#[cfg(test)]
mod tests {
    #![expect(
        clippy::expect_used,
        reason = "test code: a failed expectation is a failed test"
    )]

    use super::*;

    const KEY: &str = "AAECAwQFBgcICQoLDA0ODxAREhMUFRYXGBkaGxwdHh8";

    fn bytes() -> [u8; SECRET_LEN] {
        std::array::from_fn(|i| u8::try_from(i).expect("below 32"))
    }

    fn link(addr: &str) -> String {
        format!("fennecpace://receive?v=1&a={addr}&k={KEY}")
    }

    #[test]
    fn a_link_round_trips_through_its_text() {
        let made = Link::new(
            "192.168.1.20:47231".parse().expect("address"),
            Secret::from_bytes(bytes()),
        )
        .expect("a local address");
        let text = made.to_text();
        assert_eq!(text.expose(), link("192.168.1.20:47231"));
        assert_eq!(Link::parse(text.expose()), Ok(made.clone()));
        assert_eq!(made.host(), "192.168.1.20");
        assert_eq!(made.secret().bytes(), &bytes());
    }

    #[test]
    fn the_parameters_may_come_in_any_order() {
        let text = format!("fennecpace://receive?k={KEY}&a=10.0.0.7:5000&v=1");
        let parsed = Link::parse(&text).expect("a link");
        assert_eq!(parsed.addr(), "10.0.0.7:5000".parse().expect("address"));
    }

    #[test]
    fn every_secret_byte_value_survives_the_alphabet() {
        for start in [0_u8, 64, 128, 192, 224] {
            let secret: [u8; SECRET_LEN] =
                std::array::from_fn(|i| start.wrapping_add(u8::try_from(i).expect("below 32")));
            assert_eq!(decode(&encode(&secret)), Some(secret));
        }
        assert_eq!(
            decode(&encode(&[0xff; SECRET_LEN])),
            Some([0xff; SECRET_LEN])
        );
    }

    #[test]
    fn nothing_and_too_much_are_refused() {
        assert_eq!(Link::parse(""), Err(LinkError::Empty));
        let long = format!(
            "{}{}",
            link("192.168.1.20:47231"),
            "&".repeat(MAX_LINK_BYTES)
        );
        assert_eq!(Link::parse(&long), Err(LinkError::TooLong));
        // Exactly at the limit the length is not the reason.
        let at_limit = format!("{PREFIX}{}", "x".repeat(MAX_LINK_BYTES - PREFIX.len()));
        assert_eq!(at_limit.len(), MAX_LINK_BYTES);
        assert_eq!(Link::parse(&at_limit), Err(LinkError::Malformed));
        let one_more = format!("{at_limit}x");
        assert_eq!(Link::parse(&one_more), Err(LinkError::TooLong));
    }

    #[test]
    fn another_scheme_host_or_case_is_no_link() {
        for text in [
            "http://192.168.1.20:47231/",
            "https://receive?v=1",
            "fennecpace://send?v=1&a=192.168.1.20:47231&k=x",
            "fennecpace:receive?v=1",
            "FENNECPACE://receive?v=1",
            "fennecpace://receive",
            " fennecpace://receive?v=1",
            "intent://receive?v=1#Intent;scheme=fennecpace;end",
        ] {
            assert_eq!(Link::parse(text), Err(LinkError::NotALink), "{text}");
        }
    }

    #[test]
    fn missing_doubled_and_extra_parameters_are_refused() {
        let good = link("192.168.1.20:47231");
        for text in [
            format!("fennecpace://receive?a=192.168.1.20:47231&k={KEY}"),
            format!("fennecpace://receive?v=1&k={KEY}"),
            "fennecpace://receive?v=1&a=192.168.1.20:47231".to_owned(),
            "fennecpace://receive?".to_owned(),
            format!("{good}&a=10.0.0.1:5000"),
            format!("{good}&v=1"),
            format!("{good}&x=1"),
            format!("{good}&"),
            format!("{good}#x"),
            format!("{good} "),
            format!("{good}\n"),
            format!("{good}%20"),
            "fennecpace://receive?v&a&k".to_owned(),
            format!("fennecpace://receive?v=one&a=192.168.1.20:47231&k={KEY}"),
            format!("fennecpace://receive?v=&a=192.168.1.20:47231&k={KEY}"),
        ] {
            assert_eq!(Link::parse(&text), Err(LinkError::Malformed), "{text}");
        }
    }

    #[test]
    fn a_newer_version_says_so() {
        let text = format!("fennecpace://receive?v=2&a=192.168.1.20:47231&k={KEY}");
        assert_eq!(Link::parse(&text), Err(LinkError::Version));
    }

    #[test]
    fn a_secret_of_another_length_or_alphabet_is_refused() {
        let with = |key: &str| format!("fennecpace://receive?v=1&a=192.168.1.20:47231&k={key}");
        for key in [
            "",
            &KEY[1..],
            &format!("{KEY}A"),
            &format!("{}=", &KEY[1..]),
            &KEY.replace('A', "+"),
            &KEY.replace('A', "/"),
            // The last character carries two bits of no byte: one spelling only.
            &format!("{}9", &KEY[..42]),
        ] {
            assert_eq!(Link::parse(&with(key)), Err(LinkError::Malformed), "{key}");
        }
    }

    #[test]
    fn a_host_name_is_refused() {
        for addr in [
            "example.com:47231",
            "localhost:47231",
            "desktop.local:47231",
            "192.168.1.20.example.com:47231",
            "[fe80::1%eth0]:47231",
        ] {
            assert_eq!(Link::parse(&link(addr)), Err(LinkError::Address), "{addr}");
        }
    }

    #[test]
    fn an_address_that_is_no_plain_number_is_refused() {
        for addr in [
            "192.168.1.20",
            "192.168.1.20:",
            "192.168.1.20:0",
            "192.168.1.20:80",
            "192.168.1.20:1023",
            "192.168.1.20:65536",
            "192.168.1:47231",
            "192.168.001.020:47231",
            "0xC0A80114:47231",
            "3232235796:47231",
            "fe80::1:47231",
            "[fe80::1]",
            ":47231",
        ] {
            assert_eq!(Link::parse(&link(addr)), Err(LinkError::Address), "{addr}");
        }
        // The lowest port taken.
        assert!(Link::parse(&link("192.168.1.20:1024")).is_ok());
        assert!(Link::parse(&link("192.168.1.20:65535")).is_ok());
    }

    #[test]
    fn a_public_address_is_refused() {
        for addr in [
            "8.8.8.8:47231",
            "1.1.1.1:47231",
            "172.15.255.255:47231",
            "172.32.0.0:47231",
            "192.169.0.1:47231",
            "11.0.0.1:47231",
            "100.64.0.1:47231",
            "169.253.255.255:47231",
            "0.0.0.0:47231",
            "255.255.255.255:47231",
            "224.0.0.1:47231",
            "[2001:db8::1]:47231",
            "[::]:47231",
            "[fec0::1]:47231",
            "[fe00::1]:47231",
            // A private IPv4 address wrapped in IPv6 is not taken either.
            "[::ffff:192.168.1.20]:47231",
            "[::ffff:c0a8:114]:47231",
        ] {
            assert_eq!(Link::parse(&link(addr)), Err(LinkError::NotLocal), "{addr}");
        }
    }

    #[test]
    fn private_link_local_and_loopback_addresses_are_taken() {
        for addr in [
            "10.0.0.1:47231",
            "10.255.255.255:47231",
            "172.16.0.1:47231",
            "172.31.255.255:47231",
            "192.168.0.1:47231",
            "192.168.255.255:47231",
            "169.254.10.20:47231",
            "127.0.0.1:47231",
            "[::1]:47231",
            "[fe80::1]:47231",
            "[febf::1]:47231",
            "[fc00::1]:47231",
            "[fdff::1]:47231",
        ] {
            assert!(Link::parse(&link(addr)).is_ok(), "{addr}");
        }
    }

    #[test]
    fn a_link_to_a_public_address_cannot_be_made() {
        let secret = Secret::from_bytes(bytes());
        assert!(Link::new("8.8.8.8:47231".parse().expect("address"), secret.clone()).is_none());
        assert!(Link::new("192.168.1.20:80".parse().expect("address"), secret).is_none());
    }

    #[test]
    fn nothing_prints_the_secret() {
        let made = Link::parse(&link("192.168.1.20:47231")).expect("a link");
        let printed = format!("{made:?} {:?} {:?}", made.secret(), made.to_text());
        assert!(!printed.contains(KEY), "{printed}");
        assert!(!printed.contains("k="), "{printed}");
        assert!(printed.contains("192.168.1.20:47231"), "{printed}");
    }
}
