use super::{capture::Access, lease::Ticket, *};
use crate::performance::types::Storage;
use serde::Deserialize;

mod style_measure;
mod rhythm_proposals;
mod private;
#[path = "../acting/line_storage.rs"]
mod line_storage;
use line_storage::Retain;
pub(crate) use private::{audition, PrivateEnabled};

use crate::performance::types::{
    digest, line_language_plan_digest, Availability, Candidate, Focus, LineAnchor, LineLexicalUnit,
    LineReviewContext, PerformancePlan, PerformanceSample, Transcript,
};
use crate::speech::{api, jobs::acting::{self, line as engine}};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};

#[derive(Clone)]
pub(crate) struct LineEnabled;

#[derive(Clone, Default)]
pub(super) struct History(
    Arc<Mutex<HashMap<(Uuid, String), Review>>>,
    Arc<Mutex<HashMap<(Uuid, Uuid), line_storage::Receipt>>>,
);

impl History {
    pub(super) fn forget(&self, nonce: Uuid) -> Result<(), Response> {
        self.0.lock().map_err(|_| denied())?.retain(|(id, _), _| *id != nonce);
        self.1.lock().map_err(|_| denied())?.retain(|(id, _), _| *id != nonce);
        Ok(())
    }
}

#[derive(Clone)]
struct Review {
    id: Uuid,
    sample: Uuid,
    context: LineReviewContext,
    voice: String,
    dictionary: String,
    cut_hash: String,
    wav_hash: Option<blake3::Hash>,
    reopened: bool,
    transcript: Transcript,
    words: Vec<engine::Word>,
    units: Vec<LineLexicalUnit>,
    anchors: Vec<LineAnchor>,
    focus: Option<Click>,
    plan: Option<(String, PerformancePlan)>,
    audition: Option<Arc<private::Slot>>,
}

#[derive(Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct Click {
    focus: Focus,
    frame: u32,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Analyze {
    request_id: String,
    sample_id: String,
    rev: u32,
    reading: crate::performance::types::TextRevision,
    language: String,
    asr: Option<String>,
    pronunciation_confirmed: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Listen {
    request_id: String,
    review_id: String,
    frames: [u32; 2],
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Recheck {
    request_id: String,
    review_id: String,
    units: Vec<LineLexicalUnit>,
    transcript: Option<String>,
    anchors: Vec<LineAnchor>,
    focus: Option<Click>,
    pronunciation_confirmed: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Preview {
    review_id: String,
    candidate: Candidate,
    confirmed: plans::Confirmations,
}

enum Action {
    Analyze(Analyze),
    Reopen(Analyze),
    Retain(Retain),
    Listen(Listen),
    Recheck(Recheck),
    Rhythm(rhythm_proposals::RequestBody),
    Preview(Preview),
    Audition(private::Command),
}

fn uuid(value: &str) -> Result<Uuid, String> {
    Uuid::parse_str(value).ok().filter(|id| !id.is_nil() && id.to_string() == value)
        .ok_or_else(|| "bad_request".into())
}

fn line_error(error: &str) -> Response {
    let status = match error {
        "acting_forbidden" => return denied(),
        "request_conflict" => StatusCode::CONFLICT,
        "bad_request" | "invalid_frames" => StatusCode::BAD_REQUEST,
        "line_mismatch" | "source_pause_unverified" | "line_asr_missing" | "line_asr_failed"
            | "missing_voice" | "confirmation_required" => StatusCode::UNPROCESSABLE_ENTITY,
        e if e.starts_with(app::PROJECT_CHANGED) => return changed(),
        _ => return app::refuse(StatusCode::SERVICE_UNAVAILABLE, "acting_unavailable", "line"),
    };
    app::refuse(status, error, "line")
}

pub(crate) async fn handle(
    State(state): State<AppState>, Path((pid, block)): Path<(String, String)>,
    Extension(Expected(expected)): Extension<Expected>, route: axum::extract::MatchedPath, request: Request,
) -> Result<Response, Response> {
    let (parts, body) = request.into_parts();
    if parts.extensions.get::<LineEnabled>().is_none() { return Err(StatusCode::NOT_FOUND.into_response()); }
    let headers = parts.headers;
    let (owner, nonce) = credentials(&headers, pid.clone())?;
    let nonce = nonce.ok_or_else(denied)?;
    state.acting_leases.verify(&owner, nonce)?;
    let bad = || line_error("bad_request");
    let revision = expected.ok_or_else(bad)?;
    if !headers.get(header::CONTENT_TYPE).and_then(|h| h.to_str().ok())
        .and_then(|s| s.split(';').next()).is_some_and(|s| s.trim().eq_ignore_ascii_case("application/json"))
    {
        return Err(bad());
    }
    let bytes = axum::body::to_bytes(body, 65536).await.map_err(|_| bad())?;
    if bytes.iter().find(|b| !b.is_ascii_whitespace()) != Some(&b'{') { return Err(bad()); }
    let action = match route.as_str().rsplit('/').next() {
        Some("analyze") => Action::Analyze(serde_json::from_slice(&bytes).map_err(|_| bad())?),
        Some("reopen") => Action::Reopen(serde_json::from_slice(&bytes).map_err(|_| bad())?),
        Some("retain") => Action::Retain(serde_json::from_slice(&bytes).map_err(|_| bad())?),
        Some("listen") => Action::Listen(serde_json::from_slice(&bytes).map_err(|_| bad())?),
        Some("recheck") => Action::Recheck(serde_json::from_slice(&bytes).map_err(|_| bad())?),
        Some("rhythm") => Action::Rhythm(serde_json::from_slice(&bytes).map_err(|_| bad())?),
        Some("preview") => Action::Preview(serde_json::from_slice(&bytes).map_err(|_| bad())?),
        _ => return Err(bad()),
    };
    let request_id = match &action {
        Action::Analyze(a) | Action::Reopen(a) => &a.request_id,
        Action::Retain(a) => &a.request_id,
        Action::Listen(a) => &a.request_id,
        Action::Recheck(a) => &a.request_id,
        Action::Rhythm(a) => &a.request_id,
        Action::Preview(a) => &a.candidate.request_id,
        Action::Audition(_) => return Err(bad()),
    };
    let request_id = uuid(request_id).map_err(|_| bad())?;
    let identity = [route.as_str().as_bytes(), b"\0", block.as_bytes(), b"\0", &bytes].concat();
    let ticket = Ticket::begin(&state, owner.clone(), nonce, revision, "performance/line",
        request_id, &identity).map_err(line_error)?;
    if matches!(action, Action::Retain(_)) || ticket.is_none() {
        let (sender, _receiver) = tokio::sync::oneshot::channel::<()>();
        return app::joined(tokio::task::spawn_blocking(app::carry(move || {
            if ticket.is_none() {
                state.acting_leases.verify_replay(&owner, nonce, "performance/line", request_id)?;
                if matches!(action, Action::Retain(_)) {
                    return line_storage::replay(&state, &headers, &owner, nonce, revision, &block, request_id);
                }
                if !matches!(action, Action::Preview(_)) { return Err("request_conflict".into()); }
            }
            execute(&state, &headers, &pid, &block, nonce, revision, ticket.as_ref(), action,
                || sender.is_closed(), engine::recognize)
        })).await)?.map_err(|e| line_error(&e));
    }
    let ticket = ticket.ok_or_else(|| line_error("request_conflict"))?;
    if matches!(&action, Action::Rhythm(a) if a.renders()) {
        return rhythm_proposals::enqueue(state, headers, owner, nonce, block, revision, ticket, action).await;
    }
    let work = state.clone();
    // The public queue and SSE only see null. The private channel never carries a lease.
    let (send, receive) = tokio::sync::oneshot::channel();
    let analyze = matches!(&action, Action::Analyze(_) | Action::Reopen(_));
    let job = ticket.enqueue(&state, crate::jobs::JobKind::Analyze, move |mut ticket, _| {
        let result = execute(&work, &headers, &pid, &block, nonce, revision, Some(&ticket), action,
            || send.is_closed(), engine::recognize);
        if analyze && result.is_ok() {
            let history = work.acting_leases.lines.clone();
            tokio::spawn(async move {
                ticket.revoked().await;
                if history.forget(nonce).is_err() { tracing::error!("line history unavailable"); }
            });
        }
        send.send(result).map_err(|_| crate::jobs::CANCELLED.to_string())?;
        Ok(Value::Null)
    }).await.map_err(|_| line_error("request_conflict"))?;
    let result = receive.await.map_err(|_| line_error("acting_unavailable"))?;
    let _ = state.jobs.wait(&job, 1).await;
    state.acting_leases.verify(&owner, nonce)?;
    if app::project_revision_at(&state.workspace.join(&owner.pid))
        .map_err(|_| line_error("acting_unavailable"))? != revision
    {
        return Err(changed());
    }
    result.map_err(|e| line_error(&e))
}

// An expansion shares a source span; Han scalars can share one timed word.
fn groups(units: &[LineLexicalUnit]) -> Vec<LineLexicalUnit> {
    let mut groups: Vec<LineLexicalUnit> = Vec::new();
    for (i, unit) in units.iter().enumerate() {
        if let Some(group) = groups.last_mut().filter(|_| {
            units[i - 1].source == unit.source || units[i - 1].frames == unit.frames
        }) {
            group.source[1] = unit.source[1];
            group.transcript[1] = unit.transcript[1];
            group.frames[1] = unit.frames[1];
        } else {
            groups.push(unit.clone());
        }
    }
    groups
}

fn clip(units: &[LineLexicalUnit], audio: &crate::performance::types::AudioSlice,
    pcm: &[f32], frames: [u32; 2]) -> Result<Response, String> {
    let [from, to] = frames;
    if from < audio.from || to > audio.to || from >= to
        || !groups(units).iter().any(|u| u.frames == frames)
    {
        return Err("invalid_frames".into());
    }
    let samples = pcm.get((from - audio.from) as usize..(to - audio.from) as usize).ok_or("invalid_frames")?;
    let wav = crate::audio::wavio::encode_wav(samples, audio.sample_rate as i32, 1);
    Ok(([(header::CONTENT_TYPE, "audio/wav")], wav).into_response())
}

impl Review {
    fn update(&mut self, action: Recheck, editable: bool) -> Result<(), String> {
        if action.units != self.units || !action.pronunciation_confirmed {
            return Err("line_mismatch".into());
        }
        if action.anchors.windows(2).any(|pair| pair[0].after >= pair[1].after)
            || action.anchors.iter().any(|anchor| !self.units.windows(2).any(|pair| {
                pair[0].source[1] == anchor.after && pair[0].source != pair[1].source
                    && (pair[0].frames[1]..pair[1].frames[0]).contains(&anchor.frame)
            }))
        {
            return Err("invalid_frames".into());
        }
        if let Some(text) = action.transcript {
            if !editable || text.trim().is_empty() || !action.anchors.is_empty() || action.focus.is_some() {
                return Err("line_mismatch".into());
            }
            self.transcript.text = text;
            self.transcript.rev = self.transcript.rev.checked_add(1).ok_or("request_conflict")?;
            self.context.transcript_rev = self.transcript.rev;
            self.context.transcript_digest = digest(&self.transcript.text);
        }
        self.anchors = action.anchors;
        self.focus = action.focus;
        self.plan = None;
        self.audition = None;
        self.id = Uuid::new_v4();
        Ok(())
    }
}

fn execute(
    state: &AppState, headers: &HeaderMap, pid: &str, block: &str, nonce: Uuid, revision: u64,
    ticket: Option<&Ticket>, action: Action, disconnected: impl Fn() -> bool,
    recognize: impl FnOnce(&crate::speech::SpeechPaths, &PerformanceSample, &[f32], Option<&str>)
        -> Result<(Transcript, Vec<engine::Word>), String>,
) -> Result<Response, String> {
    crate::jobs::check_cancelled()?;
    if disconnected() { return Err(crate::jobs::CANCELLED.into()); }
    let paths = api::paths(state);
    let book = acting::read_book(&paths, pid, revision).map_err(|_| app::PROJECT_CHANGED)?;
    let line = book.blocks().find(|b| b.id == block && !b.hidden).ok_or("request_conflict")?;
    let role = book.performance.iter().flat_map(|d| d.characters.iter().flatten())
        .find(|r| r.speaker == line.speaker).ok_or("line_mismatch")?;
    let access = Access::bind(state, headers, pid.into(), revision, block.into(), Some(role.id.clone()))?;
    let history = &state.acting_leases.lines;
    let key = (nonce, block.to_string());
    let previous = match &action {
        Action::Analyze(_) | Action::Reopen(_) => None,
        Action::Retain(a) => Some(&a.review_id),
        Action::Listen(a) => Some(&a.review_id),
        Action::Recheck(a) => Some(&a.review_id),
        Action::Rhythm(a) => Some(&a.review_id),
        Action::Preview(a) => Some(&a.review_id),
        Action::Audition(a) => Some(&a.review_id),
    };
    let old = previous.map(|id| {
        let id = uuid(id)?;
        history.0.lock().map_err(|_| "acting_unavailable")?.get(&key)
            .filter(|r| r.id == id && r.context.language_plan_rev == revision)
            .cloned().ok_or_else(|| String::from("request_conflict"))
    }).transpose()?;
    if let Action::Preview(preview) = &action {
        if ticket.is_none() && !old.as_ref().and_then(|r| r.plan.as_ref())
            .is_some_and(|(request, _)| request == &preview.candidate.request_id)
        {
            return Err("request_conflict".into());
        }
    }
    let id = match &action {
        Action::Analyze(a) | Action::Reopen(a) => uuid(&a.sample_id)?,
        _ => old.as_ref().ok_or("request_conflict")?.sample,
    };
    let captures = &state.acting_leases.captures;
    if matches!(action, Action::Audition(_)) && !captures.live_line(id, nonce) {
        return Err("line_mismatch".into());
    }
    let reopened = matches!(action, Action::Reopen(_)) || old.as_ref().is_some_and(|r| r.reopened);
    let (sample, pcm, wav_hash) = captures.with_source(state, headers, &access, id, reopened, |_, sample, signal, hash| {
        Ok((sample.clone(), signal.to_vec(), hash))
    })?;
    let dictionary = engine::dictionary(&paths, &book).map_err(|_| "request_conflict")?;
    let cut_hash = line_storage::cut_hash(&pcm, sample.audio.sample_rate);
    if old.as_ref().is_some_and(|r| r.dictionary != dictionary) { return Err("request_conflict".into()); }
    let (preview, rows, permitted) = plans::line_inputs(&paths, &book, block, revision).map_err(|_| "line_mismatch")?;
    let language = acting::context(&book, line, &rows)?.binding.language_plan.clone().ok_or("line_mismatch")?;
    let target = engine::Target { original: line.text.clone(), language, preview, rows, permitted };
    target.language(&sample)?;
    let voice = engine::fingerprint(&paths, &book, block)
        .map_err(|e| if old.is_some() { "request_conflict".into() } else { e })?;
    let editable = sample.storage != Storage::Project && sample.transcript.is_none();
    let reading = &target.preview.reading;
    let context = |transcript: &Transcript| -> Result<LineReviewContext, String> {
        Ok(LineReviewContext {
            project_id: pid.into(), block_id: block.into(), sample_id: sample.id.clone(),
            sample_rev: sample.rev, audio: sample.audio.clone(), transcript_rev: transcript.rev,
            transcript_digest: digest(&transcript.text), original: reading.original.clone(),
            selected: reading.selected.clone(), prepared_digest: reading.prepared_digest.clone(),
            language_plan_digest: line_language_plan_digest(&target.language).map_err(|_| "line_mismatch")?,
            language_plan_rev: revision,
        })
    };
    let prior = old.as_ref().map(|r| r.id);
    let mut review = match (old, &action) {
        (Some(review), _) => {
            if review.context != context(&review.transcript)? || review.voice != voice || review.cut_hash != cut_hash
                || review.wav_hash != wav_hash || reopened && sample.transcript.as_ref() != Some(&review.transcript)
            {
                return Err("request_conflict".into());
            }
            review
        }
        (None, Action::Analyze(a) | Action::Reopen(a)) => {
            if !a.pronunciation_confirmed || a.rev != sample.rev || a.reading != reading.selected
                || a.language != sample.sample_lang
            {
                return Err("line_mismatch".into());
            }
            let model = a.asr.as_ref().map(|s| json!(s));
            let requested = app::recognition::parse_reference_asr(model.as_ref()).map_err(|_| "bad_request")?;
            let (mut transcript, words) = recognize(&paths, &sample, &pcm, requested.as_deref())?;
            if reopened {
                let saved = sample.transcript.as_ref().ok_or("request_conflict")?;
                target.review(&context(&transcript)?, &transcript, &words, &pcm, &[], None)?;
                transcript = saved.clone();
            }
            Review {
                dictionary, reopened, cut_hash, wav_hash,
                id: Uuid::new_v4(), sample: id, context: context(&transcript)?, voice,
                transcript, words, units: Vec::new(), anchors: Vec::new(), focus: None, plan: None, audition: None,
            }
        }
        _ => return Err("request_conflict".into()),
    };
    let mut listen = None;
    let mut candidate = None;
    let mut retain = None;
    let mut audition = None;
    let mut rhythm = None;
    match action {
        Action::Analyze(_) | Action::Reopen(_) => (),
        Action::Retain(a) => {
            a.check(&review, &sample)?;
            retain = Some(uuid(&a.request_id)?);
        }
        Action::Listen(a) => listen = Some(a.frames),
        Action::Recheck(a) => review.update(a, editable)?,
        Action::Rhythm(a) => rhythm = Some(a),
        Action::Audition(a) => {
            if sample.storage != Storage::Session { return Err("line_mismatch".into()); }
            a.confirm(line.approved_take.is_some() || line.pinned.is_some() || line.review == "approved")?;
            audition = Some(a);
        }
        Action::Preview(a) => {
            if !a.confirmed.language || !a.confirmed.reading
                || !a.confirmed.protected && (line.approved_take.is_some() || line.pinned.is_some() || line.review == "approved")
            {
                return Err("confirmation_required".into());
            }
            if !reopened { return Err("line_mismatch".into()); }
            candidate = Some(a.candidate);
        }
    }
    let checked = target.review(&review.context, &review.transcript, &review.words, &pcm, &review.anchors,
        review.focus.as_ref().map(|c| (&c.focus, c.frame)));
    let mut pause_failed = false;
    let mut pending = None;
    let proposal = rhythm.as_ref().is_some_and(|command| !command.renders());
    let response = match checked {
        Err(error) if error == "source_pause_unverified" => {
            pause_failed = true;
            line_error(&error)
        }
        Err(error) => return Err(error),
        Ok(evidence) => {
            let receipt = evidence.revalidate(&review.context).map_err(|_| "request_conflict")?;
            if prior.is_some() && !review.units.iter().map(|u| (u.source, u.frames))
                .eq(receipt.units.iter().map(|u| (u.source, u.frames)))
            {
                return Err("line_mismatch".into());
            }
            review.units.clone_from(&receipt.units);
            if let Some(command) = audition {
                return private::process(state, headers, &access, key, ticket, command, &review,
                    &sample, &pcm, target, &book, &evidence);
            }
            if let Some(command) = rhythm {
                let (response, render) = command.process(state, headers, &access, &book, &review,
                    &sample, &evidence, target)?;
                pending = render;
                response
            } else if let Some(frames) = listen {
                clip(&review.units, &sample.audio, &pcm, frames)?
            } else if let Some(candidate) = candidate {
                let rhythm_after = review.anchors.iter().map(|anchor| {
                    crate::performance::prosody_qc::SourcePause::verified(&evidence, &review.context,
                        anchor.after, &target.preview.mapped.source, &target.permitted)
                        .map(|_| anchor.after)
                }).collect::<Result<Vec<_>, _>>()?;
                let (plan, _, _) = target.plan(&paths, &book, &candidate, &review.voice, &sample, &review.context,
                    &evidence, review.focus.as_ref().map(|c| &c.focus))?;
                let reply = json!({"review_id":review.id.to_string(),"plan_id":plan.id,"route":plan.route,
                    "variant":"line","budget":1,"candidate":null,"rhythm_after":rhythm_after,
                    "reason_code":if rhythm_after.is_empty() { "source_pause_unverified" } else { "confirmation_required" },
                    "constraints":plan.constraints,"losses":plan.losses,"saved":false});
                review.plan = Some((candidate.request_id, plan));
                review.audition = None;
                Json(reply).into_response()
            } else {
                Json(json!({"review_id":review.id.to_string(),"context":review.context,"units":review.units,
                    "groups":groups(&review.units),
                    "transcript":review.transcript.text,"canEditTranscript":editable,"anchors":review.anchors})).into_response()
            }
        }
    };
    captures.with_source(state, headers, &access, id, reopened, |locked, current, signal, hash| {
        if current != &sample || signal != pcm.as_slice() || hash != review.wav_hash
            || engine::fingerprint(&paths, locked, block).map_err(|_| "request_conflict")? != review.voice
            || engine::dictionary(&paths, locked).map_err(|_| "request_conflict")? != review.dictionary
        {
            return Err("request_conflict".into());
        }
        let Some(ticket) = ticket else {
            let entries = history.0.lock().map_err(|_| "acting_unavailable")?;
            if review.plan.is_none() || !entries.get(&key).is_some_and(|active|
                active.id == review.id && active.plan == review.plan)
            {
                return Err("request_conflict".into());
            }
            return Ok(response);
        };
        let mut reply = response;
        ticket.commit_locked(state, || {
            if disconnected() { return Err(crate::jobs::CANCELLED.into()); }
            let mut entries = history.0.lock().map_err(|_| "acting_unavailable")?;
            if let Some(expected) = prior {
                let active = entries.get_mut(&key).filter(|r| r.id == expected).ok_or("request_conflict")?;
                if pause_failed {
                    active.plan = None;
                    active.audition = None;
                    return Ok(());
                }
                if let Some(render) = pending {
                    if active.plan != review.plan { return Err("request_conflict".into()); }
                    reply = Json(render.publish(locked, disconnected)?).into_response();
                    entries.remove(&key);
                    return Ok(());
                }
                if let Some(request) = retain {
                    reply = line_storage::publish(state, locked, &review, current, signal, nonce, request, disconnected)?;
                    entries.remove(&key);
                    return Ok(());
                }
            }
            if listen.is_none() && !proposal { entries.insert(key, review); }
            Ok(())
        })?;
        Ok(reply)
    })
}


#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Measure {
    request_id: String,
    role_id: Option<String>,
    source: Source,
    from: u32,
    to: u32,
    include_pitch: bool,
    save_parameters: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields, untagged)]
enum Source {
    Sample { sample_id: String, rev: u32, storage: Storage },
    Take { take: u32 },
}

fn failure(error: &str) -> Response {
    match error {
        "acting_forbidden" => denied(),
        "request_conflict" => app::refuse(StatusCode::CONFLICT, "request_conflict", "style"),
        "bad_request" => app::refuse(StatusCode::BAD_REQUEST, "bad_request", "style"),
        e if e.starts_with(app::PROJECT_CHANGED) => changed(),
        _ => app::refuse(StatusCode::SERVICE_UNAVAILABLE, "acting_unavailable", "style"),
    }
}

pub(crate) async fn measure(
    State(state): State<AppState>, Path((pid, block)): Path<(String, String)>,
    Extension(Expected(expected)): Extension<Expected>, request: Request,
) -> Result<Response, Response> {
    let (parts, body) = request.into_parts();
    let headers = parts.headers;
    let (owner, nonce) = credentials(&headers, pid.clone())?;
    let nonce = nonce.ok_or_else(denied)?;
    state.acting_leases.verify(&owner, nonce)?;
    let bad = || failure("bad_request");
    let revision = expected.ok_or_else(bad)?;
    if !headers.get(header::CONTENT_TYPE).and_then(|h| h.to_str().ok())
        .and_then(|s| s.split(';').next()).is_some_and(|s| s.trim().eq_ignore_ascii_case("application/json"))
    {
        return Err(bad());
    }
    let bytes = axum::body::to_bytes(body, 4096).await.map_err(|_| bad())?;
    if bytes.iter().find(|b| !b.is_ascii_whitespace()) != Some(&b'{') { return Err(bad()); }
    let action: Measure = serde_json::from_slice(&bytes).map_err(|_| bad())?;
    let request_id = Uuid::parse_str(&action.request_id).map_err(|_| bad())?;
    if request_id.is_nil() || request_id.to_string() != action.request_id || action.from >= action.to {
        return Err(bad());
    }
    let access = Access::bind(&state, &headers, pid, revision, block, action.role_id.clone())
        .map_err(|e| failure(&e))?;
    let ticket = Ticket::begin(&state, owner, nonce, revision, "performance/style", request_id, &bytes)
        .map_err(failure)?.ok_or_else(|| failure("request_conflict"))?;
    // Dropping the HTTP future must stop the blocking analysis as well.
    let (sender, _receiver) = tokio::sync::oneshot::channel::<()>();
    let include_pitch = action.include_pitch;
    let report = app::joined(tokio::task::spawn_blocking(app::carry(move || {
        style_measure::run(&state, &headers, &access, revision, &ticket, action, || sender.is_closed())
    })).await)?.map_err(|e| failure(&e))?;
    let mut body = json!(report);
    body["include_pitch"] = json!(include_pitch);
    let mut response = Json(body).into_response();
    response.headers_mut().insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    Ok(response)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::speech;
    use crate::performance::features;
    use axum::body::{Body, to_bytes};
    use tower::ServiceExt;

    fn fixture() -> (tempfile::TempDir, AppState, HeaderMap, String) {
        let root = tempfile::tempdir().unwrap();
        let workspace = root.path().join("workspace");
        std::fs::create_dir(&workspace).unwrap();
        std::fs::write(workspace.join("acting.json"), br#"{"m1":true,"m2":false}"#).unwrap();
        let state = AppState::new(root.path());
        let mut book = speech::from_text("Private", "Secret text.", "A");
        let block = &mut book.chapters[0].blocks[0];
        let id = block.id.clone();
        block.active = Some(1);
        block.approved_take = Some(1);
        block.review = "approved".into();
        block.takes.push(speech::project::Take {
            n: 1, file: "one.wav".into(), spoken_lang: Some("ru".into()),
            text: block.text.clone(), duration: 1.5, ..Default::default()
        });
        speech::save(&workspace, "book", &book).unwrap();
        let mut headers = HeaderMap::new();
        headers.insert("x-speech-window", "main".parse().unwrap());
        headers.insert("x-acting-editor", "one".parse().unwrap());
        capture::open_test(&state, &mut headers);
        (root, state, headers, id)
    }

    fn sample_request(id: Uuid, storage: Storage) -> Value {
        json!({
            "request_id":Uuid::new_v4().to_string(),
            "source":{"sample_id":id.to_string(),"rev":1,"storage":storage},
            "from":200,"to":16000,"include_pitch":true,"save_parameters":storage != Storage::Session
        })
    }

    #[tokio::test]
    async fn retention_and_revocation() {
        let _serial = crate::voices::record::CAPTURE_TEST.lock().await;
        app::RequestContext::new("window:main".into(), None).run(async {
            for mode in ["parameters", "project", "session", "revoked", "stale", "cancel"] {
                let (_root, state, headers, block) = fixture();
                let storage = match mode {
                    "project" => Storage::Project,
                    "session" => Storage::Session,
                    _ => Storage::Parameters,
                };
                let bind = |revision| Access::bind(&state, &headers, "book".into(), revision, block.clone(), None).unwrap();
                let captures = &state.acting_leases.captures;
                let id = captures.style_signal(&state, &headers, bind(1), storage);
                let revision = if storage == Storage::Project { 2 } else { 1 };
                let access = bind(revision);
                let (owner, nonce) = credentials(&headers, "book".into()).unwrap();
                let nonce = nonce.unwrap();
                let run = |body: Value, check: &dyn Fn() -> bool| {
                    let ticket = Ticket::begin(&state, owner.clone(), nonce, revision, "performance/style",
                        Uuid::new_v4(), body.to_string().as_bytes()).unwrap().unwrap();
                    style_measure::run(&state, &headers, &access, revision, &ticket,
                        serde_json::from_value(body).unwrap(), check)
                };
                let mut wrong = sample_request(id, storage);
                wrong["source"]["rev"] = json!(2);
                assert!(run(wrong, &|| false).is_err());
                let once = std::cell::Cell::new(false);
                let result = run(sample_request(id, storage), &|| {
                    if !once.replace(true) {
                        match mode {
                            "revoked" => state.acting_leases.close(&owner, nonce).unwrap(),
                            "stale" => speech::edit(&state.workspace, "book", |b| b.name = "Changed".into()).unwrap(),
                            _ => (),
                        }
                    }
                    mode == "cancel"
                });
                let book = speech::load(&state.workspace, "book").unwrap();
                let line = book.blocks().next().unwrap();
                assert_eq!((line.active, line.approved_take), (Some(1), Some(1)));
                let waves = std::fs::read_dir(state.workspace.join("book")).unwrap()
                    .filter(|entry| entry.as_ref().unwrap().path().extension().is_some_and(|e| e == "wav")).count();
                assert_eq!(waves, usize::from(storage == Storage::Project));
                if matches!(mode, "revoked" | "stale" | "cancel") {
                    assert!(once.get() && result.is_err(), "{mode}");
                    assert!(book.performance.is_none());
                } else {
                    let report = result.unwrap();
                    assert!(report.features.contains_key("span_st"));
                    if storage == Storage::Session {
                        assert!(book.performance.is_none());
                    } else {
                        let doc = book.performance.as_ref().unwrap();
                        let style = &doc.styles.as_ref().unwrap()[0];
                        assert_eq!(style.id, id.to_string());
                        assert_eq!(style.analyzer_version, features::VERSION);
                        assert_eq!(style.features.keys().collect::<Vec<_>>(), report.features.keys().collect::<Vec<_>>());
                        assert_eq!(doc.samples.as_ref().unwrap()[0].storage, storage);
                    }
                }
                if matches!(mode, "session" | "cancel") {
                    assert!(run(sample_request(id, storage), &|| false).is_err());
                }
            }
        }).await;
    }

    async fn read_json(response: Response) -> Value {
        assert_eq!(response.status(), StatusCode::OK);
        serde_json::from_slice(&to_bytes(response.into_body(), 8 << 20).await.unwrap()).unwrap()
    }

    #[tokio::test]
    async fn private_line_review() {
        if !crate::mcp::isolated_test("speech::acting_api::line::tests::private_line_review") { return; }
        let _serial = crate::voices::record::CAPTURE_TEST.lock().await;
        let root = tempfile::tempdir().unwrap();
        let workspace = root.path().join("workspace");
        std::fs::create_dir(&workspace).unwrap();
        std::fs::write(workspace.join("acting.json"), br#"{"m1":true,"m2":false}"#).unwrap();
        let mut state = AppState::new(root.path());
        state.voices_dir = root.path().join("voices");
        std::fs::create_dir_all(&state.voices_dir).unwrap();
        let mut book = speech::from_text("Book", "Мама дома", "A");
        book.settings.engine = crate::engines::supertonic::ENGINE.into();
        book.settings.lang = "ru".into();
        book.settings.auto_stress = false;
        let block = book.chapters[0].blocks[0].clone();
        book.performance = Some(serde_json::from_value(json!({
            "schema":1,"characters":[{"id":"reader","speaker":block.speaker,"traits":[],
            "moods":{},"locks":[],"overrides":{},"calibrations":[]}]
        })).unwrap());
        let example: Value = serde_json::from_str(include_str!("../../../../../contracts/performance-v1/example.json")).unwrap();
        let mut plan = example["plans"][0]["snapshot"]["languagePlan"].clone();
        plan["segments"] = json!([]);
        let selected = crate::performance::types::TextRevision {
            id: block.id.clone(), rev: 1, digest: digest(&block.text),
        };
        let choice = speech::acting::language::Selection {
            original: selected.clone(), selected: selected.clone(), approved: true, requires_translation: false,
            text: block.text.clone(), language_plan: serde_json::from_value(plan).unwrap(),
            language_confirmed: true, focus: None,
        };
        let reading = choice.prepare(&api::paths(&state), &book, &block).unwrap().reading;
        book.replace_reading(&block, Some((&reading, &choice.language_plan, &choice.text))).unwrap();
        speech::save(&workspace, "book", &book).unwrap();
        let router = crate::build_router(state.clone());
        let prepare = |storage: Storage, revision: u64, window: &str, editor: &str| {
            let mut headers = HeaderMap::new();
            headers.insert("x-speech-window", window.parse().unwrap());
            headers.insert("x-acting-editor", editor.parse().unwrap());
            capture::open_test(&state, &mut headers);
            let (owner, nonce) = credentials(&headers, "book".into()).unwrap();
            let nonce = nonce.unwrap();
            let base = revision - u64::from(storage == Storage::Project);
            let access = Access::bind(&state, &headers, "book".into(), base, block.id.clone(), Some("reader".into())).unwrap();
            let sample = state.acting_leases.captures.test_signal(&state, &headers, access, storage, Some(selected.clone()));
            let request = Uuid::new_v4();
            let ticket = Ticket::begin(&state, owner, nonce, revision, "performance/line", request, b"fixture").unwrap().unwrap();
            let action = Action::Analyze(Analyze {
                request_id: request.to_string(), sample_id: sample.to_string(), rev: 1, reading: selected.clone(),
                language: "ru".into(), asr: None, pronunciation_confirmed: true,
            });
            let response = execute(&state, &headers, "book", &block.id, nonce, revision, Some(&ticket), action, || false,
                |_, sample, _, _| {
                    let rate = f64::from(sample.audio.sample_rate);
                    let words = [("Мама", 500.0, 2000.0), ("дома", 4000.0, 7200.0)].into_iter()
                        .map(|(text, a, b)| crate::voices::ref_pick::Word {
                            word: text.into(), start: a / rate, end: b / rate,
                        }).collect();
                    engine::observations(app::recognition::Heard { text: block.text.clone(), words }, &sample.audio)
                }).unwrap();
            (nonce.to_string(), response)
        };
        let (nonce, response) = app::RequestContext::new("window:main".into(), None)
            .run(async { prepare(Storage::Session, 1, "main", "one") }).await;
        let review: Value = serde_json::from_slice(&to_bytes(response.into_body(), 65536).await.unwrap()).unwrap();
        let rate = review["context"]["audio"]["sampleRate"].as_u64().unwrap();
        assert_eq!(review["canEditTranscript"], true);
        let request = |operation: &str, body: Value| {
            AppState::author_line_request(8797, "book", "one", &nonce, 1, &block.id, true, operation, body).unwrap()
        };
        let listen = |frames: [u32; 2]| request("listen", json!({
            "request_id":Uuid::new_v4().to_string(),"review_id":review["review_id"],"frames":frames
        }));
        let frames = [700, 2200];
        let rhythm = || request("rhythm", json!({
            "request_id":Uuid::new_v4().to_string(),"review_id":review["review_id"],"source_after":4,
            "operation":{"kind":"propose","block_id":block.id,"reading":selected,"target_after":4}
        }));
        for header in [NONCE, "x-speech-agent", "x-speech-window"] {
            let mut req = rhythm();
            if header == NONCE {
                req.headers_mut().remove(NONCE);
            } else {
                req.headers_mut().insert(header, "1".parse().unwrap());
            }
            assert_eq!(router.clone().oneshot(req).await.unwrap().status(), StatusCode::FORBIDDEN);
        }
        assert_eq!(router.clone().oneshot(rhythm()).await.unwrap().status(), StatusCode::UNPROCESSABLE_ENTITY);
        for header in [NONCE, "x-speech-agent", "x-speech-window", "x-acting-editor"] {
            let mut req = listen(frames);
            if header == NONCE {
                req.headers_mut().remove(NONCE);
            } else {
                req.headers_mut().insert(header, "agent".parse().unwrap());
            }
            assert_eq!(router.clone().oneshot(req).await.unwrap().status(), StatusCode::FORBIDDEN);
        }
        let mut disabled = listen(frames);
        disabled.extensions_mut().remove::<LineEnabled>();
        assert_eq!(router.clone().oneshot(disabled).await.unwrap().status(), StatusCode::NOT_FOUND);
        for wrong in [[0, 2200], [700, 2201], [700, 700], [701, 2200]] {
            assert_eq!(router.clone().oneshot(listen(wrong)).await.unwrap().status(), StatusCode::BAD_REQUEST);
        }
        let response = router.clone().oneshot(listen(frames)).await.unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let bytes = to_bytes(response.into_body(), 4096).await.unwrap();
        let wav = hound::WavReader::new(std::io::Cursor::new(bytes)).unwrap();
        assert_eq!(u64::from(wav.spec().sample_rate), rate);
        let actual: Vec<_> = wav.into_samples::<i16>().map(Result::unwrap).collect();
        let expected: Vec<_> = (700..2200).map(|i| {
            (0.3 * (i as f32 * std::f32::consts::TAU / 80.0).sin() * 32767.0) as i16
        }).collect();
        assert_eq!(actual, expected);
        let edit = |text: &str| json!({
            "request_id":Uuid::new_v4().to_string(),"review_id":review["review_id"],"units":review["units"],
            "transcript":text,"anchors":[],"pronunciation_confirmed":true
        });
        let mut forged = edit("мама дома");
        forged["units"][0]["frames"] = json!([701,2200]);
        for bad in [forged, edit("Мама ушла"), edit("Мама мама дома")] {
            assert_eq!(router.clone().oneshot(request("recheck", bad)).await.unwrap().status(),
                StatusCode::UNPROCESSABLE_ENTITY);
        }
        let change = edit("мама дома");
        let mut pause = edit("мама дома");
        pause.as_object_mut().unwrap().remove("transcript");
        pause["anchors"] = json!([{"after":4,"frame":3000}]);
        let response = router.clone().oneshot(request("recheck", pause)).await.unwrap();
        assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY);
        let error: Value = serde_json::from_slice(&to_bytes(response.into_body(), 4096).await.unwrap()).unwrap();
        assert_eq!(error["error"], "source_pause_unverified");
        let (second, response) = app::RequestContext::new("window:main".into(), None)
            .run(async { prepare(Storage::Session, 1, "main", "two") }).await;
        let other = read_json(response).await;
        assert_ne!(other["context"]["sampleId"], review["context"]["sampleId"]);
        let (foreign, response) = app::RequestContext::new("window:other".into(), None)
            .run(async { prepare(Storage::Session, 1, "other", "one") }).await;
        let foreign_review = read_json(response).await;
        let foreign_sample = uuid(foreign_review["context"]["sampleId"].as_str().unwrap()).unwrap();
        assert!(state.acting_leases.captures.live_line(foreign_sample, uuid(&foreign).unwrap()));
        assert!(!state.acting_leases.captures.live_line(foreign_sample, uuid(&nonce).unwrap()));
        for enabled in [false, true] {
            let get = AppState::author_performance_request(8797, "book", "one", Some(&nonce), Some(1), false).unwrap();
            let response = router.clone().oneshot(AppState::with_line_private_audition(get, enabled)).await.unwrap();
            assert_eq!(read_json(response).await["linePrivateAuditionEnabled"], enabled);
        }
        let send = |editor: &str, token: &str, op: &str, body: Value| {
            let req = AppState::author_line_request(8797, "book", editor, token, 1, &block.id,
                true, &format!("audition/{op}"), body).unwrap();
            let mut req = AppState::with_line_private_audition(req, true);
            req.extensions_mut().insert(private::Synthetic(|| {
                Ok(crate::audio::wavio::encode_wav(&[0.25; 800], 16000, 1))
            }));
            req
        };
        let first = |op: &str, body: Value| send("one", &nonce, op, body);
        let plan_body = |review: &Value| json!({
            "request_id":Uuid::new_v4().to_string(),"review_id":review["review_id"],
            "confirmed":{"language":true,"reading":true,"protected":false}
        });
        let start_body = |review: &Value, plan: &Value| json!({
            "request_id":Uuid::new_v4().to_string(),"review_id":review["review_id"],
            "plan_id":plan["plan_id"],"variant":"line","budget":1,"losses":plan["losses"]
        });
        let audio_body = |review: &Value, reply: &Value| json!({
            "request_id":Uuid::new_v4().to_string(),"review_id":review["review_id"],"result_id":reply["result_id"]
        });
        let public = || {
            let api = router.clone();
            async move {
                let list = axum::http::Request::post("/mcp").header("host", "localhost")
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(json!({"jsonrpc":"2.0","id":1,"method":"tools/list","params":{}}).to_string())).unwrap();
                let tools = read_json(api.clone().oneshot(list).await.unwrap()).await;
                assert!(tools["result"]["tools"].is_array());
                assert!(!tools.to_string().contains("line_audition"));
                let journal = axum::http::Request::get("/journal").header("host","localhost").body(Body::empty()).unwrap();
                (tools, read_json(api.oneshot(journal).await.unwrap()).await)
            }
        };
        let before = public().await;
        let project = workspace.join("book/project.json");
        let original = std::fs::read(&project).unwrap();
        let voices = || std::fs::read_dir(&state.voices_dir).unwrap()
            .map(|entry| entry.unwrap().file_name()).collect::<std::collections::BTreeSet<_>>();
        let library = voices();
        let body = plan_body(&review);
        let foreign_request = send("one", &foreign, "plan", plan_body(&foreign_review));
        assert_eq!(router.clone().oneshot(foreign_request).await.unwrap().status(), StatusCode::FORBIDDEN);
        let disabled = request("audition/plan", body.clone());
        assert_eq!(router.clone().oneshot(disabled).await.unwrap().status(), StatusCode::NOT_FOUND);
        for header in [NONCE, "x-speech-agent", "x-speech-window", "x-acting-editor"] {
            let mut req = first("plan", body.clone());
            if header == NONCE {
                req.headers_mut().remove(NONCE);
            } else {
                req.headers_mut().insert(header, "other".parse().unwrap());
            }
            assert_eq!(router.clone().oneshot(req).await.unwrap().status(), StatusCode::FORBIDDEN);
        }
        for field in ["language", "reading"] {
            let mut denied = plan_body(&review);
            denied["confirmed"][field] = json!(false);
            assert_eq!(router.clone().oneshot(first("plan", denied)).await.unwrap().status(),
                StatusCode::UNPROCESSABLE_ENTITY);
        }
        let plan = read_json(router.clone().oneshot(first("plan", body.clone())).await.unwrap()).await;
        assert_eq!(plan, read_json(router.clone().oneshot(first("plan", body)).await.unwrap()).await);
        let start = start_body(&review, &plan);
        for (key, value) in [("variant",json!("pair")), ("budget",json!(2))] {
            let mut bad = start.clone();
            bad[key] = value;
            assert_eq!(router.clone().oneshot(first("start", bad)).await.unwrap().status(), StatusCode::BAD_REQUEST);
        }
        let result = read_json(router.clone().oneshot(first("start", start.clone())).await.unwrap()).await;
        assert_eq!(result.as_object().unwrap().len(), 1);
        for op in ["plan", "start", "listen"] {
            let rpc = axum::http::Request::post("/mcp").header("host", "localhost")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(json!({"jsonrpc":"2.0","id":2,"method":"tools/call","params":{
                    "name":format!("line_audition_{op}"),"arguments":audio_body(&review, &result)
                }}).to_string())).unwrap();
            let reply = read_json(router.clone().oneshot(rpc).await.unwrap()).await;
            assert_eq!(reply["error"]["code"], -32602);
            assert!(!reply.to_string().contains(result["result_id"].as_str().unwrap()));
        }
        assert_eq!(result, read_json(router.clone().oneshot(first("start", start)).await.unwrap()).await);
        assert_eq!(router.clone().oneshot(first("start", start_body(&review, &plan))).await.unwrap().status(),
            StatusCode::CONFLICT);
        let other_plan = read_json(router.clone().oneshot(send("two", &second, "plan", plan_body(&other))).await.unwrap()).await;
        let other_result = read_json(router.clone().oneshot(send("two", &second, "start",
            start_body(&other, &other_plan))).await.unwrap()).await;
        let stolen = send("two", &second, "listen", audio_body(&other, &result));
        assert_eq!(router.clone().oneshot(stolen).await.unwrap().status(), StatusCode::CONFLICT);
        let played = router.clone().oneshot(first("listen", audio_body(&review, &result))).await.unwrap();
        assert_eq!(played.status(), StatusCode::OK);
        assert_eq!(played.headers()[header::CACHE_CONTROL], "no-store");
        assert_eq!(to_bytes(played.into_body(), 4096).await.unwrap().as_ref(),
            crate::audio::wavio::encode_wav(&[0.25; 800], 16000, 1).as_slice());
        assert_eq!(router.clone().oneshot(first("listen", audio_body(&review, &result))).await.unwrap().status(),
            StatusCode::CONFLICT);
        let replacement = read_json(router.clone().oneshot(first("plan", plan_body(&review))).await.unwrap()).await;
        let stale_result = read_json(router.clone().oneshot(first("start", start_body(&review, &replacement))).await.unwrap()).await;
        assert_eq!(public().await, before);
        assert_eq!(std::fs::read(&project).unwrap(), original);
        assert_eq!(voices(), library);
        let restarted = AppState::new(root.path());
        assert!(restarted.acting_leases.lines.0.lock().unwrap().is_empty());
        assert!(!restarted.acting_leases.captures.live_line(foreign_sample, uuid(&foreign).unwrap()));
        assert!(state.jobs.list(Some("book")).await.iter().all(|j| j["result"].is_null()));
        let response = router.clone().oneshot(request("recheck", change.clone())).await.unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let updated: Value = serde_json::from_slice(&to_bytes(response.into_body(), 65536).await.unwrap()).unwrap();
        assert_ne!(updated["review_id"], review["review_id"]);
        assert_eq!(updated["units"], review["units"]);
        assert_eq!(updated["anchors"], json!([]));
        assert_eq!(router.clone().oneshot(request("recheck", change)).await.unwrap().status(), StatusCode::CONFLICT);
        assert_eq!(router.clone().oneshot(listen(frames)).await.unwrap().status(), StatusCode::CONFLICT);
        for (language, reading) in [(true, false), (false, true)] {
            let preview = json!({
                "review_id":updated["review_id"],
                "candidate":{"request_id":Uuid::new_v4().to_string(),"expected_revision":1,
                    "performance":{"plan_id":"test","route":"tts_line","variant":"test","budget":1}},
                "confirmed":{"language":language,"reading":reading,"protected":false}
            });
            let response = router.clone().oneshot(request("preview", preview)).await.unwrap();
            assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY);
            let error: Value = serde_json::from_slice(&to_bytes(response.into_body(), 4096).await.unwrap()).unwrap();
            assert_eq!(error["error"], "confirmation_required");
        }
        assert_eq!(app::project_revision_at(&workspace.join("book")).unwrap(), 1);
        assert_eq!(router.clone().oneshot(first("listen", audio_body(&review, &stale_result))).await.unwrap().status(),
            StatusCode::CONFLICT);
        let still_valid = send("two", &second, "listen", audio_body(&other, &other_result));
        assert_eq!(router.clone().oneshot(still_valid).await.unwrap().status(), StatusCode::OK);

        static ENTERED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
        let mut waiting = first("plan", plan_body(&updated));
        waiting.extensions_mut().insert(private::Synthetic(|| {
            ENTERED.store(true, std::sync::atomic::Ordering::SeqCst);
            for _ in 0..500 {
                crate::jobs::check_cancelled()?;
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            Err("not cancelled".into())
        }));
        let plan = read_json(router.clone().oneshot(waiting).await.unwrap()).await;
        let running = tokio::spawn(router.clone().oneshot(first("start", start_body(&updated, &plan))));
        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            while !ENTERED.load(std::sync::atomic::Ordering::SeqCst) {
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
        }).await.unwrap();
        let close = AppState::author_performance_request(8797, "book", "one", Some(&nonce), None, true).unwrap();
        assert_eq!(router.clone().oneshot(close).await.unwrap().status(), StatusCode::NO_CONTENT);
        assert_eq!(running.await.unwrap().unwrap().status(), StatusCode::FORBIDDEN);
        assert!(!state.acting_leases.lines.0.lock().unwrap().contains_key(&(uuid(&nonce).unwrap(), block.id.clone())));
        let next = read_json(router.clone().oneshot(send("two", &second, "plan", plan_body(&other))).await.unwrap()).await;
        let expiring = read_json(router.clone().oneshot(send("two", &second, "start",
            start_body(&other, &next))).await.unwrap()).await;
        state.acting_leases.set_time(std::time::Instant::now() + lease::TTL);
        let expired = send("two", &second, "listen", audio_body(&other, &expiring));
        assert_eq!(router.clone().oneshot(expired).await.unwrap().status(), StatusCode::FORBIDDEN);
        let (new_nonce, response) = app::RequestContext::new("window:main".into(), None)
            .run(async { prepare(Storage::Project, 2, "main", "one") }).await;
        let saved: Value = serde_json::from_slice(&to_bytes(response.into_body(), 65536).await.unwrap()).unwrap();
        assert_eq!(saved["canEditTranscript"], false);
        let project_plan = AppState::author_line_request(8797, "book", "one", &new_nonce, 2,
            &block.id, true, "audition/plan", plan_body(&saved)).unwrap();
        assert_eq!(router.clone().oneshot(AppState::with_line_private_audition(project_plan, true))
            .await.unwrap().status(), StatusCode::CONFLICT);
        let mut correction = edit("мама дома");
        correction["review_id"] = saved["review_id"].clone();
        let req = AppState::author_line_request(8797, "book", "one", &new_nonce, 2,
            &block.id, true, "recheck", correction).unwrap();
        assert_eq!(router.clone().oneshot(req).await.unwrap().status(), StatusCode::UNPROCESSABLE_ENTITY);
        let mismatch = AppState::author_line_request(8797, "book", "one", &new_nonce, 2,
            &block.id, true, "analyze", json!({"request_id":Uuid::new_v4().to_string(),
                "sample_id":saved["context"]["sampleId"],"rev":1,"reading":selected,
                "language":"zh","pronunciation_confirmed":true})).unwrap();
        assert_eq!(router.clone().oneshot(mismatch).await.unwrap().status(), StatusCode::UNPROCESSABLE_ENTITY);
        let stale = AppState::author_line_request(8797, "book", "one", &new_nonce, 1,
            &block.id, true, "listen", json!({"request_id":Uuid::new_v4().to_string(),
                "review_id":updated["review_id"],"frames":frames})).unwrap();
        assert_eq!(router.clone().oneshot(stale).await.unwrap().status(), StatusCode::CONFLICT);

        let (token, response) = app::RequestContext::new("window:main".into(), None)
            .run(async { prepare(Storage::Session, 2, "main", "retain") }).await;
        let source = read_json(response).await;
        let body = json!({
            "request_id":Uuid::new_v4().to_string(),"review_id":source["review_id"],
            "sample_id":source["context"]["sampleId"],"reading":selected,"storage":"project",
            "consent":true,"transcript":source["transcript"],"units":source["units"],
            "pronunciation_confirmed":true
        });
        let retain = |value: Value| AppState::author_line_request(8797, "book", "retain", &token, 2,
            &block.id, true, "retain", value).unwrap();
        let mut substituted = body.clone();
        substituted["request_id"] = json!(Uuid::new_v4().to_string());
        substituted["sample_id"] = stale_result["result_id"].clone();
        assert_eq!(router.clone().oneshot(retain(substituted)).await.unwrap().status(),
            StatusCode::UNPROCESSABLE_ENTITY);
        for field in ["result_id", "path"] {
            let mut invalid = body.clone();
            invalid[field] = json!("neighbor.wav");
            assert_eq!(router.clone().oneshot(retain(invalid)).await.unwrap().status(), StatusCode::BAD_REQUEST);
        }
        for field in ["consent", "units", "transcript"] {
            let mut invalid = body.clone();
            invalid["request_id"] = json!(Uuid::new_v4().to_string());
            invalid[field] = match field {
                "consent" => json!(false),
                "units" => json!([source["units"][0]]),
                _ => json!("other"),
            };
            assert_eq!(router.clone().oneshot(retain(invalid)).await.unwrap().status(),
                StatusCode::UNPROCESSABLE_ENTITY);
        }
        let before = std::fs::read(&project).unwrap();
        app::RequestContext::new("window:main".into(), None).run(async {
            let headers = retain(body.clone()).headers().clone();
            let (owner, nonce) = credentials(&headers, "book".into()).unwrap();
            let nonce = nonce.unwrap();
            let ticket = Ticket::begin(&state, owner, nonce, 2, "performance/line", Uuid::new_v4(), b"abort")
                .unwrap().unwrap();
            let calls = std::cell::Cell::new(0);
            let cancelled = execute(&state, &headers, "book", &block.id, nonce, 2, Some(&ticket),
                Action::Retain(serde_json::from_value(body.clone()).unwrap()), || {
                    calls.set(calls.get() + 1);
                    calls.get() == 3
                }, |_, _, _, _| panic!("retain cannot run ASR"));
            assert_eq!(cancelled.unwrap_err(), crate::jobs::CANCELLED);
        }).await;
        assert_eq!(std::fs::read(&project).unwrap(), before);
        let kept = read_json(router.clone().oneshot(retain(body.clone())).await.unwrap()).await;
        assert_eq!(kept["revision"], 3);
        assert_ne!(kept["sample_id"], body["sample_id"]);
        assert_eq!(read_json(router.clone().oneshot(retain(body.clone())).await.unwrap()).await, kept);
        assert!(!state.acting_leases.lines.0.lock().unwrap().contains_key(&(uuid(&token).unwrap(), block.id.clone())));
        assert_eq!(voices(), library);
        let stored = speech::load(&workspace, "book").unwrap();
        let samples = stored.performance.as_ref().unwrap().samples.as_ref().unwrap();
        assert_eq!(samples.len(), 2);
        let sample = samples.iter().find(|s| kept["sample_id"] == s.id).unwrap();
        assert_eq!((sample.audio.from, sample.audio.to), (0, 15800));
        assert_eq!(sample.transcript.as_ref().unwrap().text, block.text);
        let dir = workspace.join("book");
        let op = speech::storage::operation_id(&dir, sample).unwrap();
        let file = dir.join(format!("performance-{op}.wav"));
        let mut restarted = AppState::new(root.path());
        restarted.voices_dir = state.voices_dir.clone();
        app::RequestContext::new("window:main".into(), None).run(async {
            let mut headers = retain(body.clone()).headers().clone();
            capture::open_test(&restarted, &mut headers);
            let (owner, nonce) = credentials(&headers, "book".into()).unwrap();
            let nonce = nonce.unwrap();
            let partial_id = Uuid::new_v4();
            let partial_ticket = Ticket::begin(&restarted, owner.clone(), nonce, 3, "performance/line",
                partial_id, b"partial").unwrap().unwrap();
            let partial = Action::Reopen(Analyze {
                request_id: partial_id.to_string(), sample_id: sample.id.clone(), rev: sample.rev,
                reading: selected.clone(), language: "ru".into(), asr: None, pronunciation_confirmed: true,
            });
            let rejected = execute(&restarted, &headers, "book", &block.id, nonce, 3, Some(&partial_ticket),
                partial, || false, |_, current, _, _| {
                    let word = block.text.split_whitespace().next().unwrap();
                    let words = vec![crate::voices::ref_pick::Word {
                        word: word.into(), start: 0.0, end: 0.1,
                    }];
                    engine::observations(app::recognition::Heard { text: word.into(), words }, &current.audio)
                });
            assert_eq!(rejected.unwrap_err(), "line_mismatch");
            assert!(restarted.acting_leases.lines.0.lock().unwrap().is_empty());
            let id = Uuid::new_v4();
            let ticket = Ticket::begin(&restarted, owner, nonce, 3, "performance/line", id, b"reopen")
                .unwrap().unwrap();
            let action = Action::Reopen(Analyze {
                request_id:id.to_string(), sample_id:sample.id.clone(), rev:sample.rev, reading:selected.clone(),
                language:"ru".into(), asr:None, pronunciation_confirmed:true,
            });
            let fresh = execute(&restarted, &headers, "book", &block.id, nonce, 3, Some(&ticket), action,
                || false, |_, current, pcm, _| {
                    assert_eq!(pcm.len(), 15800);
                    let rate = f64::from(current.audio.sample_rate);
                    let words = block.text.split_whitespace().zip([(500.0, 2000.0), (4000.0, 7200.0)])
                        .map(|(word, (start, end))| crate::voices::ref_pick::Word {
                            word:word.into(), start:start/rate, end:end/rate,
                        }).collect();
                    engine::observations(app::recognition::Heard { text:block.text.clone(), words }, &current.audio)
                }).unwrap();
            let fresh = read_json(fresh).await;
            assert_ne!(fresh["review_id"], source["review_id"]);
            assert_eq!(fresh["units"].as_array().unwrap().len(), 2);
            assert_eq!(fresh["canEditTranscript"], false);
            for (review, variant, budget, error) in [
                (&source, "line", 1, "request_conflict"),
                (&fresh, "pair", 1, "line_mismatch"),
                (&fresh, "line", 2, "line_mismatch"),
            ] {
                let request_id = Uuid::new_v4();
                let preview = json!({
                    "review_id":review["review_id"],
                    "candidate":{"request_id":request_id.to_string(),"expected_revision":3,
                        "performance":{"plan_id":"separate","route":"tts_line","variant":variant,"budget":budget}},
                    "confirmed":{"language":true,"reading":true,"protected":false}
                });
                let (owner, _) = credentials(&headers, "book".into()).unwrap();
                let ticket = Ticket::begin(&restarted, owner, nonce, 3, "performance/line", request_id,
                    preview.to_string().as_bytes()).unwrap().unwrap();
                let result = execute(&restarted, &headers, "book", &block.id, nonce, 3, Some(&ticket),
                    Action::Preview(serde_json::from_value(preview).unwrap()), || false,
                    |_, _, _, _| panic!("preview cannot run ASR"));
                assert_eq!(result.unwrap_err(), error);
            }
            let mut bytes = std::fs::read(&file).unwrap();
            // Changing the RIFF length leaves the data chunk and decoded sample hash intact.
            bytes[4] ^= 1;
            speech::storage::verify_sample_pcm(sample, bytes.as_slice(), || Ok(()), false).unwrap();
            std::fs::write(&file, &bytes).unwrap();
            assert_eq!(router.clone().oneshot(retain(body.clone())).await.unwrap().status(), StatusCode::CONFLICT);
            let request = Uuid::new_v4();
            let (owner, _) = credentials(&headers, "book".into()).unwrap();
            let ticket = Ticket::begin(&restarted, owner, nonce, 3, "performance/line", request, b"listen")
                .unwrap().unwrap();
            let listen = Action::Listen(Listen {
                request_id: request.to_string(), review_id: fresh["review_id"].as_str().unwrap().into(),
                frames: [500, 2000],
            });
            let stale = execute(&restarted, &headers, "book", &block.id, nonce, 3, Some(&ticket),
                listen, || false, |_, _, _, _| panic!("listen cannot run ASR"));
            assert_eq!(stale.unwrap_err(), "request_conflict");
            bytes[4] ^= 1;
            std::fs::write(&file, bytes).unwrap();
        }).await;
        let rule = crate::text::pron_dict::Entry {
            id:"changed".into(), find:"замок".into(), say:"з+амок".into(), ..Default::default()
        };
        crate::text::pron_dict::save_global(root.path(), &[rule]).unwrap();
        assert_eq!(router.clone().oneshot(retain(body.clone())).await.unwrap().status(), StatusCode::CONFLICT);
        crate::text::pron_dict::save_global(root.path(), &[]).unwrap();
        assert_eq!(read_json(router.clone().oneshot(retain(body.clone())).await.unwrap()).await, kept);
        let mut bytes = std::fs::read(&file).unwrap();
        std::fs::write(dir.join("neighbor.wav"), &bytes).unwrap();
        *bytes.last_mut().unwrap() ^= 1;
        std::fs::write(&file, &bytes).unwrap();
        assert_eq!(router.clone().oneshot(retain(body.clone())).await.unwrap().status(), StatusCode::CONFLICT);
        *bytes.last_mut().unwrap() ^= 1;
        std::fs::write(file, bytes).unwrap();
        state.acting_leases.lines.1.lock().unwrap().clear();
        assert_eq!(router.oneshot(retain(body)).await.unwrap().status(), StatusCode::CONFLICT);
        assert_eq!(app::project_revision_at(&dir).unwrap(), 3);
    }

    #[tokio::test]
    async fn native_take_private_route() {
        if !crate::mcp::isolated_test("speech::acting_api::line::tests::native_take_private_route") { return; }
        let (_root, state, headers, block) = app::RequestContext::new("window:main".into(), None)
            .run(async { fixture() }).await;
        let dir = speech::jobs::takes_dir(&speech::api::paths(&state), "book");
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("one.wav");
        let mut pcm = vec![0.0; 66150];
        for (i, s) in pcm[22050..].iter_mut().enumerate() {
            let gain = if i < 22050 { 0.04 } else { 0.4 };
            *s = gain * (i as f32 * std::f32::consts::TAU * 220.0 / 44100.0).sin();
        }
        crate::audio::wavio::write_mono_f32(&file, &pcm, 44100).unwrap();
        let before = std::fs::read(&file).unwrap();
        let api = crate::build_router(state.clone());
        let send = |value: Value| {
            let mut req = AppState::author_performance_request(8797, "book", "one",
                Some(headers[NONCE].to_str().unwrap()), Some(1), false).unwrap();
            *req.uri_mut() = format!("/projects/book/blocks/{block}/performance/style").parse().unwrap();
            *req.method_mut() = axum::http::Method::POST;
            req.headers_mut().insert(header::CONTENT_TYPE, "application/json".parse().unwrap());
            *req.body_mut() = Body::from(value.to_string());
            api.clone().oneshot(req)
        };
        let body = json!({"request_id":Uuid::new_v4().to_string(),"source":{"take":1},
            "from":22050,"to":66150,"include_pitch":true,"save_parameters":false});
        let mut invalid = body.clone();
        invalid["path"] = json!("one.wav");
        assert_eq!(send(invalid).await.unwrap().status(), StatusCode::BAD_REQUEST);
        let response = send(body).await.unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(response.headers()[header::CACHE_CONTROL], "no-store");
        let bytes = to_bytes(response.into_body(), 4096).await.unwrap();
        let report: Value = serde_json::from_slice(&bytes).unwrap();
        let contrast = report["features"]["contrast_db"]["low"].as_f64().unwrap();
        let expected = features::analyze_rhythm(&pcm[22050..], 44100).unwrap().contrast_db.unwrap();
        assert!((contrast - expected).abs() < 0.01 && contrast > 18.0);
        let mut levelled = pcm[22050..].to_vec();
        for value in &mut levelled[..22050] { *value *= 10.0; }
        for negative in [&pcm[44100..], levelled.as_slice()] {
            assert!(features::analyze_rhythm(negative, 44100).unwrap().contrast_db.unwrap() < 1.0);
        }
        assert_eq!(report["version"], features::VERSION);
        for secret in ["hz", "frames", "pcm", "one.wav", "Secret", "transcript", "contour"] {
            assert!(!report.to_string().contains(secret));
        }
        assert_eq!(std::fs::read(file).unwrap(), before);
    }
}
