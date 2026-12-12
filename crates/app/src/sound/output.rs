//! The system's default audio output through `cpal` (cargo feature `sound`).
//!
//! Kept small on purpose. One thread for the whole app opens the default output device, keeps
//! the stream (a stream may not be movable between threads on every platform) and turns each job
//! into samples: a cue tone is rendered into the tone queue, a spoken sentence is brought to the
//! output's rate and the cue volume ([`mix`]) and replaces the speech still playing. The audio
//! callback adds the two queues and passes the sum through [`mix::limit`], so a tone and a
//! sentence may overlap without clipping.
//!
//! [`Output::play`] and [`Speech::play`] only send a message: they never block the driver. If
//! the device cannot be opened, that is reported once on stderr and every later cue is dropped;
//! the speech side hears of it and lets the old voice speak instead. Nothing ever fails the run.

use std::collections::VecDeque;
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Condvar, Mutex, OnceLock, PoisonError};
use std::time::Duration;

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{FromSample, SampleFormat, SizedSample, StreamConfig};
use fennecpace_core::cues::Cue;

use super::{CuePlayer, VoiceSink, mix, tones};
use crate::model::Volume;

/// Samples waiting for the callback, mono.
#[derive(Debug, Default)]
struct Queues {
    tones: VecDeque<f32>,
    speech: VecDeque<f32>,
}

type Shared = Arc<Mutex<Queues>>;

/// Longest backlog of tones kept, in seconds of sound. Older cues would be stale; new ones are
/// dropped while the queue is this full.
const MAX_BACKLOG_S: usize = 2;

/// How long a sentence waits for the output to open before the old voice takes it.
const OPEN_WAIT: Duration = Duration::from_secs(3);

/// What the audio thread is asked to do.
enum Job {
    Tone(Cue, Volume),
    Speech(Vec<f32>, u32, Volume),
    Hush,
}

/// Whether the output is open: its sample rate, or why not.
type Opened = Option<Result<u32, String>>;

/// The app's one audio thread, started on first use.
struct Device {
    jobs: Sender<Job>,
    opened: Arc<(Mutex<Opened>, Condvar)>,
}

fn device() -> &'static Device {
    static DEVICE: OnceLock<Device> = OnceLock::new();
    DEVICE.get_or_init(|| {
        let (jobs, rx) = mpsc::channel();
        let opened = Arc::new((Mutex::new(None), Condvar::new()));
        let state = Arc::clone(&opened);
        let spawned = std::thread::Builder::new()
            .name("fennecpace-sound".to_owned())
            .spawn(move || audio_thread(&rx, &state));
        if let Err(error) = spawned {
            let error = format!("the audio thread did not start ({error})");
            eprintln!("fennecpace: no sound: {error}");
            *opened.0.lock().unwrap_or_else(PoisonError::into_inner) = Some(Err(error));
        }
        Device { jobs, opened }
    })
}

/// The cue player: a sender to the audio thread.
pub struct Output {
    jobs: Sender<Job>,
}

impl Output {
    /// Starts the audio thread if it is not running yet. Never fails: a thread that cannot be
    /// spawned, or a device that cannot be opened, is reported once and the player stays silent.
    pub fn start() -> Self {
        Self {
            jobs: device().jobs.clone(),
        }
    }
}

impl CuePlayer for Output {
    fn play(&mut self, cue: Cue, volume: Volume) {
        // An unbounded send never blocks. It fails only once the audio thread is gone, which
        // was reported when it happened.
        let _gone = self.jobs.send(Job::Tone(cue, volume));
    }
}

/// The speech side of the same output.
#[derive(Debug, Clone, Copy, Default)]
pub struct Speech;

impl VoiceSink for Speech {
    fn play(&self, samples: Vec<f32>, rate: u32, volume: Volume) -> Result<(), String> {
        let device = device();
        let (lock, ready) = &*device.opened;
        let state = lock.lock().unwrap_or_else(PoisonError::into_inner);
        let (state, _) = ready
            .wait_timeout_while(state, OPEN_WAIT, |s| s.is_none())
            .unwrap_or_else(PoisonError::into_inner);
        match &*state {
            Some(Ok(_)) => device
                .jobs
                .send(Job::Speech(samples, rate, volume))
                .map_err(|_| "the audio thread has stopped".to_owned()),
            Some(Err(error)) => Err(error.clone()),
            None => Err("the audio output is still opening".to_owned()),
        }
    }

    fn hush(&self) {
        let _gone = device().jobs.send(Job::Hush);
    }
}

fn audio_thread(rx: &Receiver<Job>, opened: &(Mutex<Opened>, Condvar)) {
    let queues: Shared = Arc::default();
    let result = open(&queues);
    let (lock, ready) = opened;
    let stream = match result {
        Ok((stream, rate)) => {
            *lock.lock().unwrap_or_else(PoisonError::into_inner) = Some(Ok(rate));
            ready.notify_all();
            Some((stream, rate))
        }
        Err(error) => {
            eprintln!("fennecpace: no sound: {error}");
            *lock.lock().unwrap_or_else(PoisonError::into_inner) = Some(Err(error));
            ready.notify_all();
            None
        }
    };
    let Some((_stream, rate)) = stream else {
        // Drain the jobs until every sender is gone, so no sender ever notices.
        while rx.recv().is_ok() {}
        return;
    };
    let limit = MAX_BACKLOG_S * usize::try_from(rate).unwrap_or(usize::MAX);
    while let Ok(job) = rx.recv() {
        match job {
            Job::Tone(cue, volume) => {
                let samples = tones::render(cue, volume, rate);
                if let Ok(mut queues) = queues.lock()
                    && queues.tones.len() + samples.len() <= limit
                {
                    queues.tones.extend(samples);
                }
            }
            Job::Speech(samples, from, volume) => {
                let mut samples = mix::resample(&samples, from, rate);
                mix::level(&mut samples, volume);
                if let Ok(mut queues) = queues.lock() {
                    queues.speech = samples.into();
                }
            }
            Job::Hush => {
                if let Ok(mut queues) = queues.lock() {
                    queues.speech.clear();
                }
            }
        }
    }
}

/// Opens the default output and starts its stream. Returns the stream, which must be kept,
/// and its sample rate.
fn open(queue: &Shared) -> Result<(cpal::Stream, u32), String> {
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
    queue: &Shared,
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
                    let value = queue.as_mut().map_or(T::EQUILIBRIUM, |q| {
                        let (tone, speech) = (q.tones.pop_front(), q.speech.pop_front());
                        if tone.is_none() && speech.is_none() {
                            T::EQUILIBRIUM
                        } else {
                            let sum = tone.unwrap_or(0.0) + speech.unwrap_or(0.0);
                            T::from_sample(mix::limit(sum))
                        }
                    });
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
