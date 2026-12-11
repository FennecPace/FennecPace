//! Speech on Windows through SAPI 5 (`ISpVoice`), the speech API of every desktop Windows.
//!
//! Why SAPI and not WinRT's `SpeechSynthesizer`: the WinRT class only makes an audio stream
//! that the program must play itself (a `MediaPlayer`), and it uses only Microsoft-signed
//! voices. `ISpVoice::Speak` with `SPF_ASYNC` queues the text and plays it on SAPI's own
//! output, returning at once. A window message pump is needed only for SAPI's event
//! notifications, which are not used here.
//!
//! The voice lives on the worker's thread in a multithreaded COM apartment. Each sentence is
//! spoken with `SPF_PURGEBEFORESPEAK` (it cuts off the one before) and `SPF_IS_NOT_XML` (a
//! leading `<` is text, not markup). Stopping is `Speak(NULL, SPF_PURGEBEFORESPEAK)`.
//!
//! The sentences are English: when the default voice speaks another language, the first
//! installed voice with an English `Language` attribute is chosen instead.

use std::marker::PhantomData;
use std::sync::Arc;

use windows::Win32::Media::Speech::{
    ISpObjectToken, ISpObjectTokenCategory, ISpVoice, SPCAT_VOICES, SPF_ASYNC, SPF_IS_NOT_XML,
    SPF_PURGEBEFORESPEAK, SpObjectTokenCategory, SpVoice,
};
use windows::Win32::System::Com::{
    CLSCTX_ALL, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoTaskMemFree,
    CoUninitialize,
};
use windows::core::{HSTRING, PCWSTR, w};

use super::worker::{Engine, Worker};
use super::{NoSpeech, Speaker};

/// The speaker of Windows: the SAPI voice on its own thread, or [`NoSpeech`] when it could not
/// be created (the reason goes to stderr).
#[must_use]
pub fn platform() -> Arc<dyn Speaker> {
    match Worker::spawn("fennecpace-speech", Sapi::open) {
        Ok(worker) => Arc::new(worker),
        Err(error) => {
            eprintln!("fennecpace: voice cues: {error}");
            Arc::new(NoSpeech)
        }
    }
}

/// Flags of every sentence: queued, cutting off the one before, never parsed as markup.
const SAY: u32 = (SPF_ASYNC.0 | SPF_PURGEBEFORESPEAK.0 | SPF_IS_NOT_XML.0).cast_unsigned();

/// Flags of a stop: discard what is queued or being said.
const HUSH: u32 = (SPF_ASYNC.0 | SPF_PURGEBEFORESPEAK.0).cast_unsigned();

/// COM initialised on the current thread; uninitialised when dropped. Not `Send`: it is
/// dropped on the thread that made it.
struct Com(PhantomData<*const ()>);

impl Com {
    /// Initialises COM on this thread in the multithreaded apartment.
    fn init() -> Result<Self, String> {
        // SAFETY: no pointers; balanced by `drop` on the same thread, as `Com` is not `Send`.
        #[allow(unsafe_code, reason = "COM initialisation of the worker thread")]
        unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }
            .ok()
            .map_err(|e| format!("COM could not start: {e}"))?;
        Ok(Self(PhantomData))
    }
}

impl Drop for Com {
    fn drop(&mut self) {
        // SAFETY: balances the successful `CoInitializeEx` of `init` on this thread, after
        // every COM object of the thread is released (field order in `Sapi`).
        #[allow(unsafe_code, reason = "COM shutdown of the worker thread")]
        unsafe {
            CoUninitialize();
        }
    }
}

/// The SAPI voice. Fields drop in order: the voice is released before COM goes.
struct Sapi {
    voice: ISpVoice,
    _com: Com,
}

impl Sapi {
    /// Initialises COM on this thread and creates the voice, English if one is installed.
    fn open() -> Result<Self, String> {
        let com = Com::init()?;
        // SAFETY: COM is initialised on this thread; the class id is SAPI's voice.
        #[allow(unsafe_code, reason = "creating a COM object")]
        let voice: ISpVoice = unsafe { CoCreateInstance(&SpVoice, None, CLSCTX_ALL) }
            .map_err(|e| format!("Windows speech is not available: {e}"))?;
        if let Err(error) = prefer_english(&voice) {
            eprintln!("fennecpace: voice cues: keeping the default voice ({error})");
        }
        Ok(Self { voice, _com: com })
    }
}

impl Engine for Sapi {
    fn say(&mut self, text: &str) -> Result<(), String> {
        let text = HSTRING::from(text);
        // SAFETY: `text` is a NUL-terminated wide string that outlives the call; SAPI copies
        // it before an asynchronous call returns.
        #[allow(unsafe_code, reason = "a COM call with a borrowed string")]
        unsafe { self.voice.Speak(PCWSTR(text.as_ptr()), SAY, None) }
            .map_err(|e| format!("Windows speech failed: {e}"))
    }

    fn hush(&mut self) -> Result<(), String> {
        // SAFETY: a NULL text is documented for `SPF_PURGEBEFORESPEAK`: pending speech is
        // discarded.
        #[allow(unsafe_code, reason = "a COM call without text")]
        unsafe { self.voice.Speak(PCWSTR::null(), HUSH, None) }
            .map_err(|e| format!("Windows speech could not stop: {e}"))
    }
}

/// Switches `voice` to an installed English voice when its current one is not English.
fn prefer_english(voice: &ISpVoice) -> windows::core::Result<()> {
    // SAFETY: plain COM calls on interfaces created on this thread; every string SAPI hands
    // out is freed in `language` with `CoTaskMemFree`.
    #[allow(unsafe_code, reason = "COM calls to enumerate the installed voices")]
    unsafe {
        if speaks_english(&voice.GetVoice()?) {
            return Ok(());
        }
        let category: ISpObjectTokenCategory =
            CoCreateInstance(&SpObjectTokenCategory, None, CLSCTX_ALL)?;
        category.SetId(SPCAT_VOICES, false)?;
        let tokens = category.EnumTokens(PCWSTR::null(), PCWSTR::null())?;
        let mut count = 0;
        tokens.GetCount(&raw mut count)?;
        for index in 0..count {
            let token = tokens.Item(index)?;
            if speaks_english(&token) {
                return voice.SetVoice(&token);
            }
        }
        Ok(())
    }
}

/// Whether a voice token's `Attributes\Language` lists an English language id.
fn speaks_english(token: &ISpObjectToken) -> bool {
    language(token).is_some_and(|ids| super::lists_english(&ids))
}

/// The `Language` attribute of a voice token, such as `"409"` or `"409;9"`.
fn language(token: &ISpObjectToken) -> Option<String> {
    // SAFETY: COM calls on a live token; the returned string is copied and then freed with
    // `CoTaskMemFree`, as SAPI allocates it with the COM task allocator.
    #[allow(unsafe_code, reason = "COM calls reading a voice attribute")]
    unsafe {
        let attributes = token.OpenKey(w!("Attributes")).ok()?;
        let value = attributes.GetStringValue(w!("Language")).ok()?;
        let text = value.to_string().ok();
        CoTaskMemFree(Some(value.0.cast_const().cast()));
        text
    }
}
