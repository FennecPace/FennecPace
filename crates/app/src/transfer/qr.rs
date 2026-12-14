//! The QR code of a link: dark and light modules with the light border a scanner needs.
//!
//! # Segments
//!
//! A link of [`super::link`] is written in two segments: its prefix (`fennecpace://data?`,
//! lower case) in byte mode, everything after it in alphanumeric mode, which holds two
//! characters in 11 bits. Any other text goes in byte mode whole. The smallest version that
//! holds the segments is taken.
//!
//! # Size
//!
//! Error correction level L (7 % of the code may be unreadable): a code on a screen is flat,
//! clean and lit from behind, so the reserve of M or Q buys little there, while every level up
//! costs modules, and the size of a module is what a phone's camera needs most. The largest
//! code is version 30, 137 modules a side ([`MAX_SIDE`] with the quiet zone): a full part of
//! [`super::BYTES_PER_CODE`] bytes is a link of 2504 characters, which needs exactly that. Shown
//! 420 px wide (the sheet's size on a laptop) a module is about 2.9 px; the tests read such a
//! code back from an image of 2 px a module. If phones struggle, a smaller
//! [`super::BYTES_PER_CODE`] gives a smaller version (1200 bytes: version 25, 117 modules).
//!
//! Drawing is the UI's (`QrCode` in the kit, an image made by the binding from [`Qr::rgba`]):
//! always black on white, whatever the app's theme, because scanners expect that.

use qrcode::bits::Bits;
use qrcode::{Color, EcLevel, QrCode, Version};

use super::link::PREFIX;

/// Error correction of every code.
pub const EC_LEVEL: EcLevel = EcLevel::L;

/// Light modules around the code on every side: the quiet zone of the standard.
pub const QUIET: usize = 4;

/// Modules a side of the largest code, quiet zone included: version 30 (137 modules).
pub const MAX_SIDE: usize = 137 + 2 * QUIET;

/// The characters of the QR code's alphanumeric mode.
const ALPHANUMERIC: &[u8] = b"0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZ $%*+-./:";

/// The code of a link in its two segments, at the smallest version that holds them; `None`
/// for text that is no such link.
fn mixed(text: &str) -> Option<QrCode> {
    let rest = text.strip_prefix(PREFIX)?;
    if rest.is_empty() || !rest.bytes().all(|b| ALPHANUMERIC.contains(&b)) {
        return None;
    }
    (1..=40).find_map(|version| {
        let mut bits = Bits::new(Version::Normal(version));
        bits.push_byte_data(PREFIX.as_bytes()).ok()?;
        bits.push_alphanumeric_data(rest.as_bytes()).ok()?;
        bits.push_terminator(EC_LEVEL).ok()?;
        QrCode::with_bits(bits, EC_LEVEL).ok()
    })
}

/// A QR code with its quiet zone.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Qr {
    /// Modules a side, quiet zone included.
    side: usize,
    /// Row by row, `side * side` modules: whether each is dark.
    dark: Vec<bool>,
}

impl Qr {
    /// The code of `text`: a link in two segments, other text in byte mode; `None` if it is
    /// too long for a QR code (a link never is).
    #[must_use]
    pub fn encode(text: &str) -> Option<Self> {
        let code = match mixed(text) {
            Some(code) => code,
            None => QrCode::with_error_correction_level(text.as_bytes(), EC_LEVEL).ok()?,
        };
        let width = code.width();
        let colors = code.to_colors();
        let side = width + 2 * QUIET;
        let mut dark = vec![false; side * side];
        for (i, color) in colors.iter().enumerate() {
            let (x, y) = (i % width, i / width);
            dark[(y + QUIET) * side + x + QUIET] = *color == Color::Dark;
        }
        Some(Self { side, dark })
    }

    /// Modules a side, quiet zone included.
    #[must_use]
    pub const fn side(&self) -> usize {
        self.side
    }

    /// The QR version: 1 (21 modules) to 40 (177 modules).
    #[must_use]
    pub const fn version(&self) -> usize {
        (self.side - 2 * QUIET - 17) / 4
    }

    /// Whether the module in column `x` of row `y` is dark; outside the code nothing is.
    #[must_use]
    pub fn is_dark(&self, x: usize, y: usize) -> bool {
        x < self.side && self.dark.get(y * self.side + x).copied().unwrap_or(false)
    }

    /// The code as a grey image, `scale` pixels a module: pixels a side, and one byte a
    /// pixel, 0 for dark and 255 for light.
    #[must_use]
    pub fn luma(&self, scale: usize) -> (usize, Vec<u8>) {
        let scale = scale.max(1);
        let pixels = self.side * scale;
        let mut out = Vec::with_capacity(pixels * pixels);
        for y in 0..pixels {
            for x in 0..pixels {
                out.push(if self.is_dark(x / scale, y / scale) {
                    0
                } else {
                    255
                });
            }
        }
        (pixels, out)
    }

    /// The code as an opaque RGBA image, `scale` pixels a module: pixels a side, and four
    /// bytes a pixel, black on white.
    #[must_use]
    pub fn rgba(&self, scale: usize) -> (usize, Vec<u8>) {
        let (pixels, luma) = self.luma(scale);
        let rgba = luma.iter().flat_map(|&l| [l, l, l, 255]).collect();
        (pixels, rgba)
    }
}

#[cfg(test)]
mod tests {
    #![expect(
        clippy::expect_used,
        reason = "test code: a failed expectation is a failed test"
    )]

    use super::*;
    use crate::transfer::BYTES_PER_CODE;
    use crate::transfer::link::Part;

    /// The link of a full part: the largest a code holds.
    fn full_link() -> String {
        Part {
            set: 0xffff_ffff,
            index: 8,
            count: 8,
            // Packed data looks random; so does this.
            bytes: (0..BYTES_PER_CODE)
                .map(|i| u8::try_from(i * 7919 % 251).expect("below 251"))
                .collect(),
        }
        .to_text()
        .expose()
        .to_owned()
    }

    /// What a scanner reads from the image of the code.
    fn scan(qr: &Qr, scale: usize) -> String {
        let (pixels, luma) = qr.luma(scale);
        let mut image = rqrr::PreparedImage::prepare_from_greyscale(pixels, pixels, |x, y| {
            luma[y * pixels + x]
        });
        let grids = image.detect_grids();
        assert_eq!(grids.len(), 1, "one code in the image");
        let (_, text) = grids[0].decode().expect("decodes");
        text
    }

    #[test]
    fn the_code_of_a_full_part_scans_back_to_its_link() {
        let text = full_link();
        let qr = Qr::encode(&text).expect("fits a code");
        // At two pixels a module, as a phone sees a laptop screen at arm's length or so.
        assert_eq!(scan(&qr, 2), text);
        // And the scanned text is the part again.
        let part = crate::transfer::link::Part::parse(&scan(&qr, 2)).expect("a link");
        assert_eq!(part.bytes.len(), BYTES_PER_CODE);
        let short = "fennecpace://data?10000000011AA";
        assert_eq!(scan(&Qr::encode(short).expect("fits a code"), 3), short);
    }

    #[test]
    fn a_full_part_needs_exactly_version_30() {
        let qr = Qr::encode(&full_link()).expect("fits a code");
        assert_eq!(qr.version(), 30);
        assert_eq!(qr.side(), MAX_SIDE);
        assert_eq!(MAX_SIDE, 137 + 2 * QUIET);
        // In one byte segment the same link would need a much larger code.
        let bytes_only = (1..=40)
            .find(|&v| {
                let mut bits = Bits::new(Version::Normal(v));
                bits.push_byte_data(full_link().as_bytes()).is_ok()
                    && bits.push_terminator(EC_LEVEL).is_ok()
            })
            .expect("fits version 40");
        assert!(bytes_only >= 36, "{bytes_only}");
    }

    #[test]
    fn the_segments_are_the_standards() {
        // ISO/IEC 18004, the example of alphanumeric mode: "AC-42" in version 1 is
        // 0010 000000101 00111001110 11100111001 000010.
        let mut bits = Bits::new(Version::Normal(1));
        bits.push_alphanumeric_data(b"AC-42").expect("fits");
        assert_eq!(bits.into_bytes(), [0x20, 0x29, 0xce, 0xe7, 0x21, 0x00]);
        // Byte mode: 0100, a count of 8 bits, the bytes.
        let mut bits = Bits::new(Version::Normal(1));
        bits.push_byte_data(&[0x12, 0x34]).expect("fits");
        assert_eq!(bits.into_bytes(), [0x40, 0x21, 0x23, 0x40]);
    }

    #[test]
    fn other_text_is_written_in_byte_mode_and_scans_back() {
        for text in ["x", "fennecpace://data?lower case", "fennecpace://data?"] {
            let qr = Qr::encode(text).expect("fits a code");
            assert_eq!(scan(&qr, 3), text);
        }
    }

    #[test]
    fn the_quiet_zone_is_light_and_the_finder_is_dark() {
        let qr = Qr::encode(&full_link()).expect("fits a code");
        let side = qr.side();
        for i in 0..side {
            for q in 0..QUIET {
                assert!(!qr.is_dark(i, q) && !qr.is_dark(q, i));
                assert!(!qr.is_dark(i, side - 1 - q) && !qr.is_dark(side - 1 - q, i));
            }
        }
        // The corner of the top left finder pattern, and nothing outside the image.
        assert!(qr.is_dark(QUIET, QUIET));
        assert!(!qr.is_dark(side, 0) && !qr.is_dark(0, side));
    }

    #[test]
    fn the_image_is_black_on_white_and_opaque() {
        let qr = Qr::encode("x").expect("fits a code");
        let (pixels, rgba) = qr.rgba(3);
        assert_eq!(pixels, qr.side() * 3);
        assert_eq!(rgba.len(), pixels * pixels * 4);
        assert!(
            rgba.chunks(4)
                .all(|p| p == [0, 0, 0, 255] || p == [255, 255, 255, 255])
        );
        // The first module is quiet zone, the first of the code is dark; a scale of 0 is 1.
        assert_eq!(&rgba[..4], [255, 255, 255, 255]);
        let at = (QUIET * 3 * pixels + QUIET * 3) * 4;
        assert_eq!(&rgba[at..at + 4], [0, 0, 0, 255]);
        assert_eq!(qr.luma(0).0, qr.side());
    }

    #[test]
    fn text_too_long_for_a_code_gives_none() {
        assert!(Qr::encode(&"x".repeat(3000)).is_none());
    }
}
