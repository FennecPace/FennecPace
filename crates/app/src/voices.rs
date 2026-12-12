//! The voices downloaded on demand (Settings, "Voice"): where they are kept, the download and
//! its checks, and their removal. On Linux and Windows those are all voices of the table
//! ([`crate::model::voices::VOICES`]) but Kathleen, who ships in the packages; on Android
//! Kathleen too, so the APK holds no voice. Several voices may be downloaded at once, each into
//! its own folder.
//!
//! Each voice lives in `<config dir>/voices/<key>/` as `voice.onnx` and `voice.onnx.json`,
//! the same names as the built-in voice's folder. A download is started only by the user. Both
//! files come from one pinned URL each (HTTPS, a pinned revision), through the updater's client
//! and its rules (HTTPS only, the allowed hosts, a size limit). Each is written to a `.part`
//! file, and only when both have exactly the pinned size and SHA-256 are they renamed into
//! place, the model last. Anything else (a cut, a wrong byte, a cancel, no network) removes the
//! `.part` files and leaves the folder as it was. Leftover `.part` files of a session that
//! ended mid-download are removed by [`Voices::scan`].

#[cfg(test)]
mod tests;

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use fennecpace_update::checker::Failure;
use fennecpace_update::sums;
use fennecpace_update::url::Policy;

use crate::model::voices::{VoiceChoice, VoiceFailure, VoiceReport};
use crate::speech::files::{CONFIG, MODEL};
use crate::update::Client;

/// The folder of the downloaded voices, in the settings folder.
pub const DIR: &str = "voices";

/// Where the voices are downloaded from: one pinned revision of the voice collection, so a
/// file never changes under its checksum.
pub const BASE: &str =
    "https://huggingface.co/rhasspy/piper-voices/resolve/5e5cbfd83ff2692b1220d72e3effc4a4a62c6dd7/";

pub use crate::model::voices::{Files, Pinned};

/// The pinned files of a voice that can be downloaded, from its entry in the table
/// ([`crate::model::voices::VOICES`]); `None` for the system's. Kathleen's are the files the
/// desktop packages ship (`packaging/voice/fetch.sh`); only a platform without a bundled voice
/// offers her download (see [`VoiceChoice::downloadable`]).
#[must_use]
pub const fn catalog(voice: VoiceChoice) -> Option<Files> {
    voice.entry().files
}

/// Bytes of a download of `voice` (0 for the system's voice).
#[must_use]
pub const fn download_bytes(voice: VoiceChoice) -> u64 {
    match catalog(voice) {
        Some(files) => files.size(),
        None => 0,
    }
}

/// The folder of a downloaded voice.
#[must_use]
pub fn folder(root: &Path, voice: VoiceChoice) -> PathBuf {
    root.join(voice.key())
}

fn part(path: &Path) -> PathBuf {
    let mut name = path.file_name().unwrap_or_default().to_os_string();
    name.push(".part");
    path.with_file_name(name)
}

fn size_is(path: &Path, size: u64) -> bool {
    std::fs::metadata(path).is_ok_and(|m| m.is_file() && m.len() == size)
}

/// Whether `voice` is downloaded in `root`: both files there with their pinned sizes. (The
/// checksums were checked before the files were put in place.)
#[must_use]
pub fn ready(root: &Path, voice: VoiceChoice, files: &Files) -> bool {
    let dir = folder(root, voice);
    size_is(&dir.join(MODEL), files.model.size) && size_is(&dir.join(CONFIG), files.config.size)
}

/// Downloads `files` of `voice` into `root` (see the module). `progress` gets the bytes so
/// far, of [`Files::size`].
///
/// # Errors
///
/// [`VoiceFailure::Cancelled`] once `cancel` is set, [`VoiceFailure::Damaged`] when a file is
/// not the pinned one, [`VoiceFailure::Failed`] for the network or the disk.
pub fn fetch(
    client: &Client,
    base: &str,
    voice: VoiceChoice,
    files: &Files,
    root: &Path,
    cancel: &AtomicBool,
    progress: &mut dyn FnMut(u64),
) -> Result<(), VoiceFailure> {
    let dir = folder(root, voice);
    let model = dir.join(MODEL);
    let config = dir.join(CONFIG);
    let parts = [part(&config), part(&model)];
    let result = fetch_parts(client, base, files, &dir, &parts, cancel, progress);
    let result = result.and_then(|()| {
        // The model last: a voice counts as there only with both files.
        std::fs::rename(&parts[0], &config).map_err(|_| VoiceFailure::Failed)?;
        std::fs::rename(&parts[1], &model).map_err(|_| VoiceFailure::Failed)
    });
    if result.is_err() {
        for path in &parts {
            let _ = std::fs::remove_file(path);
        }
    }
    match result {
        Err(_) if cancel.load(Ordering::Relaxed) => Err(VoiceFailure::Cancelled),
        other => other,
    }
}

fn fetch_parts(
    client: &Client,
    base: &str,
    files: &Files,
    dir: &Path,
    parts: &[PathBuf; 2],
    cancel: &AtomicBool,
    progress: &mut dyn FnMut(u64),
) -> Result<(), VoiceFailure> {
    std::fs::create_dir_all(dir).map_err(|_| VoiceFailure::Failed)?;
    let mut offset = 0;
    for (pinned, part) in [files.config, files.model].iter().zip(parts) {
        if cancel.load(Ordering::Relaxed) {
            return Err(VoiceFailure::Cancelled);
        }
        let url = format!("{base}{}", pinned.path);
        let (size, sum) =
            crate::update::fetch_to(client, &url, pinned.size, part, Some(cancel), &mut |done| {
                progress(offset + done)
            })
            .map_err(|failure| match failure {
                Failure::Damaged => VoiceFailure::Damaged,
                Failure::Failed => VoiceFailure::Failed,
            })?;
        if size != pinned.size || sums::hex(&sum) != pinned.sha256 {
            return Err(VoiceFailure::Damaged);
        }
        offset += size;
    }
    Ok(())
}

/// Removes the downloaded `voice` from `root`. True when no file of it is left. The speaker
/// may still hold the model open for a moment after it let go of the voice; on Windows that
/// keeps the file, so this tries a few times.
#[must_use]
pub fn remove(root: &Path, voice: VoiceChoice) -> bool {
    let dir = folder(root, voice);
    let paths = [
        dir.join(MODEL),
        dir.join(CONFIG),
        part(&dir.join(MODEL)),
        part(&dir.join(CONFIG)),
    ];
    for attempt in 0..10 {
        if attempt > 0 {
            std::thread::sleep(Duration::from_millis(200));
        }
        for path in &paths {
            let _ = std::fs::remove_file(path);
        }
        if paths.iter().all(|p| !p.exists()) {
            // Only an empty folder goes.
            let _ = std::fs::remove_dir(&dir);
            return true;
        }
    }
    false
}

/// The voice downloads of the driver: the folder, the client and the running downloads.
#[derive(Debug, Clone)]
pub struct Voices {
    root: PathBuf,
    client: Client,
    base: String,
    catalog: fn(VoiceChoice) -> Option<Files>,
    running: Arc<Mutex<HashMap<VoiceChoice, Arc<AtomicBool>>>>,
}

impl Voices {
    /// The voices in `root` (`<config dir>/voices`), downloaded from the pinned collection.
    #[must_use]
    pub fn new(root: PathBuf) -> Self {
        let agent = fennecpace_update::user_agent(&crate::update::running_version().to_string());
        Self::with_source(
            root,
            Client::new(Policy::voices(), agent),
            BASE.to_owned(),
            catalog,
        )
    }

    /// The voices in `root`, downloaded through `client` from `base`, with the files of
    /// `catalog` (tests).
    #[must_use]
    pub fn with_source(
        root: PathBuf,
        client: Client,
        base: String,
        catalog: fn(VoiceChoice) -> Option<Files>,
    ) -> Self {
        Self {
            root,
            client,
            base,
            catalog,
            running: Arc::default(),
        }
    }

    /// The folder of the downloaded voices.
    #[must_use]
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Removes what a download that did not finish left, and returns the voices that are
    /// downloaded.
    #[must_use]
    pub fn scan(&self) -> Vec<VoiceChoice> {
        VoiceChoice::ALL
            .into_iter()
            .filter_map(|voice| {
                let files = (self.catalog)(voice)?;
                let dir = folder(&self.root, voice);
                for name in [MODEL, CONFIG] {
                    let _ = std::fs::remove_file(part(&dir.join(name)));
                }
                ready(&self.root, voice, &files).then_some(voice)
            })
            .collect()
    }

    /// Downloads `voice` on a thread of its own and reports through `report` (from that
    /// thread): progress at most once per percent, then [`VoiceReport::Downloaded`]. A second
    /// call while one runs does nothing.
    pub fn download(&self, voice: VoiceChoice, report: impl Fn(VoiceReport) + Send + 'static) {
        let Some(files) = (self.catalog)(voice) else {
            report(VoiceReport::Downloaded(voice, Err(VoiceFailure::Failed)));
            return;
        };
        let cancel = Arc::new(AtomicBool::new(false));
        {
            let mut running = self.running.lock().unwrap_or_else(PoisonError::into_inner);
            if running.contains_key(&voice) {
                return;
            }
            running.insert(voice, Arc::clone(&cancel));
        }
        let this = self.clone();
        let spawned = std::thread::Builder::new()
            .name("fennecpace-voice-download".to_owned())
            .spawn(move || {
                let total = files.size();
                let mut shown = None;
                let result = fetch(
                    &this.client,
                    &this.base,
                    voice,
                    &files,
                    &this.root,
                    &cancel,
                    &mut |done| {
                        let percent = done.saturating_mul(100) / total.max(1);
                        if shown != Some(percent) {
                            shown = Some(percent);
                            report(VoiceReport::Progress(voice, done, total));
                        }
                    },
                );
                this.running
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .remove(&voice);
                report(VoiceReport::Downloaded(voice, result));
            });
        if spawned.is_err() {
            self.running
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .remove(&voice);
            eprintln!("fennecpace: the voice download could not start");
        }
    }

    /// Stops the download of `voice`, if one runs; it reports
    /// [`VoiceFailure::Cancelled`].
    pub fn cancel(&self, voice: VoiceChoice) {
        if let Some(flag) = self
            .running
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(&voice)
        {
            flag.store(true, Ordering::Relaxed);
        }
    }

    /// Removes `voice` on a thread of its own and reports [`VoiceReport::Removed`].
    pub fn remove(&self, voice: VoiceChoice, report: impl Fn(VoiceReport) + Send + 'static) {
        let root = self.root.clone();
        let spawned = std::thread::Builder::new()
            .name("fennecpace-voice-remove".to_owned())
            .spawn(move || report(VoiceReport::Removed(voice, remove(&root, voice))));
        if spawned.is_err() {
            eprintln!("fennecpace: the voice could not be removed");
        }
    }
}
