//! Cue sounds: short synthesized tones for the cues of [`fennecpace_core::cues`].
//!
//! - [`tones`]: the sound of each cue as PCM samples, in plain Rust and always built, so the
//!   synthesis is tested on every host.
//! - [`CuePlayer`]: what the driver hands a cue to. The default build plays nothing
//!   ([`Silent`]); with the cargo feature `sound` [`default_player`] opens the system's default
//!   audio output (`output`, through `cpal`).
//!
//! Sound is never in the way of a run: [`CuePlayer::play`] returns at once, and an audio output
//! that cannot be opened is reported once on stderr and then stays silent. The cues show on
//! screen in every case.

pub mod tones;

#[cfg(feature = "sound")]
mod output;

use fennecpace_core::cues::Cue;

use crate::model::Volume;

/// Plays cue sounds. Called on the driver thread: it must never block.
pub trait CuePlayer: Send {
    /// Sounds `cue` at `volume`, or drops it. Never blocks, never fails the caller.
    fn play(&mut self, cue: Cue, volume: Volume);
}

/// A player that plays nothing: the build without the `sound` feature, and tests.
#[derive(Debug, Clone, Copy, Default)]
pub struct Silent;

impl CuePlayer for Silent {
    fn play(&mut self, _cue: Cue, _volume: Volume) {}
}

/// Whether this build can play sound at all (the cargo feature `sound`).
pub const AVAILABLE: bool = cfg!(feature = "sound");

/// The player for this build: the system's default audio output with the `sound` feature,
/// [`Silent`] without it. The output is opened lazily on a thread of its own.
#[must_use]
pub fn default_player() -> Box<dyn CuePlayer> {
    #[cfg(feature = "sound")]
    {
        Box::new(output::Output::start())
    }
    #[cfg(not(feature = "sound"))]
    {
        Box::new(Silent)
    }
}
