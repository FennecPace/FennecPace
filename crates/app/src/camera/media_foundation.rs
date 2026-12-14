//! Cameras on Windows: Media Foundation, through the `windows` crate the app already uses.
//!
//! The cameras are the video capture devices Media Foundation lists, by their friendly name;
//! one is found again by its symbolic link. Started, its source reader is asked for the native
//! size nearest to 1280x720 and to hand pictures over as NV12 (advanced video processing
//! turns Motion-JPEG or YUY2 into it), read one after another on the scanner's thread.
//!
//! Every call runs on the thread that listed or started the camera, which has COM (the
//! multithreaded apartment) and Media Foundation started for as long as it needs them.
//!
//! Errors: `E_ACCESSDENIED` is the privacy setting (Settings, Privacy & security, Camera);
//! a failed start of streaming or a preempted device is another program holding the camera;
//! an invalidated device is one unplugged or switched off.

#![allow(
    unsafe_code,
    reason = "Media Foundation is only reachable through COM calls"
)]

use std::marker::PhantomData;

use windows::Win32::Media::MediaFoundation::{
    IMF2DBuffer, IMFActivate, IMFAttributes, IMFMediaSource, IMFSourceReader,
    MF_DEVSOURCE_ATTRIBUTE_FRIENDLY_NAME, MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE,
    MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE_VIDCAP_GUID,
    MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE_VIDCAP_SYMBOLIC_LINK, MF_E_HW_MFT_FAILED_START_STREAMING,
    MF_E_NO_MORE_TYPES, MF_E_VIDEO_RECORDING_DEVICE_INVALIDATED,
    MF_E_VIDEO_RECORDING_DEVICE_PREEMPTED, MF_MT_DEFAULT_STRIDE, MF_MT_FRAME_SIZE,
    MF_MT_MAJOR_TYPE, MF_MT_SUBTYPE, MF_SOURCE_READER_ALL_STREAMS,
    MF_SOURCE_READER_ENABLE_ADVANCED_VIDEO_PROCESSING, MF_SOURCE_READER_FIRST_VIDEO_STREAM,
    MF_SOURCE_READERF_CURRENTMEDIATYPECHANGED, MF_SOURCE_READERF_ENDOFSTREAM,
    MF_SOURCE_READERF_ERROR, MF_VERSION, MFCreateAttributes, MFCreateMediaType,
    MFCreateSourceReaderFromMediaSource, MFEnumDeviceSources, MFMediaType_Video, MFSTARTUP_FULL,
    MFShutdown, MFStartup, MFVideoFormat_NV12,
};
use windows::Win32::System::Com::{
    COINIT_MULTITHREADED, CoInitializeEx, CoTaskMemFree, CoUninitialize,
};
use windows::core::{GUID, HRESULT, Interface, PWSTR};

use super::{CameraError, CameraInfo, Cameras, Capture, Frame, Trouble};

/// `E_ACCESSDENIED`: the privacy setting does not let desktop apps use the camera.
const ACCESS_DENIED: HRESULT = HRESULT(0x8007_0005_u32.cast_signed());
/// `HRESULT_FROM_WIN32(ERROR_SHARING_VIOLATION)`: another program has the camera.
const SHARING_VIOLATION: HRESULT = HRESULT(0x8007_0020_u32.cast_signed());
/// `HRESULT_FROM_WIN32(ERROR_DEVICE_REMOVED)` and `ERROR_DEVICE_NOT_CONNECTED`.
const DEVICE_REMOVED: HRESULT = HRESULT(0x8007_0651_u32.cast_signed());
const NOT_CONNECTED: HRESULT = HRESULT(0x8007_048F_u32.cast_signed());
/// `MF_E_SHUTDOWN`: the source was shut down under the reader (the device went away).
const SHUT_DOWN: HRESULT = HRESULT(0xC00D_3E85_u32.cast_signed());

/// What an error of Media Foundation means for the scanner.
fn trouble(code: HRESULT) -> Trouble {
    match code {
        ACCESS_DENIED => Trouble::Refused,
        MF_E_HW_MFT_FAILED_START_STREAMING
        | MF_E_VIDEO_RECORDING_DEVICE_PREEMPTED
        | SHARING_VIOLATION => Trouble::InUse,
        MF_E_VIDEO_RECORDING_DEVICE_INVALIDATED | DEVICE_REMOVED | NOT_CONNECTED | SHUT_DOWN => {
            Trouble::Lost
        }
        _ => Trouble::Failed,
    }
}

fn error(what: &str) -> impl Fn(windows::core::Error) -> CameraError + '_ {
    move |e| {
        CameraError::new(
            trouble(e.code()),
            format!("{what}: {:#010x} {}", e.code().0, e.message()),
        )
    }
}

/// COM and Media Foundation started on this thread; both stopped again when dropped, on the
/// same thread (not `Send`).
struct Started(PhantomData<*const ()>);

impl Started {
    fn new() -> Result<Self, CameraError> {
        // SAFETY: no pointers; balanced in `drop` on this thread.
        unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }
            .ok()
            .map_err(error("COM"))?;
        // SAFETY: plain call; balanced by `MFShutdown` in `drop`.
        if let Err(e) = unsafe { MFStartup(MF_VERSION, MFSTARTUP_FULL) } {
            // SAFETY: balances the `CoInitializeEx` above.
            unsafe { CoUninitialize() };
            return Err(error("Media Foundation")(e));
        }
        Ok(Self(PhantomData))
    }
}

impl Drop for Started {
    fn drop(&mut self) {
        // SAFETY: balance `new` on the same thread, after every object of it was released
        // (field order of the users).
        unsafe {
            let _ = MFShutdown();
            CoUninitialize();
        }
    }
}

/// The video capture devices, as activation objects.
fn devices() -> Result<Vec<IMFActivate>, CameraError> {
    let mut attributes: Option<IMFAttributes> = None;
    // SAFETY: Media Foundation is started on this thread; the out pointers are live locals,
    // and the array it hands back is freed once its entries were taken out.
    unsafe {
        MFCreateAttributes(&raw mut attributes, 1).map_err(error("attributes"))?;
        let attributes =
            attributes.ok_or_else(|| CameraError::new(Trouble::Failed, "no attributes"))?;
        attributes
            .SetGUID(
                &MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE,
                &MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE_VIDCAP_GUID,
            )
            .map_err(error("attributes"))?;
        let mut list: *mut Option<IMFActivate> = std::ptr::null_mut();
        let mut count = 0_u32;
        MFEnumDeviceSources(&attributes, &raw mut list, &raw mut count)
            .map_err(error("list cameras"))?;
        let mut out = Vec::new();
        if !list.is_null() {
            for index in 0..count as usize {
                if let Some(device) = (*list.add(index)).take() {
                    out.push(device);
                }
            }
            CoTaskMemFree(Some(list.cast_const().cast()));
        }
        Ok(out)
    }
}

/// A string attribute of `device`.
fn string(device: &IMFActivate, key: &GUID) -> Option<String> {
    let mut value = PWSTR::null();
    let mut len = 0_u32;
    // SAFETY: the string is allocated by Media Foundation, read once and freed.
    unsafe {
        device
            .GetAllocatedString(key, &raw mut value, &raw mut len)
            .ok()?;
        let text = value.to_string().ok();
        CoTaskMemFree(Some(value.0.cast_const().cast()));
        text
    }
}

/// The cameras of Media Foundation.
#[derive(Debug, Clone, Copy, Default)]
pub struct MfCameras;

impl Cameras for MfCameras {
    fn list(&self) -> Result<Vec<CameraInfo>, CameraError> {
        let started = Started::new()?;
        let cameras = devices()?
            .iter()
            .enumerate()
            .filter_map(|(index, device)| {
                let id = string(
                    device,
                    &MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE_VIDCAP_SYMBOLIC_LINK,
                )?;
                let name = string(device, &MF_DEVSOURCE_ATTRIBUTE_FRIENDLY_NAME)
                    .unwrap_or_else(|| format!("Camera {}", index + 1));
                Some(CameraInfo { id, name })
            })
            .collect();
        drop(started);
        Ok(cameras)
    }

    fn open(&self, camera: &CameraInfo) -> Result<Box<dyn Capture>, CameraError> {
        let started = Started::new()?;
        let device = devices()?
            .into_iter()
            .find(|d| {
                string(d, &MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE_VIDCAP_SYMBOLIC_LINK).as_deref()
                    == Some(camera.id.as_str())
            })
            .ok_or_else(|| CameraError::new(Trouble::NoCamera, "no longer listed"))?;
        MfCapture::start(device, started).map(|c| Box::new(c) as Box<dyn Capture>)
    }
}

/// The first video stream of a source reader.
const STREAM: u32 = MF_SOURCE_READER_FIRST_VIDEO_STREAM.0.cast_unsigned();

/// Width and height packed as Media Foundation keeps them.
const fn unpack(size: u64) -> (u32, u32) {
    #[allow(
        clippy::cast_possible_truncation,
        reason = "the two halves of the packed size"
    )]
    ((size >> 32) as u32, size as u32)
}

/// A started camera. Fields drop in order: the reader, the source, the device, then Media
/// Foundation and COM.
struct MfCapture {
    reader: IMFSourceReader,
    source: IMFMediaSource,
    device: IMFActivate,
    width: usize,
    height: usize,
    stride: usize,
    _started: Started,
}

impl MfCapture {
    fn start(device: IMFActivate, started: Started) -> Result<Self, CameraError> {
        // SAFETY: COM calls on objects made on this thread; out pointers are live locals.
        unsafe {
            let source: IMFMediaSource = device.ActivateObject().map_err(error("start"))?;
            let mut attributes: Option<IMFAttributes> = None;
            MFCreateAttributes(&raw mut attributes, 1).map_err(error("attributes"))?;
            let attributes =
                attributes.ok_or_else(|| CameraError::new(Trouble::Failed, "no attributes"))?;
            attributes
                .SetUINT32(&MF_SOURCE_READER_ENABLE_ADVANCED_VIDEO_PROCESSING, 1)
                .map_err(error("attributes"))?;
            let reader = MFCreateSourceReaderFromMediaSource(&source, &attributes)
                .map_err(error("reader"))?;
            let _ =
                reader.SetStreamSelection(MF_SOURCE_READER_ALL_STREAMS.0.cast_unsigned(), false);
            reader
                .SetStreamSelection(STREAM, true)
                .map_err(error("select stream"))?;

            // The native size nearest to the one aimed at.
            let mut offers = Vec::new();
            for index in 0..512 {
                match reader.GetNativeMediaType(STREAM, index) {
                    Ok(kind) => {
                        if let Ok(size) = kind.GetUINT64(&MF_MT_FRAME_SIZE) {
                            offers.push((index, unpack(size)));
                        }
                    }
                    Err(e) if e.code() == MF_E_NO_MORE_TYPES => break,
                    Err(e) => return Err(error("formats")(e)),
                }
            }
            if let Some((index, _)) = super::nearest(&offers, |_| 0) {
                let native = reader
                    .GetNativeMediaType(STREAM, index)
                    .map_err(error("formats"))?;
                reader
                    .SetCurrentMediaType(STREAM, None, &native)
                    .map_err(error("set format"))?;
            }
            let current = reader
                .GetCurrentMediaType(STREAM)
                .map_err(error("format"))?;
            let size = current
                .GetUINT64(&MF_MT_FRAME_SIZE)
                .map_err(error("size"))?;

            // Pictures as NV12, converted by the reader where the camera gives another format.
            let wanted = MFCreateMediaType().map_err(error("media type"))?;
            wanted
                .SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)
                .map_err(error("media type"))?;
            wanted
                .SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_NV12)
                .map_err(error("media type"))?;
            wanted
                .SetUINT64(&MF_MT_FRAME_SIZE, size)
                .map_err(error("media type"))?;
            reader
                .SetCurrentMediaType(STREAM, None, &wanted)
                .map_err(error("set output format"))?;
            let mut capture = Self {
                reader,
                source,
                device,
                width: 0,
                height: 0,
                stride: 0,
                _started: started,
            };
            capture.read_size()?;
            Ok(capture)
        }
    }

    /// The size of the pictures the reader gives now.
    fn read_size(&mut self) -> Result<(), CameraError> {
        // SAFETY: COM calls on the reader of this thread.
        unsafe {
            let current = self
                .reader
                .GetCurrentMediaType(STREAM)
                .map_err(error("format"))?;
            let (width, height) = unpack(
                current
                    .GetUINT64(&MF_MT_FRAME_SIZE)
                    .map_err(error("size"))?,
            );
            self.width = width as usize;
            self.height = height as usize;
            self.stride = current
                .GetUINT32(&MF_MT_DEFAULT_STRIDE)
                .ok()
                .map_or(self.width, |s| s.cast_signed().unsigned_abs() as usize);
        }
        Ok(())
    }
}

impl Capture for MfCapture {
    fn size(&self) -> (usize, usize) {
        (self.width, self.height)
    }

    fn next_frame(&mut self) -> Result<Option<Frame>, CameraError> {
        let mut flags = 0_u32;
        let mut sample = None;
        // SAFETY: synchronous read on this thread; out pointers are live locals.
        unsafe {
            self.reader
                .ReadSample(
                    STREAM,
                    0,
                    None,
                    Some(&raw mut flags),
                    None,
                    Some(&raw mut sample),
                )
                .map_err(error("read"))?;
        }
        let flag = |f: i32| flags & f.cast_unsigned() != 0;
        if flag(MF_SOURCE_READERF_ERROR.0) || flag(MF_SOURCE_READERF_ENDOFSTREAM.0) {
            return Err(CameraError::new(
                Trouble::Lost,
                format!("stream flags {flags:#x}"),
            ));
        }
        if flag(MF_SOURCE_READERF_CURRENTMEDIATYPECHANGED.0) {
            self.read_size()?;
        }
        let Some(sample) = sample else {
            return Ok(None);
        };
        let (width, height) = (self.width, self.height);
        // SAFETY: the buffer is locked while its bytes are read, then unlocked; the pitch and
        // length come from the lock.
        unsafe {
            let buffer = sample
                .ConvertToContiguousBuffer()
                .map_err(error("picture"))?;
            if let Ok(two) = buffer.cast::<IMF2DBuffer>() {
                let mut line = std::ptr::null_mut();
                let mut pitch = 0_i32;
                two.Lock2D(&raw mut line, &raw mut pitch)
                    .map_err(error("picture"))?;
                let frame = usize::try_from(pitch).ok().and_then(|pitch| {
                    let data =
                        std::slice::from_raw_parts(line, pitch * (height + height.div_ceil(2)));
                    super::nv12_frame(data, width, height, pitch)
                });
                let _ = two.Unlock2D();
                Ok(frame)
            } else {
                let mut start = std::ptr::null_mut();
                let mut len = 0_u32;
                buffer
                    .Lock(&raw mut start, None, Some(&raw mut len))
                    .map_err(error("picture"))?;
                let data = std::slice::from_raw_parts(start, len as usize);
                let frame = super::nv12_frame(data, width, height, self.stride);
                let _ = buffer.Unlock();
                Ok(frame)
            }
        }
    }

    fn close(self: Box<Self>) {
        drop(self);
    }
}

impl Drop for MfCapture {
    fn drop(&mut self) {
        // SAFETY: shutting down the objects of this thread; the camera's light goes off.
        unsafe {
            let _ = self.source.Shutdown();
            let _ = self.device.ShutdownObject();
        }
    }
}
