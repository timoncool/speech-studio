//! Studio Hub in Speech Studio: independent opt-ins for anonymous statistics and external news.

mod privacy;
#[cfg(test)]
mod notice_tests;

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};

use axum::body::{to_bytes, Body};
use axum::extract::{Json, Request};
use axum::http::{header, Method, StatusCode};
use axum::middleware::{from_fn, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use serde_json::{json, Value};
use studio_hub_client::problems::{ProblemKind, ProblemReport, ReportError};

use crate::jobs::{JobCompletion, JobKind, JobStatus};

type StudioHub = privacy::Controller<studio_hub_client::Hub>;
static HUB: OnceLock<Option<Arc<StudioHub>>> = OnceLock::new();
static BUSY: AtomicBool = AtomicBool::new(false);

fn controller() -> Option<&'static Arc<StudioHub>> {
    HUB.get().and_then(Option::as_ref)
}

fn client() -> Option<&'static studio_hub_client::Hub> {
    controller().map(|controller| &controller.hub)
}

/// The models folder, whose active.json says what a job ran on.
static MODELS: OnceLock<PathBuf> = OnceLock::new();
/// The projects folder, whose project says which engines voiced it.
static WORKSPACE: OnceLock<PathBuf> = OnceLock::new();

/// Starts the hub once, inside the tokio runtime of the server; a state file that cannot be read leaves the studio
/// without it, said once.
pub fn start(repo_root: &Path, workspace: &Path) {
    let _ = MODELS.set(crate::app::models_root(repo_root));
    let _ = WORKSPACE.set(workspace.to_path_buf());
    HUB.get_or_init(|| {
        let gpu = crate::engines::hw::gpu_report();
        let name = gpu.name.clone().unwrap_or_default().to_ascii_lowercase();
        let vendor = if gpu.nvidia {
            "nvidia"
        } else if name.contains("amd") || name.contains("radeon") {
            "amd"
        } else if name.contains("intel") {
            "intel"
        } else if name.is_empty() {
            "none"
        } else {
            "other"
        };
        let http = match dub_llm::net::async_builder().build() {
            Ok(http) => http,
            Err(e) => {
                eprintln!("[ERROR] Studio Hub is off for this run, its HTTP client was not built: {e}");
                return None;
            }
        };
        let os_label = format!(
            "{} {}",
            sysinfo::System::name().unwrap_or_else(|_| std::env::consts::OS.to_string()),
            sysinfo::System::os_version().unwrap_or_default()
        )
        .to_ascii_lowercase();
        let config = studio_hub_client::HubConfig {
            app: "speech".into(),
            version: crate::app::service::app_version().to_string(),
            data_dir: repo_root.to_path_buf(),
            http,
            os_label,
            gpu: studio_hub_client::Gpu {
                vendor: vendor.into(),
                vram_gb: studio_hub_client::Gpu::vram_bucket(crate::engines::hw::snapshot().total_vram),
                backend: if gpu.cuda13_ok { "cuda" } else { "cpu" }.into(),
                compute: gpu.compute.clone(),
                active: Some(if gpu.cuda13_ok { "cuda" } else { "cpu" }.to_string()),
            },
            ui_lang: "en".into(),
            urls: Vec::new(),
        };
        match studio_hub_client::Hub::new(config) {
            Ok(hub) => {
                let controller = StudioHub::open(hub, repo_root);
                if let Some(root) = MODELS.get() {
                    if let Some(backend) = chosen_backend(root) {
                        controller.hub.computes_on(backend);
                    }
                }
                controller.start();
                let activity = controller.clone();
                crate::jobs::observe_activity(move |running| {
                    activity.hub.task_running(running);
                    publish_activity(running, crate::app::publish);
                });
                Some(controller)
            }
            Err(e) => {
                eprintln!("[ERROR] Studio Hub is off for this run, its state file cannot be read: {e}");
                None
            }
        }
    });
}

/// The day's statistics, sent as the studio closes instead of at its next start; at most a few seconds.
pub fn flush_on_exit() {
    let Some(hub) = controller() else { return };
    let Some(permit) = hub.exit_permit() else { return };
    match tokio::runtime::Builder::new_current_thread().enable_all().build() {
        Ok(runtime) => runtime.block_on(hub.flush_on_exit(permit)),
        Err(e) => eprintln!("[ERROR] the statistics were not sent at exit, no runtime: {e}"),
    }
}

/// Counts every call of the program's own API by its route template, an agent's calls included; unchanged when the
/// hub did not start.
pub fn track(router: axum::Router) -> axum::Router {
    match client() {
        Some(hub) => hub.track(router),
        None => router,
    }
}

/// The hub's routes for the window (`/v1/hub/*`) and the studio's own `POST /hub/report-problem`; none when the hub
/// did not start.
pub fn router<S: Clone + Send + Sync + 'static>() -> axum::Router<S> {
    controller().map(|hub| {
        hub.router().layer(from_fn(with_activity)).route("/hub/report-problem", post(report_problem))
    }).unwrap_or_default()
}

fn publish_activity(running: bool, publish: impl FnOnce(Value) -> bool) {
    BUSY.store(running, Ordering::SeqCst);
    publish(json!({ "changed": "jobs", "busy": running }));
}

async fn with_activity(request: Request, next: Next) -> Response {
    let state = request.method() == Method::GET && request.uri().path() == "/v1/hub/state";
    let response = next.run(request).await;
    if !state || !response.status().is_success() {
        return response;
    }
    let (mut parts, body) = response.into_parts();
    parts.headers.remove(header::CONTENT_LENGTH);
    let data = to_bytes(body, usize::MAX).await
        .map_err(|error| error.to_string())
        .and_then(|bytes| serde_json::from_slice::<serde_json::Map<String, Value>>(&bytes).map_err(|error| error.to_string()));
    let body = match data {
        Ok(mut state) => {
            state.insert("busy".into(), json!(BUSY.load(Ordering::SeqCst)));
            Value::Object(state)
        }
        Err(error) => {
            tracing::error!("Hub state: {error}");
            parts.status = StatusCode::INTERNAL_SERVER_ERROR;
            json!({ "error": "hub_invalid_state" })
        }
    };
    Response::from_parts(parts, Body::from(body.to_string()))
}

/// The other programs of timoncool's on this computer and their data folders, to take models from.
pub fn neighbors() -> Vec<(String, std::path::PathBuf)> {
    client().map(|hub| hub.neighbors().into_iter().map(|n| (n.app, n.data_dir)).collect()).unwrap_or_default()
}

/// A model download finished: the step between installing the studio and the first voicing.
pub fn setup_ready() {
    if let Some(controller) = controller() {
        controller.hub.setup_ready();
        controller.recorded();
    }
}

/// A model download failed: its error code (network, disk_space, hash_mismatch...), the components and the host it
/// failed on. The detail itself is in the window's language and would split one cause into rows per language.
pub fn setup_failed(code: &str, ids: &[String], detail: &str) {
    if let Some(controller) = controller() {
        controller.hub.setup_failed(&setup_failure(code, ids, detail));
        controller.recorded();
    }
}

/// Work that had the engine to itself (the job queue runs one job at a time): the seconds of sound it made and the
/// seconds the engine took, for the speed of each class of card.
pub(crate) fn worked(kind: &str, media_secs: f64, work: std::time::Duration) {
    let set = (kind == "synth").then(synth_set).flatten();
    worked_on(kind, set.as_deref().unwrap_or(""), media_secs, work);
}

/// The voicing model the studio's settings put together, without the `tts:` stage prefix the hub's set name forbids
/// (`:` is not in a set name); None when the models folder is unknown.
fn synth_set() -> Option<String> {
    let root = MODELS.get()?.as_path();
    let picked = models_in_use(root, &["tts"]);
    let name = picked.first()?.strip_prefix("tts:")?;
    (!name.is_empty() && name.chars().all(|c| c.is_ascii_alphanumeric() || "._+-".contains(c))).then(|| name.to_string())
}

/// The same work counted for the model set it ran on (`set`: a ready-made set's name, empty for one put together by
/// hand): the totals as [`worked`], and the seconds of this set beside them, so the hub compares sets on one card.
pub(crate) fn worked_on(kind: &str, set: &str, media_secs: f64, work: std::time::Duration) {
    let Some(controller) = controller() else { return };
    let named = (!set.is_empty()).then(|| set);
    controller.hub.worked_on(kind, named, media_secs, work);
    controller.recorded();
}

/// The backend the engine said it computes on, as its own log names it ("CUDA0", "Vulkan0", "CPU"): kept for the day
/// as the backend alone, so the hub tells a card that computes from one whose backend did not load.
pub(crate) fn computes_on(backend: &str) {
    if let Some(hub) = client() {
        hub.computes_on(backend);
    }
}

/// The voicing backend the settings choose now, counted for the day when the studio is up and the choice changed.
pub fn note_backend() {
    let Some(root) = MODELS.get() else { return };
    if let Some(backend) = chosen_backend(root) {
        computes_on(backend);
    }
}

/// The backend the studio's voicing engines run on now, as the settings' `tts_backend` choice names it: the card's CUDA
/// build, Vulkan, or the processor. None when the choice names a build the computer cannot run.
fn chosen_backend(root: &Path) -> Option<&'static str> {
    let build = crate::engines::acpp::build_for(crate::engines::models::server_choice(root, "tts_backend")).ok()?;
    Some(crate::engines::acpp::backend_key(build.backend()))
}

/// POST /hub/report-problem files a problem report through the hub, no GitHub account of the person needed: the hub
/// makes an issue in the program's repository and answers its number and link. The body is
/// `{"kind":"bug"|"idea"|"question","what","steps?","expected?","models?","log?"}`; the log tail is scrubbed of paths,
/// addresses and ids by the client before it leaves. A refusal comes back as an HTTP error with its reason.
pub async fn report_problem(Json(body): Json<Value>) -> Response {
    let Some(hub) = client() else { return StatusCode::SERVICE_UNAVAILABLE.into_response() };
    let text = |key: &str| body.get(key).and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()).map(str::to_string);
    let kind = match body.get("kind").and_then(Value::as_str) {
        Some("idea") => ProblemKind::Idea,
        Some("question") => ProblemKind::Question,
        _ => ProblemKind::Bug,
    };
    let report = ProblemReport {
        kind,
        what: text("what").unwrap_or_default(),
        steps: text("steps"),
        expected: text("expected"),
        models: text("models"),
        log: text("log"),
    };
    match hub.report_problem(report).await {
        Ok(filed) => Json(filed).into_response(),
        Err(e) => {
            let (status, code, retry_after_s) = match &e {
                ReportError::Field(_) => (StatusCode::BAD_REQUEST, "report_refused", None),
                ReportError::Rate { retry_after_s } => (StatusCode::TOO_MANY_REQUESTS, "report_rate_limited", Some(*retry_after_s)),
                ReportError::NotConfigured => (StatusCode::SERVICE_UNAVAILABLE, "hub_not_configured", None),
                ReportError::Busy => (StatusCode::SERVICE_UNAVAILABLE, "hub_busy", None),
                ReportError::Unreachable(_) => (StatusCode::BAD_GATEWAY, "hub_unreachable", None),
            };
            let mut payload = json!({ "error": code, "detail": e.to_string() });
            if let Some(seconds) = retry_after_s {
                payload["retry_after_s"] = json!(seconds);
            }
            (status, Json(payload)).into_response()
        }
    }
}

fn setup_failure(code: &str, ids: &[String], detail: &str) -> String {
    let host = detail.split("://").nth(1).map(|rest| rest.split(['/', ':', ' ', ')']).next().unwrap_or("")).unwrap_or("");
    [code, &ids.join(","), host].iter().filter(|s| !s.is_empty()).copied().collect::<Vec<_>>().join(" ")
}

/// A finished job, counted as `<kind>_done`, `<kind>_failed` or `<kind>_cancelled` (frame previews are not counted);
/// a failure keeps its reason, which the hub client scrubs, and finished work names the models it ran on.
pub(crate) fn job_ended(completion: &JobCompletion) {
    if let Some(controller) = controller() {
        record_job(Some(&controller.hub), completion);
        if completion.kind != JobKind::Frame {
            controller.recorded();
        }
    }
}

fn completion_counter(kind: JobKind, status: JobStatus) -> Option<String> {
    if kind == JobKind::Frame {
        return None;
    }
    let outcome = match status {
        JobStatus::Done => "done",
        JobStatus::Cancelled => "cancelled",
        _ => "failed",
    };
    Some(format!("{}_{outcome}", kind.as_str()))
}

fn record_job(hub: Option<&studio_hub_client::Hub>, completion: &JobCompletion) {
    let Some(hub) = hub else { return };
    let (kind, status) = (completion.kind, completion.status);
    let Some(counter) = completion_counter(kind, status) else { return };
    let (error, pid) = (completion.error.as_deref(), completion.pid.as_deref());
    hub.count(&counter, 1);
    match status {
        JobStatus::Done => {
            let stages: &[&str] = match kind {
                JobKind::Analyze => &["asr", "llm", "vision", "sep"],
                JobKind::Retranslate => &["llm"],
                JobKind::DubAudio => &["tts"],
                JobKind::Render => &["tts", "sep"],
                JobKind::VoiceTranscript => &["asr"],
                JobKind::VoiceClean => &["sep"],
                JobKind::VoiceDesign => &["tts"],
                JobKind::Synth => &["tts"],
                _ => &[],
            };
            match (kind, pid.and_then(voiced_by)) {
                (JobKind::Synth, Some(engines)) => hub.used_models(None, &engines, 1),
                _ => match MODELS.get() {
                    Some(root) if !stages.is_empty() => hub.used_models(None, &models_in_use(root, stages), 1),
                    _ => {}
                },
            }
        }
        JobStatus::Cancelled => {}
        _ => hub.failed(kind.as_str(), &crate::i18n::in_english(error.unwrap_or(""))),
    }
}

/// The engines a project's blocks are voiced by, each as `tts:<engine>`: a project, a character and a block each pick
/// their own, so the studio's own choice of Higgs says nothing of them.
fn voiced_by(pid: &str) -> Option<Vec<String>> {
    let project = crate::speech::load(WORKSPACE.get()?, pid).ok()?;
    let engines: std::collections::BTreeSet<String> = project.blocks().map(|b| format!("tts:{}", project.engine_of(b))).collect();
    (!engines.is_empty()).then(|| engines.into_iter().collect())
}

/// What these stages run on now, each as `stage:model`: Dub has no named sets, its choice per stage is the set.
fn models_in_use(mroot: &Path, stages: &[&str]) -> Vec<String> {
    use crate::engines::models;
    use crate::engines::models::LlmBackend;
    let sel = models::load_selection(mroot);
    let slot = |key: &str| sel.get(key).and_then(serde_json::Value::as_str).map(str::trim).filter(|value| !value.is_empty()).unwrap_or("default").to_string();
    stages
        .iter()
        .map(|&stage| match stage {
            "tts" => match models::tts_provider(mroot) {
                "local" => format!("tts:higgs-{}", slot("tts")),
                provider => format!("tts:{provider}:{}", models::tts_model(mroot)),
            },
            "asr" if models::openrouter_asr_on(mroot) => format!("asr:openrouter:{}", slot("or_asr")),
            "asr" if slot("asr_engine") == "whisper" => "asr:crisperwhisper-turbo".to_string(),
            "asr" if slot("asr_engine") == "nemotron" => "asr:nemotron-3.5-int8".to_string(),
            "asr" if slot("asr_engine") == "gigaam" => format!("asr:gigaam-{}", if slot("asr") == "multilingual" { "multilingual-v2" } else { "v4" }),
            "asr" if slot("asr_engine").starts_with("gguf-") => format!("asr:{}", slot("asr_engine")),
            "asr" => format!("asr:parakeet-{}", slot("asr")),
            "sep" => format!("sep:roformer-{}", slot("sep")),
            stage => match models::llm_backend(mroot, stage) {
                LlmBackend::Local => format!("{stage}:gemma-{}", slot("mt")),
                LlmBackend::Server => format!("{stage}:server"),
                LlmBackend::OpenRouter => format!("{stage}:openrouter:{}", models::openrouter_model(mroot, stage)),
                LlmBackend::Agent => format!("{stage}:agent"),
            },
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_download_failure_names_its_components_and_host() {
        let ids = vec!["asr-gguf-nemotron".to_string(), "transcribe-engine".to_string()];
        let detail = "https://huggingface.co/handy-computer/x/resolve/abc/m.gguf: io: connection reset";
        assert_eq!(setup_failure("network", &ids, detail), "network asr-gguf-nemotron,transcribe-engine huggingface.co");
        assert_eq!(setup_failure("disk_space", &[], "нет места на диске"), "disk_space");
    }

    #[test]
    fn completion_counters_keep_outcomes_and_exclude_frames() {
        for status in [JobStatus::Done, JobStatus::Error, JobStatus::Cancelled] {
            assert_eq!(completion_counter(JobKind::Frame, status), None);
        }
        assert_eq!(completion_counter(JobKind::Synth, JobStatus::Done).as_deref(), Some("synth_done"));
        assert_eq!(completion_counter(JobKind::Export, JobStatus::Error).as_deref(), Some("export_failed"));
        assert_eq!(completion_counter(JobKind::VoiceClean, JobStatus::Cancelled).as_deref(), Some("voice_clean_cancelled"));
    }

    #[tokio::test]
    async fn missing_hub_completion_observer_keeps_job_results() {
        let queue = crate::jobs::JobQueue::with_completion_observer(|completion| record_job(None, completion));
        for expected in [Ok(serde_json::json!({"done":true})), Err("job error".to_string())] {
            let answer = expected.clone();
            let (_, result) = queue
                .enqueue_awaitable(crate::jobs::JobMeta::new(JobKind::Write, None), Box::new(move |_| answer))
                .await.unwrap();
            let actual = tokio::time::timeout(std::time::Duration::from_secs(5), result).await.unwrap().unwrap();
            assert_eq!(actual, expected);
        }
    }

    #[test]
    fn a_job_names_only_the_stages_it_ran() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("active.json"), r#"{"tts_provider":"local","tts":"q8_0","llm_provider":"local","mt":"e4b","sep":"fv6"}"#).unwrap();
        let retranslate = models_in_use(dir.path(), &["llm"]);
        assert_eq!(retranslate, ["llm:gemma-e4b"]);
        let render = models_in_use(dir.path(), &["tts", "sep"]);
        assert_eq!(render, ["tts:higgs-q8_0", "sep:roformer-fv6"]);
    }
}
