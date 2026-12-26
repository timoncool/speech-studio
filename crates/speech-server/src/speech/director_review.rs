use super::{api::paths, jobs::SR, project, review_montage::{self, digest, Inputs, Row}, SpeechPaths};
use crate::{app::{joined, project_revision_at, refuse, serve_file_range}, AppState};
use axum::{extract::{Path, Request, State}, http::StatusCode, response::Response, Json};
use serde::Deserialize;
use serde_json::{json, Value};
use std::{collections::{HashMap, HashSet}, path::PathBuf, sync::{Arc, LazyLock, Mutex}};

#[cfg(test)]
mod tests;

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
    refuse(StatusCode::INTERNAL_SERVER_ERROR, "review_failed", detail.to_string())
}

struct Cache {
    snapshot: String,
    rows: Vec<Row>,
    files: HashMap<String, (String, Arc<tempfile::TempDir>)>,
}

type ProjectCache = Arc<Mutex<Option<Cache>>>;

fn cache(p: &SpeechPaths, pid: &str) -> Result<ProjectCache, Response> {
    static PROJECTS: LazyLock<Mutex<HashMap<PathBuf, ProjectCache>>> = LazyLock::new(Default::default);
    if !project::is_pid(pid) { return Err(invalid("pid")); }
    let dir = p.workspace.join(pid);
    if !dir.is_dir() { return Err(refuse(StatusCode::NOT_FOUND, "project_missing", pid)); }
    Ok(PROJECTS.lock().map_err(failed)?.entry(dir).or_default().clone())
}

fn current(p: &SpeechPaths, pid: &str, snapshot: &str) -> Result<Inputs, Response> {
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

struct Pace {
    seconds: f64,
    active: f64,
    wpm: Option<f64>,
    net: Option<f64>,
    reason: Option<String>,
}

impl Pace {
    fn measure(row: &Row) -> Self {
        let seconds = (row.end - row.at) as f64 / SR as f64;
        let pauses: f64 = row.words.windows(2).map(|w| w[1].1 - w[0].2).filter(|gap| *gap >= 1.0).sum();
        let active = seconds - pauses;
        let reason = if !row.audible() { Some(if !matches!(row.status.as_str(), "ready" | "modified" | "duration") { row.status.clone() } else { "no_audio".into() }) }
            else if row.words.is_empty() { Some("no_timings".into()) }
            else if row.words.len() < 2 { Some("too_few_words".into()) }
            else { None };
        let numerator = 60.0 * row.words.len() as f64;
        Self { seconds, active, wpm: reason.is_none().then(|| numerator / seconds),
            net: reason.is_none().then(|| numerator / active), reason }
    }
}

#[derive(Default)]
struct Reference {
    count: usize,
    total: f64,
    hash: blake3::Hasher,
}

fn report(cache: &Cache, selected: &[bool], revision: u64, threshold: f64) -> Value {
    let rows = &cache.rows;
    let pace: Vec<_> = rows.iter().map(Pace::measure).collect();
    let mut groups = HashMap::<_, Reference>::new();
    for (row, rate) in rows.iter().zip(&pace) {
        if let Some(net) = rate.net.filter(|_| row.approved) {
            let group = groups.entry((&row.speaker, &row.lang)).or_default();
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
        let mut compare = |kind: &str, baseline: Option<f64>, count: usize, scope: &str, other: Option<&str>| {
            let delta = rate.net.zip(baseline).map(|(net, base)| (net / base - 1.0) * 100.0);
            comparisons[kind] = json!({"id":other,"n":count,"wpm":baseline,"delta_pct":delta,
                "reason":if rate.reason.is_some() { rate.reason.as_deref() } else { baseline.is_none().then_some("no_reference") }});
            if let Some(change) = delta.filter(|d| d.abs() + 1e-10 >= threshold) {
                signals.push(json!({"id":row.id,"kind":kind,"delta_pct":change,
                    "fingerprint":digest(&json!([kind,row.fingerprint,scope,rate.net,baseline,count]))}));
            }
        };
        for (kind, index) in [("previous", i.checked_sub(1)), ("next", Some(i + 1))] {
            if let Some(j) = index.filter(|&j| j < rows.len()) {
                compare(kind, pace[j].net, usize::from(pace[j].net.is_some()), &rows[j].fingerprint, Some(&rows[j].id));
            } else {
                compare(kind, None, 0, "", None);
            }
        }
        if let Some(group) = groups.get(&(&row.speaker, &row.lang)) {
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

pub(crate) async fn review(State(state): State<AppState>, Path(pid): Path<String>, Json(body): Json<Review>)
    -> Result<Json<Value>, Response> {
    let p = paths(&state);
    joined(tokio::task::spawn_blocking(move || {
        let project = cache(&p, &pid)?;
        let mut slot = project.lock().map_err(failed)?;
        let input = Inputs::read(&p, &pid).map_err(failed)?;
        let selected = body.select(&input)?;
        if slot.as_ref().is_none_or(|c| c.snapshot != input.snapshot) {
            let rows = review_montage::build(&p, &pid, &input).map_err(failed)?;
            current(&p, &pid, &input.snapshot)?;
            *slot = Some(Cache { snapshot: input.snapshot, rows, files: HashMap::new() });
        }
        let revision = project_revision_at(&p.workspace.join(&pid)).map_err(failed)?;
        Ok(Json(report(slot.as_ref().unwrap(), &selected, revision, body.threshold_pct)))
    }).await)?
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
