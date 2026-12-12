//! Draws the Settings Sound tab with the Voice row in each of its states, headless with the
//! software renderer, at a phone width and two desktop widths, and writes PNG files into
//! `FENNECPACE_RENDER_DIR` (default: the system's temporary folder), to look at whether a
//! voice's name or a button is cut. Nothing is asserted: run with `--ignored`.

#![expect(
    clippy::expect_used,
    reason = "test code: a failed expectation is a failed test"
)]

use std::io::Write;
use std::path::Path;
use std::rc::Rc;

use fennecpace::ui::{AppWindow, Nav, Page, Settings};
use slint::platform::software_renderer::{
    MinimalSoftwareWindow, PremultipliedRgbaColor, RepaintBufferType,
};
use slint::platform::{Platform, WindowAdapter};
use slint::{ComponentHandle, LogicalSize, ModelRc, SharedString, VecModel};

const SIZES: [(u32, u32); 3] = [(360, 1500), (1545, 1100), (2560, 1100)];

/// Name, voice index, line, button.
const STATES: [(&str, i32, &str, &str); 8] = [
    ("kathleen", 0, "Built in", ""),
    (
        "joe-not-downloaded",
        4,
        "Not downloaded yet (63 MB). Until then: Kathleen",
        "Download",
    ),
    (
        "linda-downloading",
        1,
        "Downloading… 42%. Until then: Kathleen",
        "Cancel",
    ),
    ("joe-downloaded", 4, "Downloaded", "Remove"),
    ("system", 9, "The device's own speech", ""),
    (
        "linda-damaged",
        1,
        "The download was damaged; nothing was kept. Until then: System voice",
        "Download",
    ),
    // Android: Kathleen is downloaded there too.
    (
        "kathleen-not-downloaded",
        0,
        "Not downloaded yet (63 MB). Until then: System voice",
        "Download",
    ),
    ("kathleen-downloaded", 0, "Downloaded", "Remove"),
];

struct Headless(Rc<MinimalSoftwareWindow>);

impl Platform for Headless {
    fn create_window_adapter(&self) -> Result<Rc<dyn WindowAdapter>, slint::PlatformError> {
        Ok(Rc::clone(&self.0) as Rc<dyn WindowAdapter>)
    }
}

fn crc(bytes: &[u8]) -> u32 {
    let mut c = flate2::Crc::new();
    c.update(bytes);
    c.sum()
}

fn chunk(out: &mut Vec<u8>, kind: &[u8], data: &[u8]) {
    out.extend_from_slice(&u32::try_from(data.len()).expect("small").to_be_bytes());
    let mut body = kind.to_vec();
    body.extend_from_slice(data);
    out.extend_from_slice(&body);
    out.extend_from_slice(&crc(&body).to_be_bytes());
}

fn write_png(path: &Path, width: u32, height: u32, pixels: &[PremultipliedRgbaColor]) {
    let mut raw = Vec::with_capacity(pixels.len() * 3 + height as usize);
    for row in pixels.chunks(width as usize) {
        raw.push(0);
        for p in row {
            raw.extend_from_slice(&[p.red, p.green, p.blue]);
        }
    }
    let mut z = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::default());
    z.write_all(&raw).expect("compress");
    let data = z.finish().expect("compress");
    let mut out = b"\x89PNG\r\n\x1a\n".to_vec();
    let mut head = Vec::new();
    head.extend_from_slice(&width.to_be_bytes());
    head.extend_from_slice(&height.to_be_bytes());
    head.extend_from_slice(&[8, 2, 0, 0, 0]);
    chunk(&mut out, b"IHDR", &head);
    chunk(&mut out, b"IDAT", &data);
    chunk(&mut out, b"IEND", &[]);
    std::fs::write(path, out).expect("write png");
}

#[test]
#[ignore = "writes images to look at; run with --ignored"]
fn the_voice_row_in_every_state() {
    let out = std::env::var_os("FENNECPACE_RENDER_DIR")
        .map_or_else(std::env::temp_dir, std::path::PathBuf::from);
    std::fs::create_dir_all(&out).expect("folder");
    let window = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
    slint::platform::set_platform(Box::new(Headless(Rc::clone(&window)))).expect("platform");
    let app = AppWindow::new().expect("window");
    app.show().expect("shown");
    app.global::<Nav>().set_page(Page::Settings);
    let settings = app.global::<Settings>();
    settings.set_page_tab(1);
    settings.set_voice_cues(true);
    settings.set_voice_available(true);
    settings.set_voices_shown(true);
    settings.set_voice_test_enabled(true);
    let names: Vec<SharedString> = fennecpace::model::voices::VoiceChoice::ALL
        .into_iter()
        .map(|v| SharedString::from(v.label()))
        .collect();
    settings.set_voice_options(ModelRc::new(VecModel::from(names)));
    let groups: Vec<SharedString> = fennecpace::model::voices::VoiceChoice::ALL
        .into_iter()
        .map(|v| SharedString::from(v.group().label()))
        .collect();
    settings.set_voice_groups(ModelRc::new(VecModel::from(groups)));
    for (width, height) in SIZES {
        window.set_size(slint::PhysicalSize::new(width, height));
        app.window()
            .set_size(LogicalSize::new(width as f32, height as f32));
        for (name, index, status, action) in STATES {
            settings.set_voice_index(index);
            settings.set_voice_status(status.into());
            settings.set_voice_action(action.into());
            slint::platform::update_timers_and_animations();
            let mut pixels = vec![PremultipliedRgbaColor::default(); (width * height) as usize];
            window.request_redraw();
            window.draw_if_needed(|renderer| {
                renderer.render(&mut pixels, width as usize);
            });
            let path = out.join(format!("voice-row-{width}-{name}.png"));
            write_png(&path, width, height, &pixels);
            println!("{}", path.display());
        }
    }
}
