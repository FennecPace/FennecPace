#![expect(
    clippy::expect_used,
    reason = "test code: a failed expectation is a failed test"
)]

use std::sync::Mutex;
use std::sync::mpsc::{self, Receiver, Sender};
use std::time::{Duration, Instant};

use super::*;

/// Everything said, played and stopped, in order.
type Log = Arc<Mutex<Vec<String>>>;

fn push(log: &Log, entry: String) {
    log.lock().expect("lock").push(entry);
}

/// Waits until `log` holds an entry for which `done` is true (at most 5 s); returns the log.
fn wait_until(log: &Log, done: impl Fn(&[String]) -> bool) -> Vec<String> {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let seen = log.lock().expect("lock").clone();
        if done(&seen) || Instant::now() > deadline {
            return seen;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn has(entry: &str) -> impl Fn(&[String]) -> bool + '_ {
    move |log| log.iter().any(|e| e == entry)
}

/// The old voice.
#[derive(Debug)]
struct Old(Log);

impl Speaker for Old {
    fn available(&self) -> bool {
        true
    }

    fn speak(&self, text: &str) -> Result<(), String> {
        push(&self.0, format!("old {text}"));
        Ok(())
    }

    fn stop(&self) -> Result<(), String> {
        push(&self.0, "old stop".to_owned());
        Ok(())
    }
}

/// The audio output; fails every sentence when `broken`.
struct Sink {
    log: Log,
    broken: bool,
}

impl VoiceSink for Sink {
    fn play(&self, samples: Vec<f32>, rate: u32, volume: Volume) -> Result<(), String> {
        if self.broken {
            return Err("no audio output device".to_owned());
        }
        push(
            &self.log,
            format!("play {} samples at {rate} {volume:?}", samples.len()),
        );
        Ok(())
    }

    fn hush(&self) {
        push(&self.log, "hush".to_owned());
    }
}

/// The model: one sample per character, at 22050 Hz. "Hello." is a word it does not know.
/// With a gate, the first sentence waits for it.
struct Fake {
    log: Log,
    gate: Option<(Sender<()>, Receiver<()>)>,
}

impl Synth for Fake {
    fn rate(&self) -> u32 {
        22_050
    }

    fn synth(&mut self, text: &str) -> Result<Vec<f32>, String> {
        if let Some((entered, release)) = self.gate.take() {
            entered.send(()).expect("test waits");
            release.recv().expect("test releases");
        }
        push(&self.log, format!("made {text}"));
        if text == "Hello." {
            Err("the built-in voice has no word \"hello\"".to_owned())
        } else {
            Ok(vec![0.1; text.len()])
        }
    }
}

struct Rig {
    voice: Neural,
    log: Log,
}

/// A voice whose model loads at once (or as `load` says) and plays into a working sink, with
/// Kathleen built in (the desktop).
fn rig_with(
    load: impl FnMut(VoiceChoice, Log) -> Result<Box<dyn Synth>, String> + Send + 'static,
    broken: bool,
) -> Rig {
    rig_on(load, broken, Some(VoiceChoice::Kathleen))
}

/// The same with `bundled` built in (`None`: Android, every voice downloaded).
fn rig_on(
    mut load: impl FnMut(VoiceChoice, Log) -> Result<Box<dyn Synth>, String> + Send + 'static,
    broken: bool,
    bundled: Option<VoiceChoice>,
) -> Rig {
    let log = Log::default();
    let model_log = Arc::clone(&log);
    let voice = Neural::spawn(
        Arc::new(Old(Arc::clone(&log))),
        Arc::new(Sink {
            log: Arc::clone(&log),
            broken,
        }),
        Box::new(move |voice| load(voice, Arc::clone(&model_log))),
        bundled,
    )
    .expect("spawn");
    Rig { voice, log }
}

fn working(_voice: VoiceChoice, log: Log) -> Result<Box<dyn Synth>, String> {
    Ok(Box::new(Fake { log, gate: None }))
}

/// A rig whose model is loaded.
fn ready() -> Rig {
    let rig = rig_with(working, false);
    rig.voice.prepare();
    wait_for_ready(&rig.voice);
    rig
}

fn wait_for_ready(voice: &Neural) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while !voice.ready() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(voice.ready(), "the model never loaded");
}

const CONFIG: &str = r#"{
    "audio": {"sample_rate": 22050},
    "inference": {"noise_scale": 0.5, "length_scale": 1.0, "noise_w": 0.333},
    "phoneme_id_map": {"_": [0], "^": [1], "$": [2], " ": [3], ".": [10], "a": [14],
        "ɪ": [74], "n": [26], "ˈ": [120], "aɪ": [161]},
    "vowel_clusters": [["a", "ɪ"], ["o", "ʊ"]]
}"#;

#[test]
fn the_settings_file_is_read() {
    let config = VoiceConfig::parse(CONFIG).expect("parse");
    assert_eq!(config.rate, 22_050);
    assert_eq!(config.scales, [0.5, 1.0, 0.333]);
}

#[test]
fn phonemes_become_ids_with_a_pad_after_each_and_clusters_as_one() {
    let config = VoiceConfig::parse(CONFIG).expect("parse");
    // "nˈaɪn." (nine): the cluster "aɪ" is one symbol.
    assert_eq!(
        config.ids("nˈaɪn.").expect("ids"),
        [1, 0, 26, 0, 120, 0, 161, 0, 26, 0, 10, 0, 2]
    );
    assert_eq!(config.ids("").expect("ids"), [1, 0, 2]);
    assert_eq!(config.sentence("nine.").expect("ids").len(), 13);
}

#[test]
fn without_clusters_each_character_is_its_own_symbol() {
    let config = VoiceConfig::parse(
        &CONFIG.replace(r#""vowel_clusters": [["a", "ɪ"], ["o", "ʊ"]]"#, r#""x": 0"#),
    )
    .expect("parse");
    assert_eq!(config.ids("aɪ").expect("ids"), [1, 0, 14, 0, 74, 0, 2]);
}

#[test]
fn a_phoneme_without_an_id_is_an_error() {
    let config = VoiceConfig::parse(CONFIG).expect("parse");
    assert!(config.ids("ʒ").is_err());
}

#[test]
fn a_broken_settings_file_is_an_error() {
    assert!(VoiceConfig::parse("{").is_err());
    assert!(VoiceConfig::parse(&CONFIG.replace("22050", "0")).is_err());
    assert!(VoiceConfig::parse(&CONFIG.replace(r#""_": [0], "#, "")).is_err());
    assert!(VoiceConfig::parse(&CONFIG.replace(r#""$": [2]"#, r#""$": []"#)).is_err());
}

#[test]
fn while_the_model_loads_the_old_voice_speaks_at_once() {
    let (release_tx, release) = mpsc::channel::<()>();
    let rig = rig_with(
        move |voice, log| {
            release.recv().expect("test releases");
            working(voice, log)
        },
        false,
    );
    rig.voice.prepare();
    // The model is still loading: the safety sentence is not dropped and not delayed.
    assert_eq!(rig.voice.speak("Treadmill connection lost."), Ok(()));
    assert_eq!(
        rig.log.lock().expect("lock").as_slice(),
        ["old Treadmill connection lost."]
    );
    release_tx.send(()).expect("loader waits");
    wait_for_ready(&rig.voice);
    assert_eq!(rig.voice.speak("Next: finish."), Ok(()));
    let log = wait_until(&rig.log, has("play 13 samples at 22050 Normal"));
    assert!(log.contains(&"made Next: finish.".to_owned()), "{log:?}");
}

#[test]
fn a_sentence_before_any_prepare_starts_the_loading_and_goes_to_the_old_voice() {
    let rig = rig_with(working, false);
    assert_eq!(rig.voice.speak("Workout complete."), Ok(()));
    assert_eq!(
        rig.log.lock().expect("lock").as_slice(),
        ["old Workout complete."]
    );
    wait_for_ready(&rig.voice);
}

#[test]
fn a_model_that_cannot_load_leaves_the_old_voice_for_good() {
    let rig = rig_with(|_, _| Err("no runtime library".to_owned()), false);
    rig.voice.prepare();
    let deadline = Instant::now() + Duration::from_secs(5);
    while !rig.voice.worker.has_failure() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(!rig.voice.ready());
    // The failure comes back once, with the next call, and that sentence is still said.
    let first = rig.voice.speak("Treadmill connection lost.");
    assert!(
        first
            .as_ref()
            .is_err_and(|e| e.contains("no runtime library")),
        "{first:?}"
    );
    assert_eq!(rig.voice.speak("Workout complete."), Ok(()));
    let log = rig.log.lock().expect("lock").clone();
    assert_eq!(
        log,
        ["old Treadmill connection lost.", "old Workout complete."]
    );
    // Asking again does not try again.
    rig.voice.prepare();
    std::thread::sleep(Duration::from_millis(500));
    assert!(!rig.voice.worker.has_failure());
    assert!(!rig.voice.ready());
}

#[test]
fn a_ready_model_says_the_sentence_at_the_cue_volume() {
    let rig = ready();
    rig.voice.set_volume(Volume::Loud);
    assert_eq!(rig.voice.speak("Workout complete."), Ok(()));
    let log = wait_until(&rig.log, has("play 17 samples at 22050 Loud"));
    // The old voice is told to be quiet first, so the two never talk over each other.
    assert_eq!(log[0], "old stop");
    assert!(
        log.contains(&"play 17 samples at 22050 Loud".to_owned()),
        "{log:?}"
    );
}

#[test]
fn a_sentence_the_model_cannot_say_goes_to_the_old_voice() {
    let rig = ready();
    rig.voice.speak("Hello.").expect("posted");
    let log = wait_until(&rig.log, has("old Hello."));
    assert!(log.contains(&"old Hello.".to_owned()), "{log:?}");
    assert!(!log.iter().any(|e| e.starts_with("play")), "{log:?}");
}

#[test]
fn without_an_audio_output_the_old_voice_says_it() {
    let rig = rig_with(working, true);
    rig.voice.prepare();
    wait_for_ready(&rig.voice);
    rig.voice.speak("Next: finish.").expect("posted");
    let log = wait_until(&rig.log, has("old Next: finish."));
    assert!(log.contains(&"old Next: finish.".to_owned()), "{log:?}");
}

#[test]
fn stop_silences_both_voices() {
    let rig = ready();
    assert_eq!(rig.voice.stop(), Ok(()));
    let log = wait_until(&rig.log, has("hush"));
    assert!(log.contains(&"old stop".to_owned()), "{log:?}");
    assert!(log.contains(&"hush".to_owned()), "{log:?}");
}

#[test]
fn a_sentence_overtaken_while_it_was_made_is_not_played() {
    let (entered, entered_rx) = mpsc::channel();
    let (release_tx, release) = mpsc::channel();
    let gate = Mutex::new(Some((entered, release)));
    let rig = rig_with(
        move |_, log| {
            Ok(Box::new(Fake {
                log,
                gate: gate.lock().expect("lock").take(),
            }))
        },
        false,
    );
    rig.voice.prepare();
    wait_for_ready(&rig.voice);
    rig.voice.speak("one").expect("posted");
    entered_rx.recv().expect("model busy with one");
    rig.voice.speak("three").expect("posted");
    release_tx.send(()).expect("model waits");
    let log = wait_until(&rig.log, has("play 5 samples at 22050 Normal"));
    assert!(log.contains(&"made one".to_owned()), "{log:?}");
    assert!(
        !log.contains(&"play 3 samples at 22050 Normal".to_owned()),
        "{log:?}"
    );
}

#[test]
fn a_sentence_that_fails_after_a_stop_is_not_said_by_the_old_voice() {
    let (entered, entered_rx) = mpsc::channel();
    let (release_tx, release) = mpsc::channel();
    let gate = Mutex::new(Some((entered, release)));
    let rig = rig_with(
        move |_, log| {
            Ok(Box::new(Fake {
                log,
                gate: gate.lock().expect("lock").take(),
            }))
        },
        false,
    );
    rig.voice.prepare();
    wait_for_ready(&rig.voice);
    rig.voice.speak("Hello.").expect("posted");
    entered_rx.recv().expect("model busy");
    rig.voice.stop().expect("stopped");
    release_tx.send(()).expect("model waits");
    // The stop is carried out after "Hello." has failed, so only the stop can have overtaken it.
    wait_until(&rig.log, has("hush"));
    // Not checked: this call may hand back the failure of "Hello."; "one" is posted all the same.
    let _ = rig.voice.speak("one");
    let log = wait_until(&rig.log, has("play 3 samples at 22050 Normal"));
    assert!(
        log.contains(&"play 3 samples at 22050 Normal".to_owned()),
        "{log:?}"
    );
    assert!(log.contains(&"made Hello.".to_owned()), "{log:?}");
    assert!(!log.contains(&"old Hello.".to_owned()), "{log:?}");
}

/// A loader that logs which voice it loads and fails for the voices in `broken`.
fn loading(
    broken: &'static [VoiceChoice],
) -> impl FnMut(VoiceChoice, Log) -> Result<Box<dyn Synth>, String> + Send + 'static {
    move |voice, log| {
        push(&log, format!("load {voice:?}"));
        if broken.contains(&voice) {
            Err(format!("{voice:?} is broken"))
        } else {
            working(voice, log)
        }
    }
}

fn wait_for_loaded(voice: &Neural, wanted: Option<VoiceChoice>) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while voice.loaded() != wanted && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(voice.loaded(), wanted);
}

fn loads(log: &Log) -> Vec<String> {
    log.lock()
        .expect("lock")
        .iter()
        .filter(|e| e.starts_with("load "))
        .cloned()
        .collect()
}

#[test]
fn the_chosen_voice_is_loaded_and_speaks() {
    let rig = rig_with(loading(&[]), false);
    rig.voice.use_voice(VoiceChoice::Joe);
    rig.voice.prepare();
    wait_for_loaded(&rig.voice, Some(VoiceChoice::Joe));
    assert_eq!(loads(&rig.log), ["load Joe"]);
    rig.voice.speak("Workout complete.").expect("posted");
    wait_until(&rig.log, has("play 17 samples at 22050 Normal"));
}

#[test]
fn a_chosen_voice_that_cannot_load_falls_back_to_the_built_in_one() {
    let rig = rig_with(loading(&[VoiceChoice::Joe]), false);
    rig.voice.use_voice(VoiceChoice::Joe);
    rig.voice.prepare();
    wait_for_loaded(&rig.voice, Some(VoiceChoice::Kathleen));
    assert_eq!(loads(&rig.log), ["load Joe", "load Kathleen"]);
    // The failure is told once; the built-in voice says the sentence.
    let _ = rig.voice.speak("Treadmill connection lost.");
    wait_until(&rig.log, has("play 26 samples at 22050 Normal"));
}

#[test]
fn when_no_model_loads_the_system_voice_speaks() {
    let rig = rig_with(loading(&[VoiceChoice::Joe, VoiceChoice::Kathleen]), false);
    rig.voice.use_voice(VoiceChoice::Joe);
    rig.voice.prepare();
    let deadline = Instant::now() + Duration::from_secs(5);
    while loads(&rig.log).len() < 2 && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(5));
    }
    std::thread::sleep(Duration::from_millis(50));
    assert!(!rig.voice.ready());
    let _ = rig.voice.speak("Treadmill connection lost.");
    assert!(has("old Treadmill connection lost.")(
        &rig.log.lock().expect("lock")
    ));
}

#[test]
fn the_system_voice_unloads_the_model_and_a_later_pick_loads_it_again() {
    let rig = rig_with(loading(&[]), false);
    rig.voice.prepare();
    wait_for_loaded(&rig.voice, Some(VoiceChoice::Kathleen));
    rig.voice.use_voice(VoiceChoice::System);
    // At once, even before the model is let go.
    rig.voice.speak("Next: finish.").expect("said");
    assert!(has("old Next: finish.")(&rig.log.lock().expect("lock")));
    wait_for_loaded(&rig.voice, None);
    rig.voice.use_voice(VoiceChoice::Linda);
    wait_for_loaded(&rig.voice, Some(VoiceChoice::Linda));
    assert_eq!(loads(&rig.log), ["load Kathleen", "load Linda"]);
}

#[test]
fn a_removed_voice_is_let_go_for_the_built_in_one_and_tried_again_when_picked_again() {
    let rig = rig_with(loading(&[]), false);
    rig.voice.use_voice(VoiceChoice::Linda);
    rig.voice.prepare();
    wait_for_loaded(&rig.voice, Some(VoiceChoice::Linda));
    // The model switches to the built-in voice before Linda's files go.
    rig.voice.use_voice(VoiceChoice::Kathleen);
    wait_for_loaded(&rig.voice, Some(VoiceChoice::Kathleen));
    rig.voice.use_voice(VoiceChoice::Linda);
    wait_for_loaded(&rig.voice, Some(VoiceChoice::Linda));
    assert_eq!(
        loads(&rig.log),
        ["load Linda", "load Kathleen", "load Linda"]
    );
}

/// Android: no voice is built in. A chosen voice that does not load (not downloaded, broken,
/// or no runtime) is not followed by Kathleen: the system's voice says every sentence,
/// "Treadmill connection lost." included.
#[test]
fn without_a_built_in_voice_a_failed_load_goes_straight_to_the_system_voice() {
    let rig = rig_on(loading(&[VoiceChoice::Joe]), false, None);
    rig.voice.use_voice(VoiceChoice::Joe);
    rig.voice.prepare();
    let deadline = Instant::now() + Duration::from_secs(5);
    while loads(&rig.log).is_empty() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(5));
    }
    std::thread::sleep(Duration::from_millis(100));
    assert_eq!(loads(&rig.log), ["load Joe"]);
    assert!(!rig.voice.ready());
    let _ = rig.voice.speak("Treadmill connection lost.");
    assert!(has("old Treadmill connection lost.")(
        &rig.log.lock().expect("lock")
    ));
}

/// Android: until a voice is picked, the system's speaks and no model is loaded.
#[test]
fn without_a_built_in_voice_the_system_speaks_until_one_is_picked() {
    let rig = rig_on(loading(&[]), false, None);
    rig.voice.prepare();
    rig.voice.speak("Next: finish.").expect("said");
    assert!(has("old Next: finish.")(&rig.log.lock().expect("lock")));
    std::thread::sleep(Duration::from_millis(100));
    assert!(loads(&rig.log).is_empty());
    // A downloaded Kathleen, once picked, loads and speaks.
    rig.voice.use_voice(VoiceChoice::Kathleen);
    wait_for_loaded(&rig.voice, Some(VoiceChoice::Kathleen));
    rig.voice.speak("Workout complete.").expect("posted");
    wait_until(&rig.log, has("play 17 samples at 22050 Normal"));
}

#[test]
fn the_voices_tried_are_the_wanted_then_the_bundled_one_once() {
    use VoiceChoice::{Joe, Kathleen};
    assert_eq!(targets(Joe, Some(Kathleen)), [Joe, Kathleen]);
    assert_eq!(targets(Kathleen, Some(Kathleen)), [Kathleen]);
    assert_eq!(targets(Joe, None), [Joe]);
    assert_eq!(targets(Kathleen, None), [Kathleen]);
}

#[test]
fn nothing_loads_before_voice_cues_are_asked_for() {
    let rig = rig_with(loading(&[]), false);
    rig.voice.use_voice(VoiceChoice::Joe);
    std::thread::sleep(Duration::from_millis(500));
    assert!(loads(&rig.log).is_empty());
}

#[test]
fn volumes_survive_the_round_trip_through_the_shared_cell() {
    for volume in [Volume::Quiet, Volume::Normal, Volume::Loud] {
        assert_eq!(volume_of(volume_code(volume)), volume);
    }
}

/// Synthesises the real cue sentences with the installed voice (`FENNECPACE_VOICE_DIR` or the
/// package folders) and writes them as WAV files into `FENNECPACE_VOICE_SAMPLES` (default: the
/// system's temporary folder). Needs the voice files and the cargo feature `voice`.
#[cfg(feature = "voice")]
#[test]
#[ignore = "needs the voice files (FENNECPACE_VOICE_DIR); run with --ignored"]
fn the_installed_voice_says_the_cue_sentences() {
    let files = crate::speech::files::installed().expect("voice files");
    let started = Instant::now();
    let mut synth = crate::speech::onnx::load(&files, &files.runtime()).expect("load");
    println!("loaded in {:?}", started.elapsed());
    let out = std::env::var_os("FENNECPACE_VOICE_SAMPLES")
        .map_or_else(std::env::temp_dir, std::path::PathBuf::from);
    std::fs::create_dir_all(&out).expect("folder");
    let sentences = [
        ("01-connection-lost", "Treadmill connection lost."),
        (
            "02-step-start-speed",
            "Recover, 3 minutes at 9 kilometres per hour.",
        ),
        (
            "03-step-start-decimal",
            "Work, 1 minute 30 seconds at 12.5 kilometres per hour, incline 6 percent.",
        ),
        (
            "04-next-pace",
            "Next: 1 minute at 4 minutes 30 per kilometre.",
        ),
        (
            "05-repeat",
            "Repeat 3 of 10. Work, 400 metres at 14 kilometres per hour.",
        ),
        (
            "06-next-cooldown",
            "Next: cool down, 5 minutes at 6.5 kilometres per hour, flat.",
        ),
        (
            "07-warmup-imperial",
            "Warm up, 10 minutes at 3.5 miles per hour, incline minus 1 percent.",
        ),
        ("08-console-speed", "Speed changed on the treadmill."),
        ("09-next-finish", "Next: finish."),
        ("10-complete", "Workout complete."),
    ];
    for (name, text) in sentences {
        let started = Instant::now();
        let mut samples = synth.synth(text).expect("synth");
        let took = started.elapsed();
        #[expect(
            clippy::cast_precision_loss,
            reason = "a sentence is far below 2^24 samples"
        )]
        let secs = samples.len() as f32 / synth.rate() as f32;
        println!("{name}: {took:?} for {secs:.2} s of speech: {text}");
        crate::sound::mix::level(&mut samples, Volume::Loud);
        write_wav(&out.join(format!("{name}.wav")), synth.rate(), &samples);
    }
}

/// Loads the built-in voice and then the downloaded ones (`FENNECPACE_VOICE_DOWNLOADS`, a folder
/// with `joe/` and `linda/` as the app keeps them) one after the other in one process, as a
/// change of voice does, and lets each say a sentence. Needs the voice files and the cargo
/// feature `voice`.
#[cfg(feature = "voice")]
#[test]
#[ignore = "needs the voice files (FENNECPACE_VOICE_DIR, FENNECPACE_VOICE_DOWNLOADS)"]
fn every_voice_loads_one_after_the_other() {
    let files = crate::speech::files::installed().expect("voice files");
    let downloads = std::path::PathBuf::from(
        std::env::var_os("FENNECPACE_VOICE_DOWNLOADS").expect("FENNECPACE_VOICE_DOWNLOADS"),
    );
    let runtime = files.runtime();
    let every = VoiceChoice::ALL
        .into_iter()
        .filter(|v| *v != VoiceChoice::System);
    for voice in every.chain([VoiceChoice::Kathleen]) {
        let dir = if voice.downloadable(VoiceChoice::BUNDLED) {
            crate::voices::folder(&downloads, voice)
        } else {
            files.dir.clone()
        };
        let started = Instant::now();
        let mut synth =
            crate::speech::onnx::load(&crate::speech::files::VoiceFiles { dir }, &runtime)
                .expect("load");
        let loaded = started.elapsed();
        let samples = synth.synth("Treadmill connection lost.").expect("synth");
        println!(
            "{voice:?}: loaded in {loaded:?}, {} samples at {} Hz",
            samples.len(),
            synth.rate()
        );
        assert!(samples.len() > synth.rate() as usize / 2);
    }
}

#[cfg(feature = "voice")]
fn write_wav(path: &std::path::Path, rate: u32, samples: &[f32]) {
    let data = u32::try_from(samples.len() * 2).expect("short");
    let mut b = Vec::with_capacity(44 + samples.len() * 2);
    b.extend_from_slice(b"RIFF");
    b.extend_from_slice(&(36 + data).to_le_bytes());
    b.extend_from_slice(b"WAVEfmt ");
    b.extend_from_slice(&16_u32.to_le_bytes());
    b.extend_from_slice(&1_u16.to_le_bytes());
    b.extend_from_slice(&1_u16.to_le_bytes());
    b.extend_from_slice(&rate.to_le_bytes());
    b.extend_from_slice(&(rate * 2).to_le_bytes());
    b.extend_from_slice(&2_u16.to_le_bytes());
    b.extend_from_slice(&16_u16.to_le_bytes());
    b.extend_from_slice(b"data");
    b.extend_from_slice(&data.to_le_bytes());
    for s in samples {
        #[expect(
            clippy::cast_possible_truncation,
            reason = "clamped to the i16 range first"
        )]
        let v = (s.clamp(-1.0, 1.0) * 32767.0) as i16;
        b.extend_from_slice(&v.to_le_bytes());
    }
    std::fs::write(path, b).expect("write");
}
