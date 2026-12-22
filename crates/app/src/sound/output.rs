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
//! the device cannot be opened, that is reported once on stderr and the cue is dropped; the
//! speech side hears of it and lets the old voice speak instead. A device that goes away
//! (headphones unplugged) is replaced by the default one of that moment, and while there is none
//! every new cue tries again. Nothing ever fails the run.

use std::collections::VecDeque;
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Condvar, Mutex, OnceLock, PoisonError};
use std::time::{Duration, Instant};

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{ErrorKind, FromSample, SampleFormat, SizedSample, StreamConfig};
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

/// A stream lost sooner than this after it was opened is not opened again at once but with the
/// next cue, so a broken device does not keep the thread busy.
const REOPEN_PAUSE: Duration = Duration::from_secs(1);

/// What the audio thread is asked to do.
enum Job {
    Tone(Cue, Volume),
    Speech(Vec<f32>, u32, Volume),
    Hush,
    /// The stream with this number lost its device.
    Lost(u32),
    /// Open the output if it is not open.
    Open,
}

/// Whether the output is open, or why not; `None` while it is being opened.
type Opened = Option<Result<(), String>>;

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
        let back = jobs.clone();
        let spawned = std::thread::Builder::new()
            .name("fennecpace-sound".to_owned())
            .spawn(move || audio_thread(&rx, &back, &state));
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
            Some(Ok(())) => device
                .jobs
                .send(Job::Speech(samples, rate, volume))
                .map_err(|_| "the audio thread has stopped".to_owned()),
            Some(Err(error)) => {
                // The old voice takes this sentence; the next may find the output open.
                let _gone = device.jobs.send(Job::Open);
                Err(error.clone())
            }
            None => Err("the audio output is still opening".to_owned()),
        }
    }

    fn hush(&self) {
        let _gone = device().jobs.send(Job::Hush);
    }
}

/// The open output. The stream plays for as long as it is kept.
struct Playing {
    _stream: cpal::Stream,
    rate: u32,
    since: Instant,
}

/// Opens the output on the audio thread and tells the speech side how that went.
struct Opener<'a> {
    queues: Shared,
    jobs: &'a Sender<Job>,
    opened: &'a (Mutex<Opened>, Condvar),
    /// Number of the stream opened last: a loss reported by an older one is outdated.
    number: u32,
    /// The rate the waiting samples were made for.
    rate: u32,
    /// The last opening failed and that was said.
    reported: bool,
}

impl Opener<'_> {
    fn tell(&self, state: Opened) {
        let (lock, ready) = self.opened;
        *lock.lock().unwrap_or_else(PoisonError::into_inner) = state;
        ready.notify_all();
    }

    fn open(&mut self) -> Option<Playing> {
        self.number = self.number.wrapping_add(1);
        match open(&self.queues, self.jobs, self.number) {
            Ok((stream, rate)) => {
                if rate != self.rate
                    && let Ok(mut queues) = self.queues.lock()
                {
                    // Made for another rate: they would play too fast or too slow.
                    *queues = Queues::default();
                }
                self.rate = rate;
                self.reported = false;
                self.tell(Some(Ok(())));
                Some(Playing {
                    _stream: stream,
                    rate,
                    since: Instant::now(),
                })
            }
            Err(error) => {
                if !self.reported {
                    eprintln!("fennecpace: no sound: {error}");
                }
                self.reported = true;
                self.tell(Some(Err(error)));
                None
            }
        }
    }
}

fn audio_thread(rx: &Receiver<Job>, jobs: &Sender<Job>, opened: &(Mutex<Opened>, Condvar)) {
    let queues: Shared = Arc::default();
    let mut opener = Opener {
        queues: Arc::clone(&queues),
        jobs,
        opened,
        number: 0,
        rate: 0,
        reported: false,
    };
    let mut playing = opener.open();
    while let Ok(job) = rx.recv() {
        if let Job::Lost(number) = job {
            if number != opener.number {
                continue;
            }
            let early = playing
                .take()
                .is_some_and(|lost| lost.since.elapsed() < REOPEN_PAUSE);
            if early {
                opener.tell(Some(Err("the audio device went away".to_owned())));
                continue;
            }
            opener.tell(None);
        }
        if playing.is_none() && !matches!(job, Job::Hush) {
            playing = opener.open();
        }
        let Some(rate) = playing.as_ref().map(|p| p.rate) else {
            continue;
        };
        let limit = MAX_BACKLOG_S * usize::try_from(rate).unwrap_or(usize::MAX);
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
            Job::Lost(_) | Job::Open => {}
        }
    }
}

/// Opens the default output and starts its stream. Returns the stream, which must be kept,
/// and its sample rate. If the device goes away later, the stream says so with [`Job::Lost`] and
/// its `number`.
fn open(queue: &Shared, jobs: &Sender<Job>, number: u32) -> Result<(cpal::Stream, u32), String> {
    let host = cpal::default_host();
    let device = host
        .default_output_device()
        .ok_or_else(|| "no audio output device".to_owned())?;
    let supported = device
        .default_output_config()
        .map_err(|e| format!("no usable output configuration ({e})"))?;
    let format = supported.sample_format();
    let config = supported.config();
    let lost = {
        let jobs = jobs.clone();
        move || {
            let _gone = jobs.send(Job::Lost(number));
        }
    };
    let stream = match format {
        SampleFormat::F32 => build::<f32>(&device, config, queue, lost),
        SampleFormat::F64 => build::<f64>(&device, config, queue, lost),
        SampleFormat::I16 => build::<i16>(&device, config, queue, lost),
        SampleFormat::U16 => build::<u16>(&device, config, queue, lost),
        SampleFormat::I32 => build::<i32>(&device, config, queue, lost),
        SampleFormat::U32 => build::<u32>(&device, config, queue, lost),
        SampleFormat::I8 => build::<i8>(&device, config, queue, lost),
        SampleFormat::U8 => build::<u8>(&device, config, queue, lost),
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
    lost: impl Fn() + Send + 'static,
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
                if matches!(
                    error.kind(),
                    ErrorKind::DeviceNotAvailable | ErrorKind::StreamInvalidated
                ) {
                    lost();
                }
                if !reported {
                    reported = true;
                    eprintln!("fennecpace: sound output error: {error}");
                }
            },
            None,
        )
        .map_err(|e| format!("the audio output could not be opened ({e})"))
}
