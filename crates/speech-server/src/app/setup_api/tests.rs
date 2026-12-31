use super::*;
use axum::body::to_bytes;

async fn post_import(st: &AppState, body: Value) -> Response {
    use axum::handler::Handler;
    let request = axum::http::Request::post("/setup/import")
        .header("content-type", "application/json")
        .body(axum::body::Body::from(body.to_string())).unwrap();
    Handler::call(setup_import, request, st.clone()).await
}

#[tokio::test]
async fn package_window_and_revision_checked_before_dispatch() {
    use axum::handler::Handler;
    let tmp = tempfile::tempdir().unwrap();
    let st = AppState::new(tmp.path());
    let package = json!({"unitId":"primary","releaseId":"a","variant":"q8_0",
        "digest":"0".repeat(64),"action":"install","offline":true});
    let body = json!({"package":package});
    for (key, value) in [("x-speech-agent","0"),("origin","https://example.org"),("origin","http://localhost:80@evil.org")] {
        let request = axum::http::Request::post("/setup/download").header(key,value)
            .header("content-type","application/json").body(axum::body::Body::from(body.to_string())).unwrap();
        assert_eq!(Handler::call(setup_download, request, st.clone()).await.status(), StatusCode::FORBIDDEN);
    }
    assert_eq!(error(post_download(&st, &body.to_string()).await).await["code"], "digest_changed");
    assert_eq!(error(post_import(&st, json!({"path":tmp.path(),"package":package})).await).await["code"], "digest_changed");
    assert_eq!(post_download(&st, &json!({"ids":["langid"],"package":package}).to_string()).await.status(), StatusCode::BAD_REQUEST);
    assert_eq!(post_import(&st, json!({"path":tmp.path(),"id":"langid","package":package})).await.status(), StatusCode::BAD_REQUEST);
    assert!(st.downloads.snapshot().unwrap().queue.items.is_empty());
}

async fn post_download(st: &AppState, body: &str) -> Response {
    use axum::handler::Handler;
    let request = axum::http::Request::post("/setup/download")
        .header("content-type", "application/json")
        .body(axum::body::Body::from(body.to_owned())).unwrap();
    Handler::call(setup_download, request, st.clone()).await
}

async fn response_json(response: Response) -> Value {
    assert_eq!(response.status(), StatusCode::OK);
    serde_json::from_slice(&to_bytes(response.into_body(), usize::MAX).await.unwrap()).unwrap()
}

async fn post_cancel(st: &AppState, body: &str) -> Response {
    use axum::handler::Handler;
    let request = axum::http::Request::post("/setup/cancel")
        .header("content-type", "application/json")
        .body(axum::body::Body::from(body.to_owned())).unwrap();
    Handler::call(setup_cancel, request, st.clone()).await
}

#[tokio::test]
async fn cancel_never_treats_invalid_controls_as_legacy_pause() {
    let tmp = tempfile::tempdir().unwrap();
    let st = AppState::new(tmp.path().join("data"));
    for body in ["", "{}"] {
        assert_eq!(response_json(post_cancel(&st, body).await).await, json!({"paused":false}));
    }
    for body in [
        "{", "null", "[]", " ", r#"{"id":"x"}"#, r#"{"attempt":1}"#,
        r#"{"id":"x","action":"pause"}"#, r#"{"id":"x","attempt":0,"action":"cancel"}"#,
        r#"{"id":"x","attempt":1,"action":"resume"}"#,
        r#"{"id":"x","attempt":1,"action":"pause","action":"cancel"}"#,
        r#"{"id":"unknown","attempt":1,"action":"cancel"}"#,
    ] {
        assert_eq!(post_cancel(&st, body).await.status(), StatusCode::BAD_REQUEST, "{body}");
    }
    for body in [
        r#"{"id":"x","attempt":1,"action":"pause"}"#,
        r#"{"id":"x","attempt":1,"action":"retry","ids":["langid"]}"#,
        r#"{"requirement":"supertonic","id":"x","attempt":1,"action":"resume"}"#,
        r#"{"id":"x","attempt":1,"attempt":2,"action":"retry"}"#,
        r#"{"id":"x","attempt":1,"action":"retry","digest":"abc"}"#,
    ] {
        assert_eq!(post_download(&st, body).await.status(), StatusCode::BAD_REQUEST, "{body}");
    }
    assert!(st.downloads.snapshot().unwrap().queue.items.is_empty());
}

async fn error(response: Response) -> Value {
    assert_eq!(response.status(), StatusCode::CONFLICT);
    serde_json::from_slice(&to_bytes(response.into_body(), usize::MAX).await.unwrap()).unwrap()
}

#[tokio::test]
async fn external_root() {
    let tmp = tempfile::tempdir().unwrap();
    let mut st = AppState::new(tmp.path().join("data"));
    st.models_root = tmp.path().join("absent");
    let target = tmp.path().join("target");
    for target in [None, Some(target.display().to_string())] {
        let response = setup_storage_move(State(st.clone()), Json(model_storage::MoveRequest { target })).await;
        assert_eq!(error(response).await["error"], "external_root");
    }
    let status = setup_storage(State(st.clone())).await;
    let body: Value = serde_json::from_slice(&to_bytes(status.into_body(), usize::MAX).await.unwrap()).unwrap();
    assert_eq!(body["path"], st.models_root.to_string_lossy().as_ref());
    assert!(body["free_bytes"].is_number());
    assert!(!st.models_root.exists());
    assert!(!target.exists());
}

#[tokio::test]
async fn conflicts() {
    let tmp = tempfile::tempdir().unwrap();
    let st = AppState::new(tmp.path().join("data"));
    let target = tmp.path().join("target");
    let request = || Json(model_storage::MoveRequest { target: Some(target.display().to_string()) });
    let moving = model_storage::reserve(&st.repo_root).unwrap();
    let ids = || Json(json!({"ids":["langid"]}));
    assert_eq!(error(setup_storage_move(State(st.clone()), request()).await).await["error"], "move_in_progress");
    assert_eq!(error(post_download(&st, &ids().0.to_string()).await).await["code"], "busy");
    assert_eq!(error(setup_remove(State(st.clone()), ids()).await).await["code"], "busy");
    assert_eq!(error(post_import(&st, json!({"path":tmp.path()})).await).await["code"], "busy");
    assert_eq!(error(setup_open_models(State(st.clone())).await).await["code"], "busy");
    assert_eq!(app::engine_setup::download_components(&st.repo_root, &["langid".into()], &|| false, &|_| {}).unwrap_err().code, "busy");
    drop(moving);
    let file_writer = speech_setup::try_claim_storage(&st.repo_root, &st.models_root).unwrap();
    assert_eq!(error(setup_storage_move(State(st.clone()), request()).await).await["error"], "busy");
    drop(file_writer);
    let (send, recv) = std::sync::mpsc::channel();
    let (_, done) = st.jobs.enqueue_awaitable(
        crate::jobs::JobMeta::new(crate::jobs::JobKind::Synth, None),
        Box::new(move |_| {
            recv.recv().unwrap();
            Ok(Value::Null)
        }),
    ).await.unwrap();
    assert_eq!(error(setup_storage_move(State(st.clone()), request()).await).await["error"], "busy");
    send.send(()).unwrap();
    done.await.unwrap().unwrap();
    assert!(!target.exists());
    assert_eq!(setup_storage_move(State(st.clone()), request()).await.status(), StatusCode::ACCEPTED);
    tokio::time::timeout(std::time::Duration::from_secs(10), async {
        while model_storage::writer(&st.repo_root).is_err() {
            tokio::task::yield_now().await;
        }
    }).await.unwrap();
    assert!(model_storage::link_target(&st.models_root).is_some());
}

#[tokio::test]
async fn mat_download_needs_no_consent_but_rejects_injected_selection() {
    use axum::handler::Handler;
    use crate::engines::models;
    let tmp = tempfile::tempdir().unwrap();
    let st = AppState::new(tmp.path().join("data"));
    let select = |agent: bool| {
        let mut request = axum::http::Request::post("/engine/select")
            .header("content-type", "application/json").header("origin", "tauri://localhost");
        if agent { request = request.header("x-speech-agent", "1"); }
        Handler::call(app::endpoints::select_model, request.body(axum::body::Body::from(
            r#"{"key":"mat3_openrail","value":"1"}"#)).unwrap(), st.clone())
    };
    assert_eq!(select(true).await.status(), StatusCode::FORBIDDEN);
    let single = r#"{"ids":["mat-tts-v3"]}"#;
    let injected = r#"{"ids":["mat-tts-v3"],"mat3_openrail":"1"}"#;
    assert_eq!(post_download(&st, injected).await.status(), StatusCode::BAD_REQUEST);
    for ids in [vec!["mat-tts-v3".into()], vec!["mat-tts-v3-campplus".into(), "mat-tts-v3".into()]] {
        app::engine_setup::repair::Prepared::full(&st.repo_root, &st.models_root, &ids, false).unwrap().check_admission().unwrap();
    }
    assert_eq!(select(false).await.status(), StatusCode::OK);
    assert_eq!(models::try_load_selection(&st.models_root).unwrap()["mat3_openrail"], "1");
    std::fs::write(st.models_root.join("active.json"), "broken").unwrap();
    let failure = error(post_download(&st, single).await).await;
    assert_eq!(failure["code"], "selection_invalid");
    assert!(!failure.to_string().contains("active.json"));
    assert!(st.downloads.snapshot().unwrap().queue.items.is_empty());
    assert!(st.downloads.active().is_none());
}

#[tokio::test]
async fn mat_resume_and_retry_reject_corrupt_selection() {
    for (status, action) in [("paused", "resume"), ("failed", "retry")] {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("data");
        let models = root.join("models");
        std::fs::create_dir_all(&models).unwrap();
        std::fs::write(models.join("active.json"), "broken").unwrap();
        let active = json!({"id":"mat", "ids":["mat-tts-v3"], "status":status,
            "phase":"download","downloaded":5,"total":9,"speedBps":0,"waitingS":0,
            "parts":[],"startedAt":12,"updatedAt":13});
        std::fs::write(models.join(".setup-download.json"), json!({"active":active}).to_string()).unwrap();
        let st = AppState::new(root);
        let body = json!({"id":"mat","attempt":1,"action":action}).to_string();
        assert_eq!(error(post_download(&st, &body).await).await["code"], "selection_invalid");
        assert_eq!(st.downloads.active().unwrap().attempt, 1);
    }
}

#[tokio::test]
async fn downloads_accept_only_a_single_host_resolved_target() {
    let tmp = tempfile::tempdir().unwrap();
    let st = AppState::new(tmp.path().join("data"));
    let key = "qwen-base:Q8_0";
    let empty = post_download(&st, r#"{"padding":"extra","ids":[]}"#).await;
    assert_eq!(empty.status(), StatusCode::BAD_REQUEST);
    let value: Value = serde_json::from_slice(&to_bytes(empty.into_body(), usize::MAX).await.unwrap()).unwrap();
    assert_eq!(value["code"], "no_ids");
    assert!(st.downloads.active().is_none());
    for body in [
        json!({"requirement":""}), json!({"requirement":"unknown"}), json!({"ids":["langid",false]}),
        json!({"ids":["langid","missing"]}), json!({"ids":["langid"],"requirement":key}),
        json!({"requirement":key,"destRel":"models/test"}), json!({"ids":["langid"],"url":"fixture"}),
        json!({"requirement":key,"parts":[]}), json!({"requirement":key,"selection":{}}),
    ] {
        let response = post_download(&st, &body.to_string()).await;
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        assert!(st.downloads.active().is_none());
    }
    let _moving = model_storage::reserve(&st.repo_root).unwrap();
    let reply = post_download(&st, &json!({"requirement":key}).to_string()).await;
    assert_eq!(error(reply).await["code"], "busy");
    assert!(!st.models_root.join("active.json").exists());
}

#[tokio::test]
async fn repeated_download_fields_are_rejected_before_dispatch() {
    let tmp = tempfile::tempdir().unwrap();
    let st = AppState::new(tmp.path().join("data"));
    let _moving = model_storage::reserve(&st.repo_root).unwrap();
    for body in [
        r#"{"requirement":"supertonic","requirement":"qwen-base:Q8_0"}"#,
        r#"{"ids":["langid"],"ids":["parakeet"]}"#,
        r#"{"resume":"job"}"#,
        r#"{"resume":"job","resume":"other"}"#,
        r#"{"resume":"job","requirement":"supertonic"}"#,
    ] {
        let response = post_download(&st, body).await;
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        assert!(st.downloads.active().is_none());
    }
}

#[tokio::test]
async fn q8_base_post_repairs_the_codec_and_reopens_without_selecting_q8() {
    use crate::app::engine_setup::repair_tests::tiny;
    use std::fs;
    const CODEC: &str = "models/qwen3-tts/qwen-tokenizer-12hz-Q8_0.gguf";
    const BASE: &str = "models/qwen3-tts/qwen-talker-1.7b-base-Q8_0.gguf";
    const KEY: &str = "qwen-base:Q8_0";
    let tmp = tempfile::tempdir().unwrap();
    let data = tmp.path().join("data");
    let mut st = AppState::new(&data);
    fs::create_dir_all(st.models_root.join("qwen3-tts")).unwrap();
    let active = st.models_root.join("active.json");
    let selection = r#"{"tts_backend":"cpu","local_backend":"cpu","qwen_tts_quant":"Q4_K_M"}"#;
    fs::write(&active, selection).unwrap();
    st.downloads.catalog = || {
        use acpp_server::asset::Build;
        let build = if cfg!(target_os = "macos") { Build::Metal } else { Build::Cpu };
        vec![
            tiny(crate::engines::acpp::component(build), "models/server.bin"),
            tiny("qwen3-tts-engine", CODEC),
            tiny("qwen3-tts-q8_0", BASE),
        ]
    };
    fs::write(data.join("models/server.bin"), b"abc").unwrap();
    fs::write(data.join(BASE), b"abc").unwrap();
    fs::write(data.join(format!("{CODEC}.part")), b"abc").unwrap();
    let mode = |status: &Value| status["requirements"].as_array().unwrap().iter()
        .find(|r| r["key"] == KEY).unwrap().clone();
    let summary = response_json(setup_status(State(st.clone()), axum::http::Uri::from_static("/setup/status?summary=1"), Default::default()).await).await;
    let startup = response_json(setup_status(State(st.clone()), axum::http::Uri::from_static("/setup/status?startup=1"), Default::default()).await).await;
    assert_eq!(startup, json!({"ready": summary["ready"]}));
    assert!(summary.get("requirements").is_none());
    assert_eq!(summary["queue"], json!({"revision":0,"items":[]}));
    let before = response_json(setup_status(State(st.clone()), axum::http::Uri::from_static("/setup/status"), Default::default()).await).await;
    assert_eq!(mode(&before)["downloadBytes"], 3);
    assert_eq!(mode(&before)["state"], "missing");
    let reply = response_json(post_download(&st, r#"{"requirement":"qwen-base:Q8_0"}"#).await).await;
    let job = &reply["download"];
    assert_eq!(job["requirement"], KEY);
    assert_eq!(job["status"], "downloading");
    assert_eq!(job["ids"].as_array().unwrap().len(), 3);
    tokio::time::timeout(std::time::Duration::from_secs(10), async {
        loop {
            let state = st.downloads.active().unwrap();
            if state.status != crate::app::downloads::DownloadStatus::Downloading {
                assert_eq!(state.status, crate::app::downloads::DownloadStatus::Completed, "{:?}", state.error);
                break;
            }
            tokio::task::yield_now().await;
        }
    }).await.unwrap();
    let mut reopened = AppState::new(&data);
    reopened.downloads.catalog = st.downloads.catalog;
    let status = response_json(setup_status(State(reopened), axum::http::Uri::from_static("/setup/status"), Default::default()).await).await;
    assert_eq!(status["active"]["id"], job["id"]);
    assert_eq!(status["active"]["requirement"], KEY);
    assert_eq!(status["active"]["status"], "completed");
    assert_eq!(status["queue"]["items"][0], status["active"]);
    assert_eq!(status["active"]["attempt"], 1);
    assert_eq!(status["active"]["position"], Value::Null);
    assert_eq!(mode(&status)["state"], "ready");
    assert_eq!(mode(&status)["downloadBytes"], 0);
    assert_eq!(fs::read(data.join(CODEC)).unwrap(), b"abc");
    assert_eq!(fs::read_to_string(active).unwrap(), selection);
}

#[tokio::test]
async fn mat_downloads_queue_and_cancel_without_consent_or_network() {
    use crate::app::engine_setup::repair_tests::tiny;
    use std::sync::{mpsc, Mutex};
    use std::time::Duration;

    static GATE: Mutex<Option<(mpsc::Sender<()>, mpsc::Receiver<()>)>> = Mutex::new(None);
    fn catalog() -> Vec<setup::Component> {
        use acpp_server::asset::Build;
        if std::thread::current().name() == Some("setup-download") {
            let guard = GATE.lock().unwrap();
            let (entered, release) = guard.as_ref().unwrap();
            entered.send(()).unwrap();
            release.recv_timeout(Duration::from_secs(15)).unwrap();
        }
        let build = if cfg!(target_os = "macos") { Build::Metal } else { Build::Cpu };
        vec![
            tiny(crate::engines::acpp::component(build), "models/server.bin"),
            tiny("qwen3-tts-engine", "models/qwen3-tts/qwen-tokenizer-12hz-Q8_0.gguf"),
            tiny("qwen3-tts-q8_0", "models/qwen3-tts/qwen-talker-1.7b-base-Q8_0.gguf"),
        ]
    }

    let tmp = tempfile::tempdir().unwrap();
    let mut st = AppState::new(tmp.path().join("data"));
    st.downloads.catalog = catalog;
    std::fs::create_dir_all(&st.models_root).unwrap();
    let active = st.models_root.join("active.json");
    let selection = r#"{"tts_backend":"cpu","local_backend":"cpu"}"#;
    std::fs::write(&active, selection).unwrap();
    let (entered, wait) = mpsc::channel();
    let (release, recv) = mpsc::channel();
    *GATE.lock().unwrap() = Some((entered, recv));
    let running = response_json(post_download(&st, r#"{"requirement":"qwen-base:Q8_0"}"#).await).await;
    wait.recv_timeout(Duration::from_secs(10)).unwrap();

    for body in [r#"{"ids":["mat-tts-v3"]}"#, r#"{"ids":["mat-tts-v3-campplus","mat-tts-v3"]}"#] {
        let queued = response_json(post_download(&st, body).await).await;
        assert_eq!(queued["download"]["status"], "queued");
        assert_eq!(queued["download"]["position"], 1);
        assert_eq!(queued["download"]["attempt"], 1);
        let control = json!({"id":queued["download"]["id"],"attempt":1,"action":"cancel"}).to_string();
        let cancelled = response_json(post_cancel(&st, &control).await).await;
        assert_eq!(cancelled["download"]["id"], queued["download"]["id"]);
        assert_eq!(cancelled["download"]["attempt"], 1);
        assert_eq!(cancelled["download"]["status"], "cancelled");
        assert_eq!(st.downloads.active().unwrap().id, running["download"]["id"]);
    }
    assert_eq!(std::fs::read_to_string(active).unwrap(), selection);
    assert_eq!(response_json(post_cancel(&st, "").await).await["paused"], true);
    release.send(()).unwrap();
    tokio::time::timeout(Duration::from_secs(10), async {
        while model_storage::reserve(&st.repo_root).is_err() {
            tokio::task::yield_now().await;
        }
    }).await.unwrap();
    *GATE.lock().unwrap() = None;
}

#[tokio::test]
async fn fifo_controls_preserve_files_attempts_and_storage_exclusion() {
    use crate::app::engine_setup::repair_tests::tiny;
    use std::sync::{mpsc, Mutex};
    use std::time::Duration;
    use std::fs;

    static GATE: Mutex<Option<(mpsc::Sender<()>, mpsc::Receiver<()>)>> = Mutex::new(None);
    fn catalog() -> Vec<setup::Component> {
        use acpp_server::asset::Build;
        if std::thread::current().name() == Some("setup-download") {
            let guard = GATE.lock().unwrap();
            let (entered, release) = guard.as_ref().unwrap();
            entered.send(()).unwrap();
            release.recv_timeout(Duration::from_secs(15)).unwrap();
        }
        let build = if cfg!(target_os = "macos") { Build::Metal } else { Build::Cpu };
        vec![
            tiny(crate::engines::acpp::component(build), "models/server.bin"),
            tiny("qwen3-tts-engine", "models/qwen3-tts/qwen-tokenizer-12hz-Q8_0.gguf"),
            tiny("qwen3-tts-q8_0", "models/qwen3-tts/qwen-talker-1.7b-base-Q8_0.gguf"),
            tiny("qwen3-tts", "models/qwen3-tts/qwen-talker-1.7b-base-Q4_K_M.gguf"),
        ]
    }
    let tmp = tempfile::tempdir().unwrap();
    let mut st = AppState::new(tmp.path().join("data"));
    st.downloads.catalog = catalog;
    fs::create_dir_all(st.models_root.join("qwen3-tts")).unwrap();
    fs::write(st.models_root.join("active.json"), br#"{"tts_backend":"cpu","local_backend":"cpu"}"#).unwrap();
    fs::write(st.models_root.join("server.bin"), b"abc").unwrap();
    for c in catalog().iter().skip(1) {
        fs::write(st.repo_root.join(format!("{}.part", c.files[0].dest_rel)), b"abc").unwrap();
    }
    let langid = setup::manifest().into_iter().find(|c| c.id == "langid").unwrap();
    let part = setup::part_path(&st.repo_root, &langid.files[0]);
    fs::create_dir_all(part.parent().unwrap()).unwrap();
    fs::write(&part, b"keep").unwrap();
    let (entered, wait) = mpsc::channel();
    let (release, recv) = mpsc::channel();
    *GATE.lock().unwrap() = Some((entered, recv));
    let started = || wait.recv_timeout(Duration::from_secs(10)).unwrap();
    let a = response_json(post_download(&st, r#"{"requirement":"qwen-base:Q8_0"}"#).await).await;
    started();
    let ids = r#"{"ids":["langid"]}"#;
    let b = response_json(post_download(&st, ids).await).await;
    assert_eq!(b["download"]["status"], "queued");
    assert_eq!(b["download"]["position"], 1);
    let revision = st.downloads.snapshot().unwrap().queue.revision;
    assert_eq!(response_json(post_download(&st.clone(), ids).await).await, b);
    assert_eq!(st.downloads.snapshot().unwrap().queue.revision, revision);
    let remove = setup_remove(State(st.clone()), Json(json!({"ids":["langid"]}))).await;
    assert_eq!(error(remove).await["code"], "busy");
    let import = post_import(&st, json!({"path":tmp.path()})).await;
    assert_eq!(error(import).await["code"], "busy");
    let target = tmp.path().join("target");
    let movement = Json(model_storage::MoveRequest { target: Some(target.display().to_string()) });
    assert_eq!(error(setup_storage_move(State(st.clone()), movement).await).await["error"], "busy");
    assert!(!target.exists());
    let control = |job: &Value, action: &str| json!({"id":job["download"]["id"],"attempt":1,"action":action}).to_string();
    assert_eq!(error(post_cancel(&st, &control(&b, "pause")).await).await["code"], "busy");
    let cancelled = response_json(post_cancel(&st, &control(&b, "cancel")).await).await;
    assert_eq!(cancelled["paused"], false);
    assert_eq!(cancelled["download"]["status"], "cancelled");
    assert_eq!(fs::read(&part).unwrap(), b"keep");
    assert_eq!(post_cancel(&st, r#"{"id":"bad"}"#).await.status(), StatusCode::BAD_REQUEST);
    assert_eq!(st.downloads.active().unwrap().id, a["download"]["id"]);
    let c = response_json(post_download(&st, r#"{"requirement":"qwen-base:Q4_K_M"}"#).await).await;
    assert_eq!(c["download"]["position"], 1);
    assert_eq!(response_json(post_cancel(&st, "").await).await["paused"], true);
    let resumed = response_json(post_download(&st, &control(&a, "resume")).await).await;
    assert_eq!(resumed["download"]["attempt"], 2);
    assert_eq!(resumed["download"]["position"], 2);
    assert_eq!(error(post_cancel(&st, &control(&a, "cancel")).await).await["code"], "busy");
    release.send(()).unwrap();
    started();
    let uri = axum::http::Uri::from_static("/setup/status?summary=1");
    let status = response_json(setup_status(State(st.clone()), uri.clone(), Default::default()).await).await;
    assert_eq!(status["active"]["id"], c["download"]["id"]);
    assert_eq!(status["active"]["status"], "downloading");
    assert_eq!(status["queue"]["items"][2], status["active"]);
    assert_eq!(status["queue"]["items"][3]["position"], 1);
    release.send(()).unwrap();
    started();
    release.send(()).unwrap();
    tokio::time::timeout(Duration::from_secs(10), async {
        while model_storage::reserve(&st.repo_root).is_err() {
            tokio::task::yield_now().await;
        }
    }).await.unwrap();
    *GATE.lock().unwrap() = None;
    let status = response_json(setup_status(State(st.clone()), uri, Default::default()).await).await;
    let items = &status["queue"]["items"];
    assert_eq!(items[0]["status"], "paused");
    assert_eq!(items[1], cancelled["download"]);
    assert_eq!(items[2]["status"], "completed", "{items}");
    assert_eq!(items[3]["status"], "completed", "{items}");
    assert_eq!(items[3], status["active"]);
    let removed = response_json(setup_remove(State(st), Json(json!({"ids":["langid"]}))).await).await;
    assert_eq!(removed["status"]["queue"]["items"].as_array().unwrap().len(), 3);
    assert!(!part.exists());
}

#[tokio::test]
async fn setup_refuses_unreadable_queue_and_oversized_repair() {
    let tmp = tempfile::tempdir().unwrap();
    let data = tmp.path().join("data");
    let mut st = AppState::new(&data);
    std::fs::create_dir_all(&st.models_root).unwrap();
    std::fs::write(st.models_root.join("active.json"), br#"{"tts_backend":"cpu","local_backend":"cpu"}"#).unwrap();
    st.downloads.catalog = || {
        use crate::app::engine_setup::repair_tests::tiny;
        use acpp_server::asset::Build;
        let build = if cfg!(target_os = "macos") { Build::Metal } else { Build::Cpu };
        let mut base = tiny("qwen3-tts-q8_0", "models/qwen3-tts/qwen-talker-1.7b-base-Q8_0.gguf");
        let mut file = base.files[0].clone();
        file.size = 1 << 62;
        base.size = file.size;
        base.files = vec![file].leak();
        vec![
            tiny(crate::engines::acpp::component(build), "models/server.bin"),
            tiny("qwen3-tts-engine", "models/qwen3-tts/qwen-tokenizer-12hz-Q8_0.gguf"),
            base,
        ]
    };
    let response = post_download(&st, r#"{"requirement":"qwen-base:Q8_0"}"#).await;
    assert_eq!(response.status(), StatusCode::INSUFFICIENT_STORAGE);
    assert!(st.downloads.snapshot().unwrap().queue.items.is_empty());
    let path = st.models_root.join(".setup-download.json");
    std::fs::write(&path, b"{broken").unwrap();
    let reopened = AppState::new(&data);
    let uri = axum::http::Uri::from_static("/setup/status");
    assert_eq!(setup_status(State(reopened.clone()), uri, Default::default()).await.status(), StatusCode::INTERNAL_SERVER_ERROR);
    assert_eq!(post_cancel(&reopened, "{}").await.status(), StatusCode::INTERNAL_SERVER_ERROR);
    assert_eq!(post_download(&reopened, r#"{"ids":["langid"]}"#).await.status(), StatusCode::INTERNAL_SERVER_ERROR);
    assert_eq!(std::fs::read(path).unwrap(), b"{broken");
}

#[tokio::test]
async fn component_errors_keep_their_status_code_and_cause() {
    for (code, status) in [
        ("busy", StatusCode::CONFLICT),
        ("requirement_blocked", StatusCode::CONFLICT),
        ("requirement_changed", StatusCode::CONFLICT),
        ("disk_space", StatusCode::INSUFFICIENT_STORAGE),
        ("nothing_to_download", StatusCode::BAD_REQUEST),
        ("unknown_component", StatusCode::BAD_REQUEST),
        ("not_removable", StatusCode::BAD_REQUEST),
        ("no_ids", StatusCode::BAD_REQUEST),
        ("download_failed", StatusCode::INTERNAL_SERVER_ERROR),
    ] {
        let response = dl_error_response(setup::DlError::new(code, "the original cause"));
        assert_eq!(response.status(), status);
        let value: Value = serde_json::from_slice(&to_bytes(response.into_body(), usize::MAX).await.unwrap()).unwrap();
        assert_eq!(value, json!({"code":code,"detail":"the original cause"}));
    }
}
