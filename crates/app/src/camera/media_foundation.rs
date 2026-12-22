//! Cameras on Windows: Media Foundation, through the `windows` crate the app already uses.
//!
//! The cameras are the video capture devices Media Foundation lists, by their friendly name;
//! one is found again by its symbolic link. Started, its source reader is asked for the native
//! size nearest to 1280x720 and to hand pictures over as NV12 (advanced video processing
//! turns Motion-JPEG or YUY2 into it). A format Windows cannot turn into NV12 is passed over
//! for the next one; a camera with no other is [`Trouble::Format`].
//!
//! Every call runs on the thread that listed or started the camera, which has COM (the
//! multithreaded apartment) and Media Foundation started for as long as it needs them. The
//! reader works asynchronously: a picture is asked for and comes through [`Callback`], so a
//! camera that sends none never holds that thread, and it can be let go at any time.
//!
//! Errors: `E_ACCESSDENIED` is the privacy setting (Settings, Privacy & security, Camera);
//! a failed start of streaming or a preempted device is another program holding the camera;
//! an invalidated device is one unplugged or switched off.

#![allow(
    unsafe_code,
    reason = "Media Foundation is only reachable through COM calls"
)]

use std::ffi::c_void;
use std::marker::PhantomData;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{E_NOINTERFACE, E_POINTER, S_OK};
use windows::Win32::Media::MediaFoundation::{
    IMF2DBuffer2, IMFActivate, IMFAttributes, IMFMediaSource, IMFSample, IMFSourceReader,
    IMFSourceReaderCallback, IMFSourceReaderCallback_Vtbl, MF_DEVSOURCE_ATTRIBUTE_FRIENDLY_NAME,
    MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE, MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE_VIDCAP_GUID,
    MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE_VIDCAP_SYMBOLIC_LINK, MF_E_HW_MFT_FAILED_START_STREAMING,
    MF_E_INVALIDMEDIATYPE, MF_E_NO_MORE_TYPES, MF_E_TOPO_CODEC_NOT_FOUND, MF_E_UNSUPPORTED_FORMAT,
    MF_E_VIDEO_RECORDING_DEVICE_INVALIDATED, MF_E_VIDEO_RECORDING_DEVICE_PREEMPTED,
    MF_MT_DEFAULT_STRIDE, MF_MT_FRAME_SIZE, MF_MT_MAJOR_TYPE, MF_MT_SUBTYPE,
    MF_SOURCE_READER_ALL_STREAMS, MF_SOURCE_READER_ASYNC_CALLBACK,
    MF_SOURCE_READER_ENABLE_ADVANCED_VIDEO_PROCESSING, MF_SOURCE_READER_FIRST_VIDEO_STREAM,
    MF_SOURCE_READERF_CURRENTMEDIATYPECHANGED, MF_SOURCE_READERF_ENDOFSTREAM,
    MF_SOURCE_READERF_ERROR, MF_VERSION, MF2DBuffer_LockFlags_Read, MFCreateAttributes,
    MFCreateMediaType, MFCreateSourceReaderFromMediaSource, MFEnumDeviceSources, MFMediaType_Video,
    MFSTARTUP_FULL, MFShutdown, MFStartup, MFVideoFormat_NV12,
};
use windows::Win32::System::Com::{
    COINIT_MULTITHREADED, CoInitializeEx, CoTaskMemFree, CoUninitialize,
};
use windows::core::{GUID, HRESULT, IUnknown, IUnknown_Vtbl, Interface, PWSTR};

use super::{BadPictures, CameraError, CameraInfo, Cameras, Capture, Frame, Trouble};

/// How long a picture is waited for before the caller may look whether to stop.
const WAIT: Duration = Duration::from_millis(200);

/// How long a closing camera is waited for to give up the picture it was asked for.
const FLUSH_WAIT: Duration = Duration::from_millis(500);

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
        code if unreadable(code) => Trouble::Format,
        _ => Trouble::Failed,
    }
}

/// Windows has no way to turn the camera's format into the one asked for.
fn unreadable(code: HRESULT) -> bool {
    matches!(
        code,
        MF_E_INVALIDMEDIATYPE | MF_E_TOPO_CODEC_NOT_FOUND | MF_E_UNSUPPORTED_FORMAT
    )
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

/// What the reader tells through its [`Callback`].
enum Told {
    /// The answer to a `ReadSample`: its outcome, the stream's flags, the picture if any.
    Picture(HRESULT, u32, Option<IMFSample>),
    /// Everything asked for before a `Flush` is given up.
    Flushed,
}

// SAFETY: a sample of Media Foundation may be used and released on any thread of the
// multithreaded apartment, where both the reader's threads and the scanner's thread are; the
// other fields are plain numbers.
unsafe impl Send for Told {}

/// The reader's callback, a COM object of our own: hands what it is told to the scanner's
/// thread and does nothing else. Counted as COM asks for, freed with its last reference.
#[repr(C)]
struct Callback {
    /// First, as COM finds an object's functions.
    functions: *const IMFSourceReaderCallback_Vtbl,
    references: AtomicU32,
    tell: Sender<Told>,
}

/// The functions of every [`Callback`].
static FUNCTIONS: IMFSourceReaderCallback_Vtbl = IMFSourceReaderCallback_Vtbl {
    base__: IUnknown_Vtbl {
        QueryInterface: Callback::query_interface,
        AddRef: Callback::add_ref,
        Release: Callback::release,
    },
    OnReadSample: Callback::on_read_sample,
    OnFlush: Callback::on_flush,
    OnEvent: Callback::on_event,
};

impl Callback {
    /// A callback that tells `tell`.
    fn create(tell: Sender<Told>) -> IMFSourceReaderCallback {
        let object = Box::new(Self {
            functions: &raw const FUNCTIONS,
            references: AtomicU32::new(1),
            tell,
        });
        // SAFETY: the object starts with the interface's function table and carries the one
        // reference that the returned interface owns.
        unsafe { IMFSourceReaderCallback::from_raw(Box::into_raw(object).cast()) }
    }

    unsafe extern "system" fn query_interface(
        this: *mut c_void,
        iid: *const GUID,
        interface: *mut *mut c_void,
    ) -> HRESULT {
        if iid.is_null() || interface.is_null() {
            return E_POINTER;
        }
        // SAFETY: both pointers were checked; `this` is a live `Callback` (COM's rule for the
        // caller).
        unsafe {
            if *iid == IUnknown::IID || *iid == IMFSourceReaderCallback::IID {
                Self::add_ref(this);
                *interface = this;
                S_OK
            } else {
                *interface = std::ptr::null_mut();
                E_NOINTERFACE
            }
        }
    }

    unsafe extern "system" fn add_ref(this: *mut c_void) -> u32 {
        // SAFETY: `this` is a live `Callback`; only shared access.
        let this = unsafe { &*this.cast::<Self>() };
        this.references.fetch_add(1, Ordering::Relaxed) + 1
    }

    unsafe extern "system" fn release(this: *mut c_void) -> u32 {
        // SAFETY: `this` is a live `Callback`; the shared borrow ends with the count.
        let left = unsafe { &*this.cast::<Self>() }
            .references
            .fetch_sub(1, Ordering::AcqRel)
            - 1;
        if left == 0 {
            // SAFETY: made by `Box::into_raw` in `create`, and this was the last reference.
            drop(unsafe { Box::from_raw(this.cast::<Self>()) });
        }
        left
    }

    unsafe extern "system" fn on_read_sample(
        this: *mut c_void,
        status: HRESULT,
        _stream: u32,
        flags: u32,
        _time: i64,
        sample: *mut c_void,
    ) -> HRESULT {
        // SAFETY: `this` is a live `Callback`; the sample is lent for the call (or null) and
        // kept with a reference of its own.
        unsafe {
            let sample = IMFSample::from_raw_borrowed(&sample).cloned();
            let this = &*this.cast::<Self>();
            let _ = this.tell.send(Told::Picture(status, flags, sample));
        }
        S_OK
    }

    unsafe extern "system" fn on_flush(this: *mut c_void, _stream: u32) -> HRESULT {
        // SAFETY: `this` is a live `Callback`.
        let this = unsafe { &*this.cast::<Self>() };
        let _ = this.tell.send(Told::Flushed);
        S_OK
    }

    unsafe extern "system" fn on_event(
        _this: *mut c_void,
        _stream: u32,
        _event: *mut c_void,
    ) -> HRESULT {
        S_OK
    }
}

/// A camera switched on. However it ends, also on an error while it starts, it is shut down
/// (its light goes off) and released before Media Foundation and COM stop: fields drop in
/// order.
struct Opened {
    source: Option<IMFMediaSource>,
    device: IMFActivate,
    _started: Started,
}

impl Drop for Opened {
    fn drop(&mut self) {
        // SAFETY: shutting down the objects of this thread.
        unsafe {
            if let Some(source) = &self.source {
                let _ = source.Shutdown();
            }
            let _ = self.device.ShutdownObject();
        }
    }
}

/// A started camera. Fields drop in order: the reader, what it told (pictures of its own
/// among it), then the camera with Media Foundation and COM.
struct MfCapture {
    reader: IMFSourceReader,
    told: Receiver<Told>,
    /// A picture was asked for and has not come yet.
    asked: bool,
    bad: BadPictures,
    width: usize,
    height: usize,
    stride: usize,
    _opened: Opened,
}

/// Asks `reader` for the native format `index` (the current one without), handed over as NV12
/// of the same size.
fn choose_format(reader: &IMFSourceReader, index: Option<u32>) -> windows::core::Result<()> {
    // SAFETY: COM calls on the reader of this thread.
    unsafe {
        if let Some(index) = index {
            let native = reader.GetNativeMediaType(STREAM, index)?;
            reader.SetCurrentMediaType(STREAM, None, &native)?;
        }
        let size = reader
            .GetCurrentMediaType(STREAM)?
            .GetUINT64(&MF_MT_FRAME_SIZE)?;
        let wanted = MFCreateMediaType()?;
        wanted.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
        wanted.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_NV12)?;
        wanted.SetUINT64(&MF_MT_FRAME_SIZE, size)?;
        reader.SetCurrentMediaType(STREAM, None, &wanted)
    }
}

/// Chooses the native size nearest to the one aimed at whose format Windows can turn into
/// NV12.
fn choose_nearest(reader: &IMFSourceReader) -> Result<(), CameraError> {
    let mut offers = Vec::new();
    for index in 0..512 {
        // SAFETY: COM calls on the reader of this thread.
        match unsafe { reader.GetNativeMediaType(STREAM, index) } {
            Ok(kind) => {
                // SAFETY: as above.
                let (size, format) = unsafe {
                    (
                        kind.GetUINT64(&MF_MT_FRAME_SIZE),
                        kind.GetGUID(&MF_MT_SUBTYPE),
                    )
                };
                if let (Ok(size), Ok(format)) = (size, format) {
                    offers.push(((index, format), unpack(size)));
                }
            }
            Err(e) if e.code() == MF_E_NO_MORE_TYPES => break,
            Err(e) => return Err(error("formats")(e)),
        }
    }
    let nearest = super::by_distance(&offers, |_| 0);
    if nearest.is_empty() {
        return choose_format(reader, None).map_err(error("set format"));
    }
    // A format that was refused is refused at its other sizes and rates too.
    let mut refused: Vec<GUID> = Vec::new();
    let mut why = None;
    for ((index, format), _) in nearest {
        if refused.contains(&format) {
            continue;
        }
        match choose_format(reader, Some(index)) {
            Ok(()) => return Ok(()),
            Err(e) if unreadable(e.code()) => {
                refused.push(format);
                why = Some(e);
            }
            Err(e) => return Err(error("set format")(e)),
        }
    }
    let names: Vec<String> = refused
        .iter()
        .map(|f| super::fourcc_text(f.data1))
        .collect();
    let code = why.map_or(0, |e| e.code().0);
    Err(CameraError::new(
        Trouble::Format,
        format!(
            "no format Windows can read, only {} ({code:#010x})",
            names.join(", ")
        ),
    ))
}

impl MfCapture {
    fn start(device: IMFActivate, started: Started) -> Result<Self, CameraError> {
        // First of all, so that on every way out what follows is released before it.
        let mut opened = Opened {
            source: None,
            device,
            _started: started,
        };
        let (tell, told) = mpsc::channel();
        // SAFETY: COM calls on objects made on this thread; out pointers are live locals.
        unsafe {
            let source: IMFMediaSource = opened.device.ActivateObject().map_err(error("start"))?;
            let source = opened.source.insert(source);
            let mut attributes: Option<IMFAttributes> = None;
            MFCreateAttributes(&raw mut attributes, 2).map_err(error("attributes"))?;
            let attributes =
                attributes.ok_or_else(|| CameraError::new(Trouble::Failed, "no attributes"))?;
            attributes
                .SetUINT32(&MF_SOURCE_READER_ENABLE_ADVANCED_VIDEO_PROCESSING, 1)
                .map_err(error("attributes"))?;
            attributes
                .SetUnknown(&MF_SOURCE_READER_ASYNC_CALLBACK, &Callback::create(tell))
                .map_err(error("attributes"))?;
            let reader = MFCreateSourceReaderFromMediaSource(&*source, &attributes)
                .map_err(error("reader"))?;
            let _ =
                reader.SetStreamSelection(MF_SOURCE_READER_ALL_STREAMS.0.cast_unsigned(), false);
            reader
                .SetStreamSelection(STREAM, true)
                .map_err(error("select stream"))?;
            choose_nearest(&reader)?;
            let mut capture = Self {
                reader,
                told,
                asked: false,
                bad: BadPictures::default(),
                width: 0,
                height: 0,
                stride: 0,
                _opened: opened,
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

    /// The picture in `sample`; `None` if it is not one the app can read.
    fn convert(&self, sample: &IMFSample) -> Result<Option<Frame>, CameraError> {
        let (width, height) = (self.width, self.height);
        // SAFETY: the buffer is locked while its bytes are read, then unlocked; its start, its
        // length and the pitch come from the lock.
        unsafe {
            let buffer = sample
                .ConvertToContiguousBuffer()
                .map_err(error("picture"))?;
            if let Ok(two) = buffer.cast::<IMF2DBuffer2>() {
                let mut line = std::ptr::null_mut();
                let mut pitch = 0_i32;
                let mut start = std::ptr::null_mut();
                let mut len = 0_u32;
                two.Lock2DSize(
                    MF2DBuffer_LockFlags_Read,
                    &raw mut line,
                    &raw mut pitch,
                    &raw mut start,
                    &raw mut len,
                )
                .map_err(error("picture"))?;
                let frame = usize::try_from(pitch).ok().and_then(|pitch| {
                    let data = std::slice::from_raw_parts(start.cast_const(), len as usize);
                    let offset = line.addr().checked_sub(start.addr())?;
                    super::nv12_frame(data.get(offset..)?, width, height, pitch)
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
}

impl Capture for MfCapture {
    fn size(&self) -> (usize, usize) {
        (self.width, self.height)
    }

    fn next_frame(&mut self) -> Result<Option<Frame>, CameraError> {
        if !self.asked {
            // SAFETY: an asynchronous read takes no out pointers; the answer comes through the
            // callback.
            unsafe { self.reader.ReadSample(STREAM, 0, None, None, None, None) }
                .map_err(error("read"))?;
            self.asked = true;
        }
        let (status, flags, sample) = match self.told.recv_timeout(WAIT) {
            Ok(Told::Picture(status, flags, sample)) => (status, flags, sample),
            Ok(Told::Flushed) | Err(RecvTimeoutError::Timeout) => return Ok(None),
            Err(RecvTimeoutError::Disconnected) => {
                return Err(CameraError::new(Trouble::Lost, "the reader is gone"));
            }
        };
        self.asked = false;
        status.ok().map_err(error("read"))?;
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
        let frame = self.convert(&sample)?;
        self.bad.take(frame)
    }

    fn close(self: Box<Self>) {
        drop(self);
    }
}

impl Drop for MfCapture {
    fn drop(&mut self) {
        // A picture still asked for is given up first, so that nothing comes while the camera
        // is shut down; not for longer than a moment.
        // SAFETY: a call on the reader of this thread, answered through the callback.
        if unsafe {
            self.reader
                .Flush(MF_SOURCE_READER_ALL_STREAMS.0.cast_unsigned())
        }
        .is_err()
        {
            return;
        }
        let started = Instant::now();
        while let Some(left) = FLUSH_WAIT.checked_sub(started.elapsed()) {
            match self.told.recv_timeout(left) {
                Ok(Told::Picture(..)) => {}
                Ok(Told::Flushed) | Err(_) => return,
            }
        }
    }
}

#[cfg(test)]
mod tests {
    #![expect(
        clippy::expect_used,
        reason = "test code: a failed expectation is a failed test"
    )]

    use super::*;

    #[test]
    fn the_callback_tells_what_it_is_told_and_is_freed_with_its_last_reference() {
        let (tell, told) = mpsc::channel();
        let callback = Callback::create(tell);
        let second: IMFSourceReaderCallback = callback
            .cast::<IUnknown>()
            .and_then(|u| u.cast())
            .expect("its own interfaces");
        assert!(callback.cast::<IMFSample>().is_err());
        drop(callback);
        // SAFETY: calls on the object made above, without a sample.
        unsafe {
            second.OnReadSample(SHUT_DOWN, 0, 7, 0, None).expect("told");
            second.OnFlush(0).expect("told");
        }
        assert!(matches!(
            told.try_recv(),
            Ok(Told::Picture(SHUT_DOWN, 7, None))
        ));
        assert!(matches!(told.try_recv(), Ok(Told::Flushed)));
        assert!(matches!(told.try_recv(), Err(mpsc::TryRecvError::Empty)));
        drop(second);
        assert!(matches!(
            told.try_recv(),
            Err(mpsc::TryRecvError::Disconnected)
        ));
    }

    #[test]
    fn error_codes_name_the_trouble() {
        assert_eq!(trouble(ACCESS_DENIED), Trouble::Refused);
        assert_eq!(trouble(SHARING_VIOLATION), Trouble::InUse);
        assert_eq!(trouble(SHUT_DOWN), Trouble::Lost);
        assert_eq!(trouble(MF_E_TOPO_CODEC_NOT_FOUND), Trouble::Format);
        assert_eq!(trouble(MF_E_NO_MORE_TYPES), Trouble::Failed);
    }
}
