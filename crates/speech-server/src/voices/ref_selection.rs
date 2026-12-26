use std::path::Path;

use serde_json::{json, Value};

use super::jobs::VoicePaths;
use super::library::{self as lib, Reference};
use super::ref_pick::{bounded_candidates, join_reference_words, whole_words_in, Candidate, Word};
use crate::audio::{media, wavio};

pub(super) type Convert = fn(&Path, &Path) -> Result<u32, String>;

pub(super) fn convert(audio: &Path, wav: &Path) -> Result<u32, String> {
    media::to_16k_mono(audio, wav)?;
    Ok(media::audio_rate(audio)?.min(48_000))
}

struct Selection {
    reference: Reference,
    duration: f64,
    max_len: f64,
    output_rate: u32,
    candidates: Vec<Candidate>,
}

fn usable_audio(samples: &[f32]) -> bool {
    samples.iter().any(|x| x.abs() > 1e-4)
        && samples.iter().filter(|x| x.abs() >= 0.995).count() * 1000 < samples.len()
}

// FFmpeg seeks to -ss and trims for (-to - -ss). Round the two millisecond
// quantities independently, including exact half-sample ties at 44.1 kHz.
fn sample_window(start: f64, end: f64, rate: u32) -> std::ops::Range<usize> {
    let start_ms = (start * 1000.0).round() as u64;
    let end_ms = (end * 1000.0).round() as u64;
    let samples = |ms: u64| ((ms * u64::from(rate) + 500) / 1000) as usize;
    let first = samples(start_ms);
    first..first + samples(end_ms - start_ms)
}

fn windows(words: &[Word], samples: &[f32], sr: u32, output_rate: u32, max_len: f64) -> Vec<Candidate> {
    let total = samples.len() as f64 / sr as f64;
    let min_len = (max_len * 0.4).min(5.0);
    if whole_words_in(words, total, 0.0, total).is_none() {
        return Vec::new();
    }

    let mut picked = Vec::new();
    for mut candidate in bounded_candidates(words, samples, sr, min_len, max_len, words.len()) {
        if candidate.issues.contains(&"clipped") || !candidate.score.is_finite() {
            continue;
        }
        let start = (candidate.start * 1000.0).round() / 1000.0;
        let end = (candidate.end * 1000.0).round() / 1000.0;
        let rate = output_rate as f64;
        let span = sample_window(start, end, output_rate);
        let duration = span.len() as f64 / rate;
        if end > total || duration > max_len || duration < min_len || end > start + max_len {
            continue;
        }
        let Some(inside) = whole_words_in(words, total, span.start as f64 / rate, span.end as f64 / rate) else { continue };
        if join_reference_words(inside.iter().map(|w| w.word.as_str())) != candidate.text {
            continue;
        }
        if !usable_audio(&samples[sample_window(start, end, sr)]) {
            continue;
        }
        candidate.start = start;
        candidate.end = end;
        candidate.duration = duration;
        picked.push(candidate);
        if picked.len() == 5 {
            break;
        }
    }
    picked
}

enum Preparation {
    Missing,
    Undecodable(String),
    Ready(Selection),
}

fn prepare(
    p: &VoicePaths, name: &str, source: &str, expected: Option<&str>, convert: Convert,
) -> Result<Preparation, String> {
    let dir = &p.voices_dir;
    let Some(reference) = Reference::capture(dir, name, source == "original", expected)? else {
        return Ok(Preparation::Missing);
    };
    let config = crate::engines::models::load_selection(&p.models_root);
    let max_len = config.get("higgs_ref_secs").and_then(Value::as_str).and_then(|v| v.parse::<f64>().ok())
        .filter(|v| v.is_finite() && *v > 0.0).unwrap_or(12.0);
    let work = tempfile::tempdir_in(dir.join(lib::WORK)).map_err(|e| e.to_string())?;
    let wav = work.path().join("ref-16k.wav");
    let output_rate = match convert(&reference.audio, &wav) {
        Ok(rate) => rate,
        // media returns localized strings with FFmpeg's original stderr tail.
        Err(error) if error.contains("Invalid data found when processing input")
            || error.contains("does not contain any stream")
            || error.contains("Error while decoding stream") => {
            let _guard = lib::lock(dir, name)?;
            reference.verify(dir, name)?;
            return Ok(Preparation::Undecodable(error));
        }
        Err(error) => return Err(error),
    };
    let (samples, sr) = wavio::read_mono_f32(&wav)?;
    if sr != 16_000 || output_rate == 0 || samples.iter().any(|x| !x.is_finite()) {
        return Err(t!("voice-ref-invalid"));
    }
    let duration = samples.len() as f64 / sr as f64;
    let candidates = windows(&reference.words, &samples, sr, output_rate, max_len);
    let _guard = lib::lock(dir, name)?;
    reference.verify(dir, name)?;
    Ok(Preparation::Ready(Selection { reference, duration, max_len, output_rate, candidates }))
}

pub(super) fn select(p: &VoicePaths, name: &str, source: &str) -> Result<Value, String> {
    select_with(p, name, source, convert)
}

fn select_with(p: &VoicePaths, name: &str, source: &str, convert: Convert) -> Result<Value, String> {
    let sources: &[&str] = match source {
        "auto" => &["current", "original"],
        "current" => &["current"],
        "original" => &["original"],
        _ => return Err(t!("voice-ref-invalid")),
    };
    let mut empty = None;
    let mut decode_error = None;
    for &actual in sources {
        let selection = match prepare(p, name, actual, None, convert)? {
            Preparation::Missing => continue,
            Preparation::Undecodable(error) if source == "auto" && actual == "current" => {
                decode_error = Some(error);
                continue;
            }
            Preparation::Undecodable(error) => return Err(error),
            Preparation::Ready(selection) => selection,
        };
        let response = json!({
            "name": name, "source": actual, "revision": selection.reference.revision,
            "audio_revision": lib::audio_revision(&selection.reference.audio)?,
            "duration": selection.duration, "max_len": selection.max_len, "candidates": selection.candidates,
        });
        if !selection.candidates.is_empty() {
            return Ok(response);
        }
        empty = Some(response);
    }
    empty.ok_or_else(|| decode_error.unwrap_or_else(|| t!("voice-no-words", name = name.to_string())))
}

pub(super) struct Choice<'a> {
    pub source: &'a str,
    pub expected: &'a str,
    pub keep_as: Option<&'a str>,
    pub start: f64,
    pub end: f64,
}

pub(super) fn apply(
    p: &VoicePaths, name: &str, choice: Choice<'_>, convert: Convert,
    cut: impl FnOnce(&Path, &Path, f64, f64) -> Result<(), String>,
) -> Result<Value, String> {
    let invalid = || t!("voice-ref-invalid");
    let selection = match prepare(p, name, choice.source, Some(choice.expected), convert)? {
        Preparation::Missing => return Err(invalid()),
        Preparation::Undecodable(error) => return Err(error),
        Preparation::Ready(selection) => selection,
    };
    let candidate = selection.candidates.iter().find(|c| c.start == choice.start && c.end == choice.end)
        .ok_or_else(invalid)?;
    let (start, end) = (candidate.start, candidate.end);
    selection.reference.save(&p.voices_dir, name, choice.keep_as, |audio, dst, words| {
        cut(audio, dst, start, end)?;
        let (samples, sr) = wavio::read_mono_f32(dst)?;
        if sr != selection.output_rate || samples.iter().any(|x| !x.is_finite()) || !usable_audio(&samples) {
            return Err(invalid());
        }
        let span = sample_window(start, end, sr);
        let duration = samples.len() as f64 / sr as f64;
        if samples.len() != span.len() || duration > selection.max_len {
            return Err(invalid());
        }
        let offset = span.start as f64 / sr as f64;
        let inside = whole_words_in(words, selection.duration, offset, span.end as f64 / sr as f64).ok_or_else(invalid)?;
        if join_reference_words(inside.iter().map(|w| w.word.as_str())) != candidate.text {
            return Err(invalid());
        }
        let shifted = inside.into_iter().map(|w| Word {
            word: w.word.clone(), start: w.start - offset, end: (w.end - offset).min(duration),
        }).collect();
        Ok((shifted, duration))
    })
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use std::fs;

    fn word(word: &str, start: f64, end: f64) -> Word {
        Word { word: word.into(), start, end }
    }

    pub(in crate::voices) fn fixture() -> (tempfile::TempDir, VoicePaths) {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        let p = VoicePaths { repo_root: dir.into(), models_root: dir.into(), voices_dir: dir.into() };
        fs::write(dir.join("active.json"), r#"{"higgs_ref_secs":"2"}"#).unwrap();
        wavio::write_mono_f32(&dir.join("A.wav"), &vec![0.2; 48_000], 16_000).unwrap();
        lib::write_card(dir, "A", &lib::VoiceCard {
            source_revision: Some("a".repeat(40)), consent: "own".into(), ..Default::default()
        }).unwrap();
        lib::write_transcript(dir, "A", "你好。又").unwrap();
        lib::write_words(dir, "A", &[word("你", 0.25, 1.0), word("好。", 1.0, 2.25), word("又", 2.25, 2.28)]).unwrap();
        (tmp, p)
    }

    pub(in crate::voices) fn convert_wav(src: &Path, dst: &Path) -> Result<u32, String> {
        fs::copy(src, dst).map_err(|e| e.to_string())?;
        Ok(16_000)
    }

    pub(in crate::voices) fn cut_wav(src: &Path, dst: &Path, start: f64, end: f64) -> Result<(), String> {
        let (samples, sr) = wavio::read_mono_f32(src)?;
        let index = |t: f64| (t * sr as f64).round() as usize;
        wavio::write_mono_f32(dst, &samples[index(start)..index(end)], sr)
    }

    pub(in crate::voices) fn selected(p: &VoicePaths, source: &str) -> Value {
        select_with(p, "A", source, convert_wav).unwrap()
    }

    fn choice<'a>(value: &'a Value, keep_as: Option<&'a str>) -> Choice<'a> {
        Choice {
            source: value["source"].as_str().unwrap(),
            expected: value["revision"].as_str().unwrap(),
            start: value["candidates"][0]["start"].as_f64().unwrap(),
            end: value["candidates"][0]["end"].as_f64().unwrap(),
            keep_as,
        }
    }

    fn clean(dir: &Path) {
        let snapshot = lib::Snapshot::capture(dir, "A", None).unwrap();
        let src = snapshot.audio.clone();
        snapshot.replace_audio("A", &src, true, |_, dst| {
            wavio::write_mono_f32(dst, &vec![0.3; 48_000], 16_000)
        }, |_| unreachable!()).unwrap();
    }

    #[test]
    fn automatic_selection_never_borrows_the_other_recordings_words() {
        let (tmp, p) = fixture();
        let dir = tmp.path();
        assert!(select_with(&p, "A", "original", convert_wav).is_err());
        assert!(select_with(&p, "A", "other", convert_wav).is_err());
        let before = selected(&p, "current");
        clean(dir);
        lib::write_words(dir, "A", &[word("Clean.", 0.5, 2.5)]).unwrap();
        let current = selected(&p, "current");
        let original = selected(&p, "original");
        assert_eq!(selected(&p, "auto"), current);
        assert_eq!(current["candidates"][0]["text"], "Clean.");
        assert_eq!(original["candidates"][0]["text"], "你好。");
        assert_eq!(original["audio_revision"], before["audio_revision"]);
        assert_ne!(original["audio_revision"], current["audio_revision"]);
        assert_ne!(original["revision"], current["revision"]);
        assert_ne!(current["revision"], lib::voice_revision(dir, "A").unwrap());
        assert_ne!(original["revision"], original["audio_revision"]);
        assert!(!dir.join(".originals/.work").exists());

        let old = lib::voice_revision(&dir.join(".originals"), "A").unwrap();
        fs::remove_file(dir.join("A.words.json")).unwrap();
        assert!(select_with(&p, "A", "current", convert_wav).is_err());
        let auto = selected(&p, "auto");
        assert_eq!(auto["source"], "original");
        assert_ne!(auto["revision"], original["revision"]);
        let result = apply(&p, "A", choice(&auto, None), convert_wav, cut_wav).unwrap();
        assert_eq!(result["transcript"], "你好。");
        assert_eq!(result["card"]["cleaned"], false);
        assert_eq!(lib::voice_revision(&dir.join(".originals"), "A").unwrap(), old);
        assert_eq!(wavio::read_mono_f32(&dir.join("A.wav")).unwrap().0, vec![0.2; 32_000]);
        fs::remove_file(dir.join(".originals/A.words.json")).unwrap();
        assert!(select_with(&p, "A", "original", convert_wav).is_err());
        fs::remove_file(dir.join("A.words.json")).unwrap();
        assert!(select_with(&p, "A", "auto", convert_wav).is_err());
    }

    #[test]
    fn auto_uses_the_decodable_original_but_does_not_hide_operational_errors() {
        const INVALID: &str = "Error opening input files: Invalid data found when processing input";
        fn decode(src: &Path, dst: &Path) -> Result<u32, String> {
            if fs::read(src).unwrap() == b"not a WAV" {
                return Err(INVALID.into());
            }
            convert_wav(src, dst)
        }
        let (tmp, p) = fixture();
        let dir = tmp.path();
        clean(dir);
        fs::write(dir.join("A.wav"), b"not a WAV").unwrap();
        let original = select_with(&p, "A", "original", decode).unwrap();
        assert_eq!(original["candidates"][0]["text"], "你好。");
        assert_eq!(select_with(&p, "A", "current", decode).unwrap_err(), INVALID);
        assert_eq!(select_with(&p, "A", "auto", decode).unwrap(), original);
        let failed: Convert = |src, dst| {
            if fs::read(src).unwrap() == b"not a WAV" {
                return Err("Error opening output file: Permission denied".into());
            }
            convert_wav(src, dst)
        };
        assert_eq!(select_with(&p, "A", "auto", failed).unwrap_err(), "Error opening output file: Permission denied");
        let raced: Convert = |src, dst| {
            if fs::read(src).unwrap() == b"not a WAV" {
                let dir = src.ancestors().nth(4).unwrap();
                lib::write_transcript(dir, "A", "changed during decode")?;
                return Err(INVALID.into());
            }
            convert_wav(src, dst)
        };
        assert_eq!(select_with(&p, "A", "auto", raced).unwrap_err(), lib::CHANGED);
        let _lock = lib::lock(dir, "A").unwrap();
        assert_eq!(select_with(&p, "A", "auto", decode).unwrap_err(), lib::CHANGED);
    }

    #[test]
    fn pcm_44100_uses_the_seek_offset_and_the_trim_duration_for_half_sample_ties() {
        assert_eq!(sample_window(0.175, 0.350, 44_100), 7718..15436);
        let (tmp, p) = fixture();
        let dir = tmp.path();
        fs::write(dir.join("active.json"), r#"{"higgs_ref_secs":"3"}"#).unwrap();
        lib::write_words(dir, "A", &[word("甲。", 0.210, 2.011)]).unwrap();
        let rate_44100: Convert = |src, dst| {
            convert_wav(src, dst)?;
            Ok(44_100)
        };
        let found = select_with(&p, "A", "current", rate_44100).unwrap();
        let candidate = choice(&found, None);
        assert_eq!((candidate.start, candidate.end), (0.105, 2.211));
        assert_eq!(found["candidates"][0]["duration"], 92_875.0 / 44_100.0);
        let before = lib::voice_revision(dir, "A").unwrap();
        for length in [92_874, 92_876] {
            let result = apply(&p, "A", choice(&found, None), rate_44100, |_, dst, _, _| {
                wavio::write_mono_f32(dst, &vec![0.2; length], 44_100)
            });
            assert!(result.is_err());
            assert_eq!(lib::voice_revision(dir, "A").unwrap(), before);
        }
        let saved = apply(&p, "A", candidate, rate_44100, |_, dst, start, end| {
            assert_eq!((start, end), (0.105, 2.211));
            wavio::write_mono_f32(dst, &vec![0.2; 92_875], 44_100)
        }).unwrap();
        assert_eq!(saved["transcript"], "甲。");
        assert!((saved["card"]["duration_s"].as_f64().unwrap() - 92_875.0 / 44_100.0).abs() < 1e-12);
        let shifted = lib::read_words(dir, "A").unwrap();
        assert!((shifted[0].start - (0.210 - 4631.0 / 44_100.0)).abs() < 1e-12);
        let touching = [word("甲。", 0.210, 2.21099), word("乙", 2.21101, 2.330)];
        let samples = vec![0.2; 48_000];
        assert_eq!(windows(&touching, &samples, 16_000, 16_000, 2.107).len(), 1);
        assert!(windows(&touching, &samples, 16_000, 44_100, 2.107).is_empty());
    }

    #[test]
    fn ranking_filters_before_the_five_window_limit_and_rejects_invalid_samples_and_times() {
        let sr = 16_000;
        let mut samples = vec![0.2; 24 * sr];
        let words: Vec<_> = (0..12).map(|i| {
            let start = (2 * i) as f64;
            if i < 6 {
                let segment = &mut samples[2 * i * sr..(2 * i + 1) * sr];
                segment[..sr / 4].fill(0.0);
                segment[sr / 2..sr / 2 + 32].fill(1.0);
            }
            word(&format!("{i}."), start, start + 1.0)
        }).collect();
        let top = bounded_candidates(&words, &samples, 16_000, 0.4, 1.0, 5);
        assert!(top.iter().all(|c| c.issues.contains(&"clipped")));
        let found = windows(&words, &samples, 16_000, 16_000, 1.0);
        assert_eq!(found.len(), 5);
        assert!(found.iter().all(|c| c.start >= 12.0 && c.end <= 24.0 && c.duration <= 1.0));
        assert!(found.windows(2).all(|pair| pair[0].score >= pair[1].score && pair[0].start != pair[1].start));
        for bad in [word("x", -1.0, 1.0), word("x", 0.0, 25.0), word("x", 1.0, 1.0), word("x", 0.0, f64::NAN)] {
            assert!(windows(&[words[6].clone(), bad], &samples, 16_000, 16_000, 1.0).is_empty());
        }
        samples.fill(0.0);
        assert!(windows(&words, &samples, 16_000, 16_000, 1.0).is_empty());
        samples.fill(1.0);
        assert!(windows(&words, &samples, 16_000, 16_000, 1.0).is_empty());
    }

    #[test]
    fn only_attainable_whole_words_are_published_with_the_cut() {
        let (tmp, p) = fixture();
        let dir = tmp.path();
        let found = selected(&p, "current");
        assert_eq!((found["max_len"].as_f64(), found["duration"].as_f64()), (Some(2.0), Some(3.0)));
        let before = lib::voice_revision(dir, "A").unwrap();
        let wrong_length = |_: &Path, dst: &Path, _: f64, _: f64| wavio::write_mono_f32(dst, &[0.2; 32001], 16_000);
        assert!(apply(&p, "A", choice(&found, None), convert_wav, wrong_length).is_err());
        assert_eq!(lib::voice_revision(dir, "A").unwrap(), before);
        assert!(lib::original_path(dir, "A").is_none());
        let saved = apply(&p, "A", choice(&found, None), convert_wav, cut_wav).unwrap();
        assert_eq!(saved, lib::versioned(dir, "A").unwrap());
        assert_eq!(saved["transcript"], "你好。");
        assert_eq!(lib::read_words(dir, "A").unwrap(), [word("你", 0.0, 0.75), word("好。", 0.75, 2.0)]);
        assert_eq!(lib::voice_revision(&dir.join(".originals"), "A").unwrap(), before);

        let touching = [word("甲。", 0.000375, 1.000375), word("乙", 1.000375, 1.03)];
        assert!(windows(&touching, &[0.2; 32000], 16000, 16000, 1.0).is_empty());
    }

    #[test]
    fn keeping_a_variant_leaves_the_bundle_and_receipt_untouched() {
        let (tmp, p) = fixture();
        let dir = tmp.path();
        let found = selected(&p, "current");
        fs::write(dir.join(".work/A.snapshot"), "receipt").unwrap();
        let before = lib::voice_revision(dir, "A").unwrap();
        let saved = apply(&p, "A", choice(&found, Some("B")), convert_wav, cut_wav).unwrap();
        assert_eq!(saved, lib::versioned(dir, "B").unwrap());
        assert_eq!(saved["card"]["variant_of"], "A");
        assert_eq!(saved["card"]["variant"], "B");
        assert_eq!(saved["card"]["consent"], "own");
        assert!(saved["card"].get("source_revision").is_none());
        assert_eq!(saved["transcript"], "你好。");
        assert_eq!(lib::read_words(dir, "B").unwrap().len(), 2);
        assert!(!dir.join(".work/B.snapshot").exists());
        assert_eq!(fs::read(dir.join(".work/A.snapshot")).unwrap(), b"receipt");
        for target in ["A", "a", "B"] {
            assert!(apply(&p, "A", choice(&found, Some(target)), convert_wav, cut_wav).is_err());
        }
        let variant = select_with(&p, "B", "current", convert_wav).unwrap();
        assert!(apply(&p, "B", choice(&variant, Some("C")), convert_wav, cut_wav).is_err());
        assert_eq!(saved, lib::versioned(dir, "B").unwrap());
        assert_eq!(lib::voice_revision(dir, "A").unwrap(), before);
        assert!(!dir.join(".originals").exists());
    }

    #[test]
    fn selected_source_and_destination_are_rechecked_before_render_and_under_lock() {
        for source in ["current", "original"] {
            for keep in [None, Some("B")] {
                for change in ["audio", "text", "words", "card", "target"] {
                    let (tmp, p) = fixture();
                    let dir = tmp.path();
                    clean(dir);
                    let found = selected(&p, source);
                    let folder = if source == "original" { dir.join(".originals") } else { dir.to_owned() };
                    match change {
                        "audio" => wavio::write_mono_f32(&folder.join("A.wav"), &vec![0.4; 48000], 16000).unwrap(),
                        "text" => lib::write_transcript(&folder, "A", "editor").unwrap(),
                        "words" => lib::write_words(&folder, "A", &[word("other", 0.5, 2.5)]).unwrap(),
                        "card" => lib::write_card(&folder, "A", &lib::VoiceCard::default()).unwrap(),
                        "target" => lib::write_transcript(dir, "A", "new").unwrap(),
                        _ => unreachable!(),
                    }
                    let before = lib::voice_revision(dir, "A").unwrap();
                    let error = apply(&p, "A", choice(&found, keep), |_, _| panic!("stale"), cut_wav).unwrap_err();
                    assert_eq!(error, lib::CHANGED);
                    assert_eq!(lib::voice_revision(dir, "A").unwrap(), before);
                    assert!(lib::audio_path(dir, "B").is_none());
                }
                let (tmp, p) = fixture();
                let dir = tmp.path();
                clean(dir);
                let originals = dir.join(".originals");
                for folder in [dir, originals.as_path()] {
                    if source == "current" && folder == originals {
                        continue;
                    }
                    let found = selected(&p, source);
                    let mut edited = None;
                    let error = apply(&p, "A", choice(&found, keep), convert_wav, |src, dst, start, end| {
                        cut_wav(src, dst, start, end)?;
                        let _lock = lib::lock(dir, "A")?;
                        lib::write_transcript(folder, "A", "intervening edit")?;
                        edited = Some((lib::voice_revision(dir, "A")?, lib::voice_revision(&originals, "A")?));
                        Ok(())
                    }).unwrap_err();
                    assert_eq!(error, lib::CHANGED);
                    assert_eq!(edited.unwrap(), (lib::voice_revision(dir, "A").unwrap(), lib::voice_revision(&originals, "A").unwrap()));
                    assert!(lib::audio_path(dir, "B").is_none());
                }
            }
        }
    }
}
