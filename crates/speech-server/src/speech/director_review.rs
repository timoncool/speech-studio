use super::{api::paths, jobs::SR, project, review_montage::{self, digest, Inputs, Row}, SpeechPaths};
use crate::{app::{joined, project_revision_at, refuse, serve_file_range, PROJECT_CHANGED}, AppState};
use axum::{extract::{Path, Request, State}, http::StatusCode, response::Response, Json};
use serde::Deserialize;
use serde_json::{json, Value};
use std::{collections::{HashMap, HashSet}, path::PathBuf, sync::{Arc, LazyLock, Mutex}};

#[cfg(test)]
mod tests;
pub(super) mod compare;
mod prosody;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Review {
    chapter: Option<String>,
    ids: Option<Vec<String>>,
    #[serde(default = "default_threshold")]
    threshold_pct: f64,
}

fn default_threshold() -> f64 { 20.0 }

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Previews {
    snapshot: String,
    join_ids: Vec<String>,
}

fn invalid(detail: &str) -> Response {
    refuse(StatusCode::BAD_REQUEST, "invalid_review", detail)
}

fn stale() -> Response {
    refuse(StatusCode::CONFLICT, "snapshot_changed", "review again")
}

fn failed(detail: impl ToString) -> Response {
    let detail = detail.to_string();
    if detail.starts_with(PROJECT_CHANGED) {
        refuse(StatusCode::CONFLICT, PROJECT_CHANGED, detail)
    } else {
        refuse(StatusCode::INTERNAL_SERVER_ERROR, "review_failed", detail)
    }
}

struct Cache {
    snapshot: String,
    rows: Vec<Row>,
    pace: Vec<Pace>,
    audio: JoinAudio,
    files: HashMap<String, (String, Arc<tempfile::TempDir>)>,
}

type ProjectCache = Arc<Mutex<Option<Cache>>>;

fn cache(p: &SpeechPaths, pid: &str) -> Result<ProjectCache, Response> {
    static PROJECTS: LazyLock<Mutex<HashMap<PathBuf, ProjectCache>>> = LazyLock::new(Default::default);
    if !project::is_pid(pid) { return Err(invalid("pid")); }
    let dir = p.workspace.join(pid);
    if !dir.try_exists().map_err(failed)? {
        if p.workspace.try_exists().map_err(failed)? {
            project_revision_at(&dir).map_err(failed)?;
        }
        return Err(refuse(StatusCode::NOT_FOUND, "project_missing", pid));
    }
    Ok(PROJECTS.lock().map_err(failed)?.entry(dir).or_default().clone())
}

pub(super) fn current(p: &SpeechPaths, pid: &str, snapshot: &str) -> Result<Inputs, Response> {
    let input = Inputs::read(p, pid).map_err(failed)?;
    if input.snapshot != snapshot { return Err(stale()); }
    Ok(input)
}

impl Review {
    fn select(&self, input: &Inputs) -> Result<Vec<bool>, Response> {
        if self.chapter.is_some() && self.ids.is_some() || !self.threshold_pct.is_finite() || self.threshold_pct <= 0.0 {
            return Err(invalid("chapter/ids or threshold_pct"));
        }
        let ids = self.ids.as_ref().map(|ids| ids.iter().collect::<HashSet<_>>());
        let mut selected = Vec::new();
        for chapter in &input.project.chapters {
            for b in &chapter.blocks {
                selected.push(self.chapter.as_ref().is_none_or(|c| c == &chapter.id)
                    && ids.as_ref().is_none_or(|set| set.contains(&b.id)));
            }
        }
        let count = selected.iter().filter(|x| **x).count();
        if count == 0 || self.ids.as_ref().is_some_and(|list| list.len() != count) {
            return Err(invalid("empty, unknown or duplicate selection"));
        }
        Ok(selected)
    }
}

pub(super) struct Pace {
    pub seconds: f64,
    pub active: f64,
    pub wpm: Option<f64>,
    pub net: Option<f64>,
    pub reason: Option<String>,
}

impl Pace {
    fn measure(row: &mut Row, take: Option<&project::Take>, tidied: bool) -> Result<Self, String> {
        let samples = row.end - row.at;
        let seconds = samples as f64 / SR as f64;
        let offset = row.at as f64 / SR as f64;
        let mut local = Vec::with_capacity(row.words.len());
        if tidied {
            // Tidied::at returns positions on the sample grid.
            let sample = |time: f64| ((time - offset) * SR as f64).round() / SR as f64;
            for (_, start, end) in &row.words {
                local.push((sample(*start), sample(*end)));
            }
        } else if !row.words.is_empty() {
            // render_block rounds the cut and each endpoint independently before placement.
            // Match on that grid but retain the original QC precision for pause thresholds.
            let take = take.ok_or("missing timed take")?;
            let from = take.cut.map_or(0.0, |cut| cut[0]);
            let frame = |time: f64| (time * SR as f64).round() as usize;
            let placed = |time: f64| {
                frame(time).checked_sub(frame(from))?.checked_add(row.at).map(|at| at as f64 / SR as f64)
            };
            let mut timed = take.qc.iter().flat_map(|qc| &qc.timed);
            for (word, start, end) in &row.words {
                let (_, a, z) = timed.find(|(text, a, z)| {
                    text == word && placed(*a) == Some(*start) && placed(*z) == Some(*end)
                }).ok_or_else(|| format!("block {}: unmatched rendered word", row.id))?;
                local.push((*a - from, *z - from));
            }
        }
        let mut pause_samples = 0.0;
        let mut deducted = Vec::new();
        for (index, w) in local.windows(2).enumerate() {
            let gap = (w[1].0 - w[0].1) * SR as f64;
            let error = 4.0 * f64::EPSILON * w[1].0.max(1.0) * SR as f64;
            let gap = if (gap - gap.round()).abs() <= error { gap.round() } else { gap };
            if gap >= SR as f64 {
                deducted.push(index);
                pause_samples += gap;
            }
        }
        // The retained prefix and the gaps actually deducted can change at floating-point
        // boundaries even when the source timings and rendered length are identical.
        row.fingerprint = digest(&json!([row.fingerprint, row.words.len(), deducted]));
        let active = (samples as f64 - pause_samples).max(0.0) / SR as f64;
        let reason = if !row.audible() { Some(if !matches!(row.status.as_str(), "ready" | "modified" | "duration") { row.status.clone() } else { "no_audio".into() }) }
            else if row.words.is_empty() { Some("no_timings".into()) }
            else if row.words.len() < 2 { Some("too_few_words".into()) }
            else if active == 0.0 { Some("no_timings".into()) }
            else { None };
        let numerator = 60.0 * row.words.len() as f64;
        Ok(Self { seconds, active, wpm: reason.is_none().then(|| numerator / seconds),
            net: reason.is_none().then(|| numerator / active), reason })
    }
}

#[derive(Default)]
struct Reference {
    count: usize,
    total: f64,
    hash: blake3::Hasher,
}

struct JoinAudio {
    clips: Vec<(usize, usize)>,
    longest: usize,
}

impl JoinAudio {
    fn new(rows: &[Row]) -> Self {
        let mut clips = Vec::new();
        let mut longest = 0;
        for (index, row) in rows.iter().enumerate().filter(|(_, row)| row.audible()) {
            // Row.end is the retained boundary. Only a longer rendered clip has a fade tail.
            let end = row.rendered_end().min(row.end + SR as usize * 30 / 1000);
            longest = longest.max(end - row.at);
            clips.push((index, end));
        }
        clips.sort_unstable_by_key(|&(index, _)| (rows[index].at, index));
        Self { clips, longest }
    }

    fn scope(&self, rows: &[Row], left_index: usize, neighbor: &Row) -> String {
        let (left, right) = (&rows[left_index], &rows[left_index + 1]);
        debug_assert!(left.audible() && right.audible());
        let gap = right.at as i64 - left.end as i64;
        // Use the same sample window as review_montage::windows, relative to the join.
        let start = left.end.min(right.at).saturating_sub(2 * SR as usize).max(left.at.min(right.at));
        let end = (right.at + 2 * SR as usize).min(right.end.max(left.end));
        let first = self.clips.partition_point(|&(index, _)| rows[index].at + self.longest <= start);
        let mut others = Vec::new();
        for &(index, until) in &self.clips[first..] {
            let row = &rows[index];
            if row.at >= end { break; }
            if until > start && index != left_index && index != left_index + 1 {
                others.push((&row.fingerprint, row.at as i64 - start as i64));
            }
        }
        digest(&json!([neighbor.fingerprint,gap,others]))
    }
}

// The row prefix locates candidate contexts without reading unrelated reference files.
// It never authorizes a decision: the entire signal must match after recomputation.
const ROW_PREFIX: usize = 16;

fn report(cache: &Cache, selected: &[bool], revision: u64, threshold: f64, book: &project::SpeechProject,
    contexts: &super::director_annotations::Contexts<'_>) -> Value {
    let rows = &cache.rows;
    let pace = &cache.pace;
    let languages: Vec<_> = rows.iter().zip(book.blocks()).map(|(row, block)| {
        let take = block.takes.iter().find(|t| Some(t.n) == block.active)?;
        let text = take.spoken_text.as_deref().unwrap_or(&take.text);
        // QC may have stored "ru" from the automatic stress heuristic.
        let code = match &take.origin {
            Some(project::TakeOrigin::Rendered { language: Some(code), .. }) if code != "na" => code.as_str(),
            _ if row.lang == "ru" && matches!(book.lang_of(block), "auto" | "") => "auto",
            _ => row.lang.as_str(),
        };
        super::jobs::alignment::comparable_language(code, text)
    }).collect();
    let mut groups = HashMap::<_, Reference>::new();
    for ((row, rate), language) in rows.iter().zip(pace).zip(&languages) {
        if let (Some(net), Some(language)) = (rate.net.filter(|_| row.approved), language) {
            let group = groups.entry((&row.speaker, language)).or_default();
            group.count += 1;
            group.total += net;
            group.hash.update(row.fingerprint.as_bytes());
        }
    }
    let mut blocks = Vec::new();
    let mut joins = Vec::new();
    let mut signals = Vec::new();
    let mut measured = 0usize;
    let mut audible = 0usize;
    let mut timed = 0usize;
    for (i, row) in rows.iter().enumerate().filter(|(i, _)| selected[*i]) {
        let rate = &pace[i];
        audible += usize::from(row.audible());
        measured += usize::from(rate.net.is_some());
        timed += row.words.len();
        let mut comparisons = json!({});
        let mut compare = |kind: &str, baseline: Option<f64>, count: usize, reference: &str, neighbor: Option<usize>| {
            let other = neighbor.map(|j| &rows[j].id);
            let delta = rate.net.zip(baseline).map(|(net, base)| (net / base - 1.0) * 100.0);
            comparisons[kind] = json!({"id":other,"n":count,"wpm":baseline,"delta_pct":delta,
                "reason":if rate.reason.is_some() { rate.reason.as_deref() } else { baseline.is_none().then_some("no_reference") }});
            if let Some(change) = delta.filter(|d| *d != 0.0 && d.abs() + 1e-10 >= threshold) {
                let join_scope = neighbor.map(|j| cache.audio.scope(rows, i.min(j), &rows[j]));
                let scope = join_scope.as_deref().unwrap_or(reference);
                // Row and scope already bind the take timings and rendered lengths. Derived
                // floating-point rates can drift when only the absolute offset changes.
                let mut fingerprint = digest(&json!([kind,row.fingerprint,scope,count,change.is_sign_positive(),
                    book.settings.level_pieces,book.settings.tidy_pauses]));
                let range = contexts.get(&(row.id.as_str(), ""));
                let join = contexts.get(&(row.id.as_str(), kind));
                if range.is_some() || join.is_some() {
                    fingerprint = digest(&json!([fingerprint,range,join]));
                }
                fingerprint.replace_range(..ROW_PREFIX, &row.fingerprint[..ROW_PREFIX]);
                let mut signal = json!({"id":row.id,"kind":kind,"delta_pct":change,"fingerprint":fingerprint});
                if let Some(verdict) = book.director.decisions.get(&fingerprint) {
                    signal["decision"] = json!(verdict);
                }
                signals.push(signal);
            }
        };
        for (kind, index) in [("previous", i.checked_sub(1)), ("next", Some(i + 1))] {
            if let Some(j) = index.filter(|&j| j < rows.len()) {
                compare(kind, pace[j].net, usize::from(pace[j].net.is_some()), "", Some(j));
            } else {
                compare(kind, None, 0, "", None);
            }
        }
        if let Some(group) = languages[i].as_ref().and_then(|lang| groups.get(&(&row.speaker, lang))) {
            let own = rate.net.filter(|_| row.approved);
            let count = group.count - usize::from(own.is_some());
            let mean = (count > 0).then(|| (group.total - own.unwrap_or(0.0)) / count as f64);
            compare("approved", mean, count, group.hash.finalize().to_hex().as_str(), None);
        } else {
            compare("approved", None, 0, "", None);
        }
        blocks.push(json!({"id":row.id,"chapter":row.chapter,"speaker":row.speaker,"lang":row.lang,
            "take":row.take,"approved":row.approved,"status":row.status,
            "start":row.audible().then_some(row.at),"end":row.audible().then_some(row.end),
            "words":row.words,"word_count":row.words.len(),"seconds":rate.seconds,"active_seconds":rate.active,
            "wpm":rate.wpm,"active_wpm":rate.net,"reason":rate.reason,"comparisons":comparisons}));
        if let Some(next) = rows.get(i + 1).filter(|_| selected[i+1]) {
            let ready = row.audible() && next.audible();
            joins.push(json!({"join_id":row.join(next),"left":row.id,"right":next.id,
                "gap_samples":ready.then(|| next.at as i64 - row.end as i64),"cut_previous":next.cut_previous,
                "reason":(!ready).then_some("no_audio")}));
        }
    }
    json!({"snapshot":cache.snapshot,"revision":revision,"coverage":{"selected":blocks.len(),"audible":audible,
        "measured":measured,"words":timed,"sample_rate":SR,"threshold_pct":threshold},
        "blocks":blocks,"joins":joins,"signals":signals})
}

pub(super) fn measured_rows(p: &SpeechPaths, pid: &str, input: &Inputs) -> Result<(Vec<Row>, Vec<Pace>), Response> {
    let mut rows = review_montage::build(p, pid, input).map_err(failed)?;
    let mut pace = Vec::with_capacity(rows.len());
    for (row, block) in rows.iter_mut().zip(input.project.blocks()) {
        let take = block.takes.iter().find(|t| Some(t.n) == block.active);
        if take.is_some_and(|t| t.pending_recording.is_some()) {
            row.take = None;
            row.approved = false;
            row.lang = input.project.lang_of(block).to_owned();
        }
        pace.push(Pace::measure(row, take, input.project.settings.tidy_pauses).map_err(failed)?);
    }
    Ok((rows, pace))
}

fn analyze(p: &SpeechPaths, pid: &str, body: Review, expected: Option<(&str, &str)>) -> Result<Value, Response> {
    let project = cache(p, pid)?;
    let mut slot = project.lock().map_err(failed)?;
    let dir = p.workspace.join(pid);
    let revision = project_revision_at(&dir).map_err(failed)?;
    let input = Inputs::read(p, pid).map_err(failed)?;
    if expected.is_some_and(|(snapshot, _)| snapshot != input.snapshot) { return Err(stale()); }
    let mut selected = body.select(&input)?;
    if slot.as_ref().is_none_or(|c| c.snapshot != input.snapshot) {
        let (rows, pace) = measured_rows(p, pid, &input)?;
        let audio = JoinAudio::new(&rows);
        current(p, pid, &input.snapshot)?;
        *slot = Some(Cache { snapshot: input.snapshot.clone(), rows, pace, audio, files: HashMap::new() });
    }
    let cache = slot.as_ref().unwrap();
    if let Some((_, fingerprint)) = expected {
        let prefix = fingerprint.get(..ROW_PREFIX).ok_or_else(stale)?;
        for (include, row) in selected.iter_mut().zip(&cache.rows) {
            *include = row.fingerprint.starts_with(prefix);
        }
        if !selected.contains(&true) { return Err(stale()); }
    }
    let contexts = super::director_annotations::contexts(&input.project, &cache.rows, &selected, p, pid).map_err(failed)?;
    let mut value = report(cache, &selected, revision, body.threshold_pct, &input.project, &contexts);
    if expected.is_none() {
        prosody::attach(p, pid, &input, &cache.rows, &selected, &mut value)?;
        current(p, pid, &cache.snapshot)?;
    }
    let lines = input.project.blocks().zip(&selected).filter(|(_, selected)| **selected);
    for (row, (block, _)) in value["blocks"].as_array_mut().expect("review blocks").iter_mut().zip(lines) {
        if input.project.engine_of(block) != crate::engines::models::DRAMA_TTS { continue; }
        row["match_previous"] = match super::jobs::alignment::match_previous(&input.project, block) {
            Ok(previous) => json!({"block_id":previous.source.id,"take":previous.take.n,"correction":previous.correction}),
            Err(reason) => json!({"reason":reason}),
        };
        row["linked_to"] = json!(block.match_previous.as_ref().map(|link| &link.source));
    }
    if let Some((snapshot, _)) = expected {
        let latest = current(p, pid, snapshot)?;
        let refreshed = super::director_annotations::contexts(&latest.project, &cache.rows, &selected, p, pid).map_err(failed)?;
        if refreshed != contexts { return Err(stale()); }
    }
    if project_revision_at(&dir).map_err(failed)? != revision { return Err(stale()); }
    Ok(value)
}

pub(super) fn verify(p: &SpeechPaths, pid: &str, snapshot: &str, fingerprint: &str, revision: u64)
    -> Result<(), Response> {
    // The threshold filters presentation, not the identity of a measured deviation.
    let body = Review { chapter: None, ids: None, threshold_pct: f64::MIN_POSITIVE };
    let value = match analyze(p, pid, body, Some((snapshot, fingerprint))) {
        Ok(value) => value,
        Err(response) if response.status() == StatusCode::CONFLICT => return Err(response),
        Err(response) => {
            // Moving the project can surface as a missing directory or audio file before the final check.
            if project_revision_at(&p.workspace.join(pid)).map_err(failed)? != revision {
                return Err(stale());
            }
            return Err(response);
        }
    };
    if !value["signals"].as_array().unwrap().iter().any(|s| s["fingerprint"] == fingerprint) {
        return Err(stale());
    }
    Ok(())
}

#[cfg(test)]
#[tokio::test]
async fn deletion_protected_by_revision_conflicts_at_each_verification_boundary() {
    let root = tempfile::tempdir().unwrap();
    let state = AppState::new(root.path());
    let p = paths(&state);
    let pid = project::new_id();
    let mut book = review_montage::fixture(&p, &pid, 2);
    book.chapters[0].blocks[1].takes[0].qc.as_mut().unwrap().timed.push(("third".into(), 0.85, 0.95));
    super::save(&p.workspace, &pid, &book).unwrap();
    let body = Review { chapter: None, ids: None, threshold_pct: default_threshold() };
    let report = analyze(&p, &pid, body, None).unwrap();
    let snapshot = report["snapshot"].as_str().unwrap();
    let fingerprint = report["signals"][0]["fingerprint"].as_str().unwrap();
    let revision = report["revision"].as_u64().unwrap();
    let dir = p.workspace.join(&pid);
    let deleted = root.path().join("deleted");
    let original = std::fs::read(dir.join("project.json")).unwrap();
    AppState::delete_with_revision(&dir, || std::fs::rename(&dir, &deleted).map_err(|e| e.to_string())).unwrap();
    for response in [
        current(&p, &pid, snapshot).err().unwrap(),
        project_revision_at(&dir).map_err(failed).unwrap_err(),
        verify(&p, &pid, snapshot, fingerprint, revision).unwrap_err(),
    ] {
        assert_eq!(response.status(), StatusCode::CONFLICT);
        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX).await.unwrap();
        assert_eq!(serde_json::from_slice::<Value>(&bytes).unwrap()["error"], PROJECT_CHANGED);
    }
    assert!(!dir.exists());
    assert_eq!(std::fs::read(deleted.join("project.json")).unwrap(), original);
    assert_eq!(std::fs::read_to_string(deleted.join(".project.rev")).unwrap(), revision.to_string());
    assert_eq!(failed("cannot decode audio").status(), StatusCode::INTERNAL_SERVER_ERROR);
}

pub(crate) async fn review(State(state): State<AppState>, Path(pid): Path<String>, Json(body): Json<Review>)
    -> Result<Json<Value>, Response> {
    let p = paths(&state);
    joined(tokio::task::spawn_blocking(move || analyze(&p, &pid, body, None).map(Json)).await)?
}

pub(crate) async fn previews(State(state): State<AppState>, Path(pid): Path<String>, Json(body): Json<Previews>)
    -> Result<Json<Value>, Response> {
    if !(1..=16).contains(&body.join_ids.len()) || body.join_ids.iter().collect::<HashSet<_>>().len() != body.join_ids.len() {
        return Err(invalid("join_ids"));
    }
    let p = paths(&state);
    joined(tokio::task::spawn_blocking(move || {
        let project = cache(&p, &pid)?;
        let mut slot = project.lock().map_err(failed)?;
        let cache = slot.as_mut().filter(|c| c.snapshot == body.snapshot).ok_or_else(stale)?;
        let input = current(&p, &pid, &body.snapshot)?;
        let joins: HashMap<_, _> = cache.rows.windows(2).enumerate().map(|(i, pair)| (pair[0].join(&pair[1]), i)).collect();
        let mut pending = Vec::new();
        let mut response = Vec::new();
        for id in &body.join_ids {
            let &i = joins.get(id).ok_or_else(|| invalid("unknown join"))?;
            if !cache.rows[i].audible() || !cache.rows[i+1].audible() {
                response.push(json!({"join_id":id,"reason":"no_audio","url":null}));
                continue;
            }
            let token = match cache.files.get(id) {
                Some((token, _)) => token.clone(),
                None => {
                    let token = digest(&json!([pid,body.snapshot,id,project::new_id()]));
                    pending.push((i, id.clone(), token.clone()));
                    token
                }
            };
            response.push(json!({"join_id":id,"url":format!("/projects/{pid}/director/previews/{token}")}));
        }
        if !pending.is_empty() {
            let work = tempfile::tempdir().map_err(failed)?;
            let batch = Arc::new(tempfile::tempdir().map_err(failed)?);
            let indices: Vec<_> = pending.iter().map(|x| x.0).collect();
            let audio = review_montage::windows(&p, &pid, &input, &cache.rows, &indices, work.path());
            current(&p, &pid, &body.snapshot)?;
            for ((_, _, token), samples) in pending.iter().zip(audio.map_err(failed)?) {
                crate::audio::wavio::write_mono_f32(&batch.path().join(format!("{token}.wav")), &samples, SR).map_err(failed)?;
            }
            current(&p, &pid, &body.snapshot)?;
            for (_, id, token) in pending {
                cache.files.insert(id, (token, batch.clone()));
            }
        }
        Ok(Json(json!({"snapshot":body.snapshot,"previews":response})))
    }).await)?
}

pub(crate) async fn preview_audio(State(state): State<AppState>, Path((pid, token)): Path<(String, String)>, req: Request)
    -> Result<Response, Response> {
    let p = paths(&state);
    let (batch, path) = joined(tokio::task::spawn_blocking(move || {
        let missing = || refuse(StatusCode::NOT_FOUND, "preview_missing", "token");
        let project = cache(&p, &pid)?;
        if let Some(audio) = compare::audio(&p, &pid, &token)? {
            return Ok(audio);
        }
        let slot = project.lock().map_err(failed)?;
        let cache = slot.as_ref().ok_or_else(missing)?;
        let (name, batch) = cache.files.values().find(|(name, _)| name == &token).ok_or_else(missing)?;
        current(&p, &pid, &cache.snapshot)?;
        Ok::<_, Response>((batch.clone(), batch.path().join(format!("{name}.wav"))))
    }).await)??;
    let mut response = serve_file_range(&path, req, None).await;
    drop(batch);
    response.headers_mut().insert(axum::http::header::CACHE_CONTROL, axum::http::HeaderValue::from_static("no-store"));
    Ok(response)
}
