use super::*;
use crate::{app, audio::qc, speech::{jobs::{self, director_candidate::{Candidate, binding, hash}}, storage}};
use std::collections::VecDeque;

#[cfg(test)]
mod tests;

type Reply = Result<Json<Value>, Response>;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Pronunciation {
    snapshot: String,
    block_id: String,
    take: u32,
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum Against { Current, Approved, Baseline }

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Compare {
    snapshot: String,
    block_id: String,
    candidate: u32,
    against: Against,
    baseline_id: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum Choice { A, B, Tie, Close }

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Decision {
    comparison_token: String,
    choice: Choice,
}

struct Pair {
    token: String,
    request: Compare,
    numbers: [u32; 2],
    binding: String,
    baseline: Option<String>,
}

struct Preview {
    project: PathBuf,
    revision: u64,
    snapshot: String,
    batch: Arc<tempfile::TempDir>,
    names: Vec<String>,
    pair: Option<Pair>,
}

static PREVIEWS: Mutex<VecDeque<Arc<Preview>>> = Mutex::new(VecDeque::new());

impl Preview {
    fn new(p: &SpeechPaths, pid: &str, snapshot: &str) -> Result<Self, Response> {
        cache(p, pid)?;
        let project = p.workspace.join(pid);
        Ok(Self {
            revision: project_revision_at(&project).map_err(failed)?, project,
            snapshot: snapshot.to_owned(), batch: Arc::new(tempfile::tempdir().map_err(failed)?),
            names: Vec::new(), pair: None,
        })
    }

    fn write(&mut self, pid: &str, samples: &[f32]) -> Result<String, Response> {
        let name = uuid::Uuid::new_v4().simple().to_string();
        crate::audio::wavio::write_mono_f32(&self.batch.path().join(format!("{name}.wav")), samples, SR).map_err(failed)?;
        let url = format!("/projects/{pid}/director/previews/{name}");
        self.names.push(name);
        Ok(url)
    }

    fn verify(&self, p: &SpeechPaths, pid: &str) -> Result<(), Response> {
        current(p, pid, &self.snapshot)?;
        if project_revision_at(&self.project).map_err(failed)? != self.revision { return Err(stale()); }
        Ok(())
    }

    fn publish(self, p: &SpeechPaths, pid: &str) -> Result<(), Response> {
        self.verify(p, pid)?;
        let mut entries = PREVIEWS.lock().map_err(failed)?;
        if entries.len() >= 64 { entries.pop_front(); }
        entries.push_back(Arc::new(self));
        Ok(())
    }
}

pub(super) fn audio(p: &SpeechPaths, pid: &str, token: &str)
    -> Result<Option<(Arc<tempfile::TempDir>, PathBuf)>, Response>
{
    let entry = PREVIEWS.lock().map_err(failed)?.iter().find(|e|
        e.project == p.workspace.join(pid) && e.names.iter().any(|name| name == token)
    ).cloned();
    let Some(entry) = entry else { return Ok(None) };
    entry.verify(p, pid)?;
    Ok(Some((entry.batch.clone(), entry.batch.path().join(format!("{token}.wav")))))
}

struct Clip {
    lead: usize,
    start: usize,
    end: usize,
    samples: Vec<f32>,
    words: Vec<(String, f64, f64)>,
    lang: String,
    neighbors: Vec<Value>,
}

fn render(p: &SpeechPaths, pid: &str, input: &mut Inputs, id: &str, n: u32, context: bool) -> Result<Clip, Response> {
    let index = input.project.blocks().position(|b| b.id == id).ok_or_else(|| invalid("block_id"))?;
    if input.status[index] == "skipped" { return Err(invalid("skipped block")); }
    let b = input.project.block_mut(id).ok_or_else(stale)?;
    let take = b.takes.iter().find(|t| t.n == n && t.pending_recording.is_none()).ok_or_else(stale)?;
    if !project::recording_file(&take.file) { return Err(stale()); }
    b.active = Some(n);
    input.status[index] = "ready".into();
    let rows = review_montage::build(p, pid, input).map_err(failed)?;
    let target = &rows[index];
    if !target.audible() { return Err(stale()); }
    let in_chapter = |r: &&Row| r.chapter == target.chapter && r.audible();
    let previous = rows[..index].iter().rev().find(in_chapter);
    let next = rows[index+1..].iter().find(in_chapter);
    let mut start = target.at;
    let mut end = target.end;
    let mut neighbors = Vec::new();
    if context {
        if let Some(left) = previous {
            start = start.min(left.at.max(start.saturating_sub(2 * SR as usize)));
        }
        if let Some(right) = next {
            end = end.max(right.end.min(end.saturating_add(2 * SR as usize)));
        }
        for row in [previous, next].into_iter().flatten() {
            neighbors.push(json!({"block_id":row.id,"start":row.at,"end":row.end}));
        }
    }
    let work = tempfile::tempdir().map_err(failed)?;
    let mut placer = jobs::Placer::new(&input.project, SR);
    let mut samples = vec![0.0; end - start];
    for (row, block) in rows.iter().zip(input.project.blocks()) {
        if !row.audible() { continue; }
        if row.chapter != target.chapter || (!context && row.id != id) || row.rendered_end() <= start || row.at >= end {
            let take = block.takes.iter().find(|t| Some(t.n) == row.take).ok_or_else(stale)?;
            placer.place(block, take.fit_lead, row.rendered_end() - row.at);
            continue;
        }
        let clip = jobs::render_block(p, pid, work.path(), &mut placer, block).map_err(failed)?;
        if clip.at != row.at || clip.at + clip.samples.len() != row.rendered_end() { return Err(stale()); }
        let mut sound = clip.samples;
        if row.end < row.rendered_end() {
            let original = sound.clone();
            jobs::cut_tail(&mut sound, 0, &original, row.end - row.at);
        }
        for k in start.max(row.at)..end.min(row.rendered_end()) {
            samples[k-start] += sound[k-row.at];
        }
    }
    Ok(Clip { lead:target.at-start, start:target.at, end:target.end, samples, words:target.words.clone(), lang:target.lang.clone(), neighbors })
}

pub(crate) async fn pronunciation(State(state): State<AppState>, Path(pid): Path<String>, Json(body): Json<Pronunciation>) -> Reply {
    let p = paths(&state);
    joined(tokio::task::spawn_blocking(move || {
        let mut preview = Preview::new(&p, &pid, &body.snapshot)?;
        let mut input = current(&p, &pid, &body.snapshot)?;
        let id = &body.block_id;
        let identity = |input: &Inputs| -> Result<String, Response> {
            let block = input.project.blocks().find(|b| b.id == *id).ok_or_else(|| invalid("block_id"))?;
            let take = block.takes.iter().find(|t| t.n == body.take && t.pending_recording.is_none())
                .filter(|t| project::recording_file(&t.file)).ok_or_else(stale)?;
            let audio = hash(&jobs::takes_dir(&p,&pid).join(&take.file)).map_err(|_| stale())?;
            Ok(digest(&json!([take,audio])))
        };
        let before = identity(&input)?;
        let clip = render(&p, &pid, &mut input, id, body.take, false)?;
        let b = input.project.blocks().find(|b| b.id == *id).ok_or_else(stale)?;
        let take = b.takes.iter().find(|t| t.n == body.take).ok_or_else(stale)?;
        let check = take.qc.as_ref().filter(|c| c.text_checked);
        let spoken = take.spoken_text.as_deref().filter(|s| !s.trim().is_empty());
        let expected = spoken.map(|s| qc::normalize_in(s, &clip.lang));
        let transcript = check.map(|c| c.heard.as_str()).filter(|s| !s.trim().is_empty());
        let heard = transcript.map(|s| qc::normalize_in(s, &clip.lang));
        let audible = qc::normalize_in(&dub_asr::join_text(clip.words.iter().map(|w| w.0.as_str())), &clip.lang);
        let complete = check.is_some_and(|c| c.timed.len() == clip.words.len() && !audible.is_empty())
            && heard.as_ref() == Some(&audible) && expected.as_ref().is_some_and(|w| !w.is_empty());
        let diff = expected.as_ref().zip(heard.as_ref()).filter(|(words, heard)| !words.is_empty() && !heard.is_empty())
            .map(|(words, heard)| qc::word_diff(words, heard));
        let status = if check.is_none() { "listen" } else if complete { "checked" } else { "partial" };
        let url = preview.write(&pid, &clip.samples)?;
        let fresh = current(&p, &pid, &body.snapshot)?;
        if identity(&fresh)? != before { return Err(stale()); }
        preview.publish(&p, &pid)?;
        Ok(Json(json!({"block_id":id,"take":body.take,"url":url,"sample_rate":SR,"start":clip.start,"end":clip.end,
            "status":status,"coverage":{"complete":complete,"timed":check.map(|_|clip.words.len()),"heard":heard.as_ref().map(Vec::len)},
            "spoken":spoken,"heard":transcript,"timed":check.map(|_|&clip.words),"diff":diff,
            "passed":check.filter(|_|complete).map(|c| c.ok()),"issues":take.qc.as_ref().map(|c|&c.issues),
            "notes":take.qc.as_ref().map(|c|&c.notes)})))
    }).await)?
}

#[derive(Deserialize)]
#[serde(untagged)]
pub(crate) enum CandidateRequest {
    Single(Candidate),
    Ensemble(jobs::ensemble::Request),
}

pub(crate) async fn candidate(
    State(state): State<AppState>, Path(pid): Path<String>,
    headers: axum::http::HeaderMap, Json(body): Json<CandidateRequest>,
) -> Reply {
    let body = match body {
        CandidateRequest::Ensemble(request) => return jobs::ensemble::audition(&state, pid, &headers, request).await,
        CandidateRequest::Single(candidate) => candidate,
    };
    let p = paths(&state);
    let project = pid.clone();
    let job = joined(tokio::task::spawn_blocking(move || {
        cache(&p, &project)?;
        let revision = project_revision_at(&p.workspace.join(&project)).map_err(failed)?;
        let input = current(&p, &project, &body.snapshot)?;
        let expected = body.prepare(&p, &project, input.project).map_err(|e| invalid(&e))?;
        if project_revision_at(&p.workspace.join(&project)).map_err(failed)? != revision { return Err(stale()); }
        let job: crate::jobs::JobFn = Box::new(move |progress| body.run(&p, &project, revision, expected, &|ev| progress(ev)));
        Ok::<_, Response>(job)
    }).await)??;
    let meta = crate::jobs::JobMeta::new(crate::jobs::JobKind::Synth, Some(&pid));
    let job_id = state.jobs.enqueue(meta, job).await.map_err(app::enqueue_error)?;
    Ok(Json(json!({"job_id":job_id})))
}

impl Compare {
    fn resolve(&self, p: &SpeechPaths, pid: &str, book: &project::SpeechProject) -> Result<(u32, Option<String>), Response> {
        let chapter = book.chapters.iter().find(|c| c.blocks.iter().any(|b| b.id == self.block_id))
            .ok_or_else(|| invalid("block_id"))?;
        let block = chapter.blocks.iter().find(|b| b.id == self.block_id).ok_or_else(stale)?;
        if matches!(self.against, Against::Baseline) != self.baseline_id.is_some() { return Err(invalid("baseline_id")); }
        let (number, baseline) = match self.against {
            Against::Current => (block.active.ok_or_else(stale)?, None),
            Against::Approved => (project::approved_number(block).ok_or_else(stale)?, None),
            Against::Baseline => {
                let id = self.baseline_id.as_deref().ok_or_else(stale)?;
                if id.len() != 32 || !id.bytes().all(|c| c.is_ascii_hexdigit()) { return Err(invalid("baseline_id")); }
                let key = digest(&json!([pid,chapter.id]));
                let path = p.workspace.join(pid).join(format!("director-baselines-{key}.json"));
                if !std::fs::symlink_metadata(&path).is_ok_and(|m| m.is_file()) { return Err(stale()); }
                let catalog: Vec<Value> = serde_json::from_slice(&std::fs::read(path).map_err(failed)?).map_err(failed)?;
                let mut matches = catalog.iter().filter(|v| v["header"]["id"] == id);
                let entry = matches.next().ok_or_else(stale)?;
                if matches.next().is_some() || entry["pid"] != pid || entry["header"]["chapter"] != chapter.id { return Err(stale()); }
                let mut blocks = entry["blocks"].as_array().ok_or_else(stale)?.iter().filter(|v| v["id"] == block.id);
                let saved = blocks.next().ok_or_else(stale)?;
                let n = saved["take"].as_u64().and_then(|n| u32::try_from(n).ok()).ok_or_else(stale)?;
                let take = block.takes.iter().find(|t| t.n == n).ok_or_else(stale)?;
                if blocks.next().is_some() || !project::recording_file(&take.file) || saved["file"] != take.file
                    || saved["hash"] != hash(&jobs::takes_dir(p,pid).join(&take.file)).map_err(|_| stale())?
                    || saved["montage"]["start"].is_null()
                    || saved["montage"]["controls"]["cut"] != json!(take.cut)
                    || saved["montage"]["controls"]["fit_lead"] != json!(take.fit_lead)
                { return Err(stale()); }
                (n, Some(digest(entry)))
            }
        };
        if number == self.candidate { return Err(invalid("identical sides")); }
        jobs::director_candidate::verify_trial(p, pid, book, block, self.candidate).map_err(|_| stale())?;
        Ok((number, baseline))
    }
}

pub(crate) async fn compare(State(state): State<AppState>, Path(pid): Path<String>, Json(body): Json<Compare>) -> Reply {
    let p = paths(&state);
    joined(tokio::task::spawn_blocking(move || {
        let mut preview = Preview::new(&p, &pid, &body.snapshot)?;
        let mut input = current(&p, &pid, &body.snapshot)?;
        let (other, baseline) = body.resolve(&p, &pid, &input.project)?;
        let mut numbers = [body.candidate, other];
        if uuid::Uuid::new_v4().as_bytes()[0] & 1 != 0 { numbers.swap(0, 1); }
        let id = &body.block_id;
        let proof = binding(&p, &pid, &input.project, id, &numbers).map_err(|_| stale())?;
        let a = render(&p, &pid, &mut input, id, numbers[0], true)?;
        let b = render(&p, &pid, &mut input, id, numbers[1], true)?;
        let lead = a.lead.min(b.lead);
        let shared_end = lead + (a.end-a.start).min(b.end-b.start);
        let mut side = |clip: Clip| -> Result<Value, Response> {
            let samples = &clip.samples[clip.lead-lead..];
            let url = preview.write(&pid, samples)?;
            Ok(json!({"url":url,"start":clip.start,"end":clip.end,"anchor":lead,
                "neighbors":clip.neighbors,"length":samples.len()}))
        };
        let token = uuid::Uuid::new_v4().simple().to_string();
        let result = json!({"comparison_token":token,"sample_rate":SR,"lead_in":lead,"interval":[0,shared_end],
            "a":side(a)?,"b":side(b)?});
        let fresh = current(&p, &pid, &body.snapshot)?;
        if binding(&p, &pid, &fresh.project, id, &numbers).map_err(|_| stale())? != proof
            || body.resolve(&p,&pid,&fresh.project)? != (other,baseline.clone()) { return Err(stale()); }
        preview.pair = Some(Pair { token, request:body, numbers, binding:proof, baseline });
        preview.publish(&p, &pid)?;
        Ok(Json(result))
    }).await)?
}

pub(crate) async fn compare_decision(State(state): State<AppState>, Path(pid): Path<String>, Json(body): Json<Decision>) -> Reply {
    let p = paths(&state);
    joined(tokio::task::spawn_blocking(app::carry(move || {
        if body.comparison_token.starts_with("engine-") {
            let picked = match body.choice {
                Choice::A => Some(0),
                Choice::B => Some(1),
                Choice::Tie | Choice::Close => None,
            };
            return jobs::engine_ab::decide(&p, &pid, &body.comparison_token, picked, matches!(body.choice, Choice::Close))
                .map(Json).map_err(failed);
        }
        let entry = {
            let mut entries = PREVIEWS.lock().map_err(failed)?;
            let index = entries.iter().position(|e| e.project == p.workspace.join(&pid)
                && e.pair.as_ref().is_some_and(|pair| pair.token == body.comparison_token)).ok_or_else(stale)?;
            entries.remove(index).ok_or_else(stale)?
        };
        let pair = entry.pair.as_ref().ok_or_else(stale)?;
        let id = &pair.request.block_id;
        let verify = |book: &project::SpeechProject| {
            let (other, baseline) = pair.request.resolve(&p,&pid,book).map_err(|_| stale())?;
            if !pair.numbers.contains(&other) || baseline != pair.baseline ||
                binding(&p,&pid,book,id,&pair.numbers).map_err(|_| stale())? != pair.binding { return Err(stale()); }
            Ok(())
        };
        let input = current(&p, &pid, &entry.snapshot)?;
        verify(&input.project)?;
        if project_revision_at(&entry.project).map_err(failed)? != entry.revision { return Err(stale()); }
        let selected = match body.choice {
            Choice::A => Some(pair.numbers[0]),
            Choice::B => Some(pair.numbers[1]),
            Choice::Tie | Choice::Close => None,
        };
        let active = input.project.blocks().find(|b| b.id == *id).ok_or_else(stale)?.active;
        let changed = selected.is_some() && selected != active;
        if changed {
            app::with_exact_project_revision(entry.revision, || storage::try_edit(&p.workspace, &pid, |book| {
                verify(book).map_err(|_| format!("{PROJECT_CHANGED}: comparison changed"))?;
                let b = book.block_mut(id).ok_or_else(|| format!("{PROJECT_CHANGED}: missing block"))?;
                if selected == Some(pair.request.candidate) {
                    let take = b.takes.iter_mut().find(|t| Some(t.n) == selected)
                        .ok_or_else(|| format!("{PROJECT_CHANGED}: missing candidate"))?;
                    if let Some(trial) = take.alignment_trial.take() {
                        b.match_previous = trial.link;
                    }
                }
                b.active = selected;
                if b.pinned.is_some() { b.pinned = selected; }
                Ok(())
            })).map_err(failed)?;
        }
        Ok(Json(json!({"changed":changed,"active":selected.or(active)})))
    })).await)?
}
