//! Cameras on Linux: Video4Linux2 through its system calls, on 64-bit Linux.
//!
//! No library and no kernel headers at build time: the few structures and request numbers
//! used are written out below, as `linux/videodev2.h` defines them (their sizes are checked
//! when compiling). The cameras are the `/dev/video*` devices that capture video and stream;
//! the second node a USB camera brings (its metadata) is left out by that. The name is the
//! driver's ("Integrated Camera", "HD Pro Webcam C920").
//!
//! A camera is asked for its formats and sizes, and the one nearest to 1280x720 is taken (a
//! module of the densest code is about 5 pixels there when the code fills the picture's
//! height), uncompressed YUYV before Motion-JPEG at the same size; nothing above 1920x1080.
//! Four buffers are mapped from the driver; a picture is converted out of its buffer, which
//! goes straight back. Listing opens each device only to ask it (that switches no camera on).
//! A camera whose formats the app cannot read is listed only when there is no other, so that
//! opening it says why it cannot be used.
//!
//! Errors: `EBUSY` is another program streaming, `EACCES` the device's permissions (the user
//! is not in the group `video`, or the desktop's portal holds the camera), `ENODEV` a camera
//! gone.

#![allow(
    unsafe_code,
    reason = "Video4Linux2 is only reachable through ioctl and mmap on the device"
)]

use std::borrow::Cow;
use std::fs::{File, OpenOptions};
use std::os::fd::AsRawFd;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};

use super::{CameraError, CameraInfo, Cameras, Capture, Frame, Trouble};

// ------------------------------------------------------------------ the kernel's interface

const READ: u32 = 2;
const WRITE: u32 = 1;

/// A request number of the `'V'` family: `_IOC(dir, 'V', nr, size)`.
const fn request(dir: u32, nr: u32, size: usize) -> libc::Ioctl {
    #[allow(
        clippy::cast_possible_truncation,
        reason = "the structures are far below 2^14 bytes"
    )]
    let size = size as u32;
    ((dir << 30) | (size << 16) | ((b'V' as u32) << 8) | nr) as libc::Ioctl
}

#[repr(C)]
#[derive(Clone, Copy)]
struct Capability {
    driver: [u8; 16],
    card: [u8; 32],
    bus_info: [u8; 32],
    version: u32,
    capabilities: u32,
    device_caps: u32,
    reserved: [u32; 3],
}

#[repr(C)]
#[derive(Clone, Copy)]
struct FmtDesc {
    index: u32,
    kind: u32,
    flags: u32,
    description: [u8; 32],
    pixelformat: u32,
    mbus_code: u32,
    reserved: [u32; 3],
}

#[repr(C)]
#[derive(Clone, Copy)]
struct FrmSizeEnum {
    index: u32,
    pixel_format: u32,
    kind: u32,
    /// Discrete: width, height. Stepwise: min width, max width, step, min height, max
    /// height, step.
    data: [u32; 6],
    reserved: [u32; 2],
}

#[repr(C)]
#[derive(Clone, Copy)]
struct PixFormat {
    width: u32,
    height: u32,
    pixelformat: u32,
    field: u32,
    bytesperline: u32,
    sizeimage: u32,
    colorspace: u32,
    private: u32,
    flags: u32,
    ycbcr_enc: u32,
    quantization: u32,
    xfer_func: u32,
}

/// `struct v4l2_format`: the type, then a union of 200 bytes aligned for pointers.
#[repr(C, align(8))]
#[derive(Clone, Copy)]
struct Format {
    kind: u32,
    pad: u32,
    pix: PixFormat,
    rest: [u8; 200 - 48],
}

#[repr(C)]
#[derive(Clone, Copy)]
struct RequestBuffers {
    count: u32,
    kind: u32,
    memory: u32,
    capabilities: u32,
    flags: u8,
    reserved: [u8; 3],
}

#[repr(C)]
#[derive(Clone, Copy)]
struct Timecode {
    kind: u32,
    flags: u32,
    frames: u8,
    seconds: u8,
    minutes: u8,
    hours: u8,
    userbits: [u8; 4],
}

#[repr(C)]
#[derive(Clone, Copy)]
union BufferPlace {
    offset: u32,
    userptr: libc::c_ulong,
    planes: *mut libc::c_void,
    fd: i32,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct Buffer {
    index: u32,
    kind: u32,
    bytesused: u32,
    flags: u32,
    field: u32,
    timestamp: libc::timeval,
    timecode: Timecode,
    sequence: u32,
    memory: u32,
    m: BufferPlace,
    length: u32,
    reserved2: u32,
    request_fd: u32,
}

const _: () = {
    assert!(size_of::<Capability>() == 104);
    assert!(size_of::<FmtDesc>() == 64);
    assert!(size_of::<FrmSizeEnum>() == 44);
    assert!(size_of::<PixFormat>() == 48);
    assert!(size_of::<Format>() == 208);
    assert!(size_of::<RequestBuffers>() == 20);
    assert!(size_of::<Buffer>() == 88);
};

const QUERYCAP: libc::Ioctl = request(READ, 0, size_of::<Capability>());
const ENUM_FMT: libc::Ioctl = request(READ | WRITE, 2, size_of::<FmtDesc>());
const S_FMT: libc::Ioctl = request(READ | WRITE, 5, size_of::<Format>());
const REQBUFS: libc::Ioctl = request(READ | WRITE, 8, size_of::<RequestBuffers>());
const QUERYBUF: libc::Ioctl = request(READ | WRITE, 9, size_of::<Buffer>());
const QBUF: libc::Ioctl = request(READ | WRITE, 15, size_of::<Buffer>());
const DQBUF: libc::Ioctl = request(READ | WRITE, 17, size_of::<Buffer>());
const STREAMON: libc::Ioctl = request(WRITE, 18, size_of::<libc::c_int>());
const STREAMOFF: libc::Ioctl = request(WRITE, 19, size_of::<libc::c_int>());
const ENUM_FRAMESIZES: libc::Ioctl = request(READ | WRITE, 74, size_of::<FrmSizeEnum>());

const BUF_TYPE_VIDEO_CAPTURE: u32 = 1;
const MEMORY_MMAP: u32 = 1;
const FIELD_ANY: u32 = 0;
const CAP_VIDEO_CAPTURE: u32 = 0x0000_0001;
const CAP_STREAMING: u32 = 0x0400_0000;
/// The node is a raw part of a media pipeline that a library (libcamera) has to set up first, as
/// for the cameras of many newer notebooks. By itself it gives no picture.
const CAP_IO_MC: u32 = 0x2000_0000;
const CAP_DEVICE_CAPS: u32 = 0x8000_0000;
const FRMSIZE_DISCRETE: u32 = 1;

const fn fourcc(code: &[u8; 4]) -> u32 {
    (code[0] as u32) | ((code[1] as u32) << 8) | ((code[2] as u32) << 16) | ((code[3] as u32) << 24)
}

/// The formats read, in the order taken at the same size.
const YUYV: u32 = fourcc(b"YUYV");
const NV12: u32 = fourcc(b"NV12");
const GREY: u32 = fourcc(b"GREY");
const MJPEG: u32 = fourcc(b"MJPG");
const JPEG: u32 = fourcc(b"JPEG");
const FORMATS: [u32; 5] = [YUYV, NV12, GREY, MJPEG, JPEG];

/// Buffers shared with the driver.
const BUFFERS: u32 = 4;

/// How long a picture is waited for before the caller may look whether to stop.
const WAIT_MS: libc::c_int = 200;

/// A zeroed kernel structure.
fn zeroed<T: Copy>() -> T {
    // SAFETY: only used for the plain C structures above, for which all zero bits are valid
    // (integers, arrays of them, a null pointer in a union).
    unsafe { std::mem::zeroed() }
}

/// `ioctl(fd, request, arg)`, again after a signal; the error number otherwise.
fn ioctl<T>(file: &File, request: libc::Ioctl, arg: &mut T) -> Result<(), i32> {
    loop {
        // SAFETY: `arg` is a live, exclusively borrowed structure of the size encoded in
        // `request`; the kernel reads and writes only within it.
        let done = unsafe { libc::ioctl(file.as_raw_fd(), request, std::ptr::from_mut(arg)) };
        if done != -1 {
            return Ok(());
        }
        let errno = std::io::Error::last_os_error().raw_os_error().unwrap_or(0);
        if errno != libc::EINTR {
            return Err(errno);
        }
    }
}

/// What an error number means for the scanner.
fn trouble(errno: i32) -> Trouble {
    match errno {
        libc::EBUSY => Trouble::InUse,
        libc::EACCES | libc::EPERM => Trouble::Refused,
        libc::ENODEV | libc::ENXIO | libc::EIO | libc::ENOENT => Trouble::Lost,
        _ => Trouble::Failed,
    }
}

fn error(what: &str, errno: i32) -> CameraError {
    CameraError::new(
        trouble(errno),
        format!("{what}: {}", std::io::Error::from_raw_os_error(errno)),
    )
}

/// A NUL-terminated string of the driver.
fn text(bytes: &[u8]) -> String {
    let end = bytes.iter().position(|&b| b == 0).unwrap_or(bytes.len());
    String::from_utf8_lossy(&bytes[..end]).trim().to_owned()
}

fn open_device(path: &Path) -> std::io::Result<File> {
    OpenOptions::new()
        .read(true)
        .write(true)
        .custom_flags(libc::O_NONBLOCK | libc::O_CLOEXEC)
        .open(path)
}

// ------------------------------------------------------------------ listing

/// The `/dev/video*` devices, by number.
fn device_nodes() -> Vec<(u32, PathBuf)> {
    let mut nodes: Vec<(u32, PathBuf)> = std::fs::read_dir("/dev")
        .map(|entries| {
            entries
                .filter_map(Result::ok)
                .filter_map(|entry| {
                    let name = entry.file_name();
                    let number = name.to_str()?.strip_prefix("video")?.parse().ok()?;
                    Some((number, entry.path()))
                })
                .collect()
        })
        .unwrap_or_default();
    nodes.sort_unstable();
    nodes
}

/// What the kernel says about video device `number` without opening it: its name and its
/// index (0 for the first node of a camera).
fn sysfs(number: u32) -> (Option<String>, Option<u32>) {
    let dir = PathBuf::from(format!("/sys/class/video4linux/video{number}"));
    let read = |file: &str| {
        std::fs::read_to_string(dir.join(file))
            .ok()
            .map(|s| s.trim().to_owned())
    };
    (
        read("name").filter(|n| !n.is_empty()),
        read("index").and_then(|i| i.parse().ok()),
    )
}

/// The name of a device that captures video and streams, and whether it gives a format the app
/// reads; `None` for any other device.
fn capturing(file: &File) -> Option<(String, bool)> {
    let mut cap: Capability = zeroed();
    ioctl(file, QUERYCAP, &mut cap).ok()?;
    let caps = if cap.capabilities & CAP_DEVICE_CAPS == 0 {
        cap.capabilities
    } else {
        cap.device_caps
    };
    if !is_camera(caps) {
        return None;
    }
    // A device without any format is no camera (a USB camera's metadata).
    all_formats(file).next()?;
    Some((text(&cap.card), formats(file).next().is_some()))
}

/// Whether a node with these capabilities gives pictures by itself.
const fn is_camera(caps: u32) -> bool {
    const NEEDED: u32 = CAP_VIDEO_CAPTURE | CAP_STREAMING;
    caps & NEEDED == NEEDED && caps & CAP_IO_MC == 0
}

/// Every format of `file`.
fn all_formats(file: &File) -> impl Iterator<Item = u32> + '_ {
    (0..64).map_while(move |index| {
        let mut desc: FmtDesc = zeroed();
        desc.index = index;
        desc.kind = BUF_TYPE_VIDEO_CAPTURE;
        ioctl(file, ENUM_FMT, &mut desc).ok()?;
        Some(desc.pixelformat)
    })
}

/// The formats of `file` that the app reads.
fn formats(file: &File) -> impl Iterator<Item = u32> + '_ {
    all_formats(file).filter(|f| FORMATS.contains(f))
}

/// The cameras to list: those the app can read (or was not allowed to ask), and only without
/// any of them the first of the others, which says when opened why it cannot be used.
fn listed(mut cameras: Vec<CameraInfo>, unreadable: Vec<CameraInfo>) -> Vec<CameraInfo> {
    if cameras.is_empty() {
        cameras.extend(unreadable.into_iter().next());
    }
    cameras
}

/// The camera gives only these formats, none of which the app reads.
fn unreadable(formats: impl Iterator<Item = u32>) -> CameraError {
    let names: Vec<String> = formats.map(super::fourcc_text).collect();
    CameraError::new(
        Trouble::Format,
        format!("no format the app reads, only {}", names.join(", ")),
    )
}

/// The sizes `file` gives in `format`: the discrete ones, or the aimed size within a range.
fn sizes(file: &File, format: u32) -> Vec<(u32, u32)> {
    let mut out = Vec::new();
    for index in 0..256 {
        let mut size: FrmSizeEnum = zeroed();
        size.index = index;
        size.pixel_format = format;
        if ioctl(file, ENUM_FRAMESIZES, &mut size).is_err() {
            break;
        }
        if size.kind == FRMSIZE_DISCRETE {
            out.push((size.data[0], size.data[1]));
        } else {
            let [min_w, max_w, _, min_h, max_h, _] = size.data;
            out.push((
                super::AIM.0.clamp(min_w, max_w),
                super::AIM.1.clamp(min_h, max_h),
            ));
            break;
        }
    }
    out
}

/// The format and size to ask for: nearest to the size aimed at, the earlier format of
/// [`FORMATS`] at the same distance.
fn choose(offers: &[(u32, (u32, u32))]) -> Option<(u32, (u32, u32))> {
    super::by_distance(offers, |format| {
        FORMATS
            .iter()
            .position(|f| f == format)
            .unwrap_or(FORMATS.len())
    })
    .first()
    .copied()
}

/// The cameras of Video4Linux2.
#[derive(Debug, Clone, Copy, Default)]
pub struct V4l2Cameras;

impl Cameras for V4l2Cameras {
    fn list(&self) -> Result<Vec<CameraInfo>, CameraError> {
        let mut cameras = Vec::new();
        let mut others = Vec::new();
        for (number, path) in device_nodes() {
            let (name, index) = sysfs(number);
            let mut readable = true;
            let name = match open_device(&path) {
                Ok(file) => match capturing(&file) {
                    Some((card, reads)) => {
                        readable = reads;
                        name.unwrap_or(card)
                    }
                    None => continue,
                },
                // Not allowed to ask: the first node of a camera is listed all the same, so
                // that opening it says why it cannot be used.
                Err(error) if error.kind() == std::io::ErrorKind::PermissionDenied => {
                    if index.unwrap_or(0) != 0 {
                        continue;
                    }
                    name.unwrap_or_else(|| format!("Camera {number}"))
                }
                Err(_) => continue,
            };
            let camera = CameraInfo {
                id: path.to_string_lossy().into_owned(),
                name,
            };
            if readable {
                cameras.push(camera);
            } else {
                others.push(camera);
            }
        }
        Ok(listed(cameras, others))
    }

    fn open(&self, camera: &CameraInfo) -> Result<Box<dyn Capture>, CameraError> {
        let file = open_device(Path::new(&camera.id)).map_err(|e| {
            let errno = e.raw_os_error().unwrap_or(0);
            if errno == libc::ENOENT || errno == libc::ENODEV {
                CameraError::new(Trouble::NoCamera, format!("open: {e}"))
            } else {
                error("open", errno)
            }
        })?;
        V4l2Capture::start(file).map(|c| Box::new(c) as Box<dyn Capture>)
    }
}

// ------------------------------------------------------------------ capture

/// A buffer mapped from the driver.
struct Mapped {
    at: *mut libc::c_void,
    len: usize,
}

/// A streaming camera.
struct V4l2Capture {
    file: File,
    buffers: Vec<Mapped>,
    format: u32,
    width: usize,
    height: usize,
    stride: usize,
    streaming: bool,
    bad: super::BadPictures,
}

impl V4l2Capture {
    fn start(file: File) -> Result<Self, CameraError> {
        let offers: Vec<(u32, (u32, u32))> = formats(&file)
            .collect::<Vec<_>>()
            .into_iter()
            .flat_map(|format| {
                sizes(&file, format)
                    .into_iter()
                    .map(move |size| (format, size))
            })
            .collect();
        let (format, (width, height)) = choose(&offers)
            .or_else(|| formats(&file).next().map(|f| (f, super::AIM)))
            .ok_or_else(|| unreadable(all_formats(&file)))?;

        let mut fmt: Format = zeroed();
        fmt.kind = BUF_TYPE_VIDEO_CAPTURE;
        fmt.pix.width = width;
        fmt.pix.height = height;
        fmt.pix.pixelformat = format;
        fmt.pix.field = FIELD_ANY;
        ioctl(&file, S_FMT, &mut fmt).map_err(|e| error("set format", e))?;
        // The driver may have changed what was asked: its answer counts.
        let format = fmt.pix.pixelformat;
        if !FORMATS.contains(&format) {
            return Err(unreadable(std::iter::once(format)));
        }
        let (width, height) = (fmt.pix.width as usize, fmt.pix.height as usize);
        let stride = fmt.pix.bytesperline as usize;

        let mut req: RequestBuffers = zeroed();
        req.count = BUFFERS;
        req.kind = BUF_TYPE_VIDEO_CAPTURE;
        req.memory = MEMORY_MMAP;
        ioctl(&file, REQBUFS, &mut req).map_err(|e| error("request buffers", e))?;
        if req.count == 0 {
            return Err(CameraError::new(
                Trouble::Failed,
                "the driver gave no buffers",
            ));
        }
        let mut capture = Self {
            file,
            buffers: Vec::new(),
            format,
            width,
            height,
            stride,
            streaming: false,
            bad: super::BadPictures::default(),
        };
        for index in 0..req.count {
            let mut buf = capture.buffer(index);
            ioctl(&capture.file, QUERYBUF, &mut buf).map_err(|e| error("query buffer", e))?;
            let len = buf.length as usize;
            // SAFETY: the driver's buffer `index` at the offset it gave, mapped shared for
            // reading; unmapped in `drop`.
            let at = unsafe {
                libc::mmap(
                    std::ptr::null_mut(),
                    len,
                    libc::PROT_READ | libc::PROT_WRITE,
                    libc::MAP_SHARED,
                    capture.file.as_raw_fd(),
                    libc::off_t::from(buf.m.offset),
                )
            };
            if at == libc::MAP_FAILED {
                let errno = std::io::Error::last_os_error().raw_os_error().unwrap_or(0);
                return Err(error("map buffer", errno));
            }
            capture.buffers.push(Mapped { at, len });
            ioctl(&capture.file, QBUF, &mut buf).map_err(|e| error("queue buffer", e))?;
        }
        let mut kind = libc::c_int::try_from(BUF_TYPE_VIDEO_CAPTURE).unwrap_or(1);
        ioctl(&capture.file, STREAMON, &mut kind).map_err(|e| error("start streaming", e))?;
        capture.streaming = true;
        Ok(capture)
    }

    fn buffer(&self, index: u32) -> Buffer {
        let mut buf: Buffer = zeroed();
        buf.index = index;
        buf.kind = BUF_TYPE_VIDEO_CAPTURE;
        buf.memory = MEMORY_MMAP;
        buf
    }

    /// The picture in `data`, as the app reads it.
    fn convert(&self, data: &[u8]) -> Option<Frame> {
        let (width, height, stride) = (self.width, self.height, self.stride);
        match self.format {
            YUYV => super::yuyv_frame(data, width, height, stride),
            NV12 => super::nv12_frame(data, width, height, stride),
            GREY => super::grey_frame(data, width, height, stride),
            _ => jpeg(data, width, height),
        }
    }
}

/// Whether the JPEG `data` brings Huffman tables: a `DHT` segment before its first scan.
fn has_tables(data: &[u8]) -> bool {
    let mut rest = data.get(2..).unwrap_or_default();
    while let [0xff, marker, tail @ ..] = rest {
        match marker {
            0xc4 => return true,
            0xda => return false,
            // A fill byte before a marker.
            0xff => rest = &rest[1..],
            _ => {
                let [high, low, ..] = tail else {
                    return false;
                };
                let len = usize::from(u16::from_be_bytes([*high, *low]));
                rest = tail.get(len..).unwrap_or_default();
            }
        }
    }
    false
}

/// `data` as the decoder needs it: it fills in the standard's tables only for a picture that
/// is marked as Motion-JPEG (`AVI1`), which not every camera that leaves them out does.
fn with_tables(data: &[u8]) -> Cow<'_, [u8]> {
    match data {
        [0xff, 0xd8, rest @ ..] if !has_tables(data) => {
            Cow::Owned([b"\xff\xd8\xff\xe0\x00\x07AVI1\x00", rest].concat())
        }
        _ => Cow::Borrowed(data),
    }
}

/// A Motion-JPEG picture (tables the camera leaves out are the standard's) of the size agreed
/// with the driver, give or take a block: a broken header must not ask for a huge picture.
fn jpeg(data: &[u8], width: usize, height: usize) -> Option<Frame> {
    use zune_jpeg::JpegDecoder;
    use zune_jpeg::zune_core::bytestream::ZCursor;
    use zune_jpeg::zune_core::colorspace::ColorSpace;
    use zune_jpeg::zune_core::options::DecoderOptions;

    let options = DecoderOptions::default()
        .jpeg_set_out_colorspace(ColorSpace::RGB)
        .set_max_width(width.saturating_add(16))
        .set_max_height(height.saturating_add(16));
    let data = with_tables(data);
    let mut decoder = JpegDecoder::new_with_options(ZCursor::new(&*data), options);
    let pixels = decoder.decode().ok()?;
    let info = decoder.info()?;
    Frame::rgb(usize::from(info.width), usize::from(info.height), pixels)
}

impl Capture for V4l2Capture {
    fn size(&self) -> (usize, usize) {
        (self.width, self.height)
    }

    fn next_frame(&mut self) -> Result<Option<Frame>, CameraError> {
        let mut poll = libc::pollfd {
            fd: self.file.as_raw_fd(),
            events: libc::POLLIN,
            revents: 0,
        };
        // SAFETY: one live `pollfd`, counted as one.
        let ready = unsafe { libc::poll(&raw mut poll, 1, WAIT_MS) };
        if ready == -1 {
            let errno = std::io::Error::last_os_error().raw_os_error().unwrap_or(0);
            return if errno == libc::EINTR {
                Ok(None)
            } else {
                Err(error("wait", errno))
            };
        }
        if ready == 0 {
            return Ok(None);
        }
        if poll.revents & (libc::POLLERR | libc::POLLHUP | libc::POLLNVAL) != 0
            && poll.revents & libc::POLLIN == 0
        {
            return Err(CameraError::new(
                Trouble::Lost,
                "the device stopped answering",
            ));
        }
        let mut buf = self.buffer(0);
        match ioctl(&self.file, DQBUF, &mut buf) {
            Ok(()) => {}
            Err(libc::EAGAIN) => return Ok(None),
            Err(errno) => return Err(error("take picture", errno)),
        }
        let frame = self.buffers.get(buf.index as usize).and_then(|mapped| {
            let used = (buf.bytesused as usize).min(mapped.len);
            // SAFETY: the driver handed this mapped buffer back with `used` bytes written;
            // it is not written again before it is queued below.
            let data = unsafe { std::slice::from_raw_parts(mapped.at.cast::<u8>(), used) };
            self.convert(data)
        });
        ioctl(&self.file, QBUF, &mut buf).map_err(|e| error("queue buffer", e))?;
        self.bad.take(frame)
    }

    fn close(self: Box<Self>) {
        drop(self);
    }
}

impl Drop for V4l2Capture {
    fn drop(&mut self) {
        if self.streaming {
            let mut kind = libc::c_int::try_from(BUF_TYPE_VIDEO_CAPTURE).unwrap_or(1);
            let _ = ioctl(&self.file, STREAMOFF, &mut kind);
        }
        for mapped in self.buffers.drain(..) {
            // SAFETY: mapped in `start` with this length, unmapped once.
            unsafe {
                libc::munmap(mapped.at, mapped.len);
            }
        }
        // The buffers are given back; closing the file lets the camera go.
        let mut req: RequestBuffers = zeroed();
        req.kind = BUF_TYPE_VIDEO_CAPTURE;
        req.memory = MEMORY_MMAP;
        let _ = ioctl(&self.file, REQBUFS, &mut req);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_raw_node_of_a_media_pipeline_is_no_camera() {
        assert!(is_camera(CAP_VIDEO_CAPTURE | CAP_STREAMING));
        assert!(!is_camera(CAP_VIDEO_CAPTURE));
        assert!(!is_camera(CAP_STREAMING));
        assert!(!is_camera(CAP_VIDEO_CAPTURE | CAP_STREAMING | CAP_IO_MC));
    }

    #[test]
    fn the_request_numbers_are_the_kernels() {
        // From linux/videodev2.h on x86_64 and aarch64.
        assert_eq!(QUERYCAP, 0x8068_5600);
        assert_eq!(ENUM_FMT, 0xc040_5602);
        assert_eq!(S_FMT, 0xc0d0_5605);
        assert_eq!(REQBUFS, 0xc014_5608);
        assert_eq!(QUERYBUF, 0xc058_5609);
        assert_eq!(QBUF, 0xc058_560f);
        assert_eq!(DQBUF, 0xc058_5611);
        assert_eq!(STREAMON, 0x4004_5612);
        assert_eq!(STREAMOFF, 0x4004_5613);
        assert_eq!(ENUM_FRAMESIZES, 0xc02c_564a);
    }

    #[test]
    fn the_size_nearest_720p_is_taken_uncompressed_first_and_never_above_1080p() {
        let offers = [
            (YUYV, (640, 480)),
            (YUYV, (1280, 720)),
            (MJPEG, (1280, 720)),
            (MJPEG, (1920, 1080)),
            (MJPEG, (3840, 2160)),
        ];
        assert_eq!(choose(&offers), Some((YUYV, (1280, 720))));
        // Only small uncompressed pictures: the compressed 720p wins.
        let offers = [(YUYV, (640, 480)), (MJPEG, (1280, 720))];
        assert_eq!(choose(&offers), Some((MJPEG, (1280, 720))));
        // 1080p before 480p: more modules.
        let offers = [(YUYV, (640, 480)), (YUYV, (1920, 1080))];
        assert_eq!(choose(&offers), Some((YUYV, (1920, 1080))));
        assert_eq!(choose(&[(MJPEG, (3840, 2160))]), None);
        assert_eq!(choose(&[]), None);
    }

    #[test]
    fn a_camera_the_app_cannot_read_is_listed_only_without_another_and_says_its_formats() {
        let camera = |id: &str| CameraInfo {
            id: id.to_owned(),
            name: id.to_owned(),
        };
        let (a, b, c) = (camera("a"), camera("b"), camera("c"));
        assert_eq!(listed(vec![a.clone()], vec![b.clone()]), [a]);
        assert_eq!(listed(Vec::new(), vec![b.clone(), c]), [b]);
        assert_eq!(listed(Vec::new(), Vec::new()), []);
        let error = unreadable([fourcc(b"H264"), fourcc(b"HEVC")].into_iter());
        assert_eq!(error.trouble, Trouble::Format);
        assert_eq!(error.detail, "no format the app reads, only H264, HEVC");
    }

    /// A plain grey JPEG of `side` x `side` pixels without its Huffman tables, as webcams
    /// send them.
    fn grey_jpeg(side: u16) -> Vec<u8> {
        let [high, low] = side.to_be_bytes();
        let mut out = vec![0xff, 0xd8, 0xff, 0xdb, 0, 67, 0];
        out.extend([1; 64]);
        out.extend([
            0xff, 0xc0, 0, 11, 8, high, low, high, low, 1, 1, 0x11, 0, 0xff, 0xda, 0, 8, 1, 1, 0,
            0, 63, 0,
        ]);
        // Every block: no change of brightness (00), end of block (1010).
        let blocks = usize::from(side.div_ceil(8)).pow(2);
        out.extend([0x28, 0xa2, 0x8a].repeat(blocks.div_ceil(4)));
        out.extend([0xff, 0xd9]);
        out
    }

    #[test]
    fn huffman_tables_are_looked_for_before_the_scan_only() {
        assert!(has_tables(&[
            0xff, 0xd8, 0xff, 0xfe, 0, 3, 9, 0xff, 0xff, 0xc4
        ]));
        // After the scan, inside another segment, cut short, or with a length of 0.
        for none in [
            &[0xff, 0xd8, 0xff, 0xda, 0, 2, 0xff, 0xc4][..],
            &[0xff, 0xd8, 0xff, 0xfe, 0, 4, 0xff, 0xc4],
            &[0xff, 0xd8, 0xff, 0xfe, 0],
            &[0xff, 0xd8, 0xff, 0xfe, 0, 0, 0xff, 0xc4],
            &[0xff],
            &[],
        ] {
            assert!(!has_tables(none), "{none:x?}");
        }
    }

    #[test]
    fn a_jpeg_far_larger_than_agreed_is_not_unpacked() {
        let picture = grey_jpeg(64);
        let size = |f: Frame| (f.width(), f.height());
        assert_eq!(jpeg(&picture, 64, 64).map(size), Some((64, 64)));
        assert_eq!(jpeg(&picture, 48, 48).map(size), Some((64, 64)));
        assert_eq!(jpeg(&picture, 47, 64), None);
        assert_eq!(jpeg(&picture, 64, 47), None);
        assert_eq!(jpeg(b"", 64, 64), None);
    }

    #[test]
    fn error_numbers_name_the_trouble() {
        assert_eq!(trouble(libc::EBUSY), Trouble::InUse);
        assert_eq!(trouble(libc::EACCES), Trouble::Refused);
        assert_eq!(trouble(libc::ENODEV), Trouble::Lost);
        assert_eq!(trouble(libc::EINVAL), Trouble::Failed);
        assert_eq!(text(b"Webcam C920\0\0junk"), "Webcam C920");
    }

    #[test]
    fn listing_on_a_machine_without_a_camera_finds_none_and_does_not_fail() {
        // This box has no camera; a machine with one lists it. Either way no error.
        let listed = V4l2Cameras.list();
        assert!(listed.is_ok(), "{listed:?}");
    }
}
