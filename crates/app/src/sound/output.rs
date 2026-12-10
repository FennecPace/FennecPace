//! The system's default audio output through `cpal` (cargo feature `sound`).
//!
//! Kept small on purpose. A thread of its own opens the default output device, keeps the
//! stream (a stream may not be movable between threads on every platform) and renders each cue
//! into a queue that the audio callback drains. [`Output::play`] only sends a message: it never
//! blocks the driver. If the device cannot be opened, that is reported once on stderr and every
//! later cue is dropped; nothing ever fails the run.

use std::collections::VecDeque;
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{FromSample, SampleFormat, SizedSample, StreamConfig};
use fennecpace_core::cues::Cue;

use super::{CuePlayer, tones};
use crate::model::Volume;

/// Samples waiting for the callback, mono.
type Queue = Arc<Mutex<VecDeque<f32>>>;

/// Longest backlog kept, in seconds of sound. Older cues would be stale; new ones are dropped
/// while the queue is this full.
const MAX_BACKLOG_S: usize = 2;

/// The player: a sender to the audio thread.
pub struct Output {
    cues: Sender<(Cue, Volume)>,
}

impl Output {
    /// Starts the audio thread. Never fails: a thread that cannot be spawned, or a device that
    /// cannot be opened, is reported once and the player stays silent.
    pub fn start() -> Self {
        let (cues, rx) = mpsc::channel();
        let spawned = std::thread::Builder::new()
            .name("fennecpace-sound".to_owned())
            .spawn(move || audio_thread(&rx));
        if let Err(error) = spawned {
            eprintln!("fennecpace: no sound: the audio thread did not start ({error})");
        }
        Self { cues }
    }
}

impl CuePlayer for Output {
    fn play(&mut self, cue: Cue, volume: Volume) {
        // An unbounded send never blocks. It fails only once the audio thread is gone, which
        // was reported when it happened.
        let _gone = self.cues.send((cue, volume));
    }
}

fn audio_thread(rx: &Receiver<(Cue, Volume)>) {
    let queue: Queue = Arc::new(Mutex::new(VecDeque::new()));
    let opened = open(&queue);
    let (_stream, rate) = match opened {
        Ok(opened) => opened,
        Err(error) => {
            eprintln!("fennecpace: no sound: {error}");
            // Drain the cues until the player is dropped, so the sender never notices.
            while rx.recv().is_ok() {}
            return;
        }
    };
    let limit = MAX_BACKLOG_S * usize::try_from(rate).unwrap_or(usize::MAX);
    while let Ok((cue, volume)) = rx.recv() {
        let samples = tones::render(cue, volume, rate);
        if let Ok(mut queue) = queue.lock()
            && queue.len() + samples.len() <= limit
        {
            queue.extend(samples);
        }
    }
}

/// Opens the default output and starts its stream. Returns the stream, which must be kept,
/// and its sample rate.
fn open(queue: &Queue) -> Result<(cpal::Stream, u32), String> {
    let host = cpal::default_host();
    let device = host
        .default_output_device()
        .ok_or_else(|| "no audio output device".to_owned())?;
    let supported = device
        .default_output_config()
        .map_err(|e| format!("no usable output configuration ({e})"))?;
    let format = supported.sample_format();
    let config = supported.config();
    let stream = match format {
        SampleFormat::F32 => build::<f32>(&device, config, queue),
        SampleFormat::F64 => build::<f64>(&device, config, queue),
        SampleFormat::I16 => build::<i16>(&device, config, queue),
        SampleFormat::U16 => build::<u16>(&device, config, queue),
        SampleFormat::I32 => build::<i32>(&device, config, queue),
        SampleFormat::U32 => build::<u32>(&device, config, queue),
        SampleFormat::I8 => build::<i8>(&device, config, queue),
        SampleFormat::U8 => build::<u8>(&device, config, queue),
        other => return Err(format!("unsupported sample format {other:?}")),
    }?;
    stream
        .play()
        .map_err(|e| format!("the audio stream did not start ({e})"))?;
    Ok((stream, config.sample_rate))
}

fn build<T>(
    device: &cpal::Device,
    config: StreamConfig,
    queue: &Queue,
) -> Result<cpal::Stream, String>
where
    T: SizedSample + FromSample<f32>,
{
    let channels = usize::from(config.channels).max(1);
    let queue = Arc::clone(queue);
    let mut reported = false;
    device
        .build_output_stream(
            config,
            move |data: &mut [T], _: &cpal::OutputCallbackInfo| {
                // Never wait in the audio callback: if the lock is busy, play silence now.
                let mut queue = queue.try_lock().ok();
                for frame in data.chunks_mut(channels) {
                    let value = queue
                        .as_mut()
                        .and_then(|q| q.pop_front())
                        .map_or(T::EQUILIBRIUM, T::from_sample);
                    frame.fill(value);
                }
            },
            move |error| {
                if !reported {
                    reported = true;
                    eprintln!("fennecpace: sound output error: {error}");
                }
            },
            None,
        )
        .map_err(|e| format!("the audio output could not be opened ({e})"))
}
