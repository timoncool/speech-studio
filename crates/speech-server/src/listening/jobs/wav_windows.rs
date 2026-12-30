use std::path::Path;

use super::{quietest_in, MonoReader, SNAP_AFTER, SNAP_BEFORE, SNAP_FRAME};
use crate::jobs::check_cancelled;

const BLOCK_FRAMES: usize = 128;

pub(super) fn active_spans(wav: &Path) -> Result<Vec<(f64, f64)>, String> {
    check_cancelled()?;
    scan(&mut MonoReader::open(wav)?)
}

fn scan(reader: &mut MonoReader) -> Result<Vec<(f64, f64)>, String> {
    let cfg = dub_asr::WindowConfig::default();
    let rate = reader.rate();
    let frame = ((cfg.frame_sec * rate as f64).round() as usize).max(1);
    let mut envelope = Vec::new();
    // Only the last block may end in a partial RMS frame.
    let block = frame * BLOCK_FRAMES;
    for start in (0..reader.frames()).step_by(block) {
        check_cancelled()?;
        let samples = reader.read(start, (start + block).min(reader.frames()))?;
        envelope.extend(dub_asr::speech_envelope(&samples, rate, cfg.frame_sec).0);
    }
    check_cancelled()?;
    let spans = dub_asr::detect_active_spans(&envelope, frame as f64 / rate as f64, &cfg);
    check_cancelled()?;
    Ok(spans)
}

fn snap_edge(reader: &mut MonoReader, t: f64) -> Result<f64, String> {
    check_cancelled()?;
    let rate = reader.rate();
    let total = reader.frames() as f64 / rate as f64;
    let lo = (t - SNAP_BEFORE).max(0.0);
    let hi = (t + SNAP_AFTER).min(total);
    if lo + SNAP_FRAME > hi + 1e-9 {
        return Ok(t);
    }
    let start = (lo * rate as f64) as usize;
    // Include the last sample allowed by quietest's frame-end tolerance.
    let end = (((hi + 1e-9) * rate as f64).ceil() as usize + 1).min(reader.frames());
    let samples = reader.read(start, end)?;
    Ok(quietest_in(&samples, start, rate, t, lo, hi))
}

pub(super) fn snap_cut(reader: &mut MonoReader, a: f64, b: f64) -> Result<(f64, f64), String> {
    let a2 = snap_edge(reader, a)?;
    let b2 = snap_edge(reader, b)?;
    Ok(if b2 - a2 > SNAP_FRAME * 2.0 { (a2, b2) } else { (a, b) })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::audio::wavio::write_mono_f32;

    #[test]
    fn global_threshold_and_partial_tail_match_one_pass() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("speech.wav");
        let cfg = dub_asr::WindowConfig::default();
        for rate in [16000, 22050] {
            let frame = (cfg.frame_sec * rate as f64).round() as usize;
            let block = frame * BLOCK_FRAMES;
            let mut samples = vec![0.0; block * 4 + 17];
            samples[block / 2..block + frame * 8].fill(0.75);
            samples[2 * block..3 * block].fill(0.05);
            samples[4 * block - frame * 9..].fill(0.5);
            write_mono_f32(&path, &samples, rate).unwrap();
            let (env, seconds) = dub_asr::speech_envelope(&samples, rate, cfg.frame_sec);
            let expected = dub_asr::detect_active_spans(&env, seconds, &cfg);
            assert_eq!(expected.len(), 2);
            let mut reader = MonoReader::open(&path).unwrap();
            assert_eq!(scan(&mut reader).unwrap(), expected);
            assert_eq!(reader.frames_read, samples.len());
            assert_eq!(reader.largest_read, block);
        }
    }

    #[test]
    fn edges_keep_absolute_frame_rounding_and_ignore_the_gap() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("cuts.wav");
        let rate = 16000;
        let samples: Vec<f32> = (0..1_600_017).map(|i| {
            if i % 7919 < 530 { 0.0 } else { 0.5 }
        }).collect();
        write_mono_f32(&path, &samples, rate).unwrap();
        let total = samples.len() as f64 / rate as f64;
        let reference = |t: f64| super::super::quietest(&samples, rate, t, SNAP_BEFORE, SNAP_AFTER);
        let mut reader = MonoReader::open(&path).unwrap();
        for t in [0.0, 0.0123, 0.25, 1.234567, 55.611, 99.98, total, total + 1.0] {
            assert_eq!(snap_edge(&mut reader, t).unwrap().to_bits(), reference(t).to_bits());
        }
        let mut counts = Vec::new();
        for b in [2.0, 99.0] {
            let before = reader.frames_read;
            assert_eq!(snap_cut(&mut reader, 1.0, b).unwrap(), (reference(1.0), reference(b)));
            counts.push(reader.frames_read - before);
        }
        assert_eq!(counts[0], counts[1]);
        assert!((9600..=9606).contains(&counts[0]));
        assert_eq!(snap_cut(&mut reader, 1.0, 1.001).unwrap(), (1.0, 1.001));
    }
}
