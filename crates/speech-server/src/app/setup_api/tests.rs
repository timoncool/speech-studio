use super::*;
use axum::body::to_bytes;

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
    assert_eq!(error(setup_import(State(st.clone()), Json(json!({"path":tmp.path()}))).await).await["code"], "busy");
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
    let summary = response_json(setup_status(State(st.clone()), axum::http::Uri::from_static("/setup/status?summary=1")).await).await;
    assert!(summary.get("requirements").is_none());
    let before = response_json(setup_status(State(st.clone()), axum::http::Uri::from_static("/setup/status")).await).await;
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
    let status = response_json(setup_status(State(reopened), axum::http::Uri::from_static("/setup/status")).await).await;
    assert_eq!(status["active"]["id"], job["id"]);
    assert_eq!(status["active"]["requirement"], KEY);
    assert_eq!(status["active"]["status"], "completed");
    assert_eq!(mode(&status)["state"], "ready");
    assert_eq!(mode(&status)["downloadBytes"], 0);
    assert_eq!(fs::read(data.join(CODEC)).unwrap(), b"abc");
    assert_eq!(fs::read_to_string(active).unwrap(), selection);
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
