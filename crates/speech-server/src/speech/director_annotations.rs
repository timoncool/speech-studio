use super::{api::paths, director_review, jobs, naming, project::{self, Block, SpeechProject},
    review_montage::{digest, Row}, SpeechPaths};
use crate::{app::{carry, joined, project_revision_at, refuse, with_exact_project_revision, PROJECT_CHANGED}, AppState};
use axum::{extract::{Path, Query, State}, http::StatusCode, response::Response, Json};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::BTreeMap;

#[cfg(test)]
mod tests;

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Director {
    annotations: Vec<Annotation>,
    pub(super) decisions: BTreeMap<String, Verdict>,
}

impl Director {
    pub fn is_empty(&self) -> bool {
        self.annotations.is_empty() && self.decisions.is_empty()
    }

    pub(super) fn validate(&self) -> Result<(), String> {
        let mut seen = std::collections::HashSet::new();
        for annotation in &self.annotations {
            if annotation.id.trim().is_empty() || !seen.insert(&annotation.id) {
                return Err(format!("empty or duplicate annotation id {:?}", annotation.id));
            }
            annotation.plan.validate().map_err(|field| format!("annotation {}: invalid {field}", annotation.id))?;
        }
        Ok(())
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Annotation {
    id: String,
    chapter: String,
    start_id: String,
    end_id: String,
    // MCP speech copies strip service fields named "plan" recursively.
    #[serde(rename = "intent")]
    plan: Plan,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    take_binding: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
enum Plan {
    Tempo { target_wpm: u32 },
    Pause { pause_ms: u32 },
    Note { text: String },
    Reference { block_id: String, take: Option<u32> },
}

impl Plan {
    fn validate(&self) -> Result<(), &'static str> {
        match self {
            Self::Tempo { target_wpm: 0 } => Err("target_wpm"),
            Self::Pause { pause_ms } if *pause_ms > 10_000 => Err("pause_ms"),
            Self::Note { text } if text.trim().is_empty() => Err("text"),
            Self::Reference { block_id, .. } if block_id.trim().is_empty() => Err("block_id"),
            _ => Ok(()),
        }
    }

    fn take_binding(&self, project: &SpeechProject) -> Result<Option<String>, &'static str> {
        let Self::Reference { block_id, take } = self else { return Ok(None) };
        let block = project.blocks().find(|b| b.id == *block_id).ok_or("block_id")?;
        let Some(n) = take else { return Ok(None) };
        let recording = block.takes.iter().find(|t| t.n == *n && t.pending_recording.is_none()
            && !t.file.trim().is_empty() && naming::safe_file(&t.file) && !t.file.contains(':')).ok_or("take")?;
        // Take numbers can be reused after a package round-trip without audio.
        Ok(Some(digest(&json!([block_id,n,recording.file,recording.created,recording.source,
            recording.seed,recording.bytes]))))
    }
}

impl Annotation {
    fn response(&self) -> Value {
        json!({"id":self.id,"chapter":self.chapter,"start_id":self.start_id,"end_id":self.end_id,"plan":self.plan})
    }

    fn span<'a>(&self, project: &'a SpeechProject) -> Result<&'a [Block], &'static str> {
        self.plan.validate()?;
        let blocks = &project.chapters.iter().find(|c| c.id == self.chapter).ok_or("chapter")?.blocks;
        let start = blocks.iter().position(|b| b.id == self.start_id).ok_or("start_id")?;
        let end = blocks.iter().position(|b| b.id == self.end_id).ok_or("end_id")?;
        if end < start { return Err("reversed range"); }
        match &self.plan {
            Plan::Pause { .. } if end != start + 1 => return Err("pause pair"),
            Plan::Reference { .. } if self.plan.take_binding(project)? != self.take_binding => return Err("take"),
            _ => {}
        }
        Ok(&blocks[start..=end])
    }
}

pub(super) type Contexts<'a> = BTreeMap<(&'a str, &'a str), [u8; 32]>;

pub(super) fn contexts<'a>(
    project: &'a SpeechProject, rows: &[Row], selected: &[bool], p: &SpeechPaths, pid: &str,
) -> Result<Contexts<'a>, String> {
    let mut map = BTreeMap::<_, blake3::Hasher>::new();
    let included: std::collections::HashSet<_> = rows.iter().zip(selected)
        .filter_map(|(row, &selected)| (selected && row.audible() && row.words.len() >= 2).then_some(row.id.as_str()))
        .collect();
    if included.is_empty() { return Ok(Contexts::new()); }
    let mut references = BTreeMap::new();
    for annotation in &project.director.annotations {
        // A removed endpoint leaves an editable orphan, never an open-ended range.
        let Ok(span) = annotation.span(project) else { continue };
        if !span.iter().any(|block| included.contains(block.id.as_str())) { continue; }
        let members: Vec<_> = span.iter().map(|block| &block.id).collect();
        let mut key = digest(&json!([annotation,members]));
        if let Plan::Reference { block_id, take } = &annotation.plan {
            let entry = references.entry((block_id, take));
            let material = match entry {
                std::collections::btree_map::Entry::Occupied(entry) => entry.into_mut(),
                std::collections::btree_map::Entry::Vacant(entry) => {
                    let (block, row) = project.blocks().zip(rows).find(|(b, _)| b.id == *block_id)
                        .ok_or("missing reference row")?;
                    let effective = take.or(block.active);
                    let recording = effective.map(|n| block.takes.iter().find(|t| t.n == n)
                        .ok_or("missing reference take")).transpose()?;
                    let fingerprint = if take.is_none() && recording.is_none_or(|t| t.pending_recording.is_some()) {
                        // Before QC commits, a block reference has only its planning context.
                        digest(&json!([row.chapter,block.id,block.text,block.speaker,project.lang_of(block),
                            block.mix,project.fx_of(block)]))
                    } else if effective == block.active {
                        row.fingerprint.clone()
                    } else {
                        // Inactive takes are not part of the export montage.
                        let t = recording.ok_or("missing reference take")?;
                        let mut hash = blake3::Hasher::new();
                        match std::fs::File::open(jobs::takes_dir(p, pid).join(&t.file)) {
                            Ok(mut file) => { std::io::copy(&mut file, &mut hash).map_err(|e| e.to_string())?; }
                            Err(e) if e.kind() == std::io::ErrorKind::NotFound => { hash.update(b"missing"); }
                            Err(e) => return Err(e.to_string()),
                        }
                        digest(&json!([block.text,block.speaker,project.lang_of(block),block.mix,
                            project.fx_of(block),t,hash.finalize().to_hex().as_str()]))
                    };
                    entry.insert(fingerprint)
                }
            };
            key = digest(&json!([key,material]));
        }
        // Fixed-width digests preserve annotation order without storing every overlap.
        for (index, block) in span.iter().enumerate() {
            if !included.contains(block.id.as_str()) { continue; }
            let kind = match annotation.plan {
                Plan::Pause { .. } if index == 0 => "next",
                Plan::Pause { .. } => "previous",
                _ => "",
            };
            map.entry((block.id.as_str(), kind)).or_default().update(key.as_bytes());
        }
    }
    Ok(map.into_iter().map(|(scope, hash)| (scope, *hash.finalize().as_bytes())).collect())
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Choice { Accept, Fix, Dismiss }

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Verdict {
    decision: Choice,
    remark: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct SaveAnnotation {
    revision: Option<u64>,
    id: Option<String>,
    chapter: String,
    start_id: String,
    end_id: String,
    plan: Plan,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct DeleteAnnotation {
    revision: Option<u64>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Decision {
    revision: u64,
    snapshot: String,
    fingerprint: String,
    decision: Choice,
    remark: Option<String>,
}

type Reply = Result<Json<Value>, Response>;

fn failure(error: String) -> Response {
    if error.starts_with(PROJECT_CHANGED) {
        refuse(StatusCode::CONFLICT, PROJECT_CHANGED, error)
    } else {
        refuse(StatusCode::INTERNAL_SERVER_ERROR, "director_failed", error)
    }
}

fn invalid(detail: &str) -> Response {
    refuse(StatusCode::BAD_REQUEST, "invalid_annotation", detail)
}

fn missing(id: &str) -> Response {
    refuse(StatusCode::NOT_FOUND, "annotation_missing", id)
}

fn revision(p: &SpeechPaths, pid: &str) -> Result<u64, Response> {
    if !project::is_pid(pid) { return Err(invalid("pid")); }
    let dir = p.workspace.join(pid);
    if !p.workspace.try_exists().map_err(|e| failure(e.to_string()))? {
        return Err(refuse(StatusCode::NOT_FOUND, "project_missing", pid));
    }
    let present = dir.try_exists().map_err(|e| failure(e.to_string()))?;
    let base = project_revision_at(&dir).map_err(failure)?;
    if !present && base == 0 {
        return Err(refuse(StatusCode::NOT_FOUND, "project_missing", pid));
    }
    Ok(base)
}

fn load_at_revision(p: &SpeechPaths, pid: &str, base: u64) -> Result<SpeechProject, Response> {
    let loaded = super::load(&p.workspace, pid);
    if project_revision_at(&p.workspace.join(pid)).map_err(failure)? != base {
        return Err(failure(PROJECT_CHANGED.into()));
    }
    loaded.map_err(failure)
}

pub(crate) async fn annotations(State(state): State<AppState>, Path(pid): Path<String>) -> Reply {
    let p = paths(&state);
    joined(tokio::task::spawn_blocking(move || {
        let base = revision(&p, &pid)?;
        let project = load_at_revision(&p, &pid, base)?;
        let invalid_ids: Vec<_> = project.director.annotations.iter()
            .filter(|a| a.span(&project).is_err()).map(|a| &a.id).collect();
        let annotations: Vec<_> = project.director.annotations.iter().map(Annotation::response).collect();
        Ok(Json(json!({"revision":base,"annotations":annotations,"invalid_ids":invalid_ids})))
    }).await)?
}

async fn change(
    state: AppState, pid: String, expected: Option<u64>,
    edit: impl FnOnce(&SpeechPaths, &str, &mut SpeechProject) -> Result<Value, Response> + Send + 'static,
) -> Reply {
    let p = paths(&state);
    joined(tokio::task::spawn_blocking(carry(move || {
        let base = revision(&p, &pid)?;
        if expected.is_some_and(|r| r != base) { return Err(failure(PROJECT_CHANGED.into())); }
        let mut project = load_at_revision(&p, &pid, base)?;
        let mut result = edit(&p, &pid, &mut project)?;
        with_exact_project_revision(base, || super::save(&p.workspace, &pid, &project)).map_err(failure)?;
        result["revision"] = json!(base + 1);
        Ok(Json(result))
    })).await)?
}

pub(crate) async fn save_annotation(
    State(state): State<AppState>, Path(pid): Path<String>, Json(body): Json<SaveAnnotation>,
) -> Reply {
    change(state, pid, body.revision, move |_, _, project| {
        let update = body.id.is_some();
        let annotation = Annotation {
            take_binding: body.plan.take_binding(project).map_err(invalid)?,
            id: body.id.unwrap_or_else(project::new_id), chapter: body.chapter,
            start_id: body.start_id, end_id: body.end_id, plan: body.plan,
        };
        annotation.span(project).map_err(invalid)?;
        let result = json!({"annotation":annotation.response()});
        let annotations = &mut project.director.annotations;
        if update {
            let old = annotations.iter_mut().find(|a| a.id == annotation.id).ok_or_else(|| missing(&annotation.id))?;
            *old = annotation;
        } else {
            annotations.push(annotation);
        }
        Ok(result)
    }).await
}

pub(crate) async fn delete_annotation(
    State(state): State<AppState>, Path((pid, id)): Path<(String, String)>, Query(body): Query<DeleteAnnotation>,
) -> Reply {
    change(state, pid, body.revision, move |_, _, project| {
        let annotations = &mut project.director.annotations;
        let index = annotations.iter().position(|a| a.id == id).ok_or_else(|| missing(&id))?;
        annotations.remove(index);
        Ok(json!({"id":id}))
    }).await
}

pub(crate) async fn decision(
    State(state): State<AppState>, Path(pid): Path<String>, Json(body): Json<Decision>,
) -> Reply {
    change(state, pid, Some(body.revision), move |p, pid, project| {
        director_review::verify(p, pid, &body.snapshot, &body.fingerprint, body.revision)?;
        let verdict = Verdict { decision: body.decision, remark: body.remark.filter(|s| !s.trim().is_empty()) };
        let result = json!({"fingerprint":body.fingerprint,"decision":verdict.decision,"remark":verdict.remark});
        project.director.decisions.insert(body.fingerprint, verdict);
        Ok(result)
    }).await
}
