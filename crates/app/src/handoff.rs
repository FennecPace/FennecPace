//! A workout file opened on the desktop: `fennecpace <path>`, a double click in a file manager,
//! "Open with" (Linux and Windows).
//!
//! The path on the command line goes to the controller as the user's own file
//! ([`picked`]: never a copy, so nothing ever removes it) through the same way as a file the
//! phone hands over ([`crate::open_with`]): the model decides whether it may be offered now
//! and the import sheet asks before anything is stored.
//!
//! # One window for a file
//!
//! A file opened while the app runs goes to the running app, not to a second window with a
//! Bluetooth stack of its own. Every desktop instance tries to become the receiver
//! ([`listen`]); a start with a file first tries to hand the path to a receiver
//! ([`hand_over`]) and ends if one took it. A start without a file never asks and starts as
//! before: this is no general single-instance rule, two windows can still be opened on
//! purpose.
//!
//! - Linux: a Unix socket `fennecpace-open.sock` in `$XDG_RUNTIME_DIR` (else the folder of
//!   the settings file), mode 0600, beside a lock file `fennecpace-open.lock`. The receiver
//!   is the instance that holds the lock (`flock`); the kernel lets go of it when that
//!   process dies, so a socket file left by a dead instance is known to be stale and is
//!   replaced by the next instance that takes the lock. A start with a file that finds no
//!   socket while another process holds the lock (an instance still starting) tries again
//!   for up to [`STARTING_WAIT`].
//! - Windows: a named pipe `\\.\pipe\fennecpace-open-<user SID>`, created as the first
//!   instance (`FILE_FLAG_FIRST_PIPE_INSTANCE`) with a DACL that admits only the current
//!   user, remote clients rejected. The pipe goes away with its process.
//!
//! What crosses is one frame ([`encode`], [`decode`]): a 4-byte tag, a 2-byte length and an
//! absolute path of at most [`MAX_PATH_BYTES`] bytes (Unix: the path's bytes; Windows:
//! UTF-8), nothing before or after it. Anything else is dropped unanswered. A path that
//! arrives is treated exactly like one on the command line: the model checks the name, the
//! driver the size and content. The receiver answers one byte once the path is on its way to
//! the controller; without that answer the sender starts a window of its own.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::time::Duration;

use crate::backup::pick::{Picked, PickedFile};

#[cfg(unix)]
mod unix;
#[cfg(unix)]
pub use unix::{Listening, Place, hand_over, listen};

#[cfg(windows)]
mod windows;
#[cfg(windows)]
pub use windows::{Listening, Place, hand_over, listen};

/// Longest path that is handed over, in bytes (Linux's `PATH_MAX`).
pub const MAX_PATH_BYTES: usize = 4096;

/// Starts every frame.
const TAG: &[u8; 4] = b"FPO1";

/// Tag and length.
const HEADER: usize = TAG.len() + 2;

/// Longest frame.
pub const MAX_FRAME: usize = HEADER + MAX_PATH_BYTES;

/// The receiver's answer: the path is on its way to the controller.
const ACCEPTED: u8 = 0x06;

/// How long a sender waits for an instance that is still starting (Linux), and for the
/// receiver's answer.
pub const STARTING_WAIT: Duration = Duration::from_secs(3);

/// The file to open from the program's arguments (without the program's own name): the first
/// one that is not empty and does not start with `-`. Everything else is ignored; nothing
/// here fails.
#[must_use]
pub fn file_argument<I: IntoIterator<Item = OsString>>(args: I) -> Option<PathBuf> {
    args.into_iter()
        .find(|arg| !arg.is_empty() && !arg.to_string_lossy().starts_with('-'))
        .map(PathBuf::from)
}

/// `path` made absolute against the current folder (the receiver has another one). Unchanged
/// when that fails; the read then fails with the path as given.
#[must_use]
pub fn absolute(path: &Path) -> PathBuf {
    std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf())
}

/// The user's own file as the controller takes it: shown by its path, and never a copy, so
/// neither a read nor a refusal removes it.
#[must_use]
pub fn picked(path: PathBuf) -> Picked {
    Picked::File(PickedFile {
        name: path.display().to_string(),
        path,
        copy: false,
    })
}

/// Why a frame was dropped.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FrameError {
    /// Nothing came, or a length of zero.
    Empty,
    /// The frame ended early.
    Truncated,
    /// The length is above [`MAX_PATH_BYTES`].
    TooLong,
    /// Not a frame: wrong tag, or bytes after the path.
    Garbage,
    /// The bytes are no absolute path (a NUL byte, not UTF-8 on Windows, relative).
    NotAPath,
}

impl std::fmt::Display for FrameError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Empty => "empty",
            Self::Truncated => "cut short",
            Self::TooLong => "longer than a path may be",
            Self::Garbage => "not a path message",
            Self::NotAPath => "no absolute path",
        })
    }
}

/// The frame for `path`; `None` if it cannot be handed over (relative, empty, too long, or
/// on Windows not UTF-8). Such a file is opened by a window of its own.
#[must_use]
pub fn encode(path: &Path) -> Option<Vec<u8>> {
    if !path.is_absolute() {
        return None;
    }
    let bytes = path_bytes(path)?;
    if bytes.is_empty() || bytes.len() > MAX_PATH_BYTES || bytes.contains(&0) {
        return None;
    }
    let length = u16::try_from(bytes.len()).ok()?;
    let mut frame = Vec::with_capacity(HEADER + bytes.len());
    frame.extend_from_slice(TAG);
    frame.extend_from_slice(&length.to_le_bytes());
    frame.extend_from_slice(bytes);
    Some(frame)
}

/// The path in `frame`, which must be exactly one frame.
///
/// # Errors
///
/// What is wrong with it; see [`FrameError`].
pub fn decode(frame: &[u8]) -> Result<PathBuf, FrameError> {
    if frame.is_empty() {
        return Err(FrameError::Empty);
    }
    let tag_part = &frame[..frame.len().min(TAG.len())];
    if tag_part != &TAG[..tag_part.len()] {
        return Err(FrameError::Garbage);
    }
    let Some(length) = frame.get(TAG.len()..HEADER) else {
        return Err(FrameError::Truncated);
    };
    let length = usize::from(u16::from_le_bytes([length[0], length[1]]));
    if length == 0 {
        return Err(FrameError::Empty);
    }
    if length > MAX_PATH_BYTES {
        return Err(FrameError::TooLong);
    }
    let body = &frame[HEADER..];
    if body.len() < length {
        return Err(FrameError::Truncated);
    }
    if body.len() > length {
        return Err(FrameError::Garbage);
    }
    if body.contains(&0) {
        return Err(FrameError::NotAPath);
    }
    let path = path_from(body).ok_or(FrameError::NotAPath)?;
    if !path.is_absolute() {
        return Err(FrameError::NotAPath);
    }
    Ok(path)
}

#[cfg(unix)]
fn path_bytes(path: &Path) -> Option<&[u8]> {
    use std::os::unix::ffi::OsStrExt;
    Some(path.as_os_str().as_bytes())
}

#[cfg(not(unix))]
fn path_bytes(path: &Path) -> Option<&[u8]> {
    path.to_str().map(str::as_bytes)
}

#[cfg(unix)]
fn path_from(bytes: &[u8]) -> Option<PathBuf> {
    use std::os::unix::ffi::OsStrExt;
    Some(PathBuf::from(std::ffi::OsStr::from_bytes(bytes)))
}

#[cfg(not(unix))]
fn path_from(bytes: &[u8]) -> Option<PathBuf> {
    std::str::from_utf8(bytes).ok().map(PathBuf::from)
}

/// What `ask` answers on a thread of its own, or `false` if that takes longer than `wait`: the
/// thread is then left to itself.
#[cfg(any(windows, test))]
fn answered_within(wait: Duration, ask: impl FnOnce() -> bool + Send + 'static) -> bool {
    let (tx, answer) = std::sync::mpsc::channel();
    let asked = std::thread::Builder::new()
        .name("fennecpace-handoff-ask".to_owned())
        .spawn(move || {
            // Nobody listens any more after `wait`.
            let _ = tx.send(ask());
        });
    asked.is_ok() && answer.recv_timeout(wait).unwrap_or(false)
}

/// What the receiver does with one connection: read one frame from `message` (all of it, at
/// most [`MAX_FRAME`] bytes plus one), deliver the path and answer, or drop it.
fn receive(message: Result<Vec<u8>, FrameError>, deliver: &dyn Fn(PathBuf)) -> Option<u8> {
    match message.and_then(|frame| decode(&frame)) {
        Ok(path) => {
            deliver(path);
            Some(ACCEPTED)
        }
        Err(error) => {
            eprintln!("fennecpace: a file handed over by another start was refused: {error}");
            None
        }
    }
}

#[cfg(test)]
mod tests;
