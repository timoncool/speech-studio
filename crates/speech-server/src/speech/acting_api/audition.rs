use super::*;
use crate::performance::types::Candidate;
use crate::speech::jobs::acting::{self, pair, Product};
use axum::extract::MatchedPath;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use tokio::sync::Mutex;

#[derive(serde::Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
struct Plan {
    candidate: Candidate,
    block_id: String,
    role_id: String,
    confirmed: plans::Confirmations,
}

#[derive(serde::Deserialize)]
#[serde(untagged)]
enum Action {
    Live(Command),
    Listen(reattest::Slice),
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Command {
    request_id: String,
    take: Option<u32>,
    accepted_budget: Option<u32>,
    side: Option<String>,
    reveal: Option<Reveal>,
    #[serde(default)]
    accepted_losses: Option<Vec<String>>,
    #[serde(default)]
    cut: Option<[usize; 2]>,
    #[serde(default)]
    confirmation: Option<String>,
}

#[derive(serde::Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
struct Reveal {
    preference: Option<String>,
    both_clear: bool,
}

struct Intent {
    payload: blake3::Hash,
    revision: u64,
    reply: Value,
    preview: Option<plans::Preview>,
    role: String,
    job: Option<String>,
    result: Arc<std::sync::OnceLock<render::Published>>,
    paired: bool,
    pair: Arc<std::sync::OnceLock<(plans::Recipe, pair::Record)>>,
    played: HashSet<String>,
    revealed: Option<Reveal>,
    confirmation: Option<Uuid>,
    accepted: Option<Uuid>,
    cancelled: bool,
}

type Entries = HashMap<Uuid, (Uuid, Arc<Mutex<Intent>>)>;

#[derive(Clone, Default)]
pub(super) struct History {
    entries: Arc<Mutex<Entries>>,
    private_jobs: Arc<Mutex<HashSet<String>>>,
}

impl History {
    pub(super) async fn forget(&self, nonce: Uuid) {
        self.entries.lock().await.retain(|_, (lease, _)| *lease != nonce);
    }
}

pub(crate) async fn public_job(
    State(state): State<AppState>, Path(id): Path<String>, request: Request, next: axum::middleware::Next,
) -> Response {
    if state.acting_leases.auditions.private_jobs.lock().await.contains(&id) {
        return denied();
    }
    next.run(request).await
}

fn bad() -> Response {
    app::refuse(StatusCode::BAD_REQUEST, "invalid_audition", "request")
}

fn conflict() -> Response {
    app::refuse(StatusCode::CONFLICT, "request_conflict", "audition")
}

fn unavailable() -> Response {
    (StatusCode::SERVICE_UNAVAILABLE, Json(json!({
        "error":"unavailable", "result":null, "reason":"unavailable"
    }))).into_response()
}

fn uuid(raw: &str) -> Result<Uuid, Response> {
    Uuid::parse_str(raw).ok().filter(|id| !id.is_nil() && id.to_string() == raw).ok_or_else(bad)
}

pub(crate) async fn handle(
    State(state): State<AppState>, Path(pid): Path<String>, route: MatchedPath,
    Extension(Expected(expected)): Extension<Expected>, headers: HeaderMap, body: axum::body::Bytes,
) -> Result<Response, Response> {
    let (owner, nonce) = credentials(&headers, pid.clone())?;
    let nonce = nonce.ok_or_else(denied)?;
    let leases = state.acting_leases.clone();
    leases.verify(&owner, nonce)?;
    if state.acting.current().m2 { return Err(denied()); }
    let revision = expected.ok_or_else(bad)?;
    let operation = route.as_str().rsplit('/').next().ok_or_else(bad)?;
    let mut response = if operation == "plan" {
        let plan: Plan = serde_json::from_slice(&body).map_err(|_| bad())?;
        let id = uuid(&plan.candidate.request_id)?;
        let paired = pair::mode(&plan.candidate).map_err(|_| bad())?;
        if plan.candidate.expected_revision != revision {
            return Err(bad());
        }
        let payload = serde_json::to_vec(&plan).map_err(|_| bad())?;
        let digest = blake3::hash(&payload);
        let existing = leases.auditions.entries.lock().await.get(&id).cloned();
        if let Some((lease, intent)) = existing {
            if lease != nonce { return Err(denied()); }
            let intent = intent.lock().await;
            if intent.cancelled || intent.payload != digest { return Err(conflict()); }
            snapshot(&state, &pid, Some(revision))?;
            Json(intent.reply.clone()).into_response()
        } else {
            let copy = state.clone();
            let review = app::joined(tokio::task::spawn_blocking(app::carry(move || {
                let preview = plans::preview(&copy, &headers, &pid, &plan.block_id, &plan.role_id,
                    &plan.candidate, &plan.confirmed).map_err(|_| conflict())?;
                Ok::<_, Response>((preview, plan.role_id))
            })).await)??;
            let (preview, role) = review;
            if !preview.ready() {
                Json(json!({"ready":false,"required":preview.required})).into_response()
            } else {
                let (constraints, losses) = preview.diagnostics().ok_or_else(unavailable)?;
                let keys = preview.keys().ok_or_else(unavailable)?;
                let reply = if paired {
                    json!({"ready":true,"request_id":id.to_string(),"losses":losses,
                        "constraints":constraints,"budget":2})
                } else {
                    json!({"ready":true,"request_id":id.to_string(),"losses":losses,
                        "constraints":constraints,"render_key":keys.render_key,"target_key":keys.target_key})
                };
                let mut entries = leases.auditions.entries.lock().await;
                if entries.contains_key(&id) { return Err(conflict()); }
                let mut lifetime = lease::Ticket::begin(&state, owner.clone(), nonce, revision,
                    "audition_plan", id, &payload).map_err(|_| denied())?.ok_or_else(conflict)?;
                let intent = Intent {
                    payload: digest, revision, reply: reply.clone(), preview: Some(preview), role, job: None,
                    result: Arc::default(), confirmation: None, accepted: None, cancelled: false,
                    paired, pair: Arc::default(), played: HashSet::new(), revealed: None,
                };
                entries.insert(id, (nonce, Arc::new(Mutex::new(intent))));
                let history = leases.auditions.clone();
                tokio::spawn(async move {
                    lifetime.revoked().await;
                    history.entries.lock().await.remove(&id);
                });
                Json(reply).into_response()
            }
        }
    } else {
        let command = match serde_json::from_slice(&body).map_err(|_| bad())? {
            Action::Live(command) => command,
            Action::Listen(slice) if operation == "audio" => {
                let wav = app::joined(tokio::task::spawn_blocking(app::carry(move || {
                    HISTORY_READ.sync_scope(pid.clone(), || slice.listen(&state, &headers, pid, revision))
                })).await)?.map_err(|_| unavailable())?;
                leases.verify(&owner, nonce)?;
                return Ok(([(header::CONTENT_TYPE, "audio/wav"), (header::CACHE_CONTROL, "no-store")], wav).into_response());
            }
            Action::Listen(_) => return Err(bad()),
        };
        let id = uuid(&command.request_id)?;
        if command.take.is_some() && operation != "recheck"
            || command.accepted_losses.is_some() != (operation == "request" || command.take.is_some())
            || (command.cut.is_some() || command.side.is_some()) != (operation == "audio")
            || command.confirmation.is_some() != (operation == "accept")
        {
            return Err(bad());
        }
        let (lease, entry) = leases.auditions.entries.lock().await.get(&id).cloned().ok_or_else(conflict)?;
        if lease != nonce { return Err(denied()); }
        let mut intent = entry.lock_owned().await;
        leases.verify(&owner, nonce)?;
        if intent.cancelled && operation != "status" { return Err(conflict()); }
        if command.accepted_budget != (intent.paired && operation == "request").then_some(2)
            || intent.paired && command.take.is_some()
            || command.side.is_some() != (intent.paired && operation == "audio")
            || command.cut.is_some() != (!intent.paired && operation == "audio")
            || command.reveal.is_some() != (intent.paired && operation == "recheck")
            || intent.paired && operation == "accept"
        {
            return Err(bad());
        }
        if operation == "cancel" && intent.job.is_none() && !intent.paired {
            if revision != intent.revision || intent.accepted.is_some() { return Err(conflict()); }
            snapshot(&state, &pid, Some(revision))?;
            intent.preview = None;
            intent.confirmation = None;
            intent.cancelled = true;
            Json(json!({"status":"cancelled","rev":revision})).into_response()
        } else if operation == "request" {
            let losses = command.accepted_losses.ok_or_else(bad)?;
            if revision != intent.revision || intent.reply["losses"] != json!(losses) {
                return Err(conflict());
            }
            if intent.job.is_none() {
                let preview = intent.preview.take().ok_or_else(conflict)?;
                let copy = state.clone();
                let (recipe, mut ticket) = app::joined(tokio::task::spawn_blocking(app::carry(move || {
                    preview.render(&copy, &headers, &losses)
                })).await)?.map_err(|_| unavailable())?;
                let mut lifetime = lease::Ticket::begin(&state, owner.clone(), nonce, revision,
                    "audition_request", id, intent.payload.as_bytes()).map_err(|_| denied())?.ok_or_else(conflict)?;
                let result = intent.result.clone();
                let pair_result = intent.pair.clone();
                let paths = crate::speech::api::paths(&state);
                let (meta, work): (_, crate::jobs::JobFn) = if intent.paired {
                    let (meta, work) = ticket.spend_private().map_err(|_| conflict())?;
                    (meta, Box::new(move |progress| {
                        let Product::Pair(pair) = work(progress).map_err(|_| "audition_failed")? else {
                            return Err("pair_required".into());
                        };
                        let excluded = matches!(&pair, pair::Record::Excluded { .. });
                        pair_result.set((recipe, pair)).map_err(|_| "duplicate_audition")?;
                        if excluded { return Err("audition_failed".into()); }
                        Ok(Value::Null)
                    }))
                } else {
                    let (meta, work) = ticket.spend().map_err(|_| conflict())?;
                    (meta, Box::new(move |progress| {
                        let answer = work(progress).map_err(|_| "audition_failed")?;
                        let published = render::Published::capture(&paths, recipe, &answer)
                            .map_err(|_| "audition_unavailable")?;
                        result.set(published).map_err(|_| "duplicate_audition")?;
                        Ok(Value::Null)
                    }))
                };
                // The generic cancellation route must never see an unclassified queued probe.
                let private_jobs = leases.auditions.private_jobs.clone();
                let mut private = private_jobs.lock().await;
                let job = state.jobs.enqueue(meta, work).await.map_err(|_| conflict())?;
                private.insert(job.clone());
                drop(private);
                intent.job = Some(job.clone());
                let queue = state.jobs.clone();
                tokio::spawn(async move {
                    lifetime.revoked().await;
                    match queue.cancel(&job).await {
                        Ok(_) | Err(crate::jobs::CancelError::Finished | crate::jobs::CancelError::NotFound) => (),
                    }
                    private_jobs.lock().await.remove(&job);
                });
            }
            Json(json!({"request_id":command.request_id,"submitted":true})).into_response()
        } else {
            let historical = intent.job.is_none();
            let status = if let Some(job) = &intent.job {
                if command.take.is_some() { return Err(conflict()); }
                Some(state.jobs.snapshot(job).await.ok_or_else(unavailable)?)
            } else {
                if revision != intent.revision || intent.paired { return Err(conflict()); }
                if let Some(number) = command.take {
                    if intent.reply["losses"] != json!(command.accepted_losses) { return Err(conflict()); }
                    let preview = intent.preview.take().ok_or_else(conflict)?;
                    let copy = state.clone();
                    let request_headers = headers.clone();
                    let published = app::joined(tokio::task::spawn_blocking(app::carry(move || {
                        preview.reattest(&copy, &request_headers, number)
                    })).await)?.map_err(|_| unavailable())?;
                    intent.result.set(published).map_err(|_| conflict())?;
                } else if operation != "accept" || intent.result.get().is_none() {
                    return Err(conflict());
                }
                None
            };
            let done = status.as_ref().is_none_or(|report| report["status"] == "done");
            let published_revision = intent.revision.checked_add(u64::from(!intent.paired && !historical)).ok_or_else(conflict)?;
            match operation {
                "status" | "cancel" => {
                    if revision != intent.revision && !(done && revision == published_revision) {
                        return Err(changed());
                    }
                    let current = if done { published_revision } else { intent.revision };
                    snapshot(&state, &pid, Some(current))?;
                    let report = if operation == "cancel" {
                        let job = intent.job.as_ref().ok_or_else(conflict)?;
                        let report = state.jobs.cancel(job).await.map_err(|_| conflict())?;
                        if !intent.paired {
                            intent.cancelled = true;
                            intent.confirmation = None;
                        }
                        report
                    } else { status.ok_or_else(conflict)? };
                    if intent.paired {
                        let mut reply = json!({"status":report["status"],"rev":current});
                        if done {
                            let Some((_, pair::Record::Ready(pair))) = intent.pair.get() else {
                                return Err(unavailable());
                            };
                            reply["sides"] = json!(pair.ids());
                        } else if matches!(report["status"].as_str(), Some("error" | "cancelled")) {
                            reply["outcome"] = json!("excluded");
                            if let Some((_, pair::Record::Excluded { checked, reason })) = intent.pair.get() {
                                reply["reason"] = json!(reason);
                                reply["checked"] = json!(checked.len());
                            }
                        }
                        Json(reply).into_response()
                    } else {
                        Json(json!({"status":report["status"],"rev":current,
                            "take":intent.result.get().filter(|_| done).map(|p| p.number)})).into_response()
                    }
                }
                "audio" | "recheck" if intent.paired && done && revision == published_revision => {
                    app::joined(tokio::task::spawn_blocking(app::carry(move || {
                        let result = intent.pair.clone();
                        let Some((recipe, pair::Record::Ready(pair))) = result.get() else {
                            return Err(unavailable());
                        };
                        let snap = &recipe.plan.snapshot;
                        let access = capture::Access::bind(&state, &headers, pid.clone(), revision,
                            snap.block_id.clone(), Some(intent.role.clone())).map_err(|_| denied())?;
                        let paths = crate::speech::api::paths(&state);
                        let book = acting::read_book(&paths, &pid, revision).map_err(|_| changed())?;
                        pair.verify(&book).map_err(|_| changed())?;
                        recipe.current(&state, &headers, &access, &book, revision).map_err(|_| changed())?;
                        let reply = if let Some(id) = command.side {
                            let wav = pair.audio(&id).map_err(|_| bad())?;
                            intent.played.insert(id);
                            ([(header::CONTENT_TYPE,"audio/wav")], wav).into_response()
                        } else {
                            let reveal = command.reveal.ok_or_else(bad)?;
                            if intent.played.len() != 2 || reveal.preference.as_ref().is_some_and(|id| !intent.played.contains(id))
                                || intent.revealed.as_ref().is_some_and(|prior| prior != &reveal)
                            {
                                return Err(conflict());
                            }
                            let key = crate::speech::acting::language::key(&snap.reading.selected);
                            let text = book.reading_revisions.get(&key).ok_or_else(changed)?;
                            let mut report = pair.reveal(&recipe.plan, text, reveal.both_clear).map_err(|_| unavailable())?;
                            report["preference"] = json!(reveal.preference);
                            intent.revealed = Some(reveal);
                            Json(report).into_response()
                        };
                        access.check_block(&state, &headers, None).map_err(|_| changed())?;
                        Ok::<_, Response>(reply)
                    })).await)??
                }
                "audio" | "recheck" | "accept" if done && revision == published_revision => {
                    let owner = owner.clone();
                    let action = operation.to_owned();
                    let confirmation = command.confirmation.as_deref().map(uuid).transpose()?;
                    app::joined(tokio::task::spawn_blocking(app::carry(move || {
                        if let Some(token) = confirmation {
                            if intent.accepted == Some(token) {
                                snapshot(&state, &pid, revision.checked_add(1))?;
                                return Ok(Json(json!({"accepted":true})).into_response());
                            }
                            if intent.confirmation.take() != Some(token) { return Err(conflict()); }
                        } else if action == "recheck" {
                            intent.confirmation = None;
                        }
                        let published = intent.result.get().ok_or_else(unavailable)?;
                        let access = capture::Access::bind(&state, &headers, pid, revision,
                            published.block().to_owned(), Some(intent.role.clone())).map_err(|_| denied())?;
                        let checked = match published.inspect(&state, &headers, &access, revision, command.cut) {
                            Ok(checked) => checked,
                            Err(_) => {
                                intent.confirmation = None;
                                return Err(unavailable());
                            }
                        };
                        if let Some(wav) = checked.wav {
                            return Ok(([(header::CONTENT_TYPE,"audio/wav")], wav).into_response());
                        }
                        if let Some(token) = confirmation {
                            let ticket = lease::Ticket::begin(&state, owner, nonce, revision, "audition_accept",
                                token, id.as_bytes()).map_err(|_| denied())?.ok_or_else(conflict)?;
                            published.accept(&state, revision, ticket, checked.held).map_err(|_| conflict())?;
                            intent.accepted = Some(token);
                            Ok(Json(json!({"accepted":true})).into_response())
                        } else {
                            let token = Uuid::new_v4();
                            intent.confirmation = Some(token);
                            Ok(Json(json!({"confirmation":token.to_string()})).into_response())
                        }
                    })).await)??
                }
                _ => return Err(conflict()),
            }
        }
    };
    leases.verify(&owner, nonce)?;
    response.headers_mut().insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    Ok(response)
}

pub(crate) async fn audio_reply(response: Response) -> Result<Vec<u8>, String> {
    let (parts, body) = response.into_parts();
    let bytes = axum::body::to_bytes(body, 16 * 1024 * 1024).await.map_err(|_| "acting_response")?;
    if parts.status == StatusCode::NOT_FOUND && bytes.is_empty() {
        return Err("acting_unavailable".into());
    }
    if !parts.status.is_success() {
        let error: serde_json::Value = serde_json::from_slice(&bytes).map_err(|_| "acting_response")?;
        return Err(error["error"].as_str().ok_or("acting_response")?.to_owned());
    }
    if parts.status != StatusCode::OK || !parts.headers.get(header::CONTENT_TYPE).is_some_and(|v| v == "audio/wav")
        || !bytes.starts_with(b"RIFF") || bytes.get(8..12) != Some(b"WAVE".as_slice())
    {
        return Err("acting_response".into());
    }
    Ok(bytes.to_vec())
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::{to_bytes, Body};
    use tower::ServiceExt;

    #[tokio::test]
    async fn audition_audio_preserves_wav_and_rejects_json_success() {
        use axum::http::header::CONTENT_TYPE;

        let wav = crate::audio::wavio::encode_wav(&[0.0, 0.25, -0.25], 16000, 1);
        let response = ([(CONTENT_TYPE, "audio/wav")], wav.clone()).into_response();
        assert_eq!(audio_reply(response).await.unwrap(), wav);
        for response in [
            ([(CONTENT_TYPE, "application/json")], wav).into_response(),
            ([(CONTENT_TYPE, "audio/wav")], "{}").into_response(),
        ] {
            assert_eq!(audio_reply(response).await.unwrap_err(), "acting_response");
        }
    }

    #[tokio::test]
    async fn leased_router() {
        if !crate::mcp::isolated_test("speech::acting_api::audition::tests::leased_router") {
            return;
        }
        let root = tempfile::tempdir().unwrap();
        let workspace = root.path().join("workspace");
        std::fs::create_dir(&workspace).unwrap();
        std::fs::write(workspace.join("acting.json"), br#"{"m1":true,"m2":false}"#).unwrap();
        let state = AppState::new(root.path());
        let mut book = crate::speech::from_text("book", "Hello.", "A");
        let block = book.chapters[0].blocks[0].clone();
        book.performance = Some(serde_json::from_value(json!({
            "schema":1,"characters":[{"id":"reader","speaker":block.speaker,"traits":[],
                "moods":{},"locks":[],"overrides":{},"calibrations":[]}],
            "bindings":[{"schema":1,"blockId":block.id,"mode":"off"}]
        })).unwrap());
        crate::speech::save(&workspace, "book", &book).unwrap();
        app::service::record_port(8797);
        let api = crate::build_router(state.clone());
        let send = |request| api.clone().oneshot(request);
        let open = AppState::author_performance_request(8797, "book", "one", None, Some(1), false).unwrap();
        let response = send(open).await.unwrap();
        let nonce = response.headers()[NONCE].to_str().unwrap();
        let post = |action, body| AppState::author_audition_request(8797, "book", "one", nonce, 1, action, body).unwrap();
        let id = Uuid::new_v4().to_string();
        let plan = json!({"candidate":{"request_id":id,"expected_revision":1,
            "performance":{"plan_id":"intent","route":"tts_style","variant":"test","budget":1}},
            "block_id":block.id,"role_id":"reader","confirmed":{"language":false,"reading":false,"protected":false}});
        let review = send(post("plan", plan.clone())).await.unwrap();
        assert_eq!(review.status(), StatusCode::OK);
        let reply: Value = serde_json::from_slice(&to_bytes(review.into_body(), 4096).await.unwrap()).unwrap();
        assert_eq!(reply["required"]["reading"], true);
        assert_eq!(reply["ready"], false);
        let mut pair = plan.clone();
        pair["candidate"]["performance"]["variant"] = json!("pair");
        pair["candidate"]["rate"] = json!(1.1);
        assert_eq!(send(post("plan", pair.clone())).await.unwrap().status(), StatusCode::BAD_REQUEST);
        pair["candidate"]["performance"]["budget"] = json!(2);
        let paired = send(post("plan", pair)).await.unwrap();
        assert_eq!(paired.status(), StatusCode::OK);
        let paired: Value = serde_json::from_slice(&to_bytes(paired.into_body(), 4096).await.unwrap()).unwrap();
        assert_eq!(paired, reply);
        let native = AppState::author_audition("book", "one", nonce, 1, "plan", plan).await.unwrap();
        assert_eq!(native, reply);
        let style = json!({"request_id":Uuid::new_v4().to_string(),"expected_revision":1,"action":"list"});
        let listed = AppState::author_style_plan("book", "one", nonce, 1, style.clone()).await.unwrap();
        assert_eq!(listed["roles"][0]["character_id"], "reader");
        let slice = json!({"request_id":id,"cut":[0,160]});
        assert_eq!(AppState::author_audition("book", "one", nonce, 1, "audio", slice.clone()).await.unwrap_err(),
            "invalid_operation");
        assert_eq!(AppState::author_audition_audio("book", "one", nonce, 1, slice.clone()).await.unwrap_err(),
            "request_conflict");
        assert_eq!(AppState::author_audition_audio("book", "two", nonce, 1, slice.clone()).await.unwrap_err(),
            "acting_window_only");
        for action in ["plan","request","status","cancel","audio","recheck","accept"] {
            for case in ["absent","other","agent","spoof","context","untrusted"] {
                let mut request = post(action, json!({}));
                match case {
                    "absent" => { request.headers_mut().remove(NONCE); }
                    "other" => { request.headers_mut().insert("x-acting-editor", "two".parse().unwrap()); }
                    "agent" => { request.headers_mut().insert("x-speech-agent", "1".parse().unwrap()); }
                    "spoof" => { request.headers_mut().insert("x-speech-window", "live".parse().unwrap()); }
                    "untrusted" => request.extensions_mut().clear(),
                    _ => (),
                }
                let actor = if case == "context" { "agent" } else { "studio" };
                let answer = app::RequestContext::new(actor.into(), None).run(send(request)).await.unwrap();
                assert_eq!(answer.status(), StatusCode::FORBIDDEN, "{action} {case}");
            }
        }
        let forged = json!({"request_id":id,"passed":true,"confirmation":Uuid::new_v4().to_string()});
        assert_eq!(send(post("accept", forged)).await.unwrap().status(), StatusCode::BAD_REQUEST);
        for _ in 0..2 {
            let request = post("request", json!({"request_id":id,"accepted_losses":[]}));
            assert_eq!(send(request).await.unwrap().status(), StatusCode::CONFLICT);
        }
        assert!(state.jobs.list(Some("book")).await.is_empty());
        let (release, wait) = std::sync::mpsc::channel::<()>();
        let job = state.jobs.enqueue(crate::jobs::JobMeta::probe(Some("book")), Box::new(move |_| {
            wait.recv_timeout(std::time::Duration::from_secs(10)).map_err(|e| e.to_string())?;
            crate::jobs::check_cancelled()?;
            Ok(Value::Null)
        })).await.unwrap();
        state.acting_leases.auditions.private_jobs.lock().await.insert(job.clone());
        let call = json!({"name":"job_cancel","arguments":{"job_id":job}});
        for params in [call.clone(), json!({"name":"studio_batch","arguments":{"calls":[call]}})] {
            let request = axum::http::Request::post("/mcp?profile=full").header("host","localhost")
                .header("content-type","application/json")
                .body(Body::from(json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":params}).to_string())).unwrap();
            let answer = send(request).await.unwrap();
            let result: Value = serde_json::from_slice(&to_bytes(answer.into_body(), 65536).await.unwrap()).unwrap();
            assert!(result["result"]["isError"] == true
                || result["result"]["structuredContent"]["calls"][0]["error"].is_string(), "{result}");
            assert!(!result.to_string().contains(nonce));
        }
        release.send(()).unwrap();
        assert_eq!(state.jobs.wait(&job, 5).await.unwrap()["status"], "done");
        AppState::author_close_performance("book", "one", nonce).await.unwrap();
        assert_eq!(AppState::author_style_plan("book", "one", nonce, 1, style).await.unwrap_err(),
            "acting_window_only");
        assert_eq!(AppState::author_audition_audio("book", "one", nonce, 1, slice).await.unwrap_err(),
            "acting_window_only");
        let status = json!({"request_id":id});
        assert_eq!(AppState::author_audition("book", "one", nonce, 1, "status", status).await.unwrap_err(),
            "acting_window_only");
        assert_eq!(app::project_revision_at(&workspace.join("book")).unwrap(), 1);
    }
}
