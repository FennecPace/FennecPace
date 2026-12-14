//! The handoff on Linux: a Unix socket beside a lock file. See the module text of
//! [`super`].

use std::fs::{self, File, OpenOptions, Permissions, TryLockError};
use std::io::{self, Read, Write};
use std::net::Shutdown;
use std::os::unix::fs::{DirBuilderExt, FileTypeExt, OpenOptionsExt, PermissionsExt};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use super::{ACCEPTED, MAX_FRAME, STARTING_WAIT, encode, receive};

/// How long the receiver waits for a frame.
const READ_WAIT: Duration = Duration::from_secs(2);

const SOCKET: &str = "fennecpace-open.sock";
const LOCK: &str = "fennecpace-open.lock";

/// Where the receiver listens: a folder of the user's own.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Place {
    dir: PathBuf,
}

impl Place {
    /// `$XDG_RUNTIME_DIR` (absolute), else the folder of the settings file; `None` without
    /// either.
    #[must_use]
    pub fn from_env() -> Option<Self> {
        let runtime = std::env::var_os("XDG_RUNTIME_DIR")
            .map(PathBuf::from)
            .filter(|dir| dir.is_absolute());
        let dir = runtime.or_else(|| {
            crate::persist::settings_path()?
                .parent()
                .map(Path::to_path_buf)
        })?;
        Some(Self::at(dir))
    }

    /// In `dir`.
    #[must_use]
    pub const fn at(dir: PathBuf) -> Self {
        Self { dir }
    }

    /// The socket's path.
    #[must_use]
    pub fn socket(&self) -> PathBuf {
        self.dir.join(SOCKET)
    }

    fn lock(&self) -> PathBuf {
        self.dir.join(LOCK)
    }

    /// Whether another process holds the lock: an instance that is (or is about to be) the
    /// receiver.
    fn held(&self) -> bool {
        let Ok(file) = File::open(self.lock()) else {
            return false;
        };
        matches!(file.try_lock(), Err(TryLockError::WouldBlock))
    }
}

/// Hands `path` (absolute) to the running instance. `true`: it took it, this start can end.
/// `false`: nobody took it (none running, no answer, a path that cannot be sent); this start
/// opens the file itself.
#[must_use]
pub fn hand_over(place: &Place, path: &Path) -> bool {
    let Some(frame) = encode(path) else {
        return false;
    };
    let deadline = Instant::now() + STARTING_WAIT;
    loop {
        if let Ok(stream) = UnixStream::connect(place.socket()) {
            return send(stream, &frame).unwrap_or(false);
        }
        // No socket, or a stale one. Wait only while an instance holds the lock: it is about
        // to listen.
        if !place.held() || Instant::now() >= deadline {
            return false;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

fn send(mut stream: UnixStream, frame: &[u8]) -> io::Result<bool> {
    stream.set_write_timeout(Some(STARTING_WAIT))?;
    stream.set_read_timeout(Some(STARTING_WAIT))?;
    stream.write_all(frame)?;
    stream.shutdown(Shutdown::Write)?;
    let mut answer = [0_u8; 1];
    stream.read_exact(&mut answer)?;
    Ok(answer[0] == ACCEPTED)
}

/// The receiver, while it lives. Dropping it stops listening and removes the socket.
#[derive(Debug)]
pub struct Listening {
    socket: PathBuf,
    stop: Arc<AtomicBool>,
    // Held for as long as this instance is the receiver; the kernel lets go when it dies.
    _lock: File,
}

impl Drop for Listening {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        // Wakes the thread from its wait for a connection.
        let _ = UnixStream::connect(&self.socket);
        let _ = fs::remove_file(&self.socket);
    }
}

/// Becomes the receiver in `place` and hands every path that arrives to `deliver` (on a
/// thread of its own). `Ok(None)`: another instance is the receiver.
///
/// # Errors
///
/// The folder, the lock or the socket could not be made (then nobody receives here, and a
/// later start with a file opens a window of its own).
pub fn listen(
    place: &Place,
    deliver: Box<dyn Fn(PathBuf) + Send>,
) -> io::Result<Option<Listening>> {
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(&place.dir)?;
    let lock = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .open(place.lock())?;
    match lock.try_lock() {
        Ok(()) => {}
        Err(TryLockError::WouldBlock) => return Ok(None),
        Err(TryLockError::Error(error)) => return Err(error),
    }
    let socket = place.socket();
    match fs::symlink_metadata(&socket) {
        // Left by an instance that is gone: whoever made it would still hold the lock.
        Ok(meta) if meta.file_type().is_socket() => fs::remove_file(&socket)?,
        Ok(_) => {
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                format!("{} is not a socket", socket.display()),
            ));
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(error),
    }
    let listener = UnixListener::bind(&socket)?;
    if let Err(error) = fs::set_permissions(&socket, Permissions::from_mode(0o600)) {
        let _ = fs::remove_file(&socket);
        return Err(error);
    }
    let stop = Arc::new(AtomicBool::new(false));
    let stopped = Arc::clone(&stop);
    let spawned = std::thread::Builder::new()
        .name("fennecpace-handoff".to_owned())
        .spawn(move || {
            for stream in listener.incoming() {
                if stopped.load(Ordering::SeqCst) {
                    break;
                }
                if let Ok(stream) = stream {
                    serve(stream, deliver.as_ref());
                }
            }
        });
    if let Err(error) = spawned {
        let _ = fs::remove_file(&socket);
        return Err(error);
    }
    Ok(Some(Listening {
        socket,
        stop,
        _lock: lock,
    }))
}

fn serve(mut stream: UnixStream, deliver: &dyn Fn(PathBuf)) {
    if stream.set_read_timeout(Some(READ_WAIT)).is_err() {
        return;
    }
    let mut frame = Vec::with_capacity(MAX_FRAME + 1);
    // The sender shuts its side after the frame: read to the end, at most one byte past the
    // longest frame.
    let message = (&mut stream)
        .take(MAX_FRAME as u64 + 1)
        .read_to_end(&mut frame)
        .map(|_| frame)
        .map_err(|_| super::FrameError::Truncated);
    if let Some(answer) = receive(message, deliver) {
        let _ = stream.set_write_timeout(Some(READ_WAIT));
        let _ = stream.write_all(&[answer]);
    }
}
