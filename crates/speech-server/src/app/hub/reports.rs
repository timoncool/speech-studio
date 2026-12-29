use std::collections::HashMap;
use std::future::Future;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use axum::body::to_bytes;
use axum::extract::{Request, State};
use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::{Json, Router};
use serde::Deserialize;
use serde_json::{json, Value};
use studio_hub_client::problems::{Filed, ProblemKind, ProblemReport, ReportError};
use tokio::sync::watch;

use super::privacy;
use crate::app::{diagnostics, guard, tools};

pub(super) trait Client: privacy::Client {
    fn problem_body(&self, report: &ProblemReport) -> Result<Value, ReportError>;
    fn report_problem(&self, report: ProblemReport) -> impl Future<Output = Result<Filed, ReportError>> + Send;
    fn log_excerpt(&self) -> Option<String>;
    fn now(&self) -> Instant {
        Instant::now()
    }
}

impl Client for studio_hub_client::Hub {
    fn problem_body(&self, report: &ProblemReport) -> Result<Value, ReportError> {
        self.problem_body(report)
    }

    async fn report_problem(&self, report: ProblemReport) -> Result<Filed, ReportError> {
        self.report_problem(report).await
    }

    fn log_excerpt(&self) -> Option<String> {
        diagnostics::report_log()
    }
}

fn present_text<'de, D: serde::Deserializer<'de>>(input: D) -> Result<Option<String>, D::Error> {
    String::deserialize(input).map(Some)
}

#[derive(Deserialize)]
#[serde(tag = "action", rename_all = "lowercase", deny_unknown_fields)]
enum Action {
    Preview {
        kind: String,
        what: String,
        #[serde(default, deserialize_with = "present_text")]
        steps: Option<String>,
        #[serde(default, deserialize_with = "present_text")]
        expected: Option<String>,
        #[serde(default, rename = "includeLog")]
        include_log: bool,
    },
    Confirm { token: String },
}

struct Snapshot {
    token: String,
    expires: Instant,
    report: ProblemReport,
    body: Value,
    permit: Option<watch::Receiver<bool>>,
}

struct Reports<H> {
    controller: Option<Arc<privacy::Controller<H>>>,
    windows: Mutex<HashMap<String, Snapshot>>,
}

pub(super) fn mount<S: Clone + Send + Sync + 'static, H: Client>(
    routes: Router<S>,
    controller: Option<Arc<privacy::Controller<H>>>,
) -> Router<S> {
    let state = Arc::new(Reports { controller, windows: Mutex::new(HashMap::new()) });
    let report = axum::routing::post(handle::<H>).with_state(state)
        .layer(axum::middleware::map_response(|mut response: Response| async move {
            response.headers_mut().insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
            response
        }));
    routes.route("/hub/report-problem", report)
}

fn window(headers: &HeaderMap) -> Option<String> {
    if tools::by_agent(headers) || !guard::local_origin(headers)
        || headers.get_all(header::ORIGIN).iter().count() != 1
        || headers.get_all("x-speech-window").iter().count() != 1
    {
        return None;
    }
    static ORIGIN: OnceLock<regex::Regex> = OnceLock::new();
    let pattern = ORIGIN.get_or_init(|| regex::Regex::new(
        r"^(?:https?|tauri)://(?:localhost|127\.0\.0\.1|\[::1\]|tauri\.localhost)(?::([0-9]{1,5}))?$"
    ).expect("window origin"));
    let origin = pattern.captures(headers.get(header::ORIGIN)?.to_str().ok()?)?;
    if let Some(port) = origin.get(1) {
        port.as_str().parse::<u16>().ok()?;
    }
    let mark = headers.get("x-speech-window")?.to_str().ok()?;
    (!mark.is_empty() && mark.len() <= 64 && mark.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-'))
        .then(|| mark.to_owned())
}

fn error(status: StatusCode, code: &str) -> Response {
    (status, Json(json!({ "error": code }))).into_response()
}

fn refused(reason: ReportError) -> Response {
    match reason {
        ReportError::Field(_) => error(StatusCode::BAD_REQUEST, "report_refused"),
        ReportError::Rate { retry_after_s } => (
            StatusCode::TOO_MANY_REQUESTS,
            Json(json!({ "error": "report_rate_limited", "retry_after_s": retry_after_s })),
        ).into_response(),
        ReportError::NotConfigured => error(StatusCode::SERVICE_UNAVAILABLE, "hub_not_configured"),
        ReportError::Busy => error(StatusCode::SERVICE_UNAVAILABLE, "hub_busy"),
        ReportError::Unreachable(_) => error(StatusCode::BAD_GATEWAY, "hub_unreachable"),
    }
}

fn preview(body: &Value, token: &str) -> Value {
    let mut public = json!({ "gpu": {} });
    let mut technical = json!({
        "schema": body["schema"], "app": body["app"], "ui_lang": body["ui_lang"],
        "install": body.get("install").is_some(), "machine": body.get("machine").is_some(),
        "gpu": {},
    });
    for field in ["kind", "what", "steps", "expected", "version", "os", "log"] {
        if let Some(value) = body.get(field) {
            public[field] = value.clone();
        }
    }
    for (key, value) in body["gpu"].as_object().expect("Hub GPU object") {
        if matches!(key.as_str(), "vendor" | "vram_gb" | "backend" | "compute") {
            public["gpu"][key] = value.clone();
        } else {
            technical["gpu"][key] = value.clone();
        }
    }
    json!({ "token": token, "public": public, "technical": technical })
}

async fn handle<H: Client>(State(state): State<Arc<Reports<H>>>, request: Request) -> Response {
    let Some(window) = window(request.headers()) else {
        return error(StatusCode::FORBIDDEN, "report_forbidden");
    };
    let Some(controller) = &state.controller else {
        return refused(ReportError::NotConfigured);
    };
    let invalid = || error(StatusCode::BAD_REQUEST, "report_refused");
    let content_type = request.headers().get(header::CONTENT_TYPE).and_then(|value| value.to_str().ok());
    if !content_type.is_some_and(|value| value.split(';').next().is_some_and(|mime| mime.trim().eq_ignore_ascii_case("application/json"))) {
        return invalid();
    }
    let Ok(bytes) = to_bytes(request.into_body(), 128 * 1024).await else {
        return invalid();
    };
    let Ok(action) = serde_json::from_slice::<Action>(&bytes) else {
        return invalid();
    };
    let hub = &controller.hub;
    let stale = || error(StatusCode::CONFLICT, "report_stale");
    match action {
        Action::Preview { kind, what, steps, expected, include_log } => {
            let kind = match kind.as_str() {
                "bug" => ProblemKind::Bug,
                "idea" => ProblemKind::Idea,
                "question" if steps.is_none() && expected.is_none() => ProblemKind::Question,
                _ => return invalid(),
            };
            let report = ProblemReport {
                kind, what, steps, expected, models: None,
                log: include_log.then(|| hub.log_excerpt()).flatten(),
            };
            let permit = controller.exit_permit();
            let body = match hub.problem_body(&report) {
                Ok(body) => body,
                Err(reason) => return refused(reason),
            };
            if permit.is_none() && (body.get("install").is_some() || body.get("machine").is_some()) {
                return stale();
            }
            let token = uuid::Uuid::new_v4().to_string();
            let result = preview(&body, &token);
            let mut windows = state.windows.lock().unwrap();
            let now = hub.now();
            windows.retain(|_, snapshot| snapshot.expires > now);
            if windows.len() >= 32 && !windows.contains_key(&window) {
                return refused(ReportError::Busy);
            }
            windows.insert(window, Snapshot { token, expires: now + Duration::from_secs(300), report, body, permit });
            Json(result).into_response()
        }
        Action::Confirm { token } => {
            let Some(snapshot) = state.windows.lock().unwrap().remove(&window) else {
                return stale();
            };
            if snapshot.token != token || snapshot.expires <= hub.now() {
                return stale();
            }
            // A new grant can carry the same IDs as the one the user revoked.
            if hub.problem_body(&snapshot.report).as_ref() != Ok(&snapshot.body)
                || snapshot.permit.is_some_and(|permit| !matches!(permit.has_changed(), Ok(false)) || !*permit.borrow())
            {
                return stale();
            }
            match hub.report_problem(snapshot.report).await {
                Ok(filed) => Json(filed).into_response(),
                Err(reason) => refused(reason),
            }
        }
    }
}
