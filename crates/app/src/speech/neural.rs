//! The built-in voice: a neural voice model run in the app, played through the app's own audio
//! output beside the cue tones, with the platform's old voice behind it.
//!
//! [`Neural`] is the [`Speaker`]. Its engine runs on a [`Worker`] thread like every desktop
//! engine (newest sentence wins, stop cuts speech off). The model is loaded on that thread when
//! [`Speaker::prepare`] asks for it (at start when voice cues are on, and when they are switched
//! on) or with the first sentence. Which model: the voice of [`Speaker::use_voice`] (built in or
//! downloaded); if that one cannot be loaded, the built-in one where the app ships one (not on
//! Android); if that cannot either, none.
//! A model already loaded speaks on while another one loads. With the system's voice picked no
//! model is kept. While no model is loaded, every sentence goes to the old voice at once: "Treadmill connection lost." is never dropped
//! because the model is still loading or failed. A sentence the model cannot say (a word it
//! does not know, an inference error) or the audio output cannot play goes to the old voice
//! too.
//!
//! The model itself is behind [`Synth`], so this logic is tested with a fake one; the real one
//! is `onnx` (cargo feature `voice`).

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU64, Ordering};

use serde::Deserialize;

use super::worker::{Engine, Worker};
use super::{Speaker, lexicon};
use crate::model::Volume;
use crate::model::voices::VoiceChoice;
use crate::sound::VoiceSink;

/// Turns a sentence into speech samples. Used on the speech thread only.
pub trait Synth {
    /// The sample rate of what [`Synth::synth`] returns, in Hz.
    fn rate(&self) -> u32;

    /// `text` (never empty) as mono samples at [`Synth::rate`].
    ///
    /// # Errors
    ///
    /// The model cannot say it, in plain words.
    fn synth(&mut self, text: &str) -> Result<Vec<f32>, String>;
}

/// Loads the model of a voice (never the system's); run on the speech thread.
pub type Loader = Box<dyn FnMut(VoiceChoice) -> Result<Box<dyn Synth>, String> + Send>;

/// The voice's settings file (`voice.onnx.json`), the parts the app needs.
#[derive(Debug, Clone, PartialEq)]
pub struct VoiceConfig {
    /// Output sample rate in Hz.
    pub rate: u32,
    /// Noise, length and noise width scales, in the order the model takes them.
    pub scales: [f32; 3],
    ids: HashMap<String, Vec<i64>>,
    /// Phoneme pairs the model takes as one symbol ("aɪ"), longest match first.
    clusters: Vec<String>,
}

#[derive(Deserialize)]
struct RawConfig {
    audio: RawAudio,
    inference: RawInference,
    phoneme_id_map: HashMap<String, Vec<i64>>,
    #[serde(default)]
    vowel_clusters: Vec<Vec<String>>,
}

#[derive(Deserialize)]
struct RawAudio {
    sample_rate: u32,
}

#[derive(Deserialize)]
struct RawInference {
    noise_scale: f32,
    length_scale: f32,
    noise_w: f32,
}

/// Start, end and the pad written after each phoneme.
const START: &str = "^";
const END: &str = "$";
const PAD: &str = "_";

impl VoiceConfig {
    /// Reads the settings file's text.
    ///
    /// # Errors
    ///
    /// Not the expected JSON, a sample rate of 0, or no start, end or pad symbol.
    pub fn parse(json: &str) -> Result<Self, String> {
        let raw: RawConfig =
            serde_json::from_str(json).map_err(|e| format!("voice settings unreadable: {e}"))?;
        if raw.audio.sample_rate == 0 {
            return Err("voice settings: sample rate 0".to_owned());
        }
        for symbol in [START, END, PAD] {
            if raw.phoneme_id_map.get(symbol).is_none_or(Vec::is_empty) {
                return Err(format!("voice settings: no id for \"{symbol}\""));
            }
        }
        let mut clusters: Vec<String> = raw
            .vowel_clusters
            .into_iter()
            .map(|pair| pair.concat())
            .filter(|c| raw.phoneme_id_map.contains_key(c))
            .collect();
        clusters.sort_by_key(|c| std::cmp::Reverse(c.chars().count()));
        Ok(Self {
            rate: raw.audio.sample_rate,
            scales: [
                raw.inference.noise_scale,
                raw.inference.length_scale,
                raw.inference.noise_w,
            ],
            ids: raw.phoneme_id_map,
            clusters,
        })
    }

    /// The model's input for `phonemes` (see [`lexicon::phonemes`]): start, each phoneme
    /// followed by the pad, end.
    ///
    /// # Errors
    ///
    /// A phoneme the model has no id for.
    pub fn ids(&self, phonemes: &str) -> Result<Vec<i64>, String> {
        let id = |symbol: &str| self.ids.get(symbol).map(Vec::as_slice);
        let pad = id(PAD).unwrap_or_default();
        let mut out = Vec::with_capacity(phonemes.len() * 2 + 3);
        out.extend_from_slice(id(START).unwrap_or_default());
        out.extend_from_slice(pad);
        let mut rest = phonemes;
        while let Some(c) = rest.chars().next() {
            let cluster = self.clusters.iter().find(|c| rest.starts_with(c.as_str()));
            let symbol = cluster.map_or(&rest[..c.len_utf8()], String::as_str);
            let ids = id(symbol).ok_or_else(|| format!("the voice has no phoneme \"{symbol}\""))?;
            out.extend_from_slice(ids);
            out.extend_from_slice(pad);
            rest = &rest[symbol.len()..];
        }
        out.extend_from_slice(id(END).unwrap_or_default());
        Ok(out)
    }

    /// The model's input for a sentence.
    ///
    /// # Errors
    ///
    /// The sentence cannot be said ([`lexicon::phonemes`], [`Self::ids`]).
    pub fn sentence(&self, text: &str) -> Result<Vec<i64>, String> {
        self.ids(&lexicon::phonemes(text)?)
    }
}

/// No model loaded.
const NONE: u8 = u8::MAX;

#[expect(clippy::cast_possible_truncation, reason = "ten voices, far below 255")]
const fn code(voice: VoiceChoice) -> u8 {
    voice.index() as u8
}

fn voice_of(code: u8) -> Option<VoiceChoice> {
    VoiceChoice::ALL.get(usize::from(code)).copied()
}

/// What the driver's side and the speech thread share.
#[derive(Debug)]
struct Shared {
    /// Voice cues were asked for: the model may be loaded.
    armed: AtomicBool,
    /// The voice the user wants ([`code`]).
    wanted: AtomicU8,
    /// The voice whose model is loaded ([`code`]), or [`NONE`].
    loaded: AtomicU8,
    /// Counts every change of voice: the speech thread forgets which voices failed to load and
    /// tries them again (a voice may have been downloaded again meanwhile).
    changes: AtomicU64,
    volume: AtomicU8,
    /// Counts every sentence and stop handed to the model; a sentence made while a newer one
    /// came in is dropped instead of played.
    latest: AtomicU64,
}

const fn volume_code(volume: Volume) -> u8 {
    match volume {
        Volume::Quiet => 0,
        Volume::Normal => 1,
        Volume::Loud => 2,
    }
}

const fn volume_of(code: u8) -> Volume {
    match code {
        0 => Volume::Quiet,
        2 => Volume::Loud,
        _ => Volume::Normal,
    }
}

/// The built-in and downloaded voices, with the old one behind them.
#[derive(Debug)]
pub struct Neural {
    worker: Worker,
    shared: Arc<Shared>,
    fallback: Arc<dyn Speaker>,
}

/// Which voices [`Neural`] tries: the wanted one, then the voice that ships with the app
/// (`bundled`, `None` on Android).
fn targets(wanted: VoiceChoice, bundled: Option<VoiceChoice>) -> Vec<VoiceChoice> {
    let mut targets = vec![wanted];
    targets.extend(bundled.filter(|b| *b != wanted));
    targets
}

impl Neural {
    /// Starts the speech thread. No model is loaded yet: see [`Speaker::prepare`]. `bundled`
    /// is the voice that ships with the app ([`VoiceChoice::BUNDLED`]): the one tried when the
    /// wanted voice does not load, and the voice until [`Speaker::use_voice`] says otherwise
    /// (without one, the system's).
    ///
    /// # Errors
    ///
    /// The thread could not start.
    pub fn spawn(
        fallback: Arc<dyn Speaker>,
        sink: Arc<dyn VoiceSink>,
        loader: Loader,
        bundled: Option<VoiceChoice>,
    ) -> Result<Self, String> {
        let shared = Arc::new(Shared {
            armed: AtomicBool::new(false),
            wanted: AtomicU8::new(code(VoiceChoice::default_for(bundled))),
            loaded: AtomicU8::new(NONE),
            changes: AtomicU64::new(0),
            volume: AtomicU8::new(volume_code(Volume::Normal)),
            latest: AtomicU64::new(0),
        });
        let engine_shared = Arc::clone(&shared);
        let engine_fallback = Arc::clone(&fallback);
        let worker = Worker::spawn("fennecpace-voice", move || {
            Ok(ModelEngine {
                loader,
                synth: None,
                failed: Vec::new(),
                changes_seen: 0,
                bundled,
                sink,
                fallback: engine_fallback,
                shared: engine_shared,
            })
        })?;
        Ok(Self {
            worker,
            shared,
            fallback,
        })
    }

    /// The voice whose model is loaded.
    fn loaded(&self) -> Option<VoiceChoice> {
        voice_of(self.shared.loaded.load(Ordering::Acquire))
    }

    fn ready(&self) -> bool {
        self.loaded().is_some()
    }

    fn wants_system(&self) -> bool {
        voice_of(self.shared.wanted.load(Ordering::Acquire)) == Some(VoiceChoice::System)
    }
}

impl Speaker for Neural {
    fn available(&self) -> bool {
        true
    }

    fn voices(&self) -> bool {
        true
    }

    fn prepare(&self) {
        self.shared.armed.store(true, Ordering::Release);
    }

    fn use_voice(&self, voice: VoiceChoice) {
        let before = self.shared.wanted.swap(code(voice), Ordering::AcqRel);
        if before != code(voice) {
            self.shared.changes.fetch_add(1, Ordering::AcqRel);
        }
    }

    fn set_volume(&self, volume: Volume) {
        self.shared
            .volume
            .store(volume_code(volume), Ordering::Relaxed);
        self.fallback.set_volume(volume);
    }

    fn speak(&self, text: &str) -> Result<(), String> {
        self.prepare();
        if self.wants_system() {
            // The system's voice was picked; a model sentence still playing is cut off.
            self.shared.latest.fetch_add(1, Ordering::AcqRel);
            let quiet = self.worker.stop();
            self.fallback.speak(text).and(quiet)
        } else if self.ready() {
            self.shared.latest.fetch_add(1, Ordering::AcqRel);
            // The old voice may still be saying a sentence from while the model loaded.
            let quiet = self.fallback.stop();
            self.worker.speak(text).and(quiet)
        } else {
            // A model that failed to load is reported once, with the sentence still said.
            let earlier = self.worker.take_failure();
            self.fallback.speak(text)?;
            earlier.map_or(Ok(()), Err)
        }
    }

    fn stop(&self) -> Result<(), String> {
        self.shared.latest.fetch_add(1, Ordering::AcqRel);
        let model = self.worker.stop();
        let old = self.fallback.stop();
        model.and(old)
    }
}

/// The speech thread's side.
struct ModelEngine {
    loader: Loader,
    synth: Option<(VoiceChoice, Box<dyn Synth>)>,
    /// Voices that failed to load since the last change of voice.
    failed: Vec<VoiceChoice>,
    changes_seen: u64,
    /// The voice that ships with the app, tried after the wanted one.
    bundled: Option<VoiceChoice>,
    sink: Arc<dyn VoiceSink>,
    fallback: Arc<dyn Speaker>,
    shared: Arc<Shared>,
}

impl ModelEngine {
    /// Lets the old voice say `text` because of `why`; hands `why` back to be reported.
    fn fall_back(&self, text: &str, why: String) -> Result<(), String> {
        let _ = self.fallback.speak(text);
        Err(format!("{why}; the old voice said it"))
    }

    fn unload(&mut self) {
        self.synth = None;
        self.shared.loaded.store(NONE, Ordering::Release);
    }
}

impl Engine for ModelEngine {
    fn say(&mut self, text: &str) -> Result<(), String> {
        let epoch = self.shared.latest.load(Ordering::Acquire);
        let Some((_, synth)) = self.synth.as_mut() else {
            return self.fall_back(text, "the built-in voice is not loaded".to_owned());
        };
        match synth.synth(text) {
            Ok(samples) => {
                if self.shared.latest.load(Ordering::Acquire) != epoch {
                    // A newer sentence or a stop came in while this one was made.
                    return Ok(());
                }
                let volume = volume_of(self.shared.volume.load(Ordering::Relaxed));
                let rate = synth.rate();
                match self.sink.play(samples, rate, volume) {
                    Ok(()) => Ok(()),
                    Err(why) => self.fall_back(text, why),
                }
            }
            Err(why) => self.fall_back(text, why),
        }
    }

    fn hush(&mut self) -> Result<(), String> {
        self.sink.hush();
        Ok(())
    }

    /// Loads the model the user wants, else the built-in one (if any); the model before stays until
    /// the new one is loaded. With the system's voice wanted, or none that loads, no model is
    /// kept and the old voice speaks.
    fn tick(&mut self) -> Result<(), String> {
        if !self.shared.armed.load(Ordering::Acquire) {
            return Ok(());
        }
        let changes = self.shared.changes.load(Ordering::Acquire);
        if changes != self.changes_seen {
            self.changes_seen = changes;
            self.failed.clear();
        }
        let Some(wanted) = voice_of(self.shared.wanted.load(Ordering::Acquire)) else {
            return Ok(());
        };
        if wanted == VoiceChoice::System {
            self.unload();
            return Ok(());
        }
        let mut errors = Vec::new();
        for target in targets(wanted, self.bundled) {
            if self.failed.contains(&target) {
                continue;
            }
            if self.synth.as_ref().is_some_and(|(v, _)| *v == target) {
                return Ok(());
            }
            match (self.loader)(target) {
                Ok(synth) => {
                    self.synth = Some((target, synth));
                    self.shared.loaded.store(code(target), Ordering::Release);
                    return errors.into_iter().next().map_or(Ok(()), Err);
                }
                Err(why) => {
                    self.failed.push(target);
                    errors.push(format!(
                        "the voice \"{}\" could not be loaded: {why}",
                        target.label()
                    ));
                }
            }
        }
        if self.synth.is_some() {
            self.unload();
        }
        match errors.into_iter().next() {
            Some(first) => Err(format!("{first}; the old voice speaks")),
            None => Ok(()),
        }
    }
}

#[cfg(test)]
mod tests;
