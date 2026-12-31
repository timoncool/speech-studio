//! Studio Hub in Speech Studio: independent controls for anonymous statistics and external news.

pub(crate) mod device;
#[cfg(test)]
mod device_tests;
mod privacy;
mod reports;
#[cfg(test)]
mod notice_tests;
#[cfg(test)]
mod report_tests;

use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};

use axum::body::{to_bytes, Body};
use axum::extract::{Json, Request};
use axum::http::{header, Method, StatusCode};
use axum::middleware::{from_fn, Next};
use axum::response::Response;
#[cfg(test)]
use axum::routing::post;
use serde_json::{json, Value};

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

pub(super) fn language_changed() {
    if let Some(hub) = client() {
        hub.set_ui_lang(&crate::i18n::language().to_string());
    }
}

/// Starts the hub once, inside the tokio runtime of the server; a state file that cannot be read leaves the studio
/// without it, said once.
pub fn start(repo_root: &Path, _workspace: &Path) {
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
                active: None,
            },
            ui_lang: crate::i18n::language().to_string(),
            urls: Vec::new(),
        };
        match studio_hub_client::Hub::new(config) {
            Ok(hub) => {
                let controller = StudioHub::open(hub, repo_root);
                controller.start();
                crate::UPDATE_ACCESS.set(|| self::controller()?.update_permit()).expect("single Hub");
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

pub fn router<S: Clone + Send + Sync + 'static>() -> axum::Router<S> {
    window_router(controller().cloned())
}

fn window_router<S: Clone + Send + Sync + 'static, H: reports::Client>(
    controller: Option<Arc<privacy::Controller<H>>>,
) -> axum::Router<S> {
    let routes = controller.as_ref().map(|hub| hub.router().layer(from_fn(with_activity))).unwrap_or_default();
    reports::mount(routes, controller)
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

/// Settings changes are not evidence that the engine did work.
pub fn note_backend() {}

fn setup_failure(code: &str, ids: &[String], detail: &str) -> String {
    let url = detail.split_whitespace()
        .map(|word| word.trim_matches(['(', ')', '"', '\'', ',']))
        .find(|word| word.starts_with("https://") || word.starts_with("http://"))
        .and_then(|word| reqwest::Url::parse(word).ok());
    let host = url.as_ref().and_then(reqwest::Url::host_str).unwrap_or("");
    [code, &ids.join(","), host].iter().filter(|s| !s.is_empty()).copied().collect::<Vec<_>>().join(" ")
}

/// A finished job, counted as `<kind>_done`, `<kind>_failed` or `<kind>_cancelled` (frame previews are not counted);
/// a failure keeps its reason, which the hub client scrubs, and finished work names the models it ran on.
pub(crate) fn job_ended(completion: &JobCompletion) {
    if let Some(controller) = controller() {
        if device::deliver(completion, |receipt| record_job(Some(&controller.hub), completion, &receipt)).is_some() {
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

fn record_job(hub: Option<&studio_hub_client::Hub>, completion: &JobCompletion, work: &device::Work) {
    let Some(hub) = hub else { return };
    let (kind, status) = (completion.kind, completion.status);
    let Some(counter) = completion_counter(kind, status) else { return };
    let error = completion.error.as_deref();
    hub.count(&counter, 1);
    match status {
        JobStatus::Done => {
            if let Some(models) = completion.actual_models() {
                if !models.is_empty() {
                    hub.used_models(None, &models, 1);
                }
            } else if matches!(kind, JobKind::Synth | JobKind::Analyze) {
                work.report(hub, kind);
            }
        }
        JobStatus::Cancelled => {}
        _ => hub.failed(kind.as_str(), &crate::i18n::in_english(error.unwrap_or(""))),
    }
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
        let queue = crate::jobs::JobQueue::with_completion_observer(|completion| record_job(None, completion, &Default::default()));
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
        let completion = JobCompletion {
            job_id: "job".into(), kind: JobKind::Render, status: JobStatus::Done,
            error: None, pid: Some("book".into()),
        };
        assert_eq!(completion.actual_models(), None);
        assert!(device::take(&completion).is_none());
    }
}

#[cfg(test)]
mod loopback_tests {
    use super::*;
    use std::net::SocketAddr;
    use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};
    use std::time::Duration;
    use tokio::net::{TcpListener, TcpSocket};
    use tower::ServiceExt;

    const CASE: &str = "SPEECH_HUB_LOOPBACK_CASE";
    const TEST: &str = "app::hub::loopback_tests::consent_and_delivery";

    #[tokio::test]
    async fn consent_and_delivery() {
        if let Some(case) = std::env::var_os(CASE) {
            let case = case.to_str().unwrap();
            assert!(matches!(case, "ordinary" | "dnt" | "off" | "voice" | "downloads"));
            let root = std::env::current_dir().unwrap();
            assert_eq!(std::env::var_os("TIMONCOOL_SHARED_DIR").as_deref(), Some(root.as_os_str()));
            assert!(std::env::var_os("STUDIO_HUB_URL").is_none());
            if case == "downloads" {
                let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
                let controller = open(&root, listener.local_addr().unwrap());
                assert!(HUB.set(Some(controller.clone())).is_ok());
                let requests = observe(listener, async |_| {
                    crate::app::downloads::model_tests::exercise(&root);
                    check_days(&root, None);
                    choose(&controller, true, false).await;
                    crate::app::downloads::model_tests::exercise(&root);
                }).await;
                assert_eq!(requests, 0);
                let raw = std::fs::read_to_string(root.join("studio-hub.json")).unwrap();
                assert!(!raw.contains("PrivatePath"));
                let state: Value = serde_json::from_str(&raw).unwrap();
                let days = state["days"].as_object().unwrap();
                let total = |key: &str| days.values().filter_map(|day| day["counts"][key].as_u64()).sum::<u64>();
                std::fs::write(root.join("result"), format!("downloads {} {}", total("setup_ready"), total("setup_failed"))).unwrap();
                return;
            }
            if case == "voice" {
                let sets = check_voice_accounting(&root).await;
                std::fs::write(root.join("result"), format!("voice {sets}")).unwrap();
                return;
            }
            let (before, total) = run_case(&root.join("speech"), case != "ordinary").await;
            std::fs::write(root.join("result"), format!("{case} {before} {total}")).unwrap();
            return;
        }

        run_isolated([("ordinary", "0 1"), ("dnt", "0 0"), ("off", "0 0")]).await;
    }

    #[tokio::test]
    async fn only_model_transfers_reach_setup_counters() {
        run_isolated([("downloads", "1 1")]).await;
    }

    #[tokio::test]
    async fn actual_voice_record_job_counts_only_confirmed_models() {
        run_isolated([("voice", "1")]).await;
    }

    async fn run_isolated<const N: usize>(cases: [(&str, &str); N]) {
        for (case, expected) in cases {
            let root = tempfile::tempdir().unwrap();
            let mut child = tokio::process::Command::new(std::env::current_exe().unwrap());
            child.args(["--exact", TEST, "--format", "pretty", "--color", "never"])
                .current_dir(root.path())
                .env(CASE, case)
                .env("TIMONCOOL_SHARED_DIR", root.path())
                .env_remove("STUDIO_HUB_URL")
                .env_remove("DO_NOT_TRACK")
                .env_remove("STUDIO_TELEMETRY")
                .kill_on_drop(true);
            if case == "dnt" {
                child.env("DO_NOT_TRACK", "1");
            } else if case == "off" {
                child.env("STUDIO_TELEMETRY", "0");
            }
            let output = tokio::time::timeout(Duration::from_secs(30), child.output()).await.unwrap().unwrap();
            let stdout = String::from_utf8_lossy(&output.stdout);
            assert!(output.status.success(), "{case}: {}", output.status);
            assert!(stdout.lines().any(|line| line == format!("test {TEST} ... ok")), "{case}");
            assert!(stdout.contains("test result: ok. 1 passed; 0 failed; 0 ignored;"), "{case}");
            let result = std::fs::read_to_string(root.path().join("result")).unwrap();
            assert_eq!(result, format!("{case} {expected}"));
        }
    }

    async fn check_voice_accounting(root: &Path) -> usize {
        let controller = open(root, "127.0.0.1:1".parse().unwrap());
        choose(&controller, true, false).await;
        let active = root.join("active.json");
        std::fs::write(&active, r#"{"asr_engine":"nemotron"}"#).unwrap();
        let queue = crate::jobs::JobQueue::with_completion_observer(move |completion| {
            record_job(Some(&controller.hub), completion, &Default::default());
        });
        for answer in [
            Ok(json!({"asr":{"id":"nemotron"}, "transcript":"PrivateText"})),
            Ok(json!({"asr":{"id":"PrivatePath"}})),
            Ok(json!({"asr":{"id":""}})),
            Ok(json!({"transcript":"legacy"})),
            Err("recognition failed".to_string()),
        ] {
            let active = active.clone();
            let meta = crate::jobs::JobMeta::new(JobKind::VoiceTranscript, None);
            let expected = answer.clone();
            let (_, result) = queue.enqueue_awaitable(meta, Box::new(move |_| {
                std::fs::write(active, r#"{"asr_engine":"whisper"}"#).unwrap();
                answer
            })).await.unwrap();
            assert_eq!(result.await.unwrap(), expected);
        }
        let raw = std::fs::read_to_string(root.join("studio-hub.json")).unwrap();
        assert!(!raw.contains("PrivateText") && !raw.contains("PrivatePath"));
        let state: Value = serde_json::from_str(&raw).unwrap();
        let days = state["days"].as_object().unwrap();
        let total = |counter: &str| {
            days.values()
                .filter_map(|day| day["counts"].as_object().unwrap().get(counter))
                .map(|count| count.as_u64().unwrap())
                .sum::<u64>()
        };
        assert_eq!(total("voice_transcript_done"), 4);
        assert_eq!(total("voice_transcript_failed"), 1);
        let sets: Vec<_> = days.values().flat_map(|day| day["model_sets"].as_array().unwrap()).collect();
        assert_eq!(sets.len(), 1);
        assert_eq!(sets[0]["components"], json!(["asr:nemotron-3.5-int8"]));
        assert_eq!(sets[0]["count"], 1);
        sets.len()
    }

    fn open(root: &Path, address: SocketAddr) -> Arc<StudioHub> {
        assert!(address.ip().is_loopback() && address.port() != 0);
        let http = reqwest::Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(Duration::from_secs(3))
            .build().unwrap();
        let hub = studio_hub_client::Hub::new(studio_hub_client::HubConfig {
            app: "speech".into(),
            version: "1.2.3".into(),
            data_dir: root.to_owned(),
            http,
            os_label: "test os".into(),
            gpu: studio_hub_client::Gpu {
                vendor: "none".into(), vram_gb: "?".into(), backend: "cpu".into(),
                compute: None, active: None,
            },
            ui_lang: "en".into(),
            urls: vec![format!("http://{address}")],
        }).unwrap();
        StudioHub::open(hub, root)
    }

    async fn request(controller: &Arc<StudioHub>, path: &str, body: Option<Value>, status: StatusCode) -> Value {
        let mut request = Request::builder().uri(path);
        let body = match body {
            None => Body::empty(),
            Some(data) => {
                request = request.method(Method::POST).header(header::CONTENT_TYPE, "application/json");
                Body::from(data.to_string())
            }
        };
        let response = controller.router::<()>().oneshot(request.body(body).unwrap()).await.unwrap();
        assert_eq!(response.status(), status, "{path}");
        serde_json::from_slice(&to_bytes(response.into_body(), 65536).await.unwrap()).unwrap()
    }

    async fn choose(controller: &Arc<StudioHub>, telemetry: bool, news: bool) {
        let choice = json!({"telemetry": telemetry, "news": news});
        request(controller, "/v1/hub/privacy", Some(choice), StatusCode::OK).await;
    }

    async fn check_state(controller: &Arc<StudioHub>, disabled: bool, telemetry: bool, news: bool, session: u32) {
        let state = request(controller, "/v1/hub/state", None, StatusCode::OK).await;
        assert_eq!(state["session"], session);
        assert_eq!(state["news"]["enabled"], news);
        let stats = &state["telemetry"];
        assert_eq!(stats["disabledByEnv"], disabled);
        assert_eq!(stats["enabled"], telemetry);
        assert_eq!(controller.exit_permit().is_some(), telemetry);
        assert_eq!(controller.hub.telemetry_on(), telemetry);
        let install = stats.get("install").unwrap();
        if telemetry {
            assert!(install.is_string());
        } else {
            assert!(install.is_null());
            controller.hub.count("before_consent", 1);
            request(controller, "/v1/hub/flush", Some(json!({})), StatusCode::FORBIDDEN).await;
        }
    }

    fn check_days(root: &Path, dirty: Option<bool>) {
        let state: Value = serde_json::from_slice(&std::fs::read(root.join("studio-hub.json")).unwrap()).unwrap();
        let days = state["days"].as_object().unwrap();
        match dirty {
            None => assert!(days.is_empty()),
            Some(expected) => {
                assert_eq!(days.len(), 1);
                let day = days.values().next().unwrap();
                assert_eq!(day["dirty"], expected);
                assert_eq!(day["counts"]["synth_done"], 3);
            }
        }
    }

    async fn valid_report(request: Request, address: SocketAddr) -> bool {
        if request.method() != Method::POST || request.uri() != "/v1/report"
            || request.headers().get(header::HOST).and_then(|host| host.to_str().ok()) != Some(address.to_string().as_str())
        {
            return false;
        }
        let Ok(bytes) = to_bytes(request.into_body(), 65536).await else { return false };
        let Ok(raw) = std::str::from_utf8(&bytes) else { return false };
        let Ok(report) = serde_json::from_slice::<Value>(&bytes) else { return false };
        report["schema"] == 1 && report["app"] == "speech"
            && report["install"].is_string()
            && report.get("machine").is_none_or(Value::is_string)
            && report["counts"]["synth_done"] == 3 && report["counts"]["setup_failed"] == 1
            && report["counts"].get("before_consent").is_none()
            && report["failures"] == json!([{"kind":"setup", "reason":"network <url>", "count":1}])
            && !["private.invalid", "SecretPath", "PrivateText", "TestKey", "https://"].iter().any(|s| raw.contains(s))
    }

    async fn observe(listener: TcpListener, scenario: impl AsyncFnOnce(&AtomicUsize)) -> usize {
        let address = listener.local_addr().unwrap();
        let requests = Arc::new(AtomicUsize::new(0));
        let valid = Arc::new(AtomicUsize::new(0));
        let received = requests.clone();
        let accepted = valid.clone();
        let app = axum::Router::new().fallback(move |request: Request| {
            received.fetch_add(1, SeqCst);
            let accepted = accepted.clone();
            async move {
                if !valid_report(request, address).await {
                    return StatusCode::BAD_REQUEST;
                }
                accepted.fetch_add(1, SeqCst);
                StatusCode::NO_CONTENT
            }
        });
        let (stop, stopped) = tokio::sync::oneshot::channel();
        let server = axum::serve(listener, app).with_graceful_shutdown(async { stopped.await.unwrap() });
        tokio::join!(async { server.await.unwrap() }, async {
            scenario(&requests).await;
            stop.send(()).unwrap();
        });
        let total = requests.load(SeqCst);
        assert_eq!(valid.load(SeqCst), total, "unexpected request or unsanitized report");
        total
    }

    async fn run_case(root: &Path, disabled: bool) -> (usize, usize) {
        std::fs::create_dir(root).unwrap();
        let legacy = json!({"acknowledged":true, "telemetry":true, "sessions":4, "seen":{}, "days":{}});
        std::fs::write(root.join("studio-hub.json"), legacy.to_string()).unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let before = observe(listener, async |requests| {
            let controller = open(root, address);
            check_state(&controller, disabled, !disabled, true, 5).await;
            choose(&controller, false, true).await;
            check_state(&controller, disabled, false, true, 5).await;
            check_days(root, None);
            assert_eq!(requests.load(SeqCst), 0);
            choose(&controller, true, disabled).await;
            if disabled {
                check_state(&controller, true, false, true, 5).await;
                check_days(root, None);
            }
        }).await;
        assert_eq!(before, 0);
        if disabled {
            return (before, before);
        }

        // Keep the same port reserved during the failed flush and the retry.
        let socket = TcpSocket::new_v4().unwrap();
        socket.bind("127.0.0.1:0".parse().unwrap()).unwrap();
        let controller = open(root, socket.local_addr().unwrap());
        check_state(&controller, false, true, false, 6).await;
        request(&controller, "/v1/hub/refresh", Some(json!({})), StatusCode::FORBIDDEN).await;
        controller.hub.count("synth_done", 3);
        controller.hub.setup_failed("network https://private.invalid/SecretPath?text=PrivateText&key=TestKey");
        request(&controller, "/v1/hub/flush", Some(json!({})), StatusCode::OK).await;
        check_days(root, Some(true));
        let total = observe(socket.listen(8).unwrap(), async |requests| {
            for _ in 0..2 {
                request(&controller, "/v1/hub/flush", Some(json!({})), StatusCode::OK).await;
                assert_eq!(requests.load(SeqCst), 1);
                check_days(root, Some(false));
            }
            choose(&controller, false, false).await;
            check_state(&controller, false, false, false, 6).await;
            check_days(root, None);
        }).await;
        assert_eq!(total, 1);
        (before, total)
    }
}
