use super::*;
use crate::performance::chapter_batch::Decision;
use axum::extract::MatchedPath;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use tokio::sync::Mutex;

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Preview {
    request_id: String,
    expected_revision: u64,
    chapter: String,
    selected_ids: Vec<String>,
    resume: Option<String>,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Accepted {
    block: String,
    losses: Vec<String>,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Start {
    request_id: String,
    expected_revision: u64,
    batch_plan_id: String,
    accepted: Vec<Accepted>,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Control {
    request_id: String,
    expected_revision: u64,
    batch_id: String,
}

struct Review {
    nonce: Uuid,
    revision: u64,
    plan: Option<batch::Plan>,
    reply: Value,
}

#[derive(Clone)]
struct Batch {
    nonce: Uuid,
    initial: u64,
    run: batch::Run,
}

#[derive(Default)]
struct Entries {
    reviews: HashMap<Uuid, Review>,
    batches: HashMap<Uuid, Batch>,
    replies: HashMap<Uuid, Uuid>,
}

impl Entries {
    async fn require_idle(&self, nonce: Uuid) -> Result<(), Response> {
        for batch in self.batches.values().filter(|batch| batch.nonce == nonce) {
            if batch.run.lock().await.reason.is_none() { return Err(conflict()); }
        }
        Ok(())
    }
}

#[derive(Clone, Default)]
pub(super) struct History(Arc<Mutex<Entries>>);

fn invalid() -> Response {
    app::refuse(StatusCode::BAD_REQUEST, "invalid_batch", "request")
}

fn conflict() -> Response {
    app::refuse(StatusCode::CONFLICT, "request_conflict", "batch")
}

fn uuid(raw: &str) -> Result<Uuid, Response> {
    Uuid::parse_str(raw).ok().filter(|id| !id.is_nil() && id.to_string() == raw).ok_or_else(invalid)
}

fn selected(ids: &[String]) -> bool {
    let mut seen = HashSet::new();
    (1..=32).contains(&ids.len()) && ids.iter().all(|id| !id.trim().is_empty() && seen.insert(id))
}

fn accept(plan: &batch::Plan, accepted: &[Accepted]) -> Result<Vec<batch::Step>, Response> {
    if !(1..=32).contains(&accepted.len()) { return Err(invalid()); }
    let mut requested = HashMap::new();
    for item in accepted {
        if requested.insert(&item.block, &item.losses).is_some() { return Err(invalid()); }
    }
    let mut steps = Vec::new();
    for row in &plan.rows {
        let Some(losses) = requested.remove(&row.id) else { continue };
        if !matches!(&row.decision, Decision::Ready { losses: reviewed, .. } if reviewed == losses) {
            return Err(conflict());
        }
        steps.push(batch::Step {
            block: row.id.clone(), losses: losses.clone(),
            witness: plan.witnesses.get(&row.id).ok_or_else(conflict)?.clone(),
        });
    }
    if steps.is_empty() || !requested.is_empty() { return Err(conflict()); }
    Ok(steps)
}

async fn report(state: &AppState, pid: &str, batch: &Batch, nonce: Uuid, revision: u64, cancel: bool)
    -> Result<Value, Response>
{
    if nonce != batch.nonce { return Err(denied()); }
    let mut progress = batch.run.lock().await;
    if !(batch.initial..=progress.revision).contains(&revision) { return Err(changed()); }
    if cancel { progress.cancel(state).await; }
    // The writer can release the project before the queue delivers the private receipt.
    if let Some(notification) = progress.pending_publication() {
        let observed = app::project_revision_at(&state.workspace.join(pid)).map_err(|_| changed())?;
        if Some(observed) == progress.revision.checked_add(1) {
            let settled = notification.notified();
            drop(progress);
            tokio::time::timeout(std::time::Duration::from_secs(2), settled).await.map_err(|_| changed())?;
            progress = batch.run.lock().await;
        }
    }
    snapshot(state, pid, Some(progress.revision))?;
    Ok(json!({
        "running":progress.reason.is_none(), "cancel_requested":progress.cancel_requested,
        "outcome":{"reason":progress.reason,"revision":progress.revision,"next":progress.next}
    }))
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
    let revision = expected.ok_or_else(invalid)?;
    let operation = route.as_str().rsplit('/').next().ok_or_else(invalid)?;
    let history = leases.batches.clone();
    let begin = |raw: &str, base: u64, payload: Vec<u8>| {
        if base != revision { return Err(changed()); }
        let id = uuid(raw)?;
        let ticket = lease::Ticket::begin(&state, owner.clone(), nonce, revision, "batch", id, &payload)
            .map_err(|error| if error == "acting_forbidden" { denied() } else { conflict() })?;
        Ok((id, ticket))
    };
    let reply = match operation {
        "preview" => {
            let request: Preview = serde_json::from_slice(&body).map_err(|_| invalid())?;
            if request.chapter.trim().is_empty() || !selected(&request.selected_ids) { return Err(invalid()); }
            let (id, ticket) = begin(&request.request_id, request.expected_revision,
                serde_json::to_vec(&request).map_err(|_| invalid())?)?;
            if let Some(mut lifetime) = ticket {
                let copy = state.clone();
                let plan = app::joined(tokio::task::spawn_blocking(app::carry(move || {
                    batch::preview(&copy, &headers, &pid, revision, request.chapter,
                        &request.selected_ids, request.resume.as_deref())
                })).await)??;
                let key = Uuid::new_v4();
                let reply = json!({"batch_plan_id":key.to_string(),"revision":revision,"rows":plan.rows});
                let mut entries = history.0.lock().await;
                entries.require_idle(nonce).await?;
                leases.verify(&owner, nonce)?;
                snapshot(&state, &owner.pid, Some(revision))?;
                entries.reviews.insert(key, Review { nonce, revision, plan: Some(plan), reply: reply.clone() });
                entries.replies.insert(id, key);
                drop(entries);
                tokio::spawn(async move {
                    lifetime.revoked().await;
                    let mut entries = history.0.lock().await;
                    entries.reviews.remove(&key);
                    entries.replies.remove(&id);
                });
                reply
            } else {
                let entries = history.0.lock().await;
                let review = entries.replies.get(&id).and_then(|key| entries.reviews.get(key)).ok_or_else(conflict)?;
                snapshot(&state, &owner.pid, Some(revision))?;
                review.reply.clone()
            }
        }
        "start" => {
            let request: Start = serde_json::from_slice(&body).map_err(|_| invalid())?;
            let key = uuid(&request.batch_plan_id)?;
            let mut entries = history.0.lock().await;
            let (id, ticket) = begin(&request.request_id, request.expected_revision,
                serde_json::to_vec(&request).map_err(|_| invalid())?)?;
            let batch_id = if let Some(mut lifetime) = ticket {
                entries.require_idle(nonce).await?;
                let review = entries.reviews.get(&key).ok_or_else(conflict)?;
                if review.nonce != nonce { return Err(denied()); }
                if review.revision != revision { return Err(changed()); }
                let plan = review.plan.as_ref().ok_or_else(conflict)?;
                let steps = accept(plan, &request.accepted)?;
                let chapter = plan.chapter.clone();
                snapshot(&state, &pid, Some(revision))?;
                let run = batch::Progress::begin(revision, &steps[0].block);
                for review in entries.reviews.values_mut().filter(|review| review.nonce == nonce) {
                    review.plan = None;
                }
                let batch_id = Uuid::new_v4();
                entries.batches.insert(batch_id, Batch { nonce, initial: revision, run: run.clone() });
                entries.replies.insert(id, batch_id);
                drop(entries);
                let copy = state.clone();
                let actor = app::current_actor();
                let target = owner.clone();
                let work = batch::coordinate(state.clone(), target, nonce, run.clone(), steps,
                    move |step, rev| batch::prepare(&copy, &headers, &pid, &chapter, step, rev));
                tokio::spawn(async move { app::RequestContext::new(actor, None).run(work).await });
                tokio::spawn(async move {
                    lifetime.revoked().await;
                    run.lock().await.cancel(&state).await;
                    let mut entries = history.0.lock().await;
                    entries.batches.remove(&batch_id);
                    entries.replies.remove(&id);
                });
                batch_id
            } else {
                let batch_id = *entries.replies.get(&id).ok_or_else(conflict)?;
                let batch = entries.batches.get(&batch_id).cloned().ok_or_else(conflict)?;
                drop(entries);
                report(&state, &pid, &batch, nonce, revision, false).await?;
                batch_id
            };
            json!({"batch_id":batch_id.to_string()})
        }
        "status" | "cancel" => {
            let request: Control = serde_json::from_slice(&body).map_err(|_| invalid())?;
            let key = uuid(&request.batch_id)?;
            let payload = serde_json::to_vec(&(operation, &request)).map_err(|_| invalid())?;
            begin(&request.request_id, request.expected_revision, payload)?;
            let batch = history.0.lock().await.batches.get(&key).cloned().ok_or_else(conflict)?;
            report(&state, &pid, &batch, nonce, revision, operation == "cancel").await?
        }
        _ => return Err(invalid()),
    };
    leases.verify(&owner, nonce)?;
    Ok(([(header::CACHE_CONTROL, "no-store")], Json(reply)).into_response())
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::to_bytes;
    use tower::ServiceExt;

    #[test]
    fn transport_limit_is_not_the_internal_chapter_limit() {
        let mut ids: Vec<_> = (0..32).map(|n| format!("b{n}")).collect();
        assert!(selected(&ids));
        ids.push("b32".into());
        assert!(!selected(&ids));
        ids.pop();
        ids[31] = "b0".into();
        assert!(!selected(&ids));
        assert!(!selected(&[]));
    }

    async fn answer(response: Response) -> Value {
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(response.headers()[header::CACHE_CONTROL], "no-store");
        serde_json::from_slice(&to_bytes(response.into_body(), 65536).await.unwrap()).unwrap()
    }

    #[tokio::test]
    async fn leased_router_and_lost_start_reply() {
        if !crate::mcp::isolated_test("speech::acting_api::batch_route::tests::leased_router_and_lost_start_reply") {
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
        let api = crate::build_router(state.clone());
        let send = |request| api.clone().oneshot(request);
        let open = || AppState::author_performance_request(8797, "book", "one", None, Some(1), false).unwrap();
        let response = send(open()).await.unwrap();
        let nonce = response.headers()[NONCE].to_str().unwrap().to_owned();
        assert_eq!(answer(response).await["batchEnabled"], true);
        let post = |action, body| AppState::author_batch_request(8797, "book", "one", &nonce, 1, action, body).unwrap();
        for action in ["preview", "start", "status", "cancel"] {
            for case in ["missing","agent","spoof","untrusted","editor"] {
                let mut request = post(action, json!({}));
                match case {
                    "missing" => { request.headers_mut().remove(NONCE); }
                    "agent" => { request.headers_mut().insert("x-speech-agent", "1".parse().unwrap()); }
                    "spoof" => { request.headers_mut().insert("x-speech-window", "other".parse().unwrap()); }
                    "editor" => { request.headers_mut().insert("x-acting-editor", "two".parse().unwrap()); }
                    _ => request.extensions_mut().clear(),
                }
                assert_eq!(send(request).await.unwrap().status(), StatusCode::FORBIDDEN, "{case} {action}");
            }
        }
        let new_id = || Uuid::new_v4().to_string();
        let preview = json!({"request_id":new_id(),"expected_revision":1,
            "chapter":book.chapters[0].id,"selected_ids":[block.id]});
        let review = answer(send(post("preview", preview.clone())).await.unwrap()).await;
        assert_eq!(review["rows"][0]["status"], "blocked");
        assert_eq!(answer(send(post("preview", preview)).await.unwrap()).await, review);
        let key = uuid(review["batch_plan_id"].as_str().unwrap()).unwrap();
        let start = |losses: Value| json!({"request_id":new_id(),"expected_revision":1,
            "batch_plan_id":key.to_string(),"accepted":[{"block":block.id,"losses":losses}]});
        assert_eq!(send(post("start", start(json!([])))).await.unwrap().status(), StatusCode::CONFLICT);
        {
            let mut history = state.acting_leases.batches.0.lock().await;
            let plan = history.reviews.get_mut(&key).unwrap().plan.as_mut().unwrap();
            plan.rows[0].decision = Decision::Ready { losses: vec!["direction".into(), "pace".into()], cost: 1 };
            plan.witnesses.insert(block.id.clone(), batch::Witness {
                seed: 1, render: "render".into(), target: "target".into(),
            });
        }
        let reversed = start(json!(["pace","direction"]));
        assert_eq!(send(post("start", reversed)).await.unwrap().status(), StatusCode::CONFLICT);
        let request = start(json!(["direction","pace"]));
        let first = answer(send(post("start", request.clone())).await.unwrap()).await;
        assert_eq!(answer(send(post("start", request.clone())).await.unwrap()).await, first);
        assert_eq!(state.acting_leases.batches.0.lock().await.batches.len(), 1);
        for action in ["status","cancel"] {
            let body = json!({"request_id":new_id(),"expected_revision":1,"batch_id":first["batch_id"]});
            let reply = answer(send(post(action, body)).await.unwrap()).await;
            assert_eq!(reply["outcome"]["revision"], 1);
            assert_eq!(reply["outcome"]["next"], block.id);
        }
        assert_eq!(send(post("start", start(json!(["direction","pace"])))).await.unwrap().status(), StatusCode::CONFLICT);
        let fresh = send(open()).await.unwrap();
        assert_eq!(send(post("start", request.clone())).await.unwrap().status(), StatusCode::FORBIDDEN);
        let other = AppState::author_batch_request(8797, "book", "one", fresh.headers()[NONCE].to_str().unwrap(),
            1, "start", request).unwrap();
        assert_eq!(send(other).await.unwrap().status(), StatusCode::FORBIDDEN);
        assert!(state.jobs.list(Some("book")).await.is_empty());
    }
}
