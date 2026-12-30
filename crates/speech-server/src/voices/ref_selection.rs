use std::path::{Path, PathBuf};

use serde_json::{json, Value};

use super::jobs::{ReferenceAsr, VoicePaths};
use super::library::{self as lib, Reference};
use super::read_lock;
use super::ref_pick::{
    bounded_candidates, cjk_timed_reference, join_reference_words, pick_candidates, whole_words_in,
    words_on_grid, Candidate, Word, TIME_EPS,
};
use crate::audio::{media, wavio};

pub(super) type Convert = fn(&Path, &Path) -> Result<u32, String>;

pub(super) fn convert(audio: &Path, wav: &Path) -> Result<u32, String> {
    media::to_16k_mono(audio, wav)?;
    media::audio_rate(audio)
}

struct Selection {
    reference: Reference,
    revision: String,
    target_revision: String,
    duration: f64,
    max_len: f64,
    output_rate: u32,
    candidates: Vec<Candidate>,
}

fn has_signal(samples: &[f32]) -> bool {
    samples.iter().any(|x| x.abs() > 1e-4)
}

pub(super) fn usable_audio(samples: &[f32]) -> bool {
    has_signal(samples) && samples.iter().filter(|x| x.abs() >= 0.995).count() * 1000 < samples.len()
}

// The ranker rounds boundaries to milliseconds. A window passes the clipping
// limit iff its end prefix exceeds its start prefix (length - 1000 * clipped).
// Keep the minimum eligible start in linear time, excluding silent windows.
fn possible_window(samples: &[f32], output_rate: u32, max_len: f64) -> bool {
    const MS: usize = 16; // analysis audio is 16 kHz
    let min_len = (max_len * 0.4).min(5.0);
    let min = (((min_len - 0.5 / output_rate as f64) * 1000.0).ceil() as usize).max(1);
    let max = ((max_len * 1000.0).ceil() as usize).min(samples.len() / MS);
    if min > max {
        return false;
    }
    let score = |block: &[f32]| MS as i64 - 1000 * block.iter().filter(|x| x.abs() >= 0.995).count() as i64;
    let mut starts = std::collections::VecDeque::<(usize, i64)>::new();
    let (mut start, mut last_signal) = (0, 0);
    let (mut before, mut through) = (0, 0);
    for (i, block) in samples.chunks_exact(MS).enumerate() {
        let end = i + 1;
        through += score(block);
        if has_signal(block) {
            last_signal = end;
        }
        let earliest = end.saturating_sub(max);
        while starts.front().is_some_and(|&(pos, _)| pos < earliest) {
            starts.pop_front();
        }
        while start + min <= end && start < last_signal {
            if start >= earliest {
                while starts.back().is_some_and(|&(_, value)| value >= before) {
                    starts.pop_back();
                }
                starts.push_back((start, before));
            }
            before += score(&samples[start * MS..(start + 1) * MS]);
            start += 1;
        }
        if starts.front().is_some_and(|&(_, value)| through > value) {
            return true;
        }
    }
    false
}

// FFmpeg seeks to -ss and trims for (-to - -ss). Round the two millisecond
// quantities independently, including exact half-sample ties at 44.1 kHz.
pub(super) fn sample_window(start: f64, end: f64, rate: u32) -> std::ops::Range<usize> {
    let start_ms = (start * 1000.0).round() as u64;
    let end_ms = (end * 1000.0).round() as u64;
    let samples = |ms: u64| ((ms * u64::from(rate) + 500) / 1000) as usize;
    let first = samples(start_ms);
    first..first + samples(end_ms - start_ms)
}

// At a component boundary the prefix maximum and next start bound all neighbours.
// Only the final timed unit may lose a single terminal sample.
pub(super) fn realizable(
    samples: &[f32], sr: u32, native_rate: u32, lengths: std::ops::RangeInclusive<f64>,
    padded: std::ops::Range<f64>, available: std::ops::Range<f64>,
    first: f64, preceding: f64, last: &Word, final_group: bool,
) -> Option<(f64, f64, f64, std::ops::Range<usize>)> {
    let total = samples.len() as f64 / sr as f64;
    let start = (padded.start * 1000.0).round() / 1000.0;
    let rounded = (padded.end * 1000.0).round() / 1000.0;
    let eof = final_group && (rounded > total || (padded.end + TIME_EPS >= total && rounded < total));
    let end = if eof { total } else { rounded };
    if end <= start || end > start + *lengths.end() {
        return None;
    }
    let span = |rate: u32| {
        let mut span = sample_window(start, end, rate);
        let hz = rate as f64;
        if eof {
            span.end = (total * hz).round() as usize;
        }
        let left = span.start as f64 / hz;
        let right = span.end as f64 / hz;
        let duration = span.len() as f64 / hz;
        if left + TIME_EPS < available.start || left > first + TIME_EPS
            || right <= last.start + TIME_EPS || right + TIME_EPS < preceding
            || right + 1.0 / hz + TIME_EPS < last.end || right > available.end + TIME_EPS
            || !lengths.contains(&duration)
        {
            return None;
        }
        Some(span)
    };
    let source = span(sr)?;
    if native_rate > 48_000 {
        span(native_rate)?;
    }
    let output_rate = native_rate.min(48_000);
    let output = span(output_rate)?;
    if !usable_audio(samples.get(source.clone())?) {
        return None;
    }
    Some((start, end, output.len() as f64 / output_rate as f64, source))
}

pub(super) fn windows(words: &[Word], samples: &[f32], sr: u32, output_rate: u32, max_len: f64) -> Vec<Candidate> {
    let total = samples.len() as f64 / sr as f64;
    let min_len = (max_len * 0.4).min(5.0);
    if output_rate == 0 || whole_words_in(words, total, 0.0, total).is_none() {
        return Vec::new();
    }

    if cjk_timed_reference(words) {
        return pick_candidates(words, samples, sr, min_len, max_len, 5, true, Some(output_rate));
    }
    let output_rate = output_rate.min(48_000);
    let mut picked = Vec::new();
    for mut candidate in bounded_candidates(words, samples, sr, min_len, max_len, words.len()) {
        if candidate.issues.contains(&"clipped") || !candidate.score.is_finite() {
            continue;
        }
        let Some(intended) = whole_words_in(words, total, candidate.start, candidate.end) else { continue };
        let start = (candidate.start * 1000.0).round() / 1000.0;
        let end = (candidate.end * 1000.0).round() / 1000.0;
        let rate = output_rate as f64;
        let span = sample_window(start, end, output_rate);
        let duration = span.len() as f64 / rate;
        if end > total || duration > max_len || duration < min_len || end > start + max_len {
            continue;
        }
        let source = sample_window(start, end, sr);
        let source_rate = sr as f64;
        let Some(original) = words_on_grid(words, total, source.start as f64 / source_rate,
            source.end as f64 / source_rate, 0.0) else { continue };
        let Some(inside) = words_on_grid(words, total, span.start as f64 / rate,
            span.end as f64 / rate, 0.0) else { continue };
        // Equal text does not identify an occurrence when a syllable repeats.
        if original != intended || inside != intended || join_reference_words(inside.iter().map(|w| w.word.as_str())) != candidate.text {
            continue;
        }
        if !usable_audio(&samples[source]) {
            continue;
        }
        candidate.start = start;
        candidate.end = end;
        candidate.duration = duration;
        candidate.selection = Some((sr, intended.into_iter().cloned().collect()));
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

fn reference_limit(p: &VoicePaths) -> f64 {
    let config = crate::engines::models::load_selection(&p.models_root);
    config.get("higgs_ref_secs").and_then(Value::as_str).and_then(|v| v.parse::<f64>().ok())
        .filter(|v| v.is_finite() && *v > 0.0).unwrap_or(12.0)
}

fn decode_error(error: &str) -> bool {
    error.contains("Invalid data found when processing input")
        || error.contains("does not contain any stream")
        || error.contains("Error while decoding stream")
}

fn prepare(
    p: &VoicePaths, name: &str, source: &str, expected: Option<&str>, convert: Convert,
) -> Result<Preparation, String> {
    let dir = &p.voices_dir;
    if source == "original" && expected.is_none() && lib::original_path(dir, name).is_none() {
        return Ok(Preparation::Missing);
    }
    let versions = Versions::capture(dir, name, source)
        .map_err(|error| if expected.is_some() { lib::CHANGED.to_owned() } else { error })?;
    let revision = versions.revision(name, source)?;
    if expected.is_some_and(|value| value != revision) {
        return Err(lib::CHANGED.into());
    }
    let bundle = versions.bundle_revision(name, source)?;
    let Some(reference) = Reference::capture(dir, name, source == "original", Some(&bundle))? else {
        return Ok(Preparation::Missing);
    };
    let max_len = reference_limit(p);
    let work = tempfile::tempdir_in(dir.join(lib::WORK)).map_err(|e| e.to_string())?;
    let wav = work.path().join("ref-16k.wav");
    let output_rate = match convert(&reference.audio, &wav) {
        Ok(rate) => rate,
        // media returns localized strings with FFmpeg's original stderr tail.
        Err(error) if decode_error(&error) => {
            let _guard = read_lock(dir, name)?;
            reference.verify(dir, name)?;
            versions.verify(dir, name, source == "original")?;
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
    let _guard = read_lock(dir, name)?;
    versions.verify(dir, name, source == "original")?;
    Ok(Preparation::Ready(Selection {
        reference, revision, target_revision: versions.current, duration, max_len, output_rate: output_rate.min(48_000), candidates,
    }))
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
            "name": name, "source": actual, "revision": selection.revision,
            "target_revision": selection.target_revision,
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

// Match transaction::check_slots for read-only callers that cannot take a
// full Snapshot. A missing timings file is different from an unusable one.
pub(super) fn reference_words(dir: &Path, name: &str) -> Result<Option<Vec<Word>>, String> {
    for ext in lib::AUDIO_EXTS.into_iter().chain(["words"]) {
        if lib::audio_path(dir, &format!("{name}.{ext}")).is_some()
            || lib::audio_path(dir, &format!("{name}.{}", ext.to_ascii_uppercase())).is_some()
        {
            return Err(lib::CHANGED.into());
        }
    }
    if shares_parent_slot(dir, name) {
        return Err(lib::CHANGED.into());
    }
    match std::fs::symlink_metadata(dir.join(format!("{name}.words.json"))) {
        Ok(meta) if meta.is_file() => lib::read_words(dir, name).map(Some).ok_or_else(|| lib::CHANGED.to_owned()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        _ => Err(lib::CHANGED.into()),
    }
}

fn shares_parent_slot(dir: &Path, name: &str) -> bool {
    name.rsplit_once('.').is_some_and(|(base, ext)| {
        (ext.eq_ignore_ascii_case("words") || lib::AUDIO_EXTS.iter().any(|e| ext.eq_ignore_ascii_case(e)))
            && lib::audio_path(dir, base).is_some()
    })
}

fn source_revision(dir: &Path, name: &str) -> Result<String, String> {
    super::namespace::access(dir, name)?;
    reference_words(dir, name)?;
    let revision = lib::voice_revision(dir, name)?;
    lib::read_card(dir, name)?;
    Ok(revision)
}

pub(super) struct Versions {
    current: String,
    parent: Option<(String, String)>,
    original: Option<String>,
}

impl Versions {
    pub(super) fn capture(dir: &Path, name: &str, source: &str) -> Result<Self, String> {
        let _guard = read_lock(dir, name)?;
        Self::capture_locked(dir, name, source)
    }

    fn capture_locked(dir: &Path, name: &str, source: &str) -> Result<Self, String> {
        let voice = super::snapshot::capture_in(dir, name, "current")?;
        let current = voice.revision.clone();
        let parent = voice.parent.as_ref().map(|p| (p.name.clone(), p.revision.clone()));
        let original = if source != "current" && lib::original_path(dir, name).is_some() {
            let inspect = || {
                super::snapshot::check_folders(dir, true)?;
                super::namespace::snapshot_names(dir, name, &voice.card.variant_of, true)?;
                source_revision(&dir.join(".originals"), name)
            };
            match inspect() {
                Ok(revision) => Some(revision),
                Err(error) if source == "auto" => {
                    tracing::warn!("unavailable original for {name}: {error}");
                    None
                }
                Err(error) => return Err(error),
            }
        } else {
            None
        };
        if source == "original" && original.is_none() {
            return Err(t!("voice-ref-invalid"));
        }
        Ok(Self { current, parent, original })
    }

    pub(super) fn revision(&self, name: &str, source: &str) -> Result<String, String> {
        let bundle = self.bundle_revision(name, source)?;
        let Some((parent, revision)) = &self.parent else { return Ok(bundle) };
        let mut digest = blake3::Hasher::new();
        digest.update(bundle.as_bytes());
        digest.update(parent.as_bytes());
        digest.update(revision.as_bytes());
        Ok(digest.finalize().to_hex().to_string())
    }

    fn bundle_revision(&self, name: &str, source: &str) -> Result<String, String> {
        let mut digest = blake3::Hasher::new();
        digest.update(b"voice-reference\0");
        digest.update(name.as_bytes());
        digest.update(b"\0");
        digest.update(source.as_bytes());
        digest.update(self.current.as_bytes());
        if source == "original" {
            digest.update(self.original.as_ref().ok_or(lib::CHANGED)?.as_bytes());
        }
        Ok(digest.finalize().to_hex().to_string())
    }

    fn verify(&self, dir: &Path, name: &str, original: bool) -> Result<(), String> {
        let source = if original { "original" } else { "current" };
        let live = Self::capture_locked(dir, name, source).map_err(|_| lib::CHANGED)?;
        if live.revision(name, source)? != self.revision(name, source)? {
            return Err(lib::CHANGED.into());
        }
        Ok(())
    }

    fn freeze_original(&self, dir: &Path, name: &str, to: &Path) -> Result<FrozenOriginal, String> {
        let expected = self.original.as_ref().ok_or(lib::CHANGED)?;
        let voice = super::snapshot::capture_in(dir, name, "original")?;
        if voice.revision != *expected {
            return Err(lib::CHANGED.into());
        }
        let (audio, input) = voice.copy_audio_into(to)?;
        if !super::snapshot::same_snapshot_in(dir, &voice)? {
            return Err(lib::CHANGED.into());
        }
        input.verify(&audio)?;
        Ok(FrozenOriginal {
            audio, input, revision: voice.audio_revision.clone(),
            words: voice.words.clone(), cleaned: voice.card.cleaned,
        })
    }
}

struct FrozenOriginal {
    audio: PathBuf,
    input: super::RenderInput,
    revision: String,
    words: Option<Vec<Word>>,
    cleaned: bool,
}

impl FrozenOriginal {
    fn verify(&self) -> Result<(), String> {
        if lib::audio_revision(&self.audio)? != self.revision {
            return Err(lib::CHANGED.into());
        }
        self.input.verify(&self.audio)
    }
}

pub(crate) struct SelectionPlan {
    versions: Versions,
    source: &'static str,
    revision: String,
    audio_revision: String,
    duration: f64,
    output_rate: u32,
    candidates: Vec<Candidate>,
    words: Vec<Word>,
}

pub(super) fn analyze(
    p: &VoicePaths, name: &str, source: &str, versions: Versions, request: Option<Option<&str>>,
    convert: Convert, recognize: ReferenceAsr,
) -> Result<(Value, SelectionPlan), String> {
    let dir = &p.voices_dir;
    crate::jobs::check_cancelled()?;
    let (language, mut saved_original, untimed_current) = {
        let _guard = read_lock(dir, name)?;
        versions.verify(dir, name, source == "original")?;
        let language = crate::app::recognition::reference_language(&lib::read_card(dir, name)?.lang);
        let saved_original = source == "auto" && versions.original.is_some() && request.is_none()
            && lib::read_words(&dir.join(".originals"), name).is_some_and(|words| !words.is_empty());
        let untimed_current = saved_original && !lib::read_words(dir, name).is_some_and(|words| !words.is_empty());
        (language, saved_original, untimed_current)
    };
    let mut recognizer = request.flatten().map(str::to_owned);
    let max_len = reference_limit(p);
    let mut can_use_original = source == "auto" && versions.original.is_some();
    // Reuse the original's timings before running ASR on an untimed current recording,
    // but only if those timings actually yield a usable window.
    let mut actual = if source == "original" || untimed_current { "original" } else { "current" };
    loop {
        crate::jobs::check_cancelled()?;
        let original = actual == "original";
        let probe_original = original && saved_original;
        let may_switch = can_use_original && !original;
        let snapshot;
        let original_stage;
        let reader = read_lock(dir, name)?;
        let frozen_original = if original {
            original_stage = tempfile::tempdir_in(dir.join(lib::WORK)).map_err(|e| e.to_string())?;
            let frozen = original_stage.path().join("original");
            std::fs::create_dir(&frozen).map_err(|e| e.to_string())?;
            Some(versions.freeze_original(dir, name, &frozen)?)
        } else {
            None
        };
        let audio = if let Some(frozen) = &frozen_original {
            frozen.audio.clone()
        } else {
            snapshot = lib::Snapshot::capture(dir, name, Some(&versions.current))?;
            snapshot.audio.clone()
        };
        drop(reader);
        let audio_revision = lib::audio_revision(&audio)?;
        // Windows needs write sharing on the decoder's output directory for
        // atomic rename. It must not be an ancestor of the pinned recording.
        let work = tempfile::tempdir_in(dir.join(lib::WORK)).map_err(|e| e.to_string())?;
        let wav = work.path().join("ref-16k.wav");
        let output_rate = match convert(&audio, &wav) {
            Ok(rate) => rate,
            Err(error) if (probe_original || may_switch) && decode_error(&error) => {
                actual = if probe_original { "current" } else { "original" };
                saved_original = false;
                can_use_original = false;
                continue;
            }
            Err(error) => return Err(error),
        };
        let (samples, sr) = wavio::read_mono_f32(&wav)?;
        if sr != 16_000 || output_rate == 0 || samples.iter().any(|x| !x.is_finite()) {
            return Err(t!("voice-ref-invalid"));
        }
        let duration = samples.len() as f64 / sr as f64;
        let stored = match &frozen_original {
            Some(frozen) => frozen.words.clone(),
            None => super::snapshot::words(audio.parent().expect("frozen reference"), name)?,
        }.filter(|words| whole_words_in(words, duration, 0.0, duration).is_some());
        if !original && saved_original {
            if stored.is_none() {
                actual = "original";
                continue;
            }
            saved_original = false;
        }
        if probe_original && stored.is_none() {
            // The original could still be recognised if the current recording is unusable.
            saved_original = false;
            actual = "current";
            continue;
        }
        let (words, receipt) = match (request, stored) {
            (None, Some(words)) => (words, None),
            _ => {
                if may_switch && !possible_window(&samples, output_rate.min(48_000), max_len) {
                    actual = "original";
                    continue;
                }
                {
                    let _guard = read_lock(dir, name)?;
                    versions.verify(dir, name, original)?;
                }
                crate::jobs::check_cancelled()?;
                let (heard, receipt) = recognize(&p.repo_root, &p.models_root, &audio, &language, name, recognizer.as_deref())?;
                if heard.words.is_empty() && !may_switch {
                    return Err(t!("voice-no-words", name = name.to_string()));
                }
                (heard.words, Some(receipt))
            }
        };
        crate::jobs::check_cancelled()?;
        let candidates = windows(&words, &samples, sr, output_rate, max_len);
        if candidates.is_empty() && probe_original {
            saved_original = false;
            can_use_original = false;
            actual = "current";
            continue;
        }
        if candidates.is_empty() && may_switch {
            // Switch recordings, never recognizers, even when the first call used Auto.
            if let Some(actual) = &receipt {
                let id = actual["id"].as_str().ok_or_else(|| t!("voice-reference-asr-invalid"))?;
                recognizer = Some(id.to_owned());
            }
            actual = "original";
            continue;
        }
        let _guard = read_lock(dir, name)?;
        versions.verify(dir, name, original)?;
        if let Some(frozen) = frozen_original {
            frozen.verify()?;
        }
        crate::jobs::check_cancelled()?;
        let revision = versions.revision(name, actual)?;
        let mut result = json!({"name":name,"source":actual,"revision":revision,"audio_revision":audio_revision,
            "target_revision":versions.current,
            "duration":duration,"max_len":max_len,"candidates":candidates});
        if let Some(receipt) = receipt {
            result["asr"] = receipt;
        }
        return Ok((result, SelectionPlan {
            versions, source: actual, revision, audio_revision, duration, output_rate: output_rate.min(48_000), candidates, words,
        }));
    }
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
    let reference = selection.reference;
    let cleaned = lib::read_card(reference.audio.parent().expect("frozen reference"), name)?.cleaned;
    save_candidate(&p.voices_dir, name, choice, candidate, |dst| {
        let (words, duration) = render_candidate(&reference.audio, dst, &reference.words, candidate,
            selection.duration, selection.output_rate, selection.max_len, cut)?;
        drop(reference);
        Ok((words, duration, cleaned))
    })
}

impl SelectionPlan {
    pub(super) fn apply(
        &self, p: &VoicePaths, name: &str, choice: Choice<'_>, index: usize,
        cut: impl FnOnce(&Path, &Path, f64, f64) -> Result<(), String>,
    ) -> Result<Value, String> {
        let candidate = self.candidates.get(index).ok_or(lib::CHANGED)?;
        if choice.source != self.source || choice.expected != self.revision
            || choice.start != candidate.start || choice.end != candidate.end {
            return Err(lib::CHANGED.into());
        }
        let dir = &p.voices_dir;
        let max_len = reference_limit(p);
        if candidate.duration > max_len || candidate.end > candidate.start + max_len {
            return Err(t!("voice-ref-invalid"));
        }
        save_candidate(dir, name, choice, candidate, |dst| {
            let reader = read_lock(dir, name)?;
            let original_stage;
            let current_snapshot;
            let frozen_original = if self.source == "original" {
                self.versions.verify(dir, name, true)?;
                original_stage = tempfile::tempdir_in(dir.join(lib::WORK)).map_err(|e| e.to_string())?;
                Some(self.versions.freeze_original(dir, name, original_stage.path())?)
            } else {
                None
            };
            let (audio, cleaned) = if let Some(original) = &frozen_original {
                (original.audio.clone(), original.cleaned)
            } else {
                current_snapshot = lib::Snapshot::capture(dir, name, Some(&self.versions.current))?;
                (current_snapshot.audio.clone(), current_snapshot.card.cleaned)
            };
            drop(reader);
            if lib::audio_revision(&audio)? != self.audio_revision {
                return Err(lib::CHANGED.into());
            }
            let (words, duration) = render_candidate(&audio, dst, &self.words, candidate, self.duration, self.output_rate, max_len, cut)?;
            if let Some(frozen) = frozen_original {
                frozen.verify()?;
            }
            Ok((words, duration, cleaned))
        })
    }
}

const CLIP_FILES: &[&str] = &["json", "words.json", "txt", "wav"];

fn stage_clip(
    stage: &Path, name: &str, card: &mut lib::VoiceCard, candidate: &Candidate, words: &[Word], duration: f64,
) -> Result<(), String> {
    card.duration_s = Some(duration);
    card.lufs = None;
    card.transcript_auto = true;
    lib::write_card(stage, name, card)?;
    lib::write_transcript(stage, name, &candidate.text)?;
    lib::write_words(stage, name, words)
}

fn check_empty_slot(dir: &Path, name: &str) -> Result<(), String> {
    super::namespace::vacant(dir, name)?;
    if shares_parent_slot(dir, name) {
        return Err(lib::CHANGED.into());
    }
    Ok(())
}

fn staged_files(stage: &Path, dir: &Path, name: &str, extensions: &[&str]) -> Vec<(PathBuf, PathBuf)> {
    extensions.iter().map(|ext| {
        let file = format!("{name}.{ext}");
        (stage.join(&file), dir.join(file))
    }).collect()
}

fn bundle_names(audio: &Path) -> Result<Vec<std::ffi::OsString>, String> {
    let stage = audio.parent().expect("frozen reference");
    let mut names = std::fs::read_dir(stage).map_err(|e| e.to_string())?
        .map(|entry| entry.map(|e| e.file_name()).map_err(|e| e.to_string())).collect::<Result<Vec<_>, _>>()?;
    // Brief listings see a voice as soon as its audio exists, including during rollback.
    let first = names.iter().position(|file| file.as_os_str() == audio.file_name().expect("voice audio"))
        .ok_or(lib::CHANGED)?;
    names.swap(0, first);
    Ok(names)
}

pub(super) enum Publication {
    Trim,
    Transcript { timed: bool },
}

// As in library transactions, wait for dependency scans before taking any
// per-voice locks. The caller revalidates the source after this wait.
pub(super) fn reference_edit_access(dir: &Path) -> Result<std::fs::File, String> {
    let path = dir.join(lib::WORK).join(format!("{}.lock", lib::BUNDLE_MOVES));
    let guard = std::fs::File::options().read(true).write(true).create(true).truncate(false)
        .open(&path).map_err(|e| format!("{}: {e}", path.display()))?;
    guard.lock_shared().map_err(|e| e.to_string())?;
    Ok(guard)
}

// Caller holds the live voice lock. Snapshot checks ownership of all sidecars
// and enumerates the exact pack entries, including alternate transcript names.
pub(super) fn publish_staged(
    dir: &Path, stage: &Path, name: &str, expected: &str, change: Publication,
    check: impl Fn() -> Result<(), String>,
) -> Result<Value, String> {
    use std::fs;
    let _writers = super::namespace::writers(dir, [name])?;
    super::namespace::ownership(dir, name)?;
    let live = lib::Snapshot::capture(dir, name, Some(expected))?;
    let mut previous = bundle_names(&live.audio)?;
    let extensions: &[&str] = match change {
        Publication::Trim => CLIP_FILES,
        Publication::Transcript { timed } => {
            previous.remove(0);
            if timed { &["json", "words.json", "txt"] } else { &["json", "txt"] }
        }
    };
    drop(live);
    let backup = tempfile::tempdir_in(dir.join(lib::WORK)).map_err(|e| e.to_string())?;
    let originals = dir.join(".originals");
    let destination = if matches!(change, Publication::Transcript { .. }) {
        backup.path()
    } else if lib::original_path(dir, name).is_some() {
        // Never discard the current recording if restore cannot copy its backup.
        source_revision(&originals, name)?;
        backup.path()
    } else {
        fs::create_dir_all(&originals).map_err(|e| e.to_string())?;
        check_empty_slot(&originals, name)?;
        &originals
    };
    let old = previous.iter().map(|file| (dir.join(file), destination.join(file)));
    let moves = old.chain(staged_files(stage, dir, name, extensions)).collect();
    publish_moves(dir, name, moves, backup, check)
}

// Both source and destination locks stay held through versioning and rollback.
fn publish_moves(
    dir: &Path, name: &str, moves: Vec<(PathBuf, PathBuf)>, backup: tempfile::TempDir,
    check: impl Fn() -> Result<(), String>,
) -> Result<Value, String> {
    use std::fs;
    let mut undo = Vec::new();
    let result = (|| {
        check()?;
        for (from, to) in moves {
            if to.try_exists().map_err(|e| e.to_string())? {
                return Err(lib::CHANGED.to_string());
            }
            fs::rename(&from, &to).map_err(|e| e.to_string())?;
            undo.push((to, from));
        }
        let saved = lib::versioned(dir, name)?;
        check()?;
        Ok(saved)
    })();
    result.map_err(|mut error| {
        let mut failed = false;
        for (from, to) in undo.into_iter().rev() {
            if let Err(e) = fs::rename(&from, &to) {
                failed = true;
                error.push_str(&format!("; rollback {} -> {}: {e}", from.display(), to.display()));
            }
        }
        if failed {
            error.push_str(&format!("; recovery: {}", backup.keep().display()));
        }
        error
    })
}

fn save_candidate(
    dir: &Path, name: &str, choice: Choice<'_>, candidate: &Candidate,
    render: impl FnOnce(&Path) -> Result<(Vec<Word>, f64, bool), String>,
) -> Result<Value, String> {
    let target = choice.keep_as.unwrap_or(name);
    super::namespace::access(dir, target)?;
    if lib::check_name(target)? != target || (choice.keep_as.is_some()
        && (name.to_lowercase() == target.to_lowercase() || lib::audio_path(dir, target).is_some()))
    {
        return Err(t!("voice-ref-invalid"));
    }
    let work = tempfile::tempdir_in(dir.join(lib::WORK)).map_err(|e| e.to_string())?;
    let stage = work.path();
    let (words, duration, cleaned) = render(&stage.join(format!("{target}.wav")))?;

    // A sibling recording can claim a sidecar without changing either digest.
    // Revalidate ownership and revisions under the same locks as publication.
    let _writers = choice.keep_as.map(|target| super::namespace::writers(dir, [name, target])).transpose()?;
    let _namespace = choice.keep_as.map(|_| lib::namespace_access(dir)).transpose()?;
    let _moves = reference_edit_access(dir)?;
    let _source = lib::lock(dir, name)?;
    let _target = choice.keep_as.map(|target| lib::lock(dir, target)).transpose()?;
    let _visible = lib::published(dir, target)?;
    let versions = Versions::capture_locked(dir, name, choice.source).map_err(|_| lib::CHANGED)?;
    let _parent = versions.parent.as_ref().map(|(parent, _)| read_lock(dir, parent)).transpose()?;
    if _parent.is_some() {
        versions.verify(dir, name, choice.source == "original")?;
    }
    if versions.revision(name, choice.source)? != choice.expected {
        return Err(lib::CHANGED.into());
    }
    let mut card = lib::VoiceCard { cleaned, ..lib::read_card(dir, name)? };
    if choice.keep_as.is_some() {
        if !card.variant_of.is_empty() {
            return Err(t!("voice-ref-invalid"));
        }
        card.variant_of = name.to_owned();
        card.variant = target.chars().take(32).collect();
        card.source = "file".into();
        card.source_revision = None;
        lib::check_variant(dir, target, &card)?;
        super::namespace::ownership(dir, name)?;
        check_empty_slot(dir, target)?;
    }
    stage_clip(stage, target, &mut card, candidate, &words, duration)?;
    if choice.keep_as.is_some() {
        let moves = staged_files(stage, dir, target, CLIP_FILES);
        publish_moves(dir, target, moves, work, crate::jobs::check_cancelled)
    } else {
        publish_staged(dir, stage, name, &versions.current, Publication::Trim, crate::jobs::check_cancelled)
    }
}

pub(super) fn render_candidate(
    audio: &Path, dst: &Path, words: &[Word], candidate: &Candidate, total: f64, output_rate: u32, max_len: f64,
    cut: impl FnOnce(&Path, &Path, f64, f64) -> Result<(), String>,
) -> Result<(Vec<Word>, f64), String> {
    let invalid = || t!("voice-ref-invalid");
    let (start, end) = (candidate.start, candidate.end);
    let (source_rate, expected) = candidate.selection.as_ref().ok_or_else(invalid)?;
    if !max_len.is_finite() || !candidate.duration.is_finite() || !start.is_finite() || !end.is_finite()
        || start < 0.0 || start >= end || end > total || candidate.duration > max_len || end > start + max_len
        || *source_rate == 0 || output_rate == 0
    {
        return Err(invalid());
    }
    let cjk = cjk_timed_reference(words);
    let eof = cjk && end == total && (end * 1000.0).round() / 1000.0 != end;
    let seek_end = if eof { (end * 1000.0).ceil() / 1000.0 } else { end };
    let mut source = sample_window(start, seek_end, *source_rate);
    if eof {
        source.end = (total * *source_rate as f64).round() as usize;
    }
    let hz = *source_rate as f64;
    let original = words_on_grid(words, total, source.start as f64 / hz, source.end as f64 / hz,
        if cjk { 1.0 / hz } else { 0.0 }).ok_or_else(invalid)?;
    if !original.iter().copied().eq(expected.iter()) {
        return Err(invalid());
    }
    cut(audio, dst, start, seek_end)?;
    let (samples, sr) = wavio::read_mono_f32(dst)?;
    if sr != output_rate || samples.iter().any(|x| !x.is_finite()) || !usable_audio(&samples) {
        return Err(invalid());
    }
    let mut span = sample_window(start, seek_end, sr);
    if eof {
        span.end = (total * sr as f64).round() as usize;
    }
    let duration = samples.len() as f64 / sr as f64;
    let tolerance = usize::from(cjk && *source_rate > sr);
    if samples.len().abs_diff(span.len()) > tolerance || duration > max_len {
        return Err(invalid());
    }
    let offset = span.start as f64 / sr as f64;
    let actual_end = (span.start + samples.len()) as f64 / sr as f64;
    let inside = words_on_grid(words, total, offset, actual_end, if cjk { 1.0 / sr as f64 } else { 0.0 })
        .ok_or_else(invalid)?;
    if !inside.iter().copied().eq(expected.iter())
        || join_reference_words(inside.iter().map(|w| w.word.as_str())) != candidate.text
    {
        return Err(invalid());
    }
    let shifted = inside.into_iter().map(|w| Word {
        word: w.word.clone(), start: (w.start - offset).max(0.0), end: (w.end - offset).min(duration),
    }).collect();
    Ok((shifted, duration))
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
    fn queued_analysis_shares_listing_access_but_publication_requires_exclusive_access() {
        let (tmp, p) = fixture();
        let dir = tmp.path();
        clean(dir);
        let reader = read_lock(dir, "A").unwrap();
        for source in ["current", "original", "auto"] {
            for request in [None, Some(Some("nemotron"))] {
                let pinned = Versions::capture(dir, "A", source).unwrap();
                let (value, plan) = analyze(&p, "A", source, pinned, request, convert_wav, |repo, _, _, _, _, id| {
                    assert_eq!(id, Some("nemotron"));
                    let listing = crate::voices::api::listing(repo);
                    assert_eq!(listing["voices"][0]["name"], "A");
                    assert_eq!(listing["broken"], json!([]));
                    Ok((crate::app::recognition::Heard { text: "Read.".into(), words: vec![word("Read.", 0.5, 2.5)] },
                        json!({"id":"nemotron","label":"Nemotron","language":"ru"})))
                }).unwrap();
                assert_eq!(value.get("asr").is_some(), request.is_some());
                assert_eq!(plan.apply(&p, "A", choice(&value, None), 0, cut_wav).unwrap_err(), lib::CHANGED);
            }
        }
        drop(reader);
        let pinned = Versions::capture(dir, "A", "current").unwrap();
        let _writer = lib::lock(dir, "A").unwrap();
        assert!(matches!(Versions::capture(dir, "A", "current"), Err(e) if e == lib::CHANGED));
        assert!(matches!(analyze(&p, "A", "current", pinned, None, convert_wav, |_,_,_,_,_,_| unreachable!()),
            Err(e) if e == lib::CHANGED));
    }

    #[test]
    fn auto_recognition_keeps_a_clean_current_window_after_a_clipped_intro() {
        let (tmp, p) = fixture();
        let dir = tmp.path();
        clean(dir);
        let mut samples = vec![0.3; 48_000];
        samples[..1600].fill(1.0);
        wavio::write_mono_f32(&dir.join("A.wav"), &samples, 16_000).unwrap();
        let pinned = Versions::capture(dir, "A", "auto").unwrap();
        let (value, _) = analyze(&p, "A", "auto", pinned, Some(Some("nemotron")), convert_wav, |_, _, _, _, _, id| {
            assert_eq!(id, Some("nemotron"));
            Ok((crate::app::recognition::Heard { text: "Clean.".into(), words: vec![word("Clean.", 0.5, 2.5)] },
                json!({"id":"nemotron","language":"ru","label":"Nemotron"})))
        }).unwrap();
        assert_eq!(value["source"], "current");
        assert_eq!(value["candidates"][0]["text"], "Clean.");
        assert_eq!(value["asr"]["id"], "nemotron");
    }

    #[test]
    fn clipping_preflight_checks_the_whole_range_of_allowed_lengths() {
        let mut samples = vec![0.2; 32_000];
        // All 800 ms windows fail, but a longer window can dilute both bursts.
        samples[11_000..11_014].fill(1.0);
        samples[21_000..21_014].fill(1.0);
        assert!(possible_window(&samples, 16_000, 2.0));
        assert!(!possible_window(&vec![0.0; 32_000], 16_000, 2.0));
        assert!(!possible_window(&vec![1.0; 32_000], 16_000, 2.0));
        assert!(!possible_window(&samples[..12_799], 16_000, 2.0));
    }

    #[test]
    fn auto_skips_impossible_current_before_language_detection_but_keeps_the_request() {
        let (tmp, p) = fixture();
        let dir = tmp.path();
        clean(dir);
        wavio::write_mono_f32(&dir.join("A.wav"), &vec![1.0; 48_000], 16_000).unwrap();
        for requested in [None, Some("nemotron")] {
            let pinned = Versions::capture(dir, "A", "auto").unwrap();
            let (value, _) = analyze(&p, "A", "auto", pinned, Some(requested), convert_wav, |_, _, audio, lang, _, id| {
                assert!(lang.is_empty());
                if !audio.parent().unwrap().ends_with("original") {
                    return Err(t!("voice-reference-language-needed"));
                }
                Ok((crate::app::recognition::Heard { text: "Original.".into(), words: vec![word("Original.", 0.5, 2.5)] },
                    json!({"id":id.unwrap_or("crisperwhisper-turbo"),"language":"ru","label":"Actual"})))
            }).unwrap();
            assert_eq!(value["source"], "original");
            assert_eq!(value["asr"]["id"], requested.unwrap_or("crisperwhisper-turbo"));
            assert_eq!(value["candidates"][0]["text"], "Original.");
        }
        for source in ["current", "auto"] {
            let pinned = Versions::capture(dir, "A", source).unwrap();
            let failed = analyze(&p, "A", source, pinned, Some(Some("nemotron")), convert_wav, |_, _, audio, _, _, id| {
                assert_eq!(id, Some("nemotron"));
                Err(if audio.parent().unwrap().ends_with("original") { "original missing" } else { "current missing" }.into())
            });
            let expected = if source == "auto" { "original missing" } else { "current missing" };
            assert!(matches!(failed, Err(error) if error == expected));
        }
    }

    #[test]
    fn auto_uses_the_original_after_unusable_recognition_without_switching_models() {
        let (tmp, p) = fixture();
        let dir = tmp.path();
        clean(dir);
        // A clean passage exists but the recognizer times only the clipped part.
        let mut samples = vec![1.0; 48_000];
        samples[..16_000].fill(0.3);
        wavio::write_mono_f32(&dir.join("A.wav"), &samples, 16_000).unwrap();
        let before = lib::voice_revision(dir, "A").unwrap();
        let recognize: ReferenceAsr = |_, _, audio, _, _, id| {
            let original = audio.parent().unwrap().ends_with("original");
            if original {
                assert_eq!(id, Some("nemotron"));
            }
            let text = if original { "Original." } else { "Clipped." };
            Ok((crate::app::recognition::Heard { text: text.into(), words: vec![word(text, 0.5, 2.5)] },
                json!({"id":"nemotron","language":"ru","label":text})))
        };
        for source in ["auto", "current"] {
            for requested in [None, Some("nemotron")] {
                let pinned = Versions::capture(dir, "A", source).unwrap();
                let (value, _) = analyze(&p, "A", source, pinned, Some(requested), convert_wav, recognize).unwrap();
                if source == "auto" {
                    assert_eq!(value["source"], "original");
                    assert_eq!(value["candidates"][0]["text"], "Original.");
                    assert_eq!(value["asr"]["label"], "Original.");
                    assert_eq!(value["audio_revision"], lib::audio_revision(&dir.join(".originals/A.wav")).unwrap());
                } else {
                    assert_eq!(value["source"], "current");
                    assert_eq!(value["candidates"], json!([]));
                }
            }
        }
        let pinned = Versions::capture(dir, "A", "auto").unwrap();
        let failed = analyze(&p, "A", "auto", pinned, Some(Some("nemotron")), convert_wav, |_, _, audio, _, _, _| {
            assert!(!audio.parent().unwrap().ends_with("original"));
            Err("missing".into())
        });
        assert!(matches!(failed, Err(error) if error == "missing"));
        assert_eq!(lib::voice_revision(dir, "A").unwrap(), before);
    }

    #[test]
    fn auto_returns_to_untimed_current_if_saved_original_cannot_yield_windows() {
        for case in ["too long", "out of range", "decode", "malformed card"] {
            let (tmp, p) = fixture();
            let dir = tmp.path();
            clean(dir);
            fs::remove_file(dir.join("A.words.json")).unwrap();
            let originals = dir.join(".originals");
            match case {
                "malformed card" => {
                    fs::write(originals.join("A.json"), b"{").unwrap();
                    assert!(Versions::capture(dir, "A", "original").is_err());
                }
                "decode" => fs::write(originals.join("A.wav"), b"invalid audio").unwrap(),
                "too long" => lib::write_words(&originals, "A", &[word("Long.", 0.1, 2.9)]).unwrap(),
                _ => lib::write_words(&originals, "A", &[word("Bad.", 0.5, 8.0)]).unwrap(),
            }
            let pinned = Versions::capture(dir, "A", "auto").unwrap();
            let before = pinned.current.clone();
            let (value, _) = analyze(&p, "A", "auto", pinned, None, |audio, wav| {
                if fs::read(audio).unwrap() == b"invalid audio" {
                    return Err("Invalid data found when processing input".into());
                }
                convert_wav(audio, wav)
            }, |_, _, audio, _, _, requested| {
                assert!(!audio.parent().unwrap().ends_with("original"));
                assert!(requested.is_none());
                Ok((crate::app::recognition::Heard { text: "Current.".into(), words: vec![word("Current.", 0.5, 2.5)] },
                    json!({"id":"nemotron","language":"ru","label":"Nemotron"})))
            }).unwrap();
            assert_eq!(value["source"], "current", "{case}");
            assert_eq!(value["candidates"][0]["text"], "Current.");
            assert_eq!(value["asr"]["id"], "nemotron");
            assert_eq!(lib::voice_revision(dir, "A").unwrap(), before);
        }
    }

    #[test]
    fn auto_reuses_valid_original_times_when_current_times_do_not_fit() {
        let (tmp, p) = fixture();
        let dir = tmp.path();
        clean(dir);
        lib::write_words(dir, "A", &[word("Bad.", 0.5, 8.0)]).unwrap();
        let pinned = Versions::capture(dir, "A", "auto").unwrap();
        let (value, _) = analyze(&p, "A", "auto", pinned, None, convert_wav, |_,_,_,_,_,_| unreachable!()).unwrap();
        assert_eq!(value, selected(&p, "original"));
        assert!(value.get("asr").is_none());
    }

    #[test]
    fn invalid_saved_times_are_replaced_only_on_application() {
        for source in ["current", "original"] {
            let (tmp, p) = fixture();
            let dir = tmp.path();
            clean(dir);
            let originals = dir.join(".originals");
            let from = if source == "original" { originals.as_path() } else { dir };
            lib::write_words(from, "A", &[word("Bad.", 0.5, 8.0)]).unwrap();
            let pinned = Versions::capture(dir, "A", source).unwrap();
            let before = lib::voice_revision(from, "A").unwrap();
            let (value, plan) = analyze(&p, "A", source, pinned, None, convert_wav, |_, _, audio, _, _, requested| {
                assert!(requested.is_none());
                let text = if audio.parent().unwrap().ends_with("original") { "Original." } else { "Current." };
                Ok((crate::app::recognition::Heard { text: text.into(), words: vec![word(text, 0.5, 2.5)] },
                    json!({"id":"nemotron","language":"ru","label":"Nemotron"})))
            }).unwrap();
            assert_eq!(value["source"], source);
            assert_eq!(value["asr"]["id"], "nemotron");
            assert_eq!(lib::voice_revision(from, "A").unwrap(), before);
            let saved = plan.apply(&p, "A", choice(&value, None), 0, cut_wav).unwrap();
            assert_eq!(saved["transcript"], if source == "original" { "Original." } else { "Current." });
            assert_eq!(lib::read_words(dir, "A").unwrap()[0].end, 2.0);
        }
    }

    #[test]
    fn first_asr_trim_refuses_a_broken_or_incomplete_backup() {
        for malformed in [true, false] {
            let (tmp, p) = fixture();
            let dir = tmp.path();
            clean(dir);
            fs::remove_file(dir.join("A.words.json")).unwrap();
            let pinned = Versions::capture(dir, "A", "current").unwrap();
            let before = pinned.current.clone();
            let (value, plan) = analyze(&p, "A", "current", pinned, None, convert_wav, |_, _, _, _, _, _| {
                Ok((crate::app::recognition::Heard { text: "Fresh.".into(), words: vec![word("Fresh.", 0.5, 2.5)] },
                    json!({"id":"nemotron","language":"ru","label":"Nemotron"})))
            }).unwrap();
            let originals = dir.join(".originals");
            if malformed {
                fs::write(originals.join("A.words.json"), b"{").unwrap();
            } else {
                for ext in ["wav", "json", "words.json", "txt"] {
                    fs::remove_file(originals.join(format!("A.{ext}"))).unwrap();
                }
                fs::write(originals.join("A.lab"), b"").unwrap();
            }
            let backup = malformed.then(|| lib::voice_revision(&originals, "A").unwrap());
            assert!(plan.apply(&p, "A", choice(&value, None), 0, cut_wav).is_err());
            assert_eq!(lib::voice_revision(dir, "A").unwrap(), before);
            if let Some(revision) = backup {
                assert_eq!(lib::voice_revision(&originals, "A").unwrap(), revision);
            } else {
                assert!(originals.join("A.lab").is_file());
                assert!(!originals.join("A.wav").exists());
            }
        }
    }

    #[test]
    fn original_analysis_keeps_saved_words_across_atomic_decoder_output() {
        let (tmp, paths) = fixture();
        let dir = tmp.path();
        clean(dir);
        let pinned = Versions::capture(dir, "A", "original").unwrap();
        let expected = selected(&paths, "original");
        let (result, _) = analyze(&paths, "A", "original", pinned, None, |src, dst| {
            let staged = dst.with_extension("partial");
            let rate = convert_wav(src, &staged)?;
            fs::rename(staged, dst).map_err(|e| e.to_string())?;
            Ok(rate)
        }, |_, _, _, _, _, _| panic!("saved original words must be used")).unwrap();
        assert_eq!(result, expected);
    }

    #[test]
    fn original_sidecar_failures_never_turn_into_an_untimed_asr_request() {
        for extra in ["A.json", "A.words.json", "A.words.wav", "A.WAV.flac"] {
            let (tmp, p) = fixture();
            let dir = tmp.path();
            clean(dir);
            let queued = Versions::capture(dir, "A", "original").unwrap();
            let originals = dir.join(".originals");
            fs::write(originals.join(extra), b"{").unwrap();
            assert!(lib::Snapshot::capture(&originals, "A", None).is_err());
            assert!(Versions::capture(dir, "A", "original").is_err());
            let frozen = tempfile::tempdir().unwrap();
            assert!(queued.freeze_original(dir, "A", frozen.path()).is_err());
            let never: ReferenceAsr = |_,_,_,_,_,_| panic!("ASR ran on a broken source");
            assert!(matches!(analyze(&p, "A", "original", queued, Some(None), convert_wav, never),
                Err(error) if error == lib::CHANGED));
            let auto = Versions::capture(dir, "A", "auto").unwrap();
            assert!(auto.original.is_none());
            let (result, _) = analyze(&p, "A", "auto", auto, None, convert_wav, never).unwrap();
            assert_eq!(result, selected(&p, "current"));
        }
    }

    #[test]
    fn auto_does_not_require_an_unused_original_to_be_readable_or_unchanged() {
        let (tmp, p) = fixture();
        let dir = tmp.path();
        clean(dir);
        let expected = selected(&p, "current");
        let before = Versions::capture(dir, "A", "auto").unwrap();
        fs::write(dir.join(".originals/A.mp3"), b"conflicting audio").unwrap();
        assert!(Versions::capture(dir, "A", "original").is_err());
        let after = Versions::capture(dir, "A", "auto").unwrap();
        assert!(after.original.is_none());
        for pinned in [before, after] {
            let (result, plan) = analyze(&p, "A", "auto", pinned, None, convert_wav, |_,_,_,_,_,_| unreachable!()).unwrap();
            assert_eq!(result, expected);
            let live = lib::voice_revision(dir, "A").unwrap();
            assert!(plan.apply(&p, "A", choice(&result, None), 0, cut_wav).is_err());
            assert_eq!(lib::voice_revision(dir, "A").unwrap(), live);
            assert_eq!(fs::read(dir.join(".originals/A.mp3")).unwrap(), b"conflicting audio");
        }
        let variant = apply(&p, "A", choice(&expected, Some("B")), convert_wav, cut_wav).unwrap();
        assert_eq!(variant, lib::versioned(dir, "B").unwrap());
    }

    #[test]
    fn timed_trim_rechecks_restore_after_rendering() {
        let (tmp, p) = fixture();
        let dir = tmp.path();
        clean(dir);
        let current = selected(&p, "current");
        let live = lib::voice_revision(dir, "A").unwrap();
        let result = apply(&p, "A", choice(&current, None), convert_wav, |src, dst, start, end| {
            cut_wav(src, dst, start, end)?;
            fs::write(dir.join(".originals/A.mp3"), b"conflict").unwrap();
            Ok(())
        });
        assert!(result.is_err());
        assert_eq!(lib::voice_revision(dir, "A").unwrap(), live);
        assert!(dir.join(".originals/A.wav").is_file());
        assert!(dir.join(".originals/A.mp3").is_file());
    }

    #[test]
    fn queued_apply_checks_the_current_duration_limit_before_rendering() {
        let (tmp, p) = fixture();
        let dir = tmp.path();
        let pinned = Versions::capture(dir, "A", "current").unwrap();
        let (result, plan) = analyze(&p, "A", "current", pinned, None, convert_wav, |_,_,_,_,_,_| unreachable!()).unwrap();
        fs::write(dir.join("active.json"), r#"{"higgs_ref_secs":"1"}"#).unwrap();
        for target in [None, Some("B")] {
            let error = plan.apply(&p, "A", choice(&result, target), 0, |_, _, _, _| panic!("oversized cut")).unwrap_err();
            assert_eq!(error, t!("voice-ref-invalid"));
        }
        fs::write(dir.join("active.json"), r#"{"higgs_ref_secs":"3"}"#).unwrap();
        let saved = plan.apply(&p, "A", choice(&result, Some("B")), 0, cut_wav).unwrap();
        assert_eq!(saved["transcript"], result["candidates"][0]["text"]);
    }

    #[test]
    fn untimed_apply_renders_one_frozen_recording_and_only_publishes_the_clip() {
        fn copies(dir: &Path) -> usize {
            fs::read_dir(dir).unwrap().map(|entry| {
                let path = entry.unwrap().path();
                if path.is_dir() { copies(&path) } else { usize::from(path.ends_with("A.wav")) }
            }).sum()
        }
        for source in ["current", "original"] {
            let (tmp, p) = fixture();
            let dir = tmp.path();
            clean(dir);
            fs::remove_file(dir.join("A.words.json")).unwrap();
            fs::remove_file(dir.join(".originals/A.words.json")).unwrap();
            let pinned = Versions::capture(dir, "A", source).unwrap();
            let before = pinned.current.clone();
            let (result, plan) = analyze(&p, "A", source, pinned, None, convert_wav, |_, _, _, _, _, _| {
                Ok((crate::app::recognition::Heard { text: "Fresh.".into(), words: vec![word("Fresh.", 0.5, 2.5)] },
                    json!({"id":"nemotron","language":"ru","label":"Nemotron"})))
            }).unwrap();
            let failed = plan.apply(&p, "A", choice(&result, None), 0, |src, _, _, _| {
                assert!(src.starts_with(dir.join(lib::WORK)));
                assert_ne!(src, dir.join("A.wav"));
                assert_ne!(src, dir.join(".originals/A.wav"));
                assert_eq!(copies(dir), 3); // two live recordings and one snapshot
                Err("cut failed".into())
            });
            assert_eq!(failed.unwrap_err(), "cut failed");
            assert_eq!(copies(dir), 2);
            let target = lib::lock(dir, "B").unwrap();
            assert_eq!(plan.apply(&p, "A", choice(&result, Some("B")), 0, cut_wav).unwrap_err(), lib::CHANGED);
            assert!(lib::audio_path(dir, "B").is_none());
            drop(target);
            let variant = plan.apply(&p, "A", choice(&result, Some("B")), 0, cut_wav).unwrap();
            assert_eq!(variant, lib::versioned(dir, "B").unwrap());
            assert_eq!(variant["card"]["variant_of"], "A");
            assert_eq!(variant["card"]["cleaned"], source == "current");
            assert_eq!(variant["transcript"], "Fresh.");
            assert_eq!(lib::voice_revision(dir, "A").unwrap(), before);
            let saved = plan.apply(&p, "A", choice(&result, None), 0, cut_wav).unwrap();
            assert_eq!(saved["transcript"], "Fresh.");
            assert_eq!(lib::read_words(dir, "A").unwrap()[0].end, 2.0);
            assert!(lib::read_words(&dir.join(".originals"), "A").is_none());
            assert!(!dir.join(".originals/.work").exists());
        }
    }

    #[test]
    fn replacement_hides_audio_first_and_installs_it_last() {
        let (tmp, _) = fixture();
        let dir = tmp.path();
        let snapshot = lib::Snapshot::capture(dir, "A", None).unwrap();
        let names = bundle_names(&snapshot.audio).unwrap();
        assert_eq!(names.len(), 4);
        assert_eq!(names[0].as_os_str(), std::ffi::OsStr::new("A.wav"));
        let next = staged_files(dir, dir, "A", CLIP_FILES);
        assert_eq!(next.last().unwrap().1, dir.join("A.wav"));
    }

    #[test]
    fn original_results_identify_the_target_even_if_only_the_current_recording_changed() {
        let (tmp, p) = fixture();
        let dir = tmp.path();
        clean(dir);
        fs::remove_file(dir.join("A.words.json")).unwrap();
        let prior = selected(&p, "original");
        assert_eq!(prior["target_revision"], lib::voice_revision(dir, "A").unwrap());
        wavio::write_mono_f32(&dir.join("A.wav"), &vec![0.4; 48_000], 16_000).unwrap();
        let target = lib::voice_revision(dir, "A").unwrap();
        let saved = selected(&p, "original");
        assert_eq!(prior["audio_revision"], saved["audio_revision"]);
        assert_ne!(prior["revision"], saved["revision"]);
        assert_ne!(prior["target_revision"], target);
        assert_eq!(saved["target_revision"], target);
        for source in ["original", "auto"] {
            let versions = Versions::capture(dir, "A", source).unwrap();
            let (found, _) = analyze(&p, "A", source, versions, None, convert_wav, |_,_,_,_,_,_| unreachable!()).unwrap();
            assert_eq!(found, saved);
        }
        assert_eq!(apply(&p, "A", choice(&prior, None), convert_wav, cut_wav).unwrap_err(), lib::CHANGED);
        assert_eq!(lib::voice_revision(dir, "A").unwrap(), target);
    }

    #[test]
    fn variant_publication_rolls_back_if_versioning_fails() {
        let (tmp, _) = fixture();
        let dir = tmp.path();
        let _target = lib::lock(dir, "B").unwrap();
        let work = tempfile::tempdir_in(dir.join(lib::WORK)).unwrap();
        for ext in CLIP_FILES {
            fs::write(work.path().join(format!("B.{ext}")), b"invalid card").unwrap();
        }
        let moves = staged_files(work.path(), dir, "B", CLIP_FILES);
        assert!(publish_moves(dir, "B", moves, work, || Ok(())).is_err());
        assert!(CLIP_FILES.iter().all(|ext| !dir.join(format!("B.{ext}")).exists()));
    }

    #[test]
    fn queued_auto_uses_matching_saved_times_and_rechecks_the_original() {
        let (tmp, p) = fixture();
        let dir = tmp.path();
        clean(dir);
        fs::remove_file(dir.join("A.words.json")).unwrap();
        let never: ReferenceAsr = |_,_,_,_,_,_| unreachable!();
        let pinned = Versions::capture(dir,"A","auto").unwrap();
        let (value, plan) = analyze(&p,"A","auto",pinned,None,convert_wav,never).unwrap();
        assert_eq!(value, selected(&p,"original"));
        assert!(!dir.join(".originals/.work").exists());
        assert!(value.get("asr").is_none());
        let original = dir.join(".originals");
        let before = lib::voice_revision(dir,"A").unwrap();
        let queued = Versions::capture(dir,"A","original").unwrap();
        lib::write_words(&original,"A",&[word("changed",0.25,2.25)]).unwrap();
        assert!(matches!(analyze(&p,"A","original",queued,None,convert_wav,never), Err(e) if e == lib::CHANGED));
        assert_eq!(plan.apply(&p,"A",choice(&value,None),0,cut_wav).unwrap_err(),lib::CHANGED);
        assert_eq!(lib::voice_revision(dir,"A").unwrap(),before);
        let pinned = Versions::capture(dir,"A","original").unwrap();
        let (value, plan) = analyze(&p,"A","original",pinned,None,convert_wav,never).unwrap();
        let saved = plan.apply(&p,"A",choice(&value,None),0,cut_wav).unwrap();
        assert_eq!(saved["transcript"],"changed");
        assert!(!dir.join(".originals/.work").exists());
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
        assert!(!dir.join(".originals/.work").exists());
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
    fn unrepresentable_longest_phrase_keeps_the_earlier_boundary() {
        let samples = vec![0.2; 14 * 16_000];
        for start in [0.20001, 0.20068359375] {
            let words = [word("甲。", start, 9.0), word("乙。", 9.08, start + 12.0)];
            for found in [
                bounded_candidates(&words, &samples, 16_000, 4.8, 12.0, 5),
                windows(&words, &samples, 16_000, 16_000, 12.0),
            ] {
                assert_eq!(found.len(), 1);
                assert_eq!(found[0].text, "甲。");
                assert!(found[0].start <= start && (found[0].end - 9.04).abs() < TIME_EPS);
            }
        }
    }

    #[test]
    fn actual_pcm_keeps_eof_and_capped_rate_seams() {
        let tmp = tempfile::tempdir().unwrap();
        let audio = tmp.path().join("source.wav");
        let dst = tmp.path().join("cut.wav");
        for (sr, frames, words, expected) in [
            (16_000, 287_138, vec![
                word("今天早上,", 0.4, 5.04), word("天气很好,", 5.12, 8.72),
                word("我们去公园。", 8.8, 11.84), word("公园里有很多人。", 11.92, 17.946125),
            ], "公园里有很多人。"),
            (96_000, 14 * 96_000, vec![
                word("甲。", 0.2000625, 9.0), word("乙。", 9.0, 13.6),
            ], "甲。"),
        ] {
            let mut samples = vec![0.2; frames];
            if sr == 96_000 {
                samples[9 * 96_000..].fill(-0.4);
            }
            wavio::write_mono_f32(&audio, &samples, sr).unwrap();
            let rate = sr.min(48_000);
            let found = windows(&words, &samples, sr, rate, 12.0);
            let piece = found.iter().find(|c| c.text == expected).unwrap();
            let total = frames as f64 / sr as f64;
            let (kept, duration) = render_candidate(&audio, &dst, &words, piece, total, rate, 12.0, media::trim_ref).unwrap();
            assert_eq!(kept.len(), 1);
            assert_eq!(kept[0].word, expected);
            assert!(kept[0].end <= duration && duration <= 12.0);
            let (pcm, actual_rate) = wavio::read_mono_f32(&dst).unwrap();
            assert_eq!(actual_rate, rate);
            assert_eq!(pcm.len(), if sr == 16_000 { 287_138 - 190_080 } else { 427_200 });
            assert!(pcm.iter().all(|&x| x > -0.01));
        }
    }

    #[test]
    fn cjk_rounding_allows_only_one_terminal_sample_and_checks_the_source_grid() {
        let samples = vec![0.2; 3 * 16_000];
        for (delta, count) in [(1, 1), (2, 0)] {
            let boundary = 2.25 + delta as f64 / 16_000.0;
            let words = [word("甲。", 0.25, boundary), word("乙", boundary, 2.5)];
            let found = windows(&words, &samples, 16_000, 16_000, 2.1);
            assert_eq!(found.len(), count);
        }
        let words = [word("甲。", 0.210, 2.21099), word("乙", 2.21101, 2.330)];
        let samples = vec![0.2; 3 * 44_100];
        assert!(windows(&words, &samples, 44_100, 24_000, 2.107).is_empty());
    }

    #[test]
    fn rounded_seams_backtrack_before_ranking_on_both_pcm_grids() {
        for (sr, rate) in [(44_100, 24_000), (48_000, 16_000)] {
            let mut samples = vec![0.2; 14 * sr as usize];
            samples[10 * sr as usize..].fill(-0.4);
            let words = [
                word("甲。", 0.2, 6.0), word("乙。", 6.08, 10.000375),
                word("丙。", 10.000375, 13.5),
            ];
            let found = windows(&words, &samples, sr, rate, 12.0);
            let prefix = found.iter().find(|c| c.text == "甲。").unwrap();
            assert_eq!((prefix.start, prefix.end), (0.1, 6.04));
            assert!(found.iter().all(|c| c.duration <= 12.0 && !c.text.ends_with("乙。")));
            let tmp = tempfile::tempdir().unwrap();
            let audio = tmp.path().join("source.wav");
            let dst = tmp.path().join("cut.wav");
            wavio::write_mono_f32(&audio, &samples, sr).unwrap();
            let (kept, _) = render_candidate(&audio, &dst, &words, prefix, 14.0, rate, 12.0, |src, dst, start, end| {
                let (pcm, hz) = wavio::read_mono_f32(src)?;
                let slice = &pcm[sample_window(start, end, hz)];
                let output: Vec<_> = (0..sample_window(start, end, rate).len())
                    .map(|i| slice[i * hz as usize / rate as usize]).collect();
                wavio::write_mono_f32(dst, &output, rate)
            }).unwrap();
            assert_eq!(kept, [word("甲。", 0.1, 5.9)]);
            let mut changed = words.clone();
            changed[1].start = 6.039;
            assert!(render_candidate(&audio, &dst, &changed, prefix, 14.0, rate, 12.0,
                |_, _, _, _| panic!("changed seam")).is_err());
        }
    }

    #[test]
    fn resampled_cjk_cut_keeps_the_last_word_but_not_the_next_utterance() {
        let tmp = tempfile::tempdir().unwrap();
        let audio = tmp.path().join("source.wav");
        let dst = tmp.path().join("cut.wav");
        for (source_rate, rate) in [(44_100, 24_000), (48_000, 16_000)] {
            let words = [word("你", 0.25, 1.0), word("好。", 1.0, 2.25), word("又", 2.25, 2.5)];
            let mut samples = vec![0.2; 3 * source_rate as usize];
            samples[9 * source_rate as usize / 4..].fill(-0.4);
            wavio::write_mono_f32(&audio, &samples, source_rate).unwrap();
            let found = windows(&words, &samples, source_rate, rate, 2.0);
            assert_eq!(found.len(), 1);
            let candidate = &found[0];
            assert_eq!(candidate.text, "你好。");
            let render = |timings: &[Word], frames: usize, limit| {
                render_candidate(&audio, &dst, timings, candidate, 3.0, rate, limit, |src, dst, start, end| {
                    let (pcm, sr) = wavio::read_mono_f32(src)?;
                    let first = sample_window(start, end, sr).start;
                    let cut: Vec<_> = (0..frames).map(|i| pcm[first + i * sr as usize / rate as usize]).collect();
                    wavio::write_mono_f32(dst, &cut, rate)
                })
            };
            let frames = 2 * rate as usize;
            let (kept, duration) = render(&words, frames - 1, 2.0).unwrap();
            assert_eq!(duration, (frames - 1) as f64 / rate as f64);
            assert_eq!(kept, [word("你", 0.0, 0.75), word("好。", 0.75, duration)]);
            assert!(wavio::read_mono_f32(&dst).unwrap().0.iter().all(|&x| x == 0.2));
            assert!(render(&words, frames - 2, 2.0).is_err());
            assert!(render(&words, frames + 1, 2.1).is_err());
            assert!(render(&words, frames, 1.99999).is_err());
            let mut stale = words.clone();
            stale[1].end -= 0.01;
            assert!(render(&stale, frames, 2.0).is_err());
        }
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
    fn applying_a_variant_rejects_equal_length_parent_replacement_during_cut() {
        let (tmp, p) = fixture();
        let dir = tmp.path();
        let parent = dir.join("P.wav");
        fs::copy(dir.join("A.wav"), &parent).unwrap();
        lib::write_card(dir, "A", &lib::VoiceCard {
            variant_of: "P".into(), variant: "soft".into(), ..Default::default()
        }).unwrap();
        let before = lib::voice_revision(dir, "A").unwrap();
        let found = selected(&p, "current");
        let result = apply(&p, "A", choice(&found, None), convert_wav, |src, dst, start, end| {
            cut_wav(src, dst, start, end)?;
            wavio::write_mono_f32(&parent, &vec![0.4; 48_000], 16_000)?;
            assert_eq!(fs::metadata(src).unwrap().len(), fs::metadata(&parent).unwrap().len());
            Ok(())
        });
        assert_eq!(result.unwrap_err(), lib::CHANGED);
        assert_eq!(lib::voice_revision(dir, "A").unwrap(), before);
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
