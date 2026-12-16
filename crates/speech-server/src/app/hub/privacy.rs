use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use axum::body::to_bytes;
use axum::extract::{Request, State};
use axum::http::StatusCode;
use axum::middleware::{from_fn_with_state, Next};
use axum::response::{IntoResponse, Response};
use axum::{routing::post, Json, Router};
use serde_json::{json, Value};
use studio_hub_client::Hub;
use tokio::sync::{watch, Notify};

use crate::platform::fs::write_atomic;

static NEWS: OnceLock<Arc<News>> = OnceLock::new();
static REPORT_SOON: Notify = Notify::const_new();

struct News {
    path: PathBuf,
    enabled: watch::Sender<bool>,
}

impl News {
    fn open(root: &Path, hub: &Hub) -> Result<Arc<Self>, String> {
        let path = root.join("studio-hub-news.json");
        let enabled = match std::fs::read(&path) {
            Ok(bytes) => serde_json::from_slice::<bool>(&bytes)
                .map_err(|e| format!("{}: {e}", path.display()))?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                // Older versions acknowledged telemetry automatically. That flag cannot prove consent.
                hub.acknowledge(false);
                let state = root.join("studio-hub.json");
                let bytes = std::fs::read(&state).map_err(|e| format!("{}: {e}", state.display()))?;
                let saved: Value = serde_json::from_slice(&bytes).map_err(|e| format!("{}: {e}", state.display()))?;
                if saved["telemetry"] != false || saved["acknowledged"] != true {
                    return Err(format!("{}: telemetry opt-out was not persisted", state.display()));
                }
                write_atomic(&path, b"false")?;
                false
            }
            Err(e) => return Err(format!("{}: {e}", path.display())),
        };
        Ok(Arc::new(Self {
            path,
            enabled: watch::channel(enabled).0,
        }))
    }

    fn set(&self, enabled: bool) -> Result<(), String> {
        let mut result = Ok(());
        // Serialize persistence and publication so a failed write never changes network access.
        self.enabled.send_if_modified(|current| {
            if *current == enabled {
                return false;
            }
            result = write_atomic(&self.path, if enabled { b"true" } else { b"false" });
            if result.is_err() {
                return false;
            }
            *current = enabled;
            true
        });
        result
    }
}

pub(super) fn start(hub: &Hub, root: &Path) -> Result<(), String> {
    let news = News::open(root, hub)?;
    let permission = news.enabled.subscribe();
    NEWS.set(news)
        .map_err(|_| "Hub already started".to_string())?;
    // Hub::spawn also polls the feed unconditionally, even with telemetry off.
    tokio::spawn(poll_news(hub.clone(), permission));
    let reports = hub.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_secs(60)).await;
        loop {
            reports.send_reports().await;
            tokio::select! {
                _ = tokio::time::sleep(Duration::from_secs(6 * 3600)) => {}
                _ = REPORT_SOON.notified() => tokio::time::sleep(Duration::from_secs(120)).await,
            }
        }
    });
    Ok(())
}

pub(super) fn report_soon(hub: &Hub) {
    if hub.telemetry_on() {
        REPORT_SOON.notify_one();
    }
}

async fn poll_news(hub: Hub, mut permission: watch::Receiver<bool>) {
    loop {
        if permission.wait_for(|enabled| *enabled).await.is_err() {
            return;
        }
        tokio::select! {
            biased;
            _ = permission.changed() => continue,
            _ = async {
                let delay = match hub.refresh().await {
                    Ok(()) => 3600,
                    Err(error) => {
                        eprintln!("[WARN] Studio Hub news refresh failed: {error}");
                        600
                    }
                };
                tokio::time::sleep(Duration::from_secs(delay)).await;
            } => {}
        }
    }
}

#[derive(serde::Deserialize)]
struct Choice {
    enabled: bool,
}

async fn choose(State(news): State<Arc<News>>, Json(choice): Json<Choice>) -> Response {
    match news.set(choice.enabled) {
        Ok(()) => Json(json!({"externalNews": choice.enabled})).into_response(),
        Err(error) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({"error": error})),
        )
            .into_response(),
    }
}

async fn guard(State(news): State<Arc<News>>, req: Request, next: Next) -> Response {
    let path = req.uri().path();
    if path == "/v1/hub/refresh" || path.starts_with("/v1/hub/media/") {
        let mut permission = news.enabled.subscribe();
        if *permission.borrow_and_update() {
            tokio::select! {
                biased;
                _ = permission.changed() => {}
                response = next.run(req) => return response,
            }
        }
        return (
            StatusCode::FORBIDDEN,
            Json(json!({"error":"external_news_disabled"})),
        )
            .into_response();
    }
    let state = matches!(
        path,
        "/v1/hub/state" | "/v1/hub/telemetry" | "/v1/hub/telemetry/reset"
    );
    let response = next.run(req).await;
    if !state || !response.status().is_success() {
        return response;
    }
    let body = match to_bytes(response.into_body(), usize::MAX).await {
        Ok(body) => body,
        Err(e) => return (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()).into_response(),
    };
    let mut value = match serde_json::from_slice::<Value>(&body) {
        Ok(value) => value,
        Err(e) => return (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()).into_response(),
    };
    let enabled = *news.enabled.borrow();
    value["externalNews"] = json!(enabled);
    if !enabled {
        if value.get("items").is_some() {
            value["items"] = json!([]);
        }
        for key in ["source", "fetchedAt", "lastError"] {
            value[key] = Value::Null;
        }
    }
    Json(value).into_response()
}

fn routes<S: Clone + Send + Sync + 'static>(hub: &Hub, news: Arc<News>) -> Router<S> {
    hub.router()
        .route_layer(from_fn_with_state(news.clone(), guard))
        .route("/v1/hub/external-news", post(choose).with_state(news))
}

pub(super) fn router<S: Clone + Send + Sync + 'static>(hub: &Hub) -> Router<S> {
    routes(
        hub,
        NEWS.get()
            .expect("Hub initialized with news permission")
            .clone(),
    )
}

#[cfg(test)]
mod tests;
