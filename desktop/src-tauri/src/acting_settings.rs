use std::collections::HashMap;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use serde_json::Value;
use speech_server::AppState;
use tauri::async_runtime::Mutex;
use tauri::{Manager, State, WebviewWindow};

use super::Shell;

pub(super) const COMMAND: &str = "acting_settings";
const OPEN: &str = "acting_open";
const CLOSE: &str = "acting_close";
const UNLINK: &str = "acting_unlink";
const RESTART: &str = "acting_restart";
const IPA: &str = "author_ipa";
const DICTIONARY: &str = "author_dictionary";
const TRANSFER: &str = "author_transfer";
const STYLE: &str = "acting_style";
const AUDITION: &str = "acting_audition";
const AUDIO: &str = "acting_audition_audio";
const PROJECT: &str = "acting_project";
const LINE_AUDIO: &str = "acting_line_audio";
pub(super) mod duplex;
const LIVE: &str = "live_duplex";
const LIVE_CLOSE: &str = "live_depart";
const COMMANDS: [&str; 15] = [
    LIVE, LIVE_CLOSE,
    COMMAND, OPEN, CLOSE, UNLINK, IPA, RESTART, DICTIONARY, TRANSFER, STYLE, AUDITION, AUDIO, PROJECT, LINE_AUDIO,
];
const MAIN_WINDOW: &str = "main";
const WINDOW_ONLY: &str = "acting_window_only";
const UNAVAILABLE: &str = "acting_unavailable";
const RESPONSE: &str = "acting_response";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Modes {
    m1: bool,
    m2: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Snapshot {
    supported: Modes,
    current: Modes,
    pending: Modes,
    restart_required: bool,
}

impl Snapshot {
    fn parse(value: Value) -> Result<Self, String> {
        serde_json::from_value(value).map_err(|_| RESPONSE.to_owned())
    }
}

fn allow_command(authority: &mut tauri::ipc::RuntimeAuthority, port: u16) {
    let url: tauri::utils::url::UrlPattern = format!("http://127.0.0.1:{port}/")
        .parse()
        .expect("фиксированная область IPC должна быть корректным URL pattern");
    for command in COMMANDS.into_iter().chain(super::ums::COMMANDS) {
        authority.__allow_command(
            command.to_owned(),
            tauri::utils::acl::ExecutionContext::Remote { url: url.clone() },
        );
    }
}

pub(super) fn authorize<R: tauri::Runtime>(context: &mut tauri::Context<R>) {
    // start_embedded reports an invalid port through the normal startup dialog.
    match speech_server::service::listen_port() {
        Ok(port) => allow_command(context.runtime_authority_mut(), port),
        Err(error) => eprintln!("[ERROR] acting IPC: {error}"),
    }
}

fn is_main_editor(url: &tauri::Url, port: u16) -> bool {
    port != 0
        && url.scheme() == "http"
        && url.host_str() == Some("127.0.0.1")
        && url.port_or_known_default() == Some(port)
        && url.username().is_empty()
        && url.password().is_none()
        && url.path() == "/"
        && url.query().is_none()
        && url.fragment().is_none()
}

pub(super) fn check_editor(label: &str, current_url: Result<tauri::Url, String>, port: u16) -> Result<(), String> {
    if label != MAIN_WINDOW {
        return Err(WINDOW_ONLY.to_owned());
    }
    let url = current_url.map_err(|_| UNAVAILABLE.to_owned())?;
    if !is_main_editor(&url, port) {
        return Err(WINDOW_ONLY.to_owned());
    }
    Ok(())
}

pub(super) fn check_window(window: &WebviewWindow, shell: &Shell) -> Result<(), String> {
    check_editor(window.label(), window.url().map_err(|e| e.to_string()), shell.port.load(Ordering::SeqCst))
}

// A frame can call its parent's Tauri invoke. The top-level bridge must also have
// registered this exact call, once, in its private pending set.
fn claim_script(command: &str, call_id: &str) -> Result<String, String> {
    if !COMMANDS.contains(&command) || call_id.len() != 36
        || !call_id.bytes().all(|b| b.is_ascii_hexdigit() || b == b'-')
    {
        return Err(WINDOW_ONLY.into());
    }
    let ready = if matches!(command, LIVE | LIVE_CLOSE) {
        "__SPEECH_STUDIO_LIVE_READY__"
    } else {
        "__SPEECH_STUDIO_EDITOR_READY__"
    };
    Ok(format!(
        r#"[window.length, window.{ready} === true, window.__SPEECH_STUDIO_CLAIM__("{command}", "{call_id}")]"#
    ))
}

async fn editor_claim(window: &WebviewWindow, shell: &Shell, command: &str, call_id: &str) -> Result<String, String> {
    let script = claim_script(command, call_id)?;
    evaluate_claim(window, shell, script).await
}

pub(super) async fn evaluate_claim(window: &WebviewWindow, shell: &Shell, script: String) -> Result<String, String> {
    let (send, receive) = std::sync::mpsc::channel();
    window.eval_with_callback(script, move |answer| {
        if send.send(answer).is_err() {
            eprintln!("[ERROR] acting editor check expired");
        }
    }).map_err(|_| UNAVAILABLE)?;
    let answer = tauri::async_runtime::spawn_blocking(move || receive.recv_timeout(Duration::from_secs(5)))
        .await.map_err(|_| UNAVAILABLE)?.map_err(|_| UNAVAILABLE)?;
    check_window(window, shell)?;
    Ok(answer)
}

async fn speech_only<T, Fut>(
    command: &str,
    mode: impl std::future::Future<Output = Result<String, String>>,
    operation: impl FnOnce(String) -> Fut,
) -> Result<T, String>
where
    Fut: std::future::Future<Output = Result<T, String>>,
{
    let answer = mode.await?;
    let (frames, ready, (intent, session)): (u32, bool, (String, String)) =
        serde_json::from_str(&answer).map_err(|_| WINDOW_ONLY)?;
    let active = ready && intent == "editor";
    let cleanup = matches!(command, CLOSE | LIVE_CLOSE) && intent == "departure";
    if frames != 0 || session.is_empty() || !(active || cleanup) {
        return Err(WINDOW_ONLY.to_owned());
    }
    operation(session).await
}

async fn authorize_call<F, Fut>(
    label: &str,
    current_url: Result<tauri::Url, String>,
    port: u16,
    update: Option<Value>,
    author: F,
) -> Result<Snapshot, String>
where
    F: FnOnce(Option<Value>) -> Fut,
    Fut: std::future::Future<Output = Result<Value, String>> + Send,
{
    check_editor(label, current_url, port)?;
    author(update).await.and_then(Snapshot::parse)
}

#[tauri::command(rename = "acting_settings")]
pub(super) async fn author(
    window: WebviewWindow,
    shell: State<'_, Shell>,
    call_id: String,
    settings: Option<Value>,
) -> Result<Snapshot, String> {
    authorize_call(
        window.label(),
        window.url().map_err(|error| error.to_string()),
        shell.port.load(Ordering::SeqCst),
        settings,
        |update| speech_only(COMMAND, editor_claim(&window, &shell, COMMAND, &call_id), |_| {
            speech_server::service::author_acting_settings(update)
        }),
    )
    .await
}

async fn restart_if_ready<Fut: std::future::Future<Output = Result<(String, Snapshot), String>>>(
    asking: &std::sync::atomic::AtomicBool,
    mut verify: impl FnMut() -> Fut,
    confirm: impl FnOnce() -> Result<bool, String>,
    restart: impl FnOnce() -> Result<(), String>,
) -> Result<bool, String> {
    if asking.swap(true, Ordering::SeqCst) {
        return Err(UNAVAILABLE.into());
    }
    let result = async {
        let before = verify().await?;
        let snapshot = &before.1;
        if !snapshot.restart_required || snapshot.current == snapshot.pending
            || (snapshot.pending.m1 && !snapshot.supported.m1)
            || (snapshot.pending.m2 && !snapshot.supported.m2)
        {
            return Err(RESPONSE.into());
        }
        if !confirm()? {
            return Ok(false);
        }
        if verify().await? != before {
            return Err(UNAVAILABLE.into());
        }
        restart()?;
        Ok(true)
    }.await;
    // Keep close and duplicate restart requests out until RunEvent::Exit.
    if result != Ok(true) {
        asking.store(false, Ordering::SeqCst);
    }
    result
}

#[tauri::command]
pub(super) async fn acting_restart(
    window: WebviewWindow, shell: State<'_, Shell>, call_id: String, check_id: String,
) -> Result<bool, String> {
    use tauri_plugin_dialog::{DialogExt, MessageDialogButtons, MessageDialogKind};
    let app = window.app_handle();
    let mut ids = [call_id, check_id].into_iter();
    restart_if_ready(&shell.asking, || {
        let id = ids.next();
        let window = &window;
        let shell = &shell;
        async move {
            check_window(window, shell)?;
            let id = id.ok_or(WINDOW_ONLY)?;
            speech_only(RESTART, editor_claim(window, shell, RESTART, &id), |session| async move {
                let snapshot = Snapshot::parse(speech_server::service::author_acting_settings(None).await?)?;
                check_window(window, shell)?;
                Ok((session, snapshot))
            }).await
        }
    }, || {
        let running = speech_server::service::jobs_in_progress(
            shell.port.load(Ordering::SeqCst), Duration::from_secs(2),
        ).ok_or(UNAVAILABLE)?;
        Ok(super::confirm_running_jobs(app, running) && app.dialog()
            .message("Перезапустить Speech Studio для применения настроек актёрского режима?")
            .parent(&window)
            .title("Speech Studio")
            .kind(MessageDialogKind::Warning)
            .buttons(MessageDialogButtons::OkCancel)
            .blocking_show())
    }, || {
        check_window(&window, &shell)?;
        #[cfg(windows)]
        if !speech_server::process_group::release_children() {
            return Err(UNAVAILABLE.into());
        }
        app.request_restart();
        Ok(())
    }).await
}

type OwnerSlot = Arc<Mutex<Option<Lease>>>;

#[derive(Default)]
pub(super) struct EditorLeases {
    active: Mutex<HashMap<(String, String), OwnerSlot>>,
}

struct Lease {
    nonce: String,
    session: String,
    expires: Instant,
}

impl EditorLeases {
    async fn open(
        &self, pid: &str, editor: &str, revision: Option<u64>,
        discover: impl std::future::Future<Output = Result<(Value, String, String), String>>,
    ) -> Result<Value, String> {
        let slot = {
            let mut active = self.active.lock().await;
            let now = Instant::now();
            active.retain(|_, slot| {
                // Never replace a slot with an operation in flight or waiting for its owner.
                Arc::strong_count(slot) > 1 || slot.try_lock()
                    .map_or(true, |lease| lease.as_ref().is_some_and(|lease| lease.expires > now))
            });
            active.entry((pid.to_owned(), editor.to_owned())).or_default().clone()
        };
        // Discovery only replaces the server lease on success. Keep the previous handle until then.
        let mut current = slot.lock().await;
        let (snapshot, nonce, session) = discover.await?;
        let rev = snapshot["rev"].as_u64().ok_or(RESPONSE)?;
        let ttl = snapshot["ttl_seconds"].as_u64().filter(|seconds| *seconds > 0).ok_or(RESPONSE)?;
        if nonce.is_empty() || snapshot["pid"] != pid || revision.is_some_and(|expected| expected != rev)
            || !snapshot["blocks"].is_array() || !snapshot["roles"].is_array()
        {
            return Err(RESPONSE.into());
        }
        let expires = Instant::now().checked_add(Duration::from_secs(ttl)).ok_or(RESPONSE)?;
        *current = Some(Lease { nonce, session, expires });
        Ok(snapshot)
    }

    async fn nonce(&self, pid: &str, editor: &str, session: &str, close: bool) -> Result<String, String> {
        let key = (pid.to_owned(), editor.to_owned());
        let slot = self.active.lock().await.get(&key).cloned().ok_or(WINDOW_ONLY)?;
        let mut current = slot.lock().await;
        let lease = current.as_ref()
            .filter(|lease| lease.session == session && lease.expires > Instant::now())
            .ok_or(WINDOW_ONLY)?;
        let nonce = lease.nonce.clone();
        if close {
            *current = None;
        }
        Ok(nonce)
    }
}

#[tauri::command]
pub(super) async fn acting_open(
    window: WebviewWindow, shell: State<'_, Shell>, call_id: String,
    pid: String, editor: String, revision: Option<u64>, resume: Option<bool>,
) -> Result<Value, String> {
    check_window(&window, &shell)?;
    if resume == Some(true) {
        let leases = &shell.leases;
        return speech_only(OPEN, editor_claim(&window, &shell, OPEN, &call_id), |session| async move {
            let nonce = leases.nonce(&pid, &editor, &session, false).await?;
            let (snapshot, returned) = AppState::author_discover_performance(&pid, &editor, revision, Some(&nonce)).await?;
            if returned != nonce { return Err(RESPONSE.into()); }
            Ok(snapshot)
        }).await;
    }
    let discover = speech_only(OPEN, editor_claim(&window, &shell, OPEN, &call_id), |session| async {
        let (snapshot, nonce) = AppState::author_open_performance(&pid, &editor, revision).await?;
        Ok((snapshot, nonce, session))
    });
    shell.leases.open(&pid, &editor, revision, discover).await
}

#[tauri::command]
pub(super) async fn acting_close(
    window: WebviewWindow, shell: State<'_, Shell>, call_id: String, pid: String, editor: String,
) -> Result<(), String> {
    check_window(&window, &shell)?;
    let leases = &shell.leases;
    speech_only(CLOSE, editor_claim(&window, &shell, CLOSE, &call_id), |session| async move {
        let nonce = leases.nonce(&pid, &editor, &session, true).await?;
        AppState::author_close_performance(&pid, &editor, &nonce).await
    }).await
}

#[tauri::command]
pub(super) async fn acting_style(
    window: WebviewWindow, shell: State<'_, Shell>, call_id: String,
    pid: String, editor: String, body: Value,
) -> Result<Value, String> {
    check_window(&window, &shell)?;
    let leases = &shell.leases;
    speech_only(STYLE, editor_claim(&window, &shell, STYLE, &call_id), |session| async move {
        let nonce = leases.nonce(&pid, &editor, &session, false).await?;
        let revision = body["expected_revision"].as_u64().ok_or("bad_request")?;
        AppState::author_style_plan(&pid, &editor, &nonce, revision, body).await
    }).await
}

#[tauri::command]
pub(super) async fn acting_audition(
    window: WebviewWindow, shell: State<'_, Shell>, call_id: String,
    pid: String, editor: String, revision: u64, operation: String, body: Value,
) -> Result<Value, String> {
    check_window(&window, &shell)?;
    let leases = &shell.leases;
    speech_only(AUDITION, editor_claim(&window, &shell, AUDITION, &call_id), |session| async move {
        let nonce = leases.nonce(&pid, &editor, &session, false).await?;
        AppState::author_audition(&pid, &editor, &nonce, revision, &operation, body).await
    }).await
}

#[tauri::command]
pub(super) async fn acting_audition_audio(
    window: WebviewWindow, shell: State<'_, Shell>, call_id: String,
    pid: String, editor: String, revision: u64, body: Value,
) -> Result<tauri::ipc::Response, String> {
    check_window(&window, &shell)?;
    let leases = &shell.leases;
    speech_only(AUDIO, editor_claim(&window, &shell, AUDIO, &call_id), |session| async move {
        let nonce = leases.nonce(&pid, &editor, &session, false).await?;
        let wav = AppState::author_audition_audio(&pid, &editor, &nonce, revision, body).await?;
        Ok(tauri::ipc::Response::new(wav))
    }).await
}

/// Only fixed editor operations. No request path, caller label or lease token
/// crosses the bridge from JavaScript.
#[derive(Deserialize)]
#[serde(tag = "channel", rename_all = "snake_case", deny_unknown_fields)]
pub(super) enum ProjectAction {
    Personal { revision: u64, body: Value },
    Batch { revision: u64, operation: String, body: Value },
    Capture { revision: u64, operation: String, body: Value },
    Line { revision: u64, bid: String, operation: String, body: Value },
    Reading { bid: String, commit: bool, body: Value },
    Pronunciation { revision: u64, bid: String, operation: String, body: Value },
    Suggest { revision: u64, bid: String, body: Value },
    Stress { revision: u64, bid: String, operation: String, body: Value },
}

#[tauri::command]
pub(super) async fn acting_project(
    window: WebviewWindow, shell: State<'_, Shell>, call_id: String,
    pid: String, editor: String, action: ProjectAction,
) -> Result<Value, String> {
    check_window(&window, &shell)?;
    let leases = &shell.leases;
    speech_only(PROJECT, editor_claim(&window, &shell, PROJECT, &call_id), |session| async move {
        use ProjectAction::*;
        let nonce = leases.nonce(&pid, &editor, &session, false).await?;
        match action {
            Personal { revision, body } =>
                AppState::author_personal(&pid, &editor, &nonce, revision, body).await,
            Batch { revision, operation, body } =>
                AppState::author_batch(&pid, &editor, &nonce, revision, &operation, body).await,
            Capture { revision, operation, body } =>
                AppState::author_capture(&pid, &editor, &nonce, revision, &operation, body).await,
            Line { revision, bid, operation, body } =>
                AppState::author_line(&pid, &editor, &nonce, revision, &bid, &operation, body).await,
            Reading { bid, commit, body } =>
                AppState::author_reading(&pid, &editor, &nonce, &bid, commit, body).await,
            Pronunciation { revision, bid, operation, body } =>
                AppState::author_pronunciation(&pid, &editor, &nonce, revision, &bid, &operation, body).await,
            Suggest { revision, bid, body } =>
                AppState::author_ipa_suggestions(&pid, &bid, revision, body).await,
            Stress { revision, bid, operation, body } =>
                AppState::dispatch_author_stress(&pid, &bid, revision, &operation, body).await,
        }
    }).await
}

#[tauri::command]
pub(super) async fn acting_line_audio(
    window: WebviewWindow, shell: State<'_, Shell>, call_id: String,
    pid: String, editor: String, bid: String, revision: u64, operation: String, body: Value,
) -> Result<tauri::ipc::Response, String> {
    check_window(&window, &shell)?;
    let leases = &shell.leases;
    speech_only(LINE_AUDIO, editor_claim(&window, &shell, LINE_AUDIO, &call_id), |session| async move {
        let nonce = leases.nonce(&pid, &editor, &session, false).await?;
        let wav = AppState::author_line_audio(&pid, &editor, &nonce, revision, &bid, &operation, body).await?;
        Ok(tauri::ipc::Response::new(wav))
    }).await
}

#[tauri::command]
pub(super) async fn acting_unlink(
    window: WebviewWindow, shell: State<'_, Shell>, call_id: String,
    pid: String, editor: String, bid: String, action: Value,
) -> Result<Value, String> {
    check_window(&window, &shell)?;
    let leases = &shell.leases;
    speech_only(UNLINK, editor_claim(&window, &shell, UNLINK, &call_id), |session| async move {
        let nonce = leases.nonce(&pid, &editor, &session, false).await?;
        AppState::author_unlink_performance(&pid, &editor, &nonce, &bid, action).await
    }).await
}

async fn ipa_call<'a, Fut>(
    pid: &'a str, bid: &'a str, revision: u64, action: Option<Value>, confirmed: bool,
    author: impl FnOnce(&'a str, &'a str, u64, Option<Value>) -> Fut,
) -> Result<Value, String>
where
    Fut: std::future::Future<Output = Result<Value, String>>,
{
    let read = action.is_none();
    match &action {
        None if !confirmed => {}
        Some(Value::Object(fields)) if fields.len() == 1
            && fields.contains_key(if confirmed { "change" } else { "preview" }) => {}
        _ => return Err("bad_request".into()),
    }
    let expected = revision.checked_add(u64::from(confirmed))
        .filter(|rev| *rev <= 9_007_199_254_740_991).ok_or("invalid_revision")?;
    let reply = author(pid, bid, revision, action).await?;
    let valid = if read {
        reply["pid"] == pid && reply["block_id"] == bid && reply["digest"].is_string()
            && reply["writable"].is_boolean() && reply["entries"].is_array() && reply["stale"].is_array()
    } else if confirmed {
        reply["id"].as_str().is_some_and(|id| !id.is_empty())
    } else {
        reply["preview"] == true
    };
    if !valid || reply["rev"].as_u64() != Some(expected) {
        return Err(RESPONSE.into());
    }
    Ok(reply)
}

#[tauri::command]
pub(super) async fn author_ipa(
    window: WebviewWindow, shell: State<'_, Shell>, call_id: String,
    pid: String, editor: String, bid: String, revision: u64, action: Option<Value>, confirmed: bool,
) -> Result<Value, String> {
    check_window(&window, &shell)?;
    let leases = &shell.leases;
    speech_only(IPA, editor_claim(&window, &shell, IPA, &call_id), |session| async move {
        leases.nonce(&pid, &editor, &session, false).await?;
        ipa_call(&pid, &bid, revision, action, confirmed, AppState::author_ipa).await
    }).await
}

#[tauri::command]
pub(super) async fn author_transfer(
    window: WebviewWindow, shell: State<'_, Shell>, call_id: String, operation: String, body: Value,
) -> Result<Value, String> {
    check_window(&window, &shell)?;
    speech_only(TRANSFER, editor_claim(&window, &shell, TRANSFER, &call_id), |_| {
        AppState::author_transfer(&operation, body)
    }).await
}

#[tauri::command]
pub(super) async fn author_dictionary(
    window: WebviewWindow, shell: State<'_, Shell>, call_id: String, action: Option<Value>,
) -> Result<Value, String> {
    check_window(&window, &shell)?;
    speech_only(DICTIONARY, editor_claim(&window, &shell, DICTIONARY, &call_id), |_| {
        AppState::author_dictionary(action)
    }).await
}

pub(super) fn main_bridge_script(port: u16) -> String {
    let host = if port == 80 { "127.0.0.1".to_owned() } else { format!("127.0.0.1:{port}") };
    r#"
(() => {
  if (window.top !== window) return;
  let speechReady = () => false;
  Object.defineProperty(window, "__SPEECH_STUDIO_EDITOR_READY__", {
    configurable: false,
    get: () => speechReady() === true
  });
  let liveReady = () => false;
  Object.defineProperty(window, "__SPEECH_STUDIO_LIVE_READY__", {
    configurable: false,
    get: () => liveReady() === true
  });
  let session;
  let liveSession;
  const pending = Object.create(null);
  Object.defineProperty(window, "__SPEECH_STUDIO_CLAIM__", {
    configurable: false,
    writable: false,
    value: (command, callId) => {
      const call = pending[callId];
      if (!call || call.command !== command) return null;
      delete pending[callId];
      const documentId = command === "live_duplex" || command === "live_depart" ? liveSession : session;
      if (!call.departing && call.session !== documentId) return null;
      if (command === "acting_restart") {
        if (!call.clean()) return null;
        if (call.checkId) pending[call.checkId] = { command, session, clean: call.clean };
      }
      return [call.departing ? "departure" : "editor", call.session];
    }
  });
  if (window.location.protocol !== "http:" || window.location.host !== "__EDITOR_HOST__" ||
      window.location.href !== window.location.origin + "/") return;
  const internals = window.__TAURI_INTERNALS__;
  if (!internals || typeof internals.invoke !== "function") {
    throw new Error("acting settings require Tauri IPC");
  }
  const send = internals.invoke;
  const umsPending = new Set();
  Object.defineProperty(window, "__SPEECH_UMS_CLAIM__", {
    value: command => window.length === 0 && umsPending.delete(command)
  });
  const ums = async command => {
    if (window.length || umsPending.has(command) ||
        (command !== "ums_status" && !navigator.userActivation.isActive)) return { state: "unavailable" };
    umsPending.add(command);
    try {
      return await send(command, {});
    } finally {
      umsPending.delete(command);
    }
  };
  Object.defineProperty(window, "__SPEECH_UMS__", {
    value: Object.freeze({
      status: () => ums("ums_status"),
      pick: () => ums("ums_pick"),
      open: () => ums("ums_open")
    })
  });
  const newId = crypto.randomUUID.bind(crypto);
  session = newId();
  liveSession = newId();
  const owners = new Map();
  const invoke = async (command, args, departing) => {
    const live = command === "live_duplex" || command === "live_depart";
    if (window.length !== 0 || (!departing && !(live ? liveReady() : speechReady()))) throw new Error("acting_window_only");
    const callId = newId();
    pending[callId] = { command, session: departing || (live ? liveSession : session), departing: !!departing };
    try {
      return await send(command, { ...args, callId });
    } finally {
      delete pending[callId];
    }
  };
  const read = () => invoke("acting_settings", {});
  Object.defineProperty(window, "__SPEECH_DICTIONARIES__", {
    value: async action => {
      const started = session;
      const result = await invoke("author_dictionary", { action });
      if (started !== session || !speechReady()) throw new Error("acting_window_only");
      return result;
    }
  });
  let saving = false;
  let saveFailed = false;
  let restarting = false;
  const save = async (settings) => {
    if (saving || restarting) throw new Error("acting_unavailable");
    saving = true;
    saveFailed = true;
    try {
      const result = await invoke("acting_settings", { settings });
      saveFailed = false;
      return result;
    } finally {
      saving = false;
    }
  };
  let connecting = false;
  const connect = () => {
    if (connecting) return;
    connecting = true;
    const moduleUrl = new URL("assets/acting-editor.js", `${window.location.origin}/`).href;
    import(moduleUrl)
      .then((module) => {
        const project = async (pid, editor, action) => {
          const key = JSON.stringify([pid, editor]);
          const owner = owners.get(key);
          if (!owner || !module.speechReady()) throw new Error("acting_window_only");
          const reply = await invoke("acting_project", { pid, editor, action });
          if (!module.speechReady() || owners.get(key) !== owner) throw new Error("acting_window_only");
          return reply;
        };
        const open = async (pid, editor, revision, resume) => {
          if (!module.speechReady()) throw new Error("acting_window_only");
          const key = JSON.stringify([pid, editor]);
          const previous = owners.get(key);
          const owner = { pid, editor };
          owners.set(key, owner);
          try {
            const snapshot = await invoke("acting_open", { pid, editor, revision, resume });
            const previews = new Map();
            const ipa = async (book, bid, rev, action) => {
              if (!module.speechReady() || owners.get(key) !== owner || book !== pid || rev !== revision ||
                  !snapshot.blocks.some(block => block.id === bid)) throw new Error("acting_window_only");
              const confirmed = action?.change !== undefined;
              if (confirmed && previews.get(bid) !== JSON.stringify(action.change)) throw new Error("bad_request");
              const preview = action?.preview === undefined ? undefined : JSON.stringify(action.preview);
              if (action) previews.delete(bid);
              const reply = await invoke("author_ipa", { pid, editor, bid, revision, action, confirmed });
              if (!module.speechReady() || owners.get(key) !== owner) throw new Error("acting_window_only");
              if (preview !== undefined) previews.set(bid, preview);
              return reply;
            };
            const blockRequest = (book, bid, rev, action) => {
              if (owners.get(key) !== owner || book !== pid || rev !== revision ||
                  !snapshot.blocks.some(block => block.id === bid)) throw new Error("acting_window_only");
              return project(pid, editor, { ...action, bid, revision });
            };
            const pronunciation = (book, bid, rev, operation, body) =>
              blockRequest(book, bid, rev, { channel: "pronunciation", operation, body });
            const stress = (book, bid, rev, operation, body) =>
              blockRequest(book, bid, rev, { channel: "stress", operation, body });
            const suggest = (book, bid, rev, body) =>
              blockRequest(book, bid, rev, { channel: "suggest", body });
            return { ...snapshot, ipa, suggest, pronunciation, stress, localHints: true };
          } catch (error) {
            if (owners.get(key) === owner) {
              if (previous) owners.set(key, previous);
              else owners.delete(key);
            }
            throw error;
          }
        };
        const close = async (pid, editor) => {
          const key = JSON.stringify([pid, editor]);
          const owner = owners.get(key);
          await invoke("acting_close", { pid, editor });
          if (owners.get(key) === owner) owners.delete(key);
        };
        const unlink = async (pid, editor, bid, action) => {
          if (!module.speechReady()) throw new Error("acting_window_only");
          return invoke("acting_unlink", { pid, editor, bid, action });
        };
        const restart = async () => {
          const started = session;
          const clean = () => !saving && !saveFailed && started === session && window.length === 0 && speechReady() === true &&
            typeof module.canRestartActing === "function" && module.canRestartActing() === true;
          if (restarting || !clean()) throw new Error("acting_unavailable");
          const callId = newId();
          const checkId = newId();
          restarting = true;
          pending[callId] = { command: "acting_restart", session, clean, checkId };
          try {
            const accepted = await send("acting_restart", { callId, checkId });
            if (typeof accepted !== "boolean") throw new Error("acting_response");
            return accepted;
          } finally {
            delete pending[callId];
            delete pending[checkId];
            restarting = false;
          }
        };
        const stylePlan = (pid, editor, body) => invoke("acting_style", { pid, editor, body });
        const audition = (pid, editor, revision, operation, body) => operation === "audio"
          ? invoke("acting_audition_audio", { pid, editor, revision, body })
          : invoke("acting_audition", { pid, editor, revision, operation, body });
        const personal = (pid, editor, revision, body) =>
          project(pid, editor, { channel: "personal", revision, body });
        const batch = (pid, editor, revision, operation, body) =>
          project(pid, editor, { channel: "batch", revision, operation, body });
        const capture = (pid, editor, revision, operation, body) =>
          project(pid, editor, { channel: "capture", revision, operation, body });
        const previewReading = (pid, editor, bid, body) =>
          project(pid, editor, { channel: "reading", bid, commit: false, body });
        const commitReading = (pid, editor, bid, body) =>
          project(pid, editor, { channel: "reading", bid, commit: true, body });
        const line = async (pid, editor, revision, bid, operation, body) => {
          if (operation !== "listen" && operation !== "audition/listen") {
            return project(pid, editor, { channel: "line", bid, revision, operation, body });
          }
          const key = JSON.stringify([pid, editor]);
          const owner = owners.get(key);
          if (!owner || !module.speechReady()) throw new Error("acting_window_only");
          const wav = await invoke("acting_line_audio", { pid, editor, revision, bid, operation, body });
          if (!module.speechReady() || owners.get(key) !== owner) throw new Error("acting_window_only");
          if (!(wav instanceof ArrayBuffer) || !wav.byteLength) throw new Error("acting_response");
          return new Blob([wav], { type: "audio/wav" });
        };
        module.connectActing({ read, save, open, close, unlink, restart, stylePlan, audition,
          personal, batch, capture, line, previewReading, commitReading });
        speechReady = module.speechReady;
        module.transferReviewReady(async (operation, body) => {
          const started = session;
          if (!speechReady() && operation === "pending") return { requests: [] };
          const result = await invoke("author_transfer", { operation, body });
          if (started !== session || !speechReady()) throw new Error("acting_window_only");
          return result;
        });
        module.onSpeechDeparture(() => {
          const departing = session;
          session = newId();
          for (const owner of owners.values()) {
            invoke("acting_close", owner, departing)
              .catch(() => console.error("acting editor lease cleanup failed"));
          }
          owners.clear();
        });
        liveReady = module.duplexReady;
        module.connectDuplex(async (operation, body) => {
          const documentId = liveSession;
          const payload = await invoke("live_duplex", { operation, body });
          if (documentId !== liveSession || !liveReady()) throw new Error("stale_session");
          return payload;
        });
        module.onDuplexDeparture(() => {
          const departing = liveSession;
          liveSession = newId();
          invoke("live_depart", {}, departing)
            .catch(() => console.error("Live playback cleanup failed"));
        });
      })
      .catch((error) => console.error("acting settings bridge unavailable:", error instanceof Error ? error.name : "unknown"));
  };
  connect();
  if (document.readyState === "loading") {
    document.addEventListener("DOMContentLoaded", connect, { once: true });
  }
})();
"#.replace("__EDITOR_HOST__", &host)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::cell::{Cell, RefCell};
    use tauri::ipc::Origin;
    use tauri::utils::acl::resolved::Resolved;

    #[test]
    fn prosody_bridge_scope() {
        let request = |operation, action: &str, bid: &str| AppState::author_audition_request(
            8797, "book", "editor", "nonce", 7, operation,
            json!({"block_id":bid, "request_id":"id", "action":action}),
        );
        for (operation, action) in [("prosody","prepare"), ("prosody","cancel"), ("prosody","reveal"), ("audio","audio")] {
            let req = request(operation, action, "line").unwrap();
            assert_eq!(req.uri().path(), "/projects/book/blocks/line/performance/prosody");
            assert_eq!(req.headers()["x-speech-window"], "main");
            assert_eq!(req.headers()["x-acting-editor"], "editor");
            assert_eq!(req.headers()["x-acting-nonce"], "nonce");
            assert_eq!(req.headers()["x-project-rev"], "7");
        }
        assert!(request("prosody", "accept", "line").is_err());
        assert!(request("prosody", "audio", "line").is_err());
        assert!(request("audio", "prepare", "line").is_err());
        assert!(request("prosody", "prepare", "../line").is_err());
    }

    fn url(value: &str) -> tauri::Url {
        value.parse().expect("тестовый URL должен разбираться")
    }

    fn modes(m1: bool, m2: bool) -> Modes {
        Modes { m1, m2 }
    }

    fn snapshot(current: Modes, pending: Modes, restart_required: bool) -> Snapshot {
        Snapshot {
            supported: modes(true, false),
            current,
            pending,
            restart_required,
        }
    }

    fn value_of(snapshot: &Snapshot) -> Value {
        serde_json::to_value(snapshot).expect("Snapshot должен сериализоваться")
    }

    fn call<F>(
        label: &str,
        current_url: Result<tauri::Url, String>,
        port: u16,
        settings: Option<Value>,
        service: F,
    ) -> Result<Snapshot, String>
    where
        F: FnOnce(Option<Value>) -> Result<Value, String>,
    {
        tauri::async_runtime::block_on(authorize_call(
            label,
            current_url,
            port,
            settings,
            |update| std::future::ready(service(update)),
        ))
    }

    #[derive(Clone)]
    struct FakeService {
        current: Modes,
        pending: Modes,
        available: bool,
        calls: Vec<Option<Value>>,
    }

    impl FakeService {
        fn new() -> Self {
            Self {
                current: modes(false, false),
                pending: modes(false, false),
                available: true,
                calls: Vec::new(),
            }
        }

        fn answer(&mut self, update: Option<Value>) -> Result<Value, String> {
            self.calls.push(update.clone());
            if !self.available {
                return Err(UNAVAILABLE.to_owned());
            }
            if let Some(value) = update {
                let choice: Modes = serde_json::from_value(value).map_err(|_| "acting_invalid")?;
                if choice.m2 {
                    return Err("acting_unsupported".to_owned());
                }
                self.pending = choice;
            }
            let restart_required = self.current != self.pending;
            Ok(value_of(&snapshot(self.current, self.pending, restart_required)))
        }

        fn restart(&mut self) {
            self.current = self.pending;
        }
    }

    fn book_snapshot() -> Value {
        json!({
            "pid":"book", "rev":3, "m1":true, "m2":false, "capture":false,
            "blocks":[{"id":"b17", "role_id":null}], "roles":[], "ttl_seconds":600
        })
    }

    #[test]
    fn direct_calls_from_an_inactive_main_editor_do_not_reach_the_service() {
        tauri::async_runtime::block_on(async {
            check_editor(MAIN_WINDOW, Ok(url("http://127.0.0.1:8797/")), 8797).unwrap();
            let leases = EditorLeases::default();
            for answer in ["false", "null", "", "1", r#""true""#, "true", r#"[0,false,["editor","old"]]"#] {
                let mode = || std::future::ready(Ok(answer.to_owned()));
                let discover = speech_only(OPEN, mode(), |_| async { panic!("inactive editor opened a lease") });
                assert_eq!(leases.open("book", "one", None, discover).await.unwrap_err(), WINDOW_ONLY);
                let unlink = speech_only::<Value, _>(UNLINK, mode(), |_| async { panic!("inactive editor unlinked a take") });
                assert_eq!(unlink.await.unwrap_err(), WINDOW_ONLY);
            }
            let missing = std::future::ready(Err(UNAVAILABLE.to_owned()));
            assert_eq!(speech_only::<Value, _>(OPEN, missing, |_| async { panic!("missing mode") }).await.unwrap_err(), UNAVAILABLE);
            let active = async { Ok(r#"[0,true,["editor","current"]]"#.into()) };
            let discover = speech_only(OPEN, active, |session| async move { Ok((book_snapshot(), "private".into(), session)) });
            assert_eq!(leases.open("book", "one", Some(3), discover).await.unwrap(), book_snapshot());
        });
    }

    #[test]
    fn parent_invoke_without_a_top_level_call_is_denied_even_when_speech_is_ready() {
        let id = "4cc00732-5be2-455a-8aea-bfad2a419db2";
        tauri::async_runtime::block_on(async {
            for command in COMMANDS {
                let script = claim_script(command, id).unwrap();
                assert!(script.contains("window.length"));
                assert!(script.contains(&format!(r#"window.__SPEECH_STUDIO_CLAIM__("{command}", "{id}")"#)));
                assert_eq!(claim_script(command, "").unwrap_err(), WINDOW_ONLY);
                assert_eq!(claim_script(command, &"\"".repeat(36)).unwrap_err(), WINDOW_ONLY);
                for answer in [r#"[1,true,null]"#, r#"[1,true,["editor","current"]]"#, r#"[0,true,null]"#] {
                    let denied = speech_only::<Value, _>(command, async { Ok(answer.into()) }, |_| async {
                        panic!("unregistered or framed IPC reached the author")
                    });
                    assert_eq!(denied.await.unwrap_err(), WINDOW_ONLY);
                }
            }
        });
    }

    #[test]
    fn live_cannot_close_and_departure_can_only_revoke_its_own_session() {
        tauri::async_runtime::block_on(async {
            let leases = EditorLeases::default();
            let first = async { Ok((book_snapshot(), "original".into(), "old".into())) };
            leases.open("book", "one", None, first).await.unwrap();
            let close = |session: String| {
                let leases = &leases;
                async move { leases.nonce("book", "one", &session, true).await }
            };
            let live = async { Ok(r#"[0,false,["editor","old"]]"#.into()) };
            assert_eq!(speech_only(CLOSE, live, close).await.unwrap_err(), WINDOW_ONLY);
            assert_eq!(leases.nonce("book", "one", "old", false).await.unwrap(), "original");
            let departing = || async { Ok(r#"[0,false,["departure","old"]]"#.into()) };
            for other in [COMMAND, OPEN, UNLINK, IPA] {
                assert_eq!(speech_only(other, departing(), close).await.unwrap_err(), WINDOW_ONLY);
            }
            assert_eq!(speech_only(CLOSE, departing(), close).await.unwrap(), "original");
            let next = async { Ok((book_snapshot(), "replacement".into(), "new".into())) };
            leases.open("book", "one", None, next).await.unwrap();
            assert_eq!(speech_only(CLOSE, departing(), close).await.unwrap_err(), WINDOW_ONLY);
            assert_eq!(leases.nonce("book", "one", "new", false).await.unwrap(), "replacement");
        });
    }

    #[test]
    fn failed_replacement_keeps_the_previous_lease_revocable() {
        tauri::async_runtime::block_on(async {
            let leases = EditorLeases::default();
            let first = async { Ok((book_snapshot(), "original".into(), "current".into())) };
            leases.open("book", "one", Some(3), first).await.unwrap();
            let stale = async { Err("project_changed".into()) };
            assert_eq!(leases.open("book", "one", Some(2), stale).await.unwrap_err(), "project_changed");
            let malformed = async { Ok((Value::Null, "invalid".into(), "current".into())) };
            assert_eq!(leases.open("book", "one", None, malformed).await.unwrap_err(), RESPONSE);
            assert_eq!(leases.nonce("book", "one", "current", true).await.unwrap(), "original");
            assert_eq!(leases.nonce("book", "one", "current", false).await.unwrap_err(), WINDOW_ONLY);
        });
    }

    #[test]
    fn pending_discovery_only_serializes_its_own_editor() {
        use std::future::{pending, Future};
        use std::task::{Context, Poll, Waker};

        tauri::async_runtime::block_on(async {
            let leases = EditorLeases::default();
            let first = async { Ok((book_snapshot(), "original".into(), "current".into())) };
            leases.open("book", "one", None, first).await.unwrap();
            let mut cx = Context::from_waker(Waker::noop());
            let mut slow = std::pin::pin!(leases.open("other", "two", None, pending()));
            assert!(slow.as_mut().poll(&mut cx).is_pending());
            let mut same = std::pin::pin!(leases.nonce("other", "two", "current", true));
            assert!(same.as_mut().poll(&mut cx).is_pending());
            let mut close = std::pin::pin!(leases.nonce("book", "one", "current", true));
            assert_eq!(close.as_mut().poll(&mut cx), Poll::Ready(Ok("original".into())));
        });
    }

    #[test]
    fn lease_is_native_and_scoped_to_the_project_and_editor_until_close() {
        tauri::async_runtime::block_on(async {
            let leases = EditorLeases::default();
            let snapshot = book_snapshot();
            let discover = async { Ok((snapshot.clone(), "private".to_owned(), "current".into())) };
            let opened = leases.open("book", "one", Some(3), discover).await.unwrap();
            assert_eq!(opened, snapshot);
            for (pid, editor) in [("other", "one"), ("book", "two")] {
                for close in [false, true] {
                    assert_eq!(leases.nonce(pid, editor, "current", close).await.unwrap_err(), WINDOW_ONLY);
                }
            }
            assert_eq!(leases.nonce("book", "one", "current", false).await.unwrap(), "private");
            assert_eq!(leases.nonce("book", "one", "current", true).await.unwrap(), "private");
            assert_eq!(leases.nonce("book", "one", "current", false).await.unwrap_err(), WINDOW_ONLY);
            let malformed = async { Ok((snapshot, String::new(), "current".into())) };
            assert_eq!(leases.open("book", "one", None, malformed).await.unwrap_err(), RESPONSE);
            assert_eq!(leases.nonce("book", "one", "current", false).await.unwrap_err(), WINDOW_ONLY);
        });
    }

    #[test]
    fn ipa_requires_a_fresh_editor_claim_and_confirmed_change() {
        let id = "4cc00732-5be2-455a-8aea-bfad2a419db2";
        claim_script(IPA, id).unwrap();
        let address = || Ok(url("http://127.0.0.1:8797/"));
        check_editor("main", address(), 8797).unwrap();
        assert_eq!(check_editor("widget", address(), 8797).unwrap_err(), WINDOW_ONLY);
        tauri::async_runtime::block_on(async {
            let active = async { Ok(r#"[0,true,["editor","current"]]"#.into()) };
            let op = json!({"remove":{"id":"one"}});
            let change = || json!({"change":op});
            let response = speech_only(IPA, active, |_| async {
                ipa_call("book", "line", 3, Some(change()), true, |pid, bid, rev, action| async move {
                    assert_eq!((pid, bid, rev, action), ("book", "line", 3, Some(change())));
                    Ok(json!({"rev":4,"id":"one"}))
                }).await
            }).await.unwrap();
            assert_eq!(response["rev"], 4);
            let replay = async { Ok("[0,true,null]".into()) };
            assert_eq!(speech_only::<Value, _>(IPA, replay, |_| async {
                panic!("replayed claim")
            }).await.unwrap_err(), WINDOW_ONLY);
            assert_eq!(ipa_call("book", "line", 3, Some(change()), false, |_, _, _, _| async {
                panic!("unconfirmed write")
            }).await.unwrap_err(), "bad_request");
            let preview = json!({"preview":op});
            assert_eq!(ipa_call("book", "line", 3, Some(preview), false, |_, _, _, _| async {
                Ok(json!({"preview":true,"rev":2}))
            }).await.unwrap_err(), RESPONSE);
            assert_eq!(ipa_call("book", "line", 3, None, false, |_, _, _, _| async {
                Err("project_changed".into())
            }).await.unwrap_err(), "project_changed");
        });
    }

    #[test]
    fn performance_requires_the_embedded_router_even_with_a_matching_address() {
        check_editor(MAIN_WINDOW, Ok(url("http://127.0.0.1:8797/")), 8797).unwrap();
        tauri::async_runtime::block_on(async {
            let leases = EditorLeases::default();
            let discover = async {
                let (snapshot, nonce) = AppState::author_open_performance("book", "one", None).await?;
                Ok((snapshot, nonce, "current".into()))
            };
            assert_eq!(leases.open("book", "one", None, discover).await.unwrap_err(), UNAVAILABLE);
            assert_eq!(leases.nonce("book", "one", "current", false).await.unwrap_err(), WINDOW_ONLY);
            let close = AppState::author_close_performance("book", "one", "private");
            assert_eq!(close.await.unwrap_err(), UNAVAILABLE);
            let unlink = AppState::author_unlink_performance("book", "one", "private", "b17", json!({}));
            assert_eq!(unlink.await.unwrap_err(), UNAVAILABLE);
            assert_eq!(AppState::author_ipa("book", "b17", 1, None).await.unwrap_err(), UNAVAILABLE);
        });
    }

    #[test]
    fn main_navigation_outside_the_editor_never_calls_the_author() {
        for path in ["/?widget", "/?widget&close", "/live", "/index.html", "/#widget", "/?other"] {
            let address = url(&format!("http://127.0.0.1:8797{path}"));
            for update in [None, Some(json!({"m1":true,"m2":false}))] {
                let result = call(MAIN_WINDOW, Ok(address.clone()), 8797, update, |_| {
                    panic!("non-editor navigation reached the author: {path}")
                });
                assert_eq!(result, Err(WINDOW_ONLY.to_owned()), "{path}");
            }
        }
    }

    #[test]
    fn only_the_owned_main_window_on_the_own_origin_reaches_the_service() {
        let mut service = FakeService::new();
        let initial = call(
            MAIN_WINDOW,
            Ok(url("http://127.0.0.1:8797/")),
            8797,
            None,
            |update| service.answer(update),
        )
        .unwrap();
        assert_eq!(initial, snapshot(modes(false, false), modes(false, false), false));
        assert_eq!(service.calls.len(), 1);

        for (label, address, port) in [
            ("widget", "http://127.0.0.1:8797/", 8797),
            ("other", "http://127.0.0.1:8797/", 8797),
            (MAIN_WINDOW, "http://127.0.0.1:8798/", 8797),
            (MAIN_WINDOW, "http://localhost:8797/", 8797),
            (MAIN_WINDOW, "https://127.0.0.1:8797/", 8797),
            (MAIN_WINDOW, "http://127.0.0.1.evil.example:8797/", 8797),
            (MAIN_WINDOW, "http://user@127.0.0.1:8797/", 8797),
            (MAIN_WINDOW, "http://127.0.0.1:8797/", 0),
        ] {
            let touched = Cell::new(false);
            let refused = call(
                label,
                Ok(url(address)),
                port,
                Some(json!({"m1":true,"m2":false})),
                |_| {
                    touched.set(true);
                    Ok(Value::Null)
                },
            );
            assert_eq!(refused, Err(WINDOW_ONLY.to_owned()), "{label} {address}");
            assert!(!touched.get(), "запрос не должен дойти до сервиса: {label} {address}");
        }

        let touched = Cell::new(false);
        let missing_url = call(MAIN_WINDOW, Err("url unavailable".into()), 8797, None, |_| {
            touched.set(true);
            Ok(Value::Null)
        });
        assert_eq!(missing_url, Err(UNAVAILABLE.to_owned()));
        assert!(!touched.get());
    }

    #[test]
    fn restart_requires_saved_state_confirmation_and_the_same_editor_once() {
        let asking = std::sync::atomic::AtomicBool::new(false);
        let calls = Cell::new(0);
        let saved = ("session".to_owned(), snapshot(modes(false, false), modes(true, false), true));
        let run = |first, confirmed, second| {
            let mut checks = [first, second].into_iter();
            tauri::async_runtime::block_on(restart_if_ready(
                &asking,
                || std::future::ready(checks.next().unwrap()),
                || confirmed,
                || {
                    calls.set(calls.get() + 1);
                    Ok(())
                },
            ))
        };
        let ready = || Ok(saved.clone());
        assert_eq!(run(ready(), Ok(false), ready()), Ok(false));
        assert_eq!(run(Err("acting_write".into()), Ok(true), ready()), Err("acting_write".into()));
        assert_eq!(run(ready(), Err(UNAVAILABLE.into()), ready()), Err(UNAVAILABLE.into()));
        let widget = check_editor("widget", Ok(url("http://127.0.0.1:8797/")), 8797);
        assert_eq!(run(ready(), Ok(true), widget.map(|_| saved.clone())), Err(WINDOW_ONLY.into()));
        assert!(run(ready(), Ok(true), Ok(("other".into(), saved.1.clone()))).is_err());
        let mut unchanged = saved.clone();
        unchanged.1.restart_required = false;
        assert!(run(Ok(unchanged), Ok(true), ready()).is_err());
        assert_eq!(calls.get(), 0);
        assert_eq!(run(ready(), Ok(true), ready()), Ok(true));
        assert_eq!(run(ready(), Ok(true), ready()), Err(UNAVAILABLE.into()));
        assert_eq!(calls.get(), 1);
    }

    #[test]
    fn saved_choice_stays_pending_until_a_separate_restart() {
        let service = RefCell::new(FakeService::new());

        let initial = call(
            MAIN_WINDOW,
            Ok(url("http://127.0.0.1:8797/")),
            8797,
            None,
            |update| service.borrow_mut().answer(update),
        )
        .unwrap();
        assert_eq!(initial, snapshot(modes(false, false), modes(false, false), false));

        let chosen = json!({"m1":true,"m2":false});
        let saved = call(
            MAIN_WINDOW,
            Ok(url("http://127.0.0.1:8797/")),
            8797,
            Some(chosen.clone()),
            |update| service.borrow_mut().answer(update),
        )
        .unwrap();
        assert_eq!(saved, snapshot(modes(false, false), modes(true, false), true));
        let serialized = serde_json::to_value(&saved).unwrap();
        let object = serialized.as_object().unwrap();
        assert_eq!(object.len(), 4);
        for field in ["supported", "current", "pending", "restart_required"] {
            assert!(object.contains_key(field));
        }
        assert_eq!(service.borrow().calls, [None, Some(chosen)]);

        let pending = call(
            MAIN_WINDOW,
            Ok(url("http://127.0.0.1:8797/")),
            8797,
            None,
            |update| service.borrow_mut().answer(update),
        )
        .unwrap();
        assert_eq!(pending, snapshot(modes(false, false), modes(true, false), true));
        assert_eq!(service.borrow().current, modes(false, false));

        service.borrow_mut().restart();
        let restarted = call(
            MAIN_WINDOW,
            Ok(url("http://127.0.0.1:8797/")),
            8797,
            None,
            |update| service.borrow_mut().answer(update),
        )
        .unwrap();
        assert_eq!(restarted, snapshot(modes(true, false), modes(true, false), false));
        assert_eq!(service.borrow().calls.len(), 4);
    }

    #[test]
    fn an_attached_service_without_its_own_authorization_reports_unavailable() {
        let service = RefCell::new(FakeService::new());
        service.borrow_mut().available = false;
        let chosen = json!({"m1":true,"m2":false});
        let answer = call(
            MAIN_WINDOW,
            Ok(url("http://127.0.0.1:8797/")),
            8797,
            Some(chosen.clone()),
            |update| service.borrow_mut().answer(update),
        );
        assert_eq!(answer, Err(UNAVAILABLE.to_owned()));
        assert_eq!(service.borrow().calls, [Some(chosen)]);
        assert_eq!(service.borrow().current, modes(false, false));
        assert_eq!(service.borrow().pending, modes(false, false));
    }

    #[test]
    fn missing_or_malformed_answers_fail_closed_and_keep_the_active_mode() {
        let valid = json!({
            "supported": {"m1":true,"m2":false},
            "current": {"m1":false,"m2":false},
            "pending": {"m1":false,"m2":false},
            "restart_required": false
        });
        let mut missing_restart = valid.clone();
        let _ = missing_restart.as_object_mut().unwrap().remove("restart_required");
        let mut extra = valid.clone();
        extra["extra"] = json!(true);
        let mut wrong_type = valid.clone();
        wrong_type["current"]["m1"] = json!("false");

        let service = RefCell::new(FakeService::new());
        for response in [Value::Null, json!({}), missing_restart, extra, wrong_type] {
            let answer = call(
                MAIN_WINDOW,
                Ok(url("http://127.0.0.1:8797/")),
                8797,
                None,
                |_| Ok(response.clone()),
            );
            assert_eq!(answer, Err(RESPONSE.to_owned()));
            assert_eq!(service.borrow().current, modes(false, false));
            assert_eq!(service.borrow().pending, modes(false, false));
        }

        for code in [RESPONSE, "acting_read", "acting_write", UNAVAILABLE] {
            let answer = call(
                MAIN_WINDOW,
                Ok(url("http://127.0.0.1:8797/")),
                8797,
                Some(json!({"m1":true,"m2":false})),
                |_| Err(code.to_owned()),
            );
            assert_eq!(answer, Err(code.to_owned()));
            assert_eq!(service.borrow().current, modes(false, false));
            assert_eq!(service.borrow().pending, modes(false, false));
        }
    }

    #[test]
    fn runtime_scope_opens_only_the_fixed_command_for_loopback_http() {
        let mut authority = tauri::runtime_authority!(
            std::collections::BTreeMap::new(),
            Resolved::default()
        );
        allow_command(&mut authority, 8797);
        let remote = |address: &str| Origin::Remote { url: url(address) };
        for command in COMMANDS.into_iter().chain(super::super::ums::COMMANDS) {
            assert!(authority
                .resolve_access(command, MAIN_WINDOW, MAIN_WINDOW, &remote("http://127.0.0.1:8797/"))
                .is_some());
            assert!(authority
                .resolve_access(command, MAIN_WINDOW, MAIN_WINDOW, &remote("http://127.0.0.1:8798/"))
                .is_none());
        }
        assert!(authority
            .resolve_access("other_command", MAIN_WINDOW, MAIN_WINDOW, &remote("http://127.0.0.1:8797/"))
            .is_none());
        assert!(authority
            .resolve_access(COMMAND, MAIN_WINDOW, MAIN_WINDOW, &remote("http://localhost:8797/"))
            .is_none());
        assert!(authority
            .resolve_access(COMMAND, MAIN_WINDOW, MAIN_WINDOW, &remote("https://127.0.0.1:8797/"))
            .is_none());
        assert!(authority
            .resolve_access(COMMAND, MAIN_WINDOW, MAIN_WINDOW, &Origin::Local)
            .is_none());
    }

    #[test]
    fn main_bridge_exposes_only_the_stable_module_and_fixed_command() {
        let script = main_bridge_script(8797);
        assert!(script.contains("window.top !== window"));
        assert!(script.contains(r#"Object.defineProperty(window, "__SPEECH_STUDIO_EDITOR_READY__""#));
        assert!(script.contains("configurable: false"));
        assert!(script.contains("let speechReady = () => false"));
        assert!(script.contains("speechReady = module.speechReady"));
        assert!(script.contains("const pending = Object.create(null)"));
        assert!(script.contains("window.length !== 0"));
        assert!(script.contains("if (!call || call.command !== command) return null"));
        assert!(script.contains("delete pending[callId]"));
        assert!(script.contains("module.onSpeechDeparture("));
        assert!(script.contains(r#"invoke("acting_close", owner, departing)"#));
        assert!(script.contains(r#"window.location.host !== "127.0.0.1:8797""#));
        assert!(script.contains(r#"window.location.href !== window.location.origin + "/""#));
        assert!(script.contains("assets/acting-editor.js"));
        assert!(script.contains("connectActing"));
        assert!(script.contains("module.connectDuplex("));
        assert!(script.contains("liveReady = module.duplexReady"));
        assert!(script.contains(r#"invoke("live_duplex", { operation, body })"#));
        assert!(script.contains(r#"invoke("live_depart", {}, departing)"#));
        assert!(script.contains("documentId !== liveSession"));
        let id = "4cc00732-5be2-455a-8aea-bfad2a419db2";
        for command in COMMANDS {
            let claim = claim_script(command, id).unwrap();
            let live = matches!(command, LIVE | LIVE_CLOSE);
            assert_eq!(claim.contains("__SPEECH_STUDIO_LIVE_READY__"), live);
            assert_eq!(claim.contains("__SPEECH_STUDIO_EDITOR_READY__"), !live);
        }
        assert!(script.contains(r#"invoke("acting_settings", {})"#));
        assert!(script.contains(r#"invoke("acting_settings", { settings })"#));
        assert!(script.contains("module.canRestartActing() === true"));
        assert!(script.contains(r#"send("acting_restart", { callId, checkId })"#));
        assert!(script.contains(r#"invoke("acting_open", { pid, editor, revision, resume })"#));
        assert!(script.contains(r#"invoke("acting_close", { pid, editor })"#));
        assert!(script.contains(r#"invoke("acting_unlink", { pid, editor, bid, action })"#));
        assert!(script.contains("connectActing({ read, save, open, close, unlink, restart, stylePlan, audition,"));
        assert!(script.contains("personal, batch, capture, line, previewReading, commitReading })"));
        assert!(script.contains(r#"invoke("acting_project", { pid, editor, action })"#));
        assert!(script.contains(r#"invoke("acting_line_audio", { pid, editor, revision, bid, operation, body })"#));
        assert!(script.contains(r#"invoke("author_ipa", { pid, editor, bid, revision, action, confirmed })"#));
        assert!(script.contains("owners.get(key) !== owner"));
        assert!(script.contains("previews.get(bid) !== JSON.stringify(action.change)"));
        assert!(script.contains("previews.delete(bid)"));
        assert!(!script.contains("__SPEECH_STUDIO_IPA__"));
        for forbidden in [
            "localStorage",
            "sessionStorage",
            "clipboard",
            "URLSearchParams",
            "document.cookie",
            "fetch(",
            "XMLHttpRequest",
            "WebSocket",
            "window.open",
            "http://",
            "https://",
            "token",
            "secret",
            "nonce",
            "x-speech-window",
        ] {
            assert!(!script.contains(forbidden), "мост не должен содержать {forbidden}");
        }
    }

    #[test]
    fn run_wires_the_scope_and_bridge_only_into_the_main_editor() {
        let (production, _) = include_str!("lib.rs").split_once("#[cfg(test)]").unwrap();
        let (before_run, run) = production.split_once("pub fn run()").unwrap();
        assert!(production.contains("mod acting_settings;"));
        assert!(run.contains("acting_settings::authorize(&mut context)"));
        let (_, handlers) = run.split_once(".invoke_handler(tauri::generate_handler![").unwrap();
        let (handlers, _) = handlers.split_once("])").unwrap();
        let commands: Vec<_> = handlers.split_terminator(',').map(str::trim).filter(|s| !s.is_empty()).collect();
        assert_eq!(commands, [
            "acting_settings::author", "acting_settings::acting_open",
            "acting_settings::acting_close", "acting_settings::acting_unlink",
            "acting_settings::acting_project", "acting_settings::acting_line_audio",
            "acting_settings::acting_style", "acting_settings::acting_audition",
            "acting_settings::acting_audition_audio",
            "acting_settings::author_ipa", "acting_settings::acting_restart",
            "acting_settings::author_dictionary", "acting_settings::author_transfer",
            "acting_settings::duplex::live_duplex", "acting_settings::duplex::live_depart",
            "ums::ums_status", "ums::ums_pick", "ums::ums_open",
        ]);

        let (_, widget_fn) = before_run.split_once("fn open_talk_widget(").unwrap();
        let (_, widget_builder) = widget_fn.split_once("WebviewWindowBuilder::new(").unwrap();
        let (widget_builder, _) = widget_builder.split_once(".build()").unwrap();
        assert!(widget_builder.contains(".initialization_script(runtime_version_script(service::app_version()))"));
        assert!(!widget_builder.contains("acting_settings"));

        let (_, run_builder) = run.split_once("WebviewWindowBuilder::new(").unwrap();
        let (main_builder, _) = run_builder.split_once(".build()").unwrap();
        assert!(main_builder.contains(".initialization_script(runtime_version_script(service::app_version()))"));
        assert!(main_builder.contains(".initialization_script(acting_settings::main_bridge_script(port))"));
    }
}
