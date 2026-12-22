//! The handoff on Windows: a named pipe only the current user may open. See the module text
//! of [`super`].

// Named pipes and their security exist only as system calls; each block says why it holds.
#![allow(
    unsafe_code,
    reason = "named pipes, the user's SID and the pipe's DACL are system calls"
)]

use std::fs::{File, OpenOptions};
use std::io::{self, Read, Write};
use std::os::windows::io::{FromRawHandle, OwnedHandle};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use windows_sys::Win32::Foundation::{
    CloseHandle, ERROR_MORE_DATA, ERROR_PIPE_BUSY, ERROR_PIPE_CONNECTED, GetLastError, HANDLE,
    INVALID_HANDLE_VALUE, LocalFree,
};
use windows_sys::Win32::Security::Authorization::{
    ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1,
};
use windows_sys::Win32::Security::{
    GetTokenInformation, PSECURITY_DESCRIPTOR, SECURITY_ATTRIBUTES, TOKEN_QUERY, TOKEN_USER,
    TokenUser,
};
use windows_sys::Win32::Storage::FileSystem::{
    FILE_FLAG_FIRST_PIPE_INSTANCE, FlushFileBuffers, PIPE_ACCESS_DUPLEX,
};
use windows_sys::Win32::System::Pipes::{
    ConnectNamedPipe, CreateNamedPipeW, DisconnectNamedPipe, PIPE_READMODE_MESSAGE,
    PIPE_REJECT_REMOTE_CLIENTS, PIPE_TYPE_MESSAGE, PIPE_UNLIMITED_INSTANCES, PIPE_WAIT,
};
use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

use super::{ACCEPTED, FrameError, MAX_FRAME, STARTING_WAIT, answered_within, encode, receive};

/// Where the receiver listens: a pipe named after the user.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Place {
    /// The user's SID as text; the pipe's name and its only admitted user.
    sid: String,
}

impl Place {
    /// The current user's pipe; `None` if the user's SID cannot be read.
    #[must_use]
    pub fn from_env() -> Option<Self> {
        user_sid().map(|sid| Self { sid })
    }

    fn name(&self) -> String {
        format!(r"\\.\pipe\fennecpace-open-{}", self.sid)
    }
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

/// The text of a string the system allocated with `LocalAlloc`, which is freed.
///
/// # Safety
///
/// `text` is a NUL-terminated UTF-16 string from `LocalAlloc`, not used afterwards.
unsafe fn take_local_wide(text: *mut u16) -> String {
    let mut len = 0;
    // SAFETY: NUL-terminated, as the caller promises.
    while unsafe { *text.add(len) } != 0 {
        len += 1;
    }
    // SAFETY: `len` units were just read.
    let units = unsafe { std::slice::from_raw_parts(text, len) };
    let out = String::from_utf16_lossy(units);
    // SAFETY: allocated with LocalAlloc by the system; not used again.
    unsafe { LocalFree(text.cast()) };
    out
}

/// The current user's SID as text (`S-1-5-21-…`).
fn user_sid() -> Option<String> {
    let mut token: HANDLE = std::ptr::null_mut();
    // SAFETY: the pseudo handle of this process; `token` receives a handle closed below.
    if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &raw mut token) } == 0 {
        return None;
    }
    let mut size = 0_u32;
    // SAFETY: asks for the size only (null buffer of length 0).
    unsafe { GetTokenInformation(token, TokenUser, std::ptr::null_mut(), 0, &raw mut size) };
    // u64 units: aligned for TOKEN_USER.
    let mut buffer = vec![0_u64; (size as usize).div_ceil(8).max(1)];
    // SAFETY: the buffer holds at least `size` bytes.
    let ok = unsafe {
        GetTokenInformation(
            token,
            TokenUser,
            buffer.as_mut_ptr().cast(),
            size,
            &raw mut size,
        )
    };
    // SAFETY: the token handle opened above.
    unsafe { CloseHandle(token) };
    if ok == 0 {
        return None;
    }
    // SAFETY: filled by GetTokenInformation with a TOKEN_USER; aligned (u64 buffer).
    let user = unsafe { &*buffer.as_ptr().cast::<TOKEN_USER>() };
    let mut text: *mut u16 = std::ptr::null_mut();
    // SAFETY: the SID lives in `buffer`, still alive; `text` receives a LocalAlloc string.
    if unsafe { ConvertSidToStringSidW(user.User.Sid, &raw mut text) } == 0 || text.is_null() {
        return None;
    }
    // SAFETY: from ConvertSidToStringSidW, used once.
    let sid = unsafe { take_local_wide(text) };
    // Only what a SID is made of: the name of the pipe must not be steered.
    sid.chars()
        .all(|c| c.is_ascii_alphanumeric() || c == '-')
        .then_some(sid)
}

/// Hands `path` (absolute) to the running instance. `true`: it took it, this start can end.
/// `false`: nobody took it; this start opens the file itself.
#[must_use]
pub fn hand_over(place: &Place, path: &Path) -> bool {
    let Some(frame) = encode(path) else {
        return false;
    };
    let deadline = Instant::now() + STARTING_WAIT;
    loop {
        match OpenOptions::new().read(true).write(true).open(place.name()) {
            // A pipe has no timeout of its own: an instance that hangs would hold this start.
            Ok(pipe) => {
                return answered_within(STARTING_WAIT, move || send(pipe, &frame).unwrap_or(false));
            }
            // Every instance of the pipe is busy with another start: wait a little.
            Err(error)
                if error.raw_os_error() == Some(ERROR_PIPE_BUSY as i32)
                    && Instant::now() < deadline =>
            {
                std::thread::sleep(Duration::from_millis(100));
            }
            Err(_) => return false,
        }
    }
}

fn send(mut pipe: File, frame: &[u8]) -> io::Result<bool> {
    // One write is one message.
    pipe.write_all(frame)?;
    let mut answer = [0_u8; 1];
    pipe.read_exact(&mut answer)?;
    Ok(answer[0] == ACCEPTED)
}

/// A security descriptor made by the system with `LocalAlloc`.
struct Descriptor(PSECURITY_DESCRIPTOR);

// SAFETY: a plain block of memory, read by the system only while a pipe is created.
unsafe impl Send for Descriptor {}

impl Drop for Descriptor {
    fn drop(&mut self) {
        // SAFETY: from ConvertStringSecurityDescriptorToSecurityDescriptorW, freed once.
        unsafe { LocalFree(self.0.cast()) };
    }
}

/// Only `sid` may open the pipe (protected DACL with one entry: full access for the user).
fn descriptor(sid: &str) -> io::Result<Descriptor> {
    let sddl = wide(&format!("D:P(A;;GA;;;{sid})"));
    let mut sd: PSECURITY_DESCRIPTOR = std::ptr::null_mut();
    // SAFETY: a NUL-terminated string; `sd` receives a LocalAlloc block.
    let ok = unsafe {
        ConvertStringSecurityDescriptorToSecurityDescriptorW(
            sddl.as_ptr(),
            SDDL_REVISION_1,
            &raw mut sd,
            std::ptr::null_mut(),
        )
    };
    if ok == 0 || sd.is_null() {
        return Err(io::Error::last_os_error());
    }
    Ok(Descriptor(sd))
}

/// One instance of the pipe; the first one only if no other process has the name.
fn instance(name: &[u16], sd: &Descriptor, first: bool) -> io::Result<OwnedHandle> {
    let attributes = SECURITY_ATTRIBUTES {
        nLength: u32::try_from(std::mem::size_of::<SECURITY_ATTRIBUTES>()).unwrap_or(0),
        lpSecurityDescriptor: sd.0,
        bInheritHandle: 0,
    };
    let mode = PIPE_ACCESS_DUPLEX
        | if first {
            FILE_FLAG_FIRST_PIPE_INSTANCE
        } else {
            0
        };
    let frame = u32::try_from(MAX_FRAME).unwrap_or(u32::MAX);
    // SAFETY: a NUL-terminated name and attributes that live through the call.
    let handle = unsafe {
        CreateNamedPipeW(
            name.as_ptr(),
            mode,
            PIPE_TYPE_MESSAGE | PIPE_READMODE_MESSAGE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS,
            PIPE_UNLIMITED_INSTANCES,
            16,
            frame,
            0,
            &raw const attributes,
        )
    };
    if handle == INVALID_HANDLE_VALUE {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: a fresh handle owned by nobody else.
    Ok(unsafe { OwnedHandle::from_raw_handle(handle) })
}

/// The receiver, while it lives. Dropping it stops listening; the pipe goes with the process.
#[derive(Debug)]
pub struct Listening {
    name: String,
    stop: Arc<AtomicBool>,
}

impl Drop for Listening {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        // Wakes the thread from its wait for a connection.
        let _ = OpenOptions::new().read(true).write(true).open(&self.name);
    }
}

/// Becomes the receiver and hands every path that arrives to `deliver` (on a thread of its
/// own). `Ok(None)`: another instance is the receiver.
///
/// # Errors
///
/// The pipe could not be made for another reason.
pub fn listen(
    place: &Place,
    deliver: Box<dyn Fn(PathBuf) + Send>,
) -> io::Result<Option<Listening>> {
    let text = place.name();
    let name = wide(&text);
    let sd = descriptor(&place.sid)?;
    let first = match instance(&name, &sd, true) {
        Ok(pipe) => pipe,
        // The name is taken: another instance receives.
        Err(error) if error.kind() == io::ErrorKind::PermissionDenied => return Ok(None),
        Err(error) => return Err(error),
    };
    let stop = Arc::new(AtomicBool::new(false));
    let stopped = Arc::clone(&stop);
    let deliver = Arc::new(Mutex::new(deliver));
    std::thread::Builder::new()
        .name("fennecpace-handoff".to_owned())
        .spawn(move || {
            let mut pipe = first;
            loop {
                // SAFETY: a pipe handle owned here.
                let connected = unsafe {
                    ConnectNamedPipe(
                        std::os::windows::io::AsRawHandle::as_raw_handle(&pipe),
                        std::ptr::null_mut(),
                    )
                } != 0
                    // SAFETY: no call in between.
                    || unsafe { GetLastError() } == ERROR_PIPE_CONNECTED;
                if stopped.load(Ordering::SeqCst) {
                    break;
                }
                // The next instance before this one is served: the name never goes free.
                let Ok(next) = instance(&name, &sd, false) else {
                    break;
                };
                if connected {
                    // On a thread of its own: a client that sends nothing holds up no other.
                    let deliver = Arc::clone(&deliver);
                    let _ = std::thread::Builder::new()
                        .name("fennecpace-handoff-client".to_owned())
                        .spawn(move || {
                            serve(pipe, &|path| {
                                let deliver =
                                    deliver.lock().unwrap_or_else(PoisonError::into_inner);
                                deliver(path);
                            });
                        });
                }
                pipe = next;
            }
        })?;
    Ok(Some(Listening { name: text, stop }))
}

fn serve(pipe: OwnedHandle, deliver: &dyn Fn(PathBuf)) {
    let raw = std::os::windows::io::AsRawHandle::as_raw_handle(&pipe);
    let mut file = File::from(pipe);
    let mut frame = vec![0_u8; MAX_FRAME + 1];
    // One message is one frame; a longer one does not fit.
    let message = match file.read(&mut frame) {
        Ok(read) => {
            frame.truncate(read);
            Ok(frame)
        }
        Err(error) if error.raw_os_error() == Some(ERROR_MORE_DATA as i32) => {
            Err(FrameError::TooLong)
        }
        Err(_) => Err(FrameError::Truncated),
    };
    if let Some(answer) = receive(message, deliver) {
        let _ = file.write_all(&[answer]);
        // SAFETY: the pipe handle `file` owns, still open.
        unsafe { FlushFileBuffers(raw) };
    }
    // SAFETY: as above; the handle is closed when `file` drops.
    unsafe { DisconnectNamedPipe(raw) };
}
