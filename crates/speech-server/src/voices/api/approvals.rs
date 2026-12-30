//! In-memory author requests. A tool can propose, cancel or poll its own
//! request. Only the native editor route can read a card or spend consent.
use super::*;
use axum::Extension;
use base64::Engine;
use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use uuid::Uuid;
use voice_transfer::{
    assistant::{Request, Suggestions},
    compare,
};

pub(super) const TTL: Duration = Duration::from_secs(300);
const LIMIT: usize = 128;
#[cfg(test)]
mod tests;
type Failure = (StatusCode, &'static str);
const INVALID: Failure = (StatusCode::BAD_REQUEST, "invalid_transfer_request");
const EXPIRED: Failure = (StatusCode::GONE, "transfer_request_expired");
const BUSY: Failure = (StatusCode::CONFLICT, "transfer_request_busy");
const FAILED: Failure = (StatusCode::CONFLICT, "transfer_request_failed");

#[derive(Clone, Default)]
pub(crate) struct Inbox {
    items: Arc<Mutex<BTreeMap<Uuid, Item>>>,
    suggestions: Suggestions,
}

#[derive(Clone)]
enum Proposal {
    Reference {
        id: String,
        generation: String,
        modes: Value,
    },
    Suggest {
        token: String,
        input: Value,
    },
    Keep {
        id: String,
        reference: String,
        generation: String,
        name: String,
    },
}

impl Proposal {
    fn audio(&self, p: &VoicePaths, owner: &str) -> Result<Vec<u8>, Failure> {
        match self {
            Self::Reference { id, .. } => REFERENCES.read(p, owner, id, |samples, rate| {
                Ok(crate::audio::wavio::encode_wav(samples, rate as i32, 1))
            }),
            Self::Keep {
                id,
                reference,
                generation,
                ..
            } => compare::review_audio(p, owner, id, reference, generation),
            Self::Suggest { .. } => return Err(INVALID),
        }
        .map_err(|_| EXPIRED)
    }

    fn release(&self, suggestions: &Suggestions, owner: &str) {
        match self {
            Self::Reference { id, generation, .. } => {
                if let Ok(mut entries) = REFERENCES.0.lock() {
                    if entries
                        .get(id)
                        .is_some_and(|e| !e.approved && e.generation == *generation)
                    {
                        if let Some(entry) = entries.remove(id) {
                            entry.expiry.abort();
                        }
                    }
                }
            }
            Self::Suggest { token, .. } => suggestions.revoke(owner, token),
            Self::Keep { .. } => {}
        }
    }

    fn commit(self, p: &VoicePaths, owner: &str) -> Result<Value, Failure> {
        match self {
            Self::Reference {
                id,
                generation,
                modes,
            } => REFERENCES
                .access(&id, |entry| {
                    if entry.approved || entry.generation != generation {
                        return Err(lib::CHANGED.into());
                    }
                    entry.reviews.with_review(p, owner, &id, |_| Ok(()))?;
                    entry.approved = true;
                    Ok(json!({"reference_id":id, "generation":generation, "modes":modes}))
                })
                .map_err(|_| EXPIRED),
            Self::Keep {
                id,
                reference,
                generation,
                name,
            } => {
                compare::sampled(p, owner, &id).map_err(|_| EXPIRED)?;
                let voice = compare::keep_selected(
                    p,
                    owner,
                    &id,
                    &name,
                    None,
                    Some((&reference, &generation)),
                )
                .map_err(|_| FAILED)?;
                crate::app::publish(json!({"changed":"voices"}));
                crate::app::record_transfer(voice);
                Ok(json!({"saved":true, "name":name}))
            }
            Self::Suggest { .. } => Err(INVALID),
        }
    }
}

struct Item {
    key: Uuid,
    route: String,
    deadline: Instant,
    proposal: Option<Proposal>,
    display: Value,
    status: &'static str,
    result: Value,
    audio_served: bool,
}

impl Item {
    fn reply(&self, id: Uuid) -> Value {
        let mut value = self.result.clone();
        value["status"] = json!(self.status);
        value["request_id"] = json!(id.to_string());
        value
    }

    fn finish(&mut self, status: &'static str, sessions: &Suggestions) {
        self.status = status;
        self.display = Value::Null;
        if let Some(proposal) = self.proposal.take() {
            proposal.release(sessions, &format!("transfer:{}", self.key));
        }
    }

    fn pending(&self) -> Result<&Proposal, Failure> {
        self.proposal
            .as_ref()
            .filter(|_| self.status == "pending" && self.deadline > Instant::now())
            .ok_or(EXPIRED)
    }
}

fn field(value: &Value, name: &str) -> Result<String, Failure> {
    value[name]
        .as_str()
        .filter(|s| !s.trim().is_empty())
        .map(str::to_owned)
        .ok_or(INVALID)
}

fn label(value: &Value, name: &str) -> Result<String, Failure> {
    static HIDDEN: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(r"[\p{Cc}\p{Cf}\p{Zl}\p{Zp}]").expect("Unicode classes")
    });
    let text = field(value, name)?;
    if text.trim() != text || HIDDEN.is_match(&text) {
        return Err(INVALID);
    }
    Ok(text)
}

fn response(result: Result<Value, Failure>) -> Response {
    let mut response = match result {
        Ok(value) => Json(value).into_response(),
        Err((status, code)) => refuse(status, code, code),
    };
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response
}

impl Inbox {
    pub(crate) async fn propose(
        &self,
        state: &AppState,
        key: Uuid,
        route: &str,
        body: Value,
    ) -> Response {
        let owner = format!("transfer:{key}");
        if crate::app::current_actor() != owner {
            return response(Err(INVALID));
        }
        response(self.handle(state, key, route, body, owner).await)
    }

    async fn handle(
        &self,
        state: &AppState,
        key: Uuid,
        route: &str,
        mut body: Value,
        owner: String,
    ) -> Result<Value, Failure> {
        let args = body.as_object_mut().ok_or(INVALID)?;
        let action = args.remove("action").ok_or(INVALID)?;
        if action == "status" || action == "cancel" {
            if args.len() != 1 {
                return Err(INVALID);
            }
            let id = Uuid::parse_str(&field(&body, "request_id")?).map_err(|_| INVALID)?;
            let mut items = self.items.lock().map_err(|_| FAILED)?;
            let item = items
                .get_mut(&id)
                .filter(|i| i.key == key && i.route == route && i.deadline > Instant::now())
                .ok_or(EXPIRED)?;
            if action == "cancel" {
                if item.status == "pending"
                    || item.status == "running"
                        && matches!(item.proposal, Some(Proposal::Suggest { .. }))
                {
                    item.finish("cancelled", &self.suggestions);
                } else if item.status == "running" {
                    // Approval is already committing atomically. Do not promise cancellation.
                    return Err(BUSY);
                }
            }
            return Ok(item.reply(id));
        }
        if action != "prepare" || args.remove("request_author") != Some(Value::Bool(true)) {
            return Err(INVALID);
        }
        if self.items.lock().map_err(|_| FAILED)?.len() >= LIMIT {
            return Err(BUSY);
        }

        let (proposal, display) = match route {
            "/voices/transfer/reference" => {
                label(&body, "name")?;
                label(&body, "lang")?;
                let request: ReferenceRequest =
                    serde_json::from_value(body).map_err(|_| INVALID)?;
                let p = paths(state);
                let actor = owner.clone();
                let result =
                    tokio::task::spawn_blocking(move || REFERENCES.prepare(&p, &actor, request))
                        .await
                        .map_err(|_| FAILED)?
                        .map_err(|_| INVALID)?;
                let proposal = Proposal::Reference {
                    id: field(&result, "reference_id")?,
                    generation: field(&result, "generation")?,
                    modes: result["modes"].clone(),
                };
                let display = json!({"kind":"reference", "source":result["source"], "name":result["name"],
                    "span":result["span"], "rate":result["rate"], "lang":result["lang"], "draft":result["draft"]});
                (proposal, display)
            }
            "/voices/transfer/suggest" => {
                let input = body["input"].clone();
                if input["operation"].is_object() {
                    label(&input["operation"]["translate"], "lang")?;
                }
                let request = Request::Prepare {
                    input: serde_json::from_value(input.clone()).map_err(|_| INVALID)?,
                };
                let prepared = self
                    .suggestions
                    .run(state, &owner, request)
                    .await
                    .map_err(|_| FAILED)?;
                let token = field(&prepared, "token")?;
                let recipient = &prepared["recipient"];
                if label(recipient, "model").is_err()
                    || (recipient["provider"] == "server" && label(recipient, "address").is_err())
                {
                    self.suggestions.revoke(&owner, &token);
                    return Err(INVALID);
                }
                let display = json!({"kind":"suggest", "input":input, "recipient":recipient});
                (Proposal::Suggest { token, input }, display)
            }
            "/voices/transfer/keep" => {
                let name = label(&body, "name")?;
                if lib::sanitize(&name) != name || lib::check_name(&name).as_deref() != Ok(name.as_str())
                    || !name.chars().any(char::is_alphanumeric)
                {
                    return Err(INVALID);
                }
                let proposal = Proposal::Keep {
                    id: field(&body, "id")?,
                    reference: field(&body, "reference_id")?,
                    generation: field(&body, "generation")?,
                    name: name.clone(),
                };
                let p = paths(state);
                let actor = owner.clone();
                let verify = proposal.clone();
                tokio::task::spawn_blocking(move || verify.audio(&p, &actor).map(drop))
                    .await
                    .map_err(|_| FAILED)??;
                (proposal, json!({"kind":"keep", "name":name}))
            }
            _ => return Err(INVALID),
        };
        let id = Uuid::new_v4();
        let deadline = Instant::now() + TTL;
        {
            let mut items = self.items.lock().map_err(|_| FAILED)?;
            if items.len() >= LIMIT {
                proposal.release(&self.suggestions, &owner);
                return Err(BUSY);
            }
            items.insert(
                id,
                Item {
                    key,
                    route: route.into(),
                    deadline,
                    proposal: Some(proposal),
                    display,
                    status: "pending",
                    result: json!({}),
                    audio_served: false,
                },
            );
        }
        let weak = Arc::downgrade(&self.items);
        let suggestions = self.suggestions.clone();
        tokio::spawn(async move {
            tokio::time::sleep_until(deadline.into()).await;
            let Some(items) = weak.upgrade() else { return };
            if let Ok(mut items) = items.lock() {
                if let Some(mut item) = items.remove(&id) {
                    item.finish("expired", &suggestions);
                }
            };
        });
        Ok(json!({"request_id":id.to_string(),"preview_key":key.to_string(),"status":"pending"}))
    }

    fn pending(&self) -> Result<Value, Failure> {
        let items = self.items.lock().map_err(|_| FAILED)?;
        let now = Instant::now();
        let mut requests = Vec::new();
        let mut queue: Vec<_> = items
            .iter()
            .filter(|(_, item)| item.status == "pending")
            .collect();
        queue.sort_by_key(|(_, item)| item.deadline);
        for (id, item) in queue {
            let seconds = item.deadline.saturating_duration_since(now).as_secs();
            if seconds == 0 {
                continue;
            }
            let mut card = item.display.clone();
            card["id"] = json!(id.to_string());
            card["expires_in_s"] = json!(seconds);
            requests.push(card);
        }
        Ok(json!({"requests":requests}))
    }

    async fn author(&self, state: &AppState, body: Value) -> Result<Value, Failure> {
        if !body.as_object().is_some_and(|o| o.len() == 2) {
            return Err(INVALID);
        }
        let operation = body["operation"].as_str().ok_or(INVALID)?;
        let data = &body["body"];
        if operation == "pending" && *data == json!({}) {
            return self.pending();
        }
        if !data.as_object().is_some_and(|o| o.len() == 1) {
            return Err(INVALID);
        }
        let id = Uuid::parse_str(&field(data, "id")?).map_err(|_| INVALID)?;
        let (owner, proposal, deadline) = {
            let mut items = self.items.lock().map_err(|_| FAILED)?;
            let item = items.get_mut(&id).ok_or(EXPIRED)?;
            let proposal = item.pending()?.clone();
            match operation {
                "audio" => {}
                "reject" => {
                    item.finish("rejected", &self.suggestions);
                    return Ok(json!({"ok":true}));
                }
                "approve" => {
                    if matches!(proposal, Proposal::Keep { .. }) && !item.audio_served {
                        return Err(INVALID);
                    }
                    // Consume the one permission before the first await.
                    item.status = "running";
                    item.display = Value::Null;
                }
                _ => return Err(INVALID),
            }
            (format!("transfer:{}", item.key), proposal, item.deadline)
        };
        let p = paths(state);
        if operation == "audio" {
            let wav = tokio::task::spawn_blocking(move || {
                let bytes = proposal.audio(&p, &owner)?;
                Ok::<_, Failure>(base64::engine::general_purpose::STANDARD.encode(bytes))
            })
            .await
            .map_err(|_| FAILED)??;
            let mut items = self.items.lock().map_err(|_| FAILED)?;
            let item = items.get_mut(&id).ok_or(EXPIRED)?;
            item.pending()?;
            item.audio_served = true;
            return Ok(json!({"wav":wav}));
        }
        let result = if let Proposal::Suggest { token, input } = proposal {
            match serde_json::from_value(input) {
                Ok(input) => {
                    let request = Request::Confirm { token, input };
                    tokio::time::timeout_at(
                        deadline.into(),
                        self.suggestions.run(state, &owner, request),
                    )
                    .await
                    .unwrap_or(Err(EXPIRED))
                }
                Err(_) => Err(INVALID),
            }
        } else {
            tokio::task::spawn_blocking(move || {
                if Instant::now() >= deadline {
                    return Err(EXPIRED);
                }
                proposal.commit(&p, &owner)
            })
            .await
            .unwrap_or(Err(FAILED))
        };
        let mut items = self.items.lock().map_err(|_| FAILED)?;
        let item = items
            .get_mut(&id)
            .filter(|i| i.status == "running" && i.deadline > Instant::now())
            .ok_or(EXPIRED)?;
        match result {
            Ok(answer) => {
                item.result = answer;
                item.finish("done", &self.suggestions);
                Ok(json!({"ok":true}))
            }
            Err(_) => {
                item.finish("failed", &self.suggestions);
                Err(FAILED)
            }
        }
    }
}

pub(crate) async fn author(
    State(state): State<AppState>,
    Extension(inbox): Extension<Inbox>,
    Json(body): Json<Value>,
) -> Response {
    response(inbox.author(&state, body).await)
}
