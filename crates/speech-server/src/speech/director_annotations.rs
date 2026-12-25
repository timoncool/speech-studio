use std::collections::{BTreeMap, BTreeSet};

use axum::{
    extract::{Path as AxPath, State},
    http::StatusCode,
    response::{IntoResponse, Response},
    Json,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

use crate::{
    app::{refuse, AppState},
    speech::{
        jobs::SpeechPaths,
        project::{Block, SpeechProject, Take},
        storage,
    },
};

#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq)]
#[serde(default)]
pub(crate) struct DirectorAnnotations {
    pub marks: BTreeMap<String, TempoMark>,
    pub issues: BTreeMap<String, DirectorIssue>,
}

impl DirectorAnnotations {
    pub(crate) fn is_empty(&self) -> bool {
        self.marks.is_empty() && self.issues.is_empty()
    }
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(default)]
pub(crate) struct TempoMark {
    pub id: String,
    pub chapter: String,
    pub start_block: String,
    pub end_block: String,
    pub kind: String,
    pub comment: String,
    pub min_wpm: Option<f64>,
    pub max_wpm: Option<f64>,
    pub reference_block: Option<String>,
    pub reference_take: Option<u32>,
    pub join_left: Option<String>,
    pub join_right: Option<String>,
    pub invalid_reason: Option<String>,
}

impl Default for TempoMark {
    fn default() -> Self {
        Self {
            id: String::new(),
            chapter: String::new(),
            start_block: String::new(),
            end_block: String::new(),
            kind: "note".into(),
            comment: String::new(),
            min_wpm: None,
            max_wpm: None,
            reference_block: None,
            reference_take: None,
            join_left: None,
            join_right: None,
            invalid_reason: None,
        }
    }
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(default)]
pub(crate) struct DirectorIssue {
    pub id: String,
    pub fingerprint: String,
    pub kind: String,
    pub rule: String,
    pub blocks: Vec<String>,
    pub chapter: String,
    pub speaker: String,
    pub status: String,
    pub remark: String,
    pub first_seen: u64,
    pub last_seen: u64,
    pub details: Value,
    pub history: Vec<IssueHistory>,
}

impl Default for DirectorIssue {
    fn default() -> Self {
        Self {
            id: String::new(),
            fingerprint: String::new(),
            kind: String::new(),
            rule: String::new(),
            blocks: Vec::new(),
            chapter: String::new(),
            speaker: String::new(),
            status: "open".into(),
            remark: String::new(),
            first_seen: 0,
            last_seen: 0,
            details: Value::Null,
            history: Vec::new(),
        }
    }
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(default)]
pub(crate) struct IssueHistory {
    pub status: String,
    pub fingerprint: String,
    pub remark: String,
    pub at: u64,
}

impl Default for IssueHistory {
    fn default() -> Self {
        Self {
            status: String::new(),
            fingerprint: String::new(),
            remark: String::new(),
            at: 0,
        }
    }
}

#[derive(Deserialize)]
pub(crate) struct IssueDecision {
    pub status: String,
    #[serde(default)]
    pub remark: String,
    pub expected_fingerprint: String,
}

fn now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

fn digest(value: &impl Serialize) -> Result<String, String> {
    let mut value = serde_json::to_value(value).map_err(|error| error.to_string())?;
    value.sort_all_objects();
    Ok(
        Sha256::digest(serde_json::to_vec(&value).map_err(|error| error.to_string())?)
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect(),
    )
}

fn string(value: &Value, key: &str) -> String {
    value
        .get(key)
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned()
}
fn bool(value: &Value, key: &str) -> bool {
    value.get(key).and_then(Value::as_bool).unwrap_or(false)
}

fn fingerprint_evidence(value: &Value) -> Value {
    match value {
        Value::Object(object) => Value::Object(
            object
                .iter()
                .map(|(key, value)| {
                    if matches!(key.as_str(), "gap" | "word_gap") {
                        let rounded = value
                            .as_f64()
                            .map(|number| (number * 1000.0).round() / 1000.0)
                            .map(Value::from)
                            .unwrap_or_else(|| fingerprint_evidence(value));
                        (key.clone(), rounded)
                    } else {
                        (key.clone(), fingerprint_evidence(value))
                    }
                })
                .collect(),
        ),
        Value::Array(items) => Value::Array(items.iter().map(fingerprint_evidence).collect()),
        _ => value.clone(),
    }
}

fn observed(
    kind: &str,
    rule: &str,
    blocks: Vec<String>,
    chapter: String,
    speaker: String,
    evidence: Value,
    take_hashes: &BTreeMap<String, String>,
) -> Result<DirectorIssue, String> {
    let id = format!("{}-{}", rule, &digest(&(kind, rule, &blocks))?[..24]);
    let hashes: Vec<_> = blocks
        .iter()
        .map(|block| (block, take_hashes.get(block)))
        .collect();
    let stable_evidence = fingerprint_evidence(&evidence);
    let fingerprint = digest(&(kind, rule, &blocks, &hashes, stable_evidence))?;
    Ok(DirectorIssue {
        id,
        fingerprint,
        kind: kind.into(),
        rule: rule.into(),
        blocks,
        chapter,
        speaker,
        status: "open".into(),
        remark: String::new(),
        first_seen: now(),
        last_seen: now(),
        details: evidence,
        history: Vec::new(),
    })
}

fn position(issue: &DirectorIssue, rows: &[Value], joins: &[(usize, Value)]) -> Value {
    if issue.kind == "join" {
        joins
            .iter()
            .find(|(_, join)| {
                string(join, "left") == issue.blocks[0] && string(join, "right") == issue.blocks[1]
            })
            .map(|(_, join)| json!({"time":join.get("time")}))
            .unwrap_or(Value::Null)
    } else {
        rows.iter()
            .find(|row| string(row, "block") == issue.blocks[0])
            .map(|row| json!({"start":row.get("start"),"end":row.get("end")}))
            .unwrap_or(Value::Null)
    }
}

fn add_row_issues(
    project: &SpeechProject,
    rows: &[Value],
    take_hashes: &BTreeMap<String, String>,
    threshold: f64,
) -> Result<Vec<DirectorIssue>, String> {
    let mut issues = Vec::new();
    for row in rows {
        let block = string(row, "block");
        if block.is_empty() {
            continue;
        }
        let chapter = string(row, "chapter");
        for (key, kind) in [("tempo_warning", "tempo"), ("qc_warning", "qc")] {
            if !bool(row, key) {
                continue;
            }
            let context = local_context(project, &[block.as_str()], take_hashes);
            let evidence = match kind {
                "tempo" => {
                    json!({"deviation_pct":row.get("deviation_pct"),"block_wpm":row.get("block_wpm"),"baseline_wpm":row.get("baseline_wpm"),"threshold":threshold,"take":row.get("take"),"local_context":context})
                }
                _ => json!({"qc_warning":true,"take":row.get("take"),"local_context":context}),
            };
            issues.push(observed(
                kind,
                kind,
                vec![block.clone()],
                chapter.clone(),
                string(row, "speaker"),
                evidence,
                take_hashes,
            )?);
        }
    }
    Ok(issues)
}

fn add_join_issues(
    project: &SpeechProject,
    joins: &[(usize, Value)],
    take_hashes: &BTreeMap<String, String>,
) -> Result<Vec<DirectorIssue>, String> {
    let mut issues = Vec::new();
    for (_, join) in joins {
        let left = string(join, "left");
        let right = string(join, "right");
        if left.is_empty() || right.is_empty() {
            continue;
        }
        let transition = string(join, "kind");
        if transition != "pause" && transition != "overlap" {
            continue;
        }
        let base_rule = if transition == "overlap" {
            "join_overlap"
        } else {
            "join_pause"
        };
        let jev_choice = join
            .get("jev")
            .and_then(|jev| jev.pointer("/answer/answers"))
            .and_then(Value::as_object)
            .and_then(|answers| answers.values().find_map(|answer| answer.get("choice")))
            .and_then(Value::as_str)
            .unwrap_or("");
        let jev_problem = jev_choice.contains("неестественно длинная пауза")
            || jev_choice.contains("резкий обрыв или нахлёст")
            || jev_choice.contains("unnatural")
            || jev_choice.contains("abrupt");
        let jev_natural = jev_choice.contains("естественный переход")
            || jev_choice.contains("natural")
            || jev_choice.contains("smooth");
        let previous_jev = project.director_annotations.issues.values().find(|item| {
            item.kind == "join"
                && item.status != "closed"
                && item.rule == format!("{base_rule}_jev")
                && item.blocks == [left.clone(), right.clone()]
                && item.details.get("source").and_then(Value::as_str) == Some("jev")
        });
        let mut sources = Vec::new();
        if bool(join, "warning") {
            sources.push(("heuristic", format!("{base_rule}_heuristic")));
        }
        if join.pointer("/pace/warning").and_then(Value::as_bool) == Some(true) {
            sources.push(("heuristic", "join_pace".into()));
        }
        if jev_problem {
            sources.push(("jev", format!("{base_rule}_jev")));
        } else if previous_jev.is_some() && !jev_natural {
            sources.push(("jev", format!("{base_rule}_jev")));
        }
        if sources.is_empty() {
            continue;
        }
        let context = local_context(project, &[left.as_str(), right.as_str()], take_hashes);
        let chapter = project
            .chapters
            .iter()
            .find(|chapter| chapter.blocks.iter().any(|block| block.id == left))
            .map(|chapter| chapter.id.clone())
            .unwrap_or_default();
        let speaker = project
            .blocks()
            .find(|block| block.id == left)
            .map(|block| block.speaker.clone())
            .unwrap_or_default();
        for (source, rule) in sources {
            let choice = if source == "jev" && jev_problem {
                Some(Value::String(jev_choice.to_owned()))
            } else if source == "jev" && previous_jev.is_some() && !jev_natural {
                previous_jev
                    .and_then(|issue| issue.details.get("jev_choice"))
                    .cloned()
                    .filter(|value| !value.is_null())
            } else {
                None
            };
            let evidence = if rule == "join_pace" {
                json!({"pace":join.get("pace"),"source":source,"local_context":context})
            } else {
                json!({"kind":join.get("kind"),"gap":join.get("gap"),"word_gap":join.get("word_gap"),"explicit_pause_ms":join.get("explicit_pause_ms"),"complex":join.get("complex"),"unchecked":join.get("unchecked"),"source":source,"jev_choice":choice,"local_context":context})
            };
            issues.push(observed(
                "join",
                &rule,
                vec![left.clone(), right.clone()],
                chapter.clone(),
                speaker.clone(),
                evidence,
                take_hashes,
            )?);
        }
    }
    Ok(issues)
}

fn local_context(
    project: &SpeechProject,
    blocks: &[&str],
    take_hashes: &BTreeMap<String, String>,
) -> Vec<Value> {
    blocks.iter().filter_map(|id| project.blocks().find(|block| block.id == **id).map(|block| {
        let active = block.active.and_then(|n| block.takes.iter().find(|take| take.n == n));
        json!({
            "block":block.id,"active_take":block.active,"take_file":active.map(|take| &take.file),"take_content":take_hashes.get(&block.id),
            "cut":active.and_then(|take| take.cut),"mix":block.mix,"pause_ms":block.pause_ms,"cut_previous":block.cut_previous,
            "fx":if block.fx.is_empty() { project.cast_fx.get(&block.speaker) } else { Some(&block.fx) },
            "speaker":block.speaker,"voice":block.voice,"engine":block.engine,"lang":block.lang,"params":block.params,
            "timeline":project.settings.timeline,"tidy_pauses":project.settings.tidy_pauses,"pause_same_ms":project.settings.pause_same_ms,
            "pause_switch_ms":project.settings.pause_switch_ms,"lead_into_silence":project.settings.lead_into_silence,"breaths":project.settings.breaths
        })
    })).collect()
}

fn history(issue: &mut DirectorIssue) {
    issue.history.push(IssueHistory {
        status: issue.status.clone(),
        fingerprint: issue.fingerprint.clone(),
        remark: issue.remark.clone(),
        at: now(),
    });
}

/// Reconcile only durable review state. `full` is false for chapter/block-scoped analyses, which cannot close unseen issues.
pub(super) fn reconcile(
    _paths: &SpeechPaths,
    _pid: &str,
    project: &mut SpeechProject,
    rows: &mut [Value],
    joins: &mut [(usize, Value)],
    take_hashes: &BTreeMap<String, String>,
    full: bool,
    chapter: Option<&str>,
    threshold: f64,
) -> Result<(Value, bool), String> {
    let mut seen = BTreeSet::new();
    let mut current = add_row_issues(project, rows, take_hashes, threshold)?;
    current.extend(add_join_issues(project, joins, take_hashes)?);
    let mut changed = false;
    for mut issue in current {
        issue.details["position"] = position(&issue, rows, joins);
        seen.insert(issue.id.clone());
        if let Some(saved) = project.director_annotations.issues.get_mut(&issue.id) {
            if saved.fingerprint != issue.fingerprint {
                history(saved);
                saved.fingerprint = issue.fingerprint.clone();
                saved.kind = issue.kind.clone();
                saved.rule = issue.rule.clone();
                saved.blocks = issue.blocks.clone();
                saved.chapter = issue.chapter.clone();
                saved.speaker = issue.speaker.clone();
                saved.details = issue.details.clone();
                saved.status = "needs_review".into();
                saved.last_seen = now();
                changed = true;
            } else {
                if saved.status == "closed" {
                    history(saved);
                    saved.status = "open".into();
                    changed = true;
                }
                if saved.details != issue.details {
                    saved.details = issue.details.clone();
                    saved.last_seen = now();
                    changed = true;
                }
            }
            issue = saved.clone();
        } else {
            project
                .director_annotations
                .issues
                .insert(issue.id.clone(), issue.clone());
            changed = true;
        }
        if issue.kind == "tempo" || issue.kind == "qc" {
            if let Some(row) = rows
                .iter_mut()
                .find(|row| string(row, "block") == issue.blocks[0])
            {
                let mut ids = row
                    .get("issue_ids")
                    .and_then(Value::as_array)
                    .cloned()
                    .unwrap_or_default();
                if !ids.contains(&json!(issue.id)) {
                    ids.push(json!(issue.id));
                }
                row["issue_ids"] = json!(ids);
            }
        }
        if issue.kind == "join" {
            if let Some((_, join)) = joins.iter_mut().find(|(_, join)| {
                string(join, "left") == issue.blocks[0] && string(join, "right") == issue.blocks[1]
            }) {
                let mut ids = join
                    .get("issue_ids")
                    .and_then(Value::as_array)
                    .cloned()
                    .unwrap_or_default();
                if !ids.contains(&json!(issue.id)) {
                    ids.push(json!(issue.id));
                }
                join["issue_ids"] = json!(ids);
            }
        }
    }
    if full {
        for (id, issue) in &mut project.director_annotations.issues {
            if !seen.contains(id)
                && issue.status != "closed"
                && chapter.is_none_or(|chapter| issue.chapter == chapter)
            {
                history(issue);
                issue.status = "closed".into();
                issue.last_seen = now();
                changed = true;
            }
        }
    }
    Ok((annotations_json(project), changed))
}

pub(super) fn annotations_json(project: &SpeechProject) -> Value {
    let marks: Vec<_> = project
        .director_annotations
        .marks
        .values()
        .cloned()
        .map(|mut mark| {
            mark.invalid_reason = mark_invalid_reason(project, &mark);
            mark
        })
        .collect();
    let issues: Vec<_> = project
        .director_annotations
        .issues
        .values()
        .cloned()
        .collect();
    json!({"marks":marks,"issues":issues})
}

fn mark_invalid_reason(project: &SpeechProject, mark: &TempoMark) -> Option<String> {
    let (Some((chapter, start)), Some((end_chapter, end))) = (
        block_position(project, &mark.start_block),
        block_position(project, &mark.end_block),
    ) else {
        return Some("boundary_missing".into());
    };
    if chapter != mark.chapter || end_chapter != mark.chapter || start > end {
        return Some("boundary_changed".into());
    }
    if let (Some(block), Some(take)) = (&mark.reference_block, mark.reference_take) {
        let valid = project
            .blocks()
            .find(|item| item.id == *block)
            .is_some_and(|item| {
                item.approved_take == Some(take)
                    && item
                        .takes
                        .iter()
                        .find(|entry| entry.n == take)
                        .and_then(|entry| entry.qc.as_ref())
                        .is_some_and(|qc| {
                            qc.timed.iter().any(|(word, start, end)| {
                                !word.trim().is_empty() && *start >= 0.0 && *end > *start
                            })
                        })
            });
        if !valid {
            return Some("reference_changed".into());
        }
    } else if mark.reference_block.is_some() || mark.reference_take.is_some() {
        return Some("reference_changed".into());
    }
    if mark.kind == "pause_before_climax" && (mark.join_left.is_none() || mark.join_right.is_none())
    {
        return Some("join_required".into());
    }
    if let (Some(left), Some(right)) = (&mark.join_left, &mark.join_right) {
        let left_pos = block_position(project, left);
        let right_pos = block_position(project, right);
        let adjacent = left_pos.zip(right_pos).is_some_and(
            |((left_chapter, left_index), (right_chapter, right_index))| {
                left_chapter == mark.chapter
                    && right_chapter == mark.chapter
                    && right_index == left_index + 1
                    && start <= left_index
                    && right_index <= end
            },
        );
        if !adjacent {
            return Some("join_changed".into());
        }
    } else if mark.join_left.is_some() || mark.join_right.is_some() {
        return Some("join_changed".into());
    }
    None
}

pub(super) fn reference_takes(project: &SpeechProject) -> Vec<(&Block, &Take)> {
    project
        .director_annotations
        .marks
        .values()
        .filter_map(|mark| {
            mark.reference_block
                .as_ref()
                .zip(mark.reference_take)
                .and_then(|(block_id, take_no)| {
                    project
                        .blocks()
                        .find(|block| block.id == *block_id)
                        .and_then(|block| {
                            (block.approved_take == Some(take_no))
                                .then(|| {
                                    block
                                        .takes
                                        .iter()
                                        .find(|take| take.n == take_no)
                                        .map(|take| (block, take))
                                })
                                .flatten()
                        })
                })
        })
        .collect()
}

pub(super) fn apply_marks(
    project: &SpeechProject,
    rows: &mut [Value],
    joins: &mut [(usize, Value)],
    approved_tempi: &BTreeMap<(String, u32), f64>,
    threshold: f64,
) {
    let mut positions = BTreeMap::<String, (String, usize)>::new();
    for chapter in &project.chapters {
        for (index, block) in chapter.blocks.iter().enumerate() {
            positions.insert(block.id.clone(), (chapter.id.clone(), index));
        }
    }
    for mark in project.director_annotations.marks.values() {
        if mark_invalid_reason(project, mark).is_some() {
            continue;
        }
        let Some((chapter_id, start)) = positions.get(&mark.start_block) else {
            continue;
        };
        let Some((end_chapter, end)) = positions.get(&mark.end_block) else {
            continue;
        };
        if chapter_id != &mark.chapter || end_chapter != chapter_id || start > end {
            continue;
        }
        let reference = mark
            .reference_block
            .as_ref()
            .zip(mark.reference_take)
            .and_then(|(block, take)| approved_tempi.get(&(block.clone(), take)))
            .copied();
        let has_target = mark.min_wpm.is_some() || mark.max_wpm.is_some() || reference.is_some();
        for row in rows.iter_mut().filter(|row| {
            let id = string(row, "block");
            positions.get(&id).is_some_and(|(chapter, index)| {
                chapter == chapter_id && start <= index && index <= end
            })
        }) {
            row["tempo_mark_id"] = json!(mark.id);
            row["tempo_mark_kind"] = json!(mark.kind);
            row["tempo_mark_comment"] = json!(mark.comment);
            row["tempo_expected"] = json!(!has_target);
            let expected_min = mark
                .min_wpm
                .or_else(|| reference.map(|pace| pace * (1.0 - threshold / 100.0)));
            let expected_max = mark
                .max_wpm
                .or_else(|| reference.map(|pace| pace * (1.0 + threshold / 100.0)));
            if let (Some(min), Some(max)) = (expected_min, expected_max) {
                row["expected_min_wpm"] = json!(min);
                row["expected_max_wpm"] = json!(max);
            }
            if let (Some(pace), true) = (row.get("block_wpm").and_then(Value::as_f64), has_target) {
                let outside = expected_min.is_some_and(|min| pace < min)
                    || expected_max.is_some_and(|max| pace > max);
                row["tempo_warning"] = json!(outside);
                if let Some(reference) = reference {
                    row["baseline_wpm"] = json!(reference);
                }
            } else if !has_target {
                row["tempo_warning"] = json!(false);
            }
        }
        if mark.kind == "pause_before_climax" {
            for (_, join) in joins.iter_mut() {
                if string(join, "left") == mark.join_left.as_deref().unwrap_or_default()
                    && string(join, "right") == mark.join_right.as_deref().unwrap_or_default()
                {
                    join["intentional_pause"] = json!(true);
                    join["tempo_mark_id"] = json!(mark.id);
                    join["warning"] = json!(false);
                }
            }
        }
    }
}

fn block_position<'a>(project: &'a SpeechProject, block: &str) -> Option<(&'a str, usize)> {
    project.chapters.iter().find_map(|chapter| {
        chapter
            .blocks
            .iter()
            .position(|item| item.id == block)
            .map(|index| (chapter.id.as_str(), index))
    })
}

pub(super) fn validate_mark(project: &SpeechProject, candidate: &TempoMark) -> Result<(), String> {
    if candidate.id.is_empty()
        || !["slow_down", "build", "pause_before_climax", "note"].contains(&candidate.kind.as_str())
        || candidate.min_wpm.is_some_and(|n| !n.is_finite() || n < 0.0)
        || candidate.max_wpm.is_some_and(|n| !n.is_finite() || n < 0.0)
        || candidate
            .min_wpm
            .zip(candidate.max_wpm)
            .is_some_and(|(min, max)| min > max)
    {
        return Err(t!("director-annotations-mark-invalid"));
    }
    let (Some((start_chapter, start)), Some((end_chapter, end))) = (
        block_position(project, &candidate.start_block),
        block_position(project, &candidate.end_block),
    ) else {
        return Err(t!("director-annotations-mark-invalid"));
    };
    if start_chapter != candidate.chapter || end_chapter != candidate.chapter || start > end {
        return Err(t!("director-annotations-mark-invalid"));
    }
    if let (Some(block), Some(take)) = (&candidate.reference_block, candidate.reference_take) {
        let valid = project
            .blocks()
            .find(|item| item.id == *block)
            .is_some_and(|item| {
                item.approved_take == Some(take)
                    && item
                        .takes
                        .iter()
                        .find(|entry| entry.n == take)
                        .and_then(|entry| entry.qc.as_ref())
                        .is_some_and(|qc| {
                            qc.timed.iter().any(|(word, start, end)| {
                                !word.trim().is_empty() && *start >= 0.0 && *end > *start
                            })
                        })
            });
        if !valid {
            return Err(t!("director-annotations-reference-invalid"));
        }
    } else if candidate.reference_block.is_some() || candidate.reference_take.is_some() {
        return Err(t!("director-annotations-reference-invalid"));
    }
    if candidate.kind == "pause_before_climax"
        && (candidate.join_left.is_none() || candidate.join_right.is_none())
    {
        return Err(t!("director-annotations-join-invalid"));
    }
    if let (Some(left), Some(right)) = (&candidate.join_left, &candidate.join_right) {
        let left_pos = block_position(project, left);
        let right_pos = block_position(project, right);
        let valid = left_pos
            .zip(right_pos)
            .is_some_and(|((a_chapter, a), (b_chapter, b))| {
                a_chapter == candidate.chapter
                    && b_chapter == candidate.chapter
                    && b == a + 1
                    && start <= a
                    && b <= end
            });
        if !valid {
            return Err(t!("director-annotations-join-invalid"));
        }
    } else if candidate.join_left.is_some() || candidate.join_right.is_some() {
        return Err(t!("director-annotations-join-invalid"));
    }
    for mark in project
        .director_annotations
        .marks
        .values()
        .filter(|mark| mark.id != candidate.id)
    {
        if mark.chapter != candidate.chapter {
            continue;
        }
        let (Some((_, a)), Some((_, b))) = (
            block_position(project, &mark.start_block),
            block_position(project, &mark.end_block),
        ) else {
            continue;
        };
        let existing_compares =
            mark.min_wpm.is_some() || mark.max_wpm.is_some() || mark.reference_block.is_some();
        let candidate_compares = candidate.min_wpm.is_some()
            || candidate.max_wpm.is_some()
            || candidate.reference_block.is_some();
        if existing_compares && candidate_compares && start <= b && a <= end {
            return Err(t!("director-annotations-mark-overlap"));
        }
    }
    Ok(())
}

pub(crate) async fn put_mark(
    State(st): State<AppState>,
    AxPath((pid, mark_id)): AxPath<(String, String)>,
    Json(mut mark): Json<TempoMark>,
) -> Response {
    let path = SpeechPaths {
        repo_root: st.repo_root.clone(),
        workspace: st.workspace.clone(),
        voices_dir: st.voices_dir.clone(),
        models_root: st.models_root.clone(),
    };
    if mark.id != mark_id {
        return refuse(
            StatusCode::BAD_REQUEST,
            "director_annotations",
            t!("director-annotations-mark-invalid"),
        );
    }
    match storage::edit_checked(&path.workspace, &pid, |project| {
        validate_mark(project, &mark)?;
        mark.invalid_reason = None;
        project
            .director_annotations
            .marks
            .insert(mark.id.clone(), mark.clone());
        Ok(annotations_json(project))
    }) {
        Ok(value) => Json(value).into_response(),
        Err(error) => refuse(StatusCode::BAD_REQUEST, "director_annotations", error),
    }
}

pub(crate) async fn delete_mark(
    State(st): State<AppState>,
    AxPath((pid, mark_id)): AxPath<(String, String)>,
) -> Response {
    match storage::edit_checked(&st.workspace, &pid, |project| {
        project.director_annotations.marks.remove(&mark_id);
        Ok(annotations_json(project))
    }) {
        Ok(value) => Json(value).into_response(),
        Err(error) => refuse(StatusCode::BAD_REQUEST, "director_annotations", error),
    }
}

pub(crate) async fn put_issue(
    State(st): State<AppState>,
    AxPath((pid, issue_id)): AxPath<(String, String)>,
    Json(request): Json<IssueDecision>,
) -> Response {
    let path = SpeechPaths {
        repo_root: st.repo_root.clone(),
        workspace: st.workspace.clone(),
        voices_dir: st.voices_dir.clone(),
        models_root: st.models_root.clone(),
    };
    match storage::edit_checked(&path.workspace, &pid, |project| {
        if !super::director_review::report_is_current(&path, &pid, project)? {
            return Err(t!("director-review-changed"));
        }
        let issue = project
            .director_annotations
            .issues
            .get_mut(&issue_id)
            .ok_or_else(|| t!("director-annotations-issue-missing"))?;
        if issue.fingerprint != request.expected_fingerprint {
            return Err(t!("director-review-changed"));
        }
        if !["open", "accepted", "fix"].contains(&request.status.as_str()) {
            return Err(t!("director-annotations-status-invalid"));
        }
        history(issue);
        issue.status = request.status.clone();
        issue.remark = request.remark.trim().to_owned();
        Ok(annotations_json(project))
    }) {
        Ok(value) => Json(value).into_response(),
        Err(error) if error == t!("director-review-changed") => {
            refuse(StatusCode::CONFLICT, "director_review_changed", error)
        }
        Err(error) => refuse(StatusCode::BAD_REQUEST, "director_annotations", error),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::speech::project::from_text;

    #[test]
    fn repeated_fingerprint_keeps_decision_and_content_change_requests_review() {
        let mut project = from_text("test", "One. Two.", "Narrator");
        let block = project.chapters[0].blocks[0].id.clone();
        let mut row = json!({"block":block,"chapter":project.chapters[0].id,"tempo_warning":true,"qc_warning":false,"deviation_pct":25.0,"block_wpm":100.0,"baseline_wpm":80.0,"take":1});
        let mut rows = vec![row.clone()];
        let mut joins = vec![];
        let mut hashes = BTreeMap::from([(block.clone(), "audio-a".to_string())]);
        let (_, changed) = reconcile(
            &SpeechPaths {
                repo_root: Default::default(),
                workspace: Default::default(),
                voices_dir: Default::default(),
                models_root: Default::default(),
            },
            "p",
            &mut project,
            &mut rows,
            &mut joins,
            &hashes,
            false,
            None,
            20.0,
        )
        .unwrap();
        assert!(changed);
        let id = rows[0]["issue_ids"][0].as_str().unwrap().to_string();
        let issue = project.director_annotations.issues.get_mut(&id).unwrap();
        issue.status = "accepted".into();
        issue.remark = "intentional".into();
        let previous_fingerprint = issue.fingerprint.clone();
        let (_, changed) = reconcile(
            &SpeechPaths {
                repo_root: Default::default(),
                workspace: Default::default(),
                voices_dir: Default::default(),
                models_root: Default::default(),
            },
            "p",
            &mut project,
            &mut rows,
            &mut joins,
            &hashes,
            false,
            None,
            20.0,
        )
        .unwrap();
        assert!(!changed, "identical reports do not create history churn");
        row["start"] = json!(99.0);
        rows[0] = row.clone();
        let (_, changed) = reconcile(
            &SpeechPaths {
                repo_root: Default::default(),
                workspace: Default::default(),
                voices_dir: Default::default(),
                models_root: Default::default(),
            },
            "p",
            &mut project,
            &mut rows,
            &mut joins,
            &hashes,
            false,
            None,
            20.0,
        )
        .unwrap();
        assert!(changed, "the queue refreshes its display position");
        assert_eq!(project.director_annotations.issues[&id].status, "accepted");
        assert_eq!(
            project.director_annotations.issues[&id].fingerprint,
            previous_fingerprint
        );
        assert_eq!(
            project.director_annotations.issues[&id].history.len(),
            0,
            "a position-only update does not create decision history"
        );
        row["take"] = json!(2);
        rows[0] = row.clone();
        let (_, changed) = reconcile(
            &SpeechPaths {
                repo_root: Default::default(),
                workspace: Default::default(),
                voices_dir: Default::default(),
                models_root: Default::default(),
            },
            "p",
            &mut project,
            &mut rows,
            &mut joins,
            &hashes,
            false,
            None,
            20.0,
        )
        .unwrap();
        assert!(
            changed,
            "a new take ID invalidates an issue with identical audio bytes"
        );
        assert_eq!(
            project.director_annotations.issues[&id].status,
            "needs_review"
        );
        assert_eq!(
            project.director_annotations.issues[&id].remark,
            "intentional"
        );
        hashes.insert(block, "audio-b".into());
        let (_, changed) = reconcile(
            &SpeechPaths {
                repo_root: Default::default(),
                workspace: Default::default(),
                voices_dir: Default::default(),
                models_root: Default::default(),
            },
            "p",
            &mut project,
            &mut rows,
            &mut joins,
            &hashes,
            false,
            None,
            20.0,
        )
        .unwrap();
        assert!(changed);
        assert_eq!(
            project.director_annotations.issues[&id].status,
            "needs_review"
        );
        assert_eq!(
            project.director_annotations.issues[&id].remark,
            "intentional"
        );
        rows.clear();
        let (_, changed) = reconcile(
            &SpeechPaths {
                repo_root: Default::default(),
                workspace: Default::default(),
                voices_dir: Default::default(),
                models_root: Default::default(),
            },
            "p",
            &mut project,
            &mut rows,
            &mut joins,
            &hashes,
            true,
            None,
            20.0,
        )
        .unwrap();
        assert!(changed);
        assert_eq!(project.director_annotations.issues[&id].status, "closed");
        assert!(!project.director_annotations.issues[&id].history.is_empty());
    }

    #[test]
    fn marks_override_baseline_and_flag_only_the_selected_pause_join() {
        let mut project = from_text("test", "One. Two.", "Narrator");
        project.chapters[0].blocks.push(Block {
            id: "second".into(),
            speaker: "Narrator".into(),
            text: "Two".into(),
            ..Default::default()
        });
        let chapter = project.chapters[0].id.clone();
        let left = project.chapters[0].blocks[0].id.clone();
        let right = project.chapters[0].blocks[1].id.clone();
        project.director_annotations.marks.insert(
            "m".into(),
            TempoMark {
                id: "m".into(),
                chapter,
                start_block: left.clone(),
                end_block: right.clone(),
                kind: "pause_before_climax".into(),
                min_wpm: Some(60.0),
                max_wpm: Some(90.0),
                comment: "pause".into(),
                join_left: Some(left.clone()),
                join_right: Some(right.clone()),
                ..Default::default()
            },
        );
        let mut rows = vec![
            json!({"block":left,"block_wpm":100.0,"baseline_wpm":50.0,"tempo_warning":true}),
            json!({"block":right,"block_wpm":70.0,"tempo_warning":false}),
        ];
        let mut joins = vec![(0, json!({"left":left,"right":right,"warning":true}))];
        apply_marks(&project, &mut rows, &mut joins, &BTreeMap::new(), 20.0);
        assert_eq!(rows[0]["tempo_warning"], true);
        assert_eq!(rows[1]["tempo_warning"], false);
        assert_eq!(joins[0].1["intentional_pause"], true);
        assert_eq!(joins[0].1["tempo_mark_id"], "m");
        assert_eq!(joins[0].1["warning"], false);
    }

    #[test]
    fn a_jev_issue_stays_open_when_a_later_report_does_not_request_jev() {
        let mut project = from_text("test", "One.", "Narrator");
        project.chapters[0].blocks.push(Block {
            id: "second".into(),
            speaker: "Narrator".into(),
            text: "Two".into(),
            ..Default::default()
        });
        let left = project.chapters[0].blocks[0].id.clone();
        let right = project.chapters[0].blocks[1].id.clone();
        let path = SpeechPaths {
            repo_root: Default::default(),
            workspace: Default::default(),
            voices_dir: Default::default(),
            models_root: Default::default(),
        };
        let mut rows = vec![];
        let mut joins = vec![(
            0,
            json!({"left":left,"right":right,"kind":"pause","gap":0.2,"time":1.0,"warning":false,
            "jev":{"answer":{"answers":{"primary":{"choice":"неестественно длинная пауза"}}}}}),
        )];
        let mut hashes = BTreeMap::from([
            (left.clone(), "audio-a".to_string()),
            (right.clone(), "audio-b".to_string()),
        ]);
        let (_, changed) = reconcile(
            &path,
            "p",
            &mut project,
            &mut rows,
            &mut joins,
            &hashes,
            true,
            None,
            20.0,
        )
        .unwrap();
        assert!(changed);
        let issue = project.director_annotations.issues.values().next().unwrap();
        assert_eq!(issue.details["source"], "jev");
        let id = issue.id.clone();
        let fingerprint = issue.fingerprint.clone();
        let mut joins_without_jev = vec![(
            0,
            json!({"left":left,"right":right,"kind":"pause","gap":0.2,"time":1.0,"warning":false,
                "jev":{"answer":{"answers":{"primary":{"choice":"недостаточно данных"}}}}}),
        )];
        let (_, changed) = reconcile(
            &path,
            "p",
            &mut project,
            &mut rows,
            &mut joins_without_jev,
            &hashes,
            true,
            None,
            20.0,
        )
        .unwrap();
        assert!(
            !changed,
            "not requesting Jev again does not invalidate an unchanged issue"
        );
        assert_eq!(
            project.director_annotations.issues[&id].fingerprint,
            fingerprint
        );
        assert_eq!(project.director_annotations.issues[&id].status, "open");
        joins_without_jev[0]
            .1
            .as_object_mut()
            .unwrap()
            .remove("jev");
        let (_, changed) = reconcile(
            &path,
            "p",
            &mut project,
            &mut rows,
            &mut joins_without_jev,
            &hashes,
            true,
            None,
            20.0,
        )
        .unwrap();
        assert!(
            !changed,
            "not requesting Jev also preserves the prior result"
        );
        joins_without_jev[0].1["time"] = json!(50.0);
        hashes.insert(left, "audio-a2".into());
        let (_, changed) = reconcile(
            &path,
            "p",
            &mut project,
            &mut rows,
            &mut joins_without_jev,
            &hashes,
            true,
            None,
            20.0,
        )
        .unwrap();
        assert!(changed);
        assert_eq!(
            project.director_annotations.issues[&id].status,
            "needs_review"
        );
        assert_ne!(project.director_annotations.issues[&id].status, "closed");
        let mut joins_with_natural = vec![(
            0,
            json!({"left":project.director_annotations.issues[&id].blocks[0],"right":project.director_annotations.issues[&id].blocks[1],"kind":"pause","gap":0.2,"time":50.0,"warning":false,
            "jev":{"answer":{"answers":{"primary":{"choice":"естественный переход"}}}}}),
        )];
        let (_, changed) = reconcile(
            &path,
            "p",
            &mut project,
            &mut rows,
            &mut joins_with_natural,
            &hashes,
            true,
            None,
            20.0,
        )
        .unwrap();
        assert!(changed);
        assert_eq!(project.director_annotations.issues[&id].status, "closed");
    }
}
