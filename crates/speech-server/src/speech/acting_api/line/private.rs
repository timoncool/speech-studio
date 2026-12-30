use super::*;
use crate::performance::types::{CandidatePerformance, LineReviewEvidence, Route};
use std::time::{Duration, Instant};

#[derive(Clone)]
pub(crate) struct PrivateEnabled;

const LIFETIME: Duration = Duration::from_secs(120);

type Render = Box<dyn FnOnce(AppState, HeaderMap, Access) -> Result<Vec<u8>, String> + Send>;

enum Phase {
    Planned(Render),
    Spent,
    Ready { request: Uuid, id: Uuid, wav: Vec<u8> },
}

pub(super) struct Slot {
    plan: Uuid,
    request: Uuid,
    losses: Vec<String>,
    expires: Instant,
    phase: Mutex<Phase>,
}

impl Slot {
    fn reply(&self) -> Response {
        Json(json!({"plan_id":self.plan.to_string(),"variant":"line","budget":1,
            "losses":self.losses})).into_response()
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Plan {
    request_id: String,
    review_id: String,
    confirmed: plans::Confirmations,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Start {
    request_id: String,
    review_id: String,
    plan_id: String,
    variant: String,
    budget: u32,
    losses: Vec<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Audio {
    request_id: String,
    review_id: String,
    result_id: String,
}

enum Operation {
    Plan(plans::Confirmations),
    Start(Uuid, Vec<String>),
    Listen(Uuid),
}

#[cfg(test)]
#[derive(Clone)]
pub(super) struct Synthetic(pub fn() -> Result<Vec<u8>, String>);

pub(super) struct Command {
    pub(super) review_id: String,
    request: Uuid,
    operation: Operation,
    #[cfg(test)]
    synthetic: Option<Synthetic>,
}

impl Command {
    pub(super) fn confirm(&self, protected: bool) -> Result<(), String> {
        if let Operation::Plan(c) = &self.operation {
            if !c.language || !c.reading || protected && !c.protected {
                return Err("confirmation_required".into());
            }
        }
        Ok(())
    }
}

fn live(state: &AppState, owner: &Owner, key: &(Uuid, String), review: Uuid, revision: u64) -> bool {
    let modes = state.acting.current();
    if !modes.m1 || modes.m2 || state.acting_leases.verify(owner, key.0).is_err()
        || app::project_revision_at(&state.workspace.join(&owner.pid)).ok() != Some(revision)
        || crate::speech::say::archive::card(&state.workspace, &owner.pid).is_some()
    {
        return false;
    }
    let sample = state.acting_leases.lines.0.lock().ok().and_then(|entries| {
        entries.get(key).filter(|r| r.id == review && r.context.language_plan_rev == revision).map(|r| r.sample)
    });
    sample.is_some_and(|id| state.acting_leases.captures.live_line(id, key.0))
}

pub(crate) async fn audition(
    State(state): State<AppState>, Path((pid, block)): Path<(String, String)>,
    Extension(Expected(expected)): Extension<Expected>, route: axum::extract::MatchedPath, request: Request,
) -> Result<Response, Response> {
    let (parts, body) = request.into_parts();
    if parts.extensions.get::<PrivateEnabled>().is_none() || parts.extensions.get::<LineEnabled>().is_none() {
        return Err(StatusCode::NOT_FOUND.into_response());
    }
    let headers = parts.headers;
    let (owner, nonce) = credentials(&headers, pid.clone())?;
    let nonce = nonce.ok_or_else(denied)?;
    state.acting_leases.verify(&owner, nonce)?;
    let bad = || line_error("bad_request");
    let conflict = || line_error("request_conflict");
    let revision = expected.ok_or_else(bad)?;
    if !headers.get(header::CONTENT_TYPE).and_then(|h| h.to_str().ok())
        .and_then(|s| s.split(';').next()).is_some_and(|s| s.trim().eq_ignore_ascii_case("application/json"))
    {
        return Err(bad());
    }
    let bytes = axum::body::to_bytes(body, 65536).await.map_err(|_| bad())?;
    if bytes.iter().find(|b| !b.is_ascii_whitespace()) != Some(&b'{') { return Err(bad()); }
    let (operation, request, review_id, action) = match route.as_str().rsplit('/').next() {
        Some("plan") => {
            let a: Plan = serde_json::from_slice(&bytes).map_err(|_| bad())?;
            ("line/audition/plan", a.request_id, a.review_id, Operation::Plan(a.confirmed))
        }
        Some("start") => {
            let a: Start = serde_json::from_slice(&bytes).map_err(|_| bad())?;
            if a.variant != "line" || a.budget != 1 { return Err(bad()); }
            ("line/audition/start", a.request_id, a.review_id,
                Operation::Start(uuid(&a.plan_id).map_err(|_| bad())?, a.losses))
        }
        Some("listen") => {
            let a: Audio = serde_json::from_slice(&bytes).map_err(|_| bad())?;
            ("line/audition/listen", a.request_id, a.review_id,
                Operation::Listen(uuid(&a.result_id).map_err(|_| bad())?))
        }
        _ => return Err(bad()),
    };
    let request = uuid(&request).map_err(|_| bad())?;
    let review = uuid(&review_id).map_err(|_| bad())?;
    let command = Command {
        request, review_id, operation: action,
        #[cfg(test)]
        synthetic: parts.extensions.get::<Synthetic>().cloned(),
    };
    let key = (nonce, block.clone());
    if !live(&state, &owner, &key, review, revision) { return Err(conflict()); }
    let deadline = if matches!(command.operation, Operation::Start(..)) {
        let entries = state.acting_leases.lines.0.lock().map_err(|_| conflict())?;
        Some(entries.get(&key).and_then(|r| r.audition.as_ref()).ok_or_else(conflict)?.expires)
    } else {
        None
    };
    let ticket = Ticket::begin(&state, owner.clone(), nonce, revision, operation, request, &bytes)
        .map_err(line_error)?;
    if ticket.is_none() {
        state.acting_leases.verify_replay(&owner, nonce, operation, request).map_err(|e| line_error(&e))?;
    }
    let work = state.clone();
    let (send, mut receive) = tokio::sync::oneshot::channel();
    let private = state.acting_leases.auditions.private_jobs();
    let mut ids = private.lock().await;
    let job = state.jobs.enqueue(crate::jobs::JobMeta::probe(Some(&owner.pid)), Box::new(move |_| {
        let result = execute(&work, &headers, &pid, &block, nonce, revision, ticket.as_ref(),
            Action::Audition(command), || send.is_closed(), engine::recognize);
        send.send(result).map_err(|_| crate::jobs::CANCELLED.to_owned())?;
        Ok(Value::Null)
    })).await.map_err(|_| conflict())?;
    ids.insert(job.clone());
    drop(ids);
    let result = loop {
        tokio::select! {
            result = &mut receive => break result.map_err(|_| conflict()),
            _ = tokio::time::sleep(Duration::from_millis(100)) => {
                if deadline.is_some_and(|end| Instant::now() >= end)
                    || !live(&state, &owner, &key, review, revision)
                {
                    match state.jobs.cancel(&job).await {
                        Ok(_) | Err(crate::jobs::CancelError::NotFound | crate::jobs::CancelError::Finished) => (),
                    }
                    break Err(conflict());
                }
            }
        }
    };
    if state.jobs.wait(&job, 1).await.is_some_and(|j| matches!(j["status"].as_str(),
        Some("done" | "error" | "cancelled")))
    {
        state.jobs.remove(&job).await;
    }
    private.lock().await.remove(&job);
    state.acting_leases.verify(&owner, nonce)?;
    if !live(&state, &owner, &key, review, revision) { return Err(conflict()); }
    result?.map_err(|e| line_error(&e))
}

pub(super) fn process(
    state: &AppState, headers: &HeaderMap, access: &Access, key: (Uuid, String), ticket: Option<&Ticket>,
    command: Command, review: &Review, sample: &PerformanceSample, pcm: &[f32], target: engine::Target,
    book: &crate::speech::SpeechProject, evidence: &LineReviewEvidence,
) -> Result<Response, String> {
    let paths = api::paths(state);
    let request = command.request;
    let revision = review.context.language_plan_rev;
    let captures = &state.acting_leases.captures;
    let history = &state.acting_leases.lines;
    let finish = |publish: Box<dyn FnOnce(&mut Review) -> Result<Response, String> + '_>| {
        captures.with_line(state, headers, access, review.sample, |current, signal| {
            if sample != current || signal != pcm || engine::fingerprint(&paths, book, &key.1)? != review.voice {
                return Err("request_conflict".into());
            }
            let mut response = None;
            let save = || {
                let mut entries = history.0.lock().map_err(|_| "acting_unavailable")?;
                let active = entries.get_mut(&key).filter(|r| r.id == review.id).ok_or("request_conflict")?;
                response = Some(publish(active)?);
                Ok(())
            };
            if let Some(ticket) = ticket {
                ticket.commit_locked(state, save)?;
            } else {
                save()?;
            }
            response.ok_or_else(|| "request_conflict".into())
        })
    };
    if ticket.is_none() {
        return finish(Box::new(|active| {
            let slot = active.audition.as_ref().filter(|s| Instant::now() < s.expires).ok_or("request_conflict")?;
            let phase = slot.phase.lock().map_err(|_| "acting_unavailable")?;
            match (&command.operation, &*phase) {
                (Operation::Plan(_), Phase::Planned(_)) if slot.request == request => Ok(slot.reply()),
                (Operation::Start(plan, _), Phase::Ready { request: start, id, .. })
                    if *plan == slot.plan && *start == request => {
                        Ok(Json(json!({"result_id":id.to_string()})).into_response())
                    }
                _ => Err("request_conflict".into()),
            }
        }));
    }
    match command.operation {
        Operation::Plan(_) => {
            let plan_id = Uuid::new_v4();
            let prepare = || -> Result<(Vec<String>, Render), String> {
                #[cfg(test)]
                if let Some(Synthetic(render)) = command.synthetic {
                    return Ok((Vec::new(), Box::new(move |_, _, _| render())));
                }
                let candidate = Candidate {
                    request_id: request.to_string(), expected_revision: revision,
                    performance: CandidatePerformance {
                        plan_id: plan_id.to_string(), route: Route::TtsLine, variant: "line".into(),
                        budget: 1, seed: None,
                    },
                    voice: None, rate: None, match_previous: None, check: Some(true),
                };
                let mut available = sample.clone();
                available.availability = Availability::Available;
                available.asset_id = Some(sample.id.clone());
                available.transcript = Some(review.transcript.clone());
                let (plan, inputs, rows) = target.plan(&paths, book, &candidate, &review.voice, &available,
                    &review.context, evidence, review.focus.as_ref().map(|c| &c.focus))?;
                let source = sample.clone();
                Ok((plan.losses.clone(), Box::new(move |state, headers, access| {
                    acting::pair::session_line(inputs, plan, rows, source, state, headers, access)
                })))
            };
            let (losses, render) = prepare()?;
            let slot = Arc::new(Slot {
                plan: plan_id, request, losses, expires: Instant::now() + LIFETIME,
                phase: Mutex::new(Phase::Planned(render)),
            });
            let (owner, _) = credentials(headers, review.context.project_id.clone()).map_err(|_| "acting_forbidden")?;
            let prepared = slot.clone();
            let reply = finish(Box::new(move |active| {
                let response = prepared.reply();
                active.audition = Some(prepared);
                Ok(response)
            }))?;
            let generation = Arc::downgrade(&slot);
            let state = state.clone();
            let id = review.id;
            let expires = slot.expires;
            tokio::spawn(async move {
                while generation.strong_count() != 0 {
                    tokio::time::sleep(Duration::from_millis(250)).await;
                    if Instant::now() >= expires || !live(&state, &owner, &key, id, revision) {
                        let Ok(mut entries) = state.acting_leases.lines.0.lock() else {
                            tracing::error!("line history unavailable");
                            return;
                        };
                        if let Some(active) = entries.get_mut(&key).filter(|r| r.id == id
                            && r.audition.as_ref().is_some_and(|s| s.plan == plan_id))
                        {
                            active.audition = None;
                        }
                        break;
                    }
                }
            });
            Ok(reply)
        }
        Operation::Start(plan, losses) => {
            let slot = review.audition.as_ref().filter(|s| s.plan == plan && s.losses == losses
                && Instant::now() < s.expires).ok_or("request_conflict")?;
            let render = {
                let mut phase = slot.phase.lock().map_err(|_| "acting_unavailable")?;
                if !matches!(*phase, Phase::Planned(_)) { return Err("request_conflict".into()); }
                let Phase::Planned(render) = std::mem::replace(&mut *phase, Phase::Spent) else { unreachable!() };
                render
            };
            let wav = render(state.clone(), headers.clone(), access.clone())?;
            finish(Box::new(move |active| {
                let current = active.audition.as_ref().filter(|s| Arc::ptr_eq(s, slot) && Instant::now() < s.expires)
                    .ok_or("request_conflict")?;
                let id = Uuid::new_v4();
                *current.phase.lock().map_err(|_| "acting_unavailable")? = Phase::Ready { request, id, wav };
                Ok(Json(json!({"result_id":id.to_string()})).into_response())
            }))
        }
        Operation::Listen(result) => finish(Box::new(move |active| {
            let slot = active.audition.as_ref().filter(|s| Instant::now() < s.expires).ok_or("request_conflict")?;
            let mut phase = slot.phase.lock().map_err(|_| "acting_unavailable")?;
            if !matches!(&*phase, Phase::Ready { id, .. } if *id == result) {
                return Err("request_conflict".into());
            }
            let Phase::Ready { wav, .. } = std::mem::replace(&mut *phase, Phase::Spent) else { unreachable!() };
            drop(phase);
            active.audition = None;
            Ok(([(header::CONTENT_TYPE, "audio/wav")], wav).into_response())
        })),
    }
}
