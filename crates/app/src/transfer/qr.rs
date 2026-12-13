//! The QR code of a link: dark and light modules with the light border a scanner needs.
//!
//! Encoded with error correction level M (15 % of the code may be unreadable), in byte mode.
//! A link is 80 to 120 characters, which gives a code of 37 to 45 modules a side. Drawing is
//! the UI's (`QrCode` in the kit, an image made by the binding from [`Qr::rgba`]): always
//! black on white, whatever the app's theme, because scanners expect that.

use qrcode::{Color, EcLevel, QrCode};

/// Light modules around the code on every side: the quiet zone of the standard.
pub const QUIET: usize = 4;

/// A QR code with its quiet zone.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Qr {
    /// Modules a side, quiet zone included.
    side: usize,
    /// Row by row, `side * side` modules: whether each is dark.
    dark: Vec<bool>,
}

impl Qr {
    /// The code of `text`; `None` if it is too long for a QR code (a link never is).
    #[must_use]
    pub fn encode(text: &str) -> Option<Self> {
        let code = QrCode::with_error_correction_level(text.as_bytes(), EcLevel::M).ok()?;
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
    use crate::transfer::link::{Link, Secret};

    fn link(addr: &str) -> String {
        Link::new(
            addr.parse().expect("address"),
            Secret::from_bytes([0x5a; 32]),
        )
        .expect("local")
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
    fn the_code_of_a_link_scans_back_to_the_link() {
        // The shortest and the longest address a link can hold.
        for addr in [
            "10.0.0.1:1024",
            "192.168.178.123:65535",
            "[fd12:3456:789a:bcde:f012:3456:789a:bcde]:65535",
        ] {
            let text = link(addr);
            let qr = Qr::encode(&text).expect("fits a code");
            assert_eq!(scan(&qr, 4), text, "{addr}");
        }
    }

    #[test]
    fn a_link_makes_a_code_a_phone_reads_from_a_monitor() {
        let qr = Qr::encode(&link("192.168.178.123:65535")).expect("fits a code");
        // Version 6 (41 modules) with level M, plus the quiet zone.
        assert_eq!(qr.side(), 41 + 2 * QUIET);
        let longest = Qr::encode(&link("[fd12:3456:789a:bcde:f012:3456:789a:bcde]:65535"))
            .expect("fits a code");
        assert!(longest.side() <= 49 + 2 * QUIET, "{}", longest.side());
    }

    #[test]
    fn the_quiet_zone_is_light_and_the_finder_is_dark() {
        let qr = Qr::encode(&link("192.168.1.20:47231")).expect("fits a code");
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
        assert!(Qr::encode(&"x".repeat(4000)).is_none());
    }
}
