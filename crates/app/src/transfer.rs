//! Device transfer (feature `phone-transfer`, stable): the QR codes hold the data itself. "Send
//! to another device" shows the user's settings (with the pace and heart-rate zones) and saved
//! workouts ("Everything"), or chosen workouts alone ("Workouts only"), as one or a few QR
//! codes, turning its pages by itself; the app's own scanner on the
//! receiving device (Android, "Scan codes") or a phone's camera app reads a code and opens its
//! `fennecpace://data?…` link in FennecPace, which collects the codes of one set and then offers
//! the ordinary import with its confirmation (everything: the settings and workouts are
//! replaced), or the import sheet of a workout file (workouts alone: they are added, nothing
//! else changes). No network.
//!
//! - [`codec`]: the binary layout of the settings and workouts (no field names, variable-length
//!   integers, a version byte first).
//! - [`payload`]: that layout packed with DEFLATE, and the bounded unpacking.
//! - [`codes`] here: the packed bytes cut into parts of at most [`BYTES_PER_CODE`], at most
//!   [`MAX_CODES`] of them, each part one link ([`link`]) and one QR code ([`qr`]).
//! - [`collect`]: the receiver's collection of the parts of one set, in any order.
//! - [`scan`]: the app's own scanner: which decoded texts go on, the debounce of the code in
//!   view, and what the scanner shows.
//!
//! Runs, saved devices and logs never travel: they are too big for codes, and devices belong
//! to the device. "Export my data" (a file) carries everything.
//!
//! # Sizes
//!
//! Measured by the tests (`sizes_against_the_json_and_per_code`, `sizes_of_typical_data`):
//!
//! - the settings alone (default) are 75 bytes in the layout, 78 packed; settings away from
//!   every default with an own pace zone 116;
//! - the built-in workouts as a workout file (JSON) packed with DEFLATE: 1 workout 290 bytes,
//!   5: 518, 10: 752, 22: 1255; in the layout packed: 54, 166, 300, 626;
//! - a part carries [`BYTES_PER_CODE`] = 1650 bytes: a link of 2504 characters, a code of
//!   version 30 at level L (137 modules a side; [`qr`] says why). One code holds the settings
//!   and some 55 workouts of a user's own (random ids, warm-up, intervals, cool-down) or all
//!   22 built-in ones (694 bytes); [`MAX_CODES`] = 8 codes (13.2 kB packed, some 450 such
//!   workouts) are the most the sheet offers: scanning more one by one is more work than
//!   copying a file.
//!
//! # Threat model
//!
//! The codes are the data: whoever sees or photographs the screen can read the settings and
//! workouts. They hold nothing else (no runs, no devices, no secrets, no address) and no code
//! is valid "later": nothing listens and nothing can be fetched with them.
//!
//! **A hostile code or link** (printed, on a web page, sent by another app; the link's scheme
//! is registered with the phone's system, so any page can open one)
//!
//! - cannot change anything by being opened: a link is parsed strictly ([`link::Part::parse`])
//!   and only ever adds a part to the collection; it opens no connection anywhere, ever;
//! - cannot make the app read or allocate much: a link is at most [`link::MAX_LINK_BYTES`]
//!   and its data at most [`BYTES_PER_CODE`], checked before decoding; a set has at most
//!   [`MAX_CODES`] parts; the packed bytes unpack to at most [`payload::MAX_INFLATED`] bytes,
//!   checked while inflating, so no decompression bomb gets through;
//! - cannot mix itself into a set unnoticed: the set id is the CRC-32 of the whole set's
//!   bytes, checked once every part is there, and a repeated part with other bytes drops the
//!   set. (The checksum guards against mistakes, not against an attacker: whoever makes a
//!   whole set of codes can make its checksum too.)
//! - *can* offer a data set of the attacker's own making. It is then read by a reader that
//!   checks every length, enum and number of the layout ([`codec`]), the settings repaired and
//!   the pace zones read by the same rules as the settings file, shown with its counts in the ordinary
//!   import's confirmation, its settings clamped as at every start, and imported only on the
//!   user's tap, never while a treadmill is connected, a run is open or a check is in
//!   progress. The confirmation says that the settings and workouts are replaced and that runs
//!   and saved devices stay as they are; workouts alone go to the import sheet of workout
//!   files, checked by its rules, and are only ever added. At worst the user confirms foreign settings and
//!   workouts; the copy of the settings file the import keeps lets them go back.
//!
//! **Out of scope**: a compromised phone or computer (it has the data anyway).
//!
//! # Session log
//!
//! Each step leaves a note (codes made: parts and bytes; a link opened: set id, part, and
//! whether it was accepted, repeated or refused and why; a set complete, dropped, or its
//! import offered, confirmed or declined). Never the data itself: [`link::LinkText`] and
//! [`link::Part`] print without it.

pub mod codec;
pub mod collect;
#[cfg(any(windows, target_os = "linux"))]
pub mod decode;
pub mod link;
pub mod payload;
pub mod qr;
pub mod scan;
#[cfg(any(windows, target_os = "linux"))]
pub mod webcam;

#[cfg(test)]
pub(crate) mod tests;

use link::{LinkText, Part};

/// Bytes of packed data in one code. See [`qr`] for why.
pub const BYTES_PER_CODE: usize = 1650;

/// Most codes in a set. Above it the sheet shows no codes and points to "Export my data".
pub const MAX_CODES: usize = 8;

/// The CRC-32 (IEEE) of `bytes`: the set id, and the checksum of the whole set.
#[must_use]
pub fn checksum(bytes: &[u8]) -> u32 {
    let mut crc = flate2::Crc::new();
    crc.update(bytes);
    crc.sum()
}

/// Why the data does not go into codes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TooMuch {
    /// Nothing to send: no workout chosen (a data set of everything always has its
    /// settings).
    Empty,
    /// More than [`MAX_CODES`] codes would be needed: how many.
    Codes(usize),
}

/// Cuts the packed bytes into the parts of one set: `ceil(len / BYTES_PER_CODE)` parts, the
/// last one possibly shorter, each carrying the set id.
///
/// # Errors
///
/// No bytes, or more than [`MAX_CODES`] parts' worth.
pub fn codes(bytes: &[u8]) -> Result<Vec<Part>, TooMuch> {
    if bytes.is_empty() {
        return Err(TooMuch::Empty);
    }
    let count = bytes.len().div_ceil(BYTES_PER_CODE);
    if count > MAX_CODES {
        return Err(TooMuch::Codes(count));
    }
    let set = checksum(bytes);
    let count_u8 = u8::try_from(count).map_err(|_| TooMuch::Codes(count))?;
    Ok(bytes
        .chunks(BYTES_PER_CODE)
        .zip(1_u8..)
        .map(|(chunk, index)| Part {
            set,
            index,
            count: count_u8,
            bytes: chunk.to_vec(),
        })
        .collect())
}

/// The bytes of a complete set, on their way to be unpacked. Prints as its length only.
#[derive(Clone, PartialEq, Eq)]
pub struct Packed(pub Vec<u8>);

impl std::fmt::Debug for Packed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Packed({} bytes)", self.0.len())
    }
}

/// What "Send to another device" shows: the links of the set's codes, in order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CodeSet {
    /// The set id.
    pub set: u32,
    /// One link a code.
    pub links: Vec<LinkText>,
    /// Packed bytes in all codes together.
    pub bytes: usize,
}

/// Packs the settings and workouts and cuts them into codes.
///
/// # Errors
///
/// Too much for codes ([`TooMuch::Codes`], also for a text the receiver would not unpack), or
/// serialisation failed (it does not for these types).
pub fn encode(
    settings: &crate::model::settings::Settings,
    workouts: &[fennecpace_core::workout::model::Workout],
) -> Result<CodeSet, TooMuch> {
    pack(&payload::binary(settings, workouts))
}

/// Packs workouts alone (no settings) and cuts them into codes. The receiver adds them to
/// its own.
///
/// # Errors
///
/// No workout ([`TooMuch::Empty`]), or too much for codes as [`encode`].
pub fn encode_workouts(
    workouts: &[fennecpace_core::workout::model::Workout],
) -> Result<CodeSet, TooMuch> {
    if workouts.is_empty() {
        return Err(TooMuch::Empty);
    }
    pack(&payload::binary_workouts(workouts))
}

/// The layout's bytes packed and cut into codes.
fn pack(binary: &[u8]) -> Result<CodeSet, TooMuch> {
    if binary.len() > payload::MAX_INFLATED {
        return Err(TooMuch::Codes(MAX_CODES + 1));
    }
    let bytes = payload::deflate(binary).map_err(|_| TooMuch::Empty)?;
    let parts = codes(&bytes)?;
    Ok(CodeSet {
        set: parts.first().map_or(0, |p| p.set),
        links: parts.iter().map(Part::to_text).collect(),
        bytes: bytes.len(),
    })
}
