use std::path::Path;

use super::{quietest_in, MonoReader, SNAP_AFTER, SNAP_BEFORE, SNAP_FRAME};
use crate::engines::vad;
use crate::jobs::check_cancelled;

const BLOCK_FRAMES: usize = 128;

pub(super) fn pause_windows(
    reader: &mut MonoReader,
    config: &vad::VadConfig,
    check: impl Fn() -> Result<(), String>,
    probabilities_from: impl FnOnce(usize, &mut dyn FnMut(usize, usize) -> Result<Vec<f32>, String>)
        -> Result<Vec<f32>, String>,
) -> Result<Vec<(f64, f64)>, String> {
    let total = reader.frames();
    let probs = probabilities_from(total, &mut |start, end| {
        check()?;
        reader.read(start, end)
    })?;
    check()?;
    dub_asr::vad::validate_frames(&probs, total)?;
    let spans = vad::speech(&probs, total, config);
    let windows = vad::windows(&spans, &probs, &[], vad::MAX_WINDOW_SECS);
    check()?;
    Ok(windows)
}

pub(super) fn transcribe_piece(
    reader: &mut MonoReader, start: f64, end: f64, piece: &Path,
    transcribe: impl FnOnce(&Path) -> Result<Vec<dub_asr::Segment>, String>,
) -> Result<Vec<dub_asr::Segment>, String> {
    let rate = reader.rate() as f64;
    // VAD boundaries originate on the sample grid; truncation can lose a sample on the round trip.
    let from = (start * rate).round() as usize;
    let to = (end * rate).round() as usize;
    if !(0.0 <= start && start < end && end <= reader.frames() as f64 / rate)
        || from >= to || to - from > (vad::MAX_WINDOW_SECS * rate) as usize
    {
        return Err(format!("Invalid ASR window: {start}..{end}"));
    }
    check_cancelled()?;
    crate::audio::wavio::write_mono_f32(piece, &reader.read(from, to)?, reader.rate())?;
    check_cancelled()?;
    let mut segments = transcribe(piece)?;
    check_cancelled()?;
    let offset = from as f64 / rate;
    for segment in &mut segments {
        segment.start += offset;
        segment.end += offset;
        for word in &mut segment.words {
            word.start += offset;
            word.end += offset;
        }
    }
    Ok(segments)
}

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
    fn pause_piece_keeps_partial_tail_and_absolute_word_times() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("input.wav");
        let piece = dir.path().join("piece.wav");
        let samples: Vec<_> = (0..64 * vad::FRAME + 17).map(|i| i as f32 / 65536.0).collect();
        write_mono_f32(&path, &samples, vad::SR as u32).unwrap();
        let mut reader = MonoReader::open(&path).unwrap();
        let windows = pause_windows(&mut reader, &vad::VadConfig::default(), check_cancelled, |total, read| {
            assert_eq!(total, samples.len());
            for start in (0..total).step_by(16 * vad::FRAME) {
                let end = (start + 16 * vad::FRAME).min(total);
                assert_eq!(read(start, end)?, samples[start..end]);
            }
            let mut probs = vec![0.9; 65];
            probs[..31].fill(0.0);
            Ok(probs)
        }).unwrap();
        assert_eq!(reader.frames_read, samples.len());
        assert_eq!(reader.largest_read, 16 * vad::FRAME);
        let from = 31 * vad::FRAME - 480;
        let offset = from as f64 / vad::SR as f64;
        let end = samples.len() as f64 / vad::SR as f64;
        assert_eq!(windows, [(offset, end)]);
        let segments = transcribe_piece(&mut reader, offset + 1e-12, end, &piece, |wav| {
            let (pcm, rate) = crate::audio::wavio::read_mono_f32(wav)?;
            assert_eq!(rate as usize, vad::SR);
            assert_eq!(pcm, samples[from..]);
            Ok(vec![dub_asr::Segment {
                start: 0.0, end: 0.75, text: "test".into(),
                words: vec![dub_asr::Word { word: "test".into(), start: 0.1, end: 0.5 }],
            }])
        }).unwrap();
        assert_eq!(reader.frames_read, samples.len() * 2 - from);
        let segment = &segments[0];
        assert_eq!((segment.start, segment.end), (offset, offset + 0.75));
        assert_eq!((segment.words[0].start, segment.words[0].end), (offset + 0.1, offset + 0.5));
        for (a, b) in [(f64::NAN, end), (-1.0, end), (end, offset), (offset, offset + 1e-9), (0.0, end + 1.0)] {
            assert!(transcribe_piece(&mut reader, a, b, &piece, |_| panic!()).is_err());
        }
    }

    #[test]
    fn pause_silence_is_distinct_from_cancellation_detector_and_read_errors() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("input.wav");
        let config = vad::VadConfig::default();
        write_mono_f32(&path, &[0.0; vad::FRAME + 1], vad::SR as u32).unwrap();
        let mut reader = MonoReader::open(&path).unwrap();
        let cancelled = pause_windows(&mut reader, &config, || Err(crate::jobs::CANCELLED.into()),
            |total, read| read(0, total));
        assert_eq!(cancelled.unwrap_err(), crate::jobs::CANCELLED);
        assert_eq!(reader.frames_read, 0);
        let failed = pause_windows(&mut reader, &config, check_cancelled, |_, _| Err("detector".into()));
        assert_eq!(failed.unwrap_err(), "detector");
        let silence = pause_windows(&mut reader, &config, check_cancelled, |total, read| {
            assert_eq!(read(0, total)?, vec![0.0; total]);
            Ok(vec![0.0; 2])
        }).unwrap();
        assert!(silence.is_empty());
        drop(reader);
        write_mono_f32(&path, &[f32::NAN], vad::SR as u32).unwrap();
        let mut reader = MonoReader::open(&path).unwrap();
        let invalid = pause_windows(&mut reader, &config, check_cancelled, |total, read| read(0, total));
        assert!(invalid.unwrap_err().contains("invalid WAV data"));
    }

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
