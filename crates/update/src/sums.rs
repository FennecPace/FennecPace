//! `SHA256SUMS` of a release and the decision whether a downloaded file is trusted.
//!
//! The file is what `sha256sum -- *` writes: one line per file, 64 hex digits, two spaces (or
//! a space and `*`, binary mode), the file name. Upper and lower case hex are both read; a
//! line ending in CR LF too. A line that is not of this form is skipped; a name that appears
//! twice with different sums makes the whole file untrusted.
//!
//! The sums alone protect against a broken or cut download, not against a taken-over
//! repository: whoever can publish a release can publish a matching `SHA256SUMS`. So
//! [`trusted`] takes only sums whose signature was checked with a key built into the app
//! ([`crate::signature`]).

use sha2::{Digest, Sha256};

use crate::signature::Signed;

/// A SHA-256 digest.
pub type Sum = [u8; 32];

/// Why a downloaded file is not trusted. Whatever the reason, nothing is changed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Untrusted {
    /// `SHA256SUMS` has no line for this file.
    NotListed,
    /// The file's sum differs from the listed one.
    Mismatch,
    /// `SHA256SUMS` lists this file twice, with different sums.
    Ambiguous,
    /// Fewer or more bytes than the release says.
    WrongSize,
}

impl std::fmt::Display for Untrusted {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::NotListed => "the file is not listed in SHA256SUMS",
            Self::Mismatch => "the file's SHA-256 does not match SHA256SUMS",
            Self::Ambiguous => "SHA256SUMS lists the file twice",
            Self::WrongSize => "the file has not the size the release states",
        })
    }
}

impl std::error::Error for Untrusted {}

fn hex_digit(c: u8) -> Option<u8> {
    match c {
        b'0'..=b'9' => Some(c - b'0'),
        b'a'..=b'f' => Some(c - b'a' + 10),
        b'A'..=b'F' => Some(c - b'A' + 10),
        _ => None,
    }
}

fn parse_hex(text: &str) -> Option<Sum> {
    let bytes = text.as_bytes();
    if bytes.len() != 64 {
        return None;
    }
    let mut sum = [0u8; 32];
    for (i, pair) in bytes.as_chunks::<2>().0.iter().enumerate() {
        sum[i] = hex_digit(pair[0])? << 4 | hex_digit(pair[1])?;
    }
    Some(sum)
}

/// One line: its sum and file name, or `None` if it is not a sum line.
fn parse_line(line: &str) -> Option<(Sum, &str)> {
    let line = line.strip_suffix('\r').unwrap_or(line);
    let (hex, rest) = line.split_at_checked(64)?;
    let sum = parse_hex(hex)?;
    let name = rest
        .strip_prefix("  ")
        .or_else(|| rest.strip_prefix(" *"))?;
    (!name.is_empty()).then_some((sum, name))
}

/// The listed sum of `name` (exact match).
///
/// # Errors
///
/// [`Untrusted::NotListed`], or [`Untrusted::Ambiguous`] if two lines disagree.
pub fn listed(sums: &str, name: &str) -> Result<Sum, Untrusted> {
    let mut found: Option<Sum> = None;
    for (sum, listed) in sums.lines().filter_map(parse_line) {
        if listed == name {
            match found {
                Some(other) if other != sum => return Err(Untrusted::Ambiguous),
                _ => found = Some(sum),
            }
        }
    }
    found.ok_or(Untrusted::NotListed)
}

/// The SHA-256 of bytes fed in pieces.
#[derive(Debug, Clone, Default)]
pub struct Hasher(Sha256);

impl Hasher {
    /// A new, empty hash.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Feeds more bytes.
    pub fn update(&mut self, bytes: &[u8]) {
        self.0.update(bytes);
    }

    /// The digest.
    #[must_use]
    pub fn finish(self) -> Sum {
        self.0.finalize().into()
    }
}

/// The SHA-256 of `bytes`.
#[must_use]
pub fn of(bytes: &[u8]) -> Sum {
    let mut h = Hasher::new();
    h.update(bytes);
    h.finish()
}

/// Whether the downloaded file `name` of `size` bytes with digest `sum` may be used: it is
/// listed in the signed `sums` with that digest, and has the size the release states
/// (`expected_size`).
///
/// The one place that decides "this file is trusted". Its `sums` exist only after their
/// signature was checked ([`crate::signature::verified`]).
///
/// # Errors
///
/// See [`Untrusted`].
pub fn trusted(
    sums: &Signed<'_>,
    name: &str,
    sum: &Sum,
    size: u64,
    expected_size: u64,
) -> Result<(), Untrusted> {
    if size != expected_size {
        return Err(Untrusted::WrongSize);
    }
    if listed(sums.text(), name)? == *sum {
        Ok(())
    } else {
        Err(Untrusted::Mismatch)
    }
}

/// Lower-case hex of a digest.
#[must_use]
pub fn hex(sum: &Sum) -> String {
    use std::fmt::Write as _;
    sum.iter().fold(String::with_capacity(64), |mut s, b| {
        let _ = write!(s, "{b:02x}");
        s
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const NAME: &str = "fennecpace-0.7.2-linux-x86_64.tar.gz";

    fn sums_for(content: &[u8]) -> String {
        format!(
            "{}  other.zip\n{}  {NAME}\n",
            hex(&of(b"other")),
            hex(&of(content))
        )
    }

    #[test]
    fn a_matching_file_is_trusted() {
        let sums = sums_for(b"payload");
        assert_eq!(
            trusted(&Signed::unchecked(&sums), NAME, &of(b"payload"), 7, 7),
            Ok(())
        );
    }

    #[test]
    fn a_different_file_is_not() {
        let sums = sums_for(b"payload");
        assert_eq!(
            trusted(&Signed::unchecked(&sums), NAME, &of(b"payloaX"), 7, 7),
            Err(Untrusted::Mismatch)
        );
    }

    #[test]
    fn a_file_not_listed_is_not() {
        let sums = sums_for(b"payload");
        assert_eq!(
            trusted(
                &Signed::unchecked(&sums),
                "fennecpace-0.7.2-x86_64.AppImage",
                &of(b"payload"),
                7,
                7
            ),
            Err(Untrusted::NotListed)
        );
        // Exact names only: no prefix, no other case.
        assert_eq!(listed(&sums, "fennecpace"), Err(Untrusted::NotListed));
        assert_eq!(
            listed(&sums, &NAME.to_uppercase()),
            Err(Untrusted::NotListed)
        );
    }

    #[test]
    fn a_cut_download_is_not() {
        let sums = sums_for(b"payload");
        assert_eq!(
            trusted(&Signed::unchecked(&sums), NAME, &of(b"payl"), 4, 7),
            Err(Untrusted::WrongSize)
        );
    }

    #[test]
    fn malformed_lines_are_skipped() {
        let good = hex(&of(b"x"));
        let sums = format!(
            "garbage\n{}  {NAME}\n{good} {NAME}\n{good}\n{}  {NAME}\n\n{good}  {NAME}\n",
            &good[..63],
            "g".repeat(64)
        );
        assert_eq!(listed(&sums, NAME), Ok(of(b"x")));
        assert_eq!(listed("not a sums file", NAME), Err(Untrusted::NotListed));
        assert_eq!(listed("", NAME), Err(Untrusted::NotListed));
    }

    #[test]
    fn upper_and_lower_case_hex_are_read() {
        let lower = hex(&of(b"x"));
        let upper = lower.to_uppercase();
        assert_eq!(listed(&format!("{upper}  {NAME}\n"), NAME), Ok(of(b"x")));
        assert_eq!(listed(&format!("{lower}  {NAME}\n"), NAME), Ok(of(b"x")));
    }

    #[test]
    fn crlf_lines_and_binary_mode_are_read() {
        let h = hex(&of(b"x"));
        assert_eq!(listed(&format!("{h}  {NAME}\r\n"), NAME), Ok(of(b"x")));
        assert_eq!(listed(&format!("{h} *{NAME}\r\n"), NAME), Ok(of(b"x")));
    }

    #[test]
    fn two_different_sums_for_one_name_are_untrusted() {
        let sums = format!("{}  {NAME}\n{}  {NAME}\n", hex(&of(b"a")), hex(&of(b"b")));
        assert_eq!(listed(&sums, NAME), Err(Untrusted::Ambiguous));
        // The same line twice is fine.
        let same = format!("{}  {NAME}\n{}  {NAME}\n", hex(&of(b"a")), hex(&of(b"a")));
        assert_eq!(listed(&same, NAME), Ok(of(b"a")));
    }

    #[test]
    fn the_hash_is_sha256() {
        assert_eq!(
            hex(&of(b"abc")),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }
}
