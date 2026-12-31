//! The computer's cameras (Linux, Windows), for the device transfer's scanner
//! ([`crate::transfer::webcam`]): a list of cameras, one opened at a time, pictures one after
//! another as grey or RGB pixels. Nothing else of a camera is used, and nothing here keeps or
//! writes a picture: each frame is handed on and dropped.
//!
//! The platforms ([`platform`]):
//!
//! - Linux: Video4Linux2 through its system calls on `/dev/video*` ([`v4l2`]), no library and
//!   no headers at build time. Pictures as YUYV (most webcams) or Motion-JPEG (unpacked in the
//!   app, for cameras that give larger pictures only that way), NV12 or grey. Cameras that
//!   have no such device (the built-in ones of newer notebooks) come from PipeWire through
//!   programs of the system ([`pipewire`]); both lists make one ([`linux`]).
//! - Windows: Media Foundation's source reader ([`media_foundation`]), which turns whatever
//!   the camera gives into NV12.
//!
//! Every error says which kind of [`Trouble`] it is, so the scanner can say what to do, and
//! carries the system's words for the session log.
//!
//! The trait is the app's own so the scanner is tested with a camera made of pictures.

use std::borrow::Cow;
use std::fmt::Debug;
use std::sync::Arc;

pub use crate::transfer::scan::Trouble;

#[cfg(all(target_os = "linux", target_pointer_width = "64"))]
pub mod linux;

#[cfg(all(target_os = "linux", target_pointer_width = "64"))]
pub mod pipewire;

#[cfg(all(target_os = "linux", target_pointer_width = "64"))]
pub mod v4l2;

#[cfg(windows)]
pub mod media_foundation;

/// A camera the system lists.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CameraInfo {
    /// How the platform finds it again (a device path, a symbolic link, a node's name).
    pub id: String,
    /// Its name as the system gives it, for the chooser and the log.
    pub name: String,
}

/// The pixels of a frame, row by row from the top left, no padding.
#[derive(Clone, PartialEq, Eq)]
pub enum Pixels {
    /// One byte a pixel, 0 black.
    Grey(Vec<u8>),
    /// Three bytes a pixel: red, green, blue.
    Rgb(Vec<u8>),
}

/// One picture of a camera.
#[derive(Clone, PartialEq, Eq)]
pub struct Frame {
    width: usize,
    height: usize,
    pixels: Pixels,
}

impl Debug for Frame {
    // Never the pixels: a frame may show anything in front of the camera.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Frame")
            .field("width", &self.width)
            .field("height", &self.height)
            .finish_non_exhaustive()
    }
}

impl Frame {
    /// A grey frame; `None` unless `pixels` holds exactly `width * height` bytes.
    #[must_use]
    pub fn grey(width: usize, height: usize, pixels: Vec<u8>) -> Option<Self> {
        (width > 0 && height > 0 && width.checked_mul(height) == Some(pixels.len())).then_some(
            Self {
                width,
                height,
                pixels: Pixels::Grey(pixels),
            },
        )
    }

    /// An RGB frame; `None` unless `pixels` holds exactly `width * height * 3` bytes.
    #[must_use]
    pub fn rgb(width: usize, height: usize, pixels: Vec<u8>) -> Option<Self> {
        (width > 0
            && height > 0
            && width
                .checked_mul(height)
                .and_then(|n| n.checked_mul(3))
                .is_some_and(|n| n == pixels.len()))
        .then_some(Self {
            width,
            height,
            pixels: Pixels::Rgb(pixels),
        })
    }

    /// Pixels a row.
    #[must_use]
    pub const fn width(&self) -> usize {
        self.width
    }

    /// Rows.
    #[must_use]
    pub const fn height(&self) -> usize {
        self.height
    }

    /// One byte a pixel, the brightness: what the decoder reads.
    #[must_use]
    pub fn luma(&self) -> Cow<'_, [u8]> {
        match &self.pixels {
            Pixels::Grey(grey) => Cow::Borrowed(grey),
            Pixels::Rgb(rgb) => Cow::Owned(
                rgb.as_chunks::<3>()
                    .0
                    .iter()
                    .map(|p| {
                        // BT.601 weights in fixed point: 0.299, 0.587, 0.114.
                        let y = 77 * u32::from(p[0]) + 150 * u32::from(p[1]) + 29 * u32::from(p[2]);
                        u8::try_from(y >> 8).unwrap_or(u8::MAX)
                    })
                    .collect(),
            ),
        }
    }

    /// Three bytes a pixel: what the picture on screen shows.
    #[must_use]
    pub fn to_rgb(&self) -> Cow<'_, [u8]> {
        match &self.pixels {
            Pixels::Rgb(rgb) => Cow::Borrowed(rgb),
            Pixels::Grey(grey) => Cow::Owned(grey.iter().flat_map(|&g| [g, g, g]).collect()),
        }
    }
}

/// Why a camera cannot be used: which kind, and the system's words for the log.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CameraError {
    /// What the scanner says.
    pub trouble: Trouble,
    /// The system's words (an error number, a code), never shown in the sheet.
    pub detail: String,
}

impl CameraError {
    /// An error of `trouble` with the system's `detail`.
    #[must_use]
    pub fn new(trouble: Trouble, detail: impl Into<String>) -> Self {
        Self {
            trouble,
            detail: detail.into(),
        }
    }
}

impl std::fmt::Display for CameraError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} ({})", self.trouble.note(), self.detail)
    }
}

impl std::error::Error for CameraError {}

/// The cameras of a computer.
pub trait Cameras: Debug + Send + Sync {
    /// The cameras the system lists now, in its order. Starts none.
    ///
    /// # Errors
    ///
    /// When the system cannot even be asked.
    fn list(&self) -> Result<Vec<CameraInfo>, CameraError>;

    /// Starts `camera`. The capture is used and closed on the calling thread.
    ///
    /// # Errors
    ///
    /// Why it cannot be used: gone, taken, refused.
    fn open(&self, camera: &CameraInfo) -> Result<Box<dyn Capture>, CameraError>;
}

/// A started camera.
pub trait Capture {
    /// Pixels of its pictures: width and height.
    fn size(&self) -> (usize, usize);

    /// The next picture; `Ok(None)` when none came within a short wait (a fraction of a
    /// second), so the caller can look whether to stop.
    ///
    /// # Errors
    ///
    /// The camera went away or failed; it is of no use after that but must still be closed.
    fn next_frame(&mut self) -> Result<Option<Frame>, CameraError>;

    /// Stops the camera and lets it go (its light goes off).
    fn close(self: Box<Self>);
}

/// This computer's cameras: Video4Linux2 and PipeWire on Linux, Media Foundation on Windows.
#[must_use]
pub fn platform() -> Option<Arc<dyn Cameras>> {
    #[cfg(all(target_os = "linux", target_pointer_width = "64"))]
    {
        Some(Arc::new(linux::LinuxCameras::from_env()))
    }
    #[cfg(windows)]
    {
        Some(Arc::new(media_foundation::MfCameras))
    }
    #[cfg(not(any(all(target_os = "linux", target_pointer_width = "64"), windows)))]
    {
        None
    }
}

/// The picture size aimed at: a module of the densest code (version 30, 145 modules with its
/// quiet zone) is about 5 pixels when the code fills the picture's height.
pub const AIM: (u32, u32) = (1280, 720);

/// The largest picture size taken: more costs time in every frame and buys nothing.
pub const LARGEST: (u32, u32) = (1920, 1080);

/// How far a size is from [`AIM`]; smaller is better. Below it counts three times as much,
/// since a smaller picture loses detail of the code.
fn distance((width, height): (u32, u32)) -> u64 {
    let area = u64::from(width) * u64::from(height);
    let aim = u64::from(AIM.0) * u64::from(AIM.1);
    if area >= aim {
        area - aim
    } else {
        (aim - area) * 3
    }
}

/// The formats and sizes a camera offers, nearest to [`AIM`] first, at the same distance the
/// one of lower `rank` first; nothing larger than [`LARGEST`].
pub fn by_distance<T: Copy>(
    offers: &[(T, (u32, u32))],
    rank: impl Fn(&T) -> usize,
) -> Vec<(T, (u32, u32))> {
    let mut fit: Vec<_> = offers
        .iter()
        .filter(|(_, (w, h))| *w > 0 && *h > 0 && *w <= LARGEST.0 && *h <= LARGEST.1)
        .copied()
        .collect();
    fit.sort_by_key(|(format, size)| (distance(*size), rank(format)));
    fit
}

/// A format's four-character code for the log ("H264"); as a number where it is none.
#[must_use]
pub fn fourcc_text(code: u32) -> String {
    let bytes = code.to_le_bytes();
    if bytes.iter().all(|b| b.is_ascii_graphic() || *b == b' ') {
        bytes.iter().map(|&b| char::from(b)).collect()
    } else {
        format!("{code:#010x}")
    }
}

/// Pictures in a row that cannot be read before the camera counts as failed.
pub const BAD_IN_A_ROW: u32 = 30;

/// Counts the pictures in a row that could not be read, so that a camera that gives no other
/// fails instead of being waited for.
#[derive(Debug, Clone, Copy, Default)]
pub struct BadPictures(u32);

impl BadPictures {
    /// What the camera answers for a picture that was taken: the frame, nothing for one that
    /// could not be read (`None`).
    ///
    /// # Errors
    ///
    /// The last [`BAD_IN_A_ROW`] could not be read.
    pub fn take(&mut self, frame: Option<Frame>) -> Result<Option<Frame>, CameraError> {
        if frame.is_some() {
            self.0 = 0;
            return Ok(frame);
        }
        self.0 += 1;
        if self.0 < BAD_IN_A_ROW {
            return Ok(None);
        }
        Err(CameraError::new(
            Trouble::Failed,
            format!("{BAD_IN_A_ROW} pictures in a row could not be read"),
        ))
    }
}

/// YUV (BT.601, studio range) to RGB, for the picture on screen.
#[must_use]
pub fn yuv_to_rgb(y: u8, u: u8, v: u8) -> [u8; 3] {
    let c = (i32::from(y) - 16) * 298;
    let d = i32::from(u) - 128;
    let e = i32::from(v) - 128;
    let clamp = |x: i32| u8::try_from(((x + 128) >> 8).clamp(0, 255)).unwrap_or(u8::MAX);
    [
        clamp(c + 409 * e),
        clamp(c - 100 * d - 208 * e),
        clamp(c + 516 * d),
    ]
}

/// A YUYV (YUY2) picture, `stride` bytes a row, as RGB; `None` when the buffer is short.
#[must_use]
pub fn yuyv_frame(data: &[u8], width: usize, height: usize, stride: usize) -> Option<Frame> {
    if width == 0 || height == 0 {
        return None;
    }
    let row_bytes = width.checked_mul(2)?;
    let stride = stride.max(row_bytes);
    if !width.is_multiple_of(2) || data.len() < stride.checked_mul(height - 1)? + row_bytes {
        return None;
    }
    let mut rgb = Vec::with_capacity(width * height * 3);
    for row in 0..height {
        let line = &data[row * stride..row * stride + row_bytes];
        for quad in line.as_chunks::<4>().0 {
            rgb.extend_from_slice(&yuv_to_rgb(quad[0], quad[1], quad[3]));
            rgb.extend_from_slice(&yuv_to_rgb(quad[2], quad[1], quad[3]));
        }
    }
    Frame::rgb(width, height, rgb)
}

/// An NV12 picture (a plane of brightness, then one of colour at half size), `stride` bytes a
/// row in both planes, as RGB; `None` when the buffer is short.
#[must_use]
pub fn nv12_frame(data: &[u8], width: usize, height: usize, stride: usize) -> Option<Frame> {
    if width == 0 || height == 0 {
        return None;
    }
    let stride = stride.max(width);
    let chroma = stride.checked_mul(height)?;
    let chroma_rows = height.div_ceil(2);
    if !width.is_multiple_of(2) || data.len() < chroma + stride * (chroma_rows - 1) + width {
        return None;
    }
    let mut rgb = Vec::with_capacity(width * height * 3);
    for row in 0..height {
        let luma = &data[row * stride..row * stride + width];
        let uv = &data[chroma + (row / 2) * stride..chroma + (row / 2) * stride + width];
        for (x, &y) in luma.iter().enumerate() {
            let pair = x & !1;
            rgb.extend_from_slice(&yuv_to_rgb(y, uv[pair], uv[pair + 1]));
        }
    }
    Frame::rgb(width, height, rgb)
}

/// A grey picture, `stride` bytes a row; `None` when the buffer is short.
#[must_use]
pub fn grey_frame(data: &[u8], width: usize, height: usize, stride: usize) -> Option<Frame> {
    if width == 0 || height == 0 {
        return None;
    }
    let stride = stride.max(width);
    if data.len() < stride.checked_mul(height - 1)? + width {
        return None;
    }
    let mut grey = Vec::with_capacity(width * height);
    for row in 0..height {
        grey.extend_from_slice(&data[row * stride..row * stride + width]);
    }
    Frame::grey(width, height, grey)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_frame_needs_exactly_its_pixels() {
        assert!(Frame::grey(2, 2, vec![0; 4]).is_some());
        assert!(Frame::grey(2, 2, vec![0; 5]).is_none());
        assert!(Frame::grey(0, 2, Vec::new()).is_none());
        assert!(Frame::rgb(2, 1, vec![0; 6]).is_some());
        assert!(Frame::rgb(2, 1, vec![0; 4]).is_none());
        assert!(Frame::rgb(usize::MAX, 2, Vec::new()).is_none());
    }

    #[test]
    fn the_brightness_of_colours_and_greys() {
        let frame = Frame::rgb(3, 1, vec![255, 255, 255, 0, 0, 0, 255, 0, 0])
            .unwrap_or_else(|| unreachable!());
        let luma = frame.luma();
        assert!(luma[0] >= 254 && luma[1] == 0, "{luma:?}");
        assert!((70..=80).contains(&luma[2]), "{luma:?}");
        let grey = Frame::grey(2, 1, vec![10, 200]).unwrap_or_else(|| unreachable!());
        assert_eq!(&*grey.luma(), [10, 200]);
        assert_eq!(&*grey.to_rgb(), [10, 10, 10, 200, 200, 200]);
    }

    #[test]
    fn camera_formats_turn_into_pictures_and_short_buffers_into_none() {
        // YUYV: white, black; one row with padding.
        let yuyv = [235, 128, 16, 128, 0, 0];
        let frame = yuyv_frame(&yuyv, 2, 1, 6).unwrap_or_else(|| unreachable!());
        assert_eq!(&*frame.to_rgb(), [255, 255, 255, 0, 0, 0]);
        assert!(yuyv_frame(&yuyv[..3], 2, 1, 4).is_none());
        // NV12, 2x2: brightness, then one colour pair.
        let nv12 = [235, 16, 16, 235, 128, 128];
        let frame = nv12_frame(&nv12, 2, 2, 2).unwrap_or_else(|| unreachable!());
        assert_eq!(&*frame.luma(), [255, 0, 0, 255]);
        assert!(nv12_frame(&nv12[..5], 2, 2, 2).is_none());
        // Grey with a row stride.
        let frame = grey_frame(&[1, 2, 9, 3, 4], 2, 2, 3).unwrap_or_else(|| unreachable!());
        assert_eq!(&*frame.luma(), [1, 2, 3, 4]);
        assert!(grey_frame(&[1, 2, 9, 3], 2, 2, 3).is_none());
    }

    #[test]
    fn offers_are_tried_from_the_nearest_size_on() {
        let offers = [
            ('a', (640, 480)),
            ('b', (1280, 720)),
            ('c', (1920, 1080)),
            ('d', (1280, 720)),
            ('e', (3840, 2160)),
            ('f', (0, 720)),
        ];
        let order = |rank: fn(&char) -> usize| -> String {
            by_distance(&offers, rank).iter().map(|o| o.0).collect()
        };
        assert_eq!(order(|_| 0), "bdca");
        assert_eq!(order(|f| usize::from(*f == 'b')), "dbca");
    }

    #[test]
    fn only_pictures_in_a_row_that_cannot_be_read_fail_the_camera() {
        let good = Frame::grey(1, 1, vec![0]);
        let mut bad = BadPictures::default();
        for _ in 1..BAD_IN_A_ROW {
            assert_eq!(bad.take(None), Ok(None));
        }
        assert_eq!(bad.take(good.clone()), Ok(good), "counted anew");
        for _ in 1..BAD_IN_A_ROW {
            assert_eq!(bad.take(None), Ok(None));
        }
        assert_eq!(bad.take(None).map_err(|e| e.trouble), Err(Trouble::Failed));
    }

    #[test]
    fn a_format_is_named_by_its_letters_or_its_number() {
        assert_eq!(fourcc_text(u32::from_le_bytes(*b"H264")), "H264");
        assert_eq!(fourcc_text(22), "0x00000016");
    }

    #[test]
    fn an_error_says_its_kind_and_the_systems_words() {
        let error = CameraError::new(Trouble::InUse, "EBUSY");
        assert_eq!(
            error.to_string(),
            "the camera is in use by another program (EBUSY)"
        );
    }
}
