use super::{api::paths, director_review, jobs, project, review_montage::{digest, Inputs}, storage, SpeechPaths};
use crate::{app::{self, project_revision_at, refuse, PROJECT_CHANGED}, platform::fs::write_atomic, AppState};
use axum::{extract::{Path, Query, State}, http::StatusCode, response::Response, Json};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{collections::{HashMap, HashSet}, fs, io, path::PathBuf};

#[cfg(test)]
mod tests;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct List {
    chapter: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Create {
    chapter: String,
    name: String,
    snapshot: String,
    revision: u64,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Replace {
    chapter: String,
    name: String,
    snapshot: String,
    revision: u64,
    baseline_revision: u64,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Compare {
    chapter: String,
    snapshot: String,
}

#[derive(Serialize, Deserialize)]
struct Header {
    id: String,
    chapter: String,
    name: String,
    snapshot: String,
    baseline_revision: u64,
}

#[derive(Serialize, Deserialize)]
struct Baseline {
    pid: String,
    header: Header,
    blocks: Vec<Block>,
}

#[derive(Serialize, Deserialize)]
struct Block {
    id: String,
    fingerprint: String,
    file: Option<String>,
    hash: Option<String>,
    take: Option<u32>,
    approved: bool,
    status: String,
    montage: Value,
    seconds: Option<f64>,
    active_seconds: Option<f64>,
    word_count: Option<usize>,
    wpm: Option<f64>,
    active_wpm: Option<f64>,
    reason: Option<String>,
}

type Reply = Result<Json<Value>, Response>;

fn failed(error: impl ToString) -> Response {
    let detail = error.to_string();
    if detail.starts_with(PROJECT_CHANGED) {
        refuse(StatusCode::CONFLICT, PROJECT_CHANGED, detail)
    } else {
        refuse(StatusCode::INTERNAL_SERVER_ERROR, "baseline_failed", detail)
    }
}

fn invalid(field: &str) -> Response {
    refuse(StatusCode::BAD_REQUEST, "invalid_baseline", field)
}

fn missing() -> Response {
    refuse(StatusCode::NOT_FOUND, "baseline_missing", "unknown baseline")
}

fn catalog_path(p: &SpeechPaths, pid: &str, chapter: &str) -> PathBuf {
    let key = digest(&json!([pid, chapter]));
    p.workspace.join(pid).join(format!("director-baselines-{key}.json"))
}

fn catalog(p: &SpeechPaths, pid: &str, chapter: &str) -> Result<Vec<Baseline>, Response> {
    let path = catalog_path(p, pid, chapter);
    match fs::symlink_metadata(&path) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(failed(e)),
        Ok(meta) if !meta.is_file() => return Err(failed("invalid baseline storage")),
        Ok(_) => {}
    }
    let list: Vec<Baseline> = serde_json::from_slice(&fs::read(path).map_err(failed)?).map_err(failed)?;
    let mut ids = HashSet::new();
    for item in &list {
        if item.pid != pid || item.header.chapter != chapter || !ids.insert(&item.header.id) {
            return Err(failed("inconsistent baseline catalog"));
        }
    }
    Ok(list)
}

fn source_hash(p: &SpeechPaths, pid: &str, file: &str) -> Result<Option<String>, String> {
    if !project::recording_file(file) {
        return Err("invalid baseline recording".into());
    }
    let path = jobs::takes_dir(p, pid).join(file);
    match fs::symlink_metadata(&path) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e.to_string()),
        Ok(meta) if !meta.is_file() => return Err("invalid baseline recording".into()),
        Ok(_) => {}
    }
    let mut hash = blake3::Hasher::new();
    let mut audio = fs::File::open(path).map_err(|e| e.to_string())?;
    io::copy(&mut audio, &mut hash).map_err(|e| e.to_string())?;
    Ok(Some(hash.finalize().to_hex().to_string()))
}

fn capture(p: &SpeechPaths, pid: &str, chapter: &str, input: &Inputs) -> Result<Vec<Block>, Response> {
    let (rows, rates) = director_review::measured_rows(p, pid, input)?;
    let settings = &input.project.settings;
    let mut blocks = Vec::new();
    let mut seen = HashSet::new();
    for ((row, rate), block) in rows.into_iter().zip(rates).zip(input.project.blocks()) {
        if row.chapter != chapter { continue; }
        if !seen.insert(&block.id) { return Err(failed("duplicate block id")); }
        let take = block.takes.iter().find(|t| Some(t.n) == row.take);
        let file = take.map(|t| t.file.clone());
        let hash = file.as_ref().map(|f| source_hash(p, pid, f)).transpose().map_err(failed)?.flatten();
        let pending = row.take.is_none() && block.active.is_some();
        let audible = row.audible() && !pending;
        let controls = json!({
            "cut":take.and_then(|t| t.cut), "fit_lead":take.map(|t| t.fit_lead),
            "start":block.start, "end":block.end,
            "mix":block.mix, "fx":input.project.fx_of(block), "pause_ms":block.pause_ms,
            "cut_previous":row.cut_previous, "timeline":settings.timeline,
            "tidy_pauses":settings.tidy_pauses, "level_pieces":settings.level_pieces,
            "pause_same_ms":settings.pause_same_ms, "pause_switch_ms":settings.pause_switch_ms
        });
        // Absolute placement shifts with earlier insertions, independently of this clip's sound.
        let fingerprint = if pending {
            digest(&json!([block.id, block.text, block.speaker, row.lang, "pending", controls]))
        } else {
            digest(&json!([row.fingerprint, controls]))
        };
        let montage = json!({"controls":controls, "start":audible.then_some(row.at),
            "end":audible.then_some(row.end), "rendered_end":audible.then(|| row.rendered_end())});
        blocks.push(Block {
            id: row.id, fingerprint, file, hash, take: row.take, approved: row.approved,
            status: if pending { "pending".into() } else { row.status },
            montage, seconds: audible.then_some(rate.seconds),
            active_seconds: (audible && !row.words.is_empty()).then_some(rate.active),
            word_count: (audible && !row.words.is_empty()).then_some(row.words.len()),
            wpm: rate.wpm.filter(|_| audible), active_wpm: rate.net.filter(|_| audible),
            reason: if pending { Some("pending".into()) } else { rate.reason },
        });
    }
    Ok(blocks)
}

impl Block {
    fn source(&self, p: &SpeechPaths, pid: &str) -> Result<&'static str, Response> {
        let Some(file) = &self.file else { return Ok("unavailable") };
        let Some(expected) = &self.hash else { return Ok("missing") };
        Ok(match source_hash(p, pid, file).map_err(failed)? {
            None => "missing",
            Some(actual) if actual == *expected => "available",
            Some(_) => "changed",
        })
    }

    fn side(&self, index: usize, source: &str) -> Value {
        json!({"index":index, "take":self.take, "source":source, "approved":self.approved,
            "status":self.status, "montage":self.montage, "seconds":self.seconds,
            "active_seconds":self.active_seconds, "word_count":self.word_count,
            "wpm":self.wpm, "active_wpm":self.active_wpm, "reason":self.reason})
    }
}

#[derive(Serialize)]
struct Interval {
    before: [usize; 2],
    after: [usize; 2],
}

fn compare(p: &SpeechPaths, pid: &str, old: &Baseline, now: &[Block], snapshot: &str, revision: u64) -> Reply {
    let present: HashSet<_> = now.iter().map(|b| &b.id).collect();
    let common: HashMap<_, _> = old.blocks.iter().enumerate()
        .filter(|(_, b)| present.contains(&b.id)).enumerate()
        .map(|(rank, (index, b))| (&b.id, (rank, index, b))).collect();
    let mut rank = 0;
    let mut blocks = Vec::new();
    let mut moves: Vec<Interval> = Vec::new();
    for (index, block) in now.iter().enumerate() {
        let source = block.source(p, pid)?;
        let after = block.side(index, source);
        let Some(&(prior_rank, prior, original)) = common.get(&block.id) else {
            blocks.push(json!({"id":block.id,"kind":"added","moved":false,"before":null,"after":after}));
            continue;
        };
        let moved = prior_rank != rank;
        rank += 1;
        if moved {
            if let Some(last) = moves.last_mut().filter(|m| m.before[1] == prior && m.after[1] == index) {
                last.before[1] += 1;
                last.after[1] += 1;
            } else {
                moves.push(Interval { before:[prior, prior + 1], after:[index, index + 1] });
            }
        }
        let prior_source = original.source(p, pid)?;
        let changed = block.fingerprint != original.fingerprint || block.hash != original.hash;
        let kind = if changed { "changed" } else if moved { "moved" } else { "unchanged" };
        blocks.push(json!({"id":block.id,"kind":kind,"moved":moved,
            "before":original.side(prior, prior_source),"after":after}));
    }
    for (index, block) in old.blocks.iter().enumerate() {
        if !present.contains(&block.id) {
            blocks.push(json!({"id":block.id,"kind":"removed","moved":false,
                "before":block.side(index, block.source(p, pid)?),"after":null}));
        }
    }
    Ok(Json(json!({"baseline":old.header, "snapshot":snapshot, "revision":revision,
        "sample_rate":jobs::SR, "blocks":blocks, "moves":moves})))
}

enum Action {
    List,
    Save { name: String, snapshot: String, revision: u64, replace: Option<(String, u64)> },
    Compare { id: String, snapshot: String },
}

fn execute(p: &SpeechPaths, pid: &str, chapter: &str, action: Action) -> Reply {
    if !project::is_pid(pid) || chapter.trim().is_empty() { return Err(invalid("pid/chapter")); }
    let id = match &action {
        Action::Compare { id, .. } => Some(id),
        Action::Save { name, replace, .. } => {
            if name.trim().is_empty() || name.chars().count() > 120 || name.chars().any(char::is_control)
                || name.contains(['/', '\\', ':']) || matches!(name.trim(), "." | "..")
            {
                return Err(invalid("name"));
            }
            replace.as_ref().map(|(id, _)| id)
        }
        Action::List => None,
    };
    if id.is_some_and(|id| id.len() != 32 || !id.bytes().all(|c| c.is_ascii_hexdigit())) {
        return Err(invalid("id"));
    }
    let dir = p.workspace.join(pid);
    if !dir.try_exists().map_err(failed)? {
        if p.workspace.try_exists().map_err(failed)? {
            project_revision_at(&dir).map_err(failed)?;
        }
        return Err(refuse(StatusCode::NOT_FOUND, "project_missing", pid));
    }
    let revision = project_revision_at(&dir).map_err(failed)?;
    if matches!(&action, Action::Save { revision: expected, .. } if *expected != revision) {
        return Err(refuse(StatusCode::CONFLICT, PROJECT_CHANGED, "stale project revision"));
    }
    let input = match &action {
        Action::List => Inputs::read(p, pid).map_err(failed)?,
        Action::Save { snapshot, .. } | Action::Compare { snapshot, .. } =>
            director_review::current(p, pid, snapshot)?,
    };
    if !input.project.chapters.iter().any(|c| c.id == chapter) {
        return Err(invalid("chapter"));
    }
    let mut list = catalog(p, pid, chapter)?;
    let position = id.map(|id| list.iter().position(|b| b.header.id == *id).ok_or_else(missing)).transpose()?;
    let result = match action {
        Action::List => {
            let headers: Vec<_> = list.iter().map(|b| &b.header).collect();
            Json(json!({"revision":revision, "snapshot":input.snapshot, "baselines":headers}))
        }
        Action::Compare { snapshot, .. } => {
            let now = capture(p, pid, chapter, &input)?;
            let reply = compare(p, pid, &list[position.expect("compare id")], &now, &snapshot, revision)?;
            director_review::current(p, pid, &snapshot)?;
            reply
        }
        Action::Save { name, snapshot, replace, .. } => {
            let id = if let Some((id, expected)) = replace {
                if list[position.expect("replace id")].header.baseline_revision != expected {
                    return Err(refuse(StatusCode::CONFLICT, "baseline_changed", "stale baseline revision"));
                }
                id
            } else {
                uuid::Uuid::new_v4().simple().to_string()
            };
            let header = Header {
                id, chapter:chapter.to_owned(), name:name.trim().to_owned(),
                snapshot, baseline_revision:revision + 1,
            };
            let reply = Json(json!({"revision":revision + 1, "baseline":header}));
            let item = Baseline { pid:pid.to_owned(), header, blocks:capture(p, pid, chapter, &input)? };
            let index = position.unwrap_or(list.len());
            if position.is_some() { list[index] = item; } else { list.push(item); }
            let bytes = serde_json::to_vec(&list).map_err(failed)?;
            let path = catalog_path(p, pid, chapter);
            // Inputs::read takes the storage lock itself. Bridge the gap with exact CAS,
            // then verify the recordings again under the writer before publication.
            director_review::current(p, pid, &input.snapshot)?;
            storage::with_snapshot_lock(&p.workspace, pid, false, |_| {
                app::with_exact_project_revision(revision, || app::save_with_revision(&dir, || {
                    for block in &list[index].blocks {
                        if let Some(file) = &block.file {
                            if source_hash(p, pid, file)? != block.hash {
                                return Err(format!("{PROJECT_CHANGED}: recording changed"));
                            }
                        }
                    }
                    write_atomic(&path, &bytes)
                }))
            }).map_err(failed)?;
            return Ok(reply);
        }
    };
    if project_revision_at(&dir).map_err(failed)? != revision {
        return Err(refuse(StatusCode::CONFLICT, PROJECT_CHANGED, "stale project revision"));
    }
    Ok(result)
}

async fn run(state: AppState, pid: String, chapter: String, action: Action) -> Reply {
    let p = paths(&state);
    app::joined(tokio::task::spawn_blocking(app::carry(move || execute(&p, &pid, &chapter, action))).await)?
}

pub(crate) async fn baselines(State(state): State<AppState>, Path(pid): Path<String>, Query(body): Query<List>) -> Reply {
    run(state, pid, body.chapter, Action::List).await
}

pub(crate) async fn create_baseline(State(state): State<AppState>, Path(pid): Path<String>, Json(body): Json<Create>) -> Reply {
    run(state, pid, body.chapter, Action::Save {
        name:body.name, snapshot:body.snapshot, revision:body.revision, replace:None,
    }).await
}

pub(crate) async fn replace_baseline(
    State(state): State<AppState>, Path((pid, id)): Path<(String, String)>, Json(body): Json<Replace>,
) -> Reply {
    run(state, pid, body.chapter, Action::Save {
        name:body.name, snapshot:body.snapshot, revision:body.revision, replace:Some((id, body.baseline_revision)),
    }).await
}

pub(crate) async fn compare_baseline(
    State(state): State<AppState>, Path((pid, id)): Path<(String, String)>, Json(body): Json<Compare>,
) -> Reply {
    run(state, pid, body.chapter, Action::Compare { id, snapshot:body.snapshot }).await
}
