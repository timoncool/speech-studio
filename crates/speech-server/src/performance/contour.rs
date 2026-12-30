use super::features::{self, Analysis, Frame, Missing, Tone};

const MAX_SHIFT_ST: f64 = 2.0;
const MAX_MEDIAN_DRIFT_ST: f64 = 0.75;
const HOP: usize = features::RATE as usize / 100;

fn observe(pcm: &[f32], rate: u32, cancelled: &impl Fn() -> bool) -> Result<Analysis, Missing> {
    let analysis = features::analyze_until(pcm, rate, cancelled)?;
    let report = analysis.style("contour", Tone::NonTonal, true)?;
    if let Some(reason) = report.pitch_missing {
        return Err(reason);
    }
    Ok(analysis)
}

pub(crate) fn shape(
    pcm: &[f32],
    rate: u32,
    span_st: Option<f64>,
    final_st_per_s: Option<f64>,
    strength: f64,
    cancelled: impl Fn() -> bool,
) -> Result<Vec<f32>, Missing> {
    if cancelled() {
        return Err(Missing::Cancelled);
    }
    if !(8_000..=96_000).contains(&rate)
        || !(0.0..=1.0).contains(&strength)
        || span_st.is_some_and(|v| !v.is_finite() || v < 0.0)
        || final_st_per_s.is_some_and(|v| !v.is_finite())
    {
        return Err(Missing::InvalidInput);
    }
    if pcm.len() > 120 * rate as usize {
        return Err(Missing::TooLong);
    }
    if strength == 0.0 || (span_st.is_none() && final_st_per_s.is_none()) {
        features::admit_native_pcm(pcm)?;
        return Ok(pcm.to_vec());
    }
    let analysis = observe(pcm, rate, &cancelled)?;
    let before = analysis.melody?;
    let scale = match span_st {
        Some(target) if target != before.span_st => {
            if before.span_st <= 0.0 {
                return Err(Missing::Insufficient);
            }
            // Limit expansion to doubling even for nearly level input.
            (target - before.span_st).min(before.span_st) / before.span_st
        }
        _ => 0.0,
    };
    let slope = match final_st_per_s {
        Some(target) => target - before.final_st_per_s? * (1.0 + scale),
        None => 0.0,
    };
    if scale == 0.0 && slope == 0.0 {
        return Ok(pcm.to_vec());
    }

    // summarize_pitch fits at most 20 consecutive voiced hops at the active end.
    let tail = analysis
        .frames
        .iter()
        .rposition(|frame| frame.pitch.is_ok())
        .ok_or(Missing::Insufficient)?;
    let mut output = pcm.to_vec();
    for run in analysis
        .frames
        .chunk_by(|a, b| a.pitch.is_ok() == b.pitch.is_ok())
    {
        if cancelled() {
            return Err(Missing::Cancelled);
        }
        if run[0].pitch.is_err() {
            continue;
        }
        let ending = slope != 0.0 && run.last().ok_or(Missing::Boundary)?.samples[0] == tail * HOP;
        if !ending && scale == 0.0 {
            continue;
        }
        let start = if scale == 0.0 {
            run.len().saturating_sub(24)
        } else {
            0
        };
        let run = &run[start..];
        let native = |sample: usize| {
            ((sample as u64 * rate as u64 / features::RATE as u64) as usize).min(pcm.len())
        };
        let from = native(run[0].samples[0]);
        let to = native(run[run.len() - 1].samples[1]);
        let tail_start = run.len().saturating_sub(20);
        let midpoint = (tail_start + run.len() - 1) as f64 / 2.0;
        let shift = |index: usize| -> Result<f64, Missing> {
            let relative = run[index].pitch?.relative_st?;
            let mut change = scale * relative;
            if ending && index + 4 > tail_start {
                let fade = ((index + 4 - tail_start) as f64 / 4.0).min(1.0);
                let time = (index.max(tail_start) as f64 - midpoint) / 100.0;
                change += fade * time * slope;
            }
            Ok(change.clamp(-MAX_SHIFT_ST, MAX_SHIFT_ST) * strength)
        };
        overlap(
            &pcm[from..to],
            &mut output[from..to],
            rate,
            run,
            shift,
            ending,
            &cancelled,
        )?;
    }
    let checked = observe(&output, rate, &cancelled)?;
    let after = checked.melody?;
    if cancelled() {
        return Err(Missing::Cancelled);
    }
    if (12.0 * (after.median_hz / before.median_hz).log2()).abs() > MAX_MEDIAN_DRIFT_ST
        || after.coverage + 0.05 < before.coverage
    {
        return Err(Missing::Incompatible);
    }
    let closer = |old: f64, new: f64, target: f64| {
        if old == target {
            (new - old).abs() <= 0.01
        } else {
            let movement = new - old;
            movement != 0.0
                && movement.signum() == (target - old).signum()
                && movement.abs() * 0.5 < (target - old).abs()
        }
    };
    if let Some(target) = span_st {
        if !closer(before.span_st, after.span_st, target) {
            return Err(Missing::Incompatible);
        }
    }
    if let Some(target) = final_st_per_s {
        if !closer(before.final_st_per_s?, after.final_st_per_s?, target) {
            return Err(Missing::Incompatible);
        }
    }
    Ok(output)
}

fn overlap(
    input: &[f32],
    output: &mut [f32],
    rate: u32,
    frames: &[Frame],
    shift: impl Fn(usize) -> Result<f64, Missing>,
    ending: bool,
    cancelled: &impl Fn() -> bool,
) -> Result<(), Missing> {
    let frame_at = |sample: usize| (sample * 100 / rate as usize).min(frames.len() - 1);
    let period = |sample: usize| -> Result<f64, Missing> {
        Ok(rate as f64 / frames[frame_at(sample)].pitch?.hz)
    };
    let mut epochs = Vec::new();
    let mut expected = period(0)? / 2.0;
    while expected < input.len() as f64 {
        if cancelled() {
            return Err(Missing::Cancelled);
        }
        let cycle = period(expected as usize)?;
        let radius = cycle * if epochs.is_empty() { 0.5 } else { 0.2 };
        let left = (expected - radius).ceil() as usize;
        let right = (expected + radius).floor() as usize;
        if right >= input.len() {
            break;
        }
        let peak = (left..=right)
            .max_by(|&a, &b| input[a].total_cmp(&input[b]))
            .ok_or(Missing::Boundary)?;
        if epochs.last().is_some_and(|&last| peak <= last) {
            return Err(Missing::Aperiodic);
        }
        epochs.push(peak);
        expected = peak as f64 + period(peak)?;
    }
    if epochs.len() < 4 {
        return Ok(());
    }

    let first = epochs[0];
    let last = epochs[epochs.len() - 1];
    let fade = rate as f64 * 0.015;
    let mut ratios = Vec::with_capacity(epochs.len() - 1);
    for pair in epochs.windows(2) {
        if cancelled() {
            return Err(Missing::Cancelled);
        }
        let index = frame_at((pair[0] + pair[1]) / 2);
        ratios.push((shift(index)? / 12.0).exp2());
    }
    if ending {
        // The last YIN windows straddle the splice. Close the phase on an integer
        // cycle before mixing with the original, or opposite phases cancel there.
        for (ratio, &epoch) in ratios.iter_mut().zip(&epochs[1..]).rev() {
            if (last - epoch) as f64 >= fade {
                break;
            }
            *ratio = 1.0;
        }
        let mut added = 0.0;
        let mut removed = 0.0;
        for &ratio in &ratios {
            added += (ratio - 1.0).max(0.0);
            removed += (1.0 - ratio).max(0.0);
        }
        let cycles = added - removed;
        let reachable = cycles.round().clamp(-removed.floor(), added.floor());
        let excess = cycles - reachable;
        if excess != 0.0 {
            // Only attenuate existing shifts; never reverse them or exceed the cap.
            let available = if excess > 0.0 { added } else { removed };
            let keep = (1.0 - excess.abs() / available).max(0.0);
            for ratio in &mut ratios {
                if (*ratio - 1.0) * excess > 0.0 {
                    *ratio = 1.0 + (*ratio - 1.0) * keep;
                }
            }
        }
    }
    let mut sums = vec![0.0; input.len()];
    let mut weights = vec![0.0; input.len()];
    // Integrate synthesis phase between measured epochs, so zero shift maps each
    // grain exactly to itself even while the original pitch is moving.
    let mut phase = 0.0;
    let mut next = 0.0;
    let mut last_center = first;
    for (pair, ratio) in epochs.windows(2).zip(ratios) {
        if cancelled() {
            return Err(Missing::Cancelled);
        }
        let (a, b) = (pair[0], pair[1]);
        while next < phase + ratio {
            let fraction = (next - phase) / ratio;
            let center = a + (fraction * (b - a) as f64).round() as usize;
            last_center = center;
            let source = if fraction < 0.5 { a } else { b };
            let radius = period(source)?.round() as usize;
            let left = radius.min(source).min(center - first);
            let right = radius.min(input.len() - source).min(last - center);
            for i in center - left..center + right {
                let angle = std::f64::consts::PI * i.abs_diff(center) as f64 / radius as f64;
                let weight = 0.5 + 0.5 * angle.cos();
                sums[i] += weight * input[source + i - center] as f64;
                weights[i] += weight;
            }
            next += 1.0;
        }
        phase += ratio;
    }
    let radius = period(last)?;
    if (last - last_center) as f64 > radius * 0.5 {
        for i in last.saturating_sub(radius.floor() as usize)..last {
            let angle = std::f64::consts::PI * (last - i) as f64 / radius;
            let weight = 0.5 + 0.5 * angle.cos();
            sums[i] += weight * input[i] as f64;
            weights[i] += weight;
        }
    }
    for i in first..last {
        if i % 4096 == 0 && cancelled() {
            return Err(Missing::Cancelled);
        }
        if input[i] == 0.0 {
            continue;
        }
        if weights[i] <= 0.0 {
            return Err(Missing::Aperiodic);
        }
        let edge = (i - first).min(last - i) as f64;
        let mix = 0.5 - 0.5 * (std::f64::consts::PI * (edge / fade).min(1.0)).cos();
        output[i] = ((1.0 - mix) * input[i] as f64 + mix * sums[i] / weights[i]) as f32;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;
    use std::f64::consts::TAU;

    fn voice(rate: u32, ending: Option<f64>) -> Vec<f32> {
        let mut phase = 0.0;
        (0..rate)
            .map(|i| {
                let t = i as f64 / rate as f64;
                let st = match ending {
                    Some(slope) if t >= 0.75 => slope * (t - 0.75),
                    _ => 2.0 * (TAU * 2.0 * t).sin(),
                };
                phase += TAU * 180.0 * (st / 12.0).exp2() / rate as f64;
                let envelope = 0.30 + 0.06 * (TAU * 3.0 * t).sin();
                (envelope * (phase.sin() + 0.36 * (2.0 * phase).sin() + 0.16 * (3.0 * phase).sin()))
                    as f32
            })
            .collect()
    }

    fn melody(pcm: &[f32], rate: u32) -> features::Melody {
        features::analyze(pcm, rate).unwrap().melody.unwrap()
    }

    #[test]
    fn widens_and_narrows_without_moving_boundaries_or_silence() {
        for rate in [16_000, 24_000, 48_000] {
            let mut pcm = voice(rate, None);
            let n = pcm.len();
            pcm[45 * n / 100..55 * n / 100].fill(-0.0);
            let before = melody(&pcm, rate);
            for direction in [-1.0, 1.0] {
                let target = before.span_st + direction * 2.0;
                let out = shape(&pcm, rate, Some(target), None, 1.0, || false).unwrap();
                assert_eq!(out.len(), n);
                assert_eq!(out[..n / 50], pcm[..n / 50]);
                assert_eq!(out[n - n / 50..], pcm[n - n / 50..]);
                for (&original, &sample) in pcm.iter().zip(&out) {
                    if original == 0.0 {
                        assert_eq!(sample.to_bits(), original.to_bits());
                    }
                }
                let after = melody(&out, rate);
                assert!(
                    (after.span_st - before.span_st) * direction > 0.5,
                    "{after:?}"
                );
                assert!((after.span_st - target).abs() < 2.0);
                assert!((12.0 * (after.median_hz / before.median_hz).log2()).abs() < 0.75);
            }
        }
    }

    #[test]
    fn reverses_the_final_slope_only_at_the_end() {
        for rate in [16_000, 24_000, 48_000] {
            for direction in [-1.0, 1.0] {
                let pcm = voice(rate, Some(-2.0 * direction));
                let before = melody(&pcm, rate).final_st_per_s.unwrap();
                assert!(before * direction < -1.0);
                let target = 14.0 * direction;
                let out = shape(&pcm, rate, None, Some(target), 1.0, || false).unwrap();
                assert_eq!(pcm.len(), out.len());
                let prefix = pcm.len() * 7 / 10;
                assert_eq!(pcm[..prefix], out[..prefix]);
                let after = melody(&out, rate).final_st_per_s.unwrap();
                assert!(after * direction > 3.0, "{before} -> {after}");
                assert!((after - target).abs() < (before - target).abs());
            }
        }
    }

    #[test]
    fn disabled_is_bit_exact_and_invalid_inputs_are_rejected() {
        let pcm = [-0.0, 0.125, -0.25];
        for (span, strength) in [(Some(2.0), 0.0), (None, 1.0)] {
            let out = shape(&pcm, 16_000, span, None, strength, || false).unwrap();
            assert!(out.iter().map(|x| x.to_bits()).eq(pcm.map(f32::to_bits)));
        }
        for (span, slope, strength) in [
            (-1.0, 0.0, 1.0),
            (f64::NAN, 0.0, 0.0),
            (1.0, f64::INFINITY, 0.5),
            (1.0, f64::NAN, 1.0),
            (1.0, 0.0, f64::NAN),
            (1.0, 0.0, -0.1),
            (1.0, 0.0, 1.01),
        ] {
            assert_eq!(
                shape(&pcm, 16_000, Some(span), Some(slope), strength, || false),
                Err(Missing::InvalidInput)
            );
        }
        let apply = |input: &[f32]| shape(input, 16_000, Some(3.0), None, 1.0, || false);
        assert_eq!(apply(&[]), Err(Missing::InvalidInput));
        assert_eq!(apply(&[f32::NAN]), Err(Missing::InvalidInput));
        assert_eq!(apply(&[-1.0]), Err(Missing::Clipped));
        assert_eq!(apply(&[1e-8; 3200]), Err(Missing::Silence));
        let mut state = 17u32;
        let noise: Vec<_> = (0..3200)
            .map(|_| {
                state = state.wrapping_mul(1664525).wrapping_add(1013904223);
                state as f32 / u32::MAX as f32 - 0.5
            })
            .collect();
        assert_eq!(apply(&noise), Err(Missing::Aperiodic));
    }

    #[test]
    fn extreme_targets_are_bounded_by_local_shift() {
        let pcm = voice(16_000, None);
        let before = melody(&pcm, 16_000);
        let out = shape(&pcm, 16_000, Some(f64::MAX), None, 1.0, || false).unwrap();
        features::admit_native_pcm(&out).unwrap();
        let change = melody(&out, 16_000).span_st - before.span_st;
        assert!(change > 0.5 && change < 2.0 * MAX_SHIFT_ST + 0.5);
    }

    #[test]
    fn cancellation_before_analysis_and_during_grain_processing() {
        let pcm = voice(16_000, None);
        let calls = Cell::new(0);
        features::analyze_until(&pcm, 16_000, || {
            calls.set(calls.get() + 1);
            false
        })
        .unwrap();
        for limit in [0, 10, calls.get() + 20] {
            calls.set(0);
            let result = shape(&pcm, 16_000, Some(6.0), None, 1.0, || {
                calls.set(calls.get() + 1);
                calls.get() > limit
            });
            assert_eq!(result, Err(Missing::Cancelled));
        }
    }
}
