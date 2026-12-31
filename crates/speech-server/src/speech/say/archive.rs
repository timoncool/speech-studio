use std::fs;
use std::io::ErrorKind;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use axum::extract::{Path as AxPath, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::app::{joined, refuse};
use crate::jobs::JobQueue;
use crate::platform::fs::write_atomic;
use crate::speech::{self, project as sp, storage::with_project_lock};
use crate::AppState;
use super::played;

const FILE: &str = ".live-session.json";
const LEGACY_KEYS: [&str; 7] = ["version", "origin", "session", "created_at", "ended_at", "status", "pinned"];
const METADATA_KEYS: [&str; 4] = ["retention", "expires_at", "revision", "generation"];
const MARKER_KEYS: [&str; 11] = [
    "version",
    "origin",
    "session",
    "created_at",
    "ended_at",
    "status",
    "pinned",
    "retention",
    "expires_at",
    "revision",
    "generation",
];

mod policy;
pub(crate) mod retention;
pub(in crate::speech) use policy::live_block;

#[cfg(test)]
pub(in crate::speech) use policy::test_clock;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(in crate::speech) enum TargetError {
    NoLive,
    Busy,
    Changed,
    Failed(String),
}

#[derive(Clone, Copy)]
pub(in crate::speech) enum Scope {
    Library,
    Live,
    All,
}

impl Scope {
    pub(in crate::speech) fn parse(query: &[(String, String)], default: Self) -> Result<Self, Response> {
        let mut values = query.iter().filter(|(name, _)| name == "scope").map(|(_, value)| value.as_str());
        match (values.next(), values.next()) {
            (None, _) => Ok(default),
            (Some("library"), None) => Ok(Self::Library),
            (Some("live"), None) => Ok(Self::Live),
            (Some("all"), None) => Ok(Self::All),
            _ => Err(crate::app::refuse(StatusCode::BAD_REQUEST, "bad_scope", "expected one scope: library, live or all")),
        }
    }

    pub(in crate::speech) fn includes(self, live: bool) -> bool {
        match self {
            Self::Library => !live,
            Self::Live => live,
            Self::All => true,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Status {
    Open,
    Ended,
    Stopped,
    Failed,
}

#[derive(Clone)]
struct Marker {
    ownership: Option<retention::Ownership>,
    version: u8,
    origin: String,
    session: String,
    created_at: u64,
    ended_at: Option<u64>,
    status: Status,
    pinned: bool,
    retention: policy::Retention,
    expires_at: Option<u64>,
    revision: String,
    generation: String,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct MarkerFile {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    ownership: Option<retention::Ownership>,
    version: u8,
    origin: String,
    session: String,
    created_at: u64,
    ended_at: Option<u64>,
    status: Status,
    pinned: bool,
    retention: policy::Retention,
    expires_at: Option<u64>,
    revision: String,
    generation: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct LegacyMarker {
    version: u8,
    origin: String,
    session: String,
    created_at: u64,
    ended_at: Option<u64>,
    status: Status,
    pinned: bool,
}

fn exact_keys(object: &serde_json::Map<String, Value>, keys: &[&str]) -> bool {
    object.len() == keys.len() && keys.iter().all(|key| object.contains_key(*key))
}

fn valid_marker_token(value: &str, max: usize) -> bool {
    !value.is_empty()
        && value.len() <= max
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b':'))
}

fn next_revision(current: &str) -> Result<String, String> {
    let next = current
        .parse::<u64>()
        .ok()
        .and_then(|value| value.checked_add(1))
        .ok_or_else(|| format!("invalid Live marker revision {current:?}"))?;
    Ok(next.to_string())
}

fn legacy_generation(pid: &str, created_at: u64) -> String {
    format!("legacy:{pid}:{created_at}")
}

impl Marker {
    fn parse(bytes: &[u8]) -> Result<Self, String> {
        let value: Value = serde_json::from_slice(bytes).map_err(|error| error.to_string())?;
        let object = value.as_object().ok_or("Live marker is not an object")?;
        let has_metadata = METADATA_KEYS.iter().any(|key| object.contains_key(*key));
        if has_metadata {
            if !exact_keys(object, &MARKER_KEYS) && !(object.len() == MARKER_KEYS.len() + 1
                && object.get("ownership").is_some_and(Value::is_object)
                && MARKER_KEYS.iter().all(|key| object.contains_key(*key))) {
                return Err("invalid Live marker fields".into());
            }
            let file: MarkerFile = serde_json::from_slice(bytes).map_err(|error| error.to_string())?;
            Ok(Self {
                ownership: file.ownership,
                version: file.version,
                origin: file.origin,
                session: file.session,
                created_at: file.created_at,
                ended_at: file.ended_at,
                status: file.status,
                pinned: file.pinned,
                retention: file.retention,
                expires_at: file.expires_at,
                revision: file.revision,
                generation: file.generation,
            })
        } else {
            if !exact_keys(object, &LEGACY_KEYS) {
                return Err("invalid Live marker fields".into());
            }
            let legacy: LegacyMarker = serde_json::from_value(value).map_err(|error| error.to_string())?;
            Ok(Self {
                ownership: None,
                version: legacy.version,
                origin: legacy.origin,
                session: legacy.session.clone(),
                created_at: legacy.created_at,
                ended_at: legacy.ended_at,
                status: legacy.status,
                pinned: legacy.pinned,
                retention: policy::Retention::Keep,
                expires_at: None,
                revision: "0".into(),
                generation: legacy_generation(&legacy.session, legacy.created_at),
            })
        }
    }

    fn validate(&self, pid: &str) -> Result<(), String> {
        let now = policy::now();
        if self.version != 1 || self.origin != "say" || self.session != pid
            || self.created_at == 0 || self.created_at > now
            || (self.status == Status::Open) != self.ended_at.is_none()
            || self.ended_at.is_some_and(|end| end < self.created_at || end > now)
            || !valid_marker_token(&self.revision, 64)
            || !valid_marker_token(&self.generation, 128)
            || (self.status == Status::Open && self.expires_at.is_some())
            || (self.retention == policy::Retention::Keep && self.expires_at.is_some())
        {
            return Err("invalid Live marker identity, times or metadata".into());
        }
        if let (Some(end), Some(expires)) = (self.ended_at, self.expires_at) {
            let expected = self
                .retention
                .expires_at(end)
                .ok_or("invalid Live marker expiry")?;
            if expires != expected {
                return Err("invalid Live marker expiry".into());
            }
        }
        Ok(())
    }

    fn read(workspace: &Path, pid: &str) -> Result<Option<Self>, String> {
        if !sp::is_pid(pid) {
            return Err(format!("bad project id {pid}"));
        }
        let path = workspace.join(pid).join(FILE);
        let meta = match fs::symlink_metadata(&path) {
            Ok(meta) => meta,
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error.to_string()),
        };
        if !meta.is_file() || meta.len() > 1024 * 1024 || !fs::symlink_metadata(workspace.join(pid)).map_err(|e| e.to_string())?.is_dir() {
            return Err("invalid Live marker path or size".into());
        }
        let bytes = fs::read(&path).map_err(|e| e.to_string())?;
        let marker = Self::parse(&bytes)?;
        if bytes.len() > 4096 && marker.ownership.is_none() {
            return Err("invalid Live marker size".into());
        }
        marker.validate(pid)?;
        Ok(Some(marker))
    }

    fn encoded(&self) -> Result<Vec<u8>, String> {
        let file = MarkerFile {
            ownership: self.ownership.clone(),
            version: self.version,
            origin: self.origin.clone(),
            session: self.session.clone(),
            created_at: self.created_at,
            ended_at: self.ended_at,
            status: self.status,
            pinned: self.pinned,
            retention: self.retention,
            expires_at: self.expires_at,
            revision: self.revision.clone(),
            generation: self.generation.clone(),
        };
        serde_json::to_vec(&file).map_err(|e| e.to_string())
    }

    fn write(&self, workspace: &Path) -> Result<(), String> {
        write_atomic(&workspace.join(&self.session).join(FILE), &self.encoded()?)
    }
}

fn activity_busy_sync(workspace: &Path, marker: &Marker, pid: &str) -> bool {
    if marker.pinned {
        return false;
    }
    marker.status == Status::Open
        || policy::guard_state(workspace, pid).leases > 0
        || super::sessions().contains_key(pid)
        || speech::jobs::voicing(pid)
        || speech::live::aired_blocks()
            .iter()
            .any(|aired| aired.project == pid && aired.to > Instant::now())
}

fn card_busy(workspace: &Path, marker: &Marker, pid: &str) -> bool {
    activity_busy_sync(workspace, marker, pid) || policy::guard_state(workspace, pid).reservation
}

fn live_card(workspace: &Path, marker: &Marker) -> Value {
    json!({
        "session": marker.session,
        "created_at": marker.created_at,
        "ended_at": marker.ended_at,
        "retention": marker.retention,
        "expires_at": marker.expires_at,
        "revision": marker.revision,
        "busy": card_busy(workspace, marker, &marker.session),
    })
}

// Called inside read_snapshot. Unverified provenance never hides an ordinary project.
pub(in crate::speech) fn card(workspace: &Path, pid: &str) -> Option<Value> {
    match Marker::read(workspace, pid) {
        Ok(marker) => marker.filter(|marker| !marker.pinned).map(|marker| live_card(workspace, &marker)),
        Err(error) => {
            tracing::warn!("say: ignoring {pid}/{FILE}: {error}");
            None
        }
    }
}

pub(super) fn create(workspace: &Path, pid: &str, project: &sp::SpeechProject) -> Result<Arc<Activity>, String> {
    if !sp::is_pid(pid) {
        return Err(format!("bad project id {pid}"));
    }
    speech::validate(project)?;
    let selection = policy::read(workspace).map_err(|error| format!("Live archive policy: {error}"))?;
    let marker = Marker {
        ownership: if selection.retention == policy::Retention::Keep {
            None
        } else {
            Some(retention::Ownership::new(workspace)?)
        },
        version: 1,
        origin: "say".into(),
        session: pid.into(),
        created_at: policy::now(),
        ended_at: None,
        status: Status::Open,
        pinned: false,
        retention: selection.retention,
        expires_at: None,
        revision: "0".into(),
        generation: uuid::Uuid::new_v4().simple().to_string(),
    };
    let dir = workspace.join(pid);
    fs::create_dir(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    if let Err(error) = marker.write(workspace) {
        return match fs::remove_dir(&dir) {
            Ok(()) => Err(error),
            Err(e) => Err(format!("{error}; {}: {e}", dir.display())),
        };
    }
    let tracking = retention::track(&dir, &marker);
    if let Err(error) = speech::save(workspace, pid, project) {
        let cleanup = with_project_lock(workspace, pid, || {
            let saved = Marker::read(workspace, pid)?.ok_or("missing Live marker")?;
            if saved.created_at != marker.created_at || saved.status != Status::Open || saved.pinned {
                return Err("Live marker changed during creation".into());
            }
            fs::remove_file(dir.join(FILE)).map_err(|e| e.to_string())?;
            fs::remove_dir(&dir).map_err(|e| format!("{}: {e}", dir.display()))
        });
        return match cleanup {
            Ok(()) => Err(error),
            Err(e) => Err(format!("{error}; Live cleanup failed: {e}")),
        };
    }
    let playback = policy::init_session(workspace, pid, marker.generation);
    Ok(Arc::new(Activity { created_at: marker.created_at, outcome: Mutex::new(Status::Ended), playback, tracking }))
}

pub(super) fn playback_state(workspace: &Path, pid: &str) -> Result<Option<Arc<played::Session>>, String> {
    let Some(session) = policy::playback(workspace, pid) else { return Ok(None) };
    Ok(Marker::read(workspace, pid)?
        .filter(|marker| !marker.pinned && marker.generation == session.generation)
        .map(|_| session))
}

// Each accepted batch owns a reference from the session lock through enqueue and
// its terminal job observer. Removing the input session alone cannot end playback.
pub(super) struct Activity {
    tracking: Option<retention::Tracking>,
    created_at: u64,
    outcome: Mutex<Status>,
    pub(super) playback: Arc<played::Session>,
}

impl Activity {
    pub(super) fn failed(&self) {
        let mut outcome = self.outcome.lock().unwrap_or_else(|p| p.into_inner());
        if *outcome != Status::Stopped {
            *outcome = Status::Failed;
        }
    }

    pub(super) fn stopped(&self) {
        *self.outcome.lock().unwrap_or_else(|p| p.into_inner()) = Status::Stopped;
    }

    fn try_finish(&self, workspace: &Path, pid: &str) -> Result<bool, String> {
        with_project_lock(workspace, pid, || {
            crate::app::project_revision_at(&workspace.join(pid))?;
            let mut marker = Marker::read(workspace, pid)?.ok_or("missing Live marker")?;
            if marker.created_at != self.created_at || marker.generation != self.playback.generation {
                return Err("Live session changed".into());
            }
            if marker.ended_at.is_some() {
                return Ok(true);
            }
            if marker.pinned {
                return Err("Live session is already pinned".into());
            }
            let reservation = match policy::reserve(workspace, pid, &marker.generation, policy::Target::Close) {
                Ok(reservation) => reservation,
                Err(policy::ReserveError::Busy) => return Ok(false),
            };
            let now = policy::now();
            let ended_at = now.max(marker.created_at);
            let expires_at = if now < marker.created_at {
                None
            } else {
                marker.retention.expires_at(ended_at)
            };
            marker.status = *self.outcome.lock().unwrap_or_else(|p| p.into_inner());
            marker.ended_at = Some(ended_at);
            marker.expires_at = expires_at;
            marker.revision = next_revision(&marker.revision)?;
            if let Some(tracking) = &self.tracking {
                marker.ownership = tracking.finish(workspace, &marker, &self.playback);
            }
            let mut encoded = marker.encoded()?;
            if encoded.len() > 1024 * 1024 {
                tracing::warn!("Live retention: inventory too large");
                marker.ownership = None;
                encoded = marker.encoded()?;
            }
            write_atomic(&workspace.join(pid).join(FILE), &encoded)?;
            reservation.commit();
            if self.tracking.is_some() && marker.ownership.is_some() {
                match retention::seal(workspace, pid, &encoded) {
                    Ok(()) => retention::WAKE.notify_one(),
                    Err(_) => tracing::warn!("Live retention: unsealed"),
                }
            }
            Ok(true)
        })
    }

    pub(super) async fn close(self: Arc<Self>, workspace: &Path, pid: &str, queue: &JobQueue) -> Result<(), String> {
        if Arc::strong_count(&self) == 1 && !session_runtime_busy(workspace, queue, pid).await {
            if self.try_finish(workspace, pid)? {
                return Ok(());
            }
        }
        let (workspace, pid, queue) = (workspace.to_owned(), pid.to_owned(), queue.clone());
        tokio::spawn(async move {
            while Arc::strong_count(&self) > 1 || session_runtime_busy(&workspace, &queue, &pid).await {
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
            loop {
                match self.try_finish(&workspace, &pid) {
                    Ok(true) => break,
                    Ok(false) => tokio::time::sleep(Duration::from_millis(100)).await,
                    Err(error) => {
                        tracing::error!("say: cannot close {pid}: {error}");
                        break;
                    }
                }
            }
        });
        Ok(())
    }
}

async fn session_runtime_busy(workspace: &Path, queue: &JobQueue, pid: &str) -> bool {
    let open = super::sessions().contains_key(pid);
    open
        || policy::guard_state(workspace, pid).busy()
        || queue.active_for(pid).await.is_some()
        || speech::jobs::voicing(pid)
        || speech::live::aired_blocks().iter().any(|a| a.project == pid && a.to > Instant::now())
}

async fn target_activity_busy(workspace: &Path, queue: &JobQueue, pid: &str) -> bool {
    let marker = match Marker::read(workspace, pid) {
        Ok(Some(marker)) if !marker.pinned => marker,
        _ => return true,
    };
    activity_busy_sync(workspace, &marker, pid) || queue.active_for(pid).await.is_some()
}

pub(in crate::speech) async fn busy(workspace: &Path, queue: &JobQueue, pid: &str) -> bool {
    let marker = match Marker::read(workspace, pid) {
        Ok(Some(marker)) if !marker.pinned => marker,
        Ok(Some(_)) => return policy::guard_state(workspace, pid).reservation,
        Ok(None) => return policy::guard_state(workspace, pid).busy(),
        Err(_) => return true,
    };
    activity_busy_sync(workspace, &marker, pid)
        || policy::guard_state(workspace, pid).reservation
        || queue.active_for(pid).await.is_some()
}

pub(in crate::speech) async fn cleanup_allowed(workspace: &Path, queue: &JobQueue, pid: &str) -> bool {
    let marker = match Marker::read(workspace, pid) {
        Ok(Some(marker)) if !marker.pinned => marker,
        _ => return false,
    };
    if marker.status == Status::Open {
        return false;
    }
    let guard = policy::guard_state(workspace, pid);
    if !guard.known || guard.busy() || guard.playback_uncertain() {
        return false;
    }
    let Some(expires_at) = marker.expires_at else {
        return false;
    };
    if policy::now() < expires_at || activity_busy_sync(workspace, &marker, pid) {
        return false;
    }
    queue.active_for(pid).await.is_none()
}

pub(in crate::speech) fn target_error_response(error: TargetError) -> Response {
    match error {
        TargetError::NoLive => refuse(StatusCode::NOT_FOUND, "no_live_session", "no confirmed Live session"),
        TargetError::Busy => refuse(StatusCode::CONFLICT, "say_archive_busy", t!("say-archive-busy")),
        TargetError::Changed => refuse(
            StatusCode::CONFLICT,
            "archive_changed",
            "the Live session changed; reload it and try again",
        ),
        TargetError::Failed(error) => refuse(StatusCode::INTERNAL_SERVER_ERROR, "archive_failed", error),
    }
}

fn authorize_window(headers: &HeaderMap) -> Result<String, Response> {
    let denied = || refuse(StatusCode::FORBIDDEN, "say_archive_window_only", "window");
    if crate::app::agent::by_agent(headers) {
        return Err(denied());
    }
    let mut values = headers.get_all("x-speech-window").iter();
    let Some(value) = values.next() else {
        return Err(denied());
    };
    if values.next().is_some() {
        return Err(denied());
    }
    let window = value
        .to_str()
        .ok()
        .filter(|window| {
            !window.is_empty()
                && window.len() <= 64
                && window
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
        })
        .ok_or_else(denied)?;
    Ok(window.to_string())
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PolicyRequest {
    revision: String,
    retention: policy::Retention,
}

#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "lowercase", deny_unknown_fields)]
enum LeaseOp {
    Acquire { kind: policy::LeaseKind },
    Renew { lease: String },
    Release { lease: String },
    Played { lease: String, block: String, attempt: u64, from: usize, to: usize, end: played::End },
}

pub(crate) async fn archive_policy_get(State(st): State<AppState>, headers: HeaderMap) -> Response {
    if let Err(response) = authorize_window(&headers) {
        return response;
    }
    let workspace = st.workspace.clone();
    match joined(tokio::task::spawn_blocking(move || policy::read(&workspace)).await) {
        Ok(Ok(policy)) => Json(policy).into_response(),
        Ok(Err(error)) => refuse(StatusCode::INTERNAL_SERVER_ERROR, "archive_policy_invalid", error),
        Err(response) => response,
    }
}

pub(crate) async fn archive_policy_put(
    State(st): State<AppState>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Response {
    if let Err(response) = authorize_window(&headers) {
        return response;
    }
    let request: PolicyRequest = match serde_json::from_value(body) {
        Ok(request) => request,
        Err(error) => return refuse(StatusCode::BAD_REQUEST, "bad_policy", error.to_string()),
    };
    if request.revision.is_empty() || request.revision.len() > 64 {
        return refuse(StatusCode::BAD_REQUEST, "bad_policy", "invalid policy revision");
    }
    let workspace = st.workspace.clone();
    let revision = request.revision;
    let retention = request.retention;
    match joined(
        tokio::task::spawn_blocking(move || policy::update(&workspace, &revision, retention)).await,
    ) {
        Ok(Ok(policy)) => Json(policy).into_response(),
        Ok(Err(policy::PolicyError::Changed)) => refuse(
            StatusCode::CONFLICT,
            "archive_policy_changed",
            "the retention policy changed; reload it and try again",
        ),
        Ok(Err(policy::PolicyError::Invalid(error))) => {
            refuse(StatusCode::INTERNAL_SERVER_ERROR, "archive_policy_invalid", error)
        }
        Ok(Err(policy::PolicyError::Write(error))) => {
            refuse(StatusCode::INTERNAL_SERVER_ERROR, "archive_policy_failed", error)
        }
        Err(response) => response,
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PromoteRequest {
    revision: String,
}

fn promote_marker(workspace: &Path, pid: &str, revision: &str, generation: &str) -> Result<(), TargetError> {
    let result = with_project_lock(workspace, pid, || -> Result<Result<(), TargetError>, String> {
        crate::app::project_revision_at(&workspace.join(pid))?;
        let mut marker = match Marker::read(workspace, pid) {
            Ok(Some(marker)) if !marker.pinned => marker,
            Ok(_) | Err(_) => return Ok(Err(TargetError::NoLive)),
        };
        if marker.generation != generation {
            return Ok(Err(TargetError::NoLive));
        }
        if marker.revision != revision {
            return Ok(Err(TargetError::Changed));
        }
        if marker.status == Status::Open || activity_busy_sync(workspace, &marker, pid) {
            return Ok(Err(TargetError::Busy));
        }
        marker.pinned = true;
        marker.revision = next_revision(&marker.revision)?;
        marker.write(workspace)?;
        Ok(Ok(()))
    });
    match result {
        Ok(Ok(())) => Ok(()),
        Ok(Err(error)) => Err(error),
        Err(error) if error.starts_with(crate::app::PROJECT_CHANGED) => Err(TargetError::Busy),
        Err(error) => Err(TargetError::Failed(error)),
    }
}

pub(crate) async fn archive_promote(
    State(st): State<AppState>,
    AxPath(pid): AxPath<String>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Response {
    if let Err(response) = authorize_window(&headers) {
        return response;
    }
    if !sp::is_pid(&pid) {
        return target_error_response(TargetError::NoLive);
    }
    let request: PromoteRequest = match serde_json::from_value(body) {
        Ok(request) => request,
        Err(error) => return refuse(StatusCode::BAD_REQUEST, "bad_promote", error.to_string()),
    };
    if request.revision.is_empty() || request.revision.len() > 64 {
        return refuse(StatusCode::BAD_REQUEST, "bad_promote", "invalid Live revision");
    }
    let workspace = st.workspace.clone();
    let read_pid = pid.clone();
    let read_workspace = workspace.clone();
    let marker = match joined(
        tokio::task::spawn_blocking(move || Marker::read(&read_workspace, &read_pid)).await,
    ) {
        Ok(Ok(Some(marker))) if !marker.pinned => marker,
        Ok(Ok(_)) => return target_error_response(TargetError::NoLive),
        Ok(Err(error)) => return refuse(StatusCode::NOT_FOUND, "no_live_session", error),
        Err(response) => return response,
    };
    if marker.revision != request.revision {
        return target_error_response(TargetError::Changed);
    }
    let reservation =
        match policy::reserve(&workspace, &pid, &marker.generation, policy::Target::Promote) {
            Ok(reservation) => reservation,
            Err(policy::ReserveError::Busy) => return target_error_response(TargetError::Busy),
        };
    if target_activity_busy(&workspace, &st.jobs, &pid).await {
        return target_error_response(TargetError::Busy);
    }
    let generation = reservation.generation().to_string();
    let promote_workspace = workspace.clone();
    let promote_pid = pid.clone();
    let revision = request.revision;
    let result = joined(
        tokio::task::spawn_blocking(move || {
            promote_marker(&promote_workspace, &promote_pid, &revision, &generation)
        })
        .await,
    );
    match result {
        Ok(Ok(())) => {
            if !reservation.is_active() {
                return target_error_response(TargetError::Busy);
            }
            reservation.commit();
            let by = crate::app::current_actor();
            crate::app::publish(json!({ "changed": "projects", "pid": pid, "by": by }));
            Json(json!({ "pid": pid, "promoted": true })).into_response()
        }
        Ok(Err(error)) => target_error_response(error),
        Err(response) => response,
    }
}

fn lease_request(body: Value) -> Result<LeaseOp, String> {
    let op: LeaseOp = serde_json::from_value(body).map_err(|error| error.to_string())?;
    if let LeaseOp::Played { block, attempt, from, to, .. } = &op {
        if !valid_marker_token(block, 128) || *attempt == 0 || from > to {
            return Err("invalid playback range or identity".into());
        }
    }
    Ok(op)
}

pub(crate) async fn archive_lease(
    State(st): State<AppState>,
    AxPath(pid): AxPath<String>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Response {
    let window = match authorize_window(&headers) {
        Ok(window) => window,
        Err(response) => return response,
    };
    if !sp::is_pid(&pid) {
        return target_error_response(TargetError::NoLive);
    }
    let op = match lease_request(body) {
        Ok(request) => request,
        Err(error) => return refuse(StatusCode::BAD_REQUEST, "bad_lease", error),
    };
    if let LeaseOp::Renew { lease: token } | LeaseOp::Release { lease: token } | LeaseOp::Played { lease: token, .. } = &op {
        if token.is_empty()
            || token.len() > 128
            || !token
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
        {
            return target_error_response(TargetError::NoLive);
        }
    }
    let read_workspace = st.workspace.clone();
    let read_pid = pid.clone();
    let marker = match joined(
        tokio::task::spawn_blocking(move || Marker::read(&read_workspace, &read_pid)).await,
    ) {
        Ok(Ok(Some(marker))) if !marker.pinned => marker,
        Ok(Ok(_)) => return target_error_response(TargetError::NoLive),
        Ok(Err(_)) => return target_error_response(TargetError::NoLive),
        Err(response) => return response,
    };
    let workspace = st.workspace;
    match op {
        LeaseOp::Acquire { kind } => {
            match retention::acquire(&workspace, &marker, &window, kind) {
                Ok(lease) => Json(json!({ "lease": lease })).into_response(),
                Err(error) => target_error_response(error),
            }
        }
        LeaseOp::Renew { lease: token } => {
            match policy::renew(&workspace, &pid, &marker.generation, &window, &token) {
                Ok(()) => Json(json!({ "ok": true })).into_response(),
                Err(policy::LeaseError::NotFound) => target_error_response(TargetError::NoLive),
            }
        }
        LeaseOp::Release { lease: token } => {
            match policy::release(&workspace, &pid, &marker.generation, &window, &token) {
                Ok(()) => {
                    if let Err(error) = retention::released(&workspace, &marker, &token) {
                        return target_error_response(error);
                    }
                    Json(json!({ "ok": true })).into_response()
                }
                Err(policy::LeaseError::NotFound) => target_error_response(TargetError::NoLive),
            }
        }
        LeaseOp::Played { lease, block, attempt, from, to, end } => {
            if marker.status != Status::Open {
                return target_error_response(TargetError::NoLive);
            }
            let root = workspace.clone();
            let session = pid.clone();
            let project = match joined(tokio::task::spawn_blocking(move || speech::load(&root, &session)).await) {
                Ok(Ok(project)) => project,
                Ok(Err(error)) => return target_error_response(TargetError::Failed(error)),
                Err(response) => return response,
            };
            let Some(phrase) = project.blocks().find(|b| b.id == block) else {
                return target_error_response(TargetError::NoLive);
            };
            let receipt = played::Receipt { attempt, from, to, end };
            match policy::played(&workspace, &pid, &marker.generation, &window, &lease, phrase, receipt) {
                Some(played) => Json(json!({ "ok": true, "played": played })).into_response(),
                None => target_error_response(TargetError::NoLive),
            }
        }
    }
}

pub(in crate::speech) async fn reserve_manual_delete(
    workspace: &Path,
    queue: &JobQueue,
    pid: &str,
) -> Result<Option<policy::Reservation>, TargetError> {
    let marker = match Marker::read(workspace, pid) {
        Ok(Some(marker)) if !marker.pinned => marker,
        _ => return Ok(None),
    };
    if marker.status == Status::Open {
        return Err(TargetError::Busy);
    }
    let reservation = policy::reserve(workspace, pid, &marker.generation, policy::Target::Delete)
        .map_err(|_| TargetError::Busy)?;
    if target_activity_busy(workspace, queue, pid).await {
        return Err(TargetError::Busy);
    }
    Ok(Some(reservation))
}

pub(in crate::speech) fn manual_delete_locked<T>(
    workspace: &Path,
    pid: &str,
    reservation: Option<&policy::Reservation>,
    delete: impl FnOnce() -> Result<T, String>,
) -> Result<Result<T, TargetError>, String> {
    let Some(reservation) = reservation else {
        return delete().map(Ok);
    };
    if !reservation.is_active() || reservation.target() != policy::Target::Delete {
        return Ok(Err(TargetError::Busy));
    }
    let mut marker = match Marker::read(workspace, pid) {
        Ok(Some(marker)) if !marker.pinned && marker.generation == reservation.generation() => marker,
        _ => return Ok(Err(TargetError::NoLive)),
    };
    if marker.status == Status::Open || activity_busy_sync(workspace, &marker, pid) {
        return Ok(Err(TargetError::Busy));
    }
    let path = workspace.join(pid).join(FILE);
    let original = fs::read(&path).map_err(|error| format!("{}: {error}", path.display()))?;
    marker.pinned = true;
    marker.revision = next_revision(&marker.revision)?;
    marker.write(workspace)?;
    match delete() {
        Ok(value) => Ok(Ok(value)),
        Err(error) => match write_atomic(&path, &original) {
            Ok(()) => Err(error),
            Err(rollback) => Err(format!("{error}; Live marker rollback failed: {rollback}")),
        },
    }
}

pub(in crate::speech) fn pin_after_restore(workspace: &Path, pid: &str) -> Result<(), String> {
    let mut marker = match Marker::read(workspace, pid) {
        Ok(Some(marker)) => marker,
        Ok(None) => return Ok(()),
        Err(error) => {
            tracing::warn!("say: restored {pid} has an unreadable Live marker: {error}");
            return Ok(());
        }
    };
    if marker.pinned {
        return Ok(());
    }
    marker.pinned = true;
    marker.revision = next_revision(&marker.revision)?;
    marker.write(workspace)
}

pub(in crate::speech) fn forget_session(workspace: &Path, pid: &str) {
    policy::forget_session(workspace, pid);
}

#[cfg(test)]
pub(in crate::speech) mod tests {
    use super::*;
    use crate::speech::{api, live, say, SpeechPaths};
    use crate::{jobs, AppState};
    use axum::extract::{Path as AxPath, Query, State};
    use axum::response::IntoResponse;
    use axum::Json;
    use std::collections::{HashMap, HashSet};

    pub(in crate::speech::say) fn warm(_: &SpeechPaths, _: &str, _: Option<&str>, _: &str) -> Result<(), String> {
        Ok(())
    }

    pub(in crate::speech::say) async fn enqueue(paths: &SpeechPaths, queue: &JobQueue, pid: String, body: Value) -> Response {
        assert_eq!(body["aloud"], true);
        if let Some((job, jobs::JobKind::Synth)) = queue.active_for(&pid).await {
            return Json(json!({"job_id":job, "queued":1})).into_response();
        }
        speech::edit(&paths.workspace, &pid, |project| {
            for id in body["ids"].as_array().unwrap() {
                let block = project.block_mut(id.as_str().unwrap()).unwrap();
                block.takes.push(sp::Take { n: 1, file: format!("{}-1.flac", block.id), created: sp::now(), ..Default::default() });
                block.active = Some(1);
            }
        }).unwrap();
        Json(json!({})).into_response()
    }

    async fn ok(response: Response) -> Value {
        let status = response.status();
        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX).await.unwrap();
        let value: Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(status, StatusCode::OK, "{value}");
        value
    }

    pub(in crate::speech) async fn start(st: &AppState) -> String {
        let reply = ok(say::start(State(st.clone()), Json(json!({"name":"Talk"}))).await).await;
        let pid = reply["session"].as_str().unwrap();
        let marker = Marker::read(&st.workspace, pid).unwrap().unwrap();
        assert!(marker.ended_at.is_none() && !marker.pinned);
        assert_eq!(marker.retention, policy::Retention::Keep);
        assert_eq!(marker.expires_at, None);
        assert_eq!(marker.revision, "0");
        assert!(!marker.generation.is_empty());
        assert!(say::sessions().contains_key(pid));
        pid.to_owned()
    }

    pub(in crate::speech) async fn text(st: &AppState, pid: &str, piece: &str, end: bool) -> Value {
        ok(say::text(State(st.clone()), AxPath(pid.into()), Json(json!({"text":piece, "end":end}))).await).await
    }

    pub(in crate::speech) async fn state(st: &AppState, pid: &str) -> Value {
        ok(say::state(State(st.clone()), AxPath(pid.into()), Query(HashMap::new())).await).await
    }

    pub(in crate::speech) fn forget_playback(st: &AppState, pid: &str) {
        forget_session(&st.workspace, pid);
        say::SAID.lock().unwrap().retain(|(_, id, _, _)| id != pid);
    }

    async fn cards(st: &AppState, query: &str) -> Vec<Value> {
        let params = Query::try_from_uri(&format!("/projects?{query}").parse().unwrap()).unwrap();
        let result = ok(api::list(State(st.clone()), params).await).await;
        assert!(result.get("errors").is_none(), "{result}");
        result["projects"].as_array().unwrap().clone()
    }

    async fn history(st: &AppState, query: &str) -> Vec<Value> {
        let params = Query::try_from_uri(&format!("/history?{query}").parse().unwrap()).unwrap();
        let result = ok(api::history(State(st.clone()), params).await).await;
        result["takes"].as_array().unwrap().clone()
    }

    fn utc(year: i32, month: u32, day: u32, hour: u32, minute: u32, second: u32) -> u64 {
        use chrono::TimeZone;
        chrono::Utc
            .with_ymd_and_hms(year, month, day, hour, minute, second)
            .single()
            .unwrap()
            .timestamp() as u64
    }

    fn window_headers(window: &str) -> HeaderMap {
        let mut headers = HeaderMap::new();
        headers.insert("x-speech-window", window.parse().unwrap());
        headers
    }

    async fn reply(response: Response) -> (StatusCode, Value) {
        let status = response.status();
        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX).await.unwrap();
        let value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
        (status, value)
    }

    fn live_card(cards: &[Value], pid: &str) -> Option<Value> {
        cards.iter().find(|card| card["pid"] == pid).cloned()
    }

    fn pid_events(page: &mut tokio::sync::broadcast::Receiver<String>, pid: &str) -> Vec<Value> {
        let mut events = Vec::new();
        while let Ok(raw) = page.try_recv() {
            let Ok(event) = serde_json::from_str::<Value>(&raw) else { continue };
            if event["pid"] == pid {
                events.push(event);
            }
        }
        events
    }

    async fn closed_marker(st: &AppState, pid: &str) -> Marker {
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                if let Some(marker) = Marker::read(&st.workspace, pid).unwrap().filter(|marker| marker.ended_at.is_some()) {
                    break marker;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .unwrap()
    }

    pub(in crate::speech) async fn lease_request_at(st: &AppState, pid: &str, window: &str, body: Value) -> (StatusCode, Value) {
        reply(
            archive_lease(
                State(st.clone()),
                AxPath(pid.into()),
                window_headers(window),
                Json(body),
            )
            .await,
        )
        .await
    }

    async fn promote_request(st: &AppState, pid: &str, revision: &str) -> (StatusCode, Value) {
        reply(
            archive_promote(
                State(st.clone()),
                AxPath(pid.into()),
                window_headers("window-a"),
                Json(json!({ "revision": revision })),
            )
            .await,
        )
        .await
    }

    #[tokio::test]
    async fn live_archive_policy_is_versioned_atomic_and_survives_restart() {
        let _slot = crate::listening::recognition::TEST_SLOT.lock().unwrap_or_else(|p| p.into_inner());
        let _clock = policy::test_clock(utc(2025, 1, 31, 12, 30, 0));
        let root = tempfile::tempdir().unwrap();
        let st = AppState::new(root.path());
        let headers = window_headers("window-a");
        assert_eq!(
            reply(archive_policy_get(State(st.clone()), headers.clone()).await).await,
            (StatusCode::OK, json!({"revision":"0", "retention":"keep"}))
        );
        assert_eq!(
            reply(archive_policy_get(State(st.clone()), HeaderMap::new()).await).await.0,
            StatusCode::FORBIDDEN
        );
        let mut agent = headers.clone();
        agent.insert("x-speech-agent", "1".parse().unwrap());
        assert_eq!(
            reply(archive_policy_get(State(st.clone()), agent.clone()).await).await.0,
            StatusCode::FORBIDDEN
        );
        for body in [
            json!({"revision":"0", "retention":"hour"}),
            json!({"revision":"0", "retention":"day", "extra":true}),
            json!({"retention":"day"}),
        ] {
            assert_eq!(
                reply(archive_policy_put(State(st.clone()), headers.clone(), Json(body)).await).await.0,
                StatusCode::BAD_REQUEST
            );
        }
        let stale = reply(
            archive_policy_put(
                State(st.clone()),
                headers.clone(),
                Json(json!({"revision":"9", "retention":"day"})),
            )
            .await,
        )
        .await;
        assert_eq!(stale.0, StatusCode::CONFLICT);
        assert_eq!(stale.1["error"], "archive_policy_changed");
        assert!(!st.workspace.join(".live-archive-policy.json").exists());

        let day = archive_policy_put(
            State(st.clone()),
            headers.clone(),
            Json(json!({"revision":"0", "retention":"day"})),
        );
        let week = archive_policy_put(
            State(st.clone()),
            headers.clone(),
            Json(json!({"revision":"0", "retention":"week"})),
        );
        let (day, week) = tokio::join!(day, week);
        let (day, week) = (reply(day).await, reply(week).await);
        let winning = if day.0 == StatusCode::OK { &day } else { &week };
        let losing = if day.0 == StatusCode::OK { &week } else { &day };
        assert_eq!(winning.0, StatusCode::OK, "{winning:?}");
        assert_eq!(winning.1["revision"], "1");
        assert!(matches!(winning.1["retention"].as_str(), Some("day" | "week")));
        assert_eq!(losing.0, StatusCode::CONFLICT);
        assert_eq!(losing.1["error"], "archive_policy_changed");
        let saved = reply(archive_policy_get(State(st.clone()), headers.clone()).await).await.1;
        assert_eq!(saved, winning.1);

        let restarted = AppState::new(root.path());
        assert_eq!(
            reply(archive_policy_get(State(restarted.clone()), headers.clone()).await).await.1,
            saved
        );
        let _window = live::events(Query(HashMap::new())).await;
        let made = ok(say::start(State(restarted.clone()), Json(json!({"name":"Policy"}))).await).await;
        let pid = made["session"].as_str().unwrap().to_owned();
        let before_card = live_card(&cards(&restarted, "scope=live").await, &pid).unwrap();
        let marker_path = restarted.workspace.join(&pid).join(FILE);
        let marker_bytes = fs::read(&marker_path).unwrap();
        let policy_path = restarted.workspace.join(".live-archive-policy.json");
        let good_policy = fs::read(&policy_path).unwrap();
        fs::write(&policy_path, b"{").unwrap();
        let broken = reply(archive_policy_get(State(restarted.clone()), headers.clone()).await).await;
        assert_eq!(broken.0, StatusCode::INTERNAL_SERVER_ERROR);
        assert_eq!(broken.1["error"], "archive_policy_invalid");
        let refused = reply(
            archive_policy_put(
                State(restarted.clone()),
                headers.clone(),
                Json(json!({"revision": saved["revision"], "retention":"keep"})),
            )
            .await,
        )
        .await;
        assert_eq!(refused.0, StatusCode::INTERNAL_SERVER_ERROR);
        assert_eq!(fs::read(&policy_path).unwrap(), b"{");
        assert_eq!(live_card(&cards(&restarted, "scope=live").await, &pid).unwrap(), before_card.clone());
        assert_eq!(fs::read(&marker_path).unwrap(), marker_bytes);
        let before_dirs = fs::read_dir(&restarted.workspace)
            .unwrap()
            .filter_map(Result::ok)
            .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_dir()))
            .count();
        assert_eq!(
            say::start(State(restarted.clone()), Json(json!({"name":"Broken"}))).await.status(),
            StatusCode::INTERNAL_SERVER_ERROR
        );
        assert_eq!(
            fs::read_dir(&restarted.workspace)
                .unwrap()
                .filter_map(Result::ok)
                .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_dir()))
                .count(),
            before_dirs
        );
        fs::write(&policy_path, &good_policy).unwrap();

        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;

            let lock = fs::OpenOptions::new().read(true).share_mode(1).open(&policy_path).unwrap();
            let failed = reply(
                archive_policy_put(
                    State(restarted.clone()),
                    headers,
                    Json(json!({"revision": saved["revision"], "retention":"keep"})),
                )
                .await,
            )
            .await;
            assert_eq!(failed.0, StatusCode::INTERNAL_SERVER_ERROR);
            assert_eq!(failed.1["error"], "archive_policy_failed");
            drop(lock);
            assert_eq!(
                reply(archive_policy_get(State(restarted.clone()), window_headers("window-a")).await).await.1,
                saved
            );
            assert_eq!(live_card(&cards(&restarted, "scope=live").await, &pid).unwrap(), before_card.clone());
            assert_eq!(fs::read(&marker_path).unwrap(), marker_bytes);
        }
        ok(say::text(State(restarted.clone()), AxPath(pid.clone()), Json(json!({"text":"", "end":true}))).await).await;
        live::silence(&pid);
    }

    #[tokio::test]
    async fn live_retention_is_fixed_at_creation_and_expiry_is_recorded_once() {
        let _slot = crate::listening::recognition::TEST_SLOT.lock().unwrap_or_else(|p| p.into_inner());
        let clock = policy::test_clock(utc(2025, 1, 31, 12, 30, 0));
        let root = tempfile::tempdir().unwrap();
        let st = AppState::new(root.path());
        let _window = live::events(Query(HashMap::new())).await;
        let keep_pid = ok(say::start(State(st.clone()), Json(json!({"name":"Keep"}))).await).await["session"]
            .as_str()
            .unwrap()
            .to_owned();
        assert_eq!(
            reply(
                archive_policy_put(
                    State(st.clone()),
                    window_headers("window-a"),
                    Json(json!({"revision":"0", "retention":"day"})),
                )
                .await
            )
            .await
            .0,
            StatusCode::OK
        );
        let day_pid = ok(
            say::start(
                State(st.clone()),
                Json(json!({"name":"Day", "retention":"none"})),
            )
            .await,
        )
        .await["session"]
            .as_str()
            .unwrap()
            .to_owned();
        let day_marker = Marker::read(&st.workspace, &day_pid).unwrap().unwrap();
        assert_eq!(day_marker.retention, policy::Retention::Day);
        assert_eq!(day_marker.expires_at, None);
        assert_eq!(
            reply(
                archive_policy_put(
                    State(st.clone()),
                    window_headers("window-a"),
                    Json(json!({"revision":"1", "retention":"week"})),
                )
                .await
            )
            .await
            .0,
            StatusCode::OK
        );

        let closed_at = utc(2025, 1, 31, 13, 0, 0);
        clock.set(closed_at);
        text(&st, &keep_pid, "", true).await;
        text(&st, &day_pid, "", true).await;
        let keep_marker = Marker::read(&st.workspace, &keep_pid).unwrap().unwrap();
        assert_eq!(keep_marker.retention, policy::Retention::Keep);
        assert_eq!(keep_marker.expires_at, None);
        assert_eq!(keep_marker.ended_at, Some(closed_at));
        assert_eq!(keep_marker.revision, "1");
        let day_marker = Marker::read(&st.workspace, &day_pid).unwrap().unwrap();
        assert_eq!(day_marker.retention, policy::Retention::Day);
        assert_eq!(day_marker.ended_at, Some(closed_at));
        assert_eq!(day_marker.expires_at, Some(closed_at + 24 * 60 * 60));
        assert_eq!(day_marker.revision, "1");
        let card = live_card(&cards(&st, "scope=live").await, &day_pid).unwrap();
        assert_eq!(card["live"]["retention"], "day");
        assert_eq!(card["live"]["expires_at"], closed_at + 24 * 60 * 60);
        assert_eq!(card["live"]["revision"], "1");
        assert_eq!(card["live"]["busy"], false);

        clock.set(closed_at + 24 * 60 * 60 + 10);
        assert_eq!(
            say::stop(State(st.clone()), AxPath(day_pid.clone())).await.status(),
            StatusCode::OK
        );
        assert_eq!(Marker::read(&st.workspace, &day_pid).unwrap().unwrap().expires_at, Some(closed_at + 24 * 60 * 60));

        let keep_path = st.workspace.join(&keep_pid).join(FILE);
        let mut legacy: Value = serde_json::from_slice(&fs::read(&keep_path).unwrap()).unwrap();
        for key in METADATA_KEYS {
            legacy.as_object_mut().unwrap().remove(key);
        }
        let legacy = serde_json::to_vec(&legacy).unwrap();
        fs::write(&keep_path, &legacy).unwrap();
        let card = live_card(&cards(&st, "scope=live").await, &keep_pid).unwrap();
        assert_eq!(card["live"]["retention"], "keep");
        assert!(card["live"]["expires_at"].is_null());
        assert_eq!(card["live"]["revision"], "0");
        assert_eq!(fs::read(&keep_path).unwrap(), legacy);
    }

    #[tokio::test]
    async fn only_the_current_player_can_confirm_issued_frames_without_renewing_its_lease() {
        let _slot = crate::listening::recognition::TEST_SLOT.lock().unwrap_or_else(|p| p.into_inner());
        let _air = live::AIR_TEST.lock().unwrap_or_else(|p| p.into_inner());
        let t0 = utc(2025, 1, 31, 12, 30, 0);
        let clock = policy::test_clock(t0);
        let root = tempfile::tempdir().unwrap();
        let st = AppState::new(root.path());
        let window = |name: &str| live::events(Query(HashMap::from([
            ("aloud".into(), "1".into()), ("window".into(), name.into()),
        ])));
        let first = window("first").await;
        let _second = window("second").await;
        let pid = start(&st).await;
        let blocks = text(&st, &pid, "Номер сто двадцать три. Запись сохранена. ", false).await;
        let block = blocks["blocks"][0].as_str().unwrap();
        let lease = |window, body| lease_request_at(&st, &pid, window, body);
        let acquire = json!({"op":"acquire", "kind":"player"});
        let token = lease("first", acquire.clone()).await.1["lease"].as_str().unwrap().to_owned();
        let other = lease("second", acquire).await.1["lease"].as_str().unwrap().to_owned();
        let reader = lease("first", json!({"op":"acquire", "kind":"reader"})).await.1["lease"].as_str().unwrap().to_owned();
        let _aloud = live::aloud(&pid).unwrap();
        let phrase = live::Phrase::begin(&pid, block);
        phrase.voiced(&st.workspace, "test", None);
        phrase.chunk(&[0.3; 8], 24_000);
        let before = state(&st, &pid).await;
        let attempt = before["phrases"][0]["played"]["attempt"].as_u64().unwrap();
        let receipt = |from: usize, to: usize, end: &str| json!({
            "op":"played", "lease":token, "block":block, "attempt":attempt, "from":from, "to":to, "end":end,
        });
        assert_eq!(before["phrases"][0]["state"], "said");
        assert_eq!(before["phrases"][0]["played"], json!({"attempt":attempt,"status":"unknown","frames":0,"prefix":""}));
        let progress = receipt(0, 3, "progress");
        for (name, key) in [("first", &reader), ("first", &other), ("second", &token), ("second", &other)] {
            let mut bad = progress.clone();
            bad["lease"] = json!(key);
            assert_eq!(lease(name, bad).await.0, StatusCode::NOT_FOUND);
        }
        let mut agent = window_headers("first");
        agent.insert("x-speech-agent", "1".parse().unwrap());
        assert_eq!(
            archive_lease(State(st.clone()), AxPath(pid.clone()), agent, Json(progress.clone())).await.status(),
            StatusCode::FORBIDDEN
        );
        for (key, value) in [
            ("to", json!(9)), ("to", json!(u64::MAX)), ("from", json!(-1)), ("from", json!(1.5)),
            ("attempt", json!(attempt + 1)), ("block", blocks["blocks"][1].clone()), ("end", json!("finished")),
            ("text", json!("подмена")), ("seconds", json!(0.01)), ("kind", json!("player")),
        ] {
            let mut bad = progress.clone();
            bad[key] = value;
            assert!(lease("first", bad).await.0.is_client_error(), "{key}");
        }
        let marker = Marker::read(&st.workspace, &pid).unwrap().unwrap();
        let mut changed = marker.clone();
        changed.generation = "replacement".into();
        changed.write(&st.workspace).unwrap();
        assert_eq!(lease("first", progress.clone()).await.0, StatusCode::NOT_FOUND);
        assert!(state(&st, &pid).await["phrases"][0].get("played").is_none());
        marker.write(&st.workspace).unwrap();
        let other_root = tempfile::tempdir().unwrap();
        let other_st = AppState::new(other_root.path());
        create(&other_st.workspace, &pid, &speech::load(&st.workspace, &pid).unwrap()).unwrap();
        assert_eq!(lease_request_at(&other_st, &pid, "first", progress.clone()).await.0, StatusCode::NOT_FOUND);
        assert_eq!(state(&st, &pid).await, before);

        clock.set(t0 + 20);
        let partial = lease("first", progress.clone()).await;
        assert_eq!(partial, (StatusCode::OK, json!({"ok":true,"played":{"attempt":attempt,"frames":3,"status":"partial","prefix":""}})));
        assert_eq!(lease("first", progress.clone()).await, partial);
        assert!(lease("first", receipt(4, 6, "progress")).await.0.is_client_error());
        assert!(lease("first", receipt(5, 4, "progress")).await.0.is_client_error());
        assert_eq!(state(&st, &pid).await["phrases"][0]["played"], partial.1["played"]);
        clock.set(t0 + 31);
        assert_eq!(policy::guard_state(&st.workspace, &pid).stale_leases, 3);
        assert_eq!(lease("first", receipt(3, 4, "progress")).await.0, StatusCode::NOT_FOUND);
        assert_eq!(lease("first", json!({"op":"renew","lease":token})).await.0, StatusCode::OK);
        let cut = lease("first", receipt(3, 4, "interrupted")).await;
        assert_eq!(cut.1["played"], json!({"attempt":attempt,"frames":4,"status":"interrupted","prefix":""}));
        assert_eq!(lease("first", receipt(3, 4, "interrupted")).await, cut);
        assert_eq!(lease("first", json!({"op":"release","lease":token})).await.0, StatusCode::OK);
        assert_eq!(lease("first", receipt(4, 8, "progress")).await.0, StatusCode::NOT_FOUND);
        drop(first);
        assert_eq!(lease("second", json!({"op":"renew","lease":other})).await.0, StatusCode::OK);
        let mut stale = receipt(4, 8, "progress");
        stale["lease"] = json!(other);
        assert_eq!(lease("second", stale).await.0, StatusCode::NOT_FOUND);
        let after = state(&st, &pid).await;
        assert_eq!(after["phrases"][0]["played"], cut.1["played"]);
        assert_eq!(after["phrases"][0]["state"], "said");
        assert_eq!(policy::guard_state(&st.workspace, &pid).leases, 2);
        phrase.end(true);
        live::silence(&pid);
        for (name, key) in [("first", reader), ("second", other)] {
            assert_eq!(lease(name, json!({"op":"release","lease":key})).await.0, StatusCode::OK);
        }
        text(&st, &pid, "", true).await;
        assert_eq!(state(&st, &pid).await["phrases"][0]["played"], cut.1["played"]);
        forget_playback(&st, &pid);
        forget_session(&other_st.workspace, &pid);
        assert!(state(&st, &pid).await["phrases"][0].get("played").is_none());
    }

    #[tokio::test]
    async fn live_leases_are_unique_window_bound_and_playback_extends_closure() {
        let _slot = crate::listening::recognition::TEST_SLOT.lock().unwrap_or_else(|p| p.into_inner());
        let _air = live::AIR_TEST.lock().unwrap_or_else(|p| p.into_inner());
        let t0 = utc(2025, 1, 31, 12, 30, 0);
        let clock = policy::test_clock(t0);
        let root = tempfile::tempdir().unwrap();
        let st = AppState::new(root.path());
        assert_eq!(
            reply(
                archive_policy_put(
                    State(st.clone()),
                    window_headers("window-a"),
                    Json(json!({"revision":"0", "retention":"day"})),
                )
                .await
            )
            .await
            .0,
            StatusCode::OK
        );
        let _window = live::events(Query(HashMap::new())).await;
        let pid = ok(say::start(State(st.clone()), Json(json!({"name":"Leases"}))).await).await["session"]
            .as_str()
            .unwrap()
            .to_owned();
        let (status, first) = lease_request_at(&st, &pid, "window-a", json!({"op":"acquire", "kind":"reader"})).await;
        assert_eq!(status, StatusCode::OK, "{first}");
        let first = first["lease"].as_str().unwrap().to_owned();
        let (status, second) = lease_request_at(&st, &pid, "window-a", json!({"op":"acquire", "kind":"reader"})).await;
        assert_eq!(status, StatusCode::OK, "{second}");
        let second = second["lease"].as_str().unwrap().to_owned();
        let (status, player) = lease_request_at(&st, &pid, "window-b", json!({"op":"acquire", "kind":"player"})).await;
        assert_eq!(status, StatusCode::OK, "{player}");
        let player = player["lease"].as_str().unwrap().to_owned();
        assert_ne!(first, second);
        assert_ne!(first, player);
        assert_ne!(second, player);

        let card = live_card(&cards(&st, "scope=live").await, &pid).unwrap();
        assert_eq!(card["live"]["busy"], true);
        let printed = card.to_string();
        for token in [&first, &second, &player] {
            assert!(!printed.contains(token), "a lease token reached the card");
        }

        let mut agent = window_headers("window-a");
        agent.insert("x-speech-agent", "1".parse().unwrap());
        let denied = reply(
            archive_lease(
                State(st.clone()),
                AxPath(pid.clone()),
                agent,
                Json(json!({"op":"acquire", "kind":"reader"})),
            )
            .await,
        )
        .await;
        assert_eq!(denied.0, StatusCode::FORBIDDEN);
        assert_eq!(denied.1["error"], "say_archive_window_only");

        let foreign = lease_request_at(
            &st,
            &pid,
            "window-b",
            json!({"op":"release", "lease": first}),
        )
        .await;
        assert_eq!(foreign.0, StatusCode::NOT_FOUND);
        assert_eq!(foreign.1["error"], "no_live_session");
        assert!(!foreign.1.to_string().contains(&first));
        assert_eq!(policy::guard_state(&st.workspace, &pid).leases, 3);

        assert_eq!(
            lease_request_at(&st, &pid, "window-a", json!({"op":"renew", "lease": second})).await.0,
            StatusCode::OK
        );
        assert_eq!(
            lease_request_at(&st, &pid, "window-a", json!({"op":"release", "lease": first})).await.0,
            StatusCode::OK
        );
        assert_eq!(
            lease_request_at(&st, &pid, "window-a", json!({"op":"release", "lease": second})).await.0,
            StatusCode::OK
        );
        assert_eq!(
            lease_request_at(&st, &pid, "window-a", json!({"op":"renew", "lease": player})).await.0,
            StatusCode::NOT_FOUND
        );
        clock.set(t0 + 31);
        assert_eq!(live_card(&cards(&st, "scope=live").await, &pid).unwrap()["live"]["busy"], true);
        let guard = policy::guard_state(&st.workspace, &pid);
        assert_eq!((guard.leases, guard.players, guard.stale_leases), (1, 1, 1));
        assert!(!cleanup_allowed(&st.workspace, &st.jobs, &pid).await);
        assert_eq!(
            lease_request_at(&st, &pid, "window-b", json!({"op":"renew", "lease": player})).await.0,
            StatusCode::OK
        );

        text(&st, &pid, "", true).await;
        assert!(Marker::read(&st.workspace, &pid).unwrap().unwrap().ended_at.is_none());
        assert_eq!(live_card(&cards(&st, "scope=live").await, &pid).unwrap()["live"]["busy"], true);
        let mut page = crate::app::subscribe_project_events();
        let refused = promote_request(&st, &pid, "0").await;
        assert_eq!(refused.0, StatusCode::CONFLICT);
        assert_eq!(refused.1["error"], "say_archive_busy");
        assert_eq!(refused.1["detail"], t!("say-archive-busy"));
        assert!(pid_events(&mut page, &pid).is_empty());
        let deleted = reply(api::delete(State(st.clone()), AxPath(pid.clone()), None).await).await;
        assert_eq!(deleted.0, StatusCode::CONFLICT);
        assert_eq!(deleted.1["error"], "say_archive_busy");
        assert!(st.workspace.join(&pid).join("project.json").is_file());

        assert_eq!(
            lease_request_at(&st, &pid, "window-b", json!({"op":"release", "lease": player})).await.0,
            StatusCode::OK
        );
        let marker = closed_marker(&st, &pid).await;
        let ended_at = marker.ended_at.unwrap();
        let expires_at = ended_at + 24 * 60 * 60;
        assert_eq!(marker.retention, policy::Retention::Day);
        assert_eq!(marker.expires_at, Some(expires_at));
        assert_eq!(marker.revision, "1");
        let card = live_card(&cards(&st, "scope=live").await, &pid).unwrap();
        assert_eq!(card["live"]["busy"], false);
        assert!(!cleanup_allowed(&st.workspace, &st.jobs, &pid).await);
        clock.set(expires_at - 1);
        assert!(!cleanup_allowed(&st.workspace, &st.jobs, &pid).await);
        clock.set(expires_at);
        assert!(cleanup_allowed(&st.workspace, &st.jobs, &pid).await);

        let reader = lease_request_at(&st, &pid, "window-a", json!({"op":"acquire", "kind":"reader"})).await;
        assert_eq!(reader.0, StatusCode::OK, "{}", reader.1);
        let reader = reader.1["lease"].as_str().unwrap();
        assert!(!cleanup_allowed(&st.workspace, &st.jobs, &pid).await);
        assert_eq!(live_card(&cards(&st, "scope=live").await, &pid).unwrap()["live"]["busy"], true);
        assert_eq!(
            lease_request_at(&st, &pid, "window-a", json!({"op":"release", "lease": reader})).await.0,
            StatusCode::OK
        );
        assert!(cleanup_allowed(&st.workspace, &st.jobs, &pid).await);
    }

    #[tokio::test]
    async fn promotion_blocks_readers_and_delete_and_publishes_once_without_touching_user_files() {
        let _slot = crate::listening::recognition::TEST_SLOT.lock().unwrap_or_else(|p| p.into_inner());
        let _air = live::AIR_TEST.lock().unwrap_or_else(|p| p.into_inner());
        let _clock = policy::test_clock(utc(2025, 1, 31, 12, 30, 0));
        let root = tempfile::tempdir().unwrap();
        let st = AppState::new(root.path());
        assert_eq!(
            reply(
                archive_policy_put(
                    State(st.clone()),
                    window_headers("window-a"),
                    Json(json!({"revision":"0", "retention":"day"})),
                )
                .await
            )
            .await
            .0,
            StatusCode::OK
        );
        let _window = live::events(Query(HashMap::new())).await;
        let pid = ok(say::start(State(st.clone()), Json(json!({"name":"Promote"}))).await).await["session"]
            .as_str()
            .unwrap()
            .to_owned();
        speech::edit(&st.workspace, &pid, |project| {
            project.chapters.push(sp::Chapter {
                id: sp::new_id(),
                title: "Kept".into(),
                blocks: vec![sp::Block {
                    id: sp::new_id(),
                    speaker: "Narrator".into(),
                    text: "Kept words.".into(),
                    takes: vec![sp::Take {
                        n: 1,
                        file: "keep.wav".into(),
                        text: "Kept words.".into(),
                        created: policy::now(),
                        ..Default::default()
                    }],
                    active: Some(1),
                    ..Default::default()
                }],
            });
            project.dictionary.push(crate::text::pron_dict::Entry {
                id: "e1".into(),
                find: "Live".into(),
                say: "Live".into(),
                ..Default::default()
            });
        })
        .unwrap();
        let dir = st.workspace.join(&pid);
        fs::create_dir_all(dir.join("takes")).unwrap();
        fs::write(dir.join("takes").join("keep.wav"), b"RIFF-keep").unwrap();
        text(&st, &pid, "", true).await;
        let marker = closed_marker(&st, &pid).await;
        let revision = marker.revision.clone();
        assert!(cards(&st, "").await.is_empty());
        let card = live_card(&cards(&st, "scope=live").await, &pid).unwrap();
        assert_eq!(card["live"]["revision"], revision);
        let reader = lease_request_at(&st, &pid, "window-a", json!({"op":"acquire", "kind":"reader"})).await;
        assert_eq!(reader.0, StatusCode::OK);
        let reader = reader.1["lease"].as_str().unwrap().to_owned();
        let mut page = crate::app::subscribe_project_events();

        let wrong = promote_request(&st, &pid, "999").await;
        assert_eq!(wrong.0, StatusCode::CONFLICT);
        assert_eq!(wrong.1["error"], "archive_changed");
        let busy = promote_request(&st, &pid, &revision).await;
        assert_eq!(busy.0, StatusCode::CONFLICT);
        assert_eq!(busy.1["error"], "say_archive_busy");
        let deleted = reply(api::delete(State(st.clone()), AxPath(pid.clone()), None).await).await;
        assert_eq!(deleted.0, StatusCode::CONFLICT);
        assert_eq!(deleted.1["error"], "say_archive_busy");
        assert!(dir.join("project.json").is_file());
        assert!(pid_events(&mut page, &pid).is_empty());
        assert_eq!(
            lease_request_at(&st, &pid, "window-a", json!({"op":"release", "lease": reader})).await.0,
            StatusCode::OK
        );

        let mut names_before: Vec<_> = fs::read_dir(&dir)
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect();
        names_before.sort();
        let project_before = fs::read(dir.join("project.json")).unwrap();
        let dictionary_before = fs::read(dir.join("dictionary.json")).unwrap();
        let take_before = fs::read(dir.join("takes").join("keep.wav")).unwrap();
        let promoted = promote_request(&st, &pid, &revision).await;
        assert_eq!(
            promoted,
            (StatusCode::OK, json!({"pid":pid, "promoted":true}))
        );
        let events = pid_events(&mut page, &pid);
        assert_eq!(events.len(), 1, "{events:?}");
        assert_eq!(events[0]["changed"], "projects");
        let mut names_after: Vec<_> = fs::read_dir(&dir)
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect();
        names_after.sort();
        assert_eq!(names_after, names_before);
        assert_eq!(fs::read(dir.join("project.json")).unwrap(), project_before);
        assert_eq!(fs::read(dir.join("dictionary.json")).unwrap(), dictionary_before);
        assert_eq!(fs::read(dir.join("takes").join("keep.wav")).unwrap(), take_before);

        assert!(!cards(&st, "scope=live").await.iter().any(|card| card["pid"] == pid));
        let library = live_card(&cards(&st, "scope=library").await, &pid).unwrap();
        assert!(library.get("live").is_none());
        assert!(live_card(&cards(&st, "").await, &pid).is_some());
        let takes = history(&st, &format!("pid={pid}")).await;
        assert_eq!(takes.len(), 1);
        assert_eq!(takes[0]["pid"], pid);
        assert!(!cleanup_allowed(&st.workspace, &st.jobs, &pid).await);

        let repeated = promote_request(&st, &pid, &revision).await;
        assert_eq!(repeated.0, StatusCode::NOT_FOUND);
        assert_eq!(repeated.1["error"], "no_live_session");
        assert!(pid_events(&mut page, &pid).is_empty());
        let mut agent = window_headers("window-a");
        agent.insert("x-speech-agent", "1".parse().unwrap());
        let denied = reply(
            archive_promote(
                State(st.clone()),
                AxPath(pid.clone()),
                agent,
                Json(json!({"revision": revision})),
            )
            .await,
        )
        .await;
        assert_eq!(denied.0, StatusCode::FORBIDDEN);
        assert_eq!(denied.1["error"], "say_archive_window_only");
    }

    #[tokio::test]
    async fn a_refused_start_and_an_id_collision_leave_no_marker() {
        let _slot = crate::listening::recognition::TEST_SLOT.lock().unwrap_or_else(|p| p.into_inner());
        let root = tempfile::tempdir().unwrap();
        let st = AppState::new(root.path());
        let request = || say::start(State(st.clone()), Json(json!({})));
        assert_eq!(request().await.status(), StatusCode::CONFLICT);
        let _window = live::events(Query(HashMap::new())).await;
        let bad = say::start(State(st.clone()), Json(json!({"engine":"unknown"}))).await;
        assert_eq!(bad.status(), StatusCode::BAD_REQUEST);
        let stale = crate::app::RequestContext::new("window:stale".into(), Some(99));
        assert_eq!(stale.run(request()).await.status(), StatusCode::INTERNAL_SERVER_ERROR);
        assert_eq!(fs::read_dir(&st.workspace).unwrap().count(), 0);

        let project = sp::from_text("Talk", "Original", "N");
        speech::save(&st.workspace, "existing", &project).unwrap();
        let dir = st.workspace.join("existing");
        fs::write(dir.join("keep"), "untouched").unwrap();
        let original = fs::read(dir.join("project.json")).unwrap();
        assert!(create(&st.workspace, "existing", &project).is_err());
        assert!(!dir.join(FILE).exists());
        assert_eq!(fs::read(dir.join("project.json")).unwrap(), original);
        assert_eq!(fs::read(dir.join("keep")).unwrap(), b"untouched");
    }

    #[tokio::test]
    async fn closing_input_waits_for_job_failure_and_playback() {
        let _slot = crate::listening::recognition::TEST_SLOT.lock().unwrap_or_else(|p| p.into_inner());
        let _air = live::AIR_TEST.lock().unwrap_or_else(|p| p.into_inner());
        let root = tempfile::tempdir().unwrap();
        let st = AppState::new(root.path());
        let _window = live::events(Query(HashMap::new())).await;
        let pid = start(&st).await;
        let (release, wait) = std::sync::mpsc::channel();
        let job = st.jobs.enqueue(jobs::JobMeta::new(jobs::JobKind::Synth, Some(&pid)), Box::new(move |_| {
            wait.recv_timeout(Duration::from_secs(5)).unwrap();
            Err("synthetic failure".into())
        })).await.unwrap();
        let reply = text(&st, &pid, "Again.", true).await;
        assert_eq!(state(&st, &pid).await["open"], false);
        let marker = || Marker::read(&st.workspace, &pid).unwrap().unwrap();
        assert!(marker().ended_at.is_none());
        let now = Instant::now();
        live::air_for_test(&pid, reply["blocks"][0].as_str().unwrap(), now, now + Duration::from_secs(60));
        release.send(()).unwrap();
        assert_eq!(st.jobs.wait(&job, 5).await.unwrap()["status"], "error");
        tokio::time::timeout(Duration::from_secs(5), async {
            while state(&st, &pid).await["phrases"][0]["state"] != "failed" {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        }).await.unwrap();
        assert!(busy(&st.workspace, &st.jobs, &pid).await);
        assert!(marker().ended_at.is_none());
        live::silence(&pid);
        tokio::time::timeout(Duration::from_secs(5), async {
            while marker().ended_at.is_none() {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        }).await.unwrap();
        assert!(marker().status == Status::Failed);
        say::SAID.lock().unwrap().retain(|(_, id, _, _)| *id != pid);
    }

    #[tokio::test]
    async fn interruption_keeps_input_open_but_stop_and_empty_end_are_terminal() {
        let _floor = speech::FLOOR_SLOT.lock().await;
        let _slot = crate::listening::recognition::TEST_SLOT.lock().unwrap_or_else(|p| p.into_inner());
        let _air = live::AIR_TEST.lock().unwrap_or_else(|p| p.into_inner());
        let root = tempfile::tempdir().unwrap();
        let st = AppState::new(root.path());
        let _window = live::events(Query(HashMap::new())).await;
        let pid = start(&st).await;
        assert_eq!(text(&st, &pid, "Again.", false).await["voicing"], 0);
        tokio::time::timeout(Duration::from_secs(5), async {
            while state(&st, &pid).await["phrases"].as_array().unwrap().is_empty() {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        }).await.unwrap();
        let block = state(&st, &pid).await["phrases"][0]["id"].as_str().unwrap().to_owned();
        let now = Instant::now();
        live::air_for_test(&pid, &block, now, now + Duration::from_secs(60));
        assert!(say::interrupt(&st.workspace, &st.jobs));
        let interrupted = state(&st, &pid).await;
        assert_eq!(interrupted["phrases"][0]["state"], "interrupted");
        assert_eq!(interrupted["open"], true);
        assert!(Marker::read(&st.workspace, &pid).unwrap().unwrap().ended_at.is_none());
        ok(say::stop(State(st.clone()), AxPath(pid.clone())).await).await;
        let stopped = Marker::read(&st.workspace, &pid).unwrap().unwrap();
        assert!(stopped.status == Status::Stopped && stopped.ended_at.is_some());
        ok(say::stop(State(st.clone()), AxPath(pid.clone())).await).await;
        assert_eq!(Marker::read(&st.workspace, &pid).unwrap().unwrap().ended_at, stopped.ended_at);
        say::SAID.lock().unwrap().retain(|(_, id, _, _)| *id != pid);

        let empty = start(&st).await;
        assert_eq!(text(&st, &empty, "", true).await["voicing"], 0);
        let closed = Marker::read(&st.workspace, &empty).unwrap().unwrap();
        assert!(closed.status == Status::Ended && closed.ended_at.is_some());
        assert_eq!(state(&st, &empty).await["phrases"], json!([]));

        let crashed = start(&st).await;
        say::sessions().remove(&crashed);
        ok(say::stop(State(st.clone()), AxPath(crashed.clone())).await).await;
        assert!(Marker::read(&st.workspace, &crashed).unwrap().unwrap().ended_at.is_none());
    }

    #[tokio::test]
    async fn separate_calls_and_twenty_repeated_pieces_survive_without_memory() {
        let _slot = crate::listening::recognition::TEST_SLOT.lock().unwrap_or_else(|p| p.into_inner());
        let root = tempfile::tempdir().unwrap();
        let st = AppState::new(root.path());
        let _window = live::events(Query(HashMap::new())).await;
        let mut sessions = HashSet::new();
        for i in 0..20 {
            let pid = start(&st).await;
            assert!(sessions.insert(pid.clone()));
            let count = if i == 0 { 20 } else { 1 };
            for n in 0..count {
                assert_eq!(text(&st, &pid, "Again. ", n + 1 == count).await["voicing"], 1);
            }
            assert!(!say::sessions().contains_key(&pid));
            let result = state(&st, &pid).await;
            assert_eq!(result["open"], false);
            let phrases = result["phrases"].as_array().unwrap();
            assert_eq!(phrases.len(), count);
            assert!(phrases.iter().all(|p| p["text"] == "Again." && p["state"] == "said"));
            assert_eq!(phrases.iter().map(|p| p["id"].as_str().unwrap()).collect::<HashSet<_>>().len(), count);
        }
        say::SAID.lock().unwrap().retain(|(_, pid, _, _)| !sessions.contains(pid));
        let restarted = AppState::new(root.path());
        assert!(cards(&restarted, "").await.is_empty());
        assert!(history(&restarted, "").await.is_empty());
        let live = cards(&restarted, "scope=live").await;
        assert_eq!(live.len(), 20);
        for card in live {
            assert!(sessions.contains(card["pid"].as_str().unwrap()));
            assert_eq!(card["live"]["session"], card["pid"]);
            assert!(card["live"]["ended_at"].is_u64());
            assert_eq!(card["live"].as_object().unwrap().len(), 7);
            assert_eq!(card["live"]["retention"], "keep");
            assert!(card["live"]["expires_at"].is_null());
            assert!(card["live"]["revision"].is_string());
            assert!(card["live"]["busy"].is_boolean());
        }
        assert_eq!(history(&restarted, "scope=live").await.len(), 39);
    }

    #[tokio::test]
    async fn mixed_library_and_live_history_survive_restart_and_only_expired_say_retires() {
        // The usual enqueue stub adds a take without a file. Retention requires a real
        // queue-owned save, a sealed file and confirmation through the last frame.
        async fn day_session(st: &AppState, phrase: &str) -> (String, Marker) {
            let reply = ok(say::start(State(st.clone()), Json(json!({"name":"Talk"}))).await).await;
            let pid = reply["session"].as_str().unwrap().to_owned();
            let workspace = st.workspace.clone();
            let id = pid.clone();
            let (send, receive) = std::sync::mpsc::channel::<String>();
            let meta = jobs::JobMeta::new(jobs::JobKind::Synth, Some(&pid));
            let (_, result) = st.jobs.enqueue_awaitable(meta, Box::new(move |_| {
                let block = receive.recv_timeout(Duration::from_secs(5)).unwrap();
                let takes = workspace.join(&id).join("takes");
                fs::create_dir_all(&takes).unwrap();
                let file = format!("{block}-1.flac");
                fs::write(takes.join(&file), b"fLaC").unwrap();
                let line = speech::edit(&workspace, &id, |project| {
                    let line = project.block_mut(&block).unwrap();
                    line.takes.push(sp::Take { n: 1, file, created: sp::now(), ..Default::default() });
                    line.active = Some(1);
                    line.clone()
                })?;
                let playback = policy::playback(&workspace, &id).unwrap();
                let track = playback.block(&block).unwrap();
                {
                    let mut stream = track.lock().unwrap();
                    stream.begin(1, Some(7));
                    stream.issued(1, 7, 0, &[0.1, 0.2]);
                    stream.finish(1, 2, true);
                }
                playback.confirm(&line, 7, played::Receipt {
                    attempt: 1, from: 0, to: 2, end: played::End::Finished,
                }).unwrap();
                Ok(Value::Null)
            })).await.unwrap();
            let voiced = text(st, &pid, phrase, true).await;
            assert_eq!(voiced["voicing"], 1);
            send.send(voiced["blocks"][0].as_str().unwrap().to_owned()).unwrap();
            result.await.unwrap().unwrap();
            let marker = closed_marker(st, &pid).await;
            assert!(marker.ownership.is_some() && marker.expires_at.is_some());
            (pid, marker)
        }

        async fn check(st: &AppState, library: &[(&str, &str)], live: &[(&str, &str)]) {
            let all = [library, live].concat();
            for (scope, expected) in [
                ("", library), ("scope=library", library), ("scope=live", live), ("scope=all", all.as_slice()),
            ] {
                let projects = cards(st, scope).await;
                let takes = history(st, scope).await;
                assert_eq!(projects.len(), expected.len(), "{scope}: {projects:?}");
                assert_eq!(takes.len(), expected.len(), "{scope}: {takes:?}");
                for &(pid, phrase) in expected {
                    let card = live_card(&projects, pid).unwrap();
                    if live.iter().any(|&(id, _)| id == pid) {
                        assert_eq!(card["live"]["session"], pid);
                    } else {
                        assert!(card.get("live").is_none());
                    }
                    assert!(takes.iter().any(|t| t["pid"] == pid && t["text"] == phrase), "{scope}: {takes:?}");
                }
            }
        }

        let _slot = crate::listening::recognition::TEST_SLOT.lock().unwrap_or_else(|p| p.into_inner());
        let _air = live::AIR_TEST.lock().unwrap_or_else(|p| p.into_inner());
        let clock = policy::test_clock(1_750_000_000);
        let root = tempfile::tempdir().unwrap();
        let st = AppState::new(root.path());
        let _window = live::events(Query(HashMap::new())).await;
        let mut book = sp::from_text("Talk", "Book.", "Narrator");
        let line = &mut book.chapters[0].blocks[0];
        line.takes.push(sp::Take { n: 1, file: "book.flac".into(), created: sp::now(), ..Default::default() });
        line.active = Some(1);
        speech::save(&st.workspace, "book", &book).unwrap();
        fs::create_dir_all(st.workspace.join("book/takes")).unwrap();
        fs::write(st.workspace.join("book/takes/book.flac"), b"fLaC-book").unwrap();
        let kept = start(&st).await;
        text(&st, &kept, "Kept.", true).await;
        closed_marker(&st, &kept).await;
        assert!(policy::update(&st.workspace, "0", policy::Retention::Day).is_ok());
        let (due, expires) = day_session(&st, "Temporary.").await;
        let (saved, marker) = day_session(&st, "Saved.").await;
        assert_eq!(marker.expires_at, expires.expires_at);
        let ordinary = ("book", "Book.");
        let permanent = (kept.as_str(), "Kept.");
        let temporary = (due.as_str(), "Temporary.");
        let promoted = (saved.as_str(), "Saved.");
        check(&st, &[ordinary], &[permanent, temporary, promoted]).await;
        assert_eq!(promote_request(&st, &saved, &marker.revision).await.0, StatusCode::OK);
        let library = [ordinary, promoted];
        check(&st, &library, &[permanent, temporary]).await;
        let saved_takes = history(&st, &format!("pid={saved}")).await;
        assert_eq!(saved_takes.len(), 1);
        let protected = [
            st.workspace.join("book/project.json"),
            st.workspace.join("book/takes/book.flac"),
            st.workspace.join(&saved).join("project.json"),
            st.workspace.join(&saved).join(FILE),
            st.workspace.join(&saved).join("takes").join(saved_takes[0]["file"].as_str().unwrap()),
        ];
        let before = protected.each_ref().map(|path| fs::read(path).unwrap());
        for pid in [&kept, &due, &saved] {
            forget_playback(&st, pid);
        }
        drop(st);
        let restarted = AppState::new(root.path());
        check(&restarted, &library, &[permanent, temporary]).await;
        clock.set(expires.expires_at.unwrap());
        let proof = restarted.workspace.join(format!(".live-proof-{due}"));
        assert!(proof.is_file());
        let worker = tokio::spawn(retention::run(restarted.workspace.clone(), restarted.jobs.clone()));
        tokio::time::timeout(Duration::from_secs(5), async {
            while proof.try_exists().unwrap() {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        }).await.unwrap();
        worker.abort();
        assert!(worker.await.unwrap_err().is_cancelled());
        assert!(!restarted.workspace.join(&due).exists());
        assert_eq!(protected.each_ref().map(|path| fs::read(path).unwrap()), before);
        check(&restarted, &library, &[permanent]).await;
    }

    #[tokio::test]
    async fn only_the_server_marker_separates_cards_and_takes() {
        let _slot = crate::listening::recognition::TEST_SLOT.lock().unwrap_or_else(|p| p.into_inner());
        let root = tempfile::tempdir().unwrap();
        let st = AppState::new(root.path());
        let _window = live::events(Query(HashMap::new())).await;
        let pid = start(&st).await;
        text(&st, &pid, "Hello.", true).await;
        let marker = st.workspace.join(&pid).join(FILE);
        let bytes = fs::read(&marker).unwrap();
        let mut body = ok(api::get(State(st.clone()), AxPath(pid.clone())).await).await;
        body["name"] = json!("Renamed");
        body["live"] = Value::Null;
        ok(api::put(State(st.clone()), AxPath(pid.clone()), Json(body)).await).await;
        assert_eq!(fs::read(&marker).unwrap(), bytes);
        assert_eq!(cards(&st, "scope=live").await[0]["name"], "Renamed");

        let mut old = speech::load(&st.workspace, &pid).unwrap();
        old.name = "Talk".into();
        speech::save(&st.workspace, "legacy", &old).unwrap();
        let mut forged = serde_json::to_value(old).unwrap();
        let mut fake: Value = serde_json::from_slice(&bytes).unwrap();
        fake["session"] = json!("legacy");
        forged["live"] = fake.clone();
        forged[FILE] = fake;
        ok(api::put(State(st.clone()), AxPath("legacy".into()), Json(forged)).await).await;
        assert!(!st.workspace.join("legacy").join(FILE).exists());
        let recording = crate::listening::ListenProject::new("Talk", "source.wav", "recording");
        crate::listening::save(&st.workspace, "recording", &recording).unwrap();
        let request = json!({"name":"Talk", "key":"speak_text", "text":"Hello."});
        let made = ok(api::create(State(st.clone()), Json(request.clone())).await).await;
        let reused = ok(api::create(State(st.clone()), Json(request)).await).await;
        assert_eq!(reused["existing"], true);
        assert_eq!(made["project_id"], reused["project_id"]);
        let paths = api::paths(&st);
        let (file, _) = speech::package::pack(&paths, &pid, false).unwrap();
        let package = fs::read(st.workspace.join(&pid).join("exports").join(file)).unwrap();
        let (imported, _) = speech::package::unpack(&paths, &package).unwrap();
        assert!(!st.workspace.join(&imported).join(FILE).exists());

        for (scope, ordinary, live) in [("", true, false), ("scope=library", true, false), ("scope=live", false, true), ("scope=all", true, true)] {
            let projects = cards(&st, scope).await;
            assert_eq!(projects.len(), usize::from(ordinary) * 4 + usize::from(live));
            assert_eq!(projects.iter().any(|c| c["pid"] == pid && c["live"]["session"] == pid), live);
            for other in [json!("legacy"), json!("recording"), made["project_id"].clone(), json!(imported)] {
                assert_eq!(projects.iter().any(|c| c["pid"] == other && c.get("live").is_none()), ordinary);
            }
            let takes = history(&st, scope).await;
            for (id, visible) in [(&pid[..], live), ("legacy", ordinary)] {
                assert_eq!(takes.iter().any(|t| t["pid"] == id), visible);
                let only = history(&st, &format!("pid={id}&{scope}")).await;
                assert_eq!(only.len(), usize::from(scope.is_empty() || visible));
                assert!(only.iter().all(|t| t["pid"] == id));
            }
        }
        assert!(history(&st, "pid=..&scope=all").await.is_empty());
        let mut wrong: Value = serde_json::from_slice(&bytes).unwrap();
        wrong["session"] = json!("other");
        for invalid in [wrong.to_string(), "{".into(), r#"{"origin":"say"}"#.into()] {
            fs::write(&marker, &invalid).unwrap();
            assert!(cards(&st, "scope=live").await.is_empty());
            assert!(cards(&st, "").await.iter().any(|c| c["pid"] == pid));
            assert!(history(&st, "").await.iter().any(|t| t["pid"] == pid));
            assert_eq!(fs::read_to_string(&marker).unwrap(), invalid);
        }
        say::SAID.lock().unwrap().retain(|(_, id, _, _)| *id != pid);
    }
}
