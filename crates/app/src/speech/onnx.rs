//! The built-in voice's model, run with ONNX Runtime (cargo feature `voice`).
//!
//! The model is a Piper voice (VITS, ONNX). The runtime is not linked into the program: its
//! library ships in the voice folder and is loaded from there by path when the model is loaded
//! ([`files::VoiceFiles::runtime`]). A missing or unusable library is a load error like a
//! missing model, and the old voice speaks instead.

use std::path::Path;
use std::sync::OnceLock;

use ort::environment::Environment;
use ort::session::Session;
use ort::value::Tensor;

use super::files::VoiceFiles;
use super::neural::{Synth, VoiceConfig};

/// Threads for one sentence: two halve the time on a desktop CPU; more add little for
/// sentences this short.
const THREADS: usize = 2;

/// The loaded voice.
struct Onnx {
    session: Session,
    config: VoiceConfig,
}

/// The runtime's environment: one per process, made with the first voice that loads and kept
/// for every voice after it. A runtime that did not start is not tried again.
fn environment(runtime: &Path) -> Result<&'static Environment, String> {
    static ENVIRONMENT: OnceLock<Result<Environment, String>> = OnceLock::new();
    ENVIRONMENT
        .get_or_init(|| {
            ort::init_from(runtime)
                .map_err(|e| format!("{}: {e}", runtime.display()))?
                .with_name("fennecpace-voice")
                .with_telemetry(false)
                .build()
                .map_err(|e| format!("the voice runtime did not start: {e}"))
        })
        .as_ref()
        .map_err(Clone::clone)
}

/// Loads the runtime library `runtime` and the settings and the model of `files` (a voice's
/// folder: the built-in one or a downloaded one).
///
/// # Errors
///
/// Any of the three cannot be read or used, in plain words.
pub fn load(files: &VoiceFiles, runtime: &Path) -> Result<Box<dyn Synth>, String> {
    let json = std::fs::read_to_string(files.config())
        .map_err(|e| format!("{}: {e}", files.config().display()))?;
    let config = VoiceConfig::parse(&json)?;
    let environment = environment(runtime)?;
    let threads = std::thread::available_parallelism().map_or(1, |n| n.get().min(THREADS));
    let session = Session::builder(environment)
        .map_err(|e| format!("the voice runtime did not start: {e}"))?
        .with_intra_threads(threads)
        .map_err(|e| format!("the voice runtime did not start: {e}"))?
        .commit_from_file(files.model())
        .map_err(|e| format!("{}: {e}", files.model().display()))?;
    Ok(Box::new(Onnx { session, config }))
}

impl Synth for Onnx {
    fn rate(&self) -> u32 {
        self.config.rate
    }

    fn synth(&mut self, text: &str) -> Result<Vec<f32>, String> {
        let ids = self.config.sentence(text)?;
        let n = ids.len();
        let length = i64::try_from(n).map_err(|_| "sentence too long".to_owned())?;
        let error = |e: ort::Error| format!("the voice could not say \"{text}\": {e}");
        let input = Tensor::from_array(([1_usize, n], ids)).map_err(error)?;
        let lengths = Tensor::from_array(([1_usize], vec![length])).map_err(error)?;
        let scales = Tensor::from_array(([3_usize], self.config.scales.to_vec())).map_err(error)?;
        let outputs = self
            .session
            .run(ort::inputs![
                "input" => input,
                "input_lengths" => lengths,
                "scales" => scales,
            ])
            .map_err(error)?;
        let (_, audio) = outputs[0].try_extract_tensor::<f32>().map_err(error)?;
        Ok(audio.to_vec())
    }
}
