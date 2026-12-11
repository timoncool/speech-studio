use std::{
    collections::{BTreeMap, HashSet},
    path::Path,
};

use axum::{
    Json,
    extract::{Path as AxPath, State},
    http::StatusCode,
    response::{IntoResponse, Response},
};
use serde::{Deserialize, Serialize};

use super::{
    director_review::{self, tempo, valid_words},
    jobs::SpeechPaths,
    project::{self, Mix, SpeechProject, Take},
    review_montage::{self, Clip, Montage},
};
use crate::{
    AppState,
    app::{joined, refuse},
    jobs::{CANCELLED, cancelled},
};

const SCHEMA: u32 = 1;
const RENDER_VERSION: u32 = 1;

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub(crate) struct ChapterBaseline {
    pub schema: u32,
    pub chapter: String,
    pub name: String,
    pub title: String,
    pub created_at: u64,
    pub render_version: u32,
    pub settings_fingerprint: String,
    pub rows: Vec<BaselineRow>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub(crate) struct BaselineRow {
    pub block: String,
    pub order: usize,
    pub take: Option<u32>,
    pub take_file: Option<String>,
    pub take_snapshot: Option<Take>,
    pub audio_identity: Option<String>,
    pub audio_available: bool,
    pub source: String,
    pub start: Option<f64>,
    pub end: Option<f64>,
    pub duration: Option<f64>,
    pub cut: Option<[f64; 2]>,
    pub overlap_cut: Option<f64>,
    pub mix: Mix,
    pub pause_ms: Option<i64>,
    pub words: Option<usize>,
    pub block_wpm: Option<f64>,
    pub speech_wpm: Option<f64>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub(crate) struct BaselineDiff {
    pub chapter: String,
    pub revision: u64,
    pub baseline: Option<ChapterBaseline>,
    pub current: Vec<BaselineRow>,
    pub changes: Vec<RowChange>,
    pub shifts: Vec<ShiftRange>,
    pub unavailable_audio: Vec<String>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub(crate) struct RowChange {
    pub block: String,
    pub kinds: Vec<String>,
    pub start_delta: Option<f64>,
    pub end_delta: Option<f64>,
    pub baseline_audio_available: bool,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub(crate) struct ShiftRange {
    pub first: String,
    pub last: String,
    pub count: usize,
    pub start_delta: f64,
    pub end_delta: f64,
}

#[derive(Clone, Debug)]
pub(crate) struct BaselineReference {
    pub take: Take,
    pub identity: String,
}

#[derive(Deserialize)]
pub(crate) struct PutBaseline {
    name: String,
    #[serde(default)]
    replace: bool,
    #[serde(default)]
    allow_missing: bool,
    expected_revision: u64,
}

fn response<T: Serialize>(status: StatusCode, result: Result<T, String>) -> Response {
    match result {
        Ok(value) => Json(value).into_response(),
        Err(error)
            if error.starts_with(crate::app::PROJECT_CHANGED)
                || error == "director_baseline_changed" =>
        {
            refuse(StatusCode::CONFLICT, "director_baseline_changed", error)
        }
        Err(error) if error == "director_baseline_exists" => {
            refuse(StatusCode::CONFLICT, "director_baseline_exists", error)
        }
        Err(error) => refuse(status, "director_baseline", error),
    }
}

fn paths(st: &AppState) -> SpeechPaths {
    SpeechPaths {
        repo_root: st.repo_root.clone(),
        workspace: st.workspace.clone(),
        voices_dir: st.voices_dir.clone(),
        models_root: st.models_root.clone(),
    }
}

pub(crate) async fn get(
    State(st): State<AppState>,
    AxPath((pid, chapter)): AxPath<(String, String)>,
) -> Response {
    let p = paths(&st);
    let revision = crate::app::revision(&pid);
    let result = tokio::task::spawn_blocking(move || -> Result<BaselineDiff, String> {
        let project = super::storage::load(&p.workspace, &pid)?;
        let fingerprint = director_review::fingerprint(&p, &pid, &project, &[])?;
        let scratch_dir = tempfile::tempdir().map_err(|e| e.to_string())?;
        let scratch = scratch_dir.path().join("decode.wav");
        let montage = review_montage::build(&p, &pid, &project, None, &scratch)?;
        let rows = current_rows(&project, &chapter, &montage, &p, &pid)?;
        let fresh = super::storage::load(&p.workspace, &pid)?;
        if crate::app::revision(&pid) != revision
            || director_review::fingerprint(&p, &pid, &fresh, &[])? != fingerprint
        {
            return Err("director_baseline_changed".into());
        }
        let baseline = refresh_baseline_audio(&p, &pid, &project, &chapter)?;
        Ok(compare(&chapter, revision, baseline, rows))
    })
    .await;
    match joined(result) {
        Ok(value) => response(StatusCode::INTERNAL_SERVER_ERROR, value),
        Err(error) => error,
    }
}

pub(crate) async fn put(
    State(st): State<AppState>,
    AxPath((pid, chapter)): AxPath<(String, String)>,
    Json(body): Json<PutBaseline>,
) -> Response {
    let p = paths(&st);
    let revision = crate::app::revision(&pid);
    if body.expected_revision != revision {
        return refuse(
            StatusCode::CONFLICT,
            "director_baseline_changed",
            format!(
                "expected revision {}, current revision {revision}",
                body.expected_revision
            ),
        );
    }
    let result = tokio::task::spawn_blocking(move || -> Result<BaselineDiff, String> {
        let project = super::storage::load(&p.workspace, &pid)?;
        if project.director_baselines.contains_key(&chapter) && !body.replace {
            return Err("director_baseline_exists".into());
        }
        let fingerprint = director_review::fingerprint(&p, &pid, &project, &[])?;
        let scratch_dir = tempfile::tempdir().map_err(|e| e.to_string())?;
        let scratch = scratch_dir.path().join("decode.wav");
        let montage = review_montage::build(&p, &pid, &project, None, &scratch)?;
        let snapshot = capture_with_montage(
            &p,
            &pid,
            &project,
            &chapter,
            body.name,
            body.allow_missing,
            &montage,
        )?;
        let rows = current_rows(&project, &chapter, &montage, &p, &pid)?;
        let fresh = super::storage::load(&p.workspace, &pid)?;
        if crate::app::revision(&pid) != revision
            || director_review::fingerprint(&p, &pid, &fresh, &[])? != fingerprint
        {
            return Err("director_baseline_changed".into());
        }
        let new_revision = super::storage::edit_checked(&p.workspace, &pid, |saved| {
            if crate::app::revision(&pid) != revision
                || director_review::fingerprint(&p, &pid, saved, &[])? != fingerprint
            {
                return Err("director_baseline_changed".into());
            }
            saved
                .director_baselines
                .insert(chapter.clone(), snapshot.clone());
            Ok(())
        })?;
        let _ = new_revision;
        let revision = crate::app::revision(&pid);
        Ok(compare(&chapter, revision, Some(snapshot), rows))
    })
    .await;
    match joined(result) {
        Ok(value) => response(StatusCode::INTERNAL_SERVER_ERROR, value),
        Err(error) => error,
    }
}

fn hash_file(path: &Path) -> Result<Option<String>, String> {
    match crate::setup::sha256_file(path, &cancelled) {
        Ok(Some(hash)) => Ok(Some(hash)),
        Ok(None) => Err(CANCELLED.into()),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(err) => Err(format!("{}: {err}", path.display())),
    }
}

fn clip_row(clip: &Clip<'_>, order: usize, identity: String) -> BaselineRow {
    let duration = review_montage::seconds(clip.end() - clip.start);
    let words = valid_words(clip);
    let (block_wpm, speech_wpm) = tempo(&words, duration);
    BaselineRow {
        block: clip.block.id.clone(),
        order,
        take: Some(clip.take.n),
        take_file: Some(clip.take.file.clone()),
        take_snapshot: Some(clip.take.clone()),
        audio_identity: Some(identity),
        audio_available: true,
        source: if words.is_empty() {
            "no_timing"
        } else {
            "measured"
        }
        .into(),
        start: Some(review_montage::seconds(clip.start)),
        end: Some(review_montage::seconds(clip.end())),
        duration: Some(duration),
        cut: clip.take.cut,
        overlap_cut: clip.cut.map(review_montage::seconds),
        mix: clip.block.mix,
        pause_ms: clip.block.pause_ms,
        words: Some(words.len()),
        block_wpm,
        speech_wpm,
    }
}

#[cfg(test)]
fn capture(
    paths: &SpeechPaths,
    pid: &str,
    project: &SpeechProject,
    chapter_id: &str,
    name: String,
    allow_missing: bool,
    scratch: &Path,
) -> Result<ChapterBaseline, String> {
    let montage = review_montage::build(paths, pid, project, None, scratch)?;
    capture_with_montage(
        paths,
        pid,
        project,
        chapter_id,
        name,
        allow_missing,
        &montage,
    )
}

fn capture_with_montage(
    paths: &SpeechPaths,
    pid: &str,
    project: &SpeechProject,
    chapter_id: &str,
    name: String,
    allow_missing: bool,
    montage: &Montage,
) -> Result<ChapterBaseline, String> {
    let (chapter_index, chapter) = project
        .chapters
        .iter()
        .enumerate()
        .find(|(_, c)| c.id == chapter_id)
        .ok_or_else(|| "unknown chapter".to_string())?;
    let clips: BTreeMap<_, _> = montage
        .clips
        .iter()
        .filter(|clip| clip.chapter == chapter_index)
        .map(|clip| (clip.block.id.as_str(), clip))
        .collect();
    let mut rows = Vec::with_capacity(chapter.blocks.len());
    for (order, block) in chapter.blocks.iter().enumerate() {
        if let Some(clip) = clips.get(block.id.as_str()) {
            let path = review_montage::take_path(paths, pid, clip.take)?;
            let identity = hash_file(&path)?
                .ok_or_else(|| format!("baseline audio unavailable for {}", block.id))?;
            rows.push(clip_row(clip, order, identity));
        } else {
            let candidate = block
                .active
                .and_then(|number| block.takes.iter().find(|take| take.n == number));
            let (take, file, identity, available) = if let Some(take) = candidate {
                let path = review_montage::take_path(paths, pid, take)?;
                let identity = hash_file(&path)?;
                if identity.is_none() && !allow_missing {
                    return Err(format!("baseline audio unavailable for {}", block.id));
                }
                (
                    Some(take.n),
                    Some(take.file.clone()),
                    identity.clone(),
                    identity.is_some(),
                )
            } else {
                (None, None, None, false)
            };
            let source = if block.hidden || project::says_nothing_in(project, block) {
                "skipped"
            } else if take.is_some() {
                "unavailable"
            } else {
                "unvoiced"
            };
            let take_snapshot = candidate.cloned();
            rows.push(BaselineRow {
                block: block.id.clone(),
                order,
                take,
                take_file: file,
                take_snapshot,
                audio_identity: identity,
                audio_available: available,
                source: source.into(),
                mix: block.mix,
                pause_ms: block.pause_ms,
                ..Default::default()
            });
        }
    }
    Ok(ChapterBaseline {
        schema: SCHEMA,
        chapter: chapter.id.clone(),
        name,
        title: chapter.title.clone(),
        created_at: project::now(),
        render_version: RENDER_VERSION,
        settings_fingerprint: director_review::digest(&project.settings)?,
        rows,
    })
}

fn row_change(
    before: Option<&BaselineRow>,
    after: Option<&BaselineRow>,
    reordered: bool,
) -> Option<RowChange> {
    let row = before.or(after)?;
    let mut kinds = Vec::new();
    match (before, after) {
        (None, Some(_)) => kinds.push("added".into()),
        (Some(_), None) => kinds.push("removed".into()),
        (Some(a), Some(b)) => {
            if reordered {
                kinds.push("reordered".into());
            }
            if a.take != b.take || a.audio_identity != b.audio_identity {
                kinds.push("take".into());
            }
            if a.pause_ms != b.pause_ms
                || a.overlap_cut != b.overlap_cut
                || a.cut != b.cut
                || a.mix != b.mix
            {
                kinds.push("montage".into());
            }
            if !same(a.duration, b.duration) {
                kinds.push("duration".into());
            }
            if !same(a.block_wpm, b.block_wpm)
                || !same(a.speech_wpm, b.speech_wpm)
                || a.words != b.words
            {
                kinds.push("tempo".into());
            }
            if a.source != b.source {
                kinds.push("status".into());
            }
        }
        _ => unreachable!(),
    }
    let start_delta = before
        .and_then(|a| a.start)
        .zip(after.and_then(|b| b.start))
        .map(|(a, b)| b - a);
    let end_delta = before
        .and_then(|a| a.end)
        .zip(after.and_then(|b| b.end))
        .map(|(a, b)| b - a);
    (!kinds.is_empty()
        || start_delta.is_some_and(|d| d.abs() > 0.0005)
        || end_delta.is_some_and(|d| d.abs() > 0.0005))
    .then(|| RowChange {
        block: row.block.clone(),
        kinds,
        start_delta,
        end_delta,
        baseline_audio_available: before.is_some_and(|r| r.audio_available),
    })
}

fn same(a: Option<f64>, b: Option<f64>) -> bool {
    match (a, b) {
        (Some(a), Some(b)) => (a - b).abs() <= 0.001,
        (None, None) => true,
        _ => false,
    }
}

pub(crate) fn compare(
    chapter: &str,
    revision: u64,
    baseline: Option<ChapterBaseline>,
    current: Vec<BaselineRow>,
) -> BaselineDiff {
    let mut changes = Vec::new();
    let mut shifts = Vec::new();
    let mut unavailable_audio = Vec::new();
    if let Some(old) = &baseline {
        let before: BTreeMap<_, _> = old
            .rows
            .iter()
            .map(|row| (row.block.as_str(), row))
            .collect();
        let after: BTreeMap<_, _> = current
            .iter()
            .map(|row| (row.block.as_str(), row))
            .collect();
        let common: HashSet<_> = before
            .keys()
            .filter(|id| after.contains_key(**id))
            .copied()
            .collect();
        let before_order: BTreeMap<_, _> = old
            .rows
            .iter()
            .filter(|row| common.contains(row.block.as_str()))
            .enumerate()
            .map(|(rank, row)| (row.block.as_str(), rank))
            .collect();
        let after_order: BTreeMap<_, _> = current
            .iter()
            .filter(|row| common.contains(row.block.as_str()))
            .enumerate()
            .map(|(rank, row)| (row.block.as_str(), rank))
            .collect();
        let mut seen = HashSet::new();
        let ids: Vec<_> = old
            .rows
            .iter()
            .map(|row| row.block.as_str())
            .chain(current.iter().map(|row| row.block.as_str()))
            .filter(|id| seen.insert(*id))
            .collect();
        let mut shift_run: Option<ShiftRange> = None;
        for id in ids {
            let reordered = before_order.get(id) != after_order.get(id);
            let change = row_change(before.get(id).copied(), after.get(id).copied(), reordered);
            if let Some(row) = before.get(id) {
                if row.audio_identity.is_some() && !row.audio_available {
                    unavailable_audio.push((*id).to_owned());
                }
            }
            if let Some(change) = change {
                let uniform_shift = change.kinds.is_empty()
                    && change
                        .start_delta
                        .zip(change.end_delta)
                        .is_some_and(|(a, b)| (a - b).abs() <= 0.001 && a.abs() > 0.0005);
                if uniform_shift {
                    let delta = change.start_delta.unwrap();
                    if let Some(run) = shift_run.as_mut().filter(|run| {
                        (run.start_delta - delta).abs() <= 0.001
                            && (run.end_delta - delta).abs() <= 0.001
                    }) {
                        run.last = change.block;
                        run.count += 1;
                    } else {
                        if let Some(run) = shift_run.take() {
                            shifts.push(run);
                        }
                        shift_run = Some(ShiftRange {
                            first: change.block.clone(),
                            last: change.block,
                            count: 1,
                            start_delta: delta,
                            end_delta: delta,
                        });
                    }
                } else {
                    if let Some(run) = shift_run.take() {
                        shifts.push(run);
                    }
                    changes.push(change);
                }
            } else if let Some(run) = shift_run.take() {
                shifts.push(run);
            }
        }
        if let Some(run) = shift_run {
            shifts.push(run);
        }
    }
    BaselineDiff {
        chapter: chapter.into(),
        revision,
        baseline,
        current,
        changes,
        shifts,
        unavailable_audio,
    }
}

fn refresh_baseline_audio(
    paths: &SpeechPaths,
    pid: &str,
    project: &SpeechProject,
    chapter: &str,
) -> Result<Option<ChapterBaseline>, String> {
    let Some(mut baseline) = project.director_baselines.get(chapter).cloned() else {
        return Ok(None);
    };
    for row in &mut baseline.rows {
        if row.audio_identity.is_some() {
            row.audio_available =
                baseline_reference(paths, pid, project, chapter, &row.block)?.is_some();
        }
    }
    Ok(Some(baseline))
}

pub(super) fn current_rows(
    project: &SpeechProject,
    chapter_id: &str,
    plan: &Montage,
    paths: &SpeechPaths,
    pid: &str,
) -> Result<Vec<BaselineRow>, String> {
    let (chapter_index, chapter) = project
        .chapters
        .iter()
        .enumerate()
        .find(|(_, c)| c.id == chapter_id)
        .ok_or_else(|| "unknown chapter".to_string())?;
    let clips: BTreeMap<_, _> = plan
        .clips
        .iter()
        .filter(|clip| clip.chapter == chapter_index)
        .map(|clip| (clip.block.id.as_str(), clip))
        .collect();
    let mut rows = Vec::with_capacity(chapter.blocks.len());
    for (order, block) in chapter.blocks.iter().enumerate() {
        if let Some(clip) = clips.get(block.id.as_str()) {
            let path = review_montage::take_path(paths, pid, clip.take)?;
            let identity = hash_file(&path)?;
            rows.push(if let Some(identity) = identity {
                clip_row(clip, order, identity)
            } else {
                let mut row = clip_row(clip, order, String::new());
                row.audio_identity = None;
                row.audio_available = false;
                row.source = "unavailable".into();
                row
            });
        } else {
            let take = block
                .active
                .and_then(|number| block.takes.iter().find(|take| take.n == number));
            let mut row = BaselineRow {
                block: block.id.clone(),
                order,
                mix: block.mix,
                pause_ms: block.pause_ms,
                source: if block.hidden || project::says_nothing_in(project, block) {
                    "skipped".into()
                } else if take.is_some() {
                    "unavailable".into()
                } else {
                    "unvoiced".into()
                },
                ..Default::default()
            };
            if let Some(take) = take {
                row.take = Some(take.n);
                row.take_file = Some(take.file.clone());
                row.take_snapshot = Some(take.clone());
                if let Some(identity) = hash_file(&review_montage::take_path(paths, pid, take)?)? {
                    row.audio_identity = Some(identity);
                    row.audio_available = true;
                }
            }
            rows.push(row);
        }
    }
    Ok(rows)
}

pub(crate) fn baseline_reference(
    paths: &SpeechPaths,
    pid: &str,
    project: &SpeechProject,
    chapter: &str,
    block: &str,
) -> Result<Option<BaselineReference>, String> {
    let Some(snapshot) = project.director_baselines.get(chapter) else {
        return Ok(None);
    };
    let Some(row) = snapshot.rows.iter().find(|row| row.block == block) else {
        return Ok(None);
    };
    let (Some(number), Some(file), Some(identity)) = (
        row.take,
        row.take_file.as_ref(),
        row.audio_identity.as_ref(),
    ) else {
        return Ok(None);
    };
    let take = if let Some(snapshot) = row
        .take_snapshot
        .as_ref()
        .filter(|take| take.n == number && take.file == *file)
    {
        snapshot.clone()
    } else {
        let Some(owner) = project.blocks().find(|item| item.id == block) else {
            return Ok(None);
        };
        let Some(take) = owner
            .takes
            .iter()
            .find(|take| take.n == number && take.file == *file)
        else {
            return Ok(None);
        };
        take.clone()
    };
    if hash_file(&review_montage::take_path(paths, pid, &take)?)?.as_ref() != Some(identity) {
        return Ok(None);
    }
    Ok(Some(BaselineReference {
        take,
        identity: identity.clone(),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::speech::project::{Block, Chapter};
    use axum::{
        Router,
        body::{Body, to_bytes},
        http::{Request, StatusCode},
        routing::get as route_get,
    };
    use tower::ServiceExt;

    fn row(block: &str, order: usize, start: f64, end: f64) -> BaselineRow {
        BaselineRow {
            block: block.into(),
            order,
            start: Some(start),
            end: Some(end),
            duration: Some(end - start),
            source: "measured".into(),
            audio_available: true,
            ..Default::default()
        }
    }

    #[test]
    fn compares_by_id_reports_edits_and_compacts_uniform_shift_ranges() {
        let mut old_a = row("a", 0, 0.0, 1.0);
        old_a.audio_identity = Some("old".into());
        let old = ChapterBaseline {
            chapter: "c".into(),
            rows: vec![old_a, row("b", 1, 1.2, 2.0), row("c", 2, 2.2, 3.0)],
            ..Default::default()
        };
        let mut a = row("a", 0, 0.0, 1.5);
        a.take = Some(2);
        a.audio_identity = Some("new".into());
        let now = vec![
            a,
            row("b", 1, 1.7, 2.5),
            row("c", 2, 2.7, 3.5),
            row("d", 3, 3.7, 4.0),
        ];
        let result = compare("c", 4, Some(old), now);
        assert!(result.changes.iter().any(|c| c.block == "a"
            && c.kinds.contains(&"take".into())
            && c.kinds.contains(&"duration".into())));
        assert_eq!(result.shifts.len(), 1);
        assert_eq!(
            (
                result.shifts[0].first.as_str(),
                result.shifts[0].last.as_str(),
                result.shifts[0].count
            ),
            ("b", "c", 2)
        );
        assert!(
            result
                .changes
                .iter()
                .any(|c| c.block == "d" && c.kinds == ["added"])
        );
        assert!(result.unavailable_audio.is_empty());
    }

    #[test]
    fn missing_old_audio_stays_explicit_and_does_not_create_fake_deltas() {
        let mut old = row("x", 0, 4.0, 5.0);
        old.audio_identity = Some("old".into());
        old.audio_available = false;
        let mut now = old.clone();
        now.audio_identity = None;
        now.audio_available = false;
        now.source = "unavailable".into();
        let result = compare(
            "c",
            1,
            Some(ChapterBaseline {
                chapter: "c".into(),
                rows: vec![old],
                ..Default::default()
            }),
            vec![now],
        );
        assert_eq!(result.unavailable_audio, ["x"]);
        assert!(
            result
                .changes
                .iter()
                .any(|c| c.block == "x" && c.kinds.contains(&"status".into()))
        );
    }

    #[test]
    fn saved_reference_availability_is_independent_of_the_active_take() {
        let root = tempfile::tempdir().unwrap();
        let paths = SpeechPaths {
            repo_root: root.path().to_path_buf(),
            workspace: root.path().join("workspace"),
            voices_dir: root.path().join("voices"),
            models_root: root.path().join("models"),
        };
        let pid = "pid";
        let reference = Take {
            n: 1,
            file: "old.wav".into(),
            ..Default::default()
        };
        let old_path = review_montage::take_path(&paths, pid, &reference).unwrap();
        std::fs::create_dir_all(old_path.parent().unwrap()).unwrap();
        std::fs::write(&old_path, b"old audio").unwrap();
        let identity = hash_file(&old_path).unwrap().unwrap();
        let active = Take {
            n: 2,
            file: "new.wav".into(),
            ..Default::default()
        };
        let mut project = SpeechProject::default();
        project.chapters.push(Chapter {
            id: "c".into(),
            blocks: vec![Block {
                id: "b".into(),
                active: Some(2),
                takes: vec![active],
                ..Default::default()
            }],
            ..Default::default()
        });
        let old_row = BaselineRow {
            block: "b".into(),
            take: Some(1),
            take_file: Some(reference.file.clone()),
            take_snapshot: Some(reference.clone()),
            audio_identity: Some(identity),
            audio_available: true,
            ..Default::default()
        };
        project.director_baselines.insert(
            "c".into(),
            ChapterBaseline {
                chapter: "c".into(),
                rows: vec![old_row],
                ..Default::default()
            },
        );
        assert!(
            baseline_reference(&paths, pid, &project, "c", "b")
                .unwrap()
                .is_some()
        );
        std::fs::remove_file(old_path).unwrap();
        assert!(
            baseline_reference(&paths, pid, &project, "c", "b")
                .unwrap()
                .is_none()
        );
    }

    #[test]
    fn insertion_does_not_mark_later_ids_reordered_but_a_swap_does() {
        let old = ChapterBaseline {
            chapter: "c".into(),
            rows: vec![
                row("a", 0, 0.0, 1.0),
                row("b", 1, 1.0, 2.0),
                row("c", 2, 2.0, 3.0),
            ],
            ..Default::default()
        };
        let inserted = compare(
            "c",
            1,
            Some(old.clone()),
            vec![
                row("a", 0, 0.0, 1.0),
                row("x", 1, 1.0, 1.5),
                row("b", 2, 1.5, 2.5),
                row("c", 3, 2.5, 3.5),
            ],
        );
        assert!(
            !inserted
                .changes
                .iter()
                .any(|change| change.block == "b" && change.kinds.contains(&"reordered".into()))
        );
        let swapped = compare(
            "c",
            1,
            Some(old),
            vec![
                row("a", 0, 0.0, 1.0),
                row("c", 1, 1.0, 2.0),
                row("b", 2, 2.0, 3.0),
            ],
        );
        assert!(
            swapped
                .changes
                .iter()
                .any(|change| change.block == "b" && change.kinds.contains(&"reordered".into()))
        );
        assert!(
            swapped
                .changes
                .iter()
                .any(|change| change.block == "c" && change.kinds.contains(&"reordered".into()))
        );
    }

    #[test]
    fn capture_requires_missing_audio_to_be_explicitly_allowed() {
        let root = tempfile::tempdir().unwrap();
        let paths = SpeechPaths {
            repo_root: root.path().to_path_buf(),
            workspace: root.path().join("workspace"),
            voices_dir: root.path().join("voices"),
            models_root: root.path().join("models"),
        };
        let mut project = SpeechProject::default();
        let mut block = Block {
            id: "b".into(),
            text: "spoken line".into(),
            active: Some(1),
            ..Default::default()
        };
        block.takes.push(Take {
            n: 1,
            file: "gone.wav".into(),
            ..Default::default()
        });
        project.chapters.push(Chapter {
            id: "c".into(),
            title: "Chapter".into(),
            blocks: vec![block],
        });
        let scratch = root.path().join("decode.wav");
        assert!(
            capture(
                &paths,
                "pid",
                &project,
                "c",
                "Baseline".into(),
                false,
                &scratch
            )
            .is_err()
        );
        let snapshot = capture(
            &paths,
            "pid",
            &project,
            "c",
            "Baseline".into(),
            true,
            &scratch,
        )
        .unwrap();
        assert_eq!(snapshot.rows[0].source, "unavailable");
        assert_eq!(snapshot.rows[0].take, Some(1));
        assert!(!snapshot.rows[0].audio_available);
        let missing = root.path().join("removed-after-capture.wav");
        std::fs::write(&missing, b"audio").unwrap();
        std::fs::remove_file(&missing).unwrap();
        assert_eq!(hash_file(&missing).unwrap(), None);
    }

    #[tokio::test]
    async fn http_baseline_response_is_unwrapped_and_revision_conflicts_are_rejected() {
        let root = tempfile::tempdir().unwrap();
        let state = AppState::new(root.path());
        let pid = crate::platform::ids::new_id();
        let chapter = "chapter-one";
        let mut project = SpeechProject::default();
        project.chapters.push(Chapter {
            id: chapter.into(),
            title: "First".into(),
            blocks: vec![Block {
                id: "line-one".into(),
                text: "A line".into(),
                ..Default::default()
            }],
        });
        super::super::storage::save(&state.workspace, &pid, &project).unwrap();
        let route = format!("/projects/{pid}/director-review/chapters/{chapter}/baseline");
        let app = Router::new()
            .route(
                "/projects/{pid}/director-review/chapters/{cid}/baseline",
                route_get(super::get).put(super::put),
            )
            .with_state(state.clone());
        let response = app
            .clone()
            .oneshot(Request::get(&route).body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let body: serde_json::Value =
            serde_json::from_slice(&to_bytes(response.into_body(), usize::MAX).await.unwrap())
                .unwrap();
        assert_eq!(body["revision"], crate::app::revision(&pid));
        assert!(body.get("Ok").is_none());

        let expected_revision = body["revision"].as_u64().unwrap();
        let make_put = |revision, replace| {
            Request::put(&route)
                .header("content-type", "application/json")
                .body(Body::from(
                    serde_json::json!({"name":"First pass","expected_revision":revision,"replace":replace})
                        .to_string(),
                ))
                .unwrap()
        };
        let response = app
            .clone()
            .oneshot(make_put(expected_revision, false))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let body: serde_json::Value =
            serde_json::from_slice(&to_bytes(response.into_body(), usize::MAX).await.unwrap())
                .unwrap();
        assert_eq!(body["revision"], expected_revision + 1);
        assert!(body.get("Ok").is_none());

        let stale = app
            .clone()
            .oneshot(make_put(expected_revision, false))
            .await
            .unwrap();
        assert_eq!(stale.status(), StatusCode::CONFLICT);
        let body: serde_json::Value =
            serde_json::from_slice(&to_bytes(stale.into_body(), usize::MAX).await.unwrap())
                .unwrap();
        assert_eq!(body["error"], "director_baseline_changed");
        let replacement = app
            .clone()
            .oneshot(make_put(expected_revision + 1, false))
            .await
            .unwrap();
        assert_eq!(replacement.status(), StatusCode::CONFLICT);
        let body: serde_json::Value =
            serde_json::from_slice(&to_bytes(replacement.into_body(), usize::MAX).await.unwrap())
                .unwrap();
        assert_eq!(body["error"], "director_baseline_exists");
        let replaced = app
            .oneshot(make_put(expected_revision + 1, true))
            .await
            .unwrap();
        assert_eq!(replaced.status(), StatusCode::OK);
    }
}
