use super::{component_sessions::{Action, Request}, refuse, AppState};
use crate::engines::duplex::{HARU, haru_build};
use crate::speech::{duplex::{Native, NativeBlock, NativeOutput}, stream, talk};
use acpp_server::{asset::Build, DuplexCommand};
use axum::{
    extract::{Query, State},
    http::{HeaderMap, Method, StatusCode},
    response::{sse::{Event, KeepAlive}, IntoResponse, Response, Sse},
    Extension, Json,
};
use serde_json::{json, Value};
mod bridge;
pub use bridge::NativeDuplex;
use std::{collections::HashMap, convert::Infallible, sync::{Arc, Mutex}, time::{Duration, Instant}};

#[cfg(test)]
mod tests {
    include!("duplex_api/tests.rs");

    #[tokio::test]
    async fn haru_owner_and_forgery() {
        let root = tempfile::tempdir().unwrap();
        let owner = AppState::live_player();
        let session = Arc::new(Session::new(owner.clone(), "input".into()));
        session.output.lock().unwrap().haru = true;
        let api = api(root.path(), Sessions(Arc::new(Mutex::new(Some(session.clone())))));
        let profile = json!({"profile":HARU});
        let start = owner.request(8797, Method::POST, "/speech/listen", Some(profile)).unwrap();
        let info = send(&api, start, StatusCode::OK).await;
        assert_eq!(info["input_rate"], 24000);
        assert_eq!(info["output_rate"], 24000);
        assert_eq!(info["profile"], HARU);
        for mixed in [json!({"profile":HARU,"voice":"../voice.wav"}), json!({"profile":HARU,"engine":"haru"}),
            json!({"profile":HARU,"live_profile":{}})] {
            send(&api, external("/speech/listen", mixed, false), StatusCode::BAD_REQUEST).await;
        }
        let uri = format!("/speech/live?profile={HARU}&session_id={}&epoch={}",session.id,session.epoch);
        let stream = api.clone().oneshot(owner.request(8797,Method::GET,&uri,None).unwrap()).await.unwrap();
        assert_eq!(stream.status(), StatusCode::OK);
        let block = NativeBlock { attempt: 1, reply: acpp_server::DuplexReply {
            session: acpp_server::DuplexSession { session_id:"transport".into(), epoch: 4 }, reply_id:"first".into(),
        }};
        {
            let mut output = session.output.lock().unwrap();
            output.publish(block.clone(), NativeOutput::Start).unwrap();
            let pcm = output.publish(block, NativeOutput::Pcm48 { from:0, samples:vec![800;3200] }).unwrap();
            assert_eq!(pcm["sample_rate"], 24000);
            assert_eq!(pcm["samples"][2100], 800);
        }
        let path = "/speech/listen/playback";
        let body = crate::app::tools::Tool::playback_body(&json!({
            "session_id":session.id,"epoch":session.epoch,"reply_id":"first","played_frames":2100
        }));
        let request = || owner.request(8797, Method::POST, path, Some(body.clone())).unwrap();
        let mut forged = request();
        forged.headers_mut().insert("x-speech-agent","1".parse().unwrap());
        send(&api, forged, StatusCode::FORBIDDEN).await;
        send(&api, external(path,body.clone(),false), StatusCode::FORBIDDEN).await;
        let ok = send(&api, request(), StatusCode::OK).await;
        assert_eq!(ok["played_frames"],2100);
        send(&api, request(), StatusCode::CONFLICT).await;
        assert_eq!(session.output.lock().unwrap().reply.as_ref().unwrap().played,2100);
        drop(stream);
        let next = Session::new(owner, "input".into());
        assert!(next.epoch > session.epoch);
        assert_ne!(next.id, session.id);
    }
}

#[derive(Clone)]
pub struct LivePlayer(Arc<Mutex<PlayerState>>);

#[derive(Default)]
struct PlayerState {
    revoked: bool,
    session: std::sync::Weak<Session>,
    #[cfg(test)]
    router: Option<axum::Router>,
}

impl AppState {
    /// Keep this handle inside the native shell, one per verified output window.
    pub fn live_player() -> LivePlayer {
        LivePlayer(Arc::default())
    }
}

impl LivePlayer {
    /// Dispatch through the embedded server only; HTTP cannot carry the player capability.
    pub async fn dispatch(&self, method: Method, uri: &str, body: Option<Value>) -> Result<Response, &'static str> {
        use tower::ServiceExt;
        #[cfg(test)]
        {
            let router = self.0.lock().unwrap().router.clone();
            if let Some(api) = router {
                let request = self.request(8797, method, uri, body)?;
                return Ok(api.oneshot(request).await.expect("infallible router"));
            }
        }
        let port = super::service::bound_port().ok_or("live_unavailable")?;
        let api = super::PERFORMANCE_API.get().ok_or("live_unavailable")?;
        let request = self.request(port, method, uri, body)?;
        Ok(api.clone().oneshot(request).await.expect("infallible router"))
    }

    /// Native IPC only. The shell verifies the sender and constructs the operation.
    fn request(&self, port: u16, method: Method, uri: &str, body: Option<Value>)
        -> Result<axum::extract::Request, &'static str>
    {
        let uri: axum::http::Uri = uri.parse().map_err(|_| "bad_request")?;
        if uri.authority().is_some() || !matches!((&method, uri.path()),
            (&Method::GET, "/speech/live") | (&Method::DELETE, "/speech/listen")
            | (&Method::POST, "/speech/listen" | "/speech/listen/playback" | "/speech/listen/mute"))
            || (method == Method::GET && !uri.query().is_some_and(|query|
                query.split('&').any(|pair| matches!(pair.strip_prefix("profile="), Some(HARU)))))
            || (method == Method::POST && uri.path() == "/speech/listen"
                && !body.as_ref().is_some_and(|v| native_profile(v) == Ok(true))) {
            return Err("bad_request");
        }
        let mut request = axum::http::Request::builder().method(method).uri(uri)
            .header("host", format!("127.0.0.1:{port}"))
            .header("origin", format!("http://127.0.0.1:{port}"))
            .header("x-speech-window", "main")
            .extension(self.clone());
        let body = match body {
            Some(value) => {
                request = request.header("content-type", "application/json");
                axum::body::Body::from(value.to_string())
            }
            None => axum::body::Body::empty(),
        };
        request.body(body).map_err(|_| "bad_request")
    }
}

pub(super) fn native_profile(body: &Value) -> Result<bool, &'static str> {
    if matches!(body.get("engine").and_then(Value::as_str), Some(HARU | "haru")) {
        return Err("bad_live_profile");
    }
    match body.get("profile") {
        None => Ok(false),
        Some(profile) if profile == HARU && body.as_object().is_some_and(|map| map.len() == 1) => Ok(true),
        _ => Err("bad_live_profile"),
    }
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Receipt {
    session_id: String,
    epoch: u64,
    reply_id: String,
    played_frames: u64,
    #[serde(default)]
    interrupted: bool,
}

impl Receipt {
    pub(super) fn parse(value: &Value) -> Result<Self, &'static str> {
        let receipt: Self = serde_json::from_value(value.clone()).map_err(|_| "bad_playback")?;
        if [&receipt.session_id, &receipt.reply_id].iter().any(|id|
            id.trim().is_empty() || id.len() > 128 || id.chars().any(char::is_control)) {
            return Err("bad_playback");
        }
        Ok(receipt)
    }
}

#[derive(Clone, Default)]
pub(super) struct Sessions(Arc<Mutex<Option<Arc<Session>>>>);

mod capture;

struct Session {
    owner: LivePlayer,
    pid: String,
    capture: Option<capture::Capture>,
    id: String,
    epoch: u64,
    native: Arc<Native>,
    began: Instant,
    output: Mutex<Output>,
}

#[derive(Default)]
struct Output {
    haru: bool,
    cutting: bool,
    watching: bool,
    stopped: bool,
    finished: bool,
    error: Option<&'static str>,
    seq: u64,
    reply: Option<Reply>,
}

struct Reply {
    block: NativeBlock,
    ended: Option<Instant>,
    issued: u64,
    played: u64,
    reported: u64,
}

impl Session {
    fn new(owner: LivePlayer, pid: String) -> Self {
        use std::sync::atomic::{AtomicU64, Ordering};
        static EPOCH: AtomicU64 = AtomicU64::new(1);
        Self {
            owner, pid, capture: None, id: uuid::Uuid::new_v4().to_string(),
            epoch: EPOCH.fetch_add(1, Ordering::Relaxed),
            native: Arc::new(Native::default()), began: Instant::now(),
            output: Mutex::default(),
        }
    }

    fn owns(&self, player: &Option<Extension<LivePlayer>>, headers: &HeaderMap) -> bool {
        !headers.contains_key("x-speech-agent") && !super::agent::by_agent(headers) && player.as_ref().is_some_and(|Extension(p)| Arc::ptr_eq(&self.owner.0, &p.0))
    }

    fn info(&self) -> Response {
        let output = self.output.lock().unwrap();
        let reason = output.error.or(output.stopped.then_some("session_closed"));
        let status = if reason.is_some() { StatusCode::CONFLICT } else { StatusCode::OK };
        (status, Json(json!({
            "session_id":self.id, "epoch":self.epoch, "profile":HARU, "pid":self.pid,
            "input_rate":24000, "output_rate":24000, "input":"pcm16", "output":"pcm16",
            "turn":"native", "muted":self.native.muted(), "live":reason.is_none() && output.seq > 0,
            "starting":reason.is_none() && output.seq == 0,
            "reason_code":reason, "error":reason
        }))).into_response()
    }

    fn cancel(&self) {
        let mut output = self.output.lock().unwrap_or_else(|p| p.into_inner());
        output.stopped = true;
        output.reply = None;
        self.native.cancel();
    }
}

fn unavailable(reason: &'static str) -> Response {
    (StatusCode::CONFLICT, Json(json!({"error":reason,"reason_code":reason,"profile":HARU,"live":false}))).into_response()
}

fn denied() -> Response {
    refuse(StatusCode::FORBIDDEN, "player_required", "player_required")
}

fn package(st: &AppState) -> Result<(Build, String), &'static str> {
    let (unit, variant) = ("haru", "q8_0");
    Native::check_guard(&st.models_root).map_err(|reason| match reason.as_str() {
        "owner_gate_unavailable" => "owner_gate_unavailable",
        "text_guard_unavailable" => "text_guard_unavailable",
        "invalid_guard" => "invalid_guard",
        _ => "invalid_selection",
    })?;
    if let Some(local) = crate::engines::duplex::local_weights(&st.models_root)? {
        return Ok((haru_build(&st.models_root)?, local.model.entry().id.clone()));
    }
    let sessions = crate::model_storage::sessions(&st.repo_root);
    let release = sessions.selected_release(unit, variant).ok_or("missing_release")?;
    let plan = sessions.prepare(Request {
        unit_id: unit.into(), release_id: release.clone(), variant: variant.into(),
        digest: sessions.catalogue().digest(), action: Action::Select, offline: true,
    }).map_err(|_| "missing_contract")?;
    let [variant] = plan.selection().builds() else { return Err("missing_contract") };
    let [choice] = plan.selection().choices() else { return Err("missing_contract") };
    if choice.unit_id != unit || choice.release_id != release || variant.backend != "any" {
        return Err("generation_changed");
    }
    Ok((haru_build(&st.models_root)?, choice.release_id.clone()))
}

/// Cold candidates are not running routes. No microphone, downloads, server start or model load.
pub(super) async fn candidate(st: AppState) -> Value {
    let result = tokio::task::spawn_blocking(move || -> Result<Value, &'static str> {
        use crate::engines::{acpp, profiles};
        let (build, release) = package(&st)?;
        let program = acpp::program(&st.repo_root, build).map_err(|_| "backend")?;
        if !program.ready(&st.repo_root, build) { return Err("backend"); }
        let mut row = json!({
            "engine":"audio.cpp","family":"haru","model":HARU,"task":"duplex","mode":"streaming",
            "planned_backend":acpp::backend_key(build.backend()),"profile_slug":"haru",
            "display_name":"Haru 4B · GGUF","release_id":release,"state":"installed","protocol":"studio.duplex.v1"
        });
        row["route_id"] = profiles::route_id(&row).into();
        Ok(row)
    }).await.unwrap_or(Err("backend"));
    result.unwrap_or_else(|code| json!({"reason":code}))
}

pub(super) async fn start(
    State(st): State<AppState>, Extension(sessions): Extension<Sessions>,
    player: Option<Extension<LivePlayer>>, headers: HeaderMap, body: Option<Json<Value>>,
) -> Response {
    let native = match body.as_ref().map(|v| native_profile(&v.0)).transpose() {
        Ok(Some(true)) => true,
        Ok(_) => false,
        Err(e) => return refuse(StatusCode::BAD_REQUEST, e, e),
    };
    if !native {
        {
            let mut slot = sessions.0.lock().unwrap();
            if let Some(session) = slot.as_ref() {
                let output = session.output.lock().unwrap();
                if !output.stopped && (!output.finished || output.draining()) { return unavailable("busy"); }
                drop(output);
                slot.take();
            }
        }
        return talk::listen_start(State(st), headers, body).await;
    }
    let haru = body.as_ref().is_some_and(|v| v.0["profile"] == HARU);
    {
        let mut slot = sessions.0.lock().unwrap();
        if let Some(session) = slot.as_ref() {
            let closed = {
                let output = session.output.lock().unwrap();
                if output.draining() || (output.haru != haru && !output.finished && !output.stopped) { return unavailable("busy"); }
                output.finished || output.stopped
            };
            if !closed || player.is_none() || headers.contains_key("x-speech-agent") || super::agent::by_agent(&headers) {
                if player.is_some() {
                    if !session.owns(&player, &headers) { return denied(); }
                    let mut state = session.owner.0.lock().unwrap();
                    if state.revoked { return denied(); }
                    state.session = Arc::downgrade(session);
                }
                return session.info();
            }
            slot.take();
        }
    }
    let prior = crate::listening::recording();
    let Some(Extension(owner)) = player else {
        return if prior.is_none() { unavailable("mic_off") } else { denied() };
    };
    if headers.contains_key("x-speech-agent") || super::agent::by_agent(&headers) { return denied(); }
    if crate::listening::recognition::state()["running"] == true { return unavailable("busy"); }
    let check = st.clone();
    let (build, release) = match tokio::task::spawn_blocking(move || package(&check)).await {
        Ok(Ok(pair)) => pair,
        Ok(Err(reason)) => return unavailable(reason),
        Err(_) => return unavailable("probe_failed"),
    };
    let (pid, capture) = match capture::acquire(&st, &owner, prior).await {
        Ok(opened) => opened,
        Err(reason) => return unavailable(reason),
    };
    let mut opened = Session::new(owner, pid);
    opened.capture = capture;
    let session = Arc::new(opened);
    session.output.lock().unwrap().haru = haru;
    {
        let mut slot = sessions.0.lock().unwrap();
        if slot.is_some() { return unavailable("busy"); }
        if crate::listening::recording().as_deref() != Some(&session.pid) { return unavailable("capture_changed"); }
        let mut state = session.owner.0.lock().unwrap();
        if state.revoked { return denied(); }
        state.session = Arc::downgrade(&session);
        *slot = Some(session.clone());
    }
    let worker = session.clone();
    tokio::task::spawn_blocking(move || {
        let outcome = worker.native.run(&worker.pid, &st.repo_root, &st.models_root, build, &release);
        {
            let mut output = worker.output.lock().unwrap_or_else(|e| e.into_inner());
            output.finished = true;
            if !output.stopped { output.error = outcome.reason_code; }
        }
        if worker.capture.is_some() {
            tokio::spawn(async move {
                if let Some(input) = worker.capture.as_ref() {
                    if let Err(reason) = input.finish().await {
                        worker.output.lock().unwrap_or_else(|p| p.into_inner()).error = Some(reason);
                        tracing::error!(reason, "failed to finalize Live recording");
                    }
                }
            });
        }
    });
    session.info()
}

pub(super) async fn playback(
    Extension(sessions): Extension<Sessions>, player: Option<Extension<LivePlayer>>,
    headers: HeaderMap, Json(body): Json<Value>,
) -> Response {
    let Some(session) = sessions.0.lock().unwrap().clone() else { return unavailable("session_closed") };
    if !session.owns(&player, &headers) { return denied(); }
    let receipt = match Receipt::parse(&body) {
        Ok(r) => r,
        Err(e) => return refuse(StatusCode::BAD_REQUEST, e, e),
    };
    let mut output = session.output.lock().unwrap();
    if !output.watching || output.stopped || output.error.is_some() || session.id != receipt.session_id
        || session.epoch != receipt.epoch { return unavailable("stale_session"); }
    let cutting = output.cutting;
    let haru = output.haru;
    if receipt.interrupted != cutting { return unavailable("stale_reply"); }
    let Some(reply) = output.reply.as_mut().filter(|r| r.block.reply.reply_id == receipt.reply_id)
        else { return unavailable("stale_reply") };
    if !(reply.played..=reply.issued).contains(&receipt.played_frames) {
        return unavailable("invalid_played_frames");
    }
    if cutting {
        if session.native.cut_receipt(&reply.block, receipt.played_frames).is_err() {
            return unavailable("stale_reply");
        }
        output.reply = None;
        output.cutting = false;
        return Json(json!({"played_frames":receipt.played_frames})).into_response();
    }
    if haru && receipt.played_frames == reply.played { return unavailable("invalid_played_frames"); }
    reply.played = receipt.played_frames;
    Json(json!({"played_frames":reply.played})).into_response()
}

impl Output {
    fn draining(&self) -> bool {
        self.finished && !self.stopped && self.error.is_none()
    }

    fn publish(&mut self, block: NativeBlock, item: NativeOutput) -> Result<Value, &'static str> {
        let id = block.reply.reply_id.clone();
        let mut event = match item {
            NativeOutput::Start => {
                if self.reply.is_some() || self.cutting {
                    return Err("stale_reply");
                }
                self.reply = Some(Reply { block, ended: None, issued: 0, played: 0, reported: 0 });
                json!({"kind":"reply_start"})
            }
            NativeOutput::Text(text) => {
                if !self.reply.as_ref().is_some_and(|r| r.block == block && r.ended.is_none()) {
                    return Err("stale_reply");
                }
                json!({"kind":"text","text":text})
            }
            NativeOutput::Pcm48 { from, samples } => {
                let reply = self.reply.as_mut().filter(|r| r.block == block && r.ended.is_none()).ok_or("stale_reply")?;
                if reply.issued != from { return Err("invalid_output_offset"); }
                reply.issued += samples.len() as u64;
                json!({"kind":"pcm","sample_rate":24000,"frame_index":from,"samples":samples})
            }
            NativeOutput::Cut { played } if self.haru => {
                if !self.reply.as_ref().is_some_and(|r| r.block == block) { return Err("stale_reply"); }
                self.cutting = true;
                json!({"kind":"yield","played_frames":played,"receipt_required":true})
            }
            NativeOutput::Cut { played } => {
                self.reply = None;
                json!({"kind":"yield","played_frames":played})
            }
            NativeOutput::End { frames } => {
                // An interrupted reply was already retired by the cut.
                if let Some(reply) = &mut self.reply {
                    if reply.block != block || reply.ended.is_some() { return Err("stale_reply"); }
                    if reply.issued != frames { return Err("invalid_output_length"); }
                    let rate = 24000.0;
                    let tail = Duration::from_secs_f64((frames - reply.played) as f64 / rate);
                    // Allow the outstanding audio plus the same receipt grace as a Haru cut.
                    reply.ended = Some(Instant::now() + tail + Duration::from_secs(2));
                    if reply.reported == frames { self.reply = None; }
                }
                json!({"kind":"reply_end","frames":frames})
            }
            NativeOutput::ToolCall { .. } => return Err("private_event"),
        };
        event["reply_id"] = json!(id);
        Ok(event)
    }

    fn next(&mut self, native: &Native) -> Result<Option<Value>, &'static str> {
        if self.stopped { return Ok(Some(json!({"kind":"session_end"}))); }
        if let Some(reason) = self.error { return Err(reason); }
        // Coalesce cumulative receipts without letting a slow reader grow a control queue.
        if let Some(reply) = self.reply.as_mut().filter(|r| r.played > r.reported) {
            match native.control(&reply.block, DuplexCommand::PlayedFrames(reply.played)) {
                Ok(()) => {
                    reply.reported = reply.played;
                    if reply.ended.is_some() && reply.reported == reply.issued { self.reply = None; }
                }
                // A yield may already be queued ahead of this receipt.
                Err(e) if e == "stale_reply" && reply.ended.is_none() => self.reply = None,
                Err(_) => return Err("playback_rejected"),
            }
        }
        if let Some(deadline) = self.reply.as_ref().and_then(|reply| reply.ended) {
            if Instant::now() >= deadline { return Err("playback_timeout"); }
            return Ok(None);
        }
        match native.next_output() {
            Ok(Some((block, item))) => self.publish(block, item).map(Some),
            Ok(None) => Ok(None),
            Err(e) if e == "session_closed" => {
                if self.reply.is_some() { return Err("invalid_reply_end"); }
                self.stopped = true;
                Ok(Some(json!({"kind":"session_end"})))
            }
            Err(_) => Err("output_failed"),
        }
    }
}

struct Subscription(Arc<Session>);

impl Drop for Subscription {
    fn drop(&mut self) {
        self.0.cancel();
    }
}

pub(super) async fn events(
    Extension(sessions): Extension<Sessions>, player: Option<Extension<LivePlayer>>,
    headers: HeaderMap, Query(q): Query<HashMap<String, String>>,
) -> Response {
    let Some(profile) = q.get("profile") else { return stream::events(Query(q)).await };
    if profile != HARU { return refuse(StatusCode::BAD_REQUEST, "bad_live_profile", "profile"); }
    let Some(session) = sessions.0.lock().unwrap().clone() else { return unavailable("session_closed") };
    if !session.owns(&player, &headers) { return denied(); }
    if q.get("session_id") != Some(&session.id) || q.get("epoch") != Some(&session.epoch.to_string()) {
        return unavailable("stale_session");
    }
    {
        let mut output = session.output.lock().unwrap();
        if output.haru != (profile == HARU) { return unavailable("stale_session"); }
        if output.watching || output.stopped { return unavailable("busy"); }
        output.watching = true;
    }
    let subscription = Subscription(session);
    let window = Native::window_subscription();
    let events = async_stream::stream! {
        let _window = window;
        let session = &subscription.0;
        loop {
            let event = {
                let mut output = session.output.lock().unwrap();
                let next = match output.next(&session.native) {
                    Ok(item) => item,
                    Err(reason) => {
                        output.error = Some(reason);
                        output.stopped = true;
                        session.native.cancel();
                        Some(json!({"kind":"error","reason_code":reason}))
                    }
                };
                next.map(|mut event| {
                    output.seq += 1;
                    event["seq"] = json!(output.seq);
                    event["time_ms"] = json!(session.began.elapsed().as_millis());
                    event["session_id"] = json!(session.id);
                    event["epoch"] = json!(session.epoch);
                    event
                })
            };
            if let Some(event) = event {
                let end = event["kind"] == "session_end";
                yield Ok::<_, Infallible>(Event::default().data(event.to_string()));
                if end { break; }
            } else {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        }
    };
    Sse::new(events).keep_alive(KeepAlive::default()).into_response()
}

pub(super) async fn mute(
    Extension(sessions): Extension<Sessions>, player: Option<Extension<LivePlayer>>,
    headers: HeaderMap, Json(body): Json<Value>,
) -> Response {
    let current = sessions.0.lock().unwrap().clone();
    let Some(session) = current else {
        if body.get("session_id").is_some() || body.get("epoch").is_some() { return unavailable("stale_session"); }
        return talk::listen_mute(headers, Json(body)).await;
    };
    let output = session.output.lock().unwrap();
    if output.stopped || output.finished || body["session_id"] != session.id || body["epoch"] != session.epoch {
        return unavailable("stale_session");
    }
    let muted = match body.get("muted") {
        Some(Value::Bool(value)) => *value,
        None if body["toggle"] == true => !session.native.muted(),
        None => true,
        _ => return refuse(StatusCode::BAD_REQUEST, "bad_request", "muted"),
    };
    if !session.owns(&player, &headers) {
        return refuse(StatusCode::FORBIDDEN, "mic_only_person", t!("mic-only-person"));
    }
    session.native.mute(muted);
    Json(json!({"session_id":session.id,"epoch":session.epoch,"muted":muted})).into_response()
}

pub(super) async fn stop(
    State(st): State<AppState>, Extension(sessions): Extension<Sessions>, Query(q): Query<HashMap<String,String>>,
    player: Option<Extension<LivePlayer>>, headers: HeaderMap,
) -> Response {
    let current = {
        let mut slot = sessions.0.lock().unwrap();
        if let Some(session) = slot.as_ref() {
            if !session.owns(&player, &headers) { return denied(); }
            if q.get("session_id") != Some(&session.id) || q.get("epoch") != Some(&session.epoch.to_string()) {
                return unavailable("stale_session");
            }
            session.cancel();
        } else if q.contains_key("session_id") || q.contains_key("epoch") {
            return unavailable("stale_session");
        }
        slot.take()
    };
    if let Some(session) = current {
        if let Some(input) = session.capture.as_ref() {
            if let Err(reason) = input.finish().await { return unavailable(reason); }
        }
        // A tap on an already-running Listening recording owns only the tap.
        return Json(json!({"session_id":session.id,"epoch":session.epoch,"stopped":true})).into_response();
    }
    talk::listen_stop(State(st)).await
}
