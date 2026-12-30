use super::features::{self, Missing};

/// Move the active P90–P10 spread toward the selected observation. Limit the
/// slope change to 35% and individual gains to ±3 dB, even at full strength.
pub(crate) fn shape(
    pcm: &[f32],
    rate: u32,
    contrast_db: f64,
    strength: f64,
    cancelled: impl Fn() -> bool,
) -> Result<Vec<f32>, Missing> {
    if !contrast_db.is_finite() || contrast_db < 0.0 || !(0.0..=1.0).contains(&strength) {
        return Err(Missing::InvalidInput);
    }
    let before = features::analyze_rhythm_until(pcm, rate, &cancelled)?;
    let spread = before.contrast_db?;
    if !spread.is_finite() {
        return Err(Missing::InvalidInput);
    }
    if cancelled() {
        return Err(Missing::Cancelled);
    }
    let delta = contrast_db - spread;
    if strength == 0.0 || delta == 0.0 {
        return Ok(pcm.to_vec());
    }
    // Sub-tenth-dB variation is not a useful envelope to expand or compress.
    if spread < 0.1 {
        return Err(Missing::Insufficient);
    }
    let slope = delta.clamp(-0.35 * spread, 0.35 * spread) / spread * strength;
    let mut peak = 0.0_f32;
    for chunk in pcm.chunks(4096) {
        if cancelled() {
            return Err(Missing::Cancelled);
        }
        peak = chunk.iter().fold(peak, |max, sample| max.max(sample.abs()));
    }
    // Bound boosts before interpolation, never limit the waveform or lift pauses.
    let boost = (20.0 * (0.98 / peak as f64).log10()).clamp(0.0, 3.0);
    let mut gains = Vec::with_capacity(before.frames.len());
    for frame in &before.frames {
        let gain = if frame.active {
            (frame.relative_db? * slope).clamp(-3.0, boost)
        } else {
            0.0
        };
        gains.push(gain);
    }

    let mut output = pcm.to_vec();
    let mut start = 0;
    for (i, frame) in before.frames.iter().enumerate() {
        if cancelled() {
            return Err(Missing::Cancelled);
        }
        let end = if frame.samples[1] == before.samples {
            pcm.len()
        } else {
            (frame.samples[1] as u64 * rate as u64 / features::RATE as u64) as usize
        };
        if end < start || end > pcm.len() {
            return Err(Missing::Boundary);
        }
        if frame.active {
            // Shared boundary values give a C1 envelope; meet silence at unity.
            let boundary = |neighbor: usize| {
                if before.frames.get(neighbor).is_some_and(|f| f.active) {
                    (gains[i] + gains[neighbor]) * 0.5
                } else {
                    0.0
                }
            };
            let left = boundary(i.wrapping_sub(1));
            let right = boundary(i + 1);
            let center = gains[i];
            for (j, sample) in output[start..end].iter_mut().enumerate() {
                let phase = (2 * j + 1) as f64 / (end - start) as f64;
                let (from, to, t) = if phase < 1.0 {
                    (left, center, phase)
                } else {
                    (center, right, phase - 1.0)
                };
                let db = from + (to - from) * t * t * (3.0 - 2.0 * t);
                *sample *= 10.0_f64.powf(db / 20.0) as f32;
            }
        }
        start = end;
    }
    let after = features::analyze_rhythm_until(&output, rate, &cancelled)?;
    let change = after.contrast_db? - spread;
    if !change.is_finite() || change * delta.signum() <= 0.0 || change.abs() * 0.5 >= delta.abs() {
        return Err(Missing::Incompatible);
    }
    if !before
        .frames
        .iter()
        .map(|f| f.active)
        .eq(after.frames.iter().map(|f| f.active))
    {
        return Err(Missing::Boundary);
    }
    Ok(output)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;
    use std::f64::consts::TAU;

    fn phrase(rate: u32) -> Vec<f32> {
        let second = rate as usize;
        let mut pcm = vec![0.0; 2 * second];
        for start in [second / 10, 11 * second / 10] {
            for j in 0..4 * second / 5 {
                let t = j as f64 / rate as f64;
                let phase = TAU * 180.0 * t + 2.0 * (TAU * 5.0 * t).sin();
                let envelope = 0.2 + 0.1 * (TAU * 2.5 * t).sin();
                let fade = (100.0 * t.min(0.8 - t)).min(1.0);
                pcm[start + j] =
                    (fade * envelope * (phase.sin() + 0.3 * (2.0 * phase).sin())) as f32;
            }
        }
        pcm
    }

    fn spread(pcm: &[f32], rate: u32) -> f64 {
        features::analyze_rhythm(pcm, rate)
            .unwrap()
            .contrast_db
            .unwrap()
    }

    #[test]
    fn moves_in_both_directions_without_retiming() {
        for rate in [16_000, 24_000, 48_000] {
            let pcm = phrase(rate);
            let original = spread(&pcm, rate);
            for delta in [-4.0, 4.0] {
                let target = original + delta;
                let half = shape(&pcm, rate, target, 0.5, || false).unwrap();
                let full = shape(&pcm, rate, target, 1.0, || false).unwrap();
                let remaining = (spread(&half, rate) - target).abs();
                assert!(remaining < delta.abs());
                assert!((spread(&full, rate) - target).abs() < remaining);
                assert_eq!(full.len(), pcm.len());
                let mask = |samples: &[f32]| {
                    features::analyze_rhythm(samples, rate)
                        .unwrap()
                        .frames
                        .into_iter()
                        .map(|f| f.active)
                        .collect::<Vec<_>>()
                };
                assert_eq!(mask(&pcm), mask(&full));
                for (&input, &output) in pcm.iter().zip(&full) {
                    assert_eq!(input.signum(), output.signum());
                    if input == 0.0 {
                        assert_eq!(input.to_bits(), output.to_bits());
                    }
                }
            }
        }
    }

    #[test]
    fn compression_leaves_internal_noise_untouched() {
        let mut pcm = phrase(16_000);
        let gap = 14_400..17_600;
        for (i, sample) in pcm[gap.clone()].iter_mut().enumerate() {
            *sample = 0.0001 * ((i * 37) as f32).sin();
        }
        let output = shape(&pcm, 16_000, 0.0, 1.0, || false).unwrap();
        assert_eq!(output[gap.clone()], pcm[gap]);
    }

    #[test]
    fn quiet_aperiodic_audio_needs_levels_not_pitch() {
        let mut state = 17_u32;
        let pcm: Vec<_> = (0..16_000)
            .map(|i| {
                state = state.wrapping_mul(1664525).wrapping_add(1013904223);
                let noise = state as i32 as f32 / i32::MAX as f32;
                noise * (0.0002 + 0.0001 * (i as f32 * 0.001).sin())
            })
            .collect();
        let output = shape(&pcm, 16_000, 0.0, 0.8, || false).unwrap();
        assert!(spread(&output, 16_000) < spread(&pcm, 16_000));
    }

    #[test]
    fn extreme_targets_are_bounded_and_peaks_are_not_cut() {
        let mut pcm = phrase(16_000);
        pcm[5000] = 0.998;
        for target in [0.0, f64::MAX] {
            let output = shape(&pcm, 16_000, target, 1.0, || false).unwrap();
            for (&x, &y) in pcm.iter().zip(&output) {
                assert!(y.abs() <= 0.998);
                if x != 0.0 {
                    assert!((20.0 * (y / x).log10()).abs() <= 3.001);
                }
            }
        }
    }

    #[test]
    fn identity_and_cancellation() {
        let mut pcm = phrase(16_000);
        pcm[0] = -0.0;
        for (target, strength) in [(0.0, 0.0), (spread(&pcm, 16_000), 1.0)] {
            let output = shape(&pcm, 16_000, target, strength, || false).unwrap();
            assert!(output
                .iter()
                .map(|s| s.to_bits())
                .eq(pcm.iter().map(|s| s.to_bits())));
        }
        assert_eq!(
            shape(&pcm, 16_000, 0.0, 0.0, || true),
            Err(Missing::Cancelled)
        );
        let calls = Cell::new(0);
        let count = || {
            calls.set(calls.get() + 1);
            false
        };
        features::analyze_rhythm_until(&pcm, 16_000, &count).unwrap();
        let stop = calls.get() + 50;
        calls.set(0);
        let result = shape(&pcm, 16_000, 0.0, 1.0, || {
            count();
            calls.get() >= stop
        });
        assert_eq!(result, Err(Missing::Cancelled));
    }

    #[test]
    fn rejects_invalid_or_unmeasurable_input() {
        let apply = |pcm: &[f32]| shape(pcm, 16_000, 12.0, 1.0, || false);
        assert_eq!(apply(&[]), Err(Missing::InvalidInput));
        assert_eq!(apply(&[f32::NAN]), Err(Missing::InvalidInput));
        assert_eq!(apply(&[-1.0]), Err(Missing::Clipped));
        assert_eq!(apply(&[0.0; 1600]), Err(Missing::Silence));
        assert_eq!(apply(&[0.2; 1600]), Err(Missing::Insufficient));
        assert_eq!(apply(&[0.2; 320]), Err(Missing::Insufficient));
        let pcm = phrase(16_000);
        for bad in [f64::NAN, f64::INFINITY, -1.0] {
            assert_eq!(
                shape(&pcm, 16_000, bad, 1.0, || false),
                Err(Missing::InvalidInput)
            );
            assert_eq!(
                shape(&pcm, 16_000, 0.0, bad, || false),
                Err(Missing::InvalidInput)
            );
        }
        assert_eq!(
            shape(&pcm, 16_000, 0.0, 1.01, || false),
            Err(Missing::InvalidInput)
        );
        assert_eq!(
            shape(&pcm, 0, 0.0, 1.0, || false),
            Err(Missing::InvalidInput)
        );
    }
}
