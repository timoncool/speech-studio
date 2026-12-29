use super::*;
use crate::speech::{self, storage};

const OPERATION: &str = "performance/unlink";

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Action {
    request_id: String,
    expected_revision: u64,
    take: u32,
    plan_id: String,
    recipe_hash: String,
    confirmed: bool,
}

fn failure(code: &str) -> Response {
    match code {
        "acting_forbidden" => denied(),
        "not_found" => app::refuse(StatusCode::NOT_FOUND, "not_found", "target"),
        "request_conflict" => app::refuse(StatusCode::CONFLICT, "managed_take_changed", "target"),
        error if error.starts_with(app::PROJECT_CHANGED) => changed(),
        _ => app::refuse(StatusCode::SERVICE_UNAVAILABLE, "acting_unavailable", "project"),
    }
}

pub(crate) async fn unlink(
    State(state): State<AppState>, Path((pid, bid)): Path<(String, String)>,
    Extension(Expected(expected)): Extension<Expected>, headers: HeaderMap,
    #[cfg(test)] gate: Option<Extension<std::sync::Arc<tokio::sync::Barrier>>>,
    body: Result<axum::body::Bytes, axum::extract::rejection::BytesRejection>,
) -> Result<Json<Value>, Response> {
    let (owner, nonce) = credentials(&headers, pid)?;
    let nonce = nonce.ok_or_else(denied)?;
    state.acting_leases.verify(&owner, nonce)?;
    let bad = || app::refuse(StatusCode::BAD_REQUEST, "bad_request", "action");
    let bytes = body.map_err(|_| bad())?;
    if !headers.get(header::CONTENT_TYPE).and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.split(';').next().is_some_and(|mime| mime.trim().eq_ignore_ascii_case("application/json")))
        || bytes.iter().find(|b| !b.is_ascii_whitespace()) != Some(&b'{')
    {
        return Err(bad());
    }
    let action: Action = serde_json::from_slice(&bytes).map_err(|_| bad())?;
    let request_id = Uuid::parse_str(&action.request_id).map_err(|_| bad())?;
    let revision = action.expected_revision;
    if request_id.is_nil() || request_id.to_string() != action.request_id || !action.confirmed
        || revision >= 1 << 53 || action.take == 0 || action.plan_id.trim().is_empty()
        || action.recipe_hash.len() != 64
        || !action.recipe_hash.bytes().all(|b| b.is_ascii_digit() || matches!(b, b'a'..=b'f'))
    {
        return Err(bad());
    }
    if expected.is_some_and(|value| value != revision) {
        return Err(changed());
    }
    let identity = serde_json::to_vec(&(&bid, action.take, &action.plan_id, &action.recipe_hash)).map_err(|_| bad())?;
    let ticket = lease::Ticket::begin(&state, owner.clone(), nonce, revision, OPERATION, request_id, &identity)
        .map_err(failure)?;
    #[cfg(test)]
    if let Some(Extension(gate)) = gate {
        gate.wait().await;
        gate.wait().await;
    }
    let reply = json!({"unlinked":true, "block_id":bid, "take":action.take});
    let result = app::joined(tokio::task::spawn_blocking(app::carry(move || {
        let workspace = &state.workspace;
        let pid = &owner.pid;
        storage::with_write_snapshot(workspace, pid, |snapshot| {
            if !state.acting.current().m1 || speech::say::archive::card(workspace, pid).is_some() {
                return Err("acting_forbidden".into());
            }
            state.acting_leases.verify(&owner, nonce).map_err(|_| "acting_forbidden")?;
            if !speech::project_path(workspace, pid).try_exists().map_err(|_| "acting_unavailable")? {
                return Err("not_found".into());
            }
            if app::project_revision_at(&workspace.join(pid))? != revision + u64::from(ticket.is_none()) {
                return Err(app::PROJECT_CHANGED.into());
            }
            let book = storage::load_snapshot(workspace, pid, snapshot)?;
            let block = book.blocks().find(|block| block.id == bid && !block.hidden && !block.text.trim().is_empty())
                .ok_or("not_found")?;
            if !block.takes.iter().any(|take| take.n == action.take) {
                return Err("not_found".into());
            }
            let (entry, plan) = book.acting_history(&bid, action.take).map_err(|_| "request_conflict")?;
            if plan.snapshot.project_id != *pid || entry.plan_id != action.plan_id || entry.recipe_hash != action.recipe_hash {
                return Err("request_conflict".into());
            }
            let Some(ticket) = ticket else {
                if !entry.unlinked() {
                    return Err("request_conflict".into());
                }
                return state.acting_leases.verify_replay(&owner, nonce, OPERATION, request_id);
            };
            if !book.resolved_takes().any(|(recording, managed)| managed && recording == entry) {
                return Err("request_conflict".into());
            }
            ticket.commit_locked(&state, || {
                storage::save_snapshot(workspace, pid, &book, snapshot, storage::Media::Unlink(&bid, action.take))
            })
        })
    })).await)?;
    result.map_err(|error| failure(&error))?;
    Ok(Json(reply))
}
