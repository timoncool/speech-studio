use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::{engines::audio_jev, jobs};
use super::{jobs::{recognise_reference, work_dir, VoicePaths}, library, ref_pick::{self, Candidate, Word}};

const SCHEMA: &str = "voice_ref_selection_v1";
const CLEAN: &str = "clear single voice";
const UNCERTAIN: &str = "insufficient evidence";
const OPTIONS: [&str; 4] = [CLEAN, "noise or music", "overlapping voices", UNCERTAIN];

#[derive(Default, Clone, Copy, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Source {
    #[default]
    Auto,
    Current,
    Original,
}

fn resolve_source(p: &VoicePaths, name: &str, requested: Source) -> Result<(PathBuf, Source), String> {
    let current = library::audio_path(&p.voices_dir, name).ok_or_else(|| t!("voice-missing", name = name.to_owned()))?;
    if requested == Source::Auto && library::read_card(&p.voices_dir, name)?.cleaned {
        return Ok((current, Source::Current));
    }
    if requested != Source::Current {
        if let Some(original) = library::original_path(&p.voices_dir, name) {
            return Ok((original, Source::Original));
        }
        if requested == Source::Original {
            return Err(t!("voice-ref-original-missing"));
        }
    }
    Ok((current, Source::Current))
}

pub(super) fn source_hash(path: &Path) -> Result<String, String> {
    crate::setup::sha256_file(path, &jobs::cancelled)
        .map_err(|e| format!("{}: {e}", path.display()))?
        .ok_or_else(|| jobs::CANCELLED.into())
}

// A new transcript or alignment can invalidate a clip even when its WAV is unchanged.
pub(super) fn source_revision(dir: &Path, name: &str, source: &Path, hash: &str) -> Result<String, String> {
    let folder = source.parent().ok_or_else(|| t!("voice-ref-source-changed"))?;
    let mut card = library::read_card(dir, name)?;
    card.lufs = None;
    card.duration_s = None;
    card.favorite = false;
    card.rotate = false;
    let text = library::read_transcript(folder, name);
    let words = library::read_words(folder, name);
    let bytes = serde_json::to_vec(&(source.file_name(), hash, card, text, words)).map_err(|e| e.to_string())?;
    Ok(blake3::hash(&bytes).to_hex().to_string())
}

pub(super) fn copy_checked(source: &Path, work: &Path, expected: &str) -> Result<PathBuf, String> {
    let copy = work.join("input").with_extension(source.extension().unwrap_or_default());
    std::fs::copy(source, &copy).map_err(|e| format!("{}: {e}", source.display()))?;
    if source_hash(&copy)? != expected {
        return Err(t!("voice-ref-source-changed"));
    }
    Ok(copy)
}

#[cfg(test)]
fn verify_current(dir: &Path, name: &str, expected: &str) -> Result<(), String> {
    let path = library::audio_path(dir, name).ok_or_else(|| t!("voice-ref-source-changed"))?;
    if source_hash(&path)? == expected { Ok(()) } else { Err(t!("voice-ref-source-changed")) }
}

#[derive(Serialize)]
struct Ranked {
    #[serde(flatten)]
    piece: Candidate,
    words: Vec<Word>,
    #[serde(skip_serializing_if = "Option::is_none")]
    jev: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    jev_error: Option<String>,
}

fn probability(decision: &Value, label: &str) -> Option<f64> {
    decision["probabilities"][label].as_f64().filter(|value| (0.0..=1.0).contains(value))
}

fn validate_decision(answer: &Value) -> Result<Value, String> {
    let decision = &answer["custom_schema_output"]["data"]["answers"]["q1"];
    let labels_complete = OPTIONS.iter().all(|label| probability(decision, label).is_some());
    if labels_complete && decision["choice"].as_str().is_some_and(|label| OPTIONS.contains(&label)) {
        Ok(decision.clone())
    } else {
        Err(t!("audio-tools-no-decision"))
    }
}

fn pick(candidates: &[Ranked], assessed: bool) -> (Option<usize>, &'static str) {
    let usable = |c: &&Ranked| !c.piece.issues.contains(&"clipped");
    let heuristic = candidates.iter().position(|candidate| usable(&candidate));
    let Some(heuristic) = heuristic else { return (None, "none"); };
    if !assessed {
        return (Some(heuristic), "heuristic");
    }
    let clean_score = |candidate: &Ranked| -> f64 {
        candidate.jev.as_ref().and_then(|decision| probability(decision, CLEAN)).unwrap_or_default()
    };
    let good = |candidate: &&Ranked| candidate.jev.as_ref().is_some_and(|decision| {
        decision["choice"] == CLEAN && clean_score(candidate) >= 0.55 &&
            probability(decision, UNCERTAIN).is_some_and(|value| value <= 0.25)
    });
    let bad = |candidate: &Ranked| candidate.jev.as_ref().is_some_and(|decision| {
        let label = decision["choice"].as_str().unwrap_or_default();
        matches!(label, "noise or music" | "overlapping voices") &&
            probability(decision, label).is_some_and(|value| value >= 0.60)
    });
    let mut best = None;
    for (index, candidate) in candidates.iter().enumerate().filter(|(_, candidate)| usable(candidate) && good(candidate)) {
        if best.is_none_or(|(_, score)| clean_score(candidate) > score) {
            best = Some((index, clean_score(candidate)));
        }
    }
    if let Some((index, score)) = best {
        if index == heuristic || bad(&candidates[heuristic]) || score - clean_score(&candidates[heuristic]) >= 0.10 {
            return (Some(index), "jev");
        }
    }
    if bad(&candidates[heuristic]) {
        return candidates.iter().position(|candidate| usable(&candidate) && !bad(candidate))
            .map_or((None, "none"), |index| (Some(index), "heuristic"));
    }
    (Some(heuristic), "heuristic")
}

fn assess(
    p: &VoicePaths, work: &Path, samples: &[f32], sr: u32, ranked: &mut [Ranked],
    progress: &dyn Fn(Value),
) -> Result<(), String> {
    audio_jev::with_offline(&p.repo_root, &p.models_root, |call| {
        let options = json!({"decision_type":"choice","criteria":json!(OPTIONS).to_string()});
        let question = "Which description best fits this recording as a voice cloning reference? A useful reference is one clearly intelligible foreground speaker speaking alone, with consistent voice and little noise or music.";
        let total = ranked.len();
        let wav = work.join("candidate.wav");
        for (i, candidate) in ranked.iter_mut().enumerate() {
            jobs::check_cancelled()?;
            progress(json!({"stage":"voice_ref_jev", "pct":100 * i / total, "msg":t!(
                "voice-ref-jev-progress", current = (i + 1) as i64, total = total as i64
            )}));
            let a = (candidate.piece.start * f64::from(sr)).round() as usize;
            let z = ((candidate.piece.end * f64::from(sr)).round() as usize).min(samples.len());
            crate::audio::wavio::write_mono_f32(&wav, &samples[a..z], sr)?;
            match call(&wav, question, options.clone()).and_then(|answer| validate_decision(&answer)) {
                Ok(decision) => candidate.jev = Some(decision),
                Err(error) => candidate.jev_error = Some(error),
            }
        }
        Ok(())
    })
}

pub(super) fn select(
    p: &VoicePaths, name: &str, requested: Source, use_jev: bool, progress: &dyn Fn(Value),
) -> Result<Value, String> {
    select_with_recognition(p, name, requested, use_jev, progress, |input, lang| {
        crate::engines::tts_host::make_room(&p.models_root);
        Ok(recognise_reference(p, input, lang, "", name, progress)?.words)
    })
}

fn select_with_recognition(
    p: &VoicePaths, name: &str, requested: Source, use_jev: bool, progress: &dyn Fn(Value),
    recognise: impl FnOnce(&Path, &str) -> Result<Vec<Word>, String>,
) -> Result<Value, String> {
    let guard = library::AUDIO_COMMIT.lock().map_err(|e| e.to_string())?;
    let (source, actual) = resolve_source(p, name, requested)?;
    let hash = source_hash(&source)?;
    let revision = source_revision(&p.voices_dir, name, &source, &hash)?;
    let work = work_dir(&p.voices_dir, name, "ref-select")?;
    let words = match actual {
        Source::Original => library::read_original_words(&p.voices_dir, name),
        _ => library::read_words(&p.voices_dir, name),
    }.filter(|words| !words.is_empty());
    let lang = library::read_card(&p.voices_dir, name)?.lang;
    drop(guard);
    let input = copy_checked(&source, work.path(), &hash)?;
    let can_apply_current = actual == Source::Current && words.is_some();
    let words = match words {
        Some(words) => words,
        None => {
            progress(json!({"stage":"voice_transcript","msg":t!("voice-transcribing", name = name.to_owned())}));
            recognise(&input, &lang)?
        }
    };
    jobs::check_cancelled()?;
    let wav = work.path().join("source.wav");
    crate::audio::media::to_16k_mono(&input, &wav)?;
    let (samples, sr) = crate::audio::wavio::read_mono_f32(&wav)?;
    let max_len = crate::speech::ref_limit(&p.models_root);
    let mut ranked: Vec<_> = ref_pick::bounded_candidates(&words, &samples, (sr, crate::audio::media::audio_rate(&input)?), (max_len * 0.4).min(5.0), max_len, 5)
        .into_iter().map(|piece| {
            let timed = words.iter().filter(|word| word.start >= piece.start && word.end <= piece.end && word.end > word.start && !word.word.trim().is_empty())
                .map(|word| Word { word: word.word.clone(), start: word.start - piece.start, end: word.end - piece.start });
            let mut words: Vec<_> = timed.collect();
            words.sort_by(|a, b| a.start.total_cmp(&b.start));
            Ranked { piece, words, jev: None, jev_error: None }
        }).collect();
    let (status, error) = if ranked.is_empty() {
        ("no_candidates", None)
    } else if !use_jev {
        ("disabled", None)
    } else if !audio_jev::weights(&p.models_root).is_file() {
        ("not_installed", None)
    } else {
        match assess(p, work.path(), &samples, sr, &mut ranked, progress) {
            Ok(()) if ranked.iter().all(|candidate| candidate.jev.is_some()) => ("evaluated", None),
            Ok(()) if ranked.iter().any(|candidate| candidate.jev.is_some()) => ("partial", None),
            Ok(()) => ("unavailable", ranked.iter().find_map(|candidate| candidate.jev_error.clone())),
            Err(error) => ("unavailable", Some(error)),
        }
    };
    jobs::check_cancelled()?;
    let _guard = library::AUDIO_COMMIT.lock().map_err(|e| e.to_string())?;
    if resolve_source(p, name, requested)?.0 != source || source_hash(&source)? != hash
        || source_revision(&p.voices_dir, name, &source, &hash)? != revision {
        return Err(t!("voice-ref-source-changed"));
    }
    let (index, method) = pick(&ranked, status == "evaluated");
    if let Some(index) = index {
        ranked[..=index].rotate_right(1);
    }
    Ok(json!({"schema":SCHEMA, "name":name, "source":actual, "source_hash":hash, "source_revision":revision, "max_len":max_len,
        "duration":samples.len() as f64 / f64::from(sr), "candidates":ranked, "selected":index.map(|_| 0),
        "can_apply_current":can_apply_current, "timed_words":ref_pick::cjk_timed_reference(&words).then_some(&words), "method":method, "jev":{"status":status,"error":error}}))
}

#[derive(Deserialize)]
struct SelectedClip {
    start: f64,
    end: f64,
    text: String,
    words: Vec<Word>,
}

pub(super) fn keep(p: &VoicePaths, selection: Value, index: Option<usize>, name: &str) -> Result<library::Voice, String> {
    if selection["schema"] != SCHEMA {
        return Err(t!("voice-ref-selection-missing"));
    }
    let source_name = selection["name"].as_str().ok_or_else(|| t!("voice-ref-selection-missing"))?;
    let source_name = library::check_name(source_name)?;
    let source_kind: Source = serde_json::from_value(selection["source"].clone()).map_err(|e| e.to_string())?;
    let (source, actual) = resolve_source(p, &source_name, source_kind)?;
    let expected = selection["source_hash"].as_str().ok_or_else(|| t!("voice-ref-selection-missing"))?;
    if source_hash(&source)? != expected {
        return Err(t!("voice-ref-source-changed"));
    }
    let index = index.or_else(|| selection["selected"].as_u64().and_then(|index| usize::try_from(index).ok()))
        .ok_or_else(|| t!("voice-ref-selection-missing"))?;
    let clip: SelectedClip = serde_json::from_value(selection["candidates"].get(index).cloned()
        .ok_or_else(|| t!("voice-ref-selection-missing"))?).map_err(|e| e.to_string())?;
    let work = work_dir(&p.voices_dir, &source_name, "ref-keep")?;
    let wav = work.path().join("reference.wav");
    let input = copy_checked(&source, work.path(), expected)?;
    // The completed job contains the recognized timing snapshot even if its
    // source did not have a words sidecar. It is not accepted from the HTTP request.
    let snapshot: Option<Vec<Word>> = selection.get("timed_words").cloned()
        .map(serde_json::from_value::<Option<Vec<Word>>>).transpose().map_err(|e| e.to_string())?.flatten();
    let source_words = match actual {
        Source::Original => library::read_original_words(&p.voices_dir, &source_name),
        _ => library::read_words(&p.voices_dir, &source_name),
    };
    let mut clip = clip;
    if let Some(words) = snapshot.as_deref().or(source_words.as_deref()).filter(|words| ref_pick::cjk_timed_reference(words)) {
        let unsafe_window = || t!("voice-ref-incomplete-timed-window");
        let total = crate::audio::media::duration(&input)? + 0.001;
        let max_len = selection["max_len"].as_f64().ok_or_else(unsafe_window)?;
        if clip.end - clip.start > max_len + ref_pick::TIME_EPS {
            return Err(unsafe_window());
        }
        crate::audio::media::trim_timed_ref(&input, &wav, clip.start, clip.end)?;
        clip.words = ref_pick::measured_words(words, total, clip.start, clip.end, &wav, crate::audio::media::audio_rate(&input)?)?;
        let reader = hound::WavReader::open(&wav).map_err(|_| unsafe_window())?;
        if f64::from(reader.duration()) / f64::from(reader.spec().sample_rate) > max_len + ref_pick::TIME_EPS {
            return Err(unsafe_window());
        }
        clip.text = ref_pick::join_reference_words(clip.words.iter().map(|w| w.word.as_str()));
    } else {
        if ref_pick::cjk_timed_reference(&clip.words) {
            return Err(t!("voice-ref-selection-missing"));
        }
        crate::audio::media::trim_ref(&input, &wav, clip.start, clip.end)?;
    }
    if source_hash(&source)? != expected {
        return Err(t!("voice-ref-source-changed"));
    }
    let mut card = library::read_card(&p.voices_dir, &source_name)?;
    if card.variant_of.is_empty() {
        card.variant_of = source_name.clone();
    }
    card.variant = name.to_owned();
    card.display.clear();
    card.kind = "clone".into();
    card.favorite = false;
    card.rotate = false;
    card.lufs = None;
    card.duration_s = None;
    card.transcript_auto = true;
    if actual == Source::Original { card.cleaned = false; }
    let revision = selection["source_revision"].as_str().ok_or_else(|| t!("voice-ref-selection-missing"))?;
    library::import_reference(&p.voices_dir, name, &wav, card, &clip.text, &clip.words, || {
        if resolve_source(p, &source_name, source_kind)?.0 != source || source_hash(&source)? != expected
            || source_revision(&p.voices_dir, &source_name, &source, expected)? != revision {
            return Err(t!("voice-ref-source-changed"));
        }
        Ok(())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cjk_select_keep_and_automatic_apply_agree_at_a_short_adjacent_word() {
        let root = tempfile::tempdir().unwrap();
        let p = VoicePaths {
            repo_root: root.path().to_owned(), models_root: root.path().join("models"),
            voices_dir: root.path().join("voices"),
        };
        std::fs::create_dir(&p.voices_dir).unwrap();
        let voice = "Source";
        let source = p.voices_dir.join("Source.wav");
        let samples: Vec<_> = (0..224_000).map(|i| (i as f32 * 0.07).sin() * 0.2).collect();
        crate::audio::wavio::write_mono_f32(&source, &samples, 16_000).unwrap();
        let words = [
            Word { word: "一句。".into(), start: 0.2, end: 6.0002 },
            Word { word: "短".into(), start: 6.01, end: 6.04 },
            Word { word: "后句。".into(), start: 6.06, end: 13.6 },
        ];
        library::write_words(&p.voices_dir, voice, &words).unwrap();
        library::write_transcript(&p.voices_dir, voice, "一句。 短 后句。").unwrap();
        library::write_card(&p.voices_dir, voice, &library::VoiceCard { lang: "zh".into(), ..Default::default() }).unwrap();
        let selection = select(&p, voice, Source::Current, false, &|_| {}).unwrap();
        assert_eq!(selection["can_apply_current"], true);
        let candidates = selection["candidates"].as_array().unwrap();
        assert_eq!(candidates.len(), 2);
        let i = candidates.iter().position(|c| c["text"] == "一句。").unwrap();
        let chosen = &candidates[i];
        let start = chosen["start"].as_f64().unwrap();
        let end = chosen["end"].as_f64().unwrap();
        assert!((end - 6.005125).abs() < 1e-8);
        let hash = selection["source_hash"].as_str().unwrap();
        let revision = selection["source_revision"].as_str().unwrap();
        assert_eq!(chosen["words"].as_array().unwrap().len(), 1);
        assert!(super::super::ref_pick::words_within(&words, start, end).len() > 1);

        // A prepared reference passed to synthesis has the same admissible windows,
        // uses the correct clip text and stays below the engine limit.
        let (render_ref, render_text) = super::super::reference::prepare_reference(&p.voices_dir, voice, 12.0, 1).unwrap();
        assert!(candidates.iter().any(|c| c["text"].as_str() == render_text.as_deref()));
        let r = hound::WavReader::open(render_ref).unwrap();
        assert!(f64::from(r.duration()) / f64::from(r.spec().sample_rate) <= 12.0);

        let kept = keep(&p, selection.clone(), Some(i), "Kept").unwrap();
        assert_eq!(kept.transcript.as_deref(), Some("一句。"));
        assert_eq!(source_hash(&source).unwrap(), hash);
        let kept_words = library::read_words(&p.voices_dir, "Kept").unwrap();
        let kept_wav = hound::WavReader::open(p.voices_dir.join("Kept.wav")).unwrap();
        let kept_duration = f64::from(kept_wav.duration()) / f64::from(kept_wav.spec().sample_rate);
        assert_eq!(kept_words.len(), 1);
        assert!(kept_words[0].end <= kept_duration);

        let apply = |end: f64| library::apply_ref(&p.voices_dir, voice, start, end, Some(hash), Some(revision), None);
        // The exact cut must not end within either timed unit.
        assert_eq!(apply(6.0001).unwrap_err(), t!("voice-ref-incomplete-timed-window"));
        assert_eq!(apply(6.03).unwrap_err(), t!("voice-ref-incomplete-timed-window"));
        assert_eq!(source_hash(&source).unwrap(), hash);
        assert!(library::original_path(&p.voices_dir, voice).is_none());
        apply(end).unwrap();
        let applied = hound::WavReader::open(&source).unwrap();
        let applied_duration = f64::from(applied.duration()) / f64::from(applied.spec().sample_rate);
        assert_eq!(library::read_transcript(&p.voices_dir, voice).as_deref(), Some("一句。"));
        let applied_words = library::read_words(&p.voices_dir, voice).unwrap();
        assert_eq!(applied_words.len(), 1);
        assert!(applied_words[0].end <= applied_duration);
        assert_eq!(source_hash(&library::original_path(&p.voices_dir, voice).unwrap()).unwrap(), hash);
    }

    #[test]
    fn newly_recognised_cjk_tail_is_kept_without_a_source_sidecar() {
        let root = tempfile::tempdir().unwrap();
        let p = VoicePaths {
            repo_root: root.path().to_owned(), models_root: root.path().join("models"),
            voices_dir: root.path().join("voices"),
        };
        std::fs::create_dir(&p.voices_dir).unwrap();
        let path = p.voices_dir.join("Source.wav");
        crate::audio::wavio::write_mono_f32(&path, &vec![0.1; 287_138], 16_000).unwrap();
        let words = vec![
            Word { word: "第一段。".into(), start: 0.4, end: 11.84 },
            Word { word: "第四段。".into(), start: 11.92, end: 17.946125 },
        ];
        let result = select_with_recognition(&p, "Source", Source::Current, false, &|_| {}, |_, _| Ok(words)).unwrap();
        assert_eq!(result["can_apply_current"], false);
        assert!(library::read_words(&p.voices_dir, "Source").is_none());
        let index = result["candidates"].as_array().unwrap().iter().position(|c| c["text"] == "第四段。").unwrap();
        let kept = keep(&p, result, Some(index), "Tail").unwrap();
        assert_eq!(kept.transcript.as_deref(), Some("第四段。"));
        let wav = hound::WavReader::open(p.voices_dir.join("Tail.wav")).unwrap();
        let duration = f64::from(wav.duration()) / f64::from(wav.spec().sample_rate);
        let timings = library::read_words(&p.voices_dir, "Tail").unwrap();
        assert!((duration - 97_058.0 / 16_000.0).abs() <= 1.0 / f64::from(wav.spec().sample_rate));
        assert!(timings[0].end <= duration);
        assert!((timings[0].end - 97_058.0 / 16_000.0).abs() <= 1.0 / f64::from(wav.spec().sample_rate));
    }

    fn ranked(clean: f64, noise: f64, clipped: bool) -> Ranked {
        Ranked {
            piece: Candidate { start: 0.0, end: 6.0, duration: 6.0, max_pause: 0.1, snr_db: 24.0,
                clipping: if clipped { 0.1 } else { 0.0 }, text: "reference".into(), score: 1.0,
                issues: if clipped { vec!["clipped"] } else { vec![] } },
            words: vec![],
            jev: Some(json!({"choice":if clean > noise { CLEAN } else { "noise or music" },
                "probabilities":{(CLEAN):clean,"noise or music":noise,"overlapping voices":0.0,(UNCERTAIN):1.0-clean-noise}})),
            jev_error: None,
        }
    }

    #[test]
    fn selection_uses_model_evidence_without_promoting_clipped_or_indeterminate_audio() {
        let options = [ranked(0.57, 0.28, false), ranked(0.79, 0.18, false), ranked(0.88, 0.09, true)];
        assert_eq!(pick(&options, true), (Some(1), "jev"));
        assert_eq!(pick(&options, false), (Some(0), "heuristic"));
        let close = [ranked(0.64, 0.20, false), ranked(0.68, 0.17, false)];
        assert_eq!(pick(&close, true), (Some(0), "heuristic"));
        assert_eq!(pick(&[ranked(0.23, 0.70, false)], true), (None, "none"));
        assert_eq!(pick(&[ranked(0.88, 0.09, true)], false), (None, "none"));
    }

    #[test]
    fn cleaned_audio_wins_auto_selection_but_the_original_remains_available() {
        let root = tempfile::tempdir().unwrap();
        let p = VoicePaths { repo_root: root.path().into(), models_root: root.path().join("models"), voices_dir: root.path().join("voices") };
        let originals = p.voices_dir.join(".originals");
        std::fs::create_dir_all(&originals).unwrap();
        let current = p.voices_dir.join("Actor.wav");
        let original = originals.join("Actor.wav");
        std::fs::write(&current, b"voice").unwrap();
        std::fs::write(&original, b"music").unwrap();
        let card = library::VoiceCard { cleaned: true, ..Default::default() };
        library::write_card(&p.voices_dir, "Actor", &card).unwrap();
        assert_eq!(resolve_source(&p, "Actor", Source::Auto).unwrap().0, current);
        assert_eq!(resolve_source(&p, "Actor", Source::Original).unwrap().0, original);
        let hash = source_hash(&current).unwrap();
        std::fs::write(&current, b"other").unwrap();
        assert!(verify_current(&p.voices_dir, "Actor", &hash).is_err());
    }

    #[test]
    fn selecting_and_keeping_an_original_clip_preserves_its_words_and_both_source_files() {
        let root = tempfile::tempdir().unwrap();
        let p = VoicePaths { repo_root: root.path().into(), models_root: root.path().join("models"), voices_dir: root.path().join("voices") };
        let original = p.voices_dir.join(".originals");
        std::fs::create_dir_all(&original).unwrap();
        let samples: Vec<_> = (0..16_000 * 9).map(|index| (index as f32 * 0.09).sin() * 0.20).collect();
        crate::audio::wavio::write_mono_f32(&original.join("Source.wav"), &samples, 16_000).unwrap();
        crate::audio::wavio::write_mono_f32(&p.voices_dir.join("Source.wav"), &samples[..16_000], 16_000).unwrap();
        library::write_card(&p.voices_dir, "Source", &library::VoiceCard::default()).unwrap();
        let words: Vec<_> = (0..12).map(|i| Word { word:format!("word{i}"), start:1.0 + i as f64 * 0.5, end:1.4 + i as f64 * 0.5 }).collect();
        library::write_words(&original, "Source", &words).unwrap();
        let before = source_hash(&p.voices_dir.join("Source.wav")).unwrap();
        let result = select(&p, "Source", Source::Auto, true, &|_| {}).unwrap();
        assert_eq!(result["source"], "original");
        assert_eq!(result["jev"]["status"], "not_installed");
        assert_eq!(result["selected"], 0);
        let saved = keep(&p, result.clone(), None, "Reference").unwrap();
        assert_eq!(saved.card.variant_of, "Source");
        assert_eq!(saved.transcript.as_deref(), result["candidates"][0]["text"].as_str());
        let saved_words = library::read_words(&p.voices_dir, "Reference").unwrap();
        assert_eq!(saved_words.len(), words.len());
        assert!(saved_words[0].start < 0.2);
        assert_eq!(source_hash(&p.voices_dir.join("Source.wav")).unwrap(), before);
        assert_eq!(source_hash(&original.join("Source.wav")).unwrap(), result["source_hash"].as_str().unwrap());
        library::write_words(&original, "Source", &words[..2]).unwrap();
        assert!(keep(&p, result.clone(), None, "Changed").is_err());
        assert!(library::audio_path(&p.voices_dir, "Changed").is_none());
        library::write_words(&original, "Source", &words).unwrap();
        crate::audio::wavio::write_mono_f32(&original.join("Source.wav"), &samples[..16_000], 16_000).unwrap();
        assert!(keep(&p, result, None, "Stale").is_err());
        assert!(library::audio_path(&p.voices_dir, "Stale").is_none());
    }
}
