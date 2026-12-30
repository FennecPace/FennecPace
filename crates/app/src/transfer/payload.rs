//! What the codes carry: everything (the settings, with the pace and heart-rate zones in them,
//! and the saved workouts) or workouts alone, in the binary layout of [`codec`], compressed
//! with DEFLATE (RFC 1951, raw, no header). No runs, no saved devices, no logs.
//!
//! Reading is bounded: the inflated bytes may be at most [`MAX_INFLATED`], checked while
//! inflating, so a small hostile stream cannot unpack into a large one; the stream must end
//! exactly where the bytes end. Then [`codec::decode`] checks every length and value.

use std::io::Read;

use fennecpace_core::workout::model::Workout;
use flate2::Compression;
use flate2::bufread::{DeflateDecoder, DeflateEncoder};

use super::codec::{self, DataSet};
use crate::backup::{DataFile, Scope};
use crate::model::saved::SavedDevices;
use crate::model::settings::Settings;
use crate::workout_file::{self, WorkoutFile};

/// Most bytes the inflated data may have: 256 KiB. Eight full codes hold some 13 kB packed;
/// the layout packs 1.5 to 3 times, so real data stays far below. A stream that unpacks to
/// more is refused while it unpacks.
pub const MAX_INFLATED: usize = 256 * 1024;

/// Why the bytes of a complete set are not a data set.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UnpackError {
    /// The DEFLATE stream is broken, cut short, or followed by more bytes.
    Damaged,
    /// It unpacks to more than [`MAX_INFLATED`] bytes.
    TooBig,
    /// What it unpacks to is no data set of the layout: why.
    Unreadable(String),
}

impl std::fmt::Display for UnpackError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Damaged => f.write_str("the codes hold no readable data"),
            Self::TooBig => f.write_str("the codes unpack to more data than the app accepts"),
            Self::Unreadable(why) => f.write_str(why),
        }
    }
}

/// The data set in the binary layout, not yet packed.
#[must_use]
pub fn binary(settings: &Settings, workouts: &[Workout]) -> Vec<u8> {
    codec::encode(settings, workouts)
}

/// Workouts alone in the binary layout, not yet packed.
#[must_use]
pub fn binary_workouts(workouts: &[Workout]) -> Vec<u8> {
    codec::encode_workouts(workouts)
}

/// What a complete set holds, unpacked and checked.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Unpacked {
    /// Everything: a data file for the ordinary import's confirmation, with settings and
    /// workouts only ([`Scope::SettingsAndWorkouts`]): they replace the receiver's.
    Everything(Box<DataFile>),
    /// Workouts alone: read and checked as the workouts of a workout file are, for its
    /// import sheet. They are added to the receiver's; nothing else changes.
    Workouts(WorkoutFile),
}

/// Raw DEFLATE at the best compression.
///
/// # Errors
///
/// Never for bytes in memory; the reader's error otherwise.
pub fn deflate(bytes: &[u8]) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    DeflateEncoder::new(bytes, Compression::best())
        .read_to_end(&mut out)
        .map_err(|e| e.to_string())?;
    Ok(out)
}

/// Inflates at most [`MAX_INFLATED`] bytes; the stream must end with the input.
///
/// # Errors
///
/// [`UnpackError::Damaged`] or [`UnpackError::TooBig`].
pub fn inflate(bytes: &[u8]) -> Result<Vec<u8>, UnpackError> {
    let mut decoder = DeflateDecoder::new(bytes);
    let mut out = Vec::new();
    let limit = u64::try_from(MAX_INFLATED).unwrap_or(u64::MAX) + 1;
    (&mut decoder)
        .take(limit)
        .read_to_end(&mut out)
        .map_err(|_| UnpackError::Damaged)?;
    if out.len() > MAX_INFLATED {
        return Err(UnpackError::TooBig);
    }
    if !decoder.into_inner().is_empty() {
        // Bytes after the end of the stream: not what a sender writes.
        return Err(UnpackError::Damaged);
    }
    Ok(out)
}

#[cfg(test)]
impl Unpacked {
    /// The data file of everything, `None` for workouts alone.
    pub fn into_everything(self) -> Option<DataFile> {
        match self {
            Self::Everything(data) => Some(*data),
            Self::Workouts(_) => None,
        }
    }
}

/// Unpacks and checks the bytes of a complete set: see [`Unpacked`].
///
/// # Errors
///
/// Why the bytes are not a data set: see [`UnpackError`].
pub fn unpack(bytes: &[u8]) -> Result<Unpacked, UnpackError> {
    match codec::decode(&inflate(bytes)?).map_err(|e| UnpackError::Unreadable(e.to_string()))? {
        DataSet::Everything(settings, workouts) => Ok(Unpacked::Everything(Box::new(DataFile {
            settings: *settings,
            workouts,
            devices: SavedDevices::default(),
            runs: Vec::new(),
            scope: Scope::SettingsAndWorkouts,
        }))),
        DataSet::Workouts(workouts) => Ok(Unpacked::Workouts(workout_file::received(workouts))),
    }
}
