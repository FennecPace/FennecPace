//! The voice and the cues in the app: which voice speaks, and what a run makes heard.

use fennecpace_core::cues::{Cue, CueInput};

use super::types::Command;
use super::{App, voice, voices};

impl App {
    /// The same model on a platform that can (`true`) or cannot (`false`, the default) speak.
    /// Without speech the voice cues switch shows as unavailable and nothing is said.
    #[must_use]
    pub const fn with_voice(mut self, available: bool) -> Self {
        self.voice_available = available;
        self
    }

    /// The same model with what to install for speech when the platform cannot speak (see
    /// [`crate::speech::Speaker::install_hint`]); Settings shows it in place of "Not available
    /// on this device yet".
    #[must_use]
    pub fn with_voice_hint(mut self, hint: Option<String>) -> Self {
        self.voice_hint = hint;
        self
    }

    /// The same model on a platform that offers the voice choice (`offered`: the built-in voice
    /// can speak there), where `bundled` ships with the app (see
    /// [`voices::VoiceChoice::BUNDLED`]), with the downloaded voices `ready`. Sets the voice
    /// that speaks.
    #[must_use]
    pub fn with_voices(
        mut self,
        offered: bool,
        bundled: Option<voices::VoiceChoice>,
        ready: &[voices::VoiceChoice],
    ) -> Self {
        self.voices_offered = offered;
        self.bundled_voice = bundled;
        for voice in ready {
            if voice.downloadable(bundled) {
                self.voice_stores[voice.index()] = voices::VoiceStore::Ready;
            }
        }
        self.speaking = voices::VoiceChoice::System;
        self.speaking = self.next_speaking();
        self
    }

    /// The voice that speaks now; the speaker is told with [`Command::UseVoice`] whenever it
    /// changes.
    #[must_use]
    pub const fn speaking_voice(&self) -> voices::VoiceChoice {
        self.speaking
    }

    /// Whether `voice` can speak now, as far as the model knows.
    fn voice_usable(&self, voice: voices::VoiceChoice) -> bool {
        if voice == voices::VoiceChoice::System {
            true
        } else if Some(voice) == self.bundled_voice {
            self.voices_offered
        } else {
            self.voices_offered && self.voice_stores[voice.index()] == voices::VoiceStore::Ready
        }
    }

    fn next_speaking(&self) -> voices::VoiceChoice {
        voices::speaking(
            self.settings.voice,
            self.speaking,
            self.bundled_voice,
            |v| self.voice_usable(v),
        )
    }

    /// Tells the speaker when the voice that speaks changed.
    pub(super) fn follow_voice(&mut self) {
        let next = self.next_speaking();
        if next != self.speaking {
            self.speaking = next;
            self.out.push(Command::UseVoice(next));
        }
    }

    /// Settings, "Voice": pick a voice. A voice that is not downloaded is not fetched: the
    /// voice before goes on until the user downloads it.
    pub(super) fn set_voice(&mut self, index: i32) {
        let Some(voice) = voices::VoiceChoice::from_index(index) else {
            return;
        };
        self.change_settings(|s| s.voice = voice);
        self.follow_voice();
    }

    /// The button beside the voice: download, cancel or remove the chosen voice.
    pub(super) fn voice_action(&mut self) {
        let voice = self.settings.voice;
        if !self.voices_offered || !voice.downloadable(self.bundled_voice) {
            return;
        }
        let slot = &mut self.voice_stores[voice.index()];
        match *slot {
            voices::VoiceStore::Missing | voices::VoiceStore::Failed(_) => {
                *slot = voices::VoiceStore::Downloading {
                    done: 0,
                    total: crate::voices::download_bytes(voice),
                };
                self.out.push(Command::DownloadVoice(voice));
            }
            voices::VoiceStore::Downloading { .. } => {
                self.out.push(Command::CancelVoiceDownload(voice));
            }
            voices::VoiceStore::Ready => {
                // The speaker lets go of the voice first, then its files go.
                *slot = voices::VoiceStore::Missing;
                self.follow_voice();
                self.out.push(Command::RemoveVoice(voice));
            }
        }
    }

    pub(super) fn voice_report(&mut self, report: voices::VoiceReport) {
        match report {
            voices::VoiceReport::Progress(voice, done, total) => {
                let slot = &mut self.voice_stores[voice.index()];
                if matches!(slot, voices::VoiceStore::Downloading { .. }) {
                    *slot = voices::VoiceStore::Downloading { done, total };
                }
            }
            voices::VoiceReport::Downloaded(voice, result) => {
                self.voice_stores[voice.index()] = match result {
                    Ok(()) => voices::VoiceStore::Ready,
                    Err(voices::VoiceFailure::Cancelled) => voices::VoiceStore::Missing,
                    Err(failure) => voices::VoiceStore::Failed(failure),
                };
                self.follow_voice();
            }
            voices::VoiceReport::Removed(voice, removed) => {
                self.voice_stores[voice.index()] = if removed {
                    voices::VoiceStore::Missing
                } else {
                    voices::VoiceStore::Ready
                };
                self.follow_voice();
            }
        }
    }

    /// Voice cues are said: the feature is on, the user switched them on, the platform speaks.
    pub(super) fn voice_on(&self) -> bool {
        self.voice_available && self.settings.voice_cues
    }

    /// Stops the speech when voice cues were on and no longer are; gets it ready when they
    /// were off and now are.
    pub(super) fn follow_voice_switch(&mut self, was_on: bool) {
        match (was_on, self.voice_on()) {
            (true, false) => self.out.push(Command::StopSpeech),
            (false, true) => self.out.push(Command::PrepareSpeech),
            _ => {}
        }
    }

    /// Hands the run's state to the cue tracker after every input, and sounds what it returns.
    pub(super) fn update_cues(&mut self) {
        let active = self.timers_should_run();
        let ready = self.linked();
        let measured_speed = self.belt.machine().measured_speed();
        let goal_speed = self.targets.speed_goal.or(self.targets.speed);
        let speed_increment = self.speed_increment();
        let settings = self.settings.cue_settings();
        let volume = self.settings.volume;
        let voice_on = self.voice_on();
        let chosen = self.settings.voice_messages;
        let Some(run) = &mut self.run else {
            return;
        };
        let input = CueInput {
            elapsed: std::mem::take(&mut run.cue_elapsed),
            workout: run.workout.as_ref().map(|w| w.engine.snapshot()),
            goal_speed,
            measured_speed,
            speed_increment,
            active,
            // The blocking safety notices of a run: link lost, console override.
            warning: !ready || run.console.is_some(),
            settings,
        };
        let sounded = run.cues.update_sounded(&input);
        if sounded.is_some_and(|s| s.cue == Cue::Warning) {
            run.voice.warning(match run.console {
                Some(notice) if ready => voice::Warning::Console(notice.axis),
                _ => voice::Warning::LinkLost,
            });
        }
        // Said only when voice cues are on and the sentence's category is chosen; otherwise
        // dropped, never kept for later.
        let speech = run.voice.take(&chosen).filter(|_| voice_on);
        if let Some(cue) = voice::tone_beside_voice(sounded, speech.is_some()) {
            self.out.push(Command::PlayCue(cue, volume));
        }
        if let Some(text) = speech {
            self.out.push(Command::Speak(text, volume));
        }
    }
}
