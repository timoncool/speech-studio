use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::{Path, PathBuf},
};

use axum::{
    body::Body,
    extract::{Path as AxPath, State},
    http::{Request, StatusCode},
    response::{IntoResponse, Response},
    Json,
};
use serde::Deserialize;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

use crate::{
    app::{joined, refuse},
    engines::audio_jev,
    jobs, AppState,
};

use super::{
    api::paths,
    director_annotations as annotations,
    jobs::{self as speech_jobs, SpeechPaths, SR},
    project::{self, review_language as language, same_review_language, Block, SpeechProject, Take},
    review_montage::{self as montage, seconds, Clip, Montage},
    storage,
};

const QUESTION_VERSION: u32 = 1;
const SCHEMA: u32 = 1;
const DEFAULT_THRESHOLD: f64 = 20.0;
const MAX_PREVIEWS: usize = 16;

fn changed() -> String {
    t!("director-review-changed")
}

fn result<T: serde::Serialize>(status: StatusCode, outcome: Result<T, String>) -> Response {
    match outcome {
        Ok(value) => Json(value).into_response(),
        Err(error) if error == changed() || error.starts_with(crate::app::PROJECT_CHANGED) => {
            refuse(StatusCode::CONFLICT, "director_review_changed", error)
        }
        Err(error) => refuse(status, "director_review", error),
    }
}

fn cache(p: &SpeechPaths, pid: &str) -> PathBuf {
    p.workspace.join(pid).join("director-review")
}

pub(super) fn digest(value: &impl serde::Serialize) -> Result<String, String> {
    let mut value = serde_json::to_value(value).map_err(|e| e.to_string())?;
    value.sort_all_objects();
    Ok(
        Sha256::digest(serde_json::to_vec(&value).map_err(|e| e.to_string())?)
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect(),
    )
}

pub(super) fn fingerprint(
    p: &SpeechPaths,
    pid: &str,
    project: &SpeechProject,
    extra: &[&Take],
) -> Result<String, String> {
    sound_snapshot(p, pid, project, extra).map(|(fingerprint, _)| fingerprint)
}

fn sound_snapshot(
    p: &SpeechPaths,
    pid: &str,
    project: &SpeechProject,
    extra: &[&Take],
) -> Result<(String, BTreeMap<String, String>), String> {
    let active = project
        .blocks()
        .filter(|b| !b.hidden && !project::says_nothing_in(project, b))
        .filter_map(|b| b.takes.iter().find(|t| Some(t.n) == b.active));
    let mut files = BTreeMap::new();
    for take in active.chain(extra.iter().copied()) {
        if files.contains_key(&take.file) {
            continue;
        }
        jobs::check_cancelled()?;
        let path = montage::take_path(p, pid, take)?;
        let hash = match crate::setup::sha256_file(&path, &jobs::cancelled) {
            Ok(Some(hash)) => Some(hash),
            Ok(None) => return Err(jobs::CANCELLED.into()),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => None,
            Err(err) => return Err(format!("{}: {err}", path.display())),
        };
        files.insert(&take.file, hash);
    }
    let hashes = project
        .blocks()
        .filter_map(|b| {
            let take = b.takes.iter().find(|t| Some(t.n) == b.active)?;
            Some((b.id.clone(), files.get(&take.file)?.clone()?))
        })
        .collect();
    let mut settings = serde_json::to_value(project).map_err(|e| e.to_string())?;
    if let Some(settings) = settings.as_object_mut() {
        settings.remove("director_baselines");
        settings.remove("director_annotations");
    }
    Ok((digest(&(SCHEMA, settings, files))?, hashes))
}

fn put_cache(dir: &Path, name: &str, contents: &[u8]) -> Result<(), String> {
    use std::io::Write;
    fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    let mut file = tempfile::NamedTempFile::new_in(dir).map_err(|e| e.to_string())?;
    file.write_all(contents).map_err(|e| e.to_string())?;
    file.persist(dir.join(name)).map_err(|e| e.to_string())?;
    Ok(())
}

fn save_audio(dir: &Path, key: &str, samples: &[f32]) -> Result<(), String> {
    fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    let file = tempfile::NamedTempFile::new_in(dir)
        .map_err(|e| e.to_string())?
        .into_temp_path();
    crate::audio::wavio::write_mono_f32(&file, samples, SR)?;
    file.persist(dir.join(format!("{key}.wav")))
        .map_err(|e| e.to_string())?;
    Ok(())
}

fn audio_url(pid: &str, key: &str) -> String {
    format!("/projects/{pid}/director-review/audio/{key}")
}

pub(super) fn valid_words(clip: &Clip) -> Vec<(f64, f64)> {
    let duration = seconds(clip.end() - clip.start);
    let mut words: Vec<_> = clip
        .words
        .iter()
        .filter(|(word, a, z)| !word.trim().is_empty() && *a >= 0.0 && *z > *a && *z <= duration)
        .map(|(_, a, z)| (*a, *z))
        .collect();
    words.sort_by(|a, b| a.0.total_cmp(&b.0));
    words
}

pub(super) fn tempo(words: &[(f64, f64)], duration: f64) -> (Option<f64>, Option<f64>) {
    if words.is_empty() || duration <= 0.0 {
        return (None, None);
    }
    let mut end = words[0].1;
    let mut long_gaps = 0.0;
    for &(start, stop) in &words[1..] {
        let gap = start - end;
        if gap + 1e-9 >= 0.250 {
            long_gaps += gap;
        }
        end = end.max(stop);
    }
    let spoken = end - words[0].0 - long_gaps;
    let count = words.len() as f64;
    (
        Some(60.0 * count / duration),
        (spoken > 0.0).then(|| 60.0 * count / spoken),
    )
}

#[derive(Clone, Deserialize)]
pub(crate) struct Join {
    left: String,
    right: String,
}

#[derive(Deserialize, Default)]
pub(crate) struct Analyze {
    chapter: Option<String>,
    ids: Option<Vec<String>>,
    #[serde(default)]
    joins: Vec<Join>,
    #[serde(default)]
    jev: bool,
    tempo_threshold: Option<f64>,
}

fn section(project: &SpeechProject, request: &Analyze) -> Result<(), String> {
    if request.joins.len() > MAX_PREVIEWS
        || request
            .tempo_threshold
            .is_some_and(|n| !(0.0..=100.0).contains(&n))
        || request
            .chapter
            .as_ref()
            .is_some_and(|id| !project.chapters.iter().any(|chapter| &chapter.id == id))
        || request
            .ids
            .iter()
            .flatten()
            .any(|id| !project.blocks().any(|b| &b.id == id))
    {
        return Err(t!("director-review-request"));
    }
    Ok(())
}

fn from_scope(project: &SpeechProject, request: &Analyze, block: &Block, chapter: usize) -> bool {
    request
        .chapter
        .as_ref()
        .is_none_or(|id| project.chapters[chapter].id == *id)
        && request
            .ids
            .as_ref()
            .is_none_or(|ids| ids.contains(&block.id))
}

fn rows(project: &SpeechProject, plan: &Montage, request: &Analyze) -> Vec<Value> {
    let key = |clip: &Clip<'_>| {
        (
            clip.chapter,
            clip.block.speaker.clone(),
            language(project, clip.block).to_owned(),
        )
    };
    let samples: BTreeMap<_, _> = plan
        .clips
        .iter()
        .map(|clip| {
            let word_times = valid_words(clip);
            let duration = seconds(clip.end() - clip.start);
            let (pace, speech) = tempo(&word_times, duration);
            let warning = clip
                .take
                .qc
                .as_ref()
                .is_some_and(|qc| qc.text_checked && !qc.passed);
            (
                clip.block.id.as_str(),
                (clip, word_times.len(), duration, pace, speech, warning),
            )
        })
        .collect();
    let mut references = BTreeMap::<_, Vec<(&str, f64)>>::new();
    for (&id, &(clip, count, _, pace, _, warning)) in &samples {
        if count >= 5
            && !warning
            && language(project, clip.block) != "auto"
            && clip.block.approved_take == Some(clip.take.n)
            && clip.block.review == "approved"
        {
            if let Some(pace) = pace {
                references.entry(key(clip)).or_default().push((id, pace));
            }
        }
    }
    let mut ranks = BTreeMap::new();
    for group in references.values_mut() {
        group.sort_by(|a, b| a.1.total_cmp(&b.1));
        ranks.extend(group.iter().enumerate().map(|(rank, &(id, _))| (id, rank)));
    }
    let mut rows = Vec::new();
    for (chapter, c) in project.chapters.iter().enumerate() {
        for block in &c.blocks {
            if !from_scope(project, request, block, chapter) {
                continue;
            }
            let Some(&(clip, count, duration, pace, speech, warning)) =
                samples.get(block.id.as_str())
            else {
                let reason = if block.hidden || project::says_nothing_in(project, block) {
                    "skipped"
                } else {
                    "unvoiced"
                };
                rows.push(json!({"block":block.id, "chapter":c.id, "speaker":block.speaker, "source":reason,
                    "approved_take":block.approved_take,"approved_take_inferred":block.approved_take_inferred}));
                continue;
            };
            let baseline = references.get(&key(clip)).and_then(|group| {
                let omit = ranks.get(block.id.as_str()).copied();
                let count = group.len() - usize::from(omit.is_some());
                let at = |index: usize| {
                    group[index + usize::from(omit.is_some_and(|rank| index >= rank))].1
                };
                (count >= 3).then(|| (at((count - 1) / 2) + at(count / 2)) / 2.0)
            });
            let deviation = if count >= 5 {
                pace.zip(baseline)
                    .map(|(pace, base)| (pace / base - 1.0) * 100.0)
            } else {
                None
            };
            rows.push(json!({
                "block":block.id, "chapter":c.id, "speaker":block.speaker, "lang":language(project, block),
                "take":clip.take.n, "start":seconds(clip.start), "end":seconds(clip.end()), "duration":duration,
                "approved_take":block.approved_take,"approved_take_inferred":block.approved_take_inferred,
                "source":if count == 0 { "needs_asr" } else { "asr" }, "words":count,
                "block_wpm":pace, "speech_wpm":speech, "baseline_wpm":baseline, "deviation_pct":deviation,
                "tempo_warning":deviation.is_some_and(|pct| pct.abs() >= request.tempo_threshold.unwrap_or(DEFAULT_THRESHOLD)),
                "qc_warning":warning,
            }));
        }
    }
    rows
}

fn joins(project: &SpeechProject, plan: &Montage, request: &Analyze) -> Vec<(usize, Value)> {
    plan.clips.windows(2).enumerate().filter_map(|(i, pair)| {
        let (left, right) = (&pair[0], &pair[1]);
        if !from_scope(project, request, left.block, left.chapter) && !from_scope(project, request, right.block, right.chapter) { return None; }
        let offset = seconds(right.start) - seconds(left.end());
        let cue = project.settings.timeline && right.block.start.is_some();
        let pause = left.block.pause_ms;
        let between = left.sequence + 1 != right.sequence;
        let chapter = left.chapter != right.chapter;
        let interrupt = right.block.cut_previous || pause.is_some_and(|ms| ms < 0);
        let complex = plan.complex_at(plan.around(right.start));
        let kind = if chapter { "chapter" } else if interrupt { "interrupt" } else if offset < 0.0 { "overlap" } else { "pause" };
        let left_words = valid_words(left);
        let right_words = valid_words(right);
        let last_word = left_words.iter().map(|(_, stop)| *stop).max_by(f64::total_cmp);
        let first_word = right_words.first().map(|(start, _)| *start);
        let word_gap = last_word.zip(first_word).map(|(end, start)| seconds(right.start) + start - seconds(left.start) - end);
        let warning = !between && !chapter && !interrupt && !complex && !cue && pause.is_none() && (offset >= 0.800 - 1e-9 || offset <= -0.150 + 1e-9);
        let comparable = !(between || chapter || interrupt || complex) && left.block.speaker == right.block.speaker
            && same_review_language(project, left.block, right.block)
            && ![left, right].into_iter().any(|clip| clip.take.qc.as_ref().is_some_and(|qc| qc.text_checked && !qc.passed));
        let pace = comparable.then(|| {
            let before = tempo(&left_words, seconds(left.end() - left.start)).0;
            let after = tempo(&right_words, seconds(right.end() - right.start)).0;
            pace_change(left_words.len(), right_words.len(), before, after, request.tempo_threshold.unwrap_or(DEFAULT_THRESHOLD))
        }).flatten();
        Some((i, json!({
            "left":left.block.id,"right":right.block.id,"time":seconds(right.start),"gap":offset,"word_gap":word_gap,
            "kind":kind,"explicit_pause_ms":pause,"cue_time":right.block.start.filter(|_| cue),"complex":complex,
            "unchecked":between,"warning":warning,"pace":pace,"jev_eligible":!between && !complex && !chapter && !interrupt
        })))
    }).collect()
}

fn pace_change(left_words: usize, right_words: usize, before: Option<f64>, after: Option<f64>, threshold: f64) -> Option<Value> {
    let (before, after) = before.zip(after).filter(|(before, _)| *before > 0.0)?;
    if left_words.min(right_words) < 5 { return None; }
    let change = (after / before - 1.0) * 100.0;
    Some(json!({"before_wpm":before,"after_wpm":after,"change_pct":change,"threshold":threshold,"warning":change.abs() >= threshold}))
}

fn preview_key(expected: &str, left: &str, right: &str) -> Result<String, String> {
    digest(&(expected, "join", left, right))
}

fn analysis_key(
    p: &SpeechPaths,
    source: &str,
    marks: &impl serde::Serialize,
) -> Result<String, String> {
    let selected = crate::engines::models::load_selection(&p.models_root);
    let weights = audio_jev::weights(&p.models_root);
    let metadata = match fs::metadata(&weights) {
        Ok(metadata) => Some((
            metadata.len(),
            metadata.modified().map_err(|e| e.to_string())?,
        )),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
        Err(error) => return Err(format!("{}: {error}", weights.display())),
    };
    digest(&(
        source,
        marks,
        "review-language-v2",
        QUESTION_VERSION,
        crate::setup::QWEN_AUDIO_JEV_FILE.sha256,
        metadata,
        &selected["audio_jev_backend"],
        &selected["audio_jev_context"],
    ))
}

fn analysis_snapshot(
    p: &SpeechPaths,
    pid: &str,
    project: &SpeechProject,
) -> Result<(String, BTreeMap<String, String>), String> {
    let extra: Vec<_> = annotations::reference_takes(project)
        .into_iter()
        .map(|(_, take)| take)
        .collect();
    let (source, hashes) = sound_snapshot(p, pid, project, &extra)?;
    Ok((
        analysis_key(p, &source, &project.director_annotations.marks)?,
        hashes,
    ))
}

pub(super) fn report_is_current(
    p: &SpeechPaths,
    pid: &str,
    project: &SpeechProject,
) -> Result<bool, String> {
    let Some(report) = cached_report(&cache(p, pid))? else {
        return Ok(false);
    };
    Ok(report["fingerprint"] == analysis_snapshot(p, pid, project)?.0)
}

fn cached_report(dir: &Path) -> Result<Option<Value>, String> {
    match fs::read(dir.join("report.json")) {
        Ok(raw) => serde_json::from_slice(&raw)
            .map(Some)
            .map_err(|e| e.to_string()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error.to_string()),
    }
}

fn keep_previews(
    dir: &Path,
    expected: &str,
    joins: &mut [(usize, Value)],
) -> Result<Option<Value>, String> {
    let last = cached_report(dir)?.filter(|last| last["fingerprint"] == expected);
    let Some(last) = last else {
        return Ok(None);
    };
    if let Some(previous) = last["joins"].as_array() {
        let by_pair: BTreeMap<_, _> = previous
            .iter()
            .filter_map(|join| Some(((join["left"].as_str()?, join["right"].as_str()?), join)))
            .collect();
        for (_, join) in joins {
            let previous = join["left"]
                .as_str()
                .zip(join["right"].as_str())
                .and_then(|pair| by_pair.get(&pair).copied());
            if let Some(previous) = previous {
                for field in ["audio_url", "jev", "jev_error"] {
                    if let Some(value) = previous.get(field) {
                        join[field] = value.clone();
                    }
                }
            }
        }
    }
    Ok(last.get("model").cloned())
}

fn analyze_project(
    p: &SpeechPaths,
    pid: &str,
    request: &Analyze,
    progress: &dyn Fn(Value),
) -> Result<Value, String> {
    let project = storage::load(&p.workspace, pid)?;
    section(&project, request)?;
    let (expected, take_hashes) = analysis_snapshot(p, pid, &project)?;
    let work = tempfile::tempdir().map_err(|e| e.to_string())?;
    let scratch = work.path().join("decode.wav");
    progress(json!({"stage":"director_review", "msg":t!("director-review-preparing")}));
    let plan = montage::build(p, pid, &project, None, &scratch)?;
    let mut joins = joins(&project, &plan, request);
    let mut rows = rows(&project, &plan, request);
    let threshold = request.tempo_threshold.unwrap_or(DEFAULT_THRESHOLD);
    let mut references = BTreeMap::new();
    for (block, take) in annotations::reference_takes(&project) {
        let id = (block.id.clone(), take.n);
        if references.contains_key(&id) {
            continue;
        }
        let file = montage::take_path(p, pid, take)?;
        if !file.is_file() {
            continue;
        }
        jobs::check_cancelled()?;
        let clip = speech_jobs::voice_clip(&project, block, take, &file, &scratch)?;
        let duration = seconds(clip.samples.len());
        let words: Vec<_> = clip
            .words
            .into_iter()
            .filter(|(word, a, z)| {
                !word.trim().is_empty() && *a >= 0.0 && *z > *a && *z <= duration
            })
            .map(|(_, a, z)| (a, z))
            .collect();
        if let Some(pace) = tempo(&words, duration).0 {
            references.insert(id, pace);
        }
    }
    annotations::apply_marks(&project, &mut rows, &mut joins, &references, threshold);
    let chosen: BTreeSet<_> = request
        .joins
        .iter()
        .map(|join| (join.left.as_str(), join.right.as_str()))
        .collect();
    let dir = cache(p, pid);
    let previous_model = keep_previews(&dir, &expected, &mut joins)?;
    let mut wavs = Vec::new();
    let mut matched = 0;
    for (i, join) in &mut joins {
        let left = plan.clips[*i].block.id.as_str();
        let right = plan.clips[*i + 1].block.id.as_str();
        if !chosen.contains(&(left, right)) {
            continue;
        }
        matched += 1;
        if join["unchecked"] == true {
            continue;
        }
        jobs::check_cancelled()?;
        let boundary = plan.clips[*i + 1].start;
        let samples = plan.render(p, pid, &project, plan.around(boundary), &scratch)?;
        let key = preview_key(&expected, left, right)?;
        save_audio(&dir, &key, &samples)?;
        join["audio_url"] = json!(audio_url(pid, &key));
        if request.jev && join["jev_eligible"] == true {
            if let Some(join) = join.as_object_mut() {
                join.remove("jev");
                join.remove("jev_error");
            }
            let wav = work.path().join(format!("join-{i}.wav"));
            let samples = crate::audio::wavio::to_16k(&samples, SR);
            crate::audio::wavio::write_mono_f32(&wav, &samples, 16_000)?;
            wavs.push((*i, wav));
        }
    }
    if matched != chosen.len() {
        return Err(t!("director-review-request"));
    }
    let mut model_status = "not_requested";
    let mut model_error = None;
    if request.jev {
        model_status = "not_applicable";
        if !wavs.is_empty() {
            progress(json!({"stage":"director_review", "msg":t!("director-review-listening")}));
            let answers = audio_jev::with_offline(&p.repo_root, &p.models_root, |call| {
                let mut results = BTreeMap::new();
                let criteria = json!([
                    "естественный переход",
                    "неестественно длинная пауза",
                    "резкий обрыв или нахлёст",
                    "недостаточно данных"
                ]);
                for (i, wav) in wavs {
                    jobs::check_cancelled()?;
                    let answer = call(
                        &wav,
                        "Как воспринимается переход между двумя речевыми фрагментами в этом клипе?",
                        json!({"decision_type":"choice","criteria":criteria.to_string()}),
                    )
                    .map(|answer| answer["custom_schema_output"]["data"].clone());
                    results.insert(i, answer);
                }
                Ok(results)
            });
            jobs::check_cancelled()?;
            match answers {
                Ok(mut answers) => {
                    model_status = "evaluated";
                    for (i, join) in &mut joins {
                        match answers.remove(i) {
                            Some(Ok(answer)) => {
                                join["jev"] =
                                    json!({"question_version":QUESTION_VERSION,"answer":answer})
                            }
                            Some(Err(error)) => {
                                model_status = "partial";
                                join["jev_error"] = json!(error);
                            }
                            None => {}
                        }
                    }
                }
                Err(error) => {
                    model_status = "unavailable";
                    model_error = Some(error);
                }
            }
        }
    }
    jobs::check_cancelled()?;
    storage::with_writer(&p.workspace, pid, || {
        let mut fresh = storage::load(&p.workspace, pid)?;
        if analysis_snapshot(p, pid, &fresh)?.0 != expected {
            return Err(changed());
        }
        let full = request.ids.is_none();
        let (saved_annotations, changed) = annotations::reconcile(
            p,
            pid,
            &mut fresh,
            &mut rows,
            &mut joins,
            &take_hashes,
            full,
            request.chapter.as_deref(),
            threshold,
        )?;
        jobs::check_cancelled()?;
        if changed {
            storage::save(&p.workspace, pid, &fresh)?;
        }
        let model =
            json!({"status":model_status,"error":model_error,"question_version":QUESTION_VERSION});
        let report = json!({
            "schema":SCHEMA,"fingerprint":expected,"duration":seconds(plan.end),"stale":false,"tempo_threshold":threshold,
            "blocks":rows,"joins":joins.into_iter().map(|(_, value)| value).collect::<Vec<_>>(), "annotations":saved_annotations,
            "model":if request.jev && model_status != "not_applicable" { model } else { previous_model.unwrap_or(model) }
        });
        put_cache(
            &dir,
            "report.json",
            &serde_json::to_vec(&report).map_err(|e| e.to_string())?,
        )?;
        Ok(report)
    })
}

#[derive(Clone, Copy, Default, Deserialize, serde::Serialize)]
#[serde(rename_all = "snake_case")]
enum ComparisonMode {
    #[default]
    Line,
    Neighbors,
}

#[derive(Deserialize)]
pub(crate) struct Compare {
    candidate_take: u32,
    #[serde(default)]
    mode: ComparisonMode,
    baseline_chapter: Option<String>,
}

#[derive(Deserialize)]
pub(crate) struct Accept {
    candidate_take: u32,
    approved_take: u32,
    fingerprint: String,
    comparison: String,
    #[serde(default)]
    mode: ComparisonMode,
}

#[derive(Deserialize)]
pub(crate) struct Candidate {
    #[serde(default)]
    check: bool,
    voice: Option<String>,
    rate: Option<f64>,
    match_previous: Option<speech_jobs::alignment::Previous>,
}

#[derive(Deserialize)]
pub(crate) struct Pronunciation {
    take: Option<u32>,
}

fn assess_pronunciation(p: &SpeechPaths, pid: &str, bid: &str, request: Pronunciation) -> Result<Value, String> {
    let project = storage::load(&p.workspace, pid)?;
    let block = project.blocks().find(|block| block.id == bid).ok_or_else(changed)?;
    let take = request.take.or(block.active).and_then(|n| block.takes.iter().find(|take| take.n == n))
        .ok_or_else(|| t!("director-review-no-candidate"))?;
    let expected = fingerprint(p, pid, &project, &[take])?;
    let work = tempfile::tempdir().map_err(|e| e.to_string())?;
    let source = montage::take_path(p, pid, take)?;
    let clip = speech_jobs::voice_clip(&project, block, take, &source, &work.path().join("decode.wav"))?;
    if clip.samples.is_empty() { return Err(t!("director-review-no-candidate")); }
    let samples = &clip.samples[..clip.samples.len().min(24 * SR as usize)];
    let wav = work.path().join("pronunciation.wav");
    crate::audio::wavio::write_mono_f32(&wav, &crate::audio::wavio::to_16k(samples, SR), 16_000)?;
    let lang = language(&project, block);
    let options = |labels: [&str; 3]| json!({"decision_type":"choice","criteria":json!(labels).to_string()});
    let outcome = audio_jev::with_offline(&p.repo_root, &p.models_root, |call| {
        let accent = if lang == "ru" {
            "Слышен ли в этой русской речи заметный иностранный акцент в произношении слов?".to_owned()
        } else if lang == "auto" {
            "Is there a noticeable non-native accent in the language being spoken?".to_owned()
        } else { format!("Is there a noticeable non-native accent in the pronunciation of this speech in language {lang}?") };
        let clarity = if lang == "ru" { "Насколько отчётливо произнесены слова в этом отрывке русской речи?".to_owned() }
            else if lang == "auto" { "How intelligibly are the words pronounced in this speech?".to_owned() }
            else { format!("How intelligibly are words pronounced in this speech in language {lang}?") };
        let answers = [
            ("accent", call(&wav, &accent, options(if lang == "ru" { ["заметный иностранный акцент", "произношение близко к нейтральному русскому", "недостаточно данных"] } else { ["noticeable non-native accent", "pronunciation close to native", "insufficient evidence"] }))),
            ("clarity", call(&wav, &clarity, options(if lang == "ru" { ["слова произнесены отчётливо", "часть слов трудно разобрать", "недостаточно данных"] } else { ["words pronounced clearly", "some words hard to understand", "insufficient evidence"] }))),
        ];
        Ok(answers.into_iter().map(|(key, answer)| {
            let decision = match answer.and_then(|value| {
                value.pointer("/custom_schema_output/data/answers/q1")
                    .filter(|decision| decision["choice"].is_string() && decision["probabilities"].is_object())
                    .cloned()
                    .ok_or_else(|| t!("audio-tools-no-decision"))
            }) {
                Ok(decision) => json!({"decision":decision}),
                Err(error) => json!({"error":error}),
            };
            (key, decision)
        }).collect::<BTreeMap<_, _>>())
    });
    jobs::check_cancelled()?;
    let fresh = storage::load(&p.workspace, pid)?;
    if fingerprint(p, pid, &fresh, &[take])? != expected { return Err(changed()); }
    let (jev, model_error) = match outcome { Ok(answers) => (Some(answers), None), Err(error) => (None, Some(error)) };
    Ok(json!({"block":bid,"take":take.n,"voice":take.voice,"lang":lang,"audio_seconds":seconds(samples.len()),
        "duration":seconds(clip.samples.len()),"qc":take.qc,"jev":jev,"model_error":model_error,"question_version":1}))
}

fn compared<'a>(
    project: &'a SpeechProject,
    bid: &str,
    candidate: u32,
) -> Result<(&'a Block, &'a Take, &'a Take), String> {
    let b = project.blocks().find(|b| b.id == bid).ok_or_else(changed)?;
    let approved = b
        .approved_take.or(b.active)
        .and_then(|n| b.takes.iter().find(|t| t.n == n))
        .ok_or_else(|| t!("director-review-no-reference"))?;
    let candidate = b
        .takes
        .iter()
        .find(|t| t.n == candidate && t.n != approved.n)
        .ok_or_else(|| t!("director-review-no-candidate"))?;
    Ok((b, approved, candidate))
}

fn comparison_id(
    fingerprint: &str,
    bid: &str,
    mode: ComparisonMode,
    approved: u32,
    candidate: u32,
) -> Result<String, String> {
    digest(&(fingerprint, bid, mode, approved, candidate))
}

fn compare_project(
    p: &SpeechPaths,
    pid: &str,
    bid: &str,
    request: Compare,
) -> Result<Value, String> {
    let project = storage::load(&p.workspace, pid)?;
    let block = project.blocks().find(|b| b.id == bid).ok_or_else(changed)?;
    let candidate = block
        .takes
        .iter()
        .find(|t| t.n == request.candidate_take)
        .ok_or_else(|| t!("director-review-no-candidate"))?;
    let approved = block
        .approved_take
        .and_then(|n| block.takes.iter().find(|take| take.n == n));
    let baseline = request
        .baseline_chapter
        .as_deref()
        .map(|chapter| {
            super::director_baseline::baseline_reference(p, pid, &project, chapter, bid)?
                .ok_or_else(|| t!("director-review-baseline-audio"))
        })
        .transpose()?;
    let current = approved.or_else(|| block.active.and_then(|n| block.takes.iter().find(|take| take.n == n)));
    let reference = baseline
        .as_ref()
        .map(|reference| &reference.take)
        .or(current)
        .ok_or_else(|| t!("director-review-no-reference"))?;
    if reference.n == candidate.n
        && reference.file == candidate.file
        && reference.cut == candidate.cut
    {
        return Err(t!("director-review-no-candidate"));
    }
    let can_accept = speech_jobs::alignment::can_accept(p, pid, &project, block, candidate)? && current.is_some_and(|take| {
        take.n != candidate.n
            && take.n == reference.n
            && take.file == reference.file
            && take.cut == reference.cut
            && take.key == reference.key
            && take.fit_lead == reference.fit_lead
    });
    let expected = fingerprint(p, pid, &project, &[reference, candidate])?;
    let comparison = if can_accept {
        comparison_id(&expected, bid, request.mode, reference.n, candidate.n)?
    } else {
        digest(&(
            &expected,
            bid,
            request.mode,
            &request.baseline_chapter,
            &reference.file,
            reference.cut,
            candidate.n,
        ))?
    };
    let dir = cache(p, pid);
    let work = tempfile::tempdir().map_err(|e| e.to_string())?;
    let scratch = work.path().join("decode.wav");
    let mut sides = Vec::new();
    let mut previews = Vec::with_capacity(2);
    for (side, take) in [reference, candidate].into_iter().enumerate() {
        jobs::check_cancelled()?;
        let (mut samples, anchor, duration) = match request.mode {
            ComparisonMode::Line => {
                let src = montage::take_path(p, pid, take)?;
                let voice = speech_jobs::voice_clip(&project, block, take, &src, &scratch)?;
                let duration = seconds(voice.samples.len());
                (voice.samples, 0.0, duration)
            }
            ComparisonMode::Neighbors => {
                let plan = montage::build(p, pid, &project, Some((bid, take)), &scratch)?;
                let index = plan
                    .clips
                    .iter()
                    .position(|clip| clip.block.id == bid)
                    .ok_or_else(changed)?;
                let clip = &plan.clips[index];
                let context = 2 * SR as usize;
                let start =
                    index
                        .checked_sub(1)
                        .map(|i| &plan.clips[i])
                        .map_or(clip.start, |left| {
                            left.end()
                                .saturating_sub(context)
                                .max(left.start)
                                .min(clip.start)
                        });
                let end = plan.clips.get(index + 1).map_or(clip.end(), |right| {
                    right
                        .start
                        .saturating_add(context)
                        .min(right.end())
                        .max(clip.end())
                });
                let range = start..end;
                if seconds(range.len()) > 300.0 {
                    return Err(t!("director-review-context-long"));
                }
                let anchor = seconds(clip.start - range.start);
                let duration = seconds(clip.end() - clip.start);
                let samples = plan.render(p, pid, &project, range, &scratch)?;
                (samples, anchor, duration)
            }
        };
        if samples.is_empty() {
            return Err(t!("director-review-no-candidate"));
        }
        crate::audio::loudness::level_piece(&mut samples, SR);
        let token = digest(&(&comparison, side))?;
        save_audio(&dir, &token, &samples)?;
        previews.push((samples.len(), dir.join(format!("{token}.wav"))));
        sides.push(json!({"take":take.n, "reference":side == 0, "audio_url":audio_url(pid, &token), "duration":duration,
            "playback_duration":seconds(samples.len()), "anchor":anchor, "qc":take.qc}));
    }
    jobs::check_cancelled()?;
    let fresh = storage::load(&p.workspace, pid)?;
    if fingerprint(p, pid, &fresh, &[reference, candidate])? != expected {
        return Err(changed());
    }
    if let Some(chapter) = request.baseline_chapter.as_deref() {
        let fresh_reference =
            super::director_baseline::baseline_reference(p, pid, &fresh, chapter, bid)?
                .ok_or_else(changed)?;
        if baseline.as_ref().is_none_or(|b| {
            b.identity != fresh_reference.identity || b.take.cut != fresh_reference.take.cut
        }) {
            return Err(changed());
        }
    }
    let audio_hash = |path: &Path| crate::setup::sha256_file(path, &jobs::cancelled)
        .map_err(|err| format!("{}: {err}", path.display()))?
        .ok_or_else(|| jobs::CANCELLED.to_string());
    let identical = previews[0].0 == previews[1].0 && audio_hash(&previews[0].1)? == audio_hash(&previews[1].1)?;
    let delta = sides[1]["duration"].as_f64().unwrap_or_default()
        - sides[0]["duration"].as_f64().unwrap_or_default();
    if uuid::Uuid::new_v4().as_bytes()[0] & 1 != 0 {
        sides.swap(0, 1);
    }
    if can_accept {
        put_cache(&dir, &format!("{comparison}.json"), b"{}")?;
    }
    Ok(json!({
        "fingerprint":expected, "comparison":comparison, "mode":request.mode,
        "approved_take":approved.map(|take| take.n), "reference_take":reference.n, "candidate_take":candidate.n,
        "approved_inferred":block.approved_take_inferred, "can_accept":can_accept, "baseline_chapter":request.baseline_chapter,
        "identical_audio":identical, "duration_delta":delta,"text_changed":reference.text != candidate.text || candidate.text != block.text, "sides":sides,
    }))
}

fn accept_candidate(
    p: &SpeechPaths,
    pid: &str,
    bid: &str,
    request: &Accept,
) -> Result<Value, String> {
    storage::edit_checked(&p.workspace, pid, |project| {
        let (block, approved, candidate) =
            compared(project, bid, request.candidate_take).map_err(|_| changed())?;
        if approved.n != request.approved_take
            || !speech_jobs::alignment::can_accept(p, pid, project, block, candidate)?
            || fingerprint(p, pid, project, &[approved, candidate])? != request.fingerprint
            || comparison_id(
                &request.fingerprint,
                bid,
                request.mode,
                approved.n,
                candidate.n,
            )? != request.comparison
            || !cache(p, pid)
                .join(format!("{}.json", request.comparison))
                .is_file()
        {
            return Err(changed());
        }
        let number = candidate.n;
        let linked = candidate.alignment.is_some();
        let mut accepted = block.clone();
        accepted.match_previous = linked;
        let key = if linked { Some(speech_jobs::block_key(p, project, &accepted)?) } else { None };
        let b = project.block_mut(bid).ok_or_else(changed)?;
        if let Some(key) = key {
            b.match_previous = true;
            b.takes.iter_mut().find(|take| take.n == number).ok_or_else(changed)?.key = key;
        }
        b.active = Some(number);
        b.approved_take = Some(number);
        b.approved_take_inferred = false;
        b.review = "approved".into();
        b.pinned = b.pinned.map(|_| number);
        b.error = None;
        Ok(json!({"active":number,"approved_take":number,"review":b.review,"pinned":b.pinned,"match_previous":b.match_previous}))
    })
}

async fn start_job(st: &AppState, pid: &str, kind: jobs::JobKind, job: jobs::JobFn) -> Response {
    match st
        .jobs
        .enqueue(jobs::JobMeta::new(kind, Some(pid)), job)
        .await
    {
        Ok(job_id) => Json(json!({"job_id":job_id})).into_response(),
        Err(e) => crate::app::enqueue_error(e),
    }
}

pub(crate) async fn analyze(
    State(st): State<AppState>,
    AxPath(pid): AxPath<String>,
    Json(request): Json<Analyze>,
) -> Response {
    let p = paths(&st);
    let id = pid.clone();
    start_job(
        &st,
        &pid,
        jobs::JobKind::Analyze,
        Box::new(move |progress| analyze_project(&p, &id, &request, &|ev| progress(ev))),
    )
    .await
}

pub(crate) async fn report(State(st): State<AppState>, AxPath(pid): AxPath<String>) -> Response {
    let p = paths(&st);
    match joined(
        tokio::task::spawn_blocking(crate::app::carry(move || {
            let project = storage::load(&p.workspace, &pid)?;
            let mut report = cached_report(&cache(&p, &pid))?
                .unwrap_or_else(|| json!({"schema":SCHEMA,"status":"not_analyzed"}));
            if report.get("fingerprint").is_some() {
                report["stale"] =
                    json!(report["fingerprint"] != analysis_snapshot(&p, &pid, &project)?.0);
            }
            report["annotations"] = annotations::annotations_json(&project);
            Ok(report)
        }))
        .await,
    ) {
        Ok(value) => result(StatusCode::BAD_REQUEST, value),
        Err(response) => response,
    }
}

pub(crate) async fn candidate(
    State(st): State<AppState>,
    AxPath((pid, bid)): AxPath<(String, String)>,
    Json(request): Json<Candidate>,
) -> Response {
    if request.match_previous.as_ref().is_some_and(|left| left.block.trim().is_empty() || left.take == 0 || request.voice.is_some() || request.rate.is_some())
        || request.rate.is_some_and(|rate| !(0.7..=1.3).contains(&rate)) || request.voice.as_ref().is_some_and(|voice| voice.trim().is_empty()) {
        return result(StatusCode::BAD_REQUEST, Err::<Value, _>(t!("director-review-request")));
    }
    let p = paths(&st);
    let id = pid.clone();
    start_job(
        &st,
        &pid,
        jobs::JobKind::Synth,
        Box::new(move |progress| {
            speech_jobs::director_candidate(&p, &id, &bid, request.check, request.voice.as_deref(), request.rate, request.match_previous.as_ref(), &|ev| progress(ev))
        }),
    )
    .await
}

pub(crate) async fn pronunciation(
    State(st): State<AppState>,
    AxPath((pid, bid)): AxPath<(String, String)>,
    Json(request): Json<Pronunciation>,
) -> Response {
    let p = paths(&st);
    let id = pid.clone();
    start_job(&st, &pid, jobs::JobKind::Analyze, Box::new(move |progress| {
        progress(json!({"stage":"director_review", "msg":t!("director-review-listening")}));
        assess_pronunciation(&p, &id, &bid, request)
    })).await
}

pub(crate) async fn compare(
    State(st): State<AppState>,
    AxPath((pid, bid)): AxPath<(String, String)>,
    Json(request): Json<Compare>,
) -> Response {
    let p = paths(&st);
    let id = pid.clone();
    start_job(
        &st,
        &pid,
        jobs::JobKind::Analyze,
        Box::new(move |_| compare_project(&p, &id, &bid, request)),
    )
    .await
}

pub(crate) async fn accept(
    State(st): State<AppState>,
    AxPath((pid, bid)): AxPath<(String, String)>,
    Json(request): Json<Accept>,
) -> Response {
    let p = paths(&st);
    match joined(
        tokio::task::spawn_blocking(crate::app::carry(move || {
            accept_candidate(&p, &pid, &bid, &request)
        }))
        .await,
    ) {
        Ok(value) => result(StatusCode::BAD_REQUEST, value),
        Err(response) => response,
    }
}

pub(crate) async fn audio(
    State(st): State<AppState>,
    AxPath((pid, token)): AxPath<(String, String)>,
    req: Request<Body>,
) -> Response {
    if !crate::platform::workspace::is_pid(&pid)
        || token.len() != 64
        || !token.bytes().all(|c| c.is_ascii_hexdigit())
    {
        return StatusCode::NOT_FOUND.into_response();
    }
    let path = cache(&paths(&st), &pid).join(format!("{token}.wav"));
    crate::app::serve_file_range(&path, req, None).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::audio::{media::Quality, qc::Check, wavio};
    use crate::speech::project::Chapter;

    #[test]
    fn adjacent_pace_detects_the_measured_story_jump_without_an_approved_baseline() {
        let before = 60.0 * 39.0 / 18.44;
        let after = 60.0 * 34.0 / 13.38;
        let change = pace_change(39, 34, Some(before), Some(after), 20.0).unwrap();
        assert_eq!(change["warning"], true);
        assert!(change["change_pct"].as_f64().unwrap() > 20.0);
        assert!(pace_change(4, 34, Some(before), Some(after), 20.0).is_none());
        assert_eq!(pace_change(39, 34, Some(before), Some(after), 25.0).unwrap()["warning"], false);
    }

    fn paths_at(root: &Path) -> SpeechPaths {
        SpeechPaths {
            workspace: root.join("projects"),
            repo_root: root.into(),
            models_root: root.join("models"),
            voices_dir: root.join("voices"),
        }
    }

    fn tone(length: f64, hz: f64) -> Vec<f32> {
        (0..(length * f64::from(SR)) as usize)
            .map(|i| (i as f64 * hz * std::f64::consts::TAU / f64::from(SR)).sin() as f32 * 0.14)
            .collect()
    }

    fn save_take(p: &SpeechPaths, pid: &str, file: &str, length: f64, rate: f64, n: u32) -> Take {
        let path = speech_jobs::takes_dir(p, pid).join(file);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        if file.ends_with(".flac") {
            speech_jobs::write_flac(&tone(length, rate), &path).unwrap();
        } else {
            wavio::write_mono_f32(&path, &tone(length, rate), SR).unwrap();
        }
        Take {
            n,
            file: file.into(),
            duration: length,
            text: "Line".into(),
            ..Default::default()
        }
    }

    #[test]
    fn tempo_subtracts_only_long_interword_silence() {
        let words = (0..24)
            .map(|i| {
                let start = i as f64 * (10.0 / 24.0) + if i >= 12 { 1.0 } else { 0.0 };
                (start, start + (10.0 / 24.0))
            })
            .collect::<Vec<_>>();
        let (block, speech) = tempo(&words, 12.0);
        assert!((block.unwrap() - 120.0).abs() < 1e-8);
        assert!((speech.unwrap() - 144.0).abs() < 1e-8);
        assert_eq!(tempo(&[], 12.0), (None, None));
    }

    #[test]
    fn auto_language_keeps_join_and_approved_tempo_comparisons_in_the_same_script() {
        const PID: &str = "directorlangfixture";
        let root = tempfile::tempdir().unwrap();
        let p = paths_at(root.path());
        let mut project = SpeechProject::default();
        project.settings.lang = "auto".into();
        project.settings.tidy_pauses = false;
        project.settings.level_pieces = false;
        let blocks = ["One", "Two", "Three", "Four", "你好"]
            .iter()
            .enumerate()
            .map(|(i, text)| Block {
                id: format!("b{i}"),
                speaker: "Narrator".into(),
                text: (*text).into(),
                active: Some(1),
                approved_take: Some(1),
                review: "approved".into(),
                takes: vec![save_take(&p, PID, &format!("{i}.wav"), 1.0, 200.0, 1)],
                ..Default::default()
            })
            .collect();
        project.chapters.push(Chapter { id: "c".into(), title: String::new(), blocks });
        let scratch = root.path().join("decode.wav");
        let mut plan = montage::build(&p, PID, &project, None, &scratch).unwrap();
        for clip in &mut plan.clips {
            clip.words = (0..5).map(|i| (i.to_string(), i as f64 / 5.0, (i + 1) as f64 / 5.0)).collect();
        }
        let rows = rows(&project, &plan, &Analyze::default());
        let joins = joins(&project, &plan, &Analyze::default());
        assert!(rows[3]["baseline_wpm"].is_number());
        assert_eq!(rows[4]["lang"], "zh");
        assert!(rows[4]["baseline_wpm"].is_null());
        assert!(joins[2].1["pace"].is_object());
        assert!(joins[3].1["pace"].is_null());
    }

    #[test]
    fn missing_jev_keeps_measurements_and_preview() {
        const PID: &str = "directorreviewfixture0";
        let root = tempfile::tempdir().unwrap();
        let p = paths_at(root.path());
        let mut project = SpeechProject::default();
        project.settings.tidy_pauses = false;
        project.settings.level_pieces = false;
        project.settings.pause_same_ms = 900;
        let make_block = |id: &str, file: &str| Block {
            id: id.into(),
            speaker: "Narrator".into(),
            text: "Line".into(),
            active: Some(1),
            takes: vec![save_take(&p, PID, file, 0.5, 200.0, 1)],
            ..Default::default()
        };
        project.chapters.push(Chapter {
            id: "c".into(),
            title: String::new(),
            blocks: vec![make_block("a", "a.wav"), make_block("b", "b.wav")],
        });
        storage::save(&p.workspace, PID, &project).unwrap();
        let report = analyze_project(
            &p,
            PID,
            &Analyze {
                joins: vec![Join {
                    left: "a".into(),
                    right: "b".into(),
                }],
                jev: true,
                ..Default::default()
            },
            &|_| {},
        )
        .unwrap();
        assert_eq!(report["model"]["status"], "unavailable");
        let join = &report["joins"][0];
        assert!(join.get("jev").is_none());
        assert!((join["gap"].as_f64().unwrap() - 0.9).abs() <= 0.001);
        let token = join["audio_url"]
            .as_str()
            .unwrap()
            .rsplit('/')
            .next()
            .unwrap();
        assert!(cache(&p, PID).join(format!("{token}.wav")).is_file());
        assert_eq!(
            storage::load(&p.workspace, PID)
                .unwrap()
                .blocks()
                .next()
                .unwrap()
                .active,
            Some(1)
        );
    }

    #[test]
    fn join_window_matches_the_voice_export_with_a_cut_and_fitted_cue() {
        const PID: &str = "directorreviewfixture1";
        let root = tempfile::tempdir().unwrap();
        let p = paths_at(root.path());
        let mut a = save_take(&p, PID, "left.flac", 3.5, 173.0, 1);
        a.cut = Some([0.20, 3.30]);
        a.qc = Some(Check {
            timed: vec![
                ("excluded".into(), 0.1, 0.3),
                ("kept".into(), 0.3, 0.7),
                ("cut off".into(), 1.9, 2.1),
            ],
            ..Default::default()
        });
        let mut b = save_take(&p, PID, "right.wav", 2.0, 217.0, 2);
        b.fit_lead = 0.1;
        let c = save_take(&p, PID, "after.wav", 1.5, 251.0, 3);
        let block = |id: &str, start: f64, t: Take| Block {
            id: id.into(),
            speaker: "Narrator".into(),
            text: "Line".into(),
            start: Some(start),
            end: Some(start + 5.0),
            review: "approved".into(),
            active: Some(t.n),
            takes: vec![t],
            ..Default::default()
        };
        let mut first = block("left", 0.0, a);
        first.pause_ms = Some(140);
        let mut right = block("right", 1.70, b);
        right.cut_previous = true;
        let after = block("after", 4.28, c);
        let mut project = SpeechProject::default();
        project.settings.timeline = true;
        project.settings.breaths = true;
        project.settings.tidy_pauses = true;
        project.settings.level_pieces = false;
        project.settings.loudness = "off".into();
        project.chapters = vec![
            Chapter {
                id: "one".into(),
                title: String::new(),
                blocks: vec![first, right],
            },
            Chapter {
                id: "two".into(),
                title: String::new(),
                blocks: vec![after],
            },
        ];
        storage::save(&p.workspace, PID, &project).unwrap();
        let scratch = root.path().join("decode.wav");
        let plan = montage::build(&p, PID, &project, None, &scratch).unwrap();
        assert!((seconds(plan.clips[1].start) - 1.6).abs() <= 0.001);
        assert_eq!(plan.clips[0].end(), plan.clips[1].start);
        assert_eq!(valid_words(&plan.clips[0]).len(), 1);
        let signs = joins(&project, &plan, &Analyze::default());
        assert_eq!(signs[0].1["kind"], "interrupt");
        assert_eq!(signs[1].1["kind"], "chapter");
        assert_eq!(signs[0].1["explicit_pause_ms"], 140);
        let export = speech_jobs::export(
            &p,
            PID,
            &speech_jobs::ExportOpts {
                format: "wav".into(),
                chapter: None,
                per_block: false,
                part_minutes: None,
                per_chapter: false,
                stems: false,
                allow_duration: false,
                allow_unvoiced: false,
                quality: Quality {
                    rate: Some(SR),
                    bits: Some(32),
                    kbps: None,
                },
            },
            &|_| {},
        )
        .unwrap();
        let output = p
            .workspace
            .join(PID)
            .join("exports")
            .join(export["file"].as_str().unwrap());
        let (full, sample_rate) = wavio::read_mono_f32(&output).unwrap();
        assert_eq!(sample_rate, SR);
        for clip in &plan.clips[1..] {
            let range = plan.around(clip.start);
            let review = plan
                .render(&p, PID, &project, range.clone(), &scratch)
                .unwrap();
            assert_eq!(review.len(), range.len());
            let error = full[range]
                .iter()
                .zip(review)
                .map(|(a, b)| (*a - b).abs())
                .fold(0.0_f32, f32::max);
            assert!(error < 1e-5, "maximum sample difference {error}");
        }
    }

    #[test]
    fn accepted_candidate_updates_pin_once_and_stale_requests_do_not_save() {
        const PID: &str = "directorreviewfixture2";
        let root = tempfile::tempdir().unwrap();
        let p = paths_at(root.path());
        let approved = save_take(&p, PID, "one.wav", 1.0, 200.0, 1);
        let candidate = save_take(&p, PID, "two.wav", 1.1, 212.0, 2);
        let block = Block {
            id: "line".into(),
            speaker: "Narrator".into(),
            text: "Line".into(),
            active: Some(1),
            pinned: Some(1),
            review: "approved".into(),
            takes: vec![approved, candidate],
            ..Default::default()
        };
        let mut project = SpeechProject::default();
        project.chapters.push(Chapter {
            id: "c".into(),
            title: String::new(),
            blocks: vec![block],
        });
        storage::save(&p.workspace, PID, &project).unwrap();
        let after_reopen = storage::load(&p.workspace, PID).unwrap();
        assert_eq!(after_reopen.blocks().next().unwrap().approved_take, Some(1));
        assert!(after_reopen.blocks().next().unwrap().approved_take_inferred);
        let run = || {
            compare_project(
                &p,
                PID,
                "line",
                Compare {
                    candidate_take: 2,
                    mode: ComparisonMode::Line,
                    baseline_chapter: None,
                },
            )
            .unwrap()
        };
        let first = run();
        assert_eq!(first["identical_audio"], false);
        let old: Accept = serde_json::from_value(first).unwrap();
        storage::edit(&p.workspace, PID, |project| {
            project.block_mut("line").unwrap().pause_ms = Some(400)
        })
        .unwrap();
        let rev = crate::app::revision(PID);
        assert_eq!(accept_candidate(&p, PID, "line", &old), Err(changed()));
        assert_eq!(crate::app::revision(PID), rev);
        let fresh: Accept = serde_json::from_value(run()).unwrap();
        assert_eq!(
            accept_candidate(&p, PID, "line", &fresh).unwrap()["pinned"],
            2
        );
        assert_eq!(accept_candidate(&p, PID, "line", &fresh), Err(changed()));
        let saved = storage::load(&p.workspace, PID).unwrap();
        let block = saved.blocks().next().unwrap();
        assert_eq!(
            (
                block.active,
                block.approved_take,
                block.pinned,
                block.review.as_str()
            ),
            (Some(2), Some(2), Some(2), "approved")
        );
        assert!(!block.approved_take_inferred);
    }

    #[test]
    fn unaligned_candidate_is_listen_only_until_the_block_is_unlinked() {
        const PID: &str = "directorlinked";
        let root = tempfile::tempdir().unwrap();
        let p = paths_at(root.path());
        let mut candidate = save_take(&p, PID, "two.wav", 1.1, 212.0, 2);
        candidate.source = "director_candidate".into();
        candidate.voice = "Alternative".into();
        let block = Block {
            id: "line".into(),
            text: "Line".into(),
            active: Some(1),
            approved_take: Some(1),
            review: "approved".into(),
            match_previous: true,
            takes: vec![save_take(&p, PID, "one.wav", 1.0, 200.0, 1), candidate],
            ..Default::default()
        };
        let mut project = SpeechProject::default();
        project.chapters.push(Chapter { id: "c".into(), title: String::new(), blocks: vec![block] });
        storage::save(&p.workspace, PID, &project).unwrap();
        let compare = || compare_project(&p, PID, "line", Compare {
            candidate_take: 2,
            mode: ComparisonMode::Line,
            baseline_chapter: None,
        }).unwrap();
        assert_eq!(compare()["can_accept"], false);

        let project = storage::load(&p.workspace, PID).unwrap();
        let (_, approved, candidate) = compared(&project, "line", 2).unwrap();
        let fingerprint = fingerprint(&p, PID, &project, &[approved, candidate]).unwrap();
        let comparison = comparison_id(&fingerprint, "line", ComparisonMode::Line, 1, 2).unwrap();
        put_cache(&cache(&p, PID), &format!("{comparison}.json"), b"{}").unwrap();
        let request = Accept { candidate_take: 2, approved_take: 1, fingerprint, comparison, mode: ComparisonMode::Line };
        assert_eq!(accept_candidate(&p, PID, "line", &request), Err(changed()));
        assert_eq!(storage::load(&p.workspace, PID).unwrap(), project);

        storage::edit(&p.workspace, PID, |project| project.block_mut("line").unwrap().match_previous = false).unwrap();
        let comparison = compare();
        assert_eq!(comparison["can_accept"], true);
        let request = serde_json::from_value(comparison).unwrap();
        assert_eq!(accept_candidate(&p, PID, "line", &request).unwrap()["approved_take"], 2);
    }

    #[test]
    fn current_take_can_be_compared_without_granting_approval() {
        const PID: &str = "directorreviewcurrent";
        let root = tempfile::tempdir().unwrap();
        let p = paths_at(root.path());
        let takes = vec![save_take(&p, PID, "one.wav", 1.0, 200.0, 1), save_take(&p, PID, "two.wav", 1.0, 200.0, 2)];
        let block = Block { id: "line".into(), text: "Line".into(), active: Some(1), takes, ..Default::default() };
        let mut project = SpeechProject::default();
        project.chapters.push(Chapter { id: "c".into(), title: String::new(), blocks: vec![block] });
        storage::save(&p.workspace, PID, &project).unwrap();
        let mut compared = compare_project(&p, PID, "line", Compare { candidate_take: 2, mode: ComparisonMode::Line, baseline_chapter: None }).unwrap();
        assert_eq!(compared["can_accept"], true);
        assert_eq!(compared["identical_audio"], true);
        assert!(compared["approved_take"].is_null());
        assert_eq!(compared["reference_take"], 1);
        assert_eq!(storage::load(&p.workspace, PID).unwrap().blocks().next().unwrap().approved_take, None);
        compared["approved_take"] = compared["reference_take"].clone();
        let request: Accept = serde_json::from_value(compared).unwrap();
        assert_eq!(accept_candidate(&p, PID, "line", &request).unwrap()["approved_take"], 2);
    }
}
