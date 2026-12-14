//! The scanner's sheet in the window (`CameraScan` in `globals.slint`): the state is set and
//! the newest picture drawn on the UI thread, asked from the camera thread. A picture that
//! comes while the last is still waiting to be drawn is dropped, so pictures never queue up.
//! The picture is shown as the camera takes it, not mirrored (see `camera-view.slint`).

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use slint::{
    ComponentHandle, Image, ModelRc, Rgb8Pixel, SharedPixelBuffer, SharedString, VecModel,
};

use super::{DesktopScanner, ScanSheet, SheetState};
use crate::camera::Frame;
use crate::ui::{AppWindow, CameraScan};

/// Pictures wider than this are halved for the screen: the frame is never wider, and
/// drawing a smaller picture costs less.
const SHOWN_WIDTH: usize = 960;

/// The sheet of `window`.
pub struct SlintSheet {
    window: slint::Weak<AppWindow>,
    drawing: Arc<AtomicBool>,
}

impl SlintSheet {
    /// The sheet of `window`.
    #[must_use]
    pub fn new(window: &AppWindow) -> Self {
        Self {
            window: window.as_weak(),
            drawing: Arc::new(AtomicBool::new(false)),
        }
    }
}

impl ScanSheet for SlintSheet {
    fn show(&self, state: &SheetState) {
        let state = state.clone();
        let window = self.window.clone();
        let _ = slint::invoke_from_event_loop(move || {
            let Some(window) = window.upgrade() else {
                return;
            };
            let sheet = window.global::<CameraScan>();
            sheet.set_status(SharedString::from(state.status.as_str()));
            sheet.set_trouble(state.trouble);
            sheet.set_live(state.live);
            let names: Vec<SharedString> = state.cameras.iter().map(SharedString::from).collect();
            sheet.set_cameras(ModelRc::new(VecModel::from(names)));
            sheet.set_camera(i32::try_from(state.camera).unwrap_or(0));
            if !state.open || !state.live {
                sheet.set_picture(Image::default());
            }
            sheet.set_open(state.open);
        });
    }

    fn picture(&self, frame: &Frame) {
        if self.drawing.swap(true, Ordering::AcqRel) {
            return;
        }
        let (width, height, rgb) = shown(frame);
        let buffer = SharedPixelBuffer::<Rgb8Pixel>::clone_from_slice(
            &rgb,
            u32::try_from(width).unwrap_or(0),
            u32::try_from(height).unwrap_or(0),
        );
        let window = self.window.clone();
        let drawing = Arc::clone(&self.drawing);
        let drawn = slint::invoke_from_event_loop(move || {
            if let Some(window) = window.upgrade() {
                let sheet = window.global::<CameraScan>();
                if sheet.get_open() && sheet.get_live() {
                    sheet.set_picture(Image::from_rgb8(buffer));
                }
            }
            drawing.store(false, Ordering::Release);
        });
        if drawn.is_err() {
            self.drawing.store(false, Ordering::Release);
        }
    }
}

/// The picture as drawn: halved (each pixel the mean of four) while wider than
/// [`SHOWN_WIDTH`].
fn shown(frame: &Frame) -> (usize, usize, Vec<u8>) {
    let (mut width, mut height) = (frame.width(), frame.height());
    let mut rgb = frame.to_rgb().into_owned();
    while width > SHOWN_WIDTH && height >= 2 {
        let (w, h) = (width / 2, height / 2);
        let mut half = Vec::with_capacity(w * h * 3);
        for y in 0..h {
            for x in 0..w {
                for c in 0..3 {
                    let at = |xx: usize, yy: usize| u32::from(rgb[(yy * width + xx) * 3 + c]);
                    let sum = at(2 * x, 2 * y)
                        + at(2 * x + 1, 2 * y)
                        + at(2 * x, 2 * y + 1)
                        + at(2 * x + 1, 2 * y + 1);
                    half.push(u8::try_from(sum / 4).unwrap_or(u8::MAX));
                }
            }
        }
        (width, height, rgb) = (w, h, half);
    }
    (width, height, rgb)
}

/// Cancel, Escape and the chooser of `window`'s sheet go to `scanner`.
pub fn wire(window: &AppWindow, scanner: &DesktopScanner) {
    let sheet = window.global::<CameraScan>();
    let s = scanner.clone();
    sheet.on_cancel(move || s.cancel());
    let s = scanner.clone();
    sheet.on_escape(move || s.escape());
    let s = scanner.clone();
    sheet.on_choose_camera(move |index| {
        if let Ok(index) = usize::try_from(index) {
            s.choose(index);
        }
    });
}

/// Connects `scanner` to `window`: its sheet, its buttons and the way to the controller.
pub fn connect(window: &AppWindow, scanner: &DesktopScanner, door: crate::ScanDoor) {
    wire(window, scanner);
    scanner.connect(Arc::new(SlintSheet::new(window)), door);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_wide_picture_is_halved_for_the_screen_and_a_small_one_kept() {
        let frame = Frame::grey(1280, 720, vec![100; 1280 * 720]).unwrap_or_else(|| unreachable!());
        let (w, h, rgb) = shown(&frame);
        assert_eq!((w, h, rgb.len()), (640, 360, 640 * 360 * 3));
        assert!(rgb.iter().all(|&v| v == 100));
        let frame = Frame::grey(640, 480, vec![7; 640 * 480]).unwrap_or_else(|| unreachable!());
        assert_eq!(shown(&frame).0, 640);
    }
}
