//! The sound of each cue: sine tones with short fades, as mono `f32` PCM samples.
//!
//! All sounds are tuned here and nowhere else. Every tone fades in and out over [`FADE`] (a
//! raised cosine) so it starts and ends at zero and does not click. Samples stay inside
//! `-1.0..=1.0`: the peak is the volume's [`amplitude`], at most 0.8.

use std::f32::consts::TAU;

use fennecpace_core::cues::Cue;

use crate::model::Volume;

/// Fade in and out of every tone, milliseconds. Shorter tones fade over half their length.
pub const FADE_MS: u32 = 5;

/// One part of a cue's sound.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Part {
    /// A tone gliding from `from_hz` to `to_hz` (equal for a steady tone). `overtone` adds
    /// the octave at that share, for a fuller sound on small speakers; 0 is a pure sine.
    Tone {
        /// Frequency at the start, Hz.
        from_hz: f32,
        /// Frequency at the end, Hz.
        to_hz: f32,
        /// Length, milliseconds.
        ms: u32,
        /// Share of the octave above, 0 to 1.
        overtone: f32,
    },
    /// Silence, milliseconds.
    Gap(u32),
}

const fn tone(hz: f32, ms: u32) -> Part {
    Part::Tone {
        from_hz: hz,
        to_hz: hz,
        ms,
        overtone: 0.0,
    }
}

// Short and high, one per second.
const COUNTDOWN: [Part; 1] = [tone(880.0, 120)];
// Same family as the countdown, higher and longer: "now".
const STEP_START: [Part; 1] = [tone(1320.0, 350)];
// A rising glide: the belt is speeding up.
const SPEEDING_UP: [Part; 1] = [Part::Tone {
    from_hz: 600.0,
    to_hz: 1200.0,
    ms: 400,
    overtone: 0.0,
}];
// Two rising tones: arrived.
const AT_SPEED: [Part; 3] = [tone(660.0, 110), Part::Gap(40), tone(990.0, 160)];
// One mid tone.
const LAP: [Part; 1] = [tone(740.0, 180)];
// Three falling tones: done.
const WORKOUT_DONE: [Part; 5] = [
    tone(1320.0, 150),
    Part::Gap(40),
    tone(990.0, 150),
    Part::Gap(40),
    tone(660.0, 300),
];
// Three low pulses with an overtone, unlike every other cue.
const WARNING: [Part; 5] = [
    WARNING_PULSE,
    Part::Gap(100),
    WARNING_PULSE,
    Part::Gap(100),
    WARNING_PULSE,
];

/// The parts of each cue's sound.
#[must_use]
pub const fn pattern(cue: Cue) -> &'static [Part] {
    match cue {
        Cue::Countdown(_) => &COUNTDOWN,
        Cue::StepStart => &STEP_START,
        Cue::SpeedingUp => &SPEEDING_UP,
        Cue::AtSpeed => &AT_SPEED,
        Cue::Lap => &LAP,
        Cue::WorkoutDone => &WORKOUT_DONE,
        Cue::Warning => &WARNING,
    }
}

const WARNING_PULSE: Part = Part::Tone {
    from_hz: 392.0,
    to_hz: 392.0,
    ms: 150,
    overtone: 0.4,
};

/// Peak amplitude of a volume, full scale 1.0. Every level is audible.
#[must_use]
pub const fn amplitude(volume: Volume) -> f32 {
    match volume {
        Volume::Quiet => 0.2,
        Volume::Normal => 0.45,
        Volume::Loud => 0.8,
    }
}

/// Number of samples of `ms` milliseconds at `sample_rate`, rounded down.
fn samples_in(ms: u32, sample_rate: u32) -> usize {
    let count = u64::from(ms) * u64::from(sample_rate) / 1000;
    usize::try_from(count).unwrap_or(usize::MAX)
}

/// Total length of a cue's sound in samples.
#[must_use]
pub fn length(cue: Cue, sample_rate: u32) -> usize {
    pattern(cue)
        .iter()
        .map(|part| match *part {
            Part::Tone { ms, .. } | Part::Gap(ms) => samples_in(ms, sample_rate),
        })
        .sum()
}

/// The sound of `cue` at `volume` as mono samples at `sample_rate`. Empty for a sample rate
/// of 0.
#[must_use]
pub fn render(cue: Cue, volume: Volume, sample_rate: u32) -> Vec<f32> {
    let mut out = Vec::with_capacity(length(cue, sample_rate));
    if sample_rate == 0 {
        return out;
    }
    let peak = amplitude(volume);
    #[expect(
        clippy::cast_precision_loss,
        reason = "sample rates are far below 2^24"
    )]
    let rate = sample_rate as f32;
    for part in pattern(cue) {
        match *part {
            Part::Gap(ms) => out.resize(out.len() + samples_in(ms, sample_rate), 0.0),
            Part::Tone {
                from_hz,
                to_hz,
                ms,
                overtone,
            } => {
                let count = samples_in(ms, sample_rate);
                let fade = samples_in(FADE_MS, sample_rate).min(count / 2).max(1);
                let overtone = overtone.clamp(0.0, 1.0);
                let start = out.len();
                let mut phase = 0.0_f32;
                for i in 0..count {
                    #[expect(
                        clippy::cast_precision_loss,
                        reason = "sample counts of a cue are far below 2^24"
                    )]
                    let (at, fade_f, count_f) = (i as f32, fade as f32, count as f32);
                    let progress = at / count_f;
                    let hz = (to_hz - from_hz).mul_add(progress, from_hz);
                    let from_edge = at.min(count_f - 1.0 - at);
                    let envelope = if from_edge < fade_f {
                        0.5 - 0.5 * (std::f32::consts::PI * from_edge / fade_f).cos()
                    } else {
                        1.0
                    };
                    let wave = overtone.mul_add((2.0 * phase).sin(), phase.sin());
                    out.push(envelope * wave);
                    phase = (phase + TAU * hz / rate) % TAU;
                }
                // Scale the tone so that its loudest sample is the volume's peak.
                let tone = &mut out[start..];
                let loudest = tone.iter().fold(0.0_f32, |m, x| m.max(x.abs()));
                if loudest > 0.0 {
                    let gain = peak / loudest;
                    for x in tone {
                        *x *= gain;
                    }
                }
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const RATE: u32 = 48_000;
    const ALL: [Cue; 7] = [
        Cue::Countdown(3),
        Cue::StepStart,
        Cue::SpeedingUp,
        Cue::AtSpeed,
        Cue::Lap,
        Cue::WorkoutDone,
        Cue::Warning,
    ];
    const VOLUMES: [Volume; 3] = [Volume::Quiet, Volume::Normal, Volume::Loud];

    fn peak(samples: &[f32]) -> f32 {
        samples.iter().fold(0.0_f32, |m, s| m.max(s.abs()))
    }

    fn zero_crossings(samples: &[f32]) -> usize {
        samples
            .windows(2)
            .filter(|w| (w[0] < 0.0) != (w[1] < 0.0))
            .count()
    }

    #[test]
    fn countdown_is_120_ms_at_880_hz() {
        let s = render(Cue::Countdown(2), Volume::Normal, RATE);
        assert_eq!(s.len(), 5760);
        // 880 Hz crosses zero twice a cycle: about 211 times in 120 ms.
        let crossings = zero_crossings(&s);
        assert!((205..=215).contains(&crossings), "{crossings}");
    }

    #[test]
    fn step_start_is_350_ms_at_1320_hz() {
        let s = render(Cue::StepStart, Volume::Normal, RATE);
        assert_eq!(s.len(), 16_800);
        let crossings = zero_crossings(&s);
        assert!((915..=930).contains(&crossings), "{crossings}");
    }

    #[test]
    fn the_sample_count_follows_the_rate_and_the_pattern() {
        for cue in ALL {
            let s = render(cue, Volume::Normal, 44_100);
            assert_eq!(s.len(), length(cue, 44_100), "{cue:?}");
        }
        assert_eq!(length(Cue::AtSpeed, RATE), (110 + 40 + 160) * 48);
        assert_eq!(length(Cue::Warning, RATE), (3 * 150 + 2 * 100) * 48);
    }

    #[test]
    fn a_zero_sample_rate_gives_no_samples() {
        for cue in ALL {
            assert!(render(cue, Volume::Loud, 0).is_empty());
        }
    }

    #[test]
    fn a_tiny_sample_rate_still_renders_finite_samples() {
        let s = render(Cue::StepStart, Volume::Loud, 1);
        assert!(s.iter().all(|x| x.is_finite() && x.abs() <= 1.0));
    }

    #[test]
    fn the_highest_common_rate_renders_without_trouble() {
        let s = render(Cue::WorkoutDone, Volume::Loud, 384_000);
        assert_eq!(s.len(), length(Cue::WorkoutDone, 384_000));
        assert!(peak(&s) <= amplitude(Volume::Loud));
    }

    #[test]
    fn peaks_reach_the_volume_and_never_clip() {
        for volume in VOLUMES {
            for cue in ALL {
                let s = render(cue, volume, RATE);
                assert!(s.iter().all(|x| x.is_finite()), "{cue:?} NaN or infinite");
                let p = peak(&s);
                assert!(p <= amplitude(volume) + 1e-6, "{cue:?} {volume:?}: {p}");
                assert!(p >= 0.9 * amplitude(volume), "{cue:?} {volume:?}: {p}");
                assert!(p < 1.0, "{cue:?} clips");
            }
        }
    }

    #[test]
    fn volumes_are_ordered_and_all_audible() {
        assert!(amplitude(Volume::Quiet) > 0.1);
        assert!(amplitude(Volume::Quiet) < amplitude(Volume::Normal));
        assert!(amplitude(Volume::Normal) < amplitude(Volume::Loud));
        assert!(amplitude(Volume::Loud) <= 0.8);
    }

    #[test]
    fn every_tone_fades_in_and_out() {
        let fade = samples_in(FADE_MS, RATE);
        for cue in ALL {
            let s = render(cue, Volume::Loud, RATE);
            let limit = 0.02 * amplitude(Volume::Loud);
            assert!(s[0].abs() < limit, "{cue:?} starts at {}", s[0]);
            assert!(
                s[s.len() - 1].abs() < limit,
                "{cue:?} ends at {}",
                s[s.len() - 1]
            );
            // Inside the fade the level stays below the peak.
            assert!(
                peak(&s[..fade / 4]) < 0.25 * amplitude(Volume::Loud),
                "{cue:?}"
            );
        }
    }

    #[test]
    fn gaps_are_silent() {
        let s = render(Cue::AtSpeed, Volume::Loud, RATE);
        let gap = &s[110 * 48..150 * 48];
        assert!(gap.iter().all(|&x| x == 0.0));
    }

    #[test]
    fn every_cue_sounds_different() {
        for (i, a) in ALL.iter().enumerate() {
            for b in &ALL[i + 1..] {
                assert_ne!(pattern(*a), pattern(*b), "{a:?} and {b:?}");
            }
        }
        // The countdown seconds share one sound.
        assert_eq!(pattern(Cue::Countdown(3)), pattern(Cue::Countdown(1)));
    }

    #[test]
    fn the_glide_of_speeding_up_rises() {
        let s = render(Cue::SpeedingUp, Volume::Normal, RATE);
        let half = s.len() / 2;
        assert!(zero_crossings(&s[half..]) > zero_crossings(&s[..half]));
    }
}
