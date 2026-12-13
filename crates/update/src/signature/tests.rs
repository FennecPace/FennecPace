#![allow(
    clippy::expect_used,
    reason = "test code: a failed expectation is a failed test"
)]

use super::testing::{Signer, armor};
use super::*;

/// Made with GnuPG 2.4.7 by `packaging/sign-sums.sh` and a throwaway key: the form a release
/// carries (old-format packet, SHA-512, two hashed and one unhashed subpacket, checksum line).
const GPG_DOCUMENT: &[u8] = b"abc  file\n";
const GPG_SIGNATURE: &str = "-----BEGIN PGP SIGNATURE-----

iHUEABYKAB0WIQRcdR37YQss0mHV1n66DxN5qC1WQQUCax5gmwAKCRC6DxN5qC1W
QUfkAQD9Utkb/aRLxDfOBynB8DSyqh8sOh/Op7dYE6W4BRA9BAD/WdULDHDR0rmn
VN8784W1yx3TZbY25EIYRIWVF+oNdg0=
=fiJV
-----END PGP SIGNATURE-----
";
const GPG_KEY: PublicKey = [
    0x5b, 0x1e, 0xfd, 0x20, 0xea, 0x07, 0x45, 0x55, 0x20, 0xca, 0x6d, 0xb0, 0x75, 0x07, 0xe5, 0x70,
    0xde, 0x3e, 0xc5, 0x25, 0x13, 0x05, 0x73, 0xdc, 0xd9, 0x52, 0xc4, 0x91, 0x72, 0xb7, 0xff, 0x27,
];

const SUMS: &[u8] = b"00ff  fennecpace.zip\n";

#[test]
fn a_signature_made_by_gnupg_is_accepted_with_its_key() {
    let signed = verified(GPG_DOCUMENT, GPG_SIGNATURE, &[GPG_KEY]).expect("signed");
    assert_eq!(signed.text(), "abc  file\n");
}

#[test]
fn windows_line_ends_in_the_signature_file_are_read() {
    let crlf = GPG_SIGNATURE.replace('\n', "\r\n");
    assert!(verified(GPG_DOCUMENT, &crlf, &[GPG_KEY]).is_ok());
}

#[test]
fn one_changed_byte_of_the_sums_is_refused() {
    assert_eq!(
        verified(b"abd  file\n", GPG_SIGNATURE, &[GPG_KEY]),
        Err(BadSignature::Wrong)
    );
}

#[test]
fn one_byte_more_or_less_of_the_sums_is_refused() {
    for document in [&b"abc  file"[..], b"abc  file\n\n", b""] {
        assert_eq!(
            verified(document, GPG_SIGNATURE, &[GPG_KEY]),
            Err(BadSignature::Wrong)
        );
    }
}

#[test]
fn a_signature_by_another_key_is_refused() {
    assert_eq!(
        verified(GPG_DOCUMENT, GPG_SIGNATURE, RELEASE_KEYS),
        Err(BadSignature::Wrong)
    );
}

#[test]
fn without_keys_nothing_is_trusted() {
    assert_eq!(
        verified(GPG_DOCUMENT, GPG_SIGNATURE, &[]),
        Err(BadSignature::Wrong)
    );
}

#[test]
fn any_of_several_keys_is_enough() {
    let (old, new) = (Signer::new(1), Signer::new(2));
    let keys = [old.public(), new.public()];
    assert!(verified(SUMS, &old.sign(SUMS), &keys).is_ok());
    assert!(verified(SUMS, &new.sign(SUMS), &keys).is_ok());
    assert_eq!(
        verified(SUMS, &Signer::new(3).sign(SUMS), &keys),
        Err(BadSignature::Wrong)
    );
}

#[test]
fn a_changed_bit_in_the_signature_is_refused() {
    let signer = Signer::new(1);
    let mut packet = signer.packet(SUMS, TYPE_BINARY_DOCUMENT, HASH_SHA512);
    let last = packet.len() - 1;
    packet[last] ^= 1;
    assert_eq!(
        verified(SUMS, &armor(&packet), &[signer.public()]),
        Err(BadSignature::Wrong)
    );
}

#[test]
fn a_changed_signed_subpacket_is_refused() {
    let signer = Signer::new(1);
    let mut packet = signer.packet(SUMS, TYPE_BINARY_DOCUMENT, HASH_SHA512);
    // The creation time, inside the hashed part.
    packet[2 + 6 + 5] ^= 1;
    assert_eq!(
        verified(SUMS, &armor(&packet), &[signer.public()]),
        Err(BadSignature::Wrong)
    );
}

#[test]
fn a_text_signature_is_not_accepted() {
    let signer = Signer::new(1);
    let packet = signer.packet(SUMS, 0x01, HASH_SHA512);
    assert_eq!(
        verified(SUMS, &armor(&packet), &[signer.public()]),
        Err(BadSignature::Unsupported)
    );
}

#[test]
fn a_weak_hash_is_not_accepted() {
    let signer = Signer::new(1);
    // 2 is SHA-1.
    let packet = signer.packet(SUMS, TYPE_BINARY_DOCUMENT, 2);
    assert_eq!(
        verified(SUMS, &armor(&packet), &[signer.public()]),
        Err(BadSignature::Unsupported)
    );
}

#[test]
fn another_version_or_algorithm_is_not_accepted() {
    let signer = Signer::new(1);
    let good = signer.packet(SUMS, TYPE_BINARY_DOCUMENT, HASH_SHA512);
    // Body starts after the two header bytes: version, type, algorithm, hash.
    for (at, value) in [(2, 3), (2, 5), (4, 1), (4, 27)] {
        let mut packet = good.clone();
        packet[at] = value;
        assert_eq!(
            verified(SUMS, &armor(&packet), &[signer.public()]),
            Err(BadSignature::Unsupported),
            "byte {at} = {value}"
        );
    }
}

#[test]
fn another_kind_of_packet_is_not_accepted() {
    let signer = Signer::new(1);
    let mut packet = signer.packet(SUMS, TYPE_BINARY_DOCUMENT, HASH_SHA512);
    // Old format, tag 6 (a public key) instead of 2.
    packet[0] = 0x80 | 6 << 2;
    assert_eq!(
        verified(SUMS, &armor(&packet), &[signer.public()]),
        Err(BadSignature::Unsupported)
    );
}

#[test]
fn the_new_packet_format_is_read() {
    let signer = Signer::new(1);
    let mut packet = signer.packet(SUMS, TYPE_BINARY_DOCUMENT, HASH_SHA512);
    // New format, tag 2, one length byte: the same body.
    packet[0] = 0xc0 | 2;
    assert!(verified(SUMS, &armor(&packet), &[signer.public()]).is_ok());
}

#[test]
fn a_cut_packet_is_refused_at_every_length() {
    let signer = Signer::new(1);
    let packet = signer.packet(SUMS, TYPE_BINARY_DOCUMENT, HASH_SHA512);
    for length in 0..packet.len() {
        assert_eq!(
            verified(SUMS, &armor(&packet[..length]), &[signer.public()]),
            Err(BadSignature::Malformed),
            "{length} bytes"
        );
    }
}

#[test]
fn bytes_after_the_packet_are_refused() {
    let signer = Signer::new(1);
    let mut packet = signer.packet(SUMS, TYPE_BINARY_DOCUMENT, HASH_SHA512);
    packet.push(0);
    assert_eq!(
        verified(SUMS, &armor(&packet), &[signer.public()]),
        Err(BadSignature::Malformed)
    );
    // Also a second, valid signature: exactly one is read.
    let mut two = signer.packet(SUMS, TYPE_BINARY_DOCUMENT, HASH_SHA512);
    two.extend(signer.packet(SUMS, TYPE_BINARY_DOCUMENT, HASH_SHA512));
    assert_eq!(
        verified(SUMS, &armor(&two), &[signer.public()]),
        Err(BadSignature::Malformed)
    );
}

#[test]
fn bytes_inside_the_packet_after_the_signature_are_refused() {
    let signer = Signer::new(1);
    let mut packet = signer.packet(SUMS, TYPE_BINARY_DOCUMENT, HASH_SHA512);
    packet.push(0);
    packet[1] += 1;
    assert_eq!(
        verified(SUMS, &armor(&packet), &[signer.public()]),
        Err(BadSignature::Malformed)
    );
}

#[test]
fn a_number_longer_than_256_bits_is_refused() {
    let signer = Signer::new(1);
    let mut packet = signer.packet(SUMS, TYPE_BINARY_DOCUMENT, HASH_SHA512);
    // The second number: 264 bits, 33 bytes.
    let at = packet.len() - 34;
    packet[at..at + 2].copy_from_slice(&[1, 8]);
    packet.push(0);
    packet[1] += 1;
    assert_eq!(
        verified(SUMS, &armor(&packet), &[signer.public()]),
        Err(BadSignature::Malformed)
    );
}

#[test]
fn text_that_is_no_armour_is_refused() {
    let good = Signer::new(1).sign(SUMS);
    let no_end = good.replace(ARMOR_END, "");
    let no_blank_line = good.replace("-----\n\n", "-----\n");
    let after_end = format!("{good}more\n");
    let before_begin = format!("\n{good}");
    for text in [
        "",
        "\n",
        "00ff  fennecpace.zip\n",
        ARMOR_BEGIN,
        &no_end,
        &no_blank_line,
        &after_end,
        &before_begin,
    ] {
        assert_eq!(
            verified(SUMS, text, &[Signer::new(1).public()]),
            Err(BadSignature::Malformed),
            "{text:?}"
        );
    }
}

#[test]
fn armour_headers_and_blank_lines_after_the_end_are_read() {
    let signer = Signer::new(1);
    let text = signer
        .sign(SUMS)
        .replace("-----\n\n", "-----\nComment: made for a test\n\n")
        + "\n\n";
    assert!(verified(SUMS, &text, &[signer.public()]).is_ok());
}

#[test]
fn base64_takes_whole_groups_and_clean_padding_only() {
    assert_eq!(base64_decode(""), Some(vec![]));
    assert_eq!(base64_decode("TQ=="), Some(b"M".to_vec()));
    assert_eq!(base64_decode("TWE="), Some(b"Ma".to_vec()));
    assert_eq!(base64_decode("TWFu"), Some(b"Man".to_vec()));
    assert_eq!(base64_decode("+/+/"), Some(vec![0xfb, 0xff, 0xbf]));
    for bad in [
        "TWF", "TQ=", "T===", "====", "TQ==TWFu", "TR==", "TWF=", "TW-u", "TW u",
    ] {
        assert_eq!(base64_decode(bad), None, "{bad:?}");
    }
}

#[test]
fn sums_that_are_not_text_are_refused_even_when_signed() {
    let signer = Signer::new(1);
    let document = [0xff, 0xfe, b'\n'];
    assert_eq!(
        verified(&document, &signer.sign(&document), &[signer.public()]),
        Err(BadSignature::NotText)
    );
}

/// The key in the app is a key of the published certificate: its 32 bytes stand there after
/// the prefix byte 0x40 of an OpenPGP Ed25519 point.
#[test]
fn the_built_in_key_is_in_the_published_key_file() {
    let file = include_str!("../../../../packaging/keys/fennecpace-release-key.asc");
    let base64: String = file
        .lines()
        .skip_while(|line| !line.is_empty())
        .take_while(|line| !line.starts_with('=') && !line.starts_with('-'))
        .collect();
    let certificate = base64_decode(&base64).expect("base64");
    assert_eq!(RELEASE_KEYS.len(), 1);
    for key in RELEASE_KEYS {
        let mut point = vec![0x40];
        point.extend_from_slice(key);
        assert!(
            certificate.windows(33).any(|w| w == point),
            "key not in the certificate"
        );
    }
}
