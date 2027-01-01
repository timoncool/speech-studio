mod acting_settings;
pub(crate) mod audio_tools;
mod chat;
mod chat_api;
mod cloud;
mod cloud_api;
mod cloud_tts;
mod context;
mod credential_migration;
pub mod diagnostics;
mod endpoints;
mod events;
mod google_speech;
mod guard;
pub(crate) use guard::local_origin;
pub(crate) mod hub;
mod journal;
mod listening;
mod listening_to_speech;
mod listening_voices;
mod llm_provider;
mod localize;
mod openai_api;
mod revisions;
mod secrets_api;
pub mod service;
mod spa;
mod speaker_profiles;
mod spending;
mod studio_settings;
mod text_api;
mod timings;
mod tools;

/// Only after a successful private save, never from an agent's status polls.
pub(crate) fn record_transfer(voice: serde_json::Value) {
    tools::record_transfer(voice);
}
mod url_api;
mod url_import;
mod voice_rename;

mod asr;
pub(crate) use asr::tinyasr_options;
pub(crate) mod component_sessions;
mod downloads;
mod duplex_api;
pub use duplex_api::NativeDuplex;
mod engine_setup;
#[cfg(test)]
mod project_primitives_tests;
#[cfg(test)]
mod project_storage_tests;

mod bootstrap;
mod capabilities_api;
mod catalogue;
mod files;
mod jobs_api;
mod record_api;
mod router;
mod runtime;
mod setup_api;
mod state;
mod ui_api;
pub use bootstrap::{serve, serve_blocking, start_embedded};
pub(crate) use files::{file_revealer, open_folder, reveal_in_explorer, serve_file_range, SourceNote};
#[cfg(test)]
pub(crate) use files::REVEAL_SPAWN;
pub(crate) use jobs_api::enqueue_error;
pub fn build_router(state: AppState) -> axum::Router {
    let roots = std::sync::Arc::new((state.repo_root.clone(), state.models_root.clone()));
    if TOOL_ROOTS.set(roots.clone()).is_ok() {
        if let Ok(runtime) = tokio::runtime::Handle::try_current() {
            TOOL_RUNTIME.set(runtime).expect("first tool router");
        }
    }
    crate::engines::tts_host::register_profile(&roots);
    let api = router::build_router(state).layer(axum::middleware::from_fn(
        move |request: axum::extract::Request, next: axum::middleware::Next| {
            let roots = roots.clone();
            async move {
                // A same-origin child could invoke the editor's IPC through parent.
                if request.method() == axum::http::Method::GET && request.uri().path() == "/" && request.uri().query().is_none() {
                    let mut response = next.run(request).await;
                    response.headers_mut().append(
                        axum::http::header::CONTENT_SECURITY_POLICY,
                        axum::http::HeaderValue::from_static("frame-src 'none'; object-src 'none'; frame-ancestors 'none'"),
                    );
                    return response;
                }
                if request.method() != axum::http::Method::POST {
                    return next.run(request).await;
                }
                let design = (request.uri().path() == "/voices/design").then_some(roots);
                submission_scope(design, next.run(request)).await
            }
        },
    ));
    if service::bound_port().is_some() && PERFORMANCE_API.set(api.clone()).is_err() {
        tracing::error!("performance editor already connected");
    }
    api
}

// Only serve() records a bound listener. Attaching to another process never installs a router.
static PERFORMANCE_API: std::sync::OnceLock<axum::Router> = std::sync::OnceLock::new();

async fn performance_reply(request: axum::extract::Request) -> Result<(axum::http::HeaderMap, serde_json::Value), String> {
    use axum::http::StatusCode;
    use tower::ServiceExt;

    let api = PERFORMANCE_API.get().ok_or("acting_unavailable")?;
    let response = api.clone().oneshot(request).await.expect("infallible router");
    let (parts, body) = response.into_parts();
    if parts.status == StatusCode::NO_CONTENT {
        return Ok((parts.headers, serde_json::Value::Null));
    }
    let bytes = axum::body::to_bytes(body, 16 * 1024 * 1024).await.map_err(|_| "acting_response")?;
    if parts.status == StatusCode::NOT_FOUND && bytes.is_empty() {
        return Err("acting_unavailable".into());
    }
    let value: serde_json::Value = serde_json::from_slice(&bytes).map_err(|_| "acting_response")?;
    if !parts.status.is_success() {
        return Err(value["error"].as_str().ok_or("acting_response")?.to_owned());
    }
    if !value.is_object() {
        return Err("acting_response".into());
    }
    Ok((parts.headers, value))
}

impl AppState {
    /// Call only after the native shell verifies the main author webview.
    pub async fn dispatch_author_stress(
        pid: &str, bid: &str, revision: u64, operation: &str, body: serde_json::Value,
    ) -> Result<serde_json::Value, String> {
        use base64::{engine::general_purpose::STANDARD, Engine};
        use tower::ServiceExt;

        let port = service::bound_port().ok_or("acting_unavailable")?;
        let request = Self::author_stress_audition_request(port, pid, bid, revision, operation, body)?;
        let api = PERFORMANCE_API.get().ok_or("acting_unavailable")?;
        let response = api.clone().oneshot(request).await.expect("infallible router");
        let (parts, body) = response.into_parts();
        let bytes = axum::body::to_bytes(body, 16 * 1024 * 1024).await.map_err(|_| "acting_response")?;
        if parts.status.is_success() && operation == "audio" {
            if bytes.is_empty() || !parts.headers.get("content-type").is_some_and(|v| v == "audio/flac") {
                return Err("acting_response".into());
            }
            return Ok(serde_json::json!({"audio": STANDARD.encode(bytes)}));
        }
        let value: serde_json::Value = serde_json::from_slice(&bytes).map_err(|_| "acting_response")?;
        if !parts.status.is_success() {
            return Err(value["error"].as_str().or_else(|| value["reason"].as_str())
                .ok_or("acting_response")?.to_owned());
        }
        if !value.is_object() {
            return Err("acting_response".into());
        }
        Ok(value)
    }

    /// Native IPC must verify the main author webview before calling this.
    pub async fn author_ipa(
        pid: &str, bid: &str, revision: u64, action: Option<serde_json::Value>,
    ) -> Result<serde_json::Value, String> {
        let port = service::bound_port().ok_or("acting_unavailable")?;
        let request = Self::author_ipa_request(port, pid, bid, revision, action)?;
        let (_, value) = performance_reply(request).await?;
        if !value["rev"].is_u64() {
            return Err("acting_response".into());
        }
        Ok(value)
    }

    /// Native main editor only. Keep the second result in the shell, never in the webview.
    pub async fn author_open_performance(
        pid: &str, editor: &str, revision: Option<u64>,
    ) -> Result<(serde_json::Value, String), String> {
        Self::author_discover_performance(pid, editor, revision, None).await
    }

    /// Rediscover after candidate publication without revoking the private audition ticket.
    pub async fn author_discover_performance(
        pid: &str, editor: &str, revision: Option<u64>, existing: Option<&str>,
    ) -> Result<(serde_json::Value, String), String> {
        let port = service::bound_port().ok_or("acting_unavailable")?;
        let mut request = Self::author_performance_request(port, pid, editor, existing, revision, false)?;
        // Only the native editor has installed the verified microphone and
        // line IPC. Browser, agent and older discovery calls stay read-only.
        request.extensions_mut().insert(crate::speech::acting_api::line::LineEnabled);
        let request = Self::with_line_private_audition(request, true);
        let (headers, value) = performance_reply(request).await?;
        let nonce = headers.get("x-acting-nonce").and_then(|h| h.to_str().ok()).ok_or("acting_response")?;
        Ok((value, nonce.to_owned()))
    }

    pub async fn author_close_performance(pid: &str, editor: &str, nonce: &str) -> Result<(), String> {
        let port = service::bound_port().ok_or("acting_unavailable")?;
        let request = Self::author_performance_request(port, pid, editor, Some(nonce), None, true)?;
        let (_, reply) = performance_reply(request).await?;
        if !reply.is_null() {
            return Err("acting_response".into());
        }
        Ok(())
    }

    pub async fn author_unlink_performance(
        pid: &str, editor: &str, nonce: &str, bid: &str, action: serde_json::Value,
    ) -> Result<serde_json::Value, String> {
        use axum::http::{header, HeaderValue, Method};
        use percent_encoding::{utf8_percent_encode, NON_ALPHANUMERIC};

        let port = service::bound_port().ok_or("acting_unavailable")?;
        let revision = action["expected_revision"].as_u64().ok_or("bad_request")?;
        let mut request = Self::author_performance_request(port, pid, editor, Some(nonce), Some(revision), false)?;
        if bid.trim().is_empty() || matches!(bid, "." | "..") || bid.contains(['/', '\\', ':']) || bid.chars().any(char::is_control) {
            return Err("bad_request".into());
        }
        let block = utf8_percent_encode(bid, NON_ALPHANUMERIC);
        *request.uri_mut() = format!("/projects/{pid}/blocks/{block}/performance/unlink").parse().map_err(|_| "bad_request")?;
        *request.method_mut() = Method::POST;
        request.headers_mut().insert(header::CONTENT_TYPE, HeaderValue::from_static("application/json"));
        *request.body_mut() = axum::body::Body::from(action.to_string());
        let (_, value) = performance_reply(request).await?;
        if value["unlinked"] != true || value["block_id"] != bid || value["take"] != action["take"] {
            return Err("acting_response".into());
        }
        Ok(value)
    }
}

#[cfg(test)]
#[tokio::test]
async fn audit384_author_ipa() {
    use serde_json::json;
    use tower::ServiceExt;

    if !crate::mcp::isolated_test("app::audit384_author_ipa") {
        return;
    }
    let root = tempfile::tempdir().unwrap();
    let state = AppState::new(root.path());
    let mut book = crate::speech::from_text("Book", "word word", "Reader");
    book.chapters[0].blocks[0].id = "line:1".into();
    crate::speech::save(&state.workspace, "book", &book).unwrap();
    let path = crate::speech::project_path(&state.workspace, "book");
    service::record_port(8797);
    let api = build_router(state);
    let public = axum::http::Request::get("/projects/book/blocks/line%3A1/ipa-annotations")
        .header("host", "127.0.0.1:8797")
        .header("x-speech-window", "main")
        .header("x-project-rev", "1")
        .body(axum::body::Body::empty()).unwrap();
    assert_eq!(api.oneshot(public).await.unwrap().status(), axum::http::StatusCode::FORBIDDEN);

    let author = |revision, action| AppState::author_ipa("book", "line:1", revision, action);
    let view = author(1, None).await.unwrap();
    assert_eq!(view["rev"], 1);
    assert_eq!(view["block_id"], "line:1");
    assert_eq!(view["entries"], json!([]));
    let operation = json!({"create":{
        "source":{"block_id":"line:1","digest":view["digest"],"from":5,"to":9,"expected":"word"},
        "ipa":"wɜːd"
    }});
    let before = std::fs::read(&path).unwrap();
    let preview = author(1, Some(json!({"preview":operation}))).await.unwrap();
    assert_eq!(preview, json!({"preview":true,"rev":1}));
    assert_eq!(std::fs::read(&path).unwrap(), before);

    let saved = author(1, Some(json!({"change":operation}))).await.unwrap();
    assert_eq!(saved["rev"], 2);
    assert!(saved["id"].as_str().is_some_and(|id| !id.is_empty()));
    let after = std::fs::read(&path).unwrap();
    let remove = json!({"change":{"remove":{"id":saved["id"]}}});
    assert_eq!(author(1, Some(remove)).await.unwrap_err(), PROJECT_CHANGED);
    assert_eq!(std::fs::read(path).unwrap(), after);
    let current = author(2, None).await.unwrap();
    assert_eq!(current["entries"][0]["id"], saved["id"]);
    assert_eq!(current["entries"][0]["ipa"], "wɜːd");
}

#[cfg(test)]
#[tokio::test]
async fn acting_settings_performance_uses_the_author_router_and_revokes_on_close() {
    use tower::ServiceExt;

    if !crate::mcp::isolated_test("app::acting_settings_performance_uses_the_author_router_and_revokes_on_close") {
        return;
    }
    let root = tempfile::tempdir().unwrap();
    let workspace = root.path().join("workspace");
    std::fs::create_dir(&workspace).unwrap();
    std::fs::write(workspace.join("acting.json"), br#"{"m1":true,"m2":false}"#).unwrap();
    let state = AppState::new(root.path());
    crate::speech::save(&workspace, "book", &crate::speech::from_text("Book", "Text.", "A")).unwrap();
    service::record_port(8797);
    let api = build_router(state);
    let editor = axum::http::Request::get("/")
        .header("host", "127.0.0.1:8797")
        .body(axum::body::Body::empty()).unwrap();
    let response = api.oneshot(editor).await.unwrap();
    assert!(response.headers().get_all("content-security-policy").iter().any(|value| {
        value == "frame-src 'none'; object-src 'none'; frame-ancestors 'none'"
    }));
    let (snapshot, nonce) = AppState::author_open_performance("book", "one", Some(1)).await.unwrap();
    assert_eq!(snapshot["pid"], "book");
    assert!(!snapshot.to_string().contains(&nonce));
    assert_eq!(snapshot["capture"], true);
    assert_eq!(snapshot["lineEnabled"], true);
    assert_eq!(snapshot["linePrivateAuditionEnabled"], true);
    assert_eq!(snapshot["batchEnabled"], true);
    let personal = || serde_json::json!({"audio":false,"personal":{"op":"preview",
        "request_id":uuid::Uuid::new_v4().to_string(), "expected_revision":1,
        "groups":{"notes":true,"samples":false,"transcripts":false}}});
    let review = AppState::author_personal("book", "one", &nonce, 1, personal()).await.unwrap();
    assert!(review["preview_id"].is_string());
    assert_eq!(review["revision"], 1);
    assert!(!review.to_string().contains(&nonce));
    assert_eq!(AppState::author_personal("book", "one", &nonce, 2, personal()).await.unwrap_err(), "400");
    assert_eq!(AppState::author_personal("book", "one", &nonce, 1,
        serde_json::json!({"audio":false})).await.unwrap_err(), "400");
    assert_eq!(AppState::author_personal("book", "other", &nonce, 1, personal()).await.unwrap_err(), "403");
    for op in ["../start", "delete", "start?"] {
        assert_eq!(AppState::author_capture("book", "one", &nonce, 1, op, serde_json::json!({})).await.unwrap_err(),
            "invalid_operation");
    }
    let block = snapshot["blocks"][0]["id"].as_str().unwrap();
    let capture = |op, body| AppState::author_capture("book", "one", &nonce, 1, op, body);
    let id = || uuid::Uuid::new_v4().to_string();
    let started = capture("start", serde_json::json!({
        "request_id":id(), "block_id":block, "purpose":"style", "sample_lang":"en", "storage":"session"
    })).await.unwrap();
    let ticket = started["ticket"].as_str().unwrap();
    let stopped = capture("stop", serde_json::json!({"request_id":id(),"ticket":ticket})).await.unwrap();
    assert!(stopped["frames"].as_u64().unwrap() > 0);
    let cancelled = capture("cancel", serde_json::json!({"request_id":id(),"ticket":ticket})).await.unwrap();
    assert_eq!(cancelled["cancelled"], true);
    let action = || serde_json::json!({
        "request_id":uuid::Uuid::new_v4().to_string(), "expected_revision":1, "confirmed":true,
        "take":1, "plan_id":"plan-1", "recipe_hash":"a".repeat(64)
    });
    let unlink = || AppState::author_unlink_performance("book", "one", &nonce, "b17", action());
    assert_eq!(AppState::author_close_performance("book", "other", &nonce).await.unwrap_err(), "acting_window_only");
    assert_eq!(unlink().await.unwrap_err(), "not_found");
    AppState::author_close_performance("book", "one", &nonce).await.unwrap();
    assert_eq!(unlink().await.unwrap_err(), "acting_window_only");
    assert_eq!(AppState::author_personal("book", "one", &nonce, 1, personal()).await.unwrap_err(), "410");
}

pub use runtime::{apply_gpu_choice, augment_path_for_tools, init_proxy_route, prepare_service, set_ort_dylib_env};
pub(crate) use runtime::{models_root, ort_session, point_ort};
pub use state::AppState;

pub(crate) use downloads::Downloads;
pub use hub::flush_on_exit as flush_hub_on_exit;
pub(crate) use url_import::Fetches;

mod http;
pub(crate) use http::{joined, refuse};

pub(crate) use context::RequestContext;
pub(crate) use context::{carry, current_actor};

type SubmissionRoots = std::sync::Arc<(std::path::PathBuf, std::path::PathBuf)>;
// tools::install retains the first in-process API router for the lifetime of the service.
static TOOL_ROOTS: std::sync::OnceLock<SubmissionRoots> = std::sync::OnceLock::new();
static TOOL_RUNTIME: std::sync::OnceLock<tokio::runtime::Handle> = std::sync::OnceLock::new();

pub(crate) fn duplex_tools(models: &std::path::Path) -> Option<(tokio::runtime::Handle, std::path::PathBuf)> {
    let roots = TOOL_ROOTS.get()?;
    if roots.1 != models { return None; }
    Some((TOOL_RUNTIME.get()?.clone(), roots.0.clone()))
}

pub(crate) async fn duplex_guide(root: std::path::PathBuf, topic: &str) -> Result<String, &'static str> {
    use axum::response::IntoResponse;
    use crate::mcp::profiles;

    let response = profiles::get(axum::Extension(profiles::Root(root))).await.into_response();
    if !response.status().is_success() { return Err("profile_unavailable"); }
    let bytes = axum::body::to_bytes(response.into_body(), 1024 * 1024).await.map_err(|_| "profile_unavailable")?;
    let snapshot: serde_json::Value = serde_json::from_slice(&bytes).map_err(|_| "profile_unavailable")?;
    // MCP's implicit full profile is not a user selection.
    let selected = snapshot["default"].as_str().ok_or("profile_unavailable")?;
    if snapshot["revision"].as_str().is_none_or(|revision| revision == "missing")
        || !snapshot["profiles"].as_array().is_some_and(|entries| entries.iter().any(|entry| {
            entry["id"] == selected && entry["tools"].as_array().is_some_and(|names| names.iter().any(|n| n == "studio_guide"))
        })) {
        return Err("tool_denied");
    }
    let catalog = tools::chat_tools();
    let guide = catalog.iter().find(|tool| tool["function"]["name"] == "studio_guide").ok_or("tool_denied")?;
    if !guide["function"]["parameters"]["properties"]["topic"]["enum"].as_array()
        .is_some_and(|topics| topics.iter().any(|value| value == topic)) {
        return Err("invalid_arguments");
    }
    let answer = tools::chat_call("studio_guide", &serde_json::json!({ "topic": topic })).await.map_err(|_| "tool_failed")?;
    if answer.image.is_some() { return Err("unsupported_result"); }
    Ok(answer.text)
}
type SubmittedPlans = Result<Vec<SynthesisPlan>, String>;

tokio::task_local! {
    static DESIGN_ROOTS: Option<SubmissionRoots>;
    static DESIGN_PLANS: std::cell::RefCell<Option<SubmittedPlans>>;
}

pub(crate) async fn submission_scope<T>(design: Option<SubmissionRoots>, work: impl std::future::Future<Output = T>) -> T {
    DESIGN_ROOTS.scope(design, work).await
}

pub(crate) fn take_design_submission() -> Option<SubmittedPlans> {
    DESIGN_PLANS.try_with(|slot| slot.take()).ok().flatten()
}

fn design_target(roots: &SubmissionRoots) -> SubmittedPlans {
    let quant = crate::engines::models::qwen_quant(&roots.1);
    SynthesisPlan::targets(&roots.0, &roots.1, &[format!("qwen-design:{quant}")])
}

pub(crate) fn carry_job<A, R>(work: impl FnOnce(A) -> R + Send + 'static) -> impl FnOnce(A) -> R + Send + 'static {
    // Capture only when the handler actually submits a job, after request validation.
    // Each closure owns its snapshot, even for identical concurrent requests.
    let plans = match DESIGN_ROOTS.try_with(Clone::clone).ok().flatten() {
        Some(roots) => Some(design_target(&roots)),
        None if current_actor() == "agent" => TOOL_ROOTS.get().map(design_target),
        None => None,
    };
    let job = context::carry_job(work);
    move |argument| DESIGN_PLANS.sync_scope(std::cell::RefCell::new(plans), || job(argument))
}

pub(crate) use events::publish;
#[cfg(test)]
pub(crate) use events::subscribe as subscribe_project_events;

#[cfg(test)]
pub(crate) use revisions::revision;
pub(crate) use revisions::{save_with_revision, PROJECT_CHANGED};

pub(crate) fn project_revision_at(dir: &std::path::Path) -> Result<u64, String> {
    revisions::revision_at(dir)
}

pub(crate) fn with_exact_project_revision<T>(expected: u64, work: impl FnOnce() -> Result<T, String>) -> Result<T, String> {
    context::RequestContext::with_exact_revision(expected, work)
}

pub(crate) use localize::Localize;

pub(crate) use timings::{arrived, note, recent_timings, since_arrival};

#[cfg(test)]
pub(crate) use engine_setup::{remove_components, setup_status};
pub(crate) use engine_setup::{check_requirements, Readiness, SynthesisPlan};
pub(crate) use engine_setup::{ensure_components, ensure_job_components, ensure_llm_components};

pub(crate) use listening::{paths as listening_paths, watch_dependencies};

pub(crate) use listening_to_speech::convert as convert_listening_to_speech;

pub(crate) use listening_voices::extract as extract_listening_voices;
pub(crate) use voice_rename::rename_voice;

pub(crate) mod recognition {
    pub(crate) use super::asr::{parse_reference_asr, reference_asr_options, reference_language, transcribe_reference};
    #[cfg(test)]
    pub(crate) use super::asr::choice;
    pub(crate) use super::asr::{automatic_file_choice, tinyasr_requested, run, choice_of, ensure, missing_parts, second_opinion, spoken_language, transcribe, transcribe_many, Heard};
    pub(crate) use super::asr::{CheckModel, BATCH_FILES, BATCH_SECONDS};
}

pub(crate) mod profiles {
    pub(crate) use super::speaker_profiles::{matches, remember, Paths};
}

pub(crate) mod remote {
    pub(crate) use super::cloud::{speak, transcribe, Run};
}

pub(crate) mod costs {
    pub(crate) use super::spending::{check_limit, record, Spent};
}

pub(crate) mod google {
    pub(crate) use super::google_speech::{phrase, prefetch, report, setup, Want};
}

pub(crate) mod llm {
    pub(crate) use super::llm_provider::{open, LlmMode, LlmOpen, LlmProvider};
}

pub(crate) mod voice_synthesis {
    pub(crate) use super::cloud_tts::{model_and_voice, synth};
}

pub(crate) mod agent {
    pub(crate) use super::tools::{
        annotations, app_version, by_agent, cut, guides, name_agent, resource, run_for_agent, seen, tools, Answer, LANGUAGES_URI, LIMIT,
        SKILL, SKILL_URI,
    };
    #[cfg(test)]
    pub(crate) use super::tools::{chat_call, chat_tools};
}
