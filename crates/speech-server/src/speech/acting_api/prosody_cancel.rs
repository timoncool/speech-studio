use super::*;
use crate::speech::{api::paths, review_montage::Inputs};
use std::{collections::HashMap, sync::{Arc, Mutex}};

pub(in crate::speech) struct Pair {
    pub audio: [Vec<u8>; 2],
    pub reveal: Value,
}

struct Entry {
    id: Uuid,
    block: String,
    revision: u64,
    snapshot: String,
    pair: Option<Pair>,
    _lifetime: tokio::sync::oneshot::Sender<()>,
}

#[derive(Clone, Default)]
pub(super) struct Gaps(Arc<Mutex<HashMap<Uuid, Entry>>>);

impl Gaps {
    pub(super) fn forget(&self, nonce: Uuid) -> Result<(), Response> {
        self.0.lock().map_err(|_| denied())?.remove(&nonce);
        Ok(())
    }
}

struct Pending {
    gaps: Gaps,
    nonce: Uuid,
    id: Uuid,
}

impl Drop for Pending {
    fn drop(&mut self) {
        let mut entries = self.gaps.0.lock().unwrap_or_else(|e| e.into_inner());
        if entries.get(&self.nonce).is_some_and(|entry| entry.id == self.id) {
            entries.remove(&self.nonce);
        }
    }
}

#[derive(serde::Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub(crate) enum Operation {
    Prepare { request_id: String, snapshot: String, fingerprint: String, pause_index: usize },
    Audio { request_id: String, side: String },
    Reveal { request_id: String },
    Cancel { request_id: String },
}

pub(crate) async fn handle(
    State(state): State<AppState>, Path((pid, bid)): Path<(String, String)>,
    Extension(Expected(expected)): Extension<Expected>, headers: HeaderMap, Json(op): Json<Operation>,
) -> Result<Response, Response> {
    let (owner, nonce) = credentials(&headers, pid.clone())?;
    let nonce = nonce.ok_or_else(denied)?;
    let leases = state.acting_leases.clone();
    leases.verify(&owner, nonce)?;
    let gaps = leases.gaps.clone();
    let bad = || app::refuse(StatusCode::BAD_REQUEST, "invalid_preview", "request");
    let revision = expected.ok_or_else(bad)?;
    let request = match &op {
        Operation::Prepare { request_id, .. } | Operation::Audio { request_id, .. }
        | Operation::Reveal { request_id } | Operation::Cancel { request_id } => request_id,
    };
    let id = Uuid::parse_str(request).map_err(|_| bad())?;
    if id.to_string() != *request { return Err(bad()); }
    let matches = |entry: &Entry| entry.id == id && entry.revision == revision && entry.block == bid;
    let mut response = if let Operation::Prepare { snapshot: key, fingerprint, pause_index, .. } = op {
        let payload = json!([bid,key,fingerprint,pause_index]).to_string();
        let mut ticket = lease::Ticket::begin(&state, owner.clone(), nonce, revision, "prosody", id, payload.as_bytes())
            .map_err(|_| denied())?.ok_or_else(changed)?;
        let (lifetime, discarded) = tokio::sync::oneshot::channel();
        {
            let mut entries = gaps.0.lock().map_err(|_| denied())?;
            if entries.contains_key(&nonce) { return Err(changed()); }
            entries.insert(nonce, Entry {
                id, block: bid.clone(), revision, snapshot: key.clone(), pair: None,
                _lifetime: lifetime,
            });
        }
        let pending = Pending { gaps: gaps.clone(), nonce, id };
        let work_state = state.clone();
        let work_owner = owner.clone();
        let registry = gaps.clone();
        let block = bid.clone();
        let pair = app::joined(tokio::task::spawn_blocking(app::carry(move || {
            let check = || {
                work_state.acting_leases.verify(&work_owner, nonce).map_err(|_| "expired")?;
                if !registry.0.lock().map_err(|_| "unavailable")?.get(&nonce).is_some_and(|e| e.id == id) {
                    return Err("cancelled".to_string());
                }
                Ok(())
            };
            check().map_err(|_| denied())?;
            snapshot(&work_state, &pid, Some(revision))?;
            let p = paths(&work_state);
            let input = Inputs::read_until(&p, &pid, &check).map_err(|_| changed())?;
            if input.snapshot != key { return Err(changed()); }
            let pair = input.gap_pair(&p, &pid, &block, revision, &fingerprint, pause_index, &check)?;
            if Inputs::read_until(&p, &pid, check).map_err(|_| changed())?.snapshot != key { return Err(changed()); }
            snapshot(&work_state, &pid, Some(revision))?;
            Ok::<_, Response>(pair)
        })).await)??;
        {
            let mut entries = gaps.0.lock().map_err(|_| denied())?;
            leases.verify(&owner, nonce)?;
            entries.get_mut(&nonce).filter(|e| matches(e)).ok_or_else(changed)?.pair = Some(pair);
        }
        tokio::spawn(async move {
            tokio::select! {
                _ = ticket.revoked() => (),
                _ = discarded => (),
            }
            drop(pending);
        });
        Json(json!({"request_id":id.to_string(),"sides":["a","b"]})).into_response()
    } else if matches!(op, Operation::Cancel { .. }) {
        let mut entries = gaps.0.lock().map_err(|_| denied())?;
        entries.get(&nonce).filter(|e| matches(e)).ok_or_else(changed)?;
        entries.remove(&nonce);
        StatusCode::NO_CONTENT.into_response()
    } else {
        let key = {
            let entries = gaps.0.lock().map_err(|_| denied())?;
            entries.get(&nonce).filter(|e| matches(e)).ok_or_else(changed)?.snapshot.clone()
        };
        app::joined(tokio::task::spawn_blocking(app::carry(move || {
            let input = Inputs::read(&paths(&state), &pid).map_err(|_| changed())?;
            if input.snapshot != key { return Err(changed()); }
            snapshot(&state, &pid, Some(revision))?;
            Ok::<_, Response>(())
        })).await)??;
        let entries = gaps.0.lock().map_err(|_| denied())?;
        leases.verify(&owner, nonce)?;
        let pair = entries.get(&nonce).filter(|e| matches(e)).and_then(|e| e.pair.as_ref()).ok_or_else(changed)?;
        match op {
            Operation::Audio { side, .. } => {
                let i = match side.as_str() { "a" => 0, "b" => 1, _ => return Err(bad()) };
                ([(header::CONTENT_TYPE, "audio/wav")], pair.audio[i].clone()).into_response()
            }
            Operation::Reveal { .. } => Json(pair.reveal.clone()).into_response(),
            _ => unreachable!(),
        }
    };
    response.headers_mut().insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    Ok(response)
}
