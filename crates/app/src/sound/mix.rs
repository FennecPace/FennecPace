//! Speech beside the cue tones: bringing a spoken sentence to the output's sample rate and to
//! the cue volume, and adding it to a tone without clipping.
//!
//! Plain Rust and always built, so it is tested on every host; the audio output (cargo feature
//! `sound`) uses it in its callback and on its thread.

use super::tones::amplitude;
use crate::model::Volume;

/// Below this level a sum passes unchanged; above it [`limit`] bends it towards full scale.
const KNEE: f32 = 0.8;

/// The most a quiet sentence is raised to reach its volume. Keeps a near-silent sentence (a
/// failing engine's noise) from being blown up to full level.
const MAX_GAIN: f32 = 8.0;

/// `samples` at `from` Hz as samples at `to` Hz, by linear interpolation (plenty for speech).
/// Empty for an empty input or a rate of 0.
#[must_use]
pub fn resample(samples: &[f32], from: u32, to: u32) -> Vec<f32> {
    if samples.is_empty() || from == 0 || to == 0 {
        return Vec::new();
    }
    if from == to {
        return samples.to_vec();
    }
    let out_len = u64::try_from(samples.len())
        .unwrap_or(u64::MAX)
        .saturating_mul(u64::from(to))
        / u64::from(from);
    let out_len = usize::try_from(out_len).unwrap_or(0).max(1);
    let step = f64::from(from) / f64::from(to);
    let last = samples.len() - 1;
    (0..out_len)
        .map(|i| {
            #[expect(
                clippy::cast_precision_loss,
                clippy::cast_possible_truncation,
                clippy::cast_sign_loss,
                reason = "sentence lengths are far below 2^52 samples; the position is never \
                          negative"
            )]
            let (index, frac) = {
                let pos = i as f64 * step;
                (pos.floor() as usize, (pos - pos.floor()) as f32)
            };
            let a = samples[index.min(last)];
            let b = samples[(index + 1).min(last)];
            a + (b - a) * frac
        })
        .collect()
}

/// Scales `samples` so their peak is the peak of a cue tone at `volume`: speech follows the
/// cue volume setting like the tones. Silence stays silence; the gain is at most [`MAX_GAIN`].
pub fn level(samples: &mut [f32], volume: Volume) {
    let peak = samples.iter().fold(0.0_f32, |p, s| p.max(s.abs()));
    if peak <= f32::EPSILON {
        return;
    }
    let gain = (amplitude(volume) / peak).min(MAX_GAIN);
    for sample in samples {
        *sample *= gain;
    }
}

/// `x` unchanged up to [`KNEE`]; above it bent smoothly towards, never past, full scale. A tone
/// and a sentence at full volume together stay below 1.0 instead of clipping.
#[must_use]
pub fn limit(x: f32) -> f32 {
    let size = x.abs();
    if size <= KNEE {
        x
    } else {
        let room = 1.0 - KNEE;
        x.signum() * (KNEE + room * ((size - KNEE) / room).tanh())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const VOLUMES: [Volume; 3] = [Volume::Quiet, Volume::Normal, Volume::Loud];

    fn peak(s: &[f32]) -> f32 {
        s.iter().fold(0.0, |p, x| p.max(x.abs()))
    }

    #[test]
    fn resampling_keeps_the_duration() {
        let one_second = vec![0.5; 22_050];
        assert_eq!(resample(&one_second, 22_050, 48_000).len(), 48_000);
        assert_eq!(resample(&one_second, 22_050, 44_100).len(), 44_100);
        assert_eq!(resample(&one_second, 22_050, 22_050), one_second);
        assert_eq!(resample(&one_second, 22_050, 11_025).len(), 11_025);
    }

    #[test]
    fn resampling_interpolates_between_samples() {
        assert_eq!(resample(&[0.0, 1.0], 1, 2), [0.0, 0.5, 1.0, 1.0]);
    }

    #[test]
    fn resampling_nothing_or_at_rate_zero_gives_nothing() {
        assert!(resample(&[], 22_050, 48_000).is_empty());
        assert!(resample(&[0.1], 0, 48_000).is_empty());
        assert!(resample(&[0.1], 22_050, 0).is_empty());
        // One sample at a much lower rate is still one sample, not none.
        assert_eq!(resample(&[0.1], 48_000, 8_000), [0.1]);
    }

    #[test]
    fn speech_peaks_at_the_tone_level_of_each_volume() {
        for volume in VOLUMES {
            let mut s = vec![0.0, 0.3, -0.6, 0.2];
            level(&mut s, volume);
            assert!((peak(&s) - amplitude(volume)).abs() < 1e-6, "{volume:?}");
        }
    }

    #[test]
    fn silence_stays_silent_and_quiet_speech_is_raised_at_most_eightfold() {
        let mut silent = vec![0.0; 4];
        level(&mut silent, Volume::Loud);
        assert_eq!(silent, [0.0; 4]);
        let mut faint = vec![0.01, -0.01];
        level(&mut faint, Volume::Loud);
        assert!((peak(&faint) - 0.08).abs() < 1e-6);
    }

    #[test]
    fn the_limiter_passes_normal_levels_and_never_reaches_full_scale() {
        for x in [0.0, 0.3, -0.5, KNEE, -KNEE] {
            assert!((limit(x) - x).abs() < f32::EPSILON, "{x}");
        }
        // A loud tone and loud speech at their peaks together.
        let both = amplitude(Volume::Loud) * 2.0;
        assert!(limit(both) < 1.0);
        assert!(limit(-both) > -1.0);
        assert!(limit(100.0) <= 1.0);
        // Still growing: louder in stays louder out.
        assert!(limit(0.9) < limit(1.2));
    }
}
