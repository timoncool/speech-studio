use std::future::{poll_fn, Future};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::body::{to_bytes, Body};
use axum::extract::{FromRequest, MatchedPath, Request, State};
use axum::http::{header, HeaderValue, Method, StatusCode};
use axum::middleware::{from_fn_with_state, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use axum::{Json, Router};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tokio::sync::{watch, Notify};
use tower::ServiceExt;

const FILE: &str = "studio-hub-privacy.json";
const READ_ERROR: &str = "hub_privacy_read_failed";
const WRITE_ERROR: &str = "hub_privacy_write_failed";
const EXIT_WAIT: Duration = Duration::from_secs(8);

pub(super) trait Client: Send + Sync + 'static {
    fn routes(&self) -> Router;
    fn acknowledge(&self, enabled: bool);
    fn telemetry_on(&self) -> bool;
    fn refresh(&self) -> impl Future<Output = Result<(), String>> + Send;
    fn send_reports(&self) -> impl Future<Output = ()> + Send;
    fn flush(&self, wait: Duration) -> impl Future<Output = ()> + Send;
}

impl Client for studio_hub_client::Hub {
    fn routes(&self) -> Router {
        self.router()
    }

    fn acknowledge(&self, enabled: bool) {
        self.acknowledge(enabled);
    }

    fn telemetry_on(&self) -> bool {
        self.telemetry_on()
    }

    async fn refresh(&self) -> Result<(), String> {
        self.refresh().await
    }

    async fn send_reports(&self) {
        self.send_reports().await;
    }

    async fn flush(&self, wait: Duration) {
        self.flush(wait).await;
    }
}

#[derive(Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Saved {
    version: u8,
    telemetry: bool,
    news: bool,
    // The client keeps its feed across revocations. Only a later validation can make it visible again.
    news_since: i64,
    #[serde(default = "local_default")]
    local_only: bool,
}

fn local_default() -> bool {
    false
}

fn load(path: &Path) -> Result<Option<Saved>, String> {
    let bytes = match std::fs::read(path) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error.to_string()),
    };
    if bytes.iter().find(|byte| !byte.is_ascii_whitespace()) != Some(&b'{') {
        return Err("expected a Hub privacy object".into());
    }
    let saved: Saved = serde_json::from_slice(&bytes).map_err(|error| error.to_string())?;
    if saved.version != 1 || (saved.news && saved.news_since <= 0) || (!saved.news && saved.news_since != 0) {
        return Err("invalid Hub privacy record".into());
    }
    Ok(Some(saved))
}

fn persist(path: &Path, previous: Option<Saved>, saved: Saved) -> Result<(), String> {
    if load(path)? != previous {
        return Err("Hub privacy changed on disk".into());
    }
    let bytes = serde_json::to_vec(&saved).map_err(|error| error.to_string())?;
    crate::platform::fs::write_atomic(path, &bytes)?;
    if load(path)? != Some(saved) {
        return Err("Hub privacy write verification failed".into());
    }
    Ok(())
}

fn disabled_by_env(dnt: &str, telemetry: &str) -> bool {
    matches!(dnt.trim().to_ascii_lowercase().as_str(), "1" | "true" | "yes" | "on")
        || matches!(telemetry.trim().to_ascii_lowercase().as_str(), "0" | "false" | "no" | "off")
}

struct Status {
    saved: Option<Saved>,
    error: Option<&'static str>,
    revision: u64,
    validated_at: Option<i64>,
}

pub(super) struct Controller<H> {
    pub(super) hub: H,
    path: PathBuf,
    disabled: bool,
    status: Mutex<Status>,
    news: watch::Sender<bool>,
    reports: watch::Sender<bool>,
    updates: watch::Sender<bool>,
    soon: Notify,
}

impl<H: Client> Controller<H> {
    pub(super) fn open(hub: H, root: &Path) -> Arc<Self> {
        let disabled = disabled_by_env(
            &std::env::var("DO_NOT_TRACK").unwrap_or_default(),
            &std::env::var("STUDIO_TELEMETRY").unwrap_or_default(),
        );
        Self::new(hub, root, disabled)
    }

    fn new(hub: H, root: &Path, disabled: bool) -> Arc<Self> {
        let path = root.join(FILE);
        let settings = load(&path).and_then(|saved| {
            if saved.is_some() { return Ok(saved); }
            let legacy = studio_hub_client::state::State::load(&root.join("studio-hub.json"))?;
            if !legacy.acknowledged { return Ok(None); }
            let migrated = Saved {
                version: 1, telemetry: legacy.telemetry.unwrap_or(true), news: true,
                news_since: chrono::Utc::now().timestamp(), local_only: false,
            };
            persist(&path, None, migrated)?;
            Ok(Some(migrated))
        });
        let (saved, error) = match settings {
            Ok(saved) => (saved, None),
            Err(error) => {
                tracing::error!("Hub privacy: {error}");
                (None, Some(READ_ERROR))
            }
        };
        let news = saved.is_some_and(|s| s.news);
        if saved.is_some() || error.is_some() || hub.telemetry_on() {
            hub.acknowledge(!disabled && saved.is_some_and(|s| s.telemetry));
        }
        let reports = !disabled && saved.is_some_and(|s| s.telemetry) && hub.telemetry_on();
        Arc::new(Self {
            hub,
            path,
            disabled,
            status: Mutex::new(Status { saved, error, revision: 0, validated_at: None }),
            news: watch::channel(news).0,
            reports: watch::channel(reports).0,
            updates: watch::channel(saved.is_some_and(|s| !s.local_only)).0,
            soon: Notify::new(),
        })
    }

    pub(super) fn update_permit(&self) -> Option<crate::UpdatePermit> {
        let _state = self.status.lock().unwrap();
        crate::UpdatePermit::acquire(&self.updates)
    }

    #[cfg(test)]
    fn save(&self, telemetry: bool, news: Option<bool>, local_only: Option<bool>) -> Result<u64, &'static str> {
        self.save_choice(telemetry, news, local_only, false)
    }

    fn save_choice(&self, telemetry: bool, news: Option<bool>, local_only: Option<bool>, initial: bool) -> Result<u64, &'static str> {
        let mut state = self.status.lock().unwrap();
        if initial && state.saved.is_some() {
            return Ok(state.revision);
        }
        if state.error == Some(READ_ERROR) {
            return Err(READ_ERROR);
        }
        let was_news = *self.news.borrow();
        let news = news.unwrap_or(was_news);
        let saved = Saved {
            version: 1,
            telemetry: telemetry && !self.disabled,
            local_only: local_only.unwrap_or_else(|| !*self.updates.borrow()),
            news,
            news_since: if !news {
                0
            } else if was_news {
                state.saved.unwrap().news_since
            } else {
                chrono::Utc::now().timestamp()
            },
        };
        state.revision += 1;
        if saved.local_only {
            self.updates.send_if_modified(|on| std::mem::replace(on, false));
        }
        if !news {
            self.news.send_if_modified(|on| std::mem::replace(on, false));
            state.validated_at = None;
        }
        if !saved.telemetry {
            self.reports.send_if_modified(|on| std::mem::replace(on, false));
            self.hub.acknowledge(false);
        }
        if let Err(error) = persist(&self.path, state.saved, saved) {
            tracing::error!("Hub privacy: {error}");
            state.error = Some(WRITE_ERROR);
            self.updates.send_replace(false);
            state.validated_at = None;
            self.news.send_replace(false);
            self.reports.send_replace(false);
            self.hub.acknowledge(false);
            return Err(WRITE_ERROR);
        }
        state.saved = Some(saved);
        state.error = None;
        if !saved.local_only {
            self.updates.send_if_modified(|on| !std::mem::replace(on, true));
        }
        if news && !was_news {
            self.news.send_replace(true);
        }
        if saved.telemetry && !*self.reports.borrow() {
            self.hub.acknowledge(true);
            self.reports.send_replace(self.hub.telemetry_on());
        }
        Ok(state.revision)
    }

    // A receiver identifies one uninterrupted grant, even if off and on coalesce before the next poll.
    // The client commits results inside its futures, so serialize each poll (not the network wait) with revocation.
    async fn granted<T>(&self, permit: &watch::Receiver<bool>, operation: impl Future<Output = T>) -> Option<T> {
        let mut revoked = permit.clone();
        tokio::pin!(operation);
        tokio::select! {
            biased;
            _ = revoked.changed() => None,
            result = poll_fn(|cx| {
                let _state = self.status.lock().unwrap();
                if permit.has_changed().unwrap() || !*permit.borrow() {
                    return std::task::Poll::Ready(None);
                }
                operation.as_mut().poll(cx).map(Some)
            }) => result,
        }
    }

    pub(super) fn exit_permit(&self) -> Option<watch::Receiver<bool>> {
        let permit = self.reports.subscribe();
        let enabled = *permit.borrow();
        enabled.then_some(permit)
    }

    pub(super) async fn flush_on_exit(&self, permit: watch::Receiver<bool>) {
        let flush = self.granted(&permit, self.hub.flush(EXIT_WAIT));
        if tokio::time::timeout(EXIT_WAIT, flush).await.is_err() {
            tracing::warn!("Hub statistics timed out at exit");
        }
    }

    pub(super) fn recorded(&self) {
        if *self.reports.borrow() {
            self.soon.notify_one();
        }
    }

    pub(super) fn start(self: &Arc<Self>) {
        tokio::spawn(self.clone().feed_loop());
        tokio::spawn(self.clone().report_loop(Duration::from_secs(60), Duration::from_secs(120)));
    }

    async fn report_loop(self: Arc<Self>, first: Duration, soon: Duration) {
        let mut permit = self.reports.subscribe();
        while permit.wait_for(|on| *on).await.is_ok() {
            tokio::select! {
                _ = permit.changed() => continue,
                _ = tokio::time::sleep(first) => {}
            }
            while self.granted(&permit, self.hub.send_reports()).await.is_some() {
                tokio::select! {
                    _ = permit.changed() => break,
                    _ = tokio::time::sleep(Duration::from_secs(6 * 3600)) => {}
                    _ = async {
                        self.soon.notified().await;
                        tokio::time::sleep(soon).await;
                    } => {}
                }
            }
        }
    }

    fn refreshed(&self, permit: &watch::Receiver<bool>) {
        let mut state = self.status.lock().unwrap();
        if !permit.has_changed().unwrap() && *permit.borrow() {
            state.validated_at = Some(chrono::Utc::now().timestamp());
        }
    }

    async fn feed_loop(self: Arc<Self>) {
        let mut permit = self.news.subscribe();
        while permit.wait_for(|on| *on).await.is_ok() {
            if let Err(error) = self.snapshot(None).await {
                tracing::warn!("Hub cache status: {error}");
            }
            loop {
                let validated = self.status.lock().unwrap().validated_at;
                if validated.is_none_or(|at| chrono::Utc::now().timestamp() - at >= 3600) {
                    match self.granted(&permit, self.hub.refresh()).await {
                        None => break,
                        Some(Ok(())) => self.refreshed(&permit),
                        Some(Err(error)) => tracing::warn!("Hub refresh: {error}"),
                    }
                }
                tokio::select! {
                    _ = permit.changed() => break,
                    _ = tokio::time::sleep(Duration::from_secs(600)) => {}
                }
            }
        }
    }

    pub(super) fn router<S: Clone + Send + Sync + 'static>(self: &Arc<Self>) -> Router<S> {
        self.hub.routes()
            .route_layer(from_fn_with_state(self.clone(), Self::guard))
            .route("/v1/hub/privacy", post(Self::privacy).with_state(self.clone()))
            .layer(axum::middleware::map_response(|mut response: Response| async move {
                response.headers_mut().insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
                response
            }))
            .with_state(())
    }

    async fn snapshot(&self, expected: Option<u64>) -> Result<Value, &'static str> {
        let revision = expected.unwrap_or_else(|| self.status.lock().unwrap().revision);
        let request = Request::builder().uri("/v1/hub/state").body(Body::empty()).unwrap();
        let response = self.hub.routes().oneshot(request).await.unwrap();
        self.decorate(response, revision).await
    }

    async fn decorate(&self, response: Response, revision: u64) -> Result<Value, &'static str> {
        let bytes = to_bytes(response.into_body(), usize::MAX).await.map_err(|_| "hub_invalid_state")?;
        let mut out: Value = serde_json::from_slice(&bytes).map_err(|_| "hub_invalid_state")?;
        if !out.is_object() {
            return Err("hub_invalid_state");
        }
        let mut state = self.status.lock().unwrap();
        if revision != state.revision {
            return Err("hub_privacy_changed");
        }
        let telemetry = *self.reports.borrow() && self.hub.telemetry_on();
        let news = *self.news.borrow();
        let install = out["telemetry"]["install"].as_str().filter(|_| telemetry).map(str::to_owned);
        out["telemetry"] = json!({
            "enabled": telemetry, "acknowledged": state.saved.is_some() && state.error.is_none(),
            "disabledByEnv": self.disabled, "install": install,
        });
        out["news"] = json!({ "enabled": news });
        out["local_only"] = json!(!*self.updates.borrow());
        out["privacyError"] = json!(state.error);
        if news && state.validated_at.is_none() {
            let now = chrono::Utc::now().timestamp();
            state.validated_at = out["fetchedAt"].as_i64().filter(|&at| at > state.saved.unwrap().news_since && at <= now);
        }
        if !news || state.validated_at.is_none() {
            out["items"] = json!([]);
            out["source"] = Value::Null;
            out["fetchedAt"] = Value::Null;
            if !news {
                out["lastError"] = Value::Null;
            }
        }
        Ok(out)
    }

    async fn apply(&self, telemetry: bool, news: Option<bool>, local_only: Option<bool>, initial: bool) -> Response {
        let revision = match self.save_choice(telemetry, news, local_only, initial) {
            Ok(revision) => revision,
            Err(code) => return error(StatusCode::INTERNAL_SERVER_ERROR, code),
        };
        match self.snapshot(Some(revision)).await {
            Ok(state) => Json(json!({
                "telemetry": state["telemetry"], "news": state["news"], "local_only": state["local_only"]
            })).into_response(),
            Err(code) => error(StatusCode::CONFLICT, code),
        }
    }

    async fn privacy(State(this): State<Arc<Self>>, body: Result<Json<Choice>, axum::extract::rejection::JsonRejection>) -> Response {
        match body {
            Ok(Json(choice)) if choice.extra.is_empty() => this.apply(choice.telemetry, Some(choice.news), choice.local_only, choice.initial).await,
            _ => error(StatusCode::BAD_REQUEST, "hub_invalid_privacy"),
        }
    }

    async fn guard(State(this): State<Arc<Self>>, mut request: Request, next: Next) -> Response {
        let route = request.extensions().get::<MatchedPath>().unwrap().clone();
        let path = route.as_str();
        let revision = this.status.lock().unwrap().revision;
        if path == "/v1/hub/telemetry" {
            if request.method() != Method::POST {
                return StatusCode::METHOD_NOT_ALLOWED.into_response();
            }
            #[derive(Deserialize)]
            struct Legacy {
                enabled: bool,
            }
            return match Json::<Legacy>::from_request(request, &()).await {
                Ok(Json(Legacy { enabled: false })) => this.apply(false, None, None, false).await,
                Ok(_) => error(StatusCode::FORBIDDEN, "hub_privacy_required"),
                Err(_) => error(StatusCode::BAD_REQUEST, "hub_invalid_privacy"),
            };
        }
        if path == "/v1/hub/state" {
            if request.method() == Method::HEAD {
                *request.method_mut() = Method::GET;
            }
            let response = next.run(request).await;
            if !response.status().is_success() {
                return response;
            }
            return match this.decorate(response, revision).await {
                Ok(state) if state["items"].is_array() => Json(state).into_response(),
                Ok(_) => error(StatusCode::INTERNAL_SERVER_ERROR, "hub_invalid_state"),
                Err(code) => error(StatusCode::CONFLICT, code),
            };
        }
        let (permit, denied) = match path {
            "/v1/hub/refresh" | "/v1/hub/media/{key}" | "/v1/hub/notices/{id}/{event}" => {
                let permit = this.news.subscribe();
                if path != "/v1/hub/refresh" && this.status.lock().unwrap().validated_at.is_none() {
                    return error(StatusCode::FORBIDDEN, "hub_news_disabled");
                }
                (permit, "hub_news_disabled")
            }
            "/v1/hub/telemetry/preview" | "/v1/hub/telemetry/reset" | "/v1/hub/flush" => {
                let permit = this.reports.subscribe();
                if path == "/v1/hub/telemetry/preview" && !*permit.borrow() && matches!(*request.method(), Method::GET | Method::HEAD) {
                    return Json(json!({ "enabled": false, "report": null })).into_response();
                }
                (permit, "hub_telemetry_disabled")
            }
            _ => return next.run(request).await,
        };
        let Some(response) = this.granted(&permit, next.run(request)).await else {
            return error(StatusCode::FORBIDDEN, denied);
        };
        if response.status().is_success() {
            if path == "/v1/hub/refresh" {
                this.refreshed(&permit);
            }
            if matches!(path, "/v1/hub/refresh" | "/v1/hub/telemetry/reset") {
                return match this.decorate(response, revision).await {
                    Ok(status) => Json(status).into_response(),
                    Err(code) => error(StatusCode::CONFLICT, code),
                };
            }
            if path == "/v1/hub/notices/{id}/{event}" {
                this.recorded();
            }
        }
        response
    }
}

#[derive(Deserialize)]
struct Choice {
    #[serde(default)]
    initial: bool,
    telemetry: bool,
    news: bool,
    #[serde(default, deserialize_with = "explicit_bool")]
    local_only: Option<bool>,
    #[serde(flatten)]
    extra: std::collections::BTreeMap<String, serde::de::IgnoredAny>,
}

fn explicit_bool<'de, D: serde::Deserializer<'de>>(input: D) -> Result<Option<bool>, D::Error> {
    bool::deserialize(input).map(Some)
}

fn error(status: StatusCode, code: &'static str) -> Response {
    (status, Json(json!({ "error": code }))).into_response()
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::extract::OriginalUri;
    use axum::routing::get;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::SeqCst};

    #[derive(Default)]
    struct Fake {
        on: AtomicBool,
        calls: Mutex<Vec<String>>,
        started: Notify,
        release: Notify,
        published: AtomicUsize,
        reported: Notify,
        reports: AtomicUsize,
        exits: AtomicUsize,
    }

    impl Client for Arc<Fake> {
        fn routes(&self) -> Router {
            async fn state(OriginalUri(uri): OriginalUri) -> Json<Value> {
                Json(json!({
                    "telemetry": { "acknowledged": true, "enabled": true, "install": "old-id" },
                    "source": "feed", "fetchedAt": 1, "lastError": "old",
                    "items": [{ "image": "old.png" }], "query": uri.query(),
                }))
            }
            async fn call(State(fake): State<Arc<Fake>>, OriginalUri(uri): OriginalUri) -> Json<Value> {
                fake.calls.lock().unwrap().push(uri.path().to_string());
                Json(json!({"ok": true}))
            }
            Router::new()
                .route("/v1/hub/state", get(state))
                .route("/v1/hub/telemetry", post(call))
                .route("/v1/hub/telemetry/reset", post(call))
                .route("/v1/hub/telemetry/preview", get(call))
                .route("/v1/hub/flush", post(call))
                .route("/v1/hub/refresh", post(call))
                .route("/v1/hub/media/{key}", get(call))
                .route("/v1/hub/notices/{id}/{event}", post(call))
                .with_state(self.clone())
        }

        fn acknowledge(&self, enabled: bool) {
            self.on.store(enabled, SeqCst);
        }

        fn telemetry_on(&self) -> bool {
            self.on.load(SeqCst)
        }

        async fn refresh(&self) -> Result<(), String> {
            self.started.notify_one();
            self.release.notified().await;
            self.published.fetch_add(1, SeqCst);
            Ok(())
        }

        async fn send_reports(&self) {
            self.reports.fetch_add(1, SeqCst);
            self.reported.notify_one();
        }

        async fn flush(&self, wait: Duration) {
            assert_eq!(wait, Duration::from_secs(8));
            self.exits.fetch_add(1, SeqCst);
        }
    }

    type TestHub = Controller<Arc<Fake>>;

    fn profile(root: &Path) -> Arc<TestHub> {
        let fake = Arc::new(Fake::default());
        fake.acknowledge(true);
        TestHub::new(fake, root, false)
    }

    async fn request(api: &Router, path: &str, body: Option<Value>, status: StatusCode) -> Value {
        let mut req = Request::builder().uri(path);
        let body = match body {
            None => Body::empty(),
            Some(value) => {
                req = req.method(Method::POST).header(header::CONTENT_TYPE, "application/json");
                Body::from(value.to_string())
            }
        };
        let response = api.clone().oneshot(req.body(body).unwrap()).await.unwrap();
        assert_eq!(response.status(), status, "{path}");
        if path.starts_with("/v1/hub/") {
            assert_eq!(response.headers()[header::CACHE_CONTROL], "no-store");
        }
        serde_json::from_slice(&to_bytes(response.into_body(), usize::MAX).await.unwrap()).unwrap()
    }

    async fn state(api: &Router) -> Value {
        let data = request(api, "/v1/hub/state?lang=ru", None, StatusCode::OK).await;
        assert_eq!(data["query"], "lang=ru");
        assert!(data["items"].is_array());
        assert!(data.get("privacyError").is_some());
        data
    }

    fn check(data: &Value, telemetry: bool, news: bool, acknowledged: bool, disabled: bool) {
        assert_eq!(data["telemetry"]["enabled"], telemetry);
        assert_eq!(data["telemetry"]["acknowledged"], acknowledged);
        assert_eq!(data["telemetry"]["disabledByEnv"], disabled);
        let install = data["telemetry"].get("install").unwrap();
        assert!(if telemetry { install.is_string() } else { install.is_null() });
        assert_eq!(data["news"]["enabled"], news);
        if data.get("items").is_some() && !news {
            assert_eq!(data["items"], json!([]));
            for key in ["source", "fetchedAt", "lastError"] {
                assert_eq!(data.get(key), Some(&Value::Null), "{key}");
            }
        }
    }

    async fn choose(api: &Router, telemetry: bool, news: bool, status: StatusCode) -> Value {
        request(api, "/v1/hub/privacy", Some(json!({ "telemetry": telemetry, "news": news })), status).await
    }

    #[tokio::test]
    async fn each_pair_survives_two_restarts() {
        for (telemetry, news) in [(false, false), (true, false), (false, true), (true, true)] {
            let root = tempfile::tempdir().unwrap();
            let controller = profile(root.path());
            let api = controller.router();
            let initial = state(&api).await;
            assert!(initial["privacyError"].is_null());
            check(&initial, false, false, false, false);
            assert!(!controller.hub.telemetry_on());
            let post = choose(&api, telemetry, news, StatusCode::OK).await;
            check(&post, telemetry, news, true, false);
            let after = state(&api).await;
            assert!(after["privacyError"].is_null());
            check(&after, telemetry, news, true, false);
            drop(api);
            drop(controller);
            for _ in 0..2 {
                let restarted = profile(root.path());
                check(&state(&restarted.router()).await, telemetry, news, true, false);
                assert_eq!(restarted.exit_permit().is_some(), telemetry);
            }
        }
    }

    #[tokio::test]
    async fn defaults_never_replace_saved_choices_or_a_legacy_opt_out() {
        for previous in [None, Some(true), Some(false)] {
            let root = tempfile::tempdir().unwrap();
            if let Some(enabled) = previous {
                let legacy = studio_hub_client::state::State {
                    acknowledged: true, telemetry: Some(enabled), ..Default::default()
                };
                legacy.save(&root.path().join("studio-hub.json")).unwrap();
            }
            let controller = TestHub::open(Arc::new(Fake::default()), root.path());
            let api = controller.router();
            let initial = || Some(json!({"initial":true,"telemetry":true,"news":true,"local_only":false}));
            let first = request(&api, "/v1/hub/privacy", initial(), StatusCode::OK).await;
            assert_eq!(first["news"]["enabled"], true);
            assert_eq!(first["local_only"], false);
            assert_eq!(first["telemetry"]["enabled"], previous.unwrap_or(true) && !controller.disabled);
            choose(&api, false, false, StatusCode::OK).await;
            request(&api, "/v1/hub/privacy", initial(), StatusCode::OK).await;
            let restored = TestHub::open(Arc::new(Fake::default()), root.path());
            check(&state(&restored.router()).await, false, false, true, restored.disabled);
        }
    }

    #[tokio::test]
    async fn update_grants_are_independent_strict_and_revocable_across_restarts() {
        let root = tempfile::tempdir().unwrap();
        let file = root.path().join(FILE);
        let attempts = AtomicUsize::new(0);
        let send = |permit: Option<crate::UpdatePermit>| async {
            if let Some(permit) = permit {
                permit.run(async { attempts.fetch_add(1, SeqCst); }).await;
            }
        };
        send(profile(root.path()).update_permit()).await;
        let mut record = json!({"version":1,"telemetry":true,"news":true,"news_since":42});
        record["local_only"] = Value::Null;
        std::fs::write(&file, record.to_string()).unwrap();
        let broken = profile(root.path());
        assert_eq!(state(&broken.router()).await["privacyError"], READ_ERROR);
        send(broken.update_permit()).await;
        record.as_object_mut().unwrap().remove("local_only");
        std::fs::write(&file, record.to_string()).unwrap();
        let controller = profile(root.path());
        let api = controller.router();
        let before = state(&api).await;
        check(&before, true, true, true, false);
        assert_eq!(before["local_only"], false);
        send(controller.update_permit()).await;
        let body = |local| Some(json!({"telemetry":true,"news":true,"local_only":local}));
        for invalid in [Value::Null, json!(0), json!("false")] {
            request(&api, "/v1/hub/privacy", body(invalid), StatusCode::BAD_REQUEST).await;
        }
        request(&api, "/v1/hub/refresh", Some(json!({})), StatusCode::OK).await;
        let choose_local = |local| request(&api, "/v1/hub/privacy", body(json!(local)), StatusCode::OK);
        assert_eq!(choose_local(false).await["local_only"], false);
        let queued = controller.update_permit().unwrap();
        assert_eq!(choose_local(true).await["local_only"], true);
        assert_eq!(choose(&api, true, true, StatusCode::OK).await["local_only"], true);
        let after = state(&api).await;
        check(&after, true, true, true, false);
        assert_eq!(after["items"], json!([{"image":"old.png"}]));
        assert_eq!(load(&file).unwrap().unwrap().news_since, 42);
        let revoke = request(&api, "/v1/hub/telemetry", Some(json!({"enabled":false})), StatusCode::OK).await;
        assert_eq!(revoke["local_only"], true);
        send(profile(root.path()).update_permit()).await;
        choose_local(false).await;
        send(Some(queued)).await;
        assert_eq!(attempts.load(SeqCst), 1);
        let restarted = profile(root.path());
        assert_eq!(state(&restarted.router()).await["local_only"], false);
        send(restarted.update_permit()).await;
        assert_eq!(attempts.load(SeqCst), 2);
        std::fs::write(file, b"broken").unwrap();
        assert_eq!(restarted.save(true, Some(true), Some(true)), Err(WRITE_ERROR));
        assert_eq!(state(&restarted.router()).await["local_only"], true);
        send(restarted.update_permit()).await;
        assert_eq!(attempts.load(SeqCst), 2);
    }

    #[tokio::test]
    async fn strict_body_legacy_and_channel_boundaries() {
        let root = tempfile::tempdir().unwrap();
        let controller = profile(root.path());
        let api = controller.router();
        for invalid in [
            json!({"telemetry": true}), json!([true, true]), json!({"telemetry": true, "news": 1}),
            json!({"telemetry": true, "news": true, "extra": false}),
        ] {
            request(&api, "/v1/hub/privacy", Some(invalid), StatusCode::BAD_REQUEST).await;
        }
        request(&api, "/v1/hub/telemetry", Some(json!({"enabled":true,"acknowledge":true})), StatusCode::FORBIDDEN).await;
        assert!(!root.path().join(FILE).exists());
        let preview = request(&api, "/v1/hub/telemetry/preview", None, StatusCode::OK).await;
        assert_eq!(preview, json!({"enabled":false,"report":null}));
        for path in ["/v1/hub/telemetry/reset", "/v1/hub/flush", "/v1/hub/refresh", "/v1/hub/notices/a/shown"] {
            request(&api, path, Some(json!({})), StatusCode::FORBIDDEN).await;
        }
        request(&api, "/v1/hub/media/old.png", None, StatusCode::FORBIDDEN).await;
        assert!(controller.hub.calls.lock().unwrap().is_empty());
        choose(&api, true, false, StatusCode::OK).await;
        request(&api, "/v1/hub/flush", Some(json!({})), StatusCode::OK).await;
        request(&api, "/v1/hub/refresh", Some(json!({})), StatusCode::FORBIDDEN).await;
        choose(&api, true, true, StatusCode::OK).await;
        let revoked = request(&api, "/v1/hub/telemetry", Some(json!({"enabled":false})), StatusCode::OK).await;
        check(&revoked, false, true, true, false);
        request(&api, "/v1/hub/refresh", Some(json!({})), StatusCode::OK).await;
        request(&api, "/v1/hub/media/old.png", None, StatusCode::OK).await;
        request(&api, "/v1/hub/notices/a/shown", Some(json!({})), StatusCode::OK).await;
        assert_eq!(state(&api).await["items"][0]["image"], "old.png");
        choose(&api, false, false, StatusCode::OK).await;
        check(&state(&api).await, false, false, true, false);
        choose(&api, false, true, StatusCode::OK).await;
        assert_eq!(state(&api).await["items"], json!([]));
        request(&api, "/v1/hub/media/old.png", None, StatusCode::FORBIDDEN).await;
        assert_eq!(controller.hub.calls.lock().unwrap().len(), 4);
    }

    #[tokio::test]
    async fn environment_only_vetoes_statistics() {
        for value in ["1", " True ", "YES", "on"] {
            assert!(disabled_by_env(value, "1"));
        }
        for value in ["0", " False ", "NO", "off"] {
            assert!(disabled_by_env("off", value));
        }
        assert!(!disabled_by_env("0", "yes"));
        let root = tempfile::tempdir().unwrap();
        profile(root.path()).save(true, Some(true), None).unwrap();
        let controller = TestHub::new(Arc::default(), root.path(), true);
        let api = controller.router();
        check(&state(&api).await, false, true, true, true);
        check(&choose(&api, true, true, StatusCode::OK).await, false, true, true, true);
        assert!(controller.exit_permit().is_none());
        assert!(!controller.hub.telemetry_on());
    }

    #[tokio::test]
    async fn corrupt_consent_is_not_overwritten_and_manual_reporting_is_independent() {
        let root = tempfile::tempdir().unwrap();
        let file = root.path().join(FILE);
        std::fs::write(&file, b"broken").unwrap();
        let controller = profile(root.path());
        let api = controller.router().route("/hub/report-problem", post(|| async { Json(json!({"filed":true})) }));
        let data = state(&api).await;
        check(&data, false, false, false, false);
        assert_eq!(data["privacyError"], READ_ERROR);
        choose(&api, true, true, StatusCode::INTERNAL_SERVER_ERROR).await;
        assert_eq!(std::fs::read(file).unwrap(), b"broken");
        assert_eq!(request(&api, "/hub/report-problem", Some(json!({})), StatusCode::OK).await["filed"], true);
    }

    #[tokio::test]
    async fn failed_write_closes_both_channels_and_can_be_retried() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join("profile");
        let controller = profile(&dir);
        let api = controller.router();
        let failure = choose(&api, true, true, StatusCode::INTERNAL_SERVER_ERROR).await;
        assert_eq!(failure, json!({"error":WRITE_ERROR}));
        assert!(controller.exit_permit().is_none());
        std::fs::create_dir(&dir).unwrap();
        choose(&api, true, true, StatusCode::OK).await;
        let old = std::fs::read(dir.join(FILE)).unwrap();
        let moved = root.path().join("unavailable");
        std::fs::rename(&dir, &moved).unwrap();
        choose(&api, false, false, StatusCode::INTERNAL_SERVER_ERROR).await;
        assert!(!controller.hub.telemetry_on());
        assert!(controller.exit_permit().is_none());
        let data = state(&api).await;
        check(&data, false, false, false, false);
        assert_eq!(data["privacyError"], WRITE_ERROR);
        std::fs::rename(moved, &dir).unwrap();
        assert_eq!(std::fs::read(dir.join(FILE)).unwrap(), old);
        choose(&api, false, false, StatusCode::OK).await;
        assert!(state(&api).await["privacyError"].is_null());
        check(&state(&profile(&dir).router()).await, false, false, true, false);
    }

    #[tokio::test]
    async fn background_channels_run_independently_and_old_grants_cannot_publish() {
        let root = tempfile::tempdir().unwrap();
        let controller = profile(root.path());
        let fake = &controller.hub;
        let feed = tokio::spawn(controller.clone().feed_loop());
        let reports = tokio::spawn(controller.clone().report_loop(Duration::ZERO, Duration::ZERO));
        async fn wait(signal: &Notify) -> Result<(), tokio::time::error::Elapsed> {
            tokio::time::timeout(Duration::from_secs(2), signal.notified()).await
        }
        controller.recorded();
        tokio::time::sleep(Duration::from_millis(10)).await;
        assert_eq!(fake.reports.load(SeqCst), 0);
        assert!(controller.exit_permit().is_none());
        controller.save(false, Some(true), None).unwrap();
        wait(&fake.started).await.unwrap();
        assert_eq!(fake.reports.load(SeqCst), 0);
        controller.save(true, Some(true), None).unwrap();
        wait(&fake.reported).await.unwrap();
        controller.recorded();
        wait(&fake.reported).await.unwrap();
        assert_eq!(fake.reports.load(SeqCst), 2);
        let old_exit = controller.exit_permit().unwrap();
        controller.save(false, Some(false), None).unwrap();
        controller.save(true, Some(true), None).unwrap();
        controller.flush_on_exit(old_exit).await;
        assert_eq!(fake.exits.load(SeqCst), 0);
        controller.flush_on_exit(controller.exit_permit().unwrap()).await;
        assert_eq!(fake.exits.load(SeqCst), 1);
        wait(&fake.started).await.unwrap();
        controller.save(true, Some(false), None).unwrap();
        fake.release.notify_waiters();
        tokio::task::yield_now().await;
        assert_eq!(fake.published.load(SeqCst), 0);
        controller.save(true, Some(true), None).unwrap();
        wait(&fake.started).await.unwrap();
        fake.release.notify_one();
        tokio::task::yield_now().await;
        assert_eq!(fake.published.load(SeqCst), 1);
        feed.abort();
        reports.abort();
    }
}
