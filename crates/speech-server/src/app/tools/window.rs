//! The studio's window as an agent's second way in, next to the tools that call routes: the agent
//! works in the window the user watches. The page subscribes to a stream of commands (GET
//! /mcp/window), executes each and posts its answer back by the command's id (POST
//! /mcp/window/result); the window the person turned to last is the one asked (POST
//! /mcp/window/focus). The same stream tells every window what changed behind it - a project
//! saved, the projects, the settings, the voices, a job started - so the page reads it again.
//!
//! Every save of a project raises its revision. The page learns the revision of what it shows
//! from the `x-project-rev` header and sends, with the whole-project PUT of its undo, the revision
//! the state it writes back was taken at: the PUT is refused when anyone but its own window saved
//! the project after that revision, so an undo never erases what an agent or another window saved
//! meanwhile - even when the window's own later edit already carried that save to it.

use std::collections::HashMap;
use std::convert::Infallible;

use axum::http::HeaderValue;
use axum::middleware::Next;
use axum::response::sse::{Event, KeepAlive, Sse};
use percent_encoding::percent_decode_str;
use tokio::sync::broadcast::error::RecvError;

use super::*;
use crate::app::{context::RequestContext, events, joined, refuse, revisions::{parse_revision, Workspace, PROJECT_CHANGED}};
use events::publish as tell_windows;
use crate::speech::acting_api;

/// The header the page marks every request of its window with.
const WINDOW_HEADER: &str = "x-speech-window";
/// The header the MCP tools' own calls carry.
pub(super) const AGENT_HEADER: &str = "x-speech-agent";
/// The revision of the project an answer shows, and the one the state a whole-project PUT writes
/// was taken at.
pub(crate) const REV_HEADER: &str = "x-project-rev";

const NO_WINDOW: &str = "The studio's window is not open. Open Speech Studio (or its address in a browser) before using ui_*, editor_* or player_* tools.";

/// Kinds of work a POST starts as a job, by the last part of its route.
const JOB_ROUTES: &[&str] = &["synth", "export", "resume", "cast", "enrich"];

struct Bridge {
    pending: Mutex<HashMap<String, (u64, tokio::sync::oneshot::Sender<Result<Value, String>>)>>,
    /// The open windows, the one the person turned to last at the end: a
    /// command goes to that one only, so a second window never runs it again.
    windows: Mutex<Vec<u64>>,
    sequence: AtomicU64,
}

fn bridge() -> &'static Bridge {
    static BRIDGE: OnceLock<Bridge> = OnceLock::new();
    BRIDGE.get_or_init(|| Bridge {
        pending: Mutex::new(HashMap::new()),
        windows: Mutex::new(Vec::new()),
        sequence: AtomicU64::new(0),
    })
}

fn open_windows() -> std::sync::MutexGuard<'static, Vec<u64>> {
    bridge().windows.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn pending() -> std::sync::MutexGuard<'static, HashMap<String, (u64, tokio::sync::oneshot::Sender<Result<Value, String>>)>> {
    bridge().pending.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// How many windows listen now, for the settings page.
pub(super) fn windows_open() -> usize {
    open_windows().len()
}

/// Keeps the window on the list while its stream is open.
struct Listening(u64);

impl Drop for Listening {
    fn drop(&mut self) {
        {
            let mut windows = open_windows();
            windows.retain(|window| *window != self.0);
            performance_focus(&windows);
        }
        // a window that went away answers nothing: its commands fail now, not at their timeout
        let mut pending = bridge().pending.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        let gone: Vec<String> = pending.iter().filter(|(_, (window, _))| *window == self.0).map(|(id, _)| id.clone()).collect();
        for id in gone {
            if let Some((_, sender)) = pending.remove(&id) {
                let _ = sender.send(Err("The studio's window closed before it answered. Call the tool again: it goes to another open window, or says that none is open.".into()));
            }
        }
    }
}

// A proposal's two literal strings are source text, not serialized result envelopes.
fn redact_window_event(mut event: Value) -> Value {
    if event["command"] != "editor_propose_edits" {
        return redact(event);
    }
    let mut literals = Vec::new();
    if let Some(edits) = event.pointer_mut("/args/edits").and_then(Value::as_array_mut) {
        for (index, edit) in edits.iter_mut().enumerate() {
            for field in ["before", "after"] {
                if edit[field].is_string() {
                    literals.push((index, field, edit[field].take()));
                }
            }
        }
    }
    let mut projected = redact(event);
    if let Some(edits) = projected.pointer_mut("/args/edits").and_then(Value::as_array_mut) {
        for (index, field, literal) in literals {
            if let Some(slot) = edits.get_mut(index).and_then(|edit| edit.get_mut(field)) {
                *slot = literal;
            }
        }
    }
    projected
}

/// The stream of commands and notices the studio's page follows. Its first message names the
/// window, so the page knows the commands addressed to it. A window that fell behind the stream
/// is told to read everything again instead of silently missing a notice.
pub async fn window_events() -> Response {
    let receiver = events::subscribe();
    let window = bridge().sequence.fetch_add(1, Ordering::Relaxed);
    {
        let mut windows = open_windows();
        windows.push(window);
        performance_focus(&windows);
    }
    let hello = futures_util::stream::once(async move { Ok::<Event, Infallible>(Event::default().data(json!({ "window": window }).to_string())) });
    let commands = futures_util::stream::unfold((receiver, Listening(window)), |(mut receiver, listening)| async move {
        loop {
            let notice = match receiver.recv().await {
                Ok(text) => match serde_json::from_str::<Value>(&text) {
                    Ok(event) if event.get("command").is_some() && event["window"] != listening.0 => continue,
                    Ok(event) => redact_window_event(event),
                    Err(_) => json!({"changed":"everything","error":"invalid event"}),
                },
                Err(RecvError::Lagged(missed)) => json!({ "changed": "everything", "missed": missed }),
                Err(RecvError::Closed) => return None,
            };
            return Some((Ok(Event::default().data(notice.to_string())), (receiver, listening)));
        }
    });
    Sse::new(futures_util::StreamExt::chain(hello, commands)).keep_alive(KeepAlive::default()).into_response()
}

#[derive(serde::Deserialize)]
pub struct WindowAnswer {
    id: String,
    #[serde(default)]
    result: Value,
    #[serde(default)]
    error: Option<String>,
}

/// The page's answer to one command.
pub async fn window_result(Json(answer): Json<WindowAnswer>) -> StatusCode {
    let waiting = pending().remove(&answer.id);
    match waiting {
        Some((_, sender)) => {
            let _ = sender.send(match answer.error {
                Some(error) => Err(agent_text(error)),
                None => Ok(redact(answer.result)),
            });
            StatusCode::NO_CONTENT
        }
        None => StatusCode::NOT_FOUND,
    }
}

#[derive(serde::Deserialize)]
pub struct WindowFocus {
    window: u64,
}

/// The page the person turned to: an agent's command goes there, not to the window that
/// happened to open last.
pub async fn window_focus(Json(focus): Json<WindowFocus>) -> StatusCode {
    if focus_window(focus.window) { StatusCode::NO_CONTENT } else { StatusCode::NOT_FOUND }
}

fn focus_window(window: u64) -> bool {
    let mut windows = open_windows();
    let Some(place) = windows.iter().position(|open| *open == window) else { return false };
    windows.remove(place);
    windows.push(window);
    performance_focus(&windows);
    true
}

/// The open windows (the last gets the agent's commands), the commands waiting for an answer, and what the studio
/// tells the windows for the seconds asked. The agent listens without becoming a window.
pub(super) async fn watch(args: &Value) -> Value {
    let seconds = args.get("seconds").and_then(Value::as_u64).unwrap_or(10).clamp(1, 55);
    let mut receiver = events::subscribe();
    let until = tokio::time::Instant::now() + Duration::from_secs(seconds);
    let mut told = Vec::new();
    loop {
        match tokio::time::timeout_at(until, receiver.recv()).await {
            Err(_) | Ok(Err(RecvError::Closed)) => break,
            Ok(Ok(text)) => match serde_json::from_str::<Value>(&text) {
                Ok(event) => {
                    let mut event = redact(event);
                    if let Some(fields) = event.as_object_mut() {
                        fields.remove("args");
                    }
                    told.push(event);
                }
                Err(_) => told.push(json!({"error":"invalid event"})),
            },
            Ok(Err(RecvError::Lagged(missed))) => told.push(json!({ "missed": missed })),
        }
    }
    let waiting: Vec<Value> = pending().iter().map(|(id, (window, _))| json!({ "id": id, "window": window })).collect();
    json!({ "windows": open_windows().clone(), "waiting": waiting, "told": told })
}

/// Makes an open window the one the agent's commands go to.
pub(super) fn focus(args: &Value) -> Result<Value, String> {
    let window = args.get("window").and_then(Value::as_u64).ok_or("'window' is required")?;
    if !focus_window(window) {
        return Err(format!("No window {window} is open; windows_watch lists the open ones."));
    }
    Ok(json!({ "windows": open_windows().clone() }))
}

/// Ends a command no window answered: the call waiting for it gets the reason as its error.
pub(super) fn drop_command(args: &Value) -> Result<Value, String> {
    let id = args.get("id").and_then(Value::as_str).ok_or("'id' is required")?;
    let Some((_, sender)) = pending().remove(id) else {
        return Err(format!("No command {id} is waiting for a window; windows_watch lists the waiting ones."));
    };
    let reason = args.get("reason").and_then(Value::as_str).filter(|reason| !reason.trim().is_empty()).unwrap_or("The agent gave this command up.");
    let _ = sender.send(Err(agent_text(reason.to_string())));
    Ok(json!({ "dropped": id }))
}

pub(super) fn performance_notice(window: u64, proposal_id: uuid::Uuid, withdrawn: bool) -> bool {
    events::publish(json!({
        "command":"performance_review", "window":window, "id":format!("p{}", bridge().sequence.fetch_add(1, Ordering::Relaxed)),
        "args":{"proposal_id":proposal_id.to_string(),"withdrawn":withdrawn}
    }))
}

fn performance_focus(windows: &[u64]) {
    for (window, id) in acting_api::bridge_focus(windows) {
        if !performance_notice(window, id, true) {
            tracing::warn!("performance withdrawal has no listener");
        }
    }
}

/// Asks the window the person turned to last to run a command, and waits for its answer.
pub(super) async fn ask_window(command: &str, args: Value, seconds: u64) -> Result<Value, String> {
    let Some(window) = open_windows().last().copied() else {
        return Err(NO_WINDOW.into());
    };
    let proposal = if command == "editor_propose_edits" {
        let invalid = "Invalid edit proposal: supply only plan_id, editor_token, base_rev and nonempty edits with exact scalar ranges.";
        let identifier = |v: &Value| v.as_str().is_some_and(|s| !s.trim().is_empty());
        let integer = |v: &Value| v.as_u64().filter(|n| *n <= 9007199254740991).ok_or(invalid);
        let edits = args["edits"].as_array().filter(|list| !list.is_empty()).ok_or(invalid)?;
        if args.as_object().is_none_or(|fields| fields.len() != 4)
            || !identifier(&args["plan_id"]) || !identifier(&args["editor_token"]) {
            return Err(invalid.into());
        }
        integer(&args["base_rev"])?;
        for edit in edits {
            let start = integer(&edit["start"])?;
            let end = integer(&edit["end"])?;
            if edit.as_object().is_none_or(|fields| fields.len() != 6)
                || !identifier(&edit["chapter_id"]) || !identifier(&edit["block_id"])
                || start >= end || edit["before"].as_str().ok_or(invalid)?.chars().count() as u64 != end - start
                || !edit["after"].is_string() || edit["before"] == edit["after"] {
                return Err(invalid.into());
            }
        }
        Some(json!({"plan_id":args["plan_id"], "status":"pending", "count":edits.len()}))
    } else {
        None
    };
    let id = format!("w{}", bridge().sequence.fetch_add(1, Ordering::Relaxed));
    let mut event = json!({ "id": id, "window": window, "command": command });
    if proposal.is_some() {
        event["args"] = args.clone();
        event = redact_window_event(event);
        if event["args"] != args {
            return Err("Invalid edit proposal metadata".into());
        }
    } else {
        event["args"] = redact(args);
    }
    let (sender, receiver) = tokio::sync::oneshot::channel();
    pending().insert(id.clone(), (window, sender));
    if !events::publish(event) {
        pending().remove(&id);
        return Err(NO_WINDOW.into());
    }
    match tokio::time::timeout(Duration::from_secs(seconds), receiver).await {
        Ok(Ok(answer)) => {
            let mut result = answer.map(redact).map_err(agent_text)?;
            // The page's public projection omits both coordinates when no snapshot is ready.
            if command == "editor_state" && result["open"]["kind"] == "speech"
                && (result["open"]["editor_token"].is_null() || result["open"]["base_rev"].is_null())
            {
                let open = &mut result["open"];
                open["editor_token"] = Value::Null;
                open["base_rev"] = Value::Null;
                open["reason"] = json!("edit_proposal_unavailable");
            }
            if let Some(expected) = proposal {
                // The page projects unlisted command replies onto the text field only.
                let invalid = "Invalid editor_propose_edits acknowledgement";
                let receipt: Value = serde_json::from_str(result["text"].as_str().ok_or(invalid)?).map_err(|_| invalid)?;
                if receipt != expected {
                    return Err(invalid.into());
                }
                return Ok(receipt);
            }
            Ok(result)
        }
        Ok(Err(_)) => Err(format!("The window dropped '{command}' without an answer.")),
        Err(_) => {
            pending().remove(&id);
            if proposal.is_some() {
                return Err(format!("The window did not acknowledge '{command}' within {seconds} s. The plan may already be displayed. Inspect editor_state and ui_read_page, then wait for the person's decision. Do not replay the proposal."));
            }
            Err(format!("The window did not answer '{command}' within {seconds} s: it may be reloading or busy. ui_read_page shows what it is doing; call the tool again."))
        }
    }
}

/// A tool that the window answers.
pub(super) fn window(command: &'static str, args: &Value, seconds: u64) -> Result<Call, String> {
    Ok(Call { method: Method::GET, path: String::new(), payload: Payload::Window { command, args: args.clone(), seconds } })
}

// ---------------------------------------------------------------- revisions and who changed what

/// The request's author: a window of the page by its mark, an agent through the MCP tools, or
/// another program calling the API.
fn actor_of(headers: &HeaderMap) -> String {
    if headers.contains_key(AGENT_HEADER) {
        return "agent".into();
    }
    let mark = headers.get(WINDOW_HEADER).and_then(|value| value.to_str().ok()).filter(|mark| !mark.is_empty() && mark.len() <= 64 && mark.bytes().all(|byte| byte.is_ascii_alphanumeric() || byte == b'-'));
    match mark {
        Some(mark) => format!("window:{mark}"),
        None => "api".into(),
    }
}

fn decoded_pid(segment: &str) -> Option<String> {
    let pid = percent_decode_str(segment).decode_utf8().ok()?;
    crate::platform::workspace::is_pid(&pid).then(|| pid.into_owned())
}

/// The project a route is about: `/projects/{pid}` and everything under it.
fn project_of(path: &str) -> Option<String> {
    let mut parts = path.trim_matches('/').split('/');
    match (parts.next(), parts.next()) {
        (Some("projects"), Some(pid)) => decoded_pid(pid),
        _ => None,
    }
}

fn requested_revision(request: &Request<Body>) -> Result<Option<u64>, Response> {
    let invalid = || refuse(
        StatusCode::BAD_REQUEST,
        "invalid_revision",
        "use one x-project-rev header or rev query parameter with a decimal integer from 0 to 9007199254740991",
    );
    let mut expected = None;
    let mut accept = |bytes: &[u8]| {
        if expected.is_some() {
            return Err(invalid());
        }
        expected = Some(parse_revision(bytes).ok_or_else(invalid)?);
        Ok(())
    };
    for header in request.headers().get_all(REV_HEADER) {
        accept(header.as_bytes())?;
    }
    if let Some(query) = request.uri().query() {
        for field in query.split('&') {
            let (key, value) = field.split_once('=').unwrap_or((field, ""));
            if percent_decode_str(key).eq(b"rev".iter().copied()) {
                accept(&percent_decode_str(value).collect::<Vec<_>>())?;
            }
        }
    }
    Ok(expected)
}

async fn snapshot(dir: PathBuf) -> Result<u64, Response> {
    joined(tokio::task::spawn_blocking(move || RequestContext::revision_for_snapshot(&dir)).await)?.map_err(|detail| {
        if detail.starts_with(PROJECT_CHANGED) {
            conflict()
        } else {
            refuse(StatusCode::INTERNAL_SERVER_ERROR, "revision_failed", detail)
        }
    })
}

fn conflict() -> Response {
    refuse(StatusCode::CONFLICT, PROJECT_CHANGED, "the project revision does not match this snapshot: read it again")
}

/// Middleware on the studio's API: serves each request in the scope of its author, answers the
/// whole project with its revision, refuses a whole-project PUT that would lose someone else's
/// save, and tells the windows what a change made that is not a project's save: the projects, the
/// settings, the voices, the casting, a job started.
pub(crate) async fn track(request: Request<Body>, next: Next) -> Response {
    let method = request.method().clone();
    let path = request.uri().path().to_string();
    let actor = actor_of(request.headers());
    let pid = project_of(&path);
    let parts: Vec<&str> = path.trim_matches('/').split('/').collect();
    let depth = parts.len();
    // the answers that are the project itself: read, edited, replaced — a whole-text replacement answers with the project
    // it made, so the window learns the revision its next save must carry
    let whole_project = pid.is_some() && ((depth == 2 && matches!(method, Method::GET | Method::PUT | Method::PATCH))
        || (method == Method::POST && matches!(parts.as_slice(), ["projects", _, "text"])));
    // the project's dictionary is read and replaced whole too: its answers name the revision they were read at
    let dictionary = pid.is_some() && matches!(method, Method::GET | Method::PUT)
        && matches!(parts.as_slice(), ["projects", _, "dictionary"]);
    // Static routes such as /listen/watch also look like valid project IDs.
    let listening = match parts.as_slice() {
        ["listen", id] if matches!(method, Method::GET | Method::PUT)
            && request.extensions().get::<axum::extract::MatchedPath>().is_some_and(|route| route.as_str() == "/listen/{pid}") =>
        {
            decoded_pid(id)
        }
        _ => None,
    };
    let document = whole_project || dictionary || listening.is_some();
    let pid = pid.or(listening);
    let lifecycle = pid.is_some() && ((method == Method::DELETE && depth == 2)
        || (method == Method::POST && matches!(parts.as_slice(), ["projects", _, "restore"])));
    let expected = if lifecycle || (document && matches!(method, Method::GET | Method::PUT | Method::POST)) {
        match requested_revision(&request) {
            Ok(value) => value,
            Err(response) => return response,
        }
    } else {
        None
    };
    if actor == "agent" && method == Method::PUT {
        let global = crate::app::text_api::DICTIONARY_REV_HEADER;
        if (dictionary && (expected.is_none() || request.headers().contains_key(global)))
            || (path == "/dictionary" && request.headers().contains_key(REV_HEADER))
        {
            return refuse(StatusCode::BAD_REQUEST, "invalid_revision", "dictionary snapshot");
        }
    }
    let mut context = RequestContext::new(actor.clone(), expected);
    let mut before = None;
    if document && matches!(method, Method::GET | Method::PUT | Method::POST) {
        let Some(Workspace(root)) = request.extensions().get::<Workspace>() else {
            return refuse(StatusCode::INTERNAL_SERVER_ERROR, "revision_failed", "missing project workspace");
        };
        let dir = root.join(pid.as_ref().expect("a document has a validated pid"));
        let rev = match snapshot(dir.clone()).await {
            Ok(rev) => rev,
            Err(response) if actor == "agent" && dictionary && response.status().is_server_error() => {
                return refuse(response.status(), "revision_failed", "dictionary");
            }
            Err(response) => return response,
        };
        if actor == "agent" && dictionary && method == Method::PUT && expected != Some(rev) {
            return conflict();
        }
        if method == Method::GET {
            if expected.is_some_and(|base| base != rev) {
                return conflict();
            }
            before = Some((dir, rev));
        } else {
            context = context.document(rev, method == Method::PUT && whole_project);
        }
    }
    let outcome = context.outcome();
    let mut response = context.run(next.run(request)).await;
    if outcome.conflicted() {
        return conflict();
    }
    if actor == "agent" && method == Method::PUT && (dictionary || path == "/dictionary")
        && !response.status().is_success()
    {
        let status = response.status();
        if status.is_server_error() {
            return refuse(status, "dictionary_failed", "dictionary");
        }
        if status == StatusCode::UNPROCESSABLE_ENTITY || response.headers().get("content-type")
            .is_some_and(|value| value.as_bytes().starts_with(b"text/plain"))
        {
            return refuse(status, "bad_request", "dictionary");
        }
    }
    if (document || lifecycle) && response.status().is_success() {
        let shown = if let Some((dir, before)) = before {
            match snapshot(dir).await {
                Ok(after) if after == before => Some(before),
                Ok(_) => return conflict(),
                Err(response) => return response,
            }
        } else {
            outcome.saved_revision()
        };
        if let Some(rev) = shown {
            response.headers_mut().insert(REV_HEADER, HeaderValue::from(rev));
        }
    }
    if method == Method::GET || method == Method::HEAD || method == Method::OPTIONS || !response.status().is_success() {
        return response;
    }
    announce_route(&method, &path, pid.as_deref(), &actor, response).await
}

async fn announce_route(method: &Method, path: &str, pid: Option<&str>, actor: &str, response: Response) -> Response {
    let parts: Vec<&str> = path.trim_matches('/').split('/').collect();
    if method == Method::PUT && matches!(parts.as_slice(), ["dictionary"]) {
        if let Some(rev) = response.headers().get(crate::app::text_api::DICTIONARY_REV_HEADER).and_then(|v| v.to_str().ok()) {
            tell_windows(json!({"changed":"dictionary", "rev":rev, "by":actor}));
        }
        return response;
    }
    let what = match (method.as_str(), parts.as_slice()) {
        ("POST", ["projects"] | ["projects", _, "restore"]) | ("DELETE", ["projects", _]) => Some("projects"),
        ("POST", ["projects", _, "casting"]) => Some("casting"),
        ("POST", ["projects", _, "casting", "library"]) | ("DELETE", ["casting", "library", _]) => Some("casting_library"),
        ("POST", ["voices", "get" | "rename" | "delete"]) | ("POST", ["projects", _, "speaker-voice"]) | ("POST", ["record", "stop"]) => Some("voices"),
        (_, ["engine", "select" | "preset" | "opts"])
        | (_, ["engine", "openrouter" | "proxy", "settings"])
        | (_, ["engine", "server", "key"])
        | ("POST", ["engine", "openrouter", "catalog", "refresh"])
        | (_, ["settings", "launch"])
        | ("POST", ["setup", "import" | "browse" | "remove"]) => Some("settings"),
        _ => None,
    };
    if let Some(what) = what {
        tell_windows(json!({ "changed": what, "pid": pid, "by": actor }));
    }
    let kind = match (method.as_str(), parts.as_slice()) {
        ("POST", ["projects", _, route]) if JOB_ROUTES.contains(route) => route.replace('-', "_"),
        ("POST", ["voices", "download-pack"]) => "voices_pack".into(),
        _ => return response,
    };
    let (head, body) = response.into_parts();
    // the answer is already whole in memory (a JSON reply); a ready result of detect-text can be large
    let bytes = match axum::body::to_bytes(body, usize::MAX).await {
        Ok(bytes) => bytes,
        Err(error) => {
            tracing::error!("[ERROR] {method} {path}: its answer could not be read to tell the windows of its job: {error}");
            return (StatusCode::INTERNAL_SERVER_ERROR, format!("the answer of {method} {path} could not be read: {error}")).into_response();
        }
    };
    let answer = serde_json::from_slice::<Value>(&bytes).ok();
    // an answer without a job_id started none: the result was ready (separate, detect-text)
    if let Some(job_id) = answer.as_ref().and_then(|answer| answer.get("job_id")).and_then(Value::as_str) {
        let made = answer.as_ref().and_then(|answer| answer.get("project_id")).and_then(Value::as_str)
            .filter(|id| crate::platform::workspace::is_pid(id));
        tell_windows(json!({ "changed": "jobs", "job_id": job_id, "kind": kind, "pid": pid, "project_id": made, "by": actor }));
        if made.is_some() && made != pid {
            tell_windows(json!({ "changed": "projects", "pid": made, "by": actor }));
        }
    }
    Response::from_parts(head, Body::from(bytes))
}

// ---------------------------------------------------------------- the tools

/// The tools that work in the studio's window, in front of the user.
pub(super) fn tools() -> Vec<Tool> {
    vec![
        // ---------------------------------------------------------------- the window: what the user sees
        Tool {
            name: "ui_screenshot",
            description: "A picture of the studio's window as the user sees it now. Use it to check what a change looks like, and before clicking anything. The window must be visible (not minimised); ui_read_page works either way.",
            schema: || object(json!({ "max_width": { "type": "integer", "description": "pixels, 1600 by default" } }), &[]),
            call: |args| window("screenshot", args, 30),
        },
        Tool {
            name: "ui_read_page",
            description: "Every visible control of the window, one per line: its ref (e12), kind, label, value and on/off. A row of a list reads as one line with its controls - a Speech block `block 3 Anna ready 3.4s: ...: e40 Speaker=\"Anna\", e41 Block 3 text=\"...\", e42 Play` and a Listening line `line 2 0:04 Speaker 1: ...: e50 Speaker=\"Speaker 1\", e51 Play this line` - and an open dialog (a confirmation, the settings) is listed first. A key or password field reads only as filled or empty. Refs are what ui_click, ui_type and ui_select take; read the page again after it changes.",
            schema: nothing,
            call: |args| window("read_page", args, 15),
        },
        Tool {
            name: "ui_click",
            description: "Click a control of the window like the user would: by ref from ui_read_page, or by its visible label in text. The control is highlighted for the user. Deleting a project or a saved cast asks in a dialog of the page: click its confirm button only when the user asked for the deletion.",
            schema: || object(json!({ "ref": { "type": "string" }, "text": { "type": "string" } }), &[]),
            call: |args| window("click", args, 15),
        },
        Tool {
            name: "ui_type",
            description: "Type into a field of the window (replaces its text) by ref or by its label in text; submit presses Enter after. A block's text saves a moment after typing stops and when it loses focus, which this does.",
            schema: || object(json!({ "ref": { "type": "string" }, "text": { "type": "string", "description": "the field's label, when there is no ref" }, "value": { "type": "string" }, "submit": { "type": "boolean" } }), &["value"]),
            call: |args| window("type", args, 15),
        },
        Tool {
            name: "ui_select",
            description: "Choose an option of a list in the window (a <select>: a block's engine or take, a speaker's engine, a new project's engine, split and language, a Listening line's speaker, the player's speed). A voice field is a combobox: ui_click it, then ui_click its option.",
            schema: || object(json!({ "ref": { "type": "string" }, "text": { "type": "string" }, "value": { "type": "string" } }), &["value"]),
            call: |args| window("select", args, 15),
        },
        Tool {
            name: "ui_press_key",
            description: "Press a key in the window, modifiers joined by +: Space plays and pauses the open Listening recording, Ctrl+F opens the search of the open project, Ctrl+Z and Ctrl+Shift+Z (or Ctrl+Y) undo and redo, Ctrl+1 and Ctrl+2 open Speech and Listening, Ctrl+N starts a new project, Ctrl+K the command palette (type an action's name, then Enter), Ctrl+, the settings, F1 the help, F10 full screen, ? the list of shortcuts; in a Listening transcript ArrowLeft/ArrowRight move the word selection and Delete cuts it; Escape closes a dialog or a menu, Enter, Tab. These are the keys as they come: the user can change them in Settings > Keyboard shortcuts, and ? lists the current ones.",
            schema: || id_only("key", "the key"),
            call: |args| window("press_key", args, 15),
        },
        Tool {
            name: "ui_scroll",
            description: "Scroll the page (direction down or up, amount in pixels), or bring a control into view by ref or text.",
            schema: || object(json!({ "direction": { "type": "string", "enum": ["down", "up"] }, "amount": { "type": "integer" }, "ref": { "type": "string" }, "text": { "type": "string" } }), &[]),
            call: |args| window("scroll", args, 15),
        },
        Tool {
            name: "ui_navigate",
            description: "Open a mode of the studio: speech (voicing text), listening (recognising speech and checking a voicing) or talk (a spoken conversation with an agent: say_* and voice_listen*).",
            schema: || object(json!({ "view": { "type": "string", "enum": ["speech", "listening", "talk"] } }), &["view"]),
            call: |args| window("navigate", args, 15),
        },
        Tool {
            name: "editor_open",
            description: "Open a project in the window in front of the user: a Speech project in Speech, a Listening recording in Listening (the mode switches to it). pid from projects_list.",
            schema: || object(json!({ "pid": { "type": "string" } }), &["pid"]),
            call: |args| window("editor_open", args, 15),
        },
        Tool {
            name: "editor_state",
            description: "What the window shows now: the mode and the open project - its name, its blocks (Speech: id, speaker, text, state, hidden) or lines (Listening: id, speaker, start, end, text), what is selected and playing, whether it is voicing or working. open is null on a start screen.",
            schema: nothing,
            call: |args| window("editor_state", args, 15),
        },
        Tool {
            name: "editor_select",
            description: "Select a block (Speech) or a line (Listening) of the open project by its id and bring it into view, highlighted for the user: show them what you are talking about or about to change.",
            schema: || id_only("id", "the block's or line's id from editor_state"),
            call: |args| window("editor_select", args, 15),
        },
        Tool {
            name: "editor_propose_edits",
            description: "Show a plan for manual review in the open Speech editor. Use fresh editor_state coordinates and complete project_get text at the same _studio_rev. Each nonempty [start,end) counts Unicode scalars in the original block; before must match exactly. A pending receipt is not approval or a save. Never confirm for the person or replay a plan.",
            schema: || {
                let mut schema = object(json!({
                    "plan_id":{"type":"string","minLength":1},
                    "editor_token":{"type":"string","minLength":1},
                    "base_rev":{"type":"integer","minimum":0,"maximum":9007199254740991u64},
                    "edits":{"type":"array","minItems":1,"items":{
                        "type":"object","additionalProperties":false,
                        "required":["chapter_id","block_id","start","end","before","after"],
                        "properties":{
                            "chapter_id":{"type":"string","minLength":1},
                            "block_id":{"type":"string","minLength":1},
                            "start":{"type":"integer","minimum":0,"maximum":9007199254740991u64},
                            "end":{"type":"integer","minimum":0,"maximum":9007199254740991u64},
                            "before":{"type":"string","minLength":1},
                            "after":{"type":"string"}
                        }
                    }}
                }), &["plan_id","editor_token","base_rev","edits"]);
                schema["additionalProperties"] = json!(false);
                schema
            },
            call: |args| window("editor_propose_edits", args, 15),
        },
        // ---------------------------------------------------------------- the player, for the user to hear
        Tool {
            name: "player_state",
            description: "What the studio's player plays now: in an open Speech project the block playing and its take, whether it is paused and the blocks queued after it, in an open Listening recording the moment and length; the position, length, volume and speed, and a library voice's sample when one plays. Nothing plays: playing false.",
            schema: nothing,
            call: |args| window("player_state", args, 15),
        },
        Tool {
            name: "player_play",
            description: "Play for the user to hear, in the window. In an open Speech project: a block's active take (id), or with on true everything from that block to the end, voicing first the blocks that are not voiced yet (as Listen from here does), or on from where it was paused (neither); take plays that take of the block instead of its active one, and while the block plays it switches to it from the same moment (A/B of two takes). In an open Listening recording: a line from its start to its end (id), or from a moment (from, seconds), or on from where it stopped (neither). voice plays a library voice's sample instead, on any screen.",
            schema: || object(json!({ "id": { "type": "string", "description": "block or line id from editor_state" }, "on": { "type": "boolean" }, "from": { "type": "number", "minimum": 0 }, "voice": { "type": "string", "description": "voice name from voices_list" }, "take": { "type": "integer", "minimum": 1, "description": "a take number of the block (editor_state)" } }), &[]),
            call: |args| window("player_play", args, 20),
        },
        Tool {
            name: "player_pause",
            description: "Pause what the studio's player plays; player_play without id, from or voice goes on from there (a Speech project keeps its queue). A library voice's sample stops.",
            schema: nothing,
            call: |args| window("player_pause", args, 15),
        },
        Tool {
            name: "player_seek",
            description: "Move the player to seconds: in the take that plays (Speech) or in the recording (Listening).",
            schema: || object(json!({ "seconds": { "type": "number", "minimum": 0 } }), &["seconds"]),
            call: |args| window("player_seek", args, 15),
        },
        Tool {
            name: "player_set",
            description: "Set the player's volume (0 to 1) and, in an open Speech project or Listening recording, its speed as its list offers it (0.75, 1, 1.25, 1.5 or 2); in a Listening recording loop plays the phrase under the playhead round and round until it is set false.",
            schema: || object(json!({ "volume": { "type": "number", "minimum": 0, "maximum": 1 }, "rate": { "type": "number", "enum": [1, 0.75, 1.25, 1.5, 2] }, "loop": { "type": "boolean" } }), &[]),
            call: |args| window("player_set", args, 15),
        },
        Tool {
            name: "ui_open_settings",
            description: "Open the settings window at a section: models (default), cloud (the keys of OpenRouter, Google, fal and Runware and the spending), quality, network (the proxy), interface, shortcuts (keyboard bindings), voicegate (speaker verification), agent (this connection and who answers in the Assistant panel), api (the OpenAI-compatible API for other programs), privacy, about.",
            schema: || object(json!({ "section": { "type": "string", "enum": ["models", "cloud", "quality", "network", "interface", "shortcuts", "voicegate", "agent", "api", "privacy", "about"] } }), &[]),
            call: |args| window("open_settings", args, 15),
        },
        Tool {
            name: "ui_open_help",
            description: "Open the help window: how the studio works, its features, the support links.",
            schema: nothing,
            call: |args| window("open_help", args, 15),
        },
        Tool {
            name: "ui_notify",
            description: "Show the user a short message in the studio's window for a few seconds and put it into its activity log: what you did, what you need from them. tone: info (default), success or error.",
            schema: || object(json!({ "text": { "type": "string" }, "tone": { "type": "string", "enum": ["info", "success", "error"] } }), &["text"]),
            call: |args| window("notify", args, 15),
        },
        Tool {
            name: "ui_console",
            description: "The errors and warnings the studio's window logged lately, newest last: what went wrong on the page when a button did nothing.",
            schema: nothing,
            call: |args| window("console", args, 15),
        },
    ]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::{context::{carry, carry_job}, revisions::{forget, revision, revision_at, save_with_revision}};
    use crate::AppState;
    use crate::jobs::JobFn;
    use crate::listening::{self, Line, ListenProject};
    use std::sync::Arc;

    /// The bridge is one for the whole process: tests that open windows or wait for answers take turns.
    static TURN: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

    /// The next message of the stream as JSON, within a second.
    async fn next(receiver: &mut tokio::sync::broadcast::Receiver<String>) -> Value {
        let message = tokio::time::timeout(Duration::from_secs(1), receiver.recv()).await.expect("a message within a second").expect("the stream is open");
        serde_json::from_str(&message).unwrap()
    }

    /// The next message about project `pid`, skipping the other tests' notices.
    async fn next_about(receiver: &mut tokio::sync::broadcast::Receiver<String>, pid: &str) -> Value {
        loop {
            let message = next(receiver).await;
            if message["pid"] == pid || message["project_id"] == pid {
                return message;
            }
        }
    }

    #[tokio::test]
    async fn editor_state_explains_unavailable_speech_coordinates_only() {
        let _turn = TURN.lock().await;
        let mut page = events::subscribe();
        let window = bridge().sequence.fetch_add(1, Ordering::Relaxed);
        open_windows().push(window);
        let _listening = Listening(window);
        for open in [
            json!({"kind":"speech","pid":"book"}),
            json!({"kind":"speech","pid":"book","editor_token":"fresh","base_rev":0}),
            json!({"kind":"listening","pid":"audio"}),
            Value::Null,
        ] {
            let asked = tokio::spawn(ask_window("editor_state", json!({}), 5));
            let id = loop {
                let event = next(&mut page).await;
                if event["command"] == "editor_state" && event["window"] == window {
                    break event["id"].as_str().unwrap().to_owned();
                }
            };
            let answer = WindowAnswer { id, result: json!({"open":open}), error: None };
            assert_eq!(window_result(Json(answer)).await, StatusCode::NO_CONTENT);
            let reply = asked.await.unwrap().unwrap();
            if open["kind"] == "speech" && open["base_rev"].is_null() {
                assert_eq!(reply["open"], json!({"kind":"speech","pid":"book","editor_token":null,
                    "base_rev":null,"reason":"edit_proposal_unavailable"}));
            } else {
                assert_eq!(reply["open"], open);
            }
        }
    }

    #[tokio::test]
    async fn proposal_literals_survive_sse_and_lost_receipts_do_not_invite_replay() {
        let _turn = TURN.lock().await;
        let mut stream = window_events().await.into_body().into_data_stream();
        let before = r#"Use {"x":1} here."#;
        let after = r#"Write {"x":2} instead."#;
        let command = "editor_propose_edits";
        let plan = json!({"plan_id":"literal1","editor_token":"session1","base_rev":7,
            "edits":[{"chapter_id":"c","block_id":"b","start":0,"end":before.chars().count(),
                "before":before,"after":after}]});
        let mut private = plan.clone();
        private["edits"][0]["block_id"] = json!(r#"id {"grantToken":"hidden"}"#);
        let rejected = ask_window(command, private, 0).await.unwrap_err();
        assert_eq!(rejected, "Invalid edit proposal metadata");

        let timeout = ask_window(command, plan.clone(), 0).await.unwrap_err();
        assert!(timeout.contains("editor_state") && timeout.contains("wait for the person's decision"));
        assert!(timeout.contains("Do not replay") && !timeout.contains("call the tool again"));
        let delivered = tokio::time::timeout(Duration::from_secs(1), async {
            loop {
                let frame = futures_util::StreamExt::next(&mut stream).await.unwrap().unwrap();
                let data = String::from_utf8_lossy(&frame);
                let event: Value = serde_json::from_str(data.trim().trim_start_matches("data:").trim()).unwrap();
                if event["command"] == command {
                    break event;
                }
            }
        }).await.unwrap();
        assert_eq!(delivered["args"], plan);
        assert!(!pending().contains_key(delivered["id"].as_str().unwrap()));
    }

    #[tokio::test]
    async fn proposal_reaches_only_the_focused_editor_and_returns_a_checked_receipt() {
        let _turn = TURN.lock().await;
        let mut page = events::subscribe();
        let window = bridge().sequence.fetch_add(1, Ordering::Relaxed);
        open_windows().push(window);
        let _listening = Listening(window);
        let tool = super::super::tools().iter().find(|tool| tool.name == "editor_propose_edits").unwrap();
        let plan = json!({"plan_id":"plan1","editor_token":"session1","base_rev":7,
            "edits":[{"chapter_id":"c","block_id":"b","start":0,"end":1,"before":"𐐀","after":"new"}]});
        for key in ["apply","pid","action","confirmed"] {
            let mut bad = plan.clone();
            bad[key] = json!(true);
            assert!(ask_window(tool.name, bad, 0).await.unwrap_err().contains("Invalid edit proposal"));
        }
        let receipt = json!({"plan_id":"plan1","status":"pending","count":1});
        for valid in [true, false] {
            let args = plan.clone();
            let asked = tokio::spawn(async move { run_tool(tool, &args, Caller::Agent).await });
            let event = loop {
                let event = next(&mut page).await;
                if event["command"] == tool.name {
                    break event;
                }
            };
            assert_eq!(event["window"], window);
            assert_eq!(event["args"], plan);
            let text = if valid { receipt.to_string() } else { plan.to_string() };
            let answer = WindowAnswer { id: event["id"].as_str().unwrap().into(), result: json!({"text":text}), error: None };
            assert_eq!(window_result(Json(answer)).await, StatusCode::NO_CONTENT);
            let reply = asked.await.unwrap();
            if valid {
                let Answer::Window(result) = reply.unwrap() else { panic!("expected a window receipt") };
                assert_eq!(result, receipt);
            } else {
                assert!(reply.is_err());
            }
        }
    }

    #[tokio::test]
    async fn window_commands_keep_routing_but_not_session_credentials_on_the_bus() {
        let _turn = TURN.lock().await;
        let mut page = events::subscribe();
        let window = bridge().sequence.fetch_add(1, Ordering::Relaxed);
        open_windows().push(window);
        let _listening = Listening(window);
        let args = json!({"ref":"e12","grantToken":"hidden-grant","sessionParameters":{"key":"hidden-key"}});
        let asked = tokio::spawn(ask_window("session_probe", args, 5));
        loop {
            let event = next(&mut page).await;
            if event["command"] != "session_probe" {
                continue;
            }
            assert_eq!(event["window"], window);
            assert_eq!(event["args"], json!({"ref":"e12"}));
            let result = json!({"status":"ready","stage":{"text":"hidden-stage"},"error":"hidden-error"});
            let answer = WindowAnswer { id: event["id"].as_str().unwrap().into(), result, error: None };
            assert_eq!(window_result(Json(answer)).await, StatusCode::NO_CONTENT);
            break;
        }
        assert_eq!(asked.await.unwrap().unwrap(), json!({"status":"ready"}));
    }

    #[tokio::test]
    async fn window_result_and_error_are_projected_before_delivery() {
        let _turn = TURN.lock().await;
        let mut page = events::subscribe();
        let window = bridge().sequence.fetch_add(1, Ordering::Relaxed);
        open_windows().push(window);
        let _listening = Listening(window);
        for failed in [false, true] {
            let asked = tokio::spawn(ask_window("privacy_probe", json!({}), 5));
            let command = loop {
                let event = next(&mut page).await;
                if event["command"] == "privacy_probe" {
                    break event;
                }
            };
            let result = json!({"type":"recording","label":"closed-name","path":"closed-path",
                "audio":"closed-audio","status":"ready","progress":{"text":"closed-text"}});
            let error = failed.then(|| format!("failed: {result}"));
            let answer = WindowAnswer { id:command["id"].as_str().unwrap().into(), result, error };
            assert_eq!(window_result(Json(answer)).await, StatusCode::NO_CONTENT);
            let reply = asked.await.unwrap();
            assert_eq!(reply.is_err(), failed);
            assert!(!format!("{reply:?}").contains("closed-"));
            assert!(format!("{reply:?}").contains("ready"));
        }
    }

    #[tokio::test]
    async fn a_command_reaches_the_window_and_its_answer_comes_back_by_id() {
        let _turn = TURN.lock().await;
        let mut page = events::subscribe();
        let window = u64::MAX - 100;
        open_windows().push(window);
        let asked = tokio::spawn(ask_window("probe", json!({ "x": 1 }), 5));
        let command = loop {
            let message = next(&mut page).await;
            if message["command"] == "probe" {
                break message;
            }
        };
        assert_eq!((command["window"].as_u64(), command["args"]["x"].as_i64()), (Some(window), Some(1)));
        let id = command["id"].as_str().unwrap().to_string();
        let stranger = window_result(Json(WindowAnswer { id: "w-none".into(), result: json!(null), error: None })).await;
        assert_eq!(stranger, StatusCode::NOT_FOUND, "an answer to nothing asked is refused");
        let taken = window_result(Json(WindowAnswer { id: id.clone(), result: json!({ "pid": "p1" }), error: None })).await;
        assert_eq!(taken, StatusCode::NO_CONTENT);
        assert_eq!(asked.await.unwrap().unwrap(), json!({ "pid": "p1" }));
        assert!(!pending().contains_key(&id));

        let failing = tokio::spawn(ask_window("refuse", json!({}), 5));
        let command = loop {
            let message = next(&mut page).await;
            if message["command"] == "refuse" {
                break message;
            }
        };
        window_result(Json(WindowAnswer { id: command["id"].as_str().unwrap().into(), result: Value::Null, error: Some("nothing to undo".into()) })).await;
        assert_eq!(failing.await.unwrap().unwrap_err(), "nothing to undo", "the page's error is the tool's");
        open_windows().retain(|open| *open != window);
    }

    #[tokio::test]
    async fn a_window_that_does_not_answer_times_out_and_no_window_is_said_at_once() {
        let _turn = TURN.lock().await;
        let saved: Vec<u64> = std::mem::take(&mut *open_windows());
        let started = std::time::Instant::now();
        let none = ask_window("probe", json!({}), 30).await.unwrap_err();
        assert!(none.contains("window is not open") && started.elapsed() < Duration::from_secs(1), "{none}");

        let _page = events::subscribe();
        let window = u64::MAX - 101;
        open_windows().push(window);
        let silent = ask_window("probe", json!({}), 1).await.unwrap_err();
        assert!(silent.contains("did not answer 'probe' within 1 s"), "{silent}");
        assert!(pending().is_empty(), "a command given up on is not left waiting");
        open_windows().retain(|open| *open != window);
        open_windows().extend(saved);
    }


    #[tokio::test]
    async fn a_command_to_a_window_that_closed_fails_at_once() {
        let _turn = TURN.lock().await;
        let _stream = events::subscribe();
        let window = bridge().sequence.fetch_add(1, Ordering::Relaxed);
        open_windows().push(window);
        let listening = Listening(window);
        let asked = tokio::spawn(ask_window("read_page", json!({}), 300));
        while !bridge().pending.lock().unwrap().values().any(|(to, _)| *to == window) {
            tokio::task::yield_now().await;
        }
        drop(listening);
        let answer = tokio::time::timeout(Duration::from_secs(5), asked).await.expect("an answer before the timeout").unwrap();
        assert!(answer.unwrap_err().contains("closed"));
    }

    #[tokio::test]
    async fn a_window_tool_without_a_window_says_so_through_the_protocol() {
        let _turn = TURN.lock().await;
        let saved: Vec<u64> = std::mem::take(&mut *open_windows());
        let body = json!({ "jsonrpc": "2.0", "id": 9, "method": "tools/call", "params": { "name": "ui_click", "arguments": { "text": "Export" } } });
        let response = crate::mcp::handle(HeaderMap::new(), axum::body::Bytes::from(body.to_string())).await;
        let reply: Value = serde_json::from_slice(&axum::body::to_bytes(response.into_body(), 1 << 20).await.unwrap()).unwrap();
        open_windows().extend(saved);
        assert_eq!(reply["result"]["isError"], true);
        assert!(reply["result"]["content"][0]["text"].as_str().unwrap().contains("window is not open"), "{reply}");
    }

    #[tokio::test]
    async fn the_stream_names_the_window_first_and_forgets_it_when_it_closes() {
        let _turn = TURN.lock().await;
        let response = window_events().await;
        assert!(response.headers()[header::CONTENT_TYPE].to_str().unwrap().starts_with("text/event-stream"));
        let mut stream = response.into_body().into_data_stream();
        let first = futures_util::StreamExt::next(&mut stream).await.unwrap().unwrap();
        let hello: Value = serde_json::from_str(String::from_utf8_lossy(&first).trim().trim_start_matches("data:").trim()).unwrap();
        let window = hello["window"].as_u64().expect("the first message names the window");
        assert_eq!(open_windows().last(), Some(&window));
        tell_windows(json!({ "changed": "voices", "by": "agent" }));
        // the bus is the process's: other tests' notices may come first
        let ours = tokio::time::timeout(Duration::from_secs(1), async {
            loop {
                let next = futures_util::StreamExt::next(&mut stream).await.unwrap().unwrap();
                if String::from_utf8_lossy(&next).contains("\"changed\":\"voices\"") {
                    break;
                }
            }
        });
        assert!(ours.await.is_ok(), "the notice reaches the window");
        drop(stream);
        assert!(!open_windows().contains(&window), "a closed stream is no longer a window");
    }

    #[test]
    fn a_command_goes_to_the_window_the_person_turned_to() {
        let _turn = TURN.blocking_lock();
        let (older, newer) = (u64::MAX - 20, u64::MAX - 21);
        open_windows().extend([older, newer]);
        let place = |window: u64| open_windows().iter().position(|open| *open == window).unwrap();
        assert!(place(newer) > place(older), "the window opened last is asked first");
        assert!(focus_window(older));
        assert!(place(older) > place(newer), "the one the person turned to is asked now");
        assert!(!focus_window(u64::MAX - 22), "a window that is not open is not taken");
        open_windows().retain(|open| *open != older && *open != newer);
    }

    #[test]
    fn every_window_tool_asks_the_window_and_no_other_tool_does() {
        const BUILT_IN: &[&str] = &["screenshot", "read_page", "click", "type", "select", "press_key", "scroll", "console"];
        const APP: &[&str] = &["navigate", "open_settings", "open_help", "notify", "editor_open", "editor_state", "editor_select", "editor_propose_edits", "player_state", "player_play", "player_pause", "player_seek", "player_set"];
        for tool in super::super::tools() {
            let windowed = tool.name.starts_with("ui_") || tool.name.starts_with("editor_") || tool.name.starts_with("player_");
            let schema = (tool.schema)();
            let args = json!({});
            match (tool.call)(&args) {
                Ok(Call { payload: Payload::Window { command, seconds, .. }, .. }) => {
                    assert!(windowed, "{} asks the window but is not named ui_, editor_ or player_", tool.name);
                    assert!(seconds >= 15, "{} gives the window {seconds} s", tool.name);
                    assert!(BUILT_IN.contains(&command) || APP.contains(&command), "{} asks for {command}, which the page does not know", tool.name);
                    // editor_open takes the project to open; the rest work on what the window shows
                    assert!(tool.name == "editor_open" || schema["properties"].get("pid").is_none(), "{} works in the window, not on a pid", tool.name);
                }
                _ => assert!(!windowed, "{} is named for the window but does not ask it", tool.name),
            }
        }
    }

    #[test]
    fn window_tools_that_only_look_are_read_only() {
        for name in ["ui_screenshot", "ui_read_page", "ui_console"] {
            assert_eq!(annotations(name)["readOnlyHint"], true, "{name}");
        }
        for name in ["ui_click", "ui_type", "ui_navigate"] {
            assert_eq!(annotations(name)["readOnlyHint"], false, "{name}");
        }
    }

    /// A studio in miniature behind the middleware: a project saved by PATCH and PUT, and a job.
    fn tracked(workspace: PathBuf) -> Router {
        use axum::extract::Path as Segment;
        use axum::routing::{get, post};
        let root = Workspace(workspace.clone());
        let recordings = workspace.clone();
        let save = move |pid: String| {
            let dir = workspace.join(&pid);
            async move {
                let result = tokio::task::spawn_blocking(carry(move || {
                    std::fs::create_dir_all(&dir).unwrap();
                    save_with_revision(&dir, || crate::platform::fs::write_atomic(&dir.join("project.json"), b"{}"))
                })).await.unwrap();
                match result {
                    Ok(()) => Json(json!({ "segments": [] })).into_response(),
                    Err(error) => (StatusCode::INTERNAL_SERVER_ERROR, error).into_response(),
                }
            }
        };
        let (put_save, patch_save, dictionary_save, text_save) = (save.clone(), save.clone(), save.clone(), save);
        Router::new()
            .route(
                "/listen/{pid}",
                get(|| async { Json(json!({ "lines": [] })) }).put(move |Segment(pid): Segment<String>| {
                    let recordings = recordings.clone();
                    async move {
                        let result = tokio::task::spawn_blocking(carry(move || {
                            let mut project = ListenProject::new("Audio", "source.wav", "recording");
                            project.lines.push(Line { text: "editor".into(), ..Default::default() });
                            listening::save(&recordings, &pid, &project).map(|()| project)
                        })).await.unwrap();
                        match result {
                            Ok(project) => Json(project).into_response(),
                            Err(error) => (StatusCode::BAD_REQUEST, error).into_response(),
                        }
                    }
                }),
            )
            .route("/listen/watch", get(|| async { "watch" }))
            .route("/listen/watch/stop", post(|| async { "stop" }))
            .route("/listen/{pid}/audio", get(|| async { "audio" }))
            .route("/listen/{pid}/transcribe", post(|| async { "transcribe" }))
            .route("/listen/{pid}/check", post(|| async { "check" }))
            .route(
                "/projects/{pid}",
                get(|| async { Json(json!({ "segments": [] })) })
                    .patch(move |Segment(pid): Segment<String>| patch_save(pid))
                    .put(move |Segment(pid): Segment<String>| put_save(pid)),
            )
            .route(
                "/projects/{pid}/dictionary",
                get(|| async { Json(json!({ "entries": [] })) }).put(move |Segment(pid): Segment<String>| dictionary_save(pid)),
            )
            .route("/projects/{pid}/text", post(move |Segment(pid): Segment<String>| text_save(pid)))
            .route("/projects/{pid}/synth", post(|| async { Json(json!({ "job_id": "j9" })) }))
            .route("/projects/{pid}/files", get(|| async { Json(json!({ "dir": "x" })) }))
            .route("/voices/rename", post(|| async { Json(json!({ "voices": [] })) }))
            .layer(axum::middleware::from_fn(track))
            .layer(axum::Extension(root))
    }

    async fn send(router: &Router, method: Method, path: &str, headers: &[(&str, &str)]) -> Response {
        let mut request = Request::builder().method(method).uri(path);
        for (name, value) in headers {
            request = request.header(*name, *value);
        }
        router.clone().oneshot(request.body(Body::empty()).unwrap()).await.unwrap()
    }

    async fn assert_error(response: Response, status: StatusCode, code: &str) {
        assert_eq!(response.status(), status);
        assert!(!response.headers().contains_key(REV_HEADER));
        let bytes = axum::body::to_bytes(response.into_body(), 1 << 16).await.unwrap();
        let error: Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(error["error"], code);
        assert!(!error["detail"].as_str().unwrap().is_empty());
    }

    fn project_changes(rx: &mut tokio::sync::broadcast::Receiver<String>, pid: &str) -> Vec<Value> {
        let mut changes = Vec::new();
        loop {
            match rx.try_recv() {
                Ok(text) => {
                    let message: Value = serde_json::from_str(&text).unwrap();
                    if message["pid"] == pid && message["changed"] == "project" {
                        changes.push(message);
                    }
                }
                Err(tokio::sync::broadcast::error::TryRecvError::Empty) => return changes,
                Err(error) => panic!("{error}"),
            }
        }
    }

    #[tokio::test]
    async fn moved_project_keeps_the_migrated_number_but_not_window_undo_rights() {
        let old = tempfile::tempdir().unwrap();
        let new = tempfile::tempdir().unwrap();
        let dir = old.path().join("reopened");
        tokio::fs::create_dir(&dir).await.unwrap();
        tokio::fs::write(dir.join("project.json"), b"legacy").await.unwrap();
        let first = tracked(old.path().to_owned());
        let path = "/projects/reopened";
        let tab = [(WINDOW_HEADER, "one")];
        let mut page = events::subscribe();
        let legacy = send(&first, Method::GET, path, &[]).await;
        assert_eq!(legacy.headers()[REV_HEADER], "0");
        assert_eq!(std::fs::read_dir(old.path()).unwrap().count(), 1);
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1);
        tokio::fs::write(old.path().join(".reopened.rev"), b"7").await.unwrap();
        let saved = send(&first, Method::PUT, "/projects/reopened?%72ev=%37", &tab).await;
        assert_eq!(saved.headers()[REV_HEADER], "8");
        forget(&dir);
        let moved = new.path().join("reopened");
        tokio::fs::rename(&dir, &moved).await.unwrap();
        assert_eq!(std::fs::read_dir(old.path()).unwrap().count(), 0);
        assert_eq!(std::fs::read_dir(&moved).unwrap().count(), 2);
        let reopened = tracked(new.path().to_owned());
        let stale = send(&reopened, Method::PUT, "/projects/reopened?rev=7", &tab).await;
        assert_error(stale, StatusCode::CONFLICT, PROJECT_CHANGED).await;
        assert_eq!(tokio::fs::read(moved.join("project.json")).await.unwrap(), b"{}");
        let read = send(&reopened, Method::GET, "/projects/reopened?rev=%38", &tab).await;
        assert_eq!(read.headers()[REV_HEADER], "8");
        let fresh = send(&reopened, Method::PUT, path, &[tab[0], (REV_HEADER, "8")]).await;
        assert_eq!(fresh.headers()[REV_HEADER], "9");
        forget(&moved);
        let stale = send(&reopened, Method::PUT, "/projects/reopened?rev=8", &tab).await;
        assert_error(stale, StatusCode::CONFLICT, PROJECT_CHANGED).await;
        let changes = project_changes(&mut page, "reopened");
        assert_eq!(changes.len(), 2);
        assert_eq!(changes[0]["rev"], 8);
        assert_eq!(changes[1]["rev"], 9);
    }

    #[tokio::test]
    async fn restore_exceeds_the_deleted_and_recycled_numbers_before_accepting_get_or_put() {
        for (recycled, legacy, expected) in [(1, 0, 6), (9, 0, 10), (3, 12, 13)] {
            let root = tempfile::tempdir().unwrap();
            let bin = tempfile::tempdir().unwrap();
            let dir = root.path().join("restored");
            let item = bin.path().join("restored");
            let path = "/projects/restored";
            let tab = [(WINDOW_HEADER, "one")];
            let router = tracked(root.path().to_owned());
            tokio::fs::write(root.path().join(".restored.rev"), b"4").await.unwrap();
            let first = send(&router, Method::PUT, path, &tab).await;
            assert_eq!(first.headers()[REV_HEADER], "5");
            let (source, trash) = (dir.clone(), item.clone());
            tokio::task::spawn_blocking(move || {
                AppState::delete_with_revision(&source, || std::fs::rename(&source, trash).map_err(|e| e.to_string()))
            }).await.unwrap().unwrap();
            forget(&dir);
            tokio::fs::write(item.join(".project.rev"), recycled.to_string()).await.unwrap();
            let restored = serde_json::to_vec(&crate::speech::from_text("Restored", "Original text.", "Anna")).unwrap();
            tokio::fs::write(item.join("project.json"), &restored).await.unwrap();
            if legacy > 0 {
                tokio::fs::write(root.path().join(".restored.rev"), legacy.to_string()).await.unwrap();
            }
            let (opened, started) = tokio::sync::oneshot::channel();
            let (release, gate) = std::sync::mpsc::channel();
            let target = dir.clone();
            let restore = tokio::task::spawn_blocking(move || {
                AppState::restore_with_revision(&target, || {
                    std::fs::rename(item, &target).map_err(|e| e.to_string())?;
                    opened.send(()).unwrap();
                    gate.recv_timeout(Duration::from_secs(5)).unwrap();
                    Ok(())
                })
            });
            started.await.unwrap();
            for method in [Method::GET, Method::PUT] {
                assert_error(send(&router, method, path, &tab).await, StatusCode::CONFLICT, PROJECT_CHANGED).await;
            }
            release.send(()).unwrap();
            restore.await.unwrap().unwrap();
            assert_eq!(std::fs::read_dir(root.path()).unwrap().count(), 1);
            assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 2);
            assert_eq!(tokio::fs::read_to_string(dir.join(".project.rev")).await.unwrap(), expected.to_string());
            for restart in [false, true] {
                if restart {
                    forget(&dir);
                }
                for method in [Method::GET, Method::PUT] {
                    let stale = send(&router, method, path, &[tab[0], (REV_HEADER, "5")]).await;
                    assert_error(stale, StatusCode::CONFLICT, PROJECT_CHANGED).await;
                }
                let read = send(&router, Method::GET, path, &tab).await;
                assert_eq!(read.headers()[REV_HEADER].to_str().unwrap(), expected.to_string());
                assert_eq!(tokio::fs::read(dir.join("project.json")).await.unwrap(), restored);
            }
            let fresh = send(&router, Method::PUT, path, &[tab[0], (REV_HEADER, &expected.to_string())]).await;
            assert_eq!(fresh.headers()[REV_HEADER].to_str().unwrap(), (expected + 1).to_string());
        }
    }

    #[tokio::test]
    async fn explicit_restore_finishes_put_back_and_interrupted_return_without_reviving_window_undo() {
        for interrupted in [false, true] {
            let root = tempfile::tempdir().unwrap();
            let bin = tempfile::tempdir().unwrap();
            let dir = root.path().join("putback");
            let item = bin.path().join("putback");
            let path = "/projects/putback";
            let tab = [(WINDOW_HEADER, "one")];
            let router = tracked(root.path().to_owned());
            let original = serde_json::to_vec(&crate::speech::from_text("Book", "Before.", "Anna")).unwrap();
            let source = dir.clone();
            let data = original.clone();
            RequestContext::new("window:one".into(), Some(0)).document(0, true).run(async move {
                tokio::task::spawn_blocking(carry(move || {
                    std::fs::create_dir(&source).unwrap();
                    save_with_revision(&source, || crate::platform::fs::write_atomic(&source.join("project.json"), &data))
                })).await.unwrap().unwrap();
            }).await;
            let mut page = events::subscribe();
            let target = dir.clone();
            tokio::task::spawn_blocking(move || {
                AppState::delete_with_revision(&target, || std::fs::rename(&target, &item).map_err(|e| e.to_string())).unwrap();
                if interrupted {
                    let result = AppState::restore_with_revision(&target, || {
                        std::fs::rename(&item, &target).unwrap();
                        Err("interrupted after move".into())
                    });
                    assert_eq!(result.unwrap_err(), "interrupted after move");
                } else {
                    forget(&target);
                    std::fs::rename(&item, &target).unwrap();
                }
                forget(&target);
            }).await.unwrap();
            for method in [Method::GET, Method::PUT] {
                assert_error(send(&router, method, path, &tab).await, StatusCode::CONFLICT, PROJECT_CHANGED).await;
            }
            let target = dir.clone();
            tokio::task::spawn_blocking(move || {
                AppState::restore_with_revision(&target, || panic!("no second trip to the bin"))
            }).await.unwrap().unwrap();
            assert_eq!(send(&router, Method::GET, path, &tab).await.headers()[REV_HEADER], "2");
            assert_eq!(tokio::fs::read(dir.join("project.json")).await.unwrap(), original);
            assert_eq!(std::fs::read_dir(root.path()).unwrap().count(), 1);
            assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 2);
            for method in [Method::GET, Method::PUT] {
                let stale = send(&router, method, path, &[tab[0], (REV_HEADER, "1")]).await;
                assert_error(stale, StatusCode::CONFLICT, PROJECT_CHANGED).await;
            }
            assert!(project_changes(&mut page, "putback").is_empty());
            let fresh = send(&router, Method::PUT, path, &[tab[0], (REV_HEADER, "2")]).await;
            assert_eq!(fresh.headers()[REV_HEADER], "3");
            let stale_undo = send(&router, Method::PUT, path, &[tab[0], (REV_HEADER, "1")]).await;
            assert_error(stale_undo, StatusCode::CONFLICT, PROJECT_CHANGED).await;
            assert_eq!(project_changes(&mut page, "putback").len(), 1);
            forget(&dir);
            assert_eq!(send(&router, Method::GET, path, &tab).await.headers()[REV_HEADER], "3");
        }
    }

    #[tokio::test]
    async fn failed_delete_preserves_the_project_and_failed_restore_is_not_readable_even_after_restart() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join("failure");
        let router = tracked(root.path().to_owned());
        let path = "/projects/failure";
        assert_eq!(send(&router, Method::PUT, path, &[]).await.headers()[REV_HEADER], "1");
        let document = serde_json::to_vec(&crate::speech::from_text("Full", "Original text.", "Anna")).unwrap();
        tokio::fs::write(dir.join("project.json"), &document).await.unwrap();
        let mut page = events::subscribe();
        let target = dir.clone();
        tokio::task::spawn_blocking(move || {
            let failed = AppState::delete_with_revision(&target, || Err("delete denied".into()));
            assert_eq!(failed.unwrap_err(), "delete denied");
            assert_eq!(revision_at(&target).unwrap(), 1);
            let bin = tempfile::tempdir().unwrap();
            let item = bin.path().join("failure");
            AppState::delete_with_revision(&target, || std::fs::rename(&target, &item).map_err(|e| e.to_string())).unwrap();
            std::fs::write(item.join(".project.rev"), b"9007199254740991").unwrap();
            let result = AppState::restore_with_revision(&target, || std::fs::rename(item, &target).map_err(|e| e.to_string()));
            assert!(result.unwrap_err().contains("exhausted"));
        }).await.unwrap();
        forget(&dir);
        for method in [Method::GET, Method::PUT] {
            assert_error(send(&router, method, path, &[]).await, StatusCode::CONFLICT, PROJECT_CHANGED).await;
        }
        assert_eq!(tokio::fs::read(dir.join("project.json")).await.unwrap(), document);
        assert!(project_changes(&mut page, "failure").is_empty());
    }

    #[tokio::test]
    async fn shared_actors_and_dictionary_writes_need_an_exact_base_and_jobs_break_undo() {
        let folder = tempfile::tempdir().unwrap();
        let router = tracked(folder.path().to_owned());
        let path = "/projects/exact";
        let mut page = events::subscribe();
        for (rev, identity) in [("0", vec![(AGENT_HEADER, "1")]), ("1", vec![])] {
            let mut headers = identity;
            headers.push((REV_HEADER, rev));
            assert_eq!(send(&router, Method::PUT, path, &headers).await.status(), StatusCode::OK);
            assert_error(send(&router, Method::PUT, path, &headers).await, StatusCode::CONFLICT, PROJECT_CHANGED).await;
        }
        let tab = [(WINDOW_HEADER, "one")];
        let dict = "/projects/exact/dictionary?rev=2";
        assert_eq!(send(&router, Method::PUT, dict, &tab).await.headers()[REV_HEADER], "3");
        assert_error(send(&router, Method::PUT, dict, &tab).await, StatusCode::CONFLICT, PROJECT_CHANGED).await;
        assert_error(send(&router, Method::GET, dict, &tab).await, StatusCode::CONFLICT, PROJECT_CHANGED).await;
        assert_error(send(&router, Method::GET, path, &[(REV_HEADER, "4")]).await, StatusCode::CONFLICT, PROJECT_CHANGED).await;
        let dir = folder.path().join("exact");
        let file = dir.join("project.json");
        let job = RequestContext::new("window:one".into(), Some(99)).run(async move {
            carry_job(move |()| save_with_revision(&dir, || crate::platform::fs::write_atomic(&dir.join("project.json"), b"job")))
        }).await;
        tokio::task::spawn_blocking(move || job(())).await.unwrap().unwrap();
        let stale = send(&router, Method::PUT, "/projects/exact?rev=3", &tab).await;
        assert_error(stale, StatusCode::CONFLICT, PROJECT_CHANGED).await;
        assert_eq!(tokio::fs::read(file).await.unwrap(), b"job");
        let changes = project_changes(&mut page, "exact");
        assert_eq!(changes.len(), 4);
        assert_eq!(changes[3], json!({"changed":"project", "pid":"exact", "rev":4, "by":"window:one", "job":true}));
    }

    #[tokio::test]
    async fn listening_requires_an_exact_revision_even_for_the_same_window() {
        let first = tempfile::tempdir().unwrap();
        let second = tempfile::tempdir().unwrap();
        let router = tracked(first.path().to_owned());
        let other = tracked(second.path().to_owned());
        let path = "/listen/recording1";
        let mut page = events::subscribe();
        let read = send(&router, Method::GET, path, &[]).await;
        assert_eq!(read.headers()[REV_HEADER], "0");
        assert!(!first.path().join("recording1").exists());
        assert!(project_changes(&mut page, "recording1").is_empty());
        let tab = [(WINDOW_HEADER, "one")];
        let saved = send(&router, Method::PUT, "/listen/recording%31?%72ev=%30", &tab).await;
        assert_eq!(saved.headers()[REV_HEADER], "1");
        let headers = [tab[0], (REV_HEADER, "1")];
        let (a, b) = tokio::join!(send(&router, Method::PUT, path, &headers), send(&router, Method::PUT, path, &headers));
        let (saved, refused) = if a.status().is_success() { (a, b) } else { (b, a) };
        assert_eq!(saved.status(), StatusCode::OK);
        assert_eq!(saved.headers()[REV_HEADER], "2");
        assert_error(refused, StatusCode::CONFLICT, PROJECT_CHANGED).await;
        assert_error(send(&router, Method::GET, path, &headers).await, StatusCode::CONFLICT, PROJECT_CHANGED).await;
        assert_eq!(send(&router, Method::GET, path, &[]).await.headers()[REV_HEADER], "2");
        assert_eq!(send(&other, Method::GET, path, &[]).await.headers()[REV_HEADER], "0");
        assert_eq!(send(&router, Method::GET, "/listen/recording2", &[]).await.headers()[REV_HEADER], "0");
        assert_eq!(project_changes(&mut page, "recording1").len(), 2);
        assert_eq!(send(&router, Method::PUT, path, &[]).await.headers()[REV_HEADER], "3");
    }

    #[tokio::test]
    async fn listening_job_cannot_overwrite_an_edit_after_its_snapshot() {
        let folder = tempfile::tempdir().unwrap();
        let pid = "asrresult";
        let path = "/listen/asrresult";
        let dir = folder.path().join(pid);
        let file = dir.join("project.json");
        tokio::fs::create_dir(&dir).await.unwrap();
        let original = ListenProject::new("Audio", "source.wav", "recording");
        tokio::fs::write(&file, serde_json::to_vec(&original).unwrap()).await.unwrap();
        let router = tracked(folder.path().to_owned());
        let mut page = events::subscribe();
        for stale in [true, false] {
            let root = folder.path().to_owned();
            let (ready, snapshot) = tokio::sync::oneshot::channel();
            let (release, wait) = std::sync::mpsc::channel();
            let request = RequestContext::new("window:asr".into(), Some(99));
            let outcome = request.outcome();
            let job = request.run(async move {
                carry_job(move |()| {
                    let base = RequestContext::revision_for_snapshot(&root.join(pid))?;
                    let mut project = listening::load(&root, pid)?;
                    ready.send(base).unwrap();
                    wait.recv_timeout(Duration::from_secs(5)).unwrap();
                    project.lines = vec![Line { text: "recognized".into(), ..Default::default() }];
                    RequestContext::with_exact_revision(base, || listening::save(&root, pid, &project))
                })
            }).await;
            let result = tokio::task::spawn_blocking(move || job(()));
            let base = snapshot.await.unwrap();
            if stale {
                assert_eq!(base, 0);
                let edited = send(&router, Method::PUT, path, &[(WINDOW_HEADER, "asr"), (REV_HEADER, "0")]).await;
                assert_eq!(edited.headers()[REV_HEADER], "1");
                assert_eq!(project_changes(&mut page, pid), [
                    json!({"changed":"project", "pid":pid, "rev":1, "by":"window:asr", "job":false})
                ]);
            } else {
                assert_eq!(base, 1);
            }
            let before = tokio::fs::read(&file).await.unwrap();
            release.send(()).unwrap();
            let saved = result.await.unwrap();
            let after = tokio::fs::read(&file).await.unwrap();
            let project: ListenProject = serde_json::from_slice(&after).unwrap();
            let read = send(&router, Method::GET, path, &[]).await;
            if stale {
                assert!(saved.unwrap_err().starts_with(PROJECT_CHANGED));
                assert_eq!(before, after);
                assert_eq!(project.lines[0].text, "editor");
                assert_eq!(read.headers()[REV_HEADER], "1");
                assert!(project_changes(&mut page, pid).is_empty());
            } else {
                saved.unwrap();
                assert_eq!(project.lines[0].text, "recognized");
                assert_eq!(read.headers()[REV_HEADER], "2");
                assert_eq!(project_changes(&mut page, pid), [
                    json!({"changed":"project", "pid":pid, "rev":2, "by":"window:asr", "job":true})
                ]);
            }
            assert_eq!(outcome.saved_revision(), None);
            assert!(!outcome.conflicted());
        }
    }

    #[tokio::test]
    async fn listening_revision_checks_skip_watch_and_nested_routes() {
        let folder = tempfile::tempdir().unwrap();
        let router = tracked(folder.path().to_owned());
        for (method, path) in [
            (Method::GET, "/listen/watch"),
            (Method::POST, "/listen/watch/stop"),
            (Method::GET, "/listen/recording/audio"),
            (Method::POST, "/listen/recording/transcribe"),
            (Method::POST, "/listen/recording/check"),
        ] {
            let response = send(&router, method, path, &[(REV_HEADER, "-1")]).await;
            assert_eq!(response.status(), StatusCode::OK, "{path}");
            assert!(!response.headers().contains_key(REV_HEADER));
        }
    }

    #[tokio::test]
    async fn invalid_and_ambiguous_revisions_never_become_unconditional_requests() {
        let folder = tempfile::tempdir().unwrap();
        let router = tracked(folder.path().to_owned());
        let mut page = events::subscribe();
        for path in ["/projects/invalidrev", "/projects/invalidrev/dictionary", "/listen/invalidrev"] {
            for method in [Method::PUT, Method::GET] {
                for value in ["", "+1", "-1", " 0", "1.2", "9007199254740992", "18446744073709551616"] {
                    let response = send(&router, method.clone(), path, &[(REV_HEADER, value)]).await;
                    assert_error(response, StatusCode::BAD_REQUEST, "invalid_revision").await;
                }
                for query in ["rev", "rev=", "rev=+1", "rev=%2B1", "rev=%FF", "rev=0&r%65v=0", "rev=1.0"] {
                    let response = send(&router, method.clone(), &format!("{path}?{query}"), &[]).await;
                    assert_error(response, StatusCode::BAD_REQUEST, "invalid_revision").await;
                }
                let header = (REV_HEADER, "0");
                let both = send(&router, method.clone(), &format!("{path}?rev=0"), &[header]).await;
                assert_error(both, StatusCode::BAD_REQUEST, "invalid_revision").await;
                let repeated = send(&router, method.clone(), path, &[header, header]).await;
                assert_error(repeated, StatusCode::BAD_REQUEST, "invalid_revision").await;
                let raw = Request::builder().method(method).uri(path)
                    .header(REV_HEADER, HeaderValue::from_bytes(&[0xff]).unwrap()).body(Body::empty()).unwrap();
                assert_error(router.clone().oneshot(raw).await.unwrap(), StatusCode::BAD_REQUEST, "invalid_revision").await;
            }
        }
        assert!(!folder.path().join("invalidrev").exists());
        assert!(project_changes(&mut page, "invalidrev").is_empty());
        let ignored = send(&router, Method::GET, "/projects/invalidrev/files?rev=bad", &[]).await;
        assert_eq!(ignored.status(), StatusCode::OK);
        assert!(!ignored.headers().contains_key(REV_HEADER));
        let text = send(&router, Method::POST, "/projects/invalidrev/text?rev=bad", &[(REV_HEADER, "-1")]).await;
        assert_error(text, StatusCode::BAD_REQUEST, "invalid_revision").await;
        assert!(!folder.path().join("invalidrev").exists());
        let text = send(&router, Method::POST, "/projects/invalidrev/text?rev=0", &[]).await;
        assert_eq!(text.headers()[REV_HEADER], "1");
    }

    #[tokio::test]
    async fn a_put_during_get_does_not_stamp_an_old_body_with_a_new_revision() {
        assert_racing_get_conflicts("/projects/{pid}", "/projects/racing").await;
    }

    #[tokio::test]
    async fn listening_get_with_revision_rejects_a_concurrent_edit() {
        assert_racing_get_conflicts("/listen/{pid}", "/listen/racing?rev=0").await;
    }

    async fn assert_racing_get_conflicts(route: &str, path: &str) {
        let folder = tempfile::tempdir().unwrap();
        let dir = folder.path().join("racing");
        tokio::fs::create_dir(&dir).await.unwrap();
        let file = dir.join("project.json");
        tokio::fs::write(&file, b"old").await.unwrap();
        let writer = tracked(folder.path().to_owned());
        let reading = Arc::new(tokio::sync::Notify::new());
        let resume = Arc::new(tokio::sync::Notify::new());
        let reader = Router::new()
            .route(route, axum::routing::get({
                let (reading, resume) = (reading.clone(), resume.clone());
                move || async move {
                    let bytes = tokio::fs::read(file).await.unwrap();
                    reading.notify_one();
                    resume.notified().await;
                    bytes
                }
            }))
            .layer(axum::middleware::from_fn(track))
            .layer(axum::Extension(Workspace(folder.path().to_owned())));
        let (get, put) = tokio::time::timeout(Duration::from_secs(5), async {
            tokio::join!(send(&reader, Method::GET, path, &[]), async {
                reading.notified().await;
                let target = path.split('?').next().unwrap();
                let response = send(&writer, Method::PUT, target, &[(REV_HEADER, "0")]).await;
                resume.notify_one();
                response
            })
        }).await.unwrap();
        assert_eq!(put.headers()[REV_HEADER], "1");
        assert_error(get, StatusCode::CONFLICT, PROJECT_CHANGED).await;
    }

    #[tokio::test]
    async fn a_save_raises_the_revision_and_tells_the_windows_who_made_it() {
        let folder = tempfile::tempdir().unwrap();
        let router = tracked(folder.path().to_path_buf());
        let mut page = events::subscribe();
        let pid = "revtest1";

        let read = send(&router, Method::GET, "/projects/revtest1", &[]).await;
        assert_eq!(read.headers()[REV_HEADER], "0", "a project never saved is at revision 0");
        let files = send(&router, Method::GET, "/projects/revtest1/files", &[]).await;
        assert!(files.headers().get(REV_HEADER).is_none(), "only an answer that is the project names its revision");
        let edited = send(&router, Method::PATCH, "/projects/revtest1", &[(WINDOW_HEADER, "tab-1")]).await;
        assert_eq!(edited.headers()[REV_HEADER], "1");
        assert_eq!(next_about(&mut page, pid).await, json!({ "changed": "project", "pid": pid, "rev": 1, "by": "window:tab-1", "job": false }));

        let by_agent = send(&router, Method::PATCH, "/projects/revtest1", &[(AGENT_HEADER, "1")]).await;
        assert_eq!(by_agent.headers()[REV_HEADER], "2");
        assert_eq!(next_about(&mut page, pid).await["by"], "agent");

        let stale = send(&router, Method::PUT, "/projects/revtest1", &[(WINDOW_HEADER, "tab-1"), (REV_HEADER, "1")]).await;
        assert_eq!(stale.status(), StatusCode::CONFLICT, "an undo made before the agent's edit would erase it");
        let refused: Value = serde_json::from_slice(&axum::body::to_bytes(stale.into_body(), 1 << 16).await.unwrap()).unwrap();
        assert_eq!(refused["error"], PROJECT_CHANGED);
        assert_eq!(revision(pid), 2, "nothing was written");

        let fresh = send(&router, Method::PUT, "/projects/revtest1", &[(WINDOW_HEADER, "tab-1"), (REV_HEADER, "2")]).await;
        assert_eq!((fresh.status(), fresh.headers()[REV_HEADER].to_str().unwrap()), (StatusCode::OK, "3"));
        assert_eq!(next_about(&mut page, pid).await["rev"], 3);
        let unmarked = send(&router, Method::PUT, "/projects/revtest1", &[]).await;
        assert_eq!(unmarked.status(), StatusCode::OK, "a PUT without a revision is taken as it is");
        assert_eq!(next_about(&mut page, pid).await["by"], "api");
    }

    #[tokio::test]
    async fn a_dictionary_read_names_the_revision_it_was_read_at() {
        let folder = tempfile::tempdir().unwrap();
        let router = tracked(folder.path().to_path_buf());
        send(&router, Method::PATCH, "/projects/revtest4", &[(WINDOW_HEADER, "tab-1")]).await;
        let read = send(&router, Method::GET, "/projects/revtest4/dictionary", &[]).await;
        assert_eq!(read.headers()[REV_HEADER], "1", "a dictionary read tells the window the revision its next save is based on");
    }

    #[tokio::test]
    async fn a_whole_text_replacement_answers_with_the_revision_it_saved() {
        let folder = tempfile::tempdir().unwrap();
        let router = tracked(folder.path().to_path_buf());
        let replaced = send(&router, Method::POST, "/projects/revtest3/text", &[(WINDOW_HEADER, "tab-1")]).await;
        assert_eq!(replaced.status(), StatusCode::OK);
        assert_eq!(replaced.headers()[REV_HEADER], "1", "the answer is the project: the window's next save carries this revision");
    }

    #[tokio::test]
    async fn an_undo_under_the_window_s_own_later_edit_still_keeps_the_agent_s_save() {
        let folder = tempfile::tempdir().unwrap();
        let router = tracked(folder.path().to_path_buf());
        let status = |response: Response| (response.status(), response.headers().get(REV_HEADER).map(|rev| rev.to_str().unwrap().to_string()));
        let tab = [(WINDOW_HEADER, "tab-1")];
        let with = |rev: &'static str| [(WINDOW_HEADER, "tab-1"), (REV_HEADER, rev)];

        assert_eq!(status(send(&router, Method::PATCH, "/projects/revtest2", &tab).await), (StatusCode::OK, Some("1".into())));
        assert_eq!(status(send(&router, Method::PUT, "/projects/revtest2", &with("0")).await), (StatusCode::OK, Some("2".into())), "the window undoes its own edit");

        send(&router, Method::PATCH, "/projects/revtest2", &[(AGENT_HEADER, "1")]).await;
        // the window's next edit is saved on top of the agent's, and its answer brings the window revision 4
        assert_eq!(status(send(&router, Method::PATCH, "/projects/revtest2", &tab).await), (StatusCode::OK, Some("4".into())));
        assert_eq!(send(&router, Method::PUT, "/projects/revtest2", &with("2")).await.status(), StatusCode::CONFLICT, "the snapshot taken before that edit lacks the agent's save");
        assert_eq!(revision("revtest2"), 4, "nothing was written");
        assert_eq!(status(send(&router, Method::PUT, "/projects/revtest2", &with("3")).await), (StatusCode::OK, Some("5".into())), "a snapshot that has the agent's save undoes the window's edit");

        send(&router, Method::PATCH, "/projects/revtest2", &[(WINDOW_HEADER, "tab-2")]).await;
        assert_eq!(send(&router, Method::PUT, "/projects/revtest2", &with("5")).await.status(), StatusCode::CONFLICT, "another window saved after it");
        assert_eq!(send(&router, Method::PUT, "/projects/revtest2", &with("99")).await.status(), StatusCode::CONFLICT, "a revision the studio never reached");
        let other = send(&router, Method::PUT, "/projects/revtest2", &[(WINDOW_HEADER, "tab-2"), (REV_HEADER, "5")]).await;
        assert_eq!(status(other), (StatusCode::OK, Some("7".into())), "the other window undoes its own edit");
    }

    #[tokio::test]
    async fn only_a_successful_restore_announces_the_decoded_project_to_both_windows() {
        let router = Router::new()
            .route("/projects/{pid}/restore", axum::routing::post(|headers: HeaderMap| async move {
                if headers[WINDOW_HEADER] == "one" { StatusCode::CONFLICT } else { StatusCode::OK }
            }))
            .layer(axum::middleware::from_fn(track));
        let mut pages = [events::subscribe(), events::subscribe()];
        let path = "/projects/notice%31/restore";
        assert_eq!(send(&router, Method::POST, path, &[(WINDOW_HEADER, "one")]).await.status(), StatusCode::CONFLICT);
        assert_eq!(send(&router, Method::POST, path, &[(WINDOW_HEADER, "two")]).await.status(), StatusCode::OK);
        for page in &mut pages {
            assert_eq!(next_about(page, "notice1").await, json!({"changed":"projects", "pid":"notice1", "by":"window:two"}));
            while !page.is_empty() {
                let event: Value = serde_json::from_str(&page.try_recv().unwrap()).unwrap();
                assert_ne!(event["pid"], "notice1");
            }
        }
    }

    #[tokio::test]
    async fn a_job_and_a_list_change_reach_the_windows() {
        let folder = tempfile::tempdir().unwrap();
        let router = tracked(folder.path().to_path_buf());
        let mut page = events::subscribe();
        let started = send(&router, Method::POST, "/projects/jobtest1/synth", &[(AGENT_HEADER, "1")]).await;
        let answer: Value = serde_json::from_slice(&axum::body::to_bytes(started.into_body(), 1 << 16).await.unwrap()).unwrap();
        assert_eq!(answer["job_id"], "j9", "the answer reaches the caller whole");
        let notice = next_about(&mut page, "jobtest1").await;
        assert_eq!((notice["changed"].as_str(), notice["kind"].as_str(), notice["job_id"].as_str(), notice["by"].as_str()), (Some("jobs"), Some("synth"), Some("j9"), Some("agent")));
        send(&router, Method::POST, "/voices/rename", &[(WINDOW_HEADER, "tab-2")]).await;
        let voices = loop {
            let message = next(&mut page).await;
            if message["changed"] == "voices" && message["by"] == "window:tab-2" {
                break message;
            }
        };
        assert!(voices["pid"].is_null());

        let nobody = folder.path().join("jobtest2");
        std::fs::create_dir_all(&nobody).unwrap();
        save_with_revision(&nobody, || Ok(())).unwrap();
        let studio = next_about(&mut page, "jobtest2").await;
        assert_eq!((studio["by"].as_str(), studio["job"].as_bool()), (Some("studio"), Some(false)), "a save outside any request and any job is the studio's");
    }

    #[tokio::test]
    async fn analysis_save_identifies_the_exact_job_to_the_editor() {
        let folder = tempfile::tempdir().unwrap();
        let pid = "asrnotice";
        let dir = folder.path().join(pid);
        let queue = crate::jobs::JobQueue::new();
        let mut page = events::subscribe();
        let meta = crate::jobs::JobMeta::new(crate::jobs::JobKind::Analyze, Some(pid));
        let id = queue.enqueue(meta, Box::new(move |_| {
            save_with_revision(&dir, || Ok(())).map(|()| Value::Null)
        })).await.unwrap();
        assert_eq!(queue.wait(&id, 10).await.unwrap()["status"], "done");
        let message = next_about(&mut page, pid).await;
        assert_eq!(message["job"], true);
        assert_eq!(message["job_id"], id);
        assert_eq!(message["rev"], 1);
    }

    #[tokio::test]
    async fn a_job_s_save_is_its_author_s_whoever_queued_the_next_job_of_the_project() {
        use axum::extract::Path as Segment;
        use axum::routing::post;
        let folder = tempfile::tempdir().unwrap();
        let workspace = folder.path().to_path_buf();
        let queue = crate::jobs::JobQueue::new();
        let observer = queue.clone();
        // the first job waits until the test lets it save: the window queues its own job meanwhile
        let (release, gate) = std::sync::mpsc::channel::<()>();
        let gate = Arc::new(Mutex::new(Some(gate)));
        let router = Router::new()
            .route(
                "/projects/{pid}/render",
                post(move |Segment(pid): Segment<String>| {
                    let (queue, dir, gate) = (queue.clone(), workspace.join(pid), gate.clone());
                    async move {
                        std::fs::create_dir_all(&dir).unwrap();
                        let wait = gate.lock().unwrap().take();
                        let job: JobFn = Box::new(move |_progress| {
                            if let Some(gate) = wait {
                                gate.recv().unwrap();
                            }
                            save_with_revision(&dir, || Ok(())).map(|()| Value::Null)
                        });
                        let meta = crate::jobs::JobMeta::new(crate::jobs::JobKind::Render, None);
                        Json(json!({ "job_id": queue.enqueue(meta, job).await.unwrap() }))
                    }
                }),
            )
            .layer(axum::middleware::from_fn(track));
        let mut page = events::subscribe();
        let agent = send(&router, Method::POST, "/projects/jobtest3/render", &[(AGENT_HEADER, "1")]).await;
        let window = send(&router, Method::POST, "/projects/jobtest3/render", &[(WINDOW_HEADER, "tab-3")]).await;
        release.send(()).unwrap();
        for response in [agent, window] {
            assert_eq!(response.status(), StatusCode::OK);
            let body = axum::body::to_bytes(response.into_body(), 1 << 16).await.unwrap();
            let queued: Value = serde_json::from_slice(&body).unwrap();
            let job = observer.wait(queued["job_id"].as_str().unwrap(), 10).await.unwrap();
            assert_eq!(job["status"], "done", "{job}");
        }
        let mut saves = Vec::new();
        while saves.len() < 2 {
            let message = next_about(&mut page, "jobtest3").await;
            if message["changed"] == "project" {
                saves.push((message["by"].as_str().unwrap().to_string(), message["job"].as_bool(), message["rev"].as_u64()));
            }
        }
        assert_eq!(saves[0], ("agent".to_string(), Some(true), Some(1)), "the agent's job saves as the agent's, though the window queued a job before it ran");
        assert_eq!(saves[1], ("window:tab-3".to_string(), Some(true), Some(2)));
    }

    #[tokio::test]
    async fn a_request_s_blocking_work_saves_as_its_author() {
        let folder = tempfile::tempdir().unwrap();
        let dir = folder.path().join("carrytest1");
        std::fs::create_dir_all(&dir).unwrap();
        let mut page = events::subscribe();
        let scope = RequestContext::new("window:tab-9".into(), None);
        scope.run(async move {
            let work = carry(move || save_with_revision(&dir, || Ok(())));
            tokio::task::spawn_blocking(work).await.unwrap().unwrap();
        }).await;
        let saved = next_about(&mut page, "carrytest1").await;
        assert_eq!((saved["by"].as_str(), saved["job"].as_bool()), (Some("window:tab-9"), Some(false)));
    }

    #[test]
    fn a_request_is_told_apart_by_its_mark() {
        let headers = |pairs: &[(&'static str, &str)]| {
            let mut map = HeaderMap::new();
            for (name, value) in pairs {
                map.insert(*name, value.parse().unwrap());
            }
            map
        };
        assert_eq!(actor_of(&headers(&[(WINDOW_HEADER, "5f0c-11ab")])), "window:5f0c-11ab");
        assert_eq!(actor_of(&headers(&[(AGENT_HEADER, "1")])), "agent");
        assert_eq!(actor_of(&headers(&[])), "api");
        assert_eq!(actor_of(&headers(&[(WINDOW_HEADER, "a b\"")])), "api", "a mark that is not a token is no window");
        assert_eq!(project_of("/projects/abc123/render").as_deref(), Some("abc123"));
        assert_eq!(project_of("/projects"), None);
        assert_eq!(project_of("/projects/../x"), None);
    }
}
