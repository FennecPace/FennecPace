//! The signature of a release's `SHA256SUMS`, checked with keys built into the app.
//!
//! A release carries `SHA256SUMS.asc`: a detached OpenPGP signature of `SHA256SUMS`, made by
//! the project's signing key when the release is published. [`verified`] is the only way to
//! get a [`Signed`], and [`crate::sums::trusted`] takes nothing else: a file is installed only
//! if its sum is in a list that one of [`RELEASE_KEYS`] signed. A release without a signature,
//! or with one made by any other key, is never installed.
//!
//! Only the one form the release job writes is read, everything else is refused: one version 4
//! signature packet over a binary document, made with an Ed25519 key (OpenPGP's `EdDSA`,
//! algorithm 22) over SHA-256 or SHA-512, ASCII-armoured. The key is known by its bytes, not by
//! its certificate: expiry dates and revocations of the OpenPGP key are not seen here. A key is
//! withdrawn by a release whose app no longer lists it.

use sha2::{Digest, Sha256, Sha512};

/// An Ed25519 public key: the 32 bytes of the point.
pub type PublicKey = [u8; 32];

/// The keys whose signature makes a release's `SHA256SUMS` trusted: the signing subkeys of the
/// project's release key (`packaging/keys/fennecpace-release-key.asc`, primary key
/// `748A B3F5 874E 910B 0AE0 CBB8 E592 434F 81BE 4316`).
///
/// A new subkey is added here at least one release before the release job signs with it, so
/// that installed apps already know it.
pub const RELEASE_KEYS: &[PublicKey] = &[
    // Subkey B9F2 F057 9692 6FFA C4F6 845D 47A0 38FA AA7C AB73, made 2026-12-13.
    [
        0xea, 0x2e, 0x9c, 0x39, 0x44, 0x3a, 0xbe, 0x4c, 0x7d, 0x7b, 0x8c, 0x16, 0x6e, 0xec, 0x3b,
        0xef, 0xab, 0xa3, 0x2c, 0xd3, 0xb7, 0x14, 0xdc, 0xb4, 0xb5, 0x83, 0x43, 0x1d, 0xda, 0xb5,
        0xe2, 0xe5,
    ],
];

/// Name of the signature file of a release.
pub const SIGNATURE_NAME: &str = "SHA256SUMS.asc";

/// Largest signature file that is read (a real one has about 230 bytes).
pub const MAX_SIGNATURE_BYTES: u64 = 4 * 1024;

/// Why `SHA256SUMS` is not trusted. Whatever the reason, nothing is downloaded or changed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BadSignature {
    /// Not an armoured OpenPGP signature, or cut, or with something after it.
    Malformed,
    /// A signature, but not of the one form that is read (version, type, algorithms).
    Unsupported,
    /// Well formed, but made by no key of the app, or over other bytes.
    Wrong,
    /// The signed `SHA256SUMS` is not text.
    NotText,
}

impl std::fmt::Display for BadSignature {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Malformed => "SHA256SUMS.asc is not a signature",
            Self::Unsupported => "SHA256SUMS.asc is a kind of signature that is not accepted",
            Self::Wrong => "SHA256SUMS is not signed by a FennecPace release key",
            Self::NotText => "SHA256SUMS is not text",
        })
    }
}

impl std::error::Error for BadSignature {}

/// The text of a `SHA256SUMS` whose signature was checked. Made only by [`verified`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Signed<'a>(&'a str);

impl<'a> Signed<'a> {
    /// The signed text.
    #[must_use]
    pub fn text(&self) -> &'a str {
        self.0
    }

    /// For the tests of the sums themselves, which are not about the signature.
    #[cfg(test)]
    pub(crate) fn unchecked(text: &'a str) -> Self {
        Self(text)
    }
}

/// `sums` (the bytes of `SHA256SUMS` exactly as downloaded) if `signature` (the text of
/// `SHA256SUMS.asc`) is a signature of them by one of `keys`. The app passes
/// [`RELEASE_KEYS`].
///
/// # Errors
///
/// See [`BadSignature`]. With no keys nothing is trusted.
pub fn verified<'a>(
    sums: &'a [u8],
    signature: &str,
    keys: &[PublicKey],
) -> Result<Signed<'a>, BadSignature> {
    let packet = dearmor(signature)?;
    let parsed = Packet::parse(&packet)?;
    let digest = parsed.digest(sums);
    if digest[..2] != parsed.digest_start {
        return Err(BadSignature::Wrong);
    }
    let signed_by_one = keys.iter().any(|key| {
        ring::signature::UnparsedPublicKey::new(&ring::signature::ED25519, key)
            .verify(&digest, &parsed.signature)
            .is_ok()
    });
    if !signed_by_one {
        return Err(BadSignature::Wrong);
    }
    std::str::from_utf8(sums)
        .map(Signed)
        .map_err(|_| BadSignature::NotText)
}

const ARMOR_BEGIN: &str = "-----BEGIN PGP SIGNATURE-----";
const ARMOR_END: &str = "-----END PGP SIGNATURE-----";

/// The bytes inside an ASCII armour: the begin line, optional `Key: value` lines, an empty
/// line, base64, an optional checksum line (`=` and four characters, not checked: the
/// signature itself covers the bytes), the end line. Only white space may follow.
fn dearmor(text: &str) -> Result<Vec<u8>, BadSignature> {
    let mut lines = text.lines().map(str::trim_end);
    if lines.next() != Some(ARMOR_BEGIN) {
        return Err(BadSignature::Malformed);
    }
    // Headers end at the first empty line.
    loop {
        match lines.next() {
            Some("") => break,
            Some(header) if header.contains(": ") => {}
            _ => return Err(BadSignature::Malformed),
        }
    }
    let mut base64 = String::new();
    let mut ended = false;
    for line in lines.by_ref() {
        if line == ARMOR_END {
            ended = true;
            break;
        }
        // The checksum line; nothing but the end may follow it.
        if line.len() == 5 && line.starts_with('=') {
            if lines.next() != Some(ARMOR_END) {
                return Err(BadSignature::Malformed);
            }
            ended = true;
            break;
        }
        base64.push_str(line);
    }
    if !ended || lines.any(|rest| !rest.is_empty()) {
        return Err(BadSignature::Malformed);
    }
    base64_decode(&base64).ok_or(BadSignature::Malformed)
}

/// Standard base64 with `=` padding, complete groups of four only. `None` for anything else.
fn base64_decode(text: &str) -> Option<Vec<u8>> {
    fn value(c: u8) -> Option<u32> {
        Some(u32::from(match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => return None,
        }))
    }
    let (groups, rest) = text.as_bytes().as_chunks::<4>();
    if !rest.is_empty() {
        return None;
    }
    let mut out = Vec::with_capacity(groups.len() * 3);
    for (i, group) in groups.iter().enumerate() {
        let padding = group.iter().rev().take_while(|&&c| c == b'=').count();
        // Padding only in the last group, one or two characters of it.
        if padding > 2 || (padding > 0 && i + 1 != groups.len()) {
            return None;
        }
        let mut bits = 0u32;
        for &c in &group[..4 - padding] {
            bits = bits << 6 | value(c)?;
        }
        bits <<= 6 * padding;
        // The bits that the padding leaves unused must be zero: one text per byte string.
        if bits & ((1 << (8 * padding)) - 1) != 0 {
            return None;
        }
        out.extend_from_slice(&bits.to_be_bytes()[1..4 - padding]);
    }
    Some(out)
}

/// OpenPGP's numbers (RFC 4880 and RFC 6637's successor for `EdDSA`), only those accepted.
const TAG_SIGNATURE: u8 = 2;
const VERSION_4: u8 = 4;
const TYPE_BINARY_DOCUMENT: u8 = 0x00;
const ALGORITHM_EDDSA: u8 = 22;
const HASH_SHA256: u8 = 8;
const HASH_SHA512: u8 = 10;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Hash {
    Sha256,
    Sha512,
}

/// One version 4 `EdDSA` signature packet.
#[derive(Debug)]
struct Packet<'a> {
    hash: Hash,
    /// From the version byte to the end of the hashed subpackets: hashed after the document.
    hashed: &'a [u8],
    /// The first two bytes of the digest, as the signer wrote them.
    digest_start: [u8; 2],
    /// `R` and `S`, 32 bytes each.
    signature: [u8; 64],
}

/// Reads forward through bytes; every read fails once they run out.
struct Reader<'a>(&'a [u8]);

impl<'a> Reader<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8], BadSignature> {
        let (head, tail) = self.0.split_at_checked(n).ok_or(BadSignature::Malformed)?;
        self.0 = tail;
        Ok(head)
    }

    fn u8(&mut self) -> Result<u8, BadSignature> {
        Ok(self.take(1)?[0])
    }

    fn u16(&mut self) -> Result<usize, BadSignature> {
        let b = self.take(2)?;
        Ok(usize::from(u16::from_be_bytes([b[0], b[1]])))
    }

    fn u32(&mut self) -> Result<usize, BadSignature> {
        let b = self.take(4)?;
        usize::try_from(u32::from_be_bytes([b[0], b[1], b[2], b[3]]))
            .map_err(|_| BadSignature::Malformed)
    }

    /// A multiprecision integer of at most 256 bits, as 32 bytes (leading zeros put back).
    fn scalar(&mut self) -> Result<[u8; 32], BadSignature> {
        let bits = self.u16()?;
        let bytes = self.take(bits.div_ceil(8))?;
        if bytes.len() > 32 {
            return Err(BadSignature::Malformed);
        }
        let mut out = [0u8; 32];
        out[32 - bytes.len()..].copy_from_slice(bytes);
        Ok(out)
    }
}

impl<'a> Packet<'a> {
    /// The one packet in `bytes`; anything before, after or beside it is refused.
    fn parse(bytes: &'a [u8]) -> Result<Self, BadSignature> {
        let mut all = Reader(bytes);
        let header = all.u8()?;
        if header & 0x80 == 0 {
            return Err(BadSignature::Malformed);
        }
        let (tag, length) = if header & 0x40 == 0 {
            // Old format: the tag and the size of the length field in one byte.
            let length = match header & 0x03 {
                0 => usize::from(all.u8()?),
                1 => all.u16()?,
                2 => all.u32()?,
                _ => return Err(BadSignature::Unsupported),
            };
            ((header >> 2) & 0x0f, length)
        } else {
            let first = all.u8()?;
            let length = match first {
                0..=191 => usize::from(first),
                192..=223 => ((usize::from(first) - 192) << 8) + usize::from(all.u8()?) + 192,
                255 => all.u32()?,
                // Partial lengths: for streams, never for a signature.
                _ => return Err(BadSignature::Unsupported),
            };
            (header & 0x3f, length)
        };
        if tag != TAG_SIGNATURE {
            return Err(BadSignature::Unsupported);
        }
        let body = all.take(length)?;
        if !all.0.is_empty() {
            return Err(BadSignature::Malformed);
        }

        let mut r = Reader(body);
        if r.u8()? != VERSION_4 {
            return Err(BadSignature::Unsupported);
        }
        let kind = r.u8()?;
        let algorithm = r.u8()?;
        let hash = r.u8()?;
        if kind != TYPE_BINARY_DOCUMENT || algorithm != ALGORITHM_EDDSA {
            return Err(BadSignature::Unsupported);
        }
        let hash = match hash {
            HASH_SHA256 => Hash::Sha256,
            HASH_SHA512 => Hash::Sha512,
            _ => return Err(BadSignature::Unsupported),
        };
        let hashed_subpackets = r.u16()?;
        r.take(hashed_subpackets)?;
        let hashed = &body[..6 + hashed_subpackets];
        // Not covered by the signature (the issuer's key id): skipped, never used.
        let unhashed_subpackets = r.u16()?;
        r.take(unhashed_subpackets)?;
        let start = r.take(2)?;
        let mut signature = [0u8; 64];
        signature[..32].copy_from_slice(&r.scalar()?);
        signature[32..].copy_from_slice(&r.scalar()?);
        if !r.0.is_empty() {
            return Err(BadSignature::Malformed);
        }
        Ok(Self {
            hash,
            hashed,
            digest_start: [start[0], start[1]],
            signature,
        })
    }

    /// What the key signed: the hash of the document, the packet's hashed part and a trailer
    /// with that part's length.
    fn digest(&self, document: &[u8]) -> Vec<u8> {
        // The length fits: the hashed part is at most 6 + 65535 bytes.
        let length = u32::try_from(self.hashed.len()).unwrap_or(u32::MAX);
        let mut trailer = [VERSION_4, 0xff, 0, 0, 0, 0];
        trailer[2..].copy_from_slice(&length.to_be_bytes());
        match self.hash {
            Hash::Sha256 => {
                let mut h = Sha256::new();
                h.update(document);
                h.update(self.hashed);
                h.update(trailer);
                h.finalize().to_vec()
            }
            Hash::Sha512 => {
                let mut h = Sha512::new();
                h.update(document);
                h.update(self.hashed);
                h.update(trailer);
                h.finalize().to_vec()
            }
        }
    }
}

/// Signing for tests, here and in the app: a key made from a seed, and signatures in the form
/// the release job writes. Never part of a shipped program (cargo feature `test-support`).
#[cfg(any(test, feature = "test-support"))]
#[allow(
    clippy::expect_used,
    reason = "test code: a failed expectation is a failed test"
)]
pub mod testing {
    use super::{
        ALGORITHM_EDDSA, ARMOR_BEGIN, ARMOR_END, HASH_SHA512, PublicKey, TYPE_BINARY_DOCUMENT,
        VERSION_4,
    };
    use ring::signature::{Ed25519KeyPair, KeyPair};
    use sha2::{Digest, Sha512};

    /// A signing key for tests.
    #[derive(Debug)]
    pub struct Signer(Ed25519KeyPair);

    impl Signer {
        /// The key of `seed`: the same seed, the same key.
        ///
        /// # Panics
        ///
        /// Never: every 32 bytes are a seed.
        #[must_use]
        pub fn new(seed: u8) -> Self {
            Self(Ed25519KeyPair::from_seed_unchecked(&[seed; 32]).expect("a seed"))
        }

        /// The public half, for the list of trusted keys.
        ///
        /// # Panics
        ///
        /// Never: an Ed25519 public key has 32 bytes.
        #[must_use]
        pub fn public(&self) -> PublicKey {
            self.0.public_key().as_ref().try_into().expect("32 bytes")
        }

        /// The signature packet of `document`, with `kind` and `hash` written into it (a real
        /// one has [`TYPE_BINARY_DOCUMENT`] and a SHA-512 number; the digest is SHA-512).
        pub(crate) fn packet(&self, document: &[u8], kind: u8, hash: u8) -> Vec<u8> {
            // Hashed subpacket: signature creation time (type 2), a fixed moment.
            let subpackets = [5, 2, 0x6b, 0x1e, 0x60, 0x00];
            let mut body = vec![VERSION_4, kind, ALGORITHM_EDDSA, hash, 0, 6];
            body.extend_from_slice(&subpackets);
            let mut h = Sha512::new();
            h.update(document);
            h.update(&body);
            h.update([VERSION_4, 0xff, 0, 0, 0, 12]);
            let digest = h.finalize();
            let signature = self.0.sign(&digest);
            body.extend_from_slice(&[0, 0]); // no unhashed subpackets
            body.extend_from_slice(&digest[..2]);
            for half in signature.as_ref().chunks(32) {
                // A real writer drops leading zero bits; a full 256 is also read.
                body.extend_from_slice(&[1, 0]);
                body.extend_from_slice(half);
            }
            let mut packet = vec![0x88, u8::try_from(body.len()).expect("short")];
            packet.extend_from_slice(&body);
            packet
        }

        /// `document`'s detached signature, armoured: the text of a `SHA256SUMS.asc`.
        #[must_use]
        pub fn sign(&self, document: &[u8]) -> String {
            armor(&self.packet(document, TYPE_BINARY_DOCUMENT, HASH_SHA512))
        }
    }

    /// `bytes` in an ASCII armour, without the optional checksum line.
    #[must_use]
    pub fn armor(bytes: &[u8]) -> String {
        const ALPHABET: &[u8; 64] =
            b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
        let mut text = format!("{ARMOR_BEGIN}\n\n");
        for (i, chunk) in bytes.chunks(3).enumerate() {
            if i > 0 && i % 16 == 0 {
                text.push('\n');
            }
            let mut group = [0u8; 3];
            group[..chunk.len()].copy_from_slice(chunk);
            let bits = u32::from_be_bytes([0, group[0], group[1], group[2]]);
            for k in 0..4 {
                if k <= chunk.len() {
                    let index = (bits >> (18 - 6 * k)) & 63;
                    text.push(char::from(ALPHABET[index as usize]));
                } else {
                    text.push('=');
                }
            }
        }
        text.push('\n');
        text.push_str(ARMOR_END);
        text.push('\n');
        text
    }
}

#[cfg(test)]
mod tests;
