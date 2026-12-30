use super::*;
use crate::speech::acting_api::{capture::Access, CLIENT};
use std::sync::Weak;
use uuid::Uuid;

#[cfg(test)]
mod tests;

type ResultCode<T> = Result<T, &'static str>;
const TTL: Duration = Duration::from_secs(90);
const LIMIT: usize = 64;

#[derive(Clone, PartialEq, Deserialize, serde::Serialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub(crate) enum Intent {
    Stress { take: u32, start: usize, end: usize, literal: String, vowel: usize },
    Mandarin { take: u32, start: usize, end: usize, literal: String, pinyin: String },
    Ipa { start: usize, end: usize, literal: String },
}

impl Intent {
    fn preview(&self) -> Option<Value> {
        match self {
            Self::Stress { take, start, end, literal, vowel } => Some(json!({
                "take":take,"selection":{"start":start,"end":end,"literal":literal,"vowel":vowel}
            })),
            Self::Mandarin { take, start, end, literal, pinyin } => Some(json!({
                "take":take,"selection":{"start":start,"end":end,"literal":literal,"pinyin":pinyin}
            })),
            Self::Ipa { .. } => None,
        }
    }
}

pub(crate) enum Command {
    Propose { pid: String, bid: String, revision: u64, intent: Intent },
    Execute,
    Status,
    Cancel,
}

#[derive(Clone, Copy, PartialEq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
enum Phase { Pending, Allowed, Running, Ready, Rejected, Revoked, Expired, Stale, Failed }

#[derive(Clone)]
struct Inbox {
    pid: String,
    bid: String,
    rev: u64,
    headers: HeaderMap,
    access: Access,
    context: app::RequestContext,
    expires: Instant,
}

impl Inbox {
    async fn live(&self, state: &AppState) -> bool {
        self.context.clone().run(async { self.access.verify(state, &self.headers).is_ok() }).await
    }
}

struct Entry {
    decision: Uuid,
    display_code: String,
    id: Uuid,
    client: Uuid,
    owner: Inbox,
    intent: Intent,
    snapshot: Value,
    expires: Instant,
    progress: Mutex<Progress>,
}

struct Progress {
    phase: Phase,
    hints: bool,
    token: Option<Uuid>,
    result: Option<Value>,
}

#[derive(Default)]
struct Registry {
    inboxes: Vec<Inbox>,
    entries: Vec<Arc<Entry>>,
}

struct Service {
    state: AppState,
    plans: Plans,
    registry: Mutex<Registry>,
    #[cfg(test)]
    clock: Mutex<Option<Instant>>,
    #[cfg(test)]
    admission_gate: Mutex<Option<Arc<tokio::sync::Barrier>>>,
}

#[derive(Clone)]
pub(crate) struct Requests(Arc<Service>);

static SERVICES: Mutex<Vec<Weak<Service>>> = Mutex::new(Vec::new());

impl Requests {
    pub(crate) fn install(state: &AppState, plans: Plans) -> Self {
        let service = Arc::new(Service {
            state: state.clone(), plans, registry: Mutex::default(),
            #[cfg(test)]
            clock: Mutex::default(),
            #[cfg(test)]
            admission_gate: Mutex::default(),
        });
        let mut services = SERVICES.lock().expect("pronunciation registry");
        services.retain(|item| item.strong_count() > 0);
        services.push(Arc::downgrade(&service));
        Self(service)
    }
}

async fn decoded(response: Response) -> ResultCode<Value> {
    if !response.status().is_success() { return Err("unavailable"); }
    let bytes = axum::body::to_bytes(response.into_body(), 1024 * 1024).await.map_err(|_| "unavailable")?;
    serde_json::from_slice(&bytes).map_err(|_| "unavailable")
}

impl Service {
    fn now(&self) -> Instant {
        #[cfg(test)]
        if let Some(now) = *self.clock.lock().unwrap() { return now; }
        Instant::now()
    }

    async fn snapshot(&self, owner: &Inbox, intent: &Intent) -> ResultCode<Value> {
        if !owner.live(&self.state).await { return Err("expired"); }
        let state = self.state.clone();
        let target = owner.clone();
        let selection = intent.clone();
        let (dictionary, mut snapshot) = tokio::task::spawn_blocking(move || {
            let ws = &state.workspace;
            let Inbox { pid, bid, rev, .. } = &target;
            let dictionary = state.pronunciation_dictionary().map_err(|_| "unavailable")?;
            let snapshot = storage::with_snapshot_lock(ws, pid, false, |recovery| {
                if archive::card(ws, pid).is_some() || app::project_revision_at(&ws.join(pid))? != *rev {
                    return Err(PROJECT_CHANGED.into());
                }
                ipa_annotations::check_identity(ws, pid)?;
                let book = storage::load_snapshot(ws, pid, recovery)?;
                let (digest, writable) = ipa_annotations::target(&book, bid)?;
                if !writable { return Err("protected_block".into()); }
                let block = book.blocks().find(|block| block.id == *bid).ok_or("missing_block")?;
                if let Intent::Ipa { start, end, literal } = &selection {
                    if book.lang_of(block) != "ru" || start >= end || *end > block.text.chars().count()
                        || !block.text.chars().skip(*start).take(end - start).eq(literal.chars())
                    {
                        return Err("invalid_selection".into());
                    }
                }
                Ok(json!({"source":digest,"block":block,"voice":book.voice_of(block),
                    "models_epoch":crate::model_storage::movement_epoch(&state.repo_root),
                    "engine":book.engine_of(block),"dictionary":book.dictionary}))
            }).map_err(|_| "stale")?;
            Ok::<_, &'static str>((dictionary, snapshot))
        }).await.map_err(|_| "unavailable")??;
        snapshot["global"] = json!(dictionary);
        if let Some(body) = intent.preview() {
            // Preview tokens never cross from the scratch registry into an author or agent response.
            let scratch = Plans(Default::default(), self.plans.1.clone());
            let response = owner.context.clone().run(serve(self.state.clone(), (owner.pid.clone(), owner.bid.clone()),
                Some(owner.rev), owner.headers.clone(), Ok(body.to_string().into()), true, scratch.clone())).await;
            if !response.status().is_success() { return Err("stale"); }
            let plan = scratch.0.lock().map_err(|_| "unavailable")?.pop().ok_or("stale")?;
            if plan.snapshot["build"].is_null() { return Err("unavailable"); }
            snapshot["plan"] = plan.snapshot;
        }
        if !owner.live(&self.state).await { return Err("expired"); }
        Ok(snapshot)
    }

    async fn action(&self, row: &Entry, token: Uuid, operation: &str) -> ResultCode<Value> {
        let owner = &row.owner;
        let response = render::action(api::paths(&self.state), self.state.jobs.clone(), self.plans.clone(),
            "pronunciation-agent", owner.pid.clone(), owner.bid.clone(), owner.rev, token, operation).await?;
        decoded(response).await
    }

    async fn stop(&self, row: &Entry, phase: Phase) -> ResultCode<()> {
        let token = {
            let mut p = row.progress.lock().map_err(|_| "unavailable")?;
            if !matches!(p.phase, Phase::Pending | Phase::Allowed | Phase::Running | Phase::Ready) { return Ok(()); }
            p.phase = phase;
            p.result = None;
            p.token.take()
        };
        if let Some(token) = token { self.action(row, token, "cancel").await?; }
        Ok(())
    }

    async fn refresh(&self, row: &Entry) -> ResultCode<()> {
        let phase = row.progress.lock().map_err(|_| "unavailable")?.phase;
        if !matches!(phase, Phase::Pending | Phase::Allowed | Phase::Running | Phase::Ready) { return Ok(()); }
        if self.now() >= row.expires {
            return self.stop(row, Phase::Expired).await;
        }
        match self.snapshot(&row.owner, &row.intent).await {
            Err("expired") => self.stop(row, Phase::Expired).await,
            Ok(_) if self.now() >= row.expires => self.stop(row, Phase::Expired).await,
            Ok(current) if current == row.snapshot => Ok(()),
            Err("unavailable") => self.stop(row, Phase::Failed).await,
            _ => self.stop(row, Phase::Stale).await,
        }
    }

    // Preview construction can cross both writers. Pin both snapshots again at admission and disclosure.
    async fn checked<T: Send + 'static>(
        self: &Arc<Self>, row: &Arc<Entry>,
        transition: impl FnOnce(&Service, &Entry, &mut Progress) -> ResultCode<T> + Send + 'static,
    ) -> ResultCode<T> {
        self.refresh(row).await?;
        {
            let mut progress = row.progress.lock().map_err(|_| "unavailable")?;
            if !matches!(progress.phase, Phase::Pending | Phase::Allowed | Phase::Running | Phase::Ready) {
                return transition(self, row, &mut progress);
            }
        }
        let service = self.clone();
        let entry = row.clone();
        let outcome = row.owner.context.clone().run(async move {
            tokio::task::spawn_blocking(app::carry(move || {
                let state = &service.state;
                let owner = &entry.owner;
                state.with_pronunciation_dictionary(|dictionary| {
                    if json!(dictionary) != entry.snapshot["global"] { return Err(PROJECT_CHANGED.into()); }
                    // Lease commits acquire the revision writer while holding the lease registry.
                    owner.access.verify(state, &owner.headers).map_err(|_| "expired")?;
                    AppState::publish_at_revision(&state.workspace.join(&owner.pid), owner.rev, || {
                        let mut progress = entry.progress.lock().map_err(|_| "unavailable")?;
                        if service.now() >= entry.expires {
                            return Err("expired".into());
                        }
                        Ok(transition(&service, &entry, &mut progress))
                    })
                })
            })).await
        }).await.map_err(|_| "unavailable")?;
        match outcome {
            Ok(result) => result,
            Err(error) => {
                let phase = if error == "expired" { Phase::Expired }
                    else if error.starts_with(PROJECT_CHANGED) { Phase::Stale } else { Phase::Failed };
                self.stop(row, phase).await?;
                Err("request_changed")
            }
        }
    }

    async fn status(self: &Arc<Self>, row: &Arc<Entry>, author: bool) -> ResultCode<Value> {
        let token = {
            let p = row.progress.lock().map_err(|_| "unavailable")?;
            if p.phase == Phase::Running { p.token } else { None }
        };
        if let Some(token) = token {
            let phase = match self.action(row, token, "status").await {
                Ok(value) => match value["status"].as_str() {
                    Some("ready") => Phase::Ready,
                    Some("preview" | "queued" | "running") => Phase::Running,
                    Some("stale") => Phase::Stale,
                    _ => Phase::Failed,
                },
                Err(_) => Phase::Failed,
            };
            let mut p = row.progress.lock().map_err(|_| "unavailable")?;
            if p.phase == Phase::Running { p.phase = phase; }
        }
        self.checked(row, move |_, row, p| Ok(Self::reply(row, author, p))).await
    }

    fn reply(row: &Entry, author: bool, p: &Progress) -> Value {
        let request_id = if author { row.decision } else { row.id };
        let mut reply = json!({"request_id":request_id.to_string(),"display_code":row.display_code,
            "status":p.phase});
        if author && p.phase == Phase::Pending {
            reply["intent"] = json!(row.intent);
            if let Some(plan) = row.snapshot.get("plan") {
                reply["preview"] = json!({"engine_text":plan["engine_text"],"voice":plan["voice"],"model":plan["model"]});
            }
        }
        if p.phase == Phase::Ready { reply["result"] = json!(p.result); }
        reply
    }

    async fn execute(self: &Arc<Self>, row: &Arc<Entry>) -> ResultCode<()> {
        let admission = self.checked(row, |service, row, p| {
            if p.phase != Phase::Allowed { return Ok(None); }
            if let Some(plan) = row.snapshot.get("plan") {
                match service.plans.issue("pronunciation-agent".into(), plan.clone()) {
                    Ok(token) => p.token = Some(token),
                    Err(_) => {
                        p.phase = Phase::Failed;
                        return Ok(None);
                    }
                }
            }
            p.phase = Phase::Running;
            Ok(Some((p.token, p.hints)))
        }).await?;
        let Some((token, hints)) = admission else { return Ok(()); };
        if let Some(token) = token {
            #[cfg(test)]
            {
                let gate = self.admission_gate.lock().unwrap().take();
                if let Some(gate) = gate {
                    gate.wait().await;
                    gate.wait().await;
                }
            }
            // Cancellation sees the plan even before render::action has obtained its queue id.
            if self.action(row, token, "render").await.is_err() {
                self.stop(row, Phase::Failed).await?;
            }
        } else if let Intent::Ipa { start, end, literal } = &row.intent {
            let body = json!({"selection":{"start":start,"end":end,"source":literal},"include_local_stress_hints":hints});
            let owner = &row.owner;
            let response = owner.context.clone().run(api::ipa_suggestions(
                State(self.state.clone()), Path((owner.pid.clone(), owner.bid.clone())), Extension(Expected(Some(owner.rev))),
                owner.headers.clone(), #[cfg(test)] None, Ok(body.to_string().into())
            )).await;
            let result = decoded(response).await;
            self.refresh(row).await?;
            let mut p = row.progress.lock().map_err(|_| "unavailable")?;
            if p.phase == Phase::Running {
                match result {
                    Ok(value) => {
                        p.result = Some(json!({"selection":value["selection"],"pieces":value["pieces"]}));
                        p.phase = Phase::Ready;
                    }
                    Err(_) => p.phase = Phase::Failed,
                }
            }
        }
        Ok(())
    }
}

impl AppState {
    pub(crate) async fn pronunciation_agent(&self, id: Uuid, command: Command) -> ResultCode<Value> {
        let (Some(root), Some(client)) = CLIENT.try_with(Clone::clone).map_err(|_| "client_required")? else {
            return Err("client_required");
        };
        if root != self.repo_root || id.get_version_num() != 4 || client.get_version_num() != 4 {
            return Err("client_required");
        }
        let service = {
            let services = SERVICES.lock().map_err(|_| "unavailable")?;
            let mut matches = services.iter().filter_map(Weak::upgrade).filter(|service|
                Arc::ptr_eq(&service.state.sessions, &self.sessions) && service.state.workspace == self.workspace
                    && service.state.repo_root == root);
            let service = matches.next().ok_or("unavailable")?;
            if matches.next().is_some() { return Err("unavailable"); }
            service
        };
        let row = if let Command::Propose { pid, bid, revision, intent } = command {
            service.propose(client, id, &pid, &bid, revision, intent).await?
        } else {
            let row = service.registry.lock().map_err(|_| "unavailable")?.entries.iter()
                .find(|row| row.client == client && row.id == id).cloned().ok_or("unknown_request")?;
            match command {
                Command::Execute => {
                    let service = service.clone();
                    let attempt = row.clone();
                    tokio::spawn(async move { service.execute(&attempt).await }).await.map_err(|_| "unavailable")??;
                }
                Command::Cancel => service.stop(&row, Phase::Revoked).await?,
                Command::Status => {}
                Command::Propose { .. } => unreachable!(),
            }
            row
        };
        service.status(&row, false).await
    }
}

impl Service {
    async fn propose(
        self: &Arc<Self>, client: Uuid, id: Uuid, pid: &str, bid: &str, revision: u64, intent: Intent,
    ) -> ResultCode<Arc<Entry>> {
        if json!(intent).to_string().len() > 8192 { return Err("limit"); }
        let target = |item: &Inbox| item.pid == pid && item.bid == bid && item.rev == revision;
        let existing = |registry: &Registry| -> ResultCode<Option<Arc<Entry>>> {
            let row = registry.entries.iter().find(|row| row.id == id);
            if row.is_some_and(|row| row.client != client || !target(&row.owner) || row.intent != intent) {
                return Err("request_conflict");
            }
            Ok(row.cloned())
        };
        let inboxes = {
            let registry = self.registry.lock().map_err(|_| "unavailable")?;
            if let Some(row) = existing(&registry)? { return Ok(row); }
            registry.inboxes.iter().filter(|item| target(item) && item.expires > self.now())
                .cloned().collect::<Vec<_>>()
        };
        let mut owner = None;
        for inbox in inboxes {
            if inbox.live(&self.state).await && owner.replace(inbox).is_some() {
                return Err("ambiguous_editor");
            }
        }
        let owner = owner.ok_or("unknown_inbox")?;
        let snapshot = self.snapshot(&owner, &intent).await?;
        let mut registry = self.registry.lock().map_err(|_| "unavailable")?;
        if let Some(row) = existing(&registry)? { return Ok(row); }
        if registry.entries.len() >= LIMIT { return Err("requests_full"); }
        let row = Arc::new(Entry {
            id, client, owner, intent, snapshot, expires: self.now() + TTL, decision: Uuid::new_v4(),
            display_code: Uuid::new_v4().simple().to_string()[..8].to_owned(),
            progress: Mutex::new(Progress { phase: Phase::Pending, token: None, hints: false, result: None }),
        });
        registry.entries.push(row.clone());
        let weak = Arc::downgrade(self);
        let expires = row.expires;
        tokio::spawn(async move {
            tokio::time::sleep_until(expires.into()).await;
            if let Some(service) = weak.upgrade() {
                let row = service.registry.lock().expect("pronunciation registry").entries.iter()
                    .find(|row| row.id == id).cloned();
                if let Some(row) = row {
                    if service.stop(&row, Phase::Expired).await.is_err() {
                        tracing::warn!("pronunciation cancellation failed");
                    }
                }
            }
            tokio::time::sleep(TTL).await;
            if let Some(service) = weak.upgrade() {
                let mut registry = service.registry.lock().expect("pronunciation registry");
                registry.entries.retain(|row| row.id != id);
                registry.inboxes.retain(|item| item.expires > Instant::now());
            }
        });
        Ok(row)
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Decision {
    request_id: String,
    intent: Intent,
    #[serde(default)]
    include_local_stress_hints: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Lookup { request_id: String }

pub(crate) async fn owner(
    Path((pid, bid)): Path<(String, String)>, Extension(requests): Extension<Requests>,
    Extension(Expected(rev)): Extension<Expected>, route: axum::extract::MatchedPath, headers: HeaderMap, body: Body,
) -> Result<Response, Response> {
    let service = requests.0;
    let state = &service.state;
    let bad = || refuse(StatusCode::BAD_REQUEST, "bad_request", "request");
    let denied = || refuse(StatusCode::FORBIDDEN, "acting_forbidden", "editor");
    let unavailable = |_| refuse(StatusCode::SERVICE_UNAVAILABLE, "unavailable", "request");
    let conflict = || refuse(StatusCode::CONFLICT, "request_conflict", "request");
    let rev = rev.ok_or_else(bad)?;
    if app::current_actor() != "window:main" { return Err(denied()); }
    let access = Access::bind(state, &headers, pid.clone(), rev, bid.clone(), None).map_err(|_| denied())?;
    if app::project_revision_at(&state.workspace.join(&pid)).map_err(|_| conflict())? != rev {
        return Err(refuse(StatusCode::CONFLICT, PROJECT_CHANGED, "revision"));
    }
    let bytes = body.map_err(|_| bad())?;
    if bytes.trim_ascii_start().first() != Some(&b'{') { return Err(bad()); }
    let operation = route.as_str().rsplit('/').next().ok_or_else(bad)?;
    let matches = |item: &Inbox| item.pid == pid && item.bid == bid && item.rev == rev
        && item.headers["x-acting-nonce"] == headers["x-acting-nonce"];
    let reply = if operation == "pending" {
        if serde_json::from_slice::<Value>(&bytes).map_err(|_| bad())? != json!({}) { return Err(bad()); }
        let rows = {
            let mut registry = service.registry.lock().map_err(|_| conflict())?;
            let now = service.now();
            registry.inboxes.retain(|item| item.expires > now);
            if let Some(item) = registry.inboxes.iter_mut().find(|item| matches(item)) {
                item.expires = now + TTL;
            } else {
                if registry.inboxes.len() >= LIMIT { return Err(conflict()); }
                let mut credentials = HeaderMap::new();
                for key in ["x-speech-window", "x-acting-nonce", "x-acting-editor"] {
                    credentials.insert(key, headers[key].clone());
                }
                registry.inboxes.push(Inbox {
                    pid: pid.clone(), bid: bid.clone(), rev, access: access.clone(), headers: credentials,
                    context: app::RequestContext::new(app::current_actor(), Some(rev)), expires: now + TTL,
                });
            }
            registry.entries.iter().filter(|row| matches(&row.owner)).cloned().collect::<Vec<_>>()
        };
        let mut pending = Vec::new();
        for row in rows {
            let status = service.status(&row, true).await.map_err(unavailable)?;
            if status["status"] == "pending" { pending.push(status); }
        }
        json!({"pending":pending})
    } else {
        let (id, approval) = if operation == "allow" {
            let decision: Decision = serde_json::from_slice(&bytes).map_err(|_| bad())?;
            (decision.request_id, Some((decision.intent, decision.include_local_stress_hints)))
        } else {
            let lookup: Lookup = serde_json::from_slice(&bytes).map_err(|_| bad())?;
            (lookup.request_id, None)
        };
        let row = service.registry.lock().map_err(|_| conflict())?.entries.iter()
            .find(|row| row.decision.to_string() == id && matches(&row.owner)).cloned().ok_or_else(denied)?;
        match operation {
            "allow" => {
                let (intent, hints) = approval.ok_or_else(bad)?;
                if row.intent != intent || (hints && !matches!(intent, Intent::Ipa { .. })) { return Err(conflict()); }
                service.checked(&row, move |_, _, progress| {
                    if progress.phase != Phase::Pending { return Err("request_conflict"); }
                    progress.phase = Phase::Allowed;
                    progress.hints = hints;
                    Ok(())
                }).await.map_err(|_| conflict())?;
            }
            "reject" => {
                let mut progress = row.progress.lock().map_err(|_| conflict())?;
                if progress.phase != Phase::Pending || row.expires <= service.now() { return Err(conflict()); }
                progress.phase = Phase::Rejected;
            }
            "revoke" => service.stop(&row, Phase::Revoked).await.map_err(unavailable)?,
            "owner-status" => {}
            _ => return Err(bad()),
        }
        service.status(&row, true).await.map_err(unavailable)?
    };
    access.verify(state, &headers).map_err(|_| denied())?;
    Ok(([("cache-control", "private, no-store")], Json(reply)).into_response())
}
