//! The pictures of the map behind a route ([`crate::model::map`]): fetched from OpenStreetMap
//! and kept in `<config dir>/map-tiles/`.
//!
//! OpenStreetMap's servers are run on donations, and its rules for their use are kept here: only
//! what the model asks for is fetched (the part of the map on screen, nothing ahead), the app
//! names itself and its page in every request, and a picture is kept for [`KEEP`] before it is
//! asked for again. The map itself always shows whose it is.
//!
//! The service sees the tile's address, so roughly where the route is, and the address of the
//! device. It gets nothing else: not the route, not the run.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use fennecpace_update::url::Policy;

use crate::background::on_own_thread;
use crate::model::map::{TileId, TileReport};
use crate::persist::write_atomic;
use crate::update::Client;

/// Name of the folder next to the settings file.
pub const DIR: &str = "map-tiles";

/// Where the pictures come from.
const BASE: &str = "https://tile.openstreetmap.org";

/// How long a picture is used before it is asked for again. The service asks for 7 days at
/// least; streets change slowly.
const KEEP: Duration = Duration::from_secs(30 * 24 * 3600);

/// Most pictures kept, about 60 MB; the oldest go first.
const MAX_KEPT: usize = 3000;

/// Largest picture taken.
const MAX_BYTES: u64 = 1024 * 1024;

/// Threads that fetch: the service asks for few connections at a time.
const THREADS: usize = 2;

const PNG: &[u8] = b"\x89PNG\r\n\x1a\n";

/// The store of the pictures.
#[derive(Debug, Clone)]
pub struct MapTiles {
    dir: PathBuf,
    client: Client,
    base: String,
}

impl MapTiles {
    /// The pictures kept in `dir`. The oldest beyond [`MAX_KEPT`] are removed, on a thread of
    /// its own.
    #[must_use]
    pub fn new(dir: PathBuf) -> Self {
        let agent = format!(
            "{} (+https://github.com/{})",
            fennecpace_update::user_agent(&crate::update::running_version().to_string()),
            fennecpace_update::REPOSITORY
        );
        let folder = dir.clone();
        on_own_thread(
            "fennecpace-map-clean",
            move || remove_oldest(&folder, MAX_KEPT),
            |()| {},
            |_| {},
        );
        Self::with_source(dir, Client::new(Policy::maps(), agent), BASE.to_owned())
    }

    /// The pictures kept in `dir`, fetched through `client` from `base` (tests).
    #[must_use]
    pub const fn with_source(dir: PathBuf, client: Client, base: String) -> Self {
        Self { dir, client, base }
    }

    /// Gets `ids`, from the folder or the service, on threads of its own. `report` is called
    /// once for each.
    pub fn load(&self, ids: Vec<TileId>, report: impl Fn(TileReport) + Send + Sync + 'static) {
        let report = Arc::new(report);
        let mut shares = vec![Vec::new(); THREADS.min(ids.len())];
        for (i, id) in ids.into_iter().enumerate() {
            let count = shares.len();
            shares[i % count].push(id);
        }
        for share in shares {
            for_each(self.clone(), share, Arc::clone(&report));
        }
    }

    fn get(&self, id: TileId) -> Result<PathBuf, String> {
        let file = self.dir.join(format!("{}-{}-{}.png", id.zoom, id.x, id.y));
        let age = age_of(&file);
        if age.is_some_and(|age| age < KEEP) {
            return Ok(file);
        }
        match self.fetch(id, &file) {
            Ok(()) => Ok(file),
            // An old map is better than none.
            Err(_) if age.is_some() => Ok(file),
            Err(why) => Err(why),
        }
    }

    fn fetch(&self, id: TileId, file: &Path) -> Result<(), String> {
        let url = format!("{}/{}/{}/{}.png", self.base, id.zoom, id.x, id.y);
        let picture = self
            .client
            .fetch(&url, "image/png", MAX_BYTES)
            .map_err(|e| e.to_string())?;
        if !picture.starts_with(PNG) {
            return Err("not a picture".to_owned());
        }
        std::fs::create_dir_all(&self.dir).map_err(|e| e.to_string())?;
        write_atomic(file, &picture).map_err(|e| e.to_string())
    }
}

/// Gets `ids` one after the other on one thread. Each is answered, also if the work ends
/// unexpectedly.
fn for_each<R>(tiles: MapTiles, mut ids: Vec<TileId>, report: Arc<R>)
where
    R: Fn(TileReport) + Send + Sync + 'static,
{
    let Some(id) = ids.pop() else { return };
    let answer = Arc::clone(&report);
    let next = tiles.clone();
    on_own_thread(
        "fennecpace-map",
        move || tiles.get(id),
        move |file| {
            answer(TileReport { id, file });
            for_each(next, ids, report);
        },
        Err,
    );
}

/// How old the file is; `None` if there is none. One from the future counts as new.
fn age_of(file: &Path) -> Option<Duration> {
    let written = std::fs::metadata(file).ok()?.modified().ok()?;
    Some(
        SystemTime::now()
            .duration_since(written)
            .unwrap_or_default(),
    )
}

/// Removes the oldest pictures of `dir` until `most` are left.
fn remove_oldest(dir: &Path, most: usize) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    let mut files: Vec<(Duration, PathBuf)> = entries
        .filter_map(|entry| {
            let path = entry.ok()?.path();
            let picture = path.extension().is_some_and(|e| e == "png");
            if !picture {
                return None;
            }
            Some((age_of(&path)?, path))
        })
        .collect();
    files.sort_unstable();
    for (_, path) in files.iter().skip(most) {
        // One that cannot be removed is tried again at the next start.
        let _ = std::fs::remove_file(path);
    }
}

#[cfg(test)]
mod tests;
