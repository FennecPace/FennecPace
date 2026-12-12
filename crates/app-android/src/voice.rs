//! The voice cues on Android: the built-in voice (`fennecpace::speech::built_in`) in front of
//! the system's text to speech (`TtsSpeaker` in `android`).
//!
//! - No voice ships in the APK: every voice of the table, Kathleen too, is downloaded when the user taps
//!   Download, into `files/voices/<name>/` (the settings folder, as on the desktop). Until one
//!   is picked and downloaded the system's voice speaks (the default on Android).
//! - The runtime (ONNX Runtime, `libonnxruntime.so`) ships among the APK's native libraries
//!   and is loaded by its bare name, so the system's loader finds it beside this library.
//! - The speech is heard through the same audio output as the cue tones (AAudio, `cpal`).
//!   Before a sentence plays the activity takes the audio focus with ducking for its length
//!   (`MainActivity.duckFor`), as its text to speech does, so music gets quieter meanwhile.
//! - Whatever does not work (no download, a broken file, a runtime that does not start, no
//!   audio output) hands the sentence to the system's voice: "Treadmill connection lost." is
//!   never dropped.

use std::path::{Path, PathBuf};
use std::sync::{Arc, PoisonError, RwLock};

use fennecpace::model::Volume;
use fennecpace::sound::VoiceSink;
use fennecpace::speech::{self, Speaker};
use jni::objects::{JObject, JValue};
use jni::{jni_sig, jni_str};
use slint::android::AndroidApp;

/// Extra time the focus is held after a sentence's samples: the output's own buffer.
const DUCK_TAIL_MS: i64 = 300;

/// Whether the activity may still be called. The speech thread can outlive the controller for
/// the length of a sentence; [`close`] waits for a call in flight and stops later ones.
static ACTIVITY_OPEN: RwLock<bool> = RwLock::new(true);

/// No more calls into the activity from the speech thread: called once the controller is shut
/// down, before the activity goes away.
pub fn close() {
    *ACTIVITY_OPEN
        .write()
        .unwrap_or_else(PoisonError::into_inner) = false;
}

/// The speaker of the app: the built-in voice with `tts` behind it, the downloaded voices in
/// `files` (the app's files directory; `None`: none, `tts` alone).
pub fn speaker(app: &AndroidApp, tts: Arc<dyn Speaker>, files: Option<&Path>) -> Arc<dyn Speaker> {
    let (Some(files), Some(sink)) = (files, fennecpace::sound::voice_sink()) else {
        return tts;
    };
    let sink: Arc<dyn VoiceSink> = Arc::new(DuckingSink {
        inner: sink,
        app: app.clone(),
    });
    speech::built_in(
        tts,
        sink,
        None,
        Some(files.join(fennecpace::voices::DIR)),
        PathBuf::from(speech::files::RUNTIME),
    )
}

/// The cue output for speech, with the audio focus taken for each sentence.
struct DuckingSink {
    inner: Arc<dyn VoiceSink>,
    app: AndroidApp,
}

impl VoiceSink for DuckingSink {
    fn play(&self, samples: Vec<f32>, rate: u32, volume: Volume) -> Result<(), String> {
        let frames = i64::try_from(samples.len()).unwrap_or(i64::MAX);
        let ms = frames.saturating_mul(1000) / i64::from(rate.max(1));
        // A focus that cannot be taken never stops the sentence: it is only quieter music.
        let _ = duck_for(&self.app, ms.saturating_add(DUCK_TAIL_MS));
        let result = self.inner.play(samples, rate, volume);
        if result.is_err() {
            // The system's voice takes the sentence and the focus with it.
            let _ = duck_for(&self.app, 0);
        }
        result
    }

    fn hush(&self) {
        // The speaker's stop also stops the system's voice, which gives the focus back.
        self.inner.hush();
    }
}

/// Calls `MainActivity.duckFor(long)`: take the focus with ducking for `ms` milliseconds (0:
/// give it back now). Runs on the speech thread.
fn duck_for(app: &AndroidApp, ms: i64) -> jni::errors::Result<()> {
    let open = ACTIVITY_OPEN.read().unwrap_or_else(PoisonError::into_inner);
    if !*open {
        return Ok(());
    }
    let activity = app.activity_as_ptr().cast::<jni::sys::_jobject>();
    jni::JavaVM::singleton()?.attach_current_thread(|env| {
        // SAFETY: as in `android::speak`: the glue keeps a global reference to the activity
        // until `onDestroy` has been handled; `open` is held for the call, and `close` runs
        // before the event loop's thread returns.
        #[allow(
            unsafe_code,
            reason = "the activity is only available as a raw reference"
        )]
        let activity = unsafe { env.as_cast_raw::<JObject>(&activity)? };
        env.call_method(
            &*activity,
            jni_str!("duckFor"),
            jni_sig!("(J)V"),
            &[JValue::Long(ms)],
        )?;
        Ok(())
    })
}
