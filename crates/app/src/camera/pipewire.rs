//! Cameras that only PipeWire has (Linux): the built-in ones of newer notebooks, whose
//! `/dev/video*` nodes give raw sensor data that libcamera turns into pictures.
//!
//! Read through two programs of the system, so the build needs no library and the app starts
//! without them:
//!
//! - `pw-dump` (part of PipeWire) lists what PipeWire has, as JSON. Without it, or without a
//!   running PipeWire, there are no such cameras.
//! - `gst-launch-1.0` (GStreamer) with the element `pipewiresrc` (GStreamer's PipeWire plugin)
//!   writes the pictures to its output as RGB of one fixed size, row by row without padding.
//!   The size is asked of the camera ([`best_size`]): left alone, PipeWire takes the one
//!   nearest to 640 x 480, too coarse for a dense code.
//!   A camera whose programs are missing is listed all the same: opening it says what to
//!   install ([`Trouble::Programs`]).
//!
//! The camera is named to GStreamer by PipeWire's serial number, looked up at each opening, so
//! no name of a device ever reaches GStreamer's pipeline syntax.

use std::ffi::OsString;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdout, Command, Stdio};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::thread::JoinHandle;
use std::time::Duration;

use serde_json::Value;

use super::{CameraError, CameraInfo, Capture, Frame, LARGEST, Trouble};
use crate::programs;

/// Lists PipeWire's objects.
const DUMP: &str = "pw-dump";

/// Runs a GStreamer pipeline.
const LAUNCH: &str = "gst-launch-1.0";

/// What a camera's id starts with; the node's name follows, which stays the same from one
/// start of PipeWire to the next.
const PREFIX: &str = "pipewire:";

/// How long PipeWire may take to list its objects.
const DUMP_WAIT: Duration = Duration::from_secs(3);

/// How long a call for the next picture waits.
const FRAME_WAIT: Duration = Duration::from_millis(250);

/// The most of GStreamer's messages kept for the log.
const MESSAGE_BYTES: usize = 600;

/// `camera` is one of PipeWire's.
#[must_use]
pub fn owns(camera: &CameraInfo) -> bool {
    camera.id.starts_with(PREFIX)
}

/// A camera as PipeWire lists it.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Node {
    info: CameraInfo,
    /// PipeWire's number for it, valid until it goes away.
    serial: u64,
    /// The device numbers of the `/dev/video*` nodes behind it, as far as known.
    devices: Vec<u64>,
    /// The picture size to ask of it; `None` when it lists none.
    size: Option<Size>,
    /// How much PipeWire prefers it as the default: built-in ones with a known place (front,
    /// back) come before sensors without one, such as the infrared one for signing in.
    priority: u64,
}

/// Width and height.
type Size = (u32, u32);

/// The cameras of PipeWire.
#[derive(Debug, Clone)]
pub struct PipeWireCameras {
    /// Where the programs are looked for: a `PATH` value.
    path: Option<OsString>,
}

impl PipeWireCameras {
    /// With the programs in the folders of `path` (a `PATH` value).
    #[must_use]
    pub const fn new(path: Option<OsString>) -> Self {
        Self { path }
    }

    /// The cameras none of whose device numbers is in `taken` (those are read directly).
    #[must_use]
    pub fn list_without(&self, taken: &[u64]) -> Vec<CameraInfo> {
        self.nodes()
            .into_iter()
            .filter(|node| !node.devices.iter().any(|d| taken.contains(d)))
            .map(|node| node.info)
            .collect()
    }

    fn nodes(&self) -> Vec<Node> {
        self.dump().map(|text| nodes(&text)).unwrap_or_default()
    }

    /// What `pw-dump` writes; `None` without the program, or when it fails or takes too long.
    fn dump(&self) -> Option<Vec<u8>> {
        let mut child = command(&programs::find(self.path.as_deref(), DUMP)?)
            .stderr(Stdio::null())
            .spawn()
            .ok()?;
        let mut out = child.stdout.take()?;
        let (tx, rx) = mpsc::channel();
        let reader = std::thread::Builder::new()
            .name("fennecpace-pw-dump".to_owned())
            .spawn(move || {
                let mut text = Vec::new();
                if out.read_to_end(&mut text).is_ok() {
                    let _ = tx.send(text);
                }
            });
        let text = reader.ok().and_then(|_| rx.recv_timeout(DUMP_WAIT).ok());
        if text.is_none() {
            let _ = child.kill();
        }
        let status = child.wait().ok()?;
        text.filter(|_| status.success())
    }

    /// Starts `camera`.
    ///
    /// # Errors
    ///
    /// It is gone, or GStreamer is missing or cannot be started.
    pub fn open(&self, camera: &CameraInfo) -> Result<Box<dyn Capture>, CameraError> {
        let Some(node) = self.nodes().into_iter().find(|n| n.info.id == camera.id) else {
            return Err(CameraError::new(
                Trouble::NoCamera,
                "PipeWire does not list the camera any more",
            ));
        };
        let Some(program) = programs::find(self.path.as_deref(), LAUNCH) else {
            return Err(CameraError::new(
                Trouble::Programs,
                format!("no {LAUNCH} on PATH"),
            ));
        };
        Ok(Box::new(PipeWireCapture::new(
            program,
            node.serial,
            node.size,
        )?))
    }
}

/// The program at `program`, with its messages in English (they are read here) and its output piped.
fn command(program: &Path) -> Command {
    let mut command = Command::new(program);
    command
        .env("LC_ALL", "C")
        .stdin(Stdio::null())
        .stdout(Stdio::piped());
    command
}

/// The pipeline from the camera `serial`, asked for pictures of `asked`, to RGB pictures of
/// `shown` on the output. Pictures the app does not fetch in time are dropped; another shape
/// gets a border, not a distortion.
fn pipeline(serial: u64, asked: Option<Size>, (width, height): Size) -> Vec<String> {
    let asked = asked.map_or_else(String::new, |(w, h)| {
        format!("! video/x-raw,width={w},height={h}")
    });
    format!(
        "-q pipewiresrc target-object={serial} {asked} ! \
         queue leaky=downstream max-size-buffers=1 ! \
         videoconvert ! videoscale add-borders=true ! \
         video/x-raw,format=RGB,width={width},height={height},pixel-aspect-ratio=1/1 ! \
         fdsink fd=1 sync=false"
    )
    .split_whitespace()
    .map(str::to_owned)
    .collect()
}

/// The size to ask of a camera with these formats (`EnumFormat` in the output of `pw-dump`):
/// the largest within [`LARGEST`], else the smallest there is.
fn best_size(formats: &Value) -> Option<Size> {
    let sizes: Vec<Size> = formats
        .as_array()?
        .iter()
        .filter(|f| f["mediaSubtype"] == "raw")
        .flat_map(|f| offered(&f["size"]))
        .filter(|&(w, h)| w > 0 && h > 0)
        .collect();
    let area = |&(w, h): &Size| u64::from(w) * u64::from(h);
    sizes
        .iter()
        .filter(|(w, h)| *w <= LARGEST.0 && *h <= LARGEST.1)
        .max_by_key(|s| area(s))
        .or_else(|| sizes.iter().min_by_key(|s| area(s)))
        .copied()
}

/// The sizes a format offers: one, a list, or of a range the one nearest to [`LARGEST`].
fn offered(size: &Value) -> Vec<Size> {
    let read = |v: &Value| -> Option<Size> {
        Some((
            v["width"].as_u64()?.try_into().ok()?,
            v["height"].as_u64()?.try_into().ok()?,
        ))
    };
    if let Some(one) = read(size) {
        return vec![one];
    }
    let (Some(min), Some(max)) = (read(&size["min"]), read(&size["max"])) else {
        return size
            .as_object()
            .map(|list| list.values().filter_map(read).collect())
            .unwrap_or_default();
    };
    let step = read(&size["step"]).unwrap_or((1, 1));
    let nearest = |aim: u32, min: u32, max: u32, step: u32| {
        let over = aim.min(max).saturating_sub(min);
        min + over / step.max(1) * step.max(1)
    };
    vec![(
        nearest(LARGEST.0, min.0, max.0, step.0),
        nearest(LARGEST.1, min.1, max.1, step.1),
    )]
}

/// `size` made to fit [`LARGEST`] in its shape; that itself when none is known.
fn fitted(size: Option<Size>) -> Size {
    let Some((w, h)) = size else { return LARGEST };
    if w <= LARGEST.0 && h <= LARGEST.1 {
        return (w, h);
    }
    let (width, height) = (u64::from(w), u64::from(h));
    let (most_w, most_h) = (u64::from(LARGEST.0), u64::from(LARGEST.1));
    let scaled = if width * most_h > height * most_w {
        (most_w, height * most_w / width)
    } else {
        (width * most_h / height, most_h)
    };
    let side = |n: u64| u32::try_from(n.max(1)).unwrap_or(LARGEST.0);
    (side(scaled.0), side(scaled.1))
}

/// The cameras in the output of `pw-dump`, without those PipeWire itself reads through
/// Video4Linux2, the preferred ones first.
fn nodes(dump: &[u8]) -> Vec<Node> {
    let Ok(Value::Array(objects)) = serde_json::from_slice(dump) else {
        return Vec::new();
    };
    let props = |object: &'_ Value| object.pointer("/info/props").cloned().unwrap_or_default();
    let mut nodes: Vec<Node> = objects
        .iter()
        .filter_map(|object| {
            let node = props(object);
            if node["media.class"] != "Video/Source"
                || node["device.api"] == "v4l2"
                || node.get("api.v4l2.path").is_some()
            {
                return None;
            }
            let name = node["node.name"].as_str().filter(|n| !n.is_empty())?;
            let shown = node["node.description"]
                .as_str()
                .filter(|d| !d.trim().is_empty())
                .unwrap_or(name);
            let device = number(&node["device.id"])
                .and_then(|id| objects.iter().find(|o| number(&o["id"]) == Some(id)))
                .map(props)
                .unwrap_or_default();
            Some(Node {
                info: CameraInfo {
                    id: format!("{PREFIX}{name}"),
                    name: shown.to_owned(),
                },
                serial: number(&node["object.serial"])?,
                devices: [&node, &device]
                    .iter()
                    .flat_map(|p| numbers(&p["device.devids"]))
                    .collect(),
                size: object
                    .pointer("/info/params/EnumFormat")
                    .and_then(best_size),
                priority: number(&node["priority.session"]).unwrap_or(0),
            })
        })
        .collect();
    nodes.sort_by_key(|node| std::cmp::Reverse(node.priority));
    nodes
}

/// A number, written as one or as text.
fn number(value: &Value) -> Option<u64> {
    value
        .as_u64()
        .or_else(|| value.as_str().and_then(|s| s.trim().parse().ok()))
}

/// The numbers in a value: one, or text with any marks between several.
fn numbers(value: &Value) -> Vec<u64> {
    value.as_str().map_or_else(
        || value.as_u64().into_iter().collect(),
        |text| {
            text.split(|c: char| !c.is_ascii_digit())
                .filter_map(|n| n.parse().ok())
                .collect()
        },
    )
}

/// A running pipeline. The program is ended and waited for when this goes away.
struct PipeWireCapture {
    program: PathBuf,
    serial: u64,
    /// The size asked of the camera; `None` once it is left to PipeWire.
    asked: Option<Size>,
    shown: Size,
    run: Run,
    seen: bool,
}

/// The program and what reads its output.
struct Run {
    child: Child,
    frames: Receiver<Frame>,
    messages: Option<JoinHandle<String>>,
}

impl Run {
    fn start(
        program: &Path,
        serial: u64,
        asked: Option<Size>,
        shown: Size,
    ) -> Result<Self, CameraError> {
        let failed =
            |e: std::io::Error| CameraError::new(Trouble::Failed, format!("{LAUNCH}: {e}"));
        let mut child = command(program)
            .args(pipeline(serial, asked, shown))
            .stderr(Stdio::piped())
            .spawn()
            .map_err(failed)?;
        let out = child.stdout.take();
        let err = child.stderr.take();
        let (tx, frames) = mpsc::sync_channel(1);
        // Made first, so that the program is ended if a thread cannot be started.
        let mut run = Self {
            child,
            frames,
            messages: None,
        };
        if let Some(out) = out {
            std::thread::Builder::new()
                .name("fennecpace-pipewire".to_owned())
                .spawn(move || read_frames(out, shown, &tx))
                .map_err(failed)?;
        }
        if let Some(err) = err {
            let reader = std::thread::Builder::new()
                .name("fennecpace-gst-log".to_owned())
                .spawn(move || read_messages(err))
                .map_err(failed)?;
            run.messages = Some(reader);
        }
        Ok(run)
    }

    fn end(&mut self) {
        // Already gone or not: the wait reaps it either way.
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl Drop for Run {
    fn drop(&mut self) {
        self.end();
    }
}

impl PipeWireCapture {
    fn new(program: PathBuf, serial: u64, asked: Option<Size>) -> Result<Self, CameraError> {
        let shown = fitted(asked);
        Ok(Self {
            run: Run::start(&program, serial, asked, shown)?,
            program,
            serial,
            asked,
            shown,
            seen: false,
        })
    }

    /// Why the pictures ended.
    fn ended(&mut self) -> CameraError {
        self.run.end();
        let said = self
            .run
            .messages
            .take()
            .and_then(|reader| reader.join().ok())
            .unwrap_or_default();
        let trouble = if said.contains("no element") {
            Trouble::Programs
        } else if self.seen {
            Trouble::Lost
        } else {
            Trouble::Failed
        };
        let said = if said.is_empty() { "no message" } else { &said };
        CameraError::new(trouble, format!("{LAUNCH} ended: {said}"))
    }
}

/// Hands on whole pictures until the output ends or nobody takes them any more.
fn read_frames(mut out: ChildStdout, size: Size, frames: &mpsc::SyncSender<Frame>) {
    let (width, height) = (size.0 as usize, size.1 as usize);
    loop {
        let mut pixels = vec![0; width * height * 3];
        if out.read_exact(&mut pixels).is_err() {
            return;
        }
        let Some(frame) = Frame::rgb(width, height, pixels) else {
            return;
        };
        if frames.send(frame).is_err() {
            return;
        }
    }
}

/// The start of what the program says, on one line. Reads to the end, so that a talkative
/// program never waits for it.
fn read_messages(mut err: impl Read) -> String {
    let mut said = Vec::new();
    let mut part = [0; 1024];
    while let Ok(n) = err.read(&mut part) {
        if n == 0 {
            break;
        }
        let room = MESSAGE_BYTES.saturating_sub(said.len()).min(n);
        said.extend_from_slice(&part[..room]);
    }
    String::from_utf8_lossy(&said)
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

impl Capture for PipeWireCapture {
    fn size(&self) -> (usize, usize) {
        (self.shown.0 as usize, self.shown.1 as usize)
    }

    fn next_frame(&mut self) -> Result<Option<Frame>, CameraError> {
        match self.run.frames.recv_timeout(FRAME_WAIT) {
            Ok(frame) => {
                self.seen = true;
                Ok(Some(frame))
            }
            Err(RecvTimeoutError::Timeout) => Ok(None),
            Err(RecvTimeoutError::Disconnected) => {
                let error = self.ended();
                // It may not give the size it lists: once more with the size left to it.
                if error.trouble == Trouble::Failed && self.asked.take().is_some() {
                    self.run = Run::start(&self.program, self.serial, None, self.shown)?;
                    return Ok(None);
                }
                Err(error)
            }
        }
    }

    fn close(self: Box<Self>) {
        drop(self);
    }
}

#[cfg(test)]
mod tests {
    #![expect(
        clippy::expect_used,
        reason = "test code: a failed expectation is a failed test"
    )]

    use std::path::Path;
    use std::time::Instant;

    use super::*;
    use crate::programs::script;
    use crate::test_dir::temp_dir;

    /// A notebook's front camera through libcamera, a webcam PipeWire reads through
    /// Video4Linux2, a microphone, and an object without properties.
    const LISTED: &str = r#"[
      {"id": 0, "type": "PipeWire:Interface:Core", "info": {}},
      {"id": 40, "type": "PipeWire:Interface:Device", "info": {"props": {
        "device.api": "libcamera", "device.devids": "[ 20736, 20737 ]"}}},
      {"id": 51, "type": "PipeWire:Interface:Node", "info": {"props": {
        "media.class": "Video/Source", "node.name": "libcamera_input.front",
        "node.description": "Built-in Front Camera", "device.id": 40,
        "object.serial": 1051, "priority.session": 800},
        "params": {"EnumFormat": [{"mediaSubtype": "raw", "size":
          {"width": 640, "height": 360}}]}}},
      {"id": 52, "type": "PipeWire:Interface:Node", "info": {"props": {
        "media.class": "Video/Source", "node.name": "v4l2_input.usb", "device.api": "v4l2",
        "node.description": "Webcam", "object.serial": 1052}}},
      {"id": 53, "type": "PipeWire:Interface:Node", "info": {"props": {
        "media.class": "Audio/Source", "node.name": "mic", "object.serial": 1053}}}
    ]"#;

    fn front() -> CameraInfo {
        CameraInfo {
            id: "pipewire:libcamera_input.front".to_owned(),
            name: "Built-in Front Camera".to_owned(),
        }
    }

    /// Cameras whose `pw-dump` writes [`LISTED`]; `launch` is the body of `gst-launch-1.0`.
    fn cameras(launch: Option<&str>) -> PipeWireCameras {
        let dir = temp_dir("pipewire");
        script(&dir, DUMP, &format!("cat <<'END'\n{LISTED}\nEND"));
        if let Some(body) = launch {
            script(&dir, LAUNCH, body);
        }
        at(&dir)
    }

    fn at(dir: &Path) -> PipeWireCameras {
        PipeWireCameras::new(Some(dir.as_os_str().to_owned()))
    }

    /// The error of the first call that has one.
    fn error_of(capture: &mut dyn Capture) -> CameraError {
        let started = Instant::now();
        std::iter::from_fn(|| {
            (started.elapsed() < Duration::from_secs(10)).then(|| capture.next_frame())
        })
        .find_map(Result::err)
        .expect("an error")
    }

    #[test]
    fn only_cameras_that_are_not_read_directly_are_listed() {
        assert_eq!(cameras(None).list_without(&[]), [front()]);
        assert_eq!(cameras(None).list_without(&[1]), [front()]);
        // Its device is in the other list already.
        assert_eq!(cameras(None).list_without(&[20737]), []);
    }

    #[test]
    fn without_pipewire_there_are_no_such_cameras() {
        let dir = temp_dir("pipewire");
        assert_eq!(at(&dir).list_without(&[]), []);
        assert_eq!(PipeWireCameras::new(None).list_without(&[]), []);
        script(&dir, DUMP, "echo \"can't connect\" >&2; exit 1");
        assert_eq!(at(&dir).list_without(&[]), []);
        script(&dir, DUMP, "echo '[{'");
        assert_eq!(at(&dir).list_without(&[]), []);
    }

    #[test]
    fn a_list_that_does_not_come_is_not_waited_for() {
        let dir = temp_dir("pipewire");
        script(&dir, DUMP, "exec /bin/sleep 60");
        let started = Instant::now();
        assert_eq!(at(&dir).list_without(&[]), []);
        assert!(started.elapsed() < Duration::from_secs(30));
    }

    #[test]
    fn a_camera_without_a_description_has_its_node_name() {
        let listed = nodes(
            br#"[{"id":1,"info":{"props":{"media.class":"Video/Source","node.name":"cam",
                "object.serial":"7"}}},
                {"id":2,"info":{"props":{"media.class":"Video/Source","node.name":""}}}]"#,
        );
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].info.name, "cam");
        assert_eq!(listed[0].serial, 7);
    }

    #[test]
    fn the_pictures_come_whole_and_closing_ends_the_program() {
        let bytes = 640 * 360 * 3;
        // One picture and a half, then nothing more. The arguments must name the serial.
        let cameras = cameras(Some(&format!(
            "case \"$*\" in *target-object=1051*) ;; *) exit 9 ;; esac\n\
             /usr/bin/head -c {} /dev/zero\nexec /bin/sleep 60",
            bytes + bytes / 2
        )));
        let mut capture = cameras.open(&front()).expect("opens");
        assert_eq!(capture.size(), (640, 360));
        let started = Instant::now();
        let mut pictures = 0;
        while pictures == 0 && started.elapsed() < Duration::from_secs(10) {
            pictures += usize::from(capture.next_frame().expect("no error").is_some());
        }
        assert_eq!(pictures, 1);
        assert_eq!(capture.next_frame(), Ok(None), "half a picture is none");
        let started = Instant::now();
        capture.close();
        assert!(started.elapsed() < Duration::from_secs(30));
    }

    #[test]
    fn missing_programs_are_said() {
        let error = cameras(None).open(&front()).err().expect("refused");
        assert_eq!(error.trouble, Trouble::Programs);
        let cameras = cameras(Some(
            "echo 'WARNING: erroneous pipeline: no element \"pipewiresrc\"' >&2; exit 1",
        ));
        let mut capture = cameras.open(&front()).expect("starts");
        assert_eq!(error_of(&mut *capture).trouble, Trouble::Programs);
    }

    #[test]
    fn a_program_that_ends_says_whether_pictures_came() {
        let none = cameras(Some("echo 'stream error: no' >&2; exit 1"));
        let error = error_of(&mut *none.open(&front()).expect("starts"));
        assert_eq!(error.trouble, Trouble::Failed);
        assert!(error.detail.contains("stream error: no"), "{error}");
        let some = cameras(Some(&format!(
            "/usr/bin/head -c {} /dev/zero",
            640 * 360 * 3
        )));
        let error = error_of(&mut *some.open(&front()).expect("starts"));
        assert_eq!(error.trouble, Trouble::Lost);
    }

    #[test]
    fn a_size_the_camera_does_not_give_after_all_is_left_to_it() {
        let cameras = cameras(Some(&format!(
            "case \"$*\" in *\"target-object=1051 ! video/x-raw,width=640,height=360 !\"*)\n\
             echo 'not-negotiated' >&2; exit 1 ;; esac\n\
             /usr/bin/head -c {} /dev/zero\nexec /bin/sleep 60",
            640 * 360 * 3
        )));
        let mut capture = cameras.open(&front()).expect("opens");
        let started = Instant::now();
        let picture = std::iter::from_fn(|| {
            (started.elapsed() < Duration::from_secs(10)).then(|| capture.next_frame())
        })
        .find_map(|frame| frame.expect("no error"));
        assert!(picture.is_some());
    }

    #[test]
    fn the_largest_size_up_to_full_hd_is_asked_for() {
        let best = |sizes: &str| {
            let list = format!(r#"[{{"mediaSubtype": "raw", "size": {sizes}}}]"#);
            best_size(&serde_json::from_str(&list).expect("json"))
        };
        assert_eq!(best(r#"{"width": 640, "height": 480}"#), Some((640, 480)));
        let range = |min: &str, max: &str, step: &str| {
            best(&format!(
                r#"{{"default": {min}, "min": {min}, "max": {max}, "step": {step}}}"#
            ))
        };
        let size = |w: u32, h: u32| format!(r#"{{"width": {w}, "height": {h}}}"#);
        assert_eq!(
            range(&size(32, 32), &size(2592, 1944), &size(2, 2)),
            Some((1920, 1080))
        );
        assert_eq!(
            range(&size(32, 32), &size(1280, 720), &size(16, 16)),
            Some((1280, 720))
        );
        // A step that misses the aim stays below it; a step of nothing counts as one.
        assert_eq!(
            range(&size(100, 100), &size(4000, 4000), &size(300, 300)),
            Some((1900, 1000))
        );
        assert_eq!(
            range(&size(100, 100), &size(4000, 4000), &size(0, 0)),
            Some((1920, 1080))
        );
        assert_eq!(
            best(&format!(
                r#"{{"default": {}, "alt1": {}, "alt2": {}}}"#,
                size(640, 480),
                size(3840, 2160),
                size(1280, 720)
            )),
            Some((1280, 720))
        );
        assert_eq!(
            best(&size(2592, 1944)),
            Some((2592, 1944)),
            "only larger ones"
        );
        assert_eq!(best(&size(0, 0)), None);
        assert_eq!(best("null"), None);
        assert_eq!(best_size(&Value::Null), None);
    }

    #[test]
    fn a_larger_picture_is_made_to_fit_in_its_shape() {
        assert_eq!(fitted(Some((1920, 1080))), (1920, 1080));
        assert_eq!(fitted(Some((640, 480))), (640, 480));
        assert_eq!(fitted(Some((2592, 1944))), (1440, 1080));
        assert_eq!(fitted(Some((3840, 1080))), (1920, 540));
        assert_eq!(fitted(None), LARGEST);
    }

    #[test]
    fn a_sensor_without_a_place_comes_last() {
        let node = |name: &str, priority: &str| {
            format!(
                r#"{{"info":{{"props":{{"media.class":"Video/Source","node.name":"{name}",
                "object.serial":1{priority}}}}}}}"#
            )
        };
        let listed = nodes(
            format!(
                "[{},{},{},{}]",
                node("unknown", ""),
                node("infrared", r#","priority.session":700"#),
                node("back", r#","priority.session":"750""#),
                node("front", r#","priority.session":800"#)
            )
            .as_bytes(),
        );
        let names: Vec<_> = listed.iter().map(|n| n.info.name.as_str()).collect();
        assert_eq!(names, ["front", "back", "infrared", "unknown"]);
    }

    #[test]
    fn a_camera_that_went_away_is_not_started() {
        let gone = CameraInfo {
            id: "pipewire:other".to_owned(),
            name: "Other".to_owned(),
        };
        let error = cameras(Some("exit 0")).open(&gone).err().expect("refused");
        assert_eq!(error.trouble, Trouble::NoCamera);
    }

    #[test]
    fn long_messages_are_cut_and_put_on_one_line() {
        assert_eq!(read_messages(&b"a\n  b\n"[..]), "a b");
        let long = vec![b'x'; 5000];
        assert_eq!(read_messages(&long[..]).len(), MESSAGE_BYTES);
    }

    /// Against the PipeWire of this computer: `cargo test ... -- --ignored real_pipewire`.
    #[test]
    #[ignore = "needs a running PipeWire with a camera"]
    fn real_pipewire_gives_pictures() {
        let cameras = PipeWireCameras::new(std::env::var_os("PATH"));
        let list = cameras.list_without(&[]);
        println!("{list:?} {:?}", cameras.nodes());
        let mut capture = cameras
            .open(list.first().expect("a camera"))
            .expect("opens");
        let started = Instant::now();
        let mut pictures = 0;
        while pictures < 20 && started.elapsed() < Duration::from_secs(10) {
            if let Some(frame) = capture.next_frame().expect("no error") {
                pictures += 1;
                let luma = frame.luma();
                assert_ne!(luma.iter().min(), luma.iter().max(), "one plain colour");
            }
        }
        println!("{:?}", capture.size());
        capture.close();
        assert_eq!(pictures, 20);
    }
}
