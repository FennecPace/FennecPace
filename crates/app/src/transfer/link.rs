//! The link in one QR code: one part of a set of codes.
//!
//! ```text
//! fennecpace://data?11A2B3C4D23<payload>
//! ```
//!
//! After [`PREFIX`] (lower case: the phone's system matches the scheme case-sensitively)
//! come, at fixed places:
//!
//! - 1 character, the version of the link: `1`;
//! - 8 characters, the set: the CRC-32 of the whole set's bytes in upper-case hex (so it is
//!   also the checksum the receiver checks once every part is there);
//! - 1 digit `p` and 1 digit `n`: this is part `p` of `n`, 1 ≤ `p` ≤ `n` ≤ [`MAX_CODES`];
//! - the payload: this part's bytes (1 to [`BYTES_PER_CODE`]) in [`ALPHABET`], 42 characters
//!   of the QR code's alphanumeric set that stand in a URI as they are (digits, upper-case
//!   letters and `$ * - . / :`; not the space, `%` or `+`, which some layers turn into
//!   something else). Every 2 bytes, read as a number `x` high byte first, become 3
//!   characters `x mod 42`, `x / 42 mod 42`, `x / 1764`; a last single byte becomes 2.
//!
//! Everything after the prefix is in the QR code's alphanumeric set, so the code holds it in
//! an alphanumeric segment at 5.5 bits a character ([`super::qr`]): 8.25 bits a byte, where
//! base64 in a byte segment would take 10.67.
//!
//! A link is input from anywhere (a printed code, a web page, another app), so [`Part::parse`]
//! accepts exactly this shape and nothing else, at most [`MAX_LINK_BYTES`]. Letters are read
//! in either case (a camera app may hand over the text in lower case); one byte string has
//! one spelling otherwise. A link of FennecPace 0.2.0 (`fennecpace://receive?…`, the network
//! transfer) is recognised and refused with its own reason ([`LinkError::Old`]); it connects
//! nowhere.

use std::fmt;

use super::{BYTES_PER_CODE, MAX_CODES};

/// What every link starts with.
pub const PREFIX: &str = "fennecpace://data?";

/// What a link of FennecPace 0.2.0 started with: the network transfer, gone since.
pub const OLD_PREFIX: &str = "fennecpace://receive";

/// The scheme, as registered with the phone's system.
pub const SCHEME: &str = "fennecpace";

/// The only version of the link.
pub const VERSION: char = '1';

/// Characters between the prefix and the payload: version, set, part, count.
const HEAD: usize = 11;

/// Longest text read as a link. A full part is the prefix, 11 characters and 2475 of payload:
/// 2504 bytes.
pub const MAX_LINK_BYTES: usize = 3072;

/// The payload's characters, in the order of their values 0 to 41.
pub const ALPHABET: &[u8; 42] = b"0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZ$*-./:";

/// A link as text: what the QR code shows and what a scan hands over. It carries the user's
/// data, so it prints as its length only and can sit in views, intents and logs of them.
#[derive(Clone, PartialEq, Eq, Default)]
pub struct LinkText(String);

impl LinkText {
    /// Wraps text that is, or claims to be, a link.
    #[must_use]
    pub fn new(text: impl Into<String>) -> Self {
        Self(text.into())
    }

    /// The text: for the QR code and the parser only.
    #[must_use]
    pub fn expose(&self) -> &str {
        &self.0
    }

    /// Whether there is no text.
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// Bytes of the text.
    #[must_use]
    pub const fn len(&self) -> usize {
        self.0.len()
    }
}

impl fmt::Debug for LinkText {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "LinkText({} bytes)", self.0.len())
    }
}

/// One part of a set. Prints without its bytes.
#[derive(Clone, PartialEq, Eq)]
pub struct Part {
    /// The set: the CRC-32 of all its bytes.
    pub set: u32,
    /// Which part, from 1.
    pub index: u8,
    /// Parts in the set.
    pub count: u8,
    /// This part's bytes.
    pub bytes: Vec<u8>,
}

impl fmt::Debug for Part {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "Part(set {:08x}, {} of {}, {} bytes)",
            self.set,
            self.index,
            self.count,
            self.bytes.len()
        )
    }
}

/// Why a text is not a usable link.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LinkError {
    /// No text.
    Empty,
    /// More than [`MAX_LINK_BYTES`].
    TooLong,
    /// Not a `fennecpace://data?` link.
    NotALink,
    /// A link of the network transfer of FennecPace 0.2.0.
    Old,
    /// Too short, a character outside the alphabet, a set, part or count out of shape, or a
    /// payload that is no spelling of 1 to [`BYTES_PER_CODE`] bytes.
    Malformed,
    /// A version this app does not know.
    Version,
}

impl fmt::Display for LinkError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Empty => "There is no link.",
            Self::TooLong | Self::NotALink | Self::Malformed => {
                "This is not a code of FennecPace's Send to another device, or it was not read \
                 whole. Scan it again."
            }
            Self::Old => {
                "This code comes from an older FennecPace. Install the current version on both \
                 devices, then make the codes again."
            }
            Self::Version => {
                "These codes come from a newer FennecPace. Update the app on this device first."
            }
        })
    }
}

impl std::error::Error for LinkError {}

/// Whether `text` starts with `prefix`, ASCII letters in either case.
fn starts_with_any_case(text: &str, prefix: &str) -> bool {
    text.as_bytes()
        .get(..prefix.len())
        .is_some_and(|head| head.eq_ignore_ascii_case(prefix.as_bytes()))
}

impl Part {
    /// The link as text, for the QR code.
    #[must_use]
    pub fn to_text(&self) -> LinkText {
        LinkText(format!(
            "{PREFIX}{VERSION}{:08X}{}{}{}",
            self.set,
            self.index,
            self.count,
            encode(&self.bytes)
        ))
    }

    /// Reads a link.
    ///
    /// # Errors
    ///
    /// The text is not exactly a link of the shape above.
    pub fn parse(text: &str) -> Result<Self, LinkError> {
        if text.is_empty() {
            return Err(LinkError::Empty);
        }
        if text.len() > MAX_LINK_BYTES {
            return Err(LinkError::TooLong);
        }
        if starts_with_any_case(text, OLD_PREFIX) {
            return Err(LinkError::Old);
        }
        if !starts_with_any_case(text, PREFIX) {
            return Err(LinkError::NotALink);
        }
        // Upper case from here on; anything outside the alphabet is no link of ours.
        let body: Vec<u8> = text.as_bytes()[PREFIX.len()..]
            .iter()
            .map(u8::to_ascii_uppercase)
            .collect();
        if !body.iter().all(|b| ALPHABET.contains(b)) {
            return Err(LinkError::Malformed);
        }
        let (Some(&version), Some(set), Some(&[index, count]), Some(payload)) = (
            body.first(),
            body.get(1..9),
            body.get(9..HEAD),
            body.get(HEAD..),
        ) else {
            return Err(LinkError::Malformed);
        };
        if char::from(version) != VERSION {
            return Err(LinkError::Version);
        }
        if !set.iter().all(u8::is_ascii_hexdigit) {
            return Err(LinkError::Malformed);
        }
        let set = std::str::from_utf8(set)
            .ok()
            .and_then(|hex| u32::from_str_radix(hex, 16).ok())
            .ok_or(LinkError::Malformed)?;
        let digit = |b: u8| b.is_ascii_digit().then(|| b - b'0');
        let (Some(index), Some(count)) = (digit(index), digit(count)) else {
            return Err(LinkError::Malformed);
        };
        if index == 0 || index > count || usize::from(count) > MAX_CODES {
            return Err(LinkError::Malformed);
        }
        // Checked before decoding: at least one byte, at most a part's worth of characters.
        if payload.is_empty() || payload.len() > encoded_len(BYTES_PER_CODE) {
            return Err(LinkError::Malformed);
        }
        let bytes = decode(payload).ok_or(LinkError::Malformed)?;
        Ok(Self {
            set,
            index,
            count,
            bytes,
        })
    }
}

/// Characters of `bytes` bytes in [`ALPHABET`].
#[must_use]
pub const fn encoded_len(bytes: usize) -> usize {
    bytes / 2 * 3 + bytes % 2 * 2
}

/// The bytes in [`ALPHABET`]: 3 characters for every 2 bytes, 2 for a last single one.
#[must_use]
pub fn encode(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(encoded_len(bytes.len()));
    let mut push = |value: usize| out.push(char::from(ALPHABET[value % 42]));
    for pair in bytes.chunks(2) {
        if let [high, low] = pair {
            let x = usize::from(*high) << 8 | usize::from(*low);
            push(x);
            push(x / 42);
            push(x / (42 * 42));
        } else {
            let x = usize::from(pair[0]);
            push(x);
            push(x / 42);
        }
    }
    out
}

/// The bytes of upper-case text in [`ALPHABET`]; `None` for a character outside it, a length
/// no bytes give, or a group whose value is no byte pair (or byte): one spelling per byte
/// string.
#[must_use]
pub fn decode(text: &[u8]) -> Option<Vec<u8>> {
    if text.len() % 3 == 1 {
        return None;
    }
    let value = |c: &u8| ALPHABET.iter().position(|a| a == c);
    let mut out = Vec::with_capacity(text.len() / 3 * 2 + 1);
    for group in text.chunks(3) {
        let mut x = 0_usize;
        for c in group.iter().rev() {
            x = x * 42 + value(c)?;
        }
        if group.len() == 3 {
            let pair = u16::try_from(x).ok()?;
            out.extend_from_slice(&pair.to_be_bytes());
        } else {
            out.push(u8::try_from(x).ok()?);
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn part(index: u8, count: u8, bytes: &[u8]) -> Part {
        Part {
            set: 0x1a2b_3c4d,
            index,
            count,
            bytes: bytes.to_vec(),
        }
    }

    #[test]
    fn a_part_round_trips_through_its_text() {
        let made = part(2, 3, &[0x00, 0x01, 0xff, 0xff, 0x2a]);
        let text = made.to_text();
        // 0x0001 = 1: "100"; 0xffff = 65535 = 15 + 42 * 6 + 1764 * 37: "F6*"; 0x2a = 42: "01".
        assert_eq!(text.expose(), "fennecpace://data?11A2B3C4D23100F6*01");
        assert_eq!(Part::parse(text.expose()), Ok(made));
    }

    #[test]
    fn the_whole_link_is_read_as_a_camera_hands_it_over_in_either_case() {
        let made = part(1, 2, b"hello, codes");
        let text = made.to_text().expose().to_owned();
        assert_eq!(Part::parse(&text.to_lowercase()), Ok(made.clone()));
        assert_eq!(Part::parse(&text.to_uppercase()), Ok(made.clone()));
        let mixed: String = text
            .chars()
            .enumerate()
            .map(|(i, c)| {
                if i % 2 == 0 {
                    c.to_ascii_lowercase()
                } else {
                    c
                }
            })
            .collect();
        assert_eq!(Part::parse(&mixed), Ok(made));
    }

    #[test]
    fn everything_after_the_prefix_is_in_the_qr_alphanumeric_set() {
        const QR_ALPHANUMERIC: &[u8] = b"0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZ $%*+-./:";
        let all: Vec<u8> = (0..=255).collect();
        let text = part(8, 8, &all).to_text();
        let body = &text.expose()[PREFIX.len()..];
        assert!(body.bytes().all(|b| QR_ALPHANUMERIC.contains(&b)), "{body}");
        assert!(!body.contains([' ', '%', '+']));
        assert!(ALPHABET.iter().all(|b| QR_ALPHANUMERIC.contains(b)));
    }

    #[test]
    fn every_byte_value_and_length_survives_the_alphabet() {
        let all: Vec<u8> = (0..=255).chain((0..=255).rev()).collect();
        for len in 0..=all.len() {
            let bytes = &all[..len];
            let text = encode(bytes);
            assert_eq!(text.len(), encoded_len(len));
            assert_eq!(decode(text.as_bytes()).as_deref(), Some(bytes), "{len}");
        }
        for x in [0_u16, 1, 41, 42, 1763, 1764, 65534, 65535] {
            let bytes = x.to_be_bytes();
            assert_eq!(decode(encode(&bytes).as_bytes()), Some(bytes.to_vec()));
        }
    }

    #[test]
    fn a_group_of_no_byte_value_or_length_is_refused() {
        // One character alone is no byte; ":::" is 74087 > 65535; "::" is 1763 > 255.
        for text in [
            "0", "0000", ":::", "::", "a0", " 0", "+0", "%0", "00=", "\u{e9}0",
        ] {
            assert_eq!(decode(text.as_bytes()), None, "{text}");
        }
        assert_eq!(decode(b"00"), Some(vec![0]));
        assert_eq!(decode(b"000"), Some(vec![0, 0]));
        assert_eq!(decode(b""), Some(vec![]));
    }

    #[test]
    fn the_largest_part_fits_the_link_bound() {
        let full = part(8, 8, &vec![0xff; BYTES_PER_CODE]);
        let text = full.to_text();
        assert!(text.len() <= MAX_LINK_BYTES, "{}", text.len());
        assert_eq!(Part::parse(text.expose()), Ok(full));
    }

    #[test]
    fn data_over_a_part_or_none_is_refused() {
        let over = part(1, 1, &vec![0; BYTES_PER_CODE + 1]);
        assert_eq!(
            Part::parse(over.to_text().expose()),
            Err(LinkError::Malformed)
        );
        assert_eq!(
            Part::parse("fennecpace://data?11A2B3C4D11"),
            Err(LinkError::Malformed)
        );
    }

    #[test]
    fn nothing_and_too_much_are_refused() {
        assert_eq!(Part::parse(""), Err(LinkError::Empty));
        let long = format!("{PREFIX}{}", "0".repeat(MAX_LINK_BYTES));
        assert_eq!(Part::parse(&long), Err(LinkError::TooLong));
    }

    #[test]
    fn a_link_of_the_old_network_transfer_says_so() {
        let old = "fennecpace://receive?v=1&a=192.168.1.20:47231&k=\
                   AAECAwQFBgcICQoLDA0ODxAREhMUFRYXGBkaGxwdHh8";
        assert_eq!(Part::parse(old), Err(LinkError::Old));
        assert_eq!(Part::parse("fennecpace://receive"), Err(LinkError::Old));
        assert_eq!(Part::parse("FENNECPACE://RECEIVE?V=1"), Err(LinkError::Old));
        assert!(LinkError::Old.to_string().contains("older FennecPace"));
    }

    #[test]
    fn another_scheme_or_host_is_no_link() {
        for text in [
            "http://example.com/",
            "https://data?11A2B3C4D11AA",
            "fennecpace://send?11A2B3C4D11AA",
            "fennecpace:data?11A2B3C4D11AA",
            "fennecpace://data",
            " fennecpace://data?11A2B3C4D11AA",
            "intent://data?1#Intent;scheme=fennecpace;end",
        ] {
            assert_eq!(Part::parse(text), Err(LinkError::NotALink), "{text}");
        }
    }

    #[test]
    fn a_truncated_link_is_refused_or_reads_as_fewer_bytes() {
        let made = part(1, 2, &[7; 300]);
        let text = made.to_text();
        let text = text.expose();
        for end in 0..text.len() {
            let cut = &text[..end];
            match Part::parse(cut) {
                Err(_) => {}
                // Cut inside the payload at a group boundary: fewer bytes, which the set's
                // checksum then refuses (see the tests of `collect`).
                Ok(read) => {
                    assert!(end > PREFIX.len() + HEAD, "{cut}");
                    assert!(read.bytes.len() < made.bytes.len(), "{cut}");
                }
            }
        }
    }

    #[test]
    fn a_head_out_of_shape_is_refused() {
        let with = |head: &str| format!("{PREFIX}{head}100");
        for head in [
            "11A2B3C4G12",
            "11A2B3C4",
            "11A2B3C4D02",
            "11A2B3C4D32",
            "11A2B3C4D19",
            "11A2B3C4DA2",
            "11A2B3C4D1.",
            "1-1A2B3C4D1",
            "11A2B3C4D12&",
            "11A2B3C4D12 ",
        ] {
            let text = with(head);
            assert_eq!(Part::parse(&text), Err(LinkError::Malformed), "{text}");
        }
        assert!(Part::parse(&with("10000000018")).is_ok());
        assert!(Part::parse(&with("1FFFFFFFF11")).is_ok());
        assert!(Part::parse(&with("1ffffffff11")).is_ok());
        for text in [
            format!("{PREFIX}11A2B3C4D12100\n"),
            format!("{PREFIX}11A2B3C4D12100#x"),
            format!("{PREFIX}11A2B3C4D12100%20"),
            format!("{PREFIX}11A2B3C4D12100+"),
        ] {
            assert_eq!(Part::parse(&text), Err(LinkError::Malformed), "{text}");
        }
    }

    #[test]
    fn a_newer_version_says_so() {
        for v in ["2", "A", "Z"] {
            let text = format!("{PREFIX}{v}1A2B3C4D11100");
            assert_eq!(Part::parse(&text), Err(LinkError::Version), "{text}");
        }
    }

    #[test]
    fn nothing_prints_the_data() {
        let made = part(1, 1, b"secret workout name");
        let printed = format!("{made:?} {:?}", made.to_text());
        assert!(
            !printed.contains(&encode(b"secret workout name")),
            "{printed}"
        );
        assert!(printed.contains("1 of 1"), "{printed}");
    }
}
