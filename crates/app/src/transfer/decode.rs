//! Reading QR codes from a camera's picture, for the computer's scanner ([`super::webcam`]):
//! `rxing` (a pure-Rust port of the ZXing reader, QR codes only), which finds the code in a
//! grey picture with a local threshold, straightens it (rotation and perspective) and decodes
//! all segment modes the links use (byte and alphanumeric).
//!
//! What it reads, measured with the densest code of a set (version 30, level L, 137 modules,
//! a full part) drawn into a 1280x720 picture as a camera would see it (`tests` below, each
//! case's number in its test): a clean code from 1.8 pixels a module; turned by 10 degrees
//! from 1.7, by 45 from 2.0; tilted from 1.8; pale and noisy from 1.9; blurred by about a
//! pixel from 2.9; taken like a photo (drawn larger, blurred by the lens, scaled down by the
//! sensor, pale, noisy, a little turned and tilted) from 2.5 pixels. A webcam at
//! 1280x720 that sees the code fill half the picture's height has about 2.5 pixels a module;
//! filling the height, about 5. `rqrr`, tried first, missed clean codes of 3 and 3.8 pixels
//! a module and never read the photo-like ones up to 4 pixels.
//!
//! One code a picture: the sender shows one at a time. A reader that fails on a strange
//! picture is caught: the picture just reads as none. The text is handed on and not kept;
//! the picture is dropped by the caller.

use crate::camera::Frame;

/// The text of the QR code in `frame`; `None` when there is none it can read.
#[must_use]
pub fn text(frame: &Frame) -> Option<String> {
    luma_text(frame.width(), frame.height(), &frame.luma())
}

/// The text of the QR code in a grey picture of `width` x `height` pixels, row by row.
#[must_use]
pub fn luma_text(width: usize, height: usize, luma: &[u8]) -> Option<String> {
    if width == 0 || height == 0 || luma.len() < width.checked_mul(height)? {
        return None;
    }
    let (w, h) = (u32::try_from(width).ok()?, u32::try_from(height).ok()?);
    let luma = &luma[..width * height];
    std::panic::catch_unwind(|| {
        rxing::helpers::detect_in_luma_slice(luma, w, h, Some(rxing::BarcodeFormat::QR_CODE))
    })
    .ok()?
    .ok()
    .map(|found| found.getText().to_owned())
}

/// Pictures of codes as a camera sees them, for the tests of the decoder and the scanner.
#[cfg(test)]
pub mod scene {
    use crate::camera::Frame;
    use crate::transfer::qr::Qr;

    /// How a code is seen.
    #[derive(Debug, Clone, Copy)]
    pub struct Scene {
        /// The picture's size.
        pub width: usize,
        /// The picture's size.
        pub height: usize,
        /// Pixels a module, in the middle of the code.
        pub module: f64,
        /// Turned by this many degrees.
        pub turn: f64,
        /// The top edge of the code this much shorter than the bottom (0: square on, 0.2:
        /// tilted back by some 20 %).
        pub tilt: f64,
        /// Box blur radius in pixels, applied twice (about a Gaussian).
        pub blur: usize,
        /// Dark and light modules as the camera sees them (0 and 255: perfect).
        pub dark: u8,
        /// Dark and light modules as the camera sees them.
        pub light: u8,
        /// Drawn this many times larger and scaled down, as a camera's sensor does.
        pub downscale: usize,
        /// Brightness noise, plus or minus.
        pub noise: u8,
        /// The part of the code covered from the right (0.5: half a code).
        pub cut: f64,
    }

    impl Scene {
        /// A clean code of `module` pixels a module in a 1280x720 picture.
        #[must_use]
        pub const fn clean(module: f64) -> Self {
            Self {
                width: 1280,
                height: 720,
                module,
                turn: 0.0,
                tilt: 0.0,
                blur: 0,
                dark: 0,
                light: 255,
                downscale: 1,
                noise: 0,
                cut: 0.0,
            }
        }
    }

    /// Solves `a x = b` for 8 unknowns (Gaussian elimination with pivoting).
    fn solve(mut a: [[f64; 8]; 8], mut b: [f64; 8]) -> [f64; 8] {
        for col in 0..8 {
            let pivot = (col..8)
                .max_by(|&i, &j| a[i][col].abs().total_cmp(&a[j][col].abs()))
                .unwrap_or(col);
            a.swap(col, pivot);
            b.swap(col, pivot);
            for row in 0..8 {
                if row != col && a[col][col] != 0.0 {
                    let f = a[row][col] / a[col][col];
                    for k in col..8 {
                        a[row][k] -= f * a[col][k];
                    }
                    b[row] -= f * b[col];
                }
            }
        }
        let mut x = [0.0; 8];
        for i in 0..8 {
            x[i] = if a[i][i] == 0.0 { 0.0 } else { b[i] / a[i][i] };
        }
        x
    }

    /// The homography that takes `from[i]` to `to[i]`.
    fn homography(from: [(f64, f64); 4], to: [(f64, f64); 4]) -> [f64; 9] {
        let mut a = [[0.0; 8]; 8];
        let mut b = [0.0; 8];
        for i in 0..4 {
            let ((x, y), (u, v)) = (from[i], to[i]);
            a[2 * i] = [x, y, 1.0, 0.0, 0.0, 0.0, -u * x, -u * y];
            b[2 * i] = u;
            a[2 * i + 1] = [0.0, 0.0, 0.0, x, y, 1.0, -v * x, -v * y];
            b[2 * i + 1] = v;
        }
        let h = solve(a, b);
        [h[0], h[1], h[2], h[3], h[4], h[5], h[6], h[7], 1.0]
    }

    /// A deterministic noise source.
    struct Noise(u64);

    impl Noise {
        fn next(&mut self, amount: u8) -> i32 {
            if amount == 0 {
                return 0;
            }
            self.0 = self
                .0
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            let span = 2 * u64::from(amount) + 1;
            i32::try_from((self.0 >> 33) % span).unwrap_or(0) - i32::from(amount)
        }
    }

    fn box_blur(pixels: &mut [f64], width: usize, height: usize, radius: usize) {
        if radius == 0 {
            return;
        }
        let mut tmp = pixels.to_vec();
        for y in 0..height {
            for x in 0..width {
                let (lo, hi) = (x.saturating_sub(radius), (x + radius).min(width - 1));
                let sum: f64 = pixels[y * width + lo..=y * width + hi].iter().sum();
                tmp[y * width + x] = sum / (hi - lo + 1) as f64;
            }
        }
        for y in 0..height {
            let (lo, hi) = (y.saturating_sub(radius), (y + radius).min(height - 1));
            for x in 0..width {
                let sum: f64 = (lo..=hi).map(|yy| tmp[yy * width + x]).sum();
                pixels[y * width + x] = sum / (hi - lo + 1) as f64;
            }
        }
    }

    /// The picture of `qr` in `scene`, grey.
    #[must_use]
    pub fn picture(qr: &Qr, scene: &Scene) -> Frame {
        let k = scene.downscale.max(1);
        let (w, h) = (scene.width * k, scene.height * k);
        let side = qr.side() as f64;
        let half = side * scene.module * k as f64 / 2.0;
        let (cx, cy) = (w as f64 / 2.0, h as f64 / 2.0);
        let (sin, cos) = scene.turn.to_radians().sin_cos();
        let top = 1.0 - scene.tilt / 2.0;
        let bottom = 1.0 + scene.tilt / 2.0;
        let corner = |x: f64, y: f64| {
            let (x, y) = (x * half, y * half);
            (cx + x * cos - y * sin, cy + x * sin + y * cos)
        };
        // Code corners (in modules) to picture corners; the inverse maps pixels back.
        let to = [
            corner(-top, -1.0),
            corner(top, -1.0),
            corner(bottom, 1.0),
            corner(-bottom, 1.0),
        ];
        let from = [(0.0, 0.0), (side, 0.0), (side, side), (0.0, side)];
        let back = homography(to, from);
        let cut = side * (1.0 - scene.cut);
        let sample = |px: f64, py: f64| -> f64 {
            let d = back[6] * px + back[7] * py + back[8];
            let (mx, my) = (
                (back[0] * px + back[1] * py + back[2]) / d,
                (back[3] * px + back[4] * py + back[5]) / d,
            );
            if mx < 0.0 || my < 0.0 || mx >= side || my >= side || mx >= cut {
                // Around the code: a light screen, a little darker than the code's ground.
                return if mx >= cut && mx < side && my >= 0.0 && my < side {
                    0.5
                } else {
                    0.9
                };
            }
            #[allow(
                clippy::cast_possible_truncation,
                clippy::cast_sign_loss,
                reason = "inside the code, checked above"
            )]
            let dark = qr.is_dark(mx as usize, my as usize);
            if dark { 0.0 } else { 1.0 }
        };
        let mut big = vec![0.0_f64; w * h];
        for y in 0..h {
            for x in 0..w {
                // Four samples a pixel: edges of modules fall between pixels as in a camera.
                let (fx, fy) = (x as f64, y as f64);
                big[y * w + x] = (sample(fx + 0.25, fy + 0.25)
                    + sample(fx + 0.75, fy + 0.25)
                    + sample(fx + 0.25, fy + 0.75)
                    + sample(fx + 0.75, fy + 0.75))
                    / 4.0;
            }
        }
        // Optics first (at the sensor's size), then the sensor's scaling down.
        box_blur(&mut big, w, h, scene.blur * k);
        box_blur(&mut big, w, h, scene.blur * k);
        let (width, height) = (scene.width, scene.height);
        let mut noise = Noise(0x5eed);
        let (dark, light) = (f64::from(scene.dark), f64::from(scene.light));
        let mut luma = Vec::with_capacity(width * height);
        for y in 0..height {
            for x in 0..width {
                let mut sum = 0.0;
                for yy in 0..k {
                    for xx in 0..k {
                        sum += big[(y * k + yy) * w + x * k + xx];
                    }
                }
                let v = dark + (light - dark) * sum / (k * k) as f64;
                #[allow(
                    clippy::cast_possible_truncation,
                    clippy::cast_sign_loss,
                    reason = "clamped to a byte"
                )]
                let v = (v.round() as i32 + noise.next(scene.noise)).clamp(0, 255) as u8;
                luma.push(v);
            }
        }
        Frame::grey(width, height, luma).unwrap_or_else(|| unreachable!("sized above"))
    }
}

#[cfg(test)]
mod tests {
    #![expect(
        clippy::expect_used,
        reason = "test code: a failed expectation is a failed test"
    )]

    use super::scene::{Scene, picture};
    use super::*;
    use crate::transfer::BYTES_PER_CODE;
    use crate::transfer::link::Part;
    use crate::transfer::qr::Qr;

    /// The link of a full part: version 30, the densest code of a set.
    fn full_link() -> String {
        Part {
            set: 0x1234_5678,
            index: 3,
            count: 8,
            bytes: (0..BYTES_PER_CODE)
                .map(|i| u8::try_from(i * 7919 % 251).expect("below 251"))
                .collect(),
        }
        .to_text()
        .expose()
        .to_owned()
    }

    fn reads(qr: &Qr, link: &str, scene: &Scene) -> bool {
        text(&picture(qr, scene)).as_deref() == Some(link)
    }

    /// Whether `scene` reads the full code at every module size from `top` down to `at_most`
    /// (in tenths of a pixel), and the smallest size below that it still reads at, every size
    /// between included: the limit the reports quote.
    fn limit(name: &str, scene: impl Fn(f64) -> Scene, at_most: f64, top: f64) {
        let link = full_link();
        let qr = Qr::encode(&link).expect("fits");
        assert_eq!(qr.version(), 30);
        #[allow(clippy::cast_possible_truncation, reason = "tenths of a few pixels")]
        let (top, at_most) = ((top * 10.0).round() as i32, (at_most * 10.0).round() as i32);
        let mut smallest = None;
        for tenths in (10..=top).rev() {
            let module = f64::from(tenths) / 10.0;
            if reads(&qr, &link, &scene(module)) {
                smallest = Some(tenths);
            } else {
                assert!(tenths < at_most, "{name}: not read at {module} px a module");
                break;
            }
        }
        let smallest = smallest.map(|t| f64::from(t) / 10.0);
        println!("{name}: reads from {smallest:?} px a module");
    }

    #[test]
    fn a_clean_full_code_reads_from_small_modules() {
        // Measured: from 1.8 px a module.
        limit("clean", Scene::clean, 2.0, 4.0);
    }

    #[test]
    fn a_blurred_full_code_reads() {
        // A blur of about one pixel either way, as a lens slightly out of focus. Measured:
        // from 2.9 px a module.
        limit(
            "blur 1 px",
            |m| Scene {
                blur: 1,
                ..Scene::clean(m)
            },
            3.0,
            4.0,
        );
    }

    #[test]
    fn a_turned_full_code_reads() {
        // Measured: from 1.7 px a module turned by 10 degrees; at 45 degrees the code's
        // diagonal must fit the picture, so from 3 px down.
        limit(
            "turned 10 degrees",
            |m| Scene {
                turn: 10.0,
                ..Scene::clean(m)
            },
            2.0,
            4.0,
        );
        limit(
            "turned 45 degrees",
            |m| Scene {
                turn: 45.0,
                ..Scene::clean(m)
            },
            2.5,
            3.0,
        );
    }

    #[test]
    fn a_tilted_full_code_reads() {
        // Measured: from 1.8 px a module.
        limit(
            "tilted 20 %",
            |m| Scene {
                tilt: 0.2,
                turn: 5.0,
                ..Scene::clean(m)
            },
            2.0,
            4.0,
        );
    }

    #[test]
    fn a_pale_full_code_reads() {
        limit(
            "pale (90 to 170)",
            |m| Scene {
                dark: 90,
                light: 170,
                noise: 6,
                ..Scene::clean(m)
            },
            2.0,
            4.0,
        );
    }

    #[test]
    fn a_full_code_taken_like_a_photo_reads() {
        // Drawn three times larger, blurred by the lens, scaled down by the sensor, pale and
        // noisy, a little turned and tilted: a webcam looking at a laptop screen.
        limit(
            "photo-like",
            |m| Scene {
                downscale: 3,
                blur: 1,
                dark: 40,
                light: 210,
                noise: 8,
                turn: 4.0,
                tilt: 0.1,
                ..Scene::clean(m)
            },
            2.7,
            4.0,
        );
    }

    #[test]
    fn half_a_code_and_a_picture_without_one_read_nothing() {
        let link = full_link();
        let qr = Qr::encode(&link).expect("fits");
        assert_eq!(
            text(&picture(
                &qr,
                &Scene {
                    cut: 0.5,
                    ..Scene::clean(4.0)
                }
            )),
            None
        );
        let blank = Frame::grey(640, 480, vec![200; 640 * 480]).expect("sized");
        assert_eq!(text(&blank), None);
        let noise: Vec<u8> = (0..640 * 480_u32)
            .map(|i| u8::try_from(i.wrapping_mul(2_654_435_761) >> 24).expect("a byte"))
            .collect();
        assert_eq!(luma_text(640, 480, &noise), None);
        assert_eq!(luma_text(10, 10, &[0; 5]), None);
        assert_eq!(luma_text(0, 0, &[]), None);
    }

    #[test]
    fn a_code_of_another_app_reads_as_its_text() {
        // The scanner drops it later (`scan::is_link`); the reader only reads.
        let qr = Qr::encode("WIFI:S:home;T:WPA;P:secret;;").expect("fits");
        assert_eq!(
            text(&picture(&qr, &Scene::clean(4.0))).as_deref(),
            Some("WIFI:S:home;T:WPA;P:secret;;")
        );
    }
}
