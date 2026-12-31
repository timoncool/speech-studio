use super::*;
use axum::{body::to_bytes, extract::Path, http::Request, routing::{get, post}, Router};
use crate::jobs::{JobKind, JobMeta};
use tower::ServiceExt;

tokio::task_local! {
    pub(super) static TOKEN: &'static str;
    pub(super) static CATALOGUE: Value;
}

fn route(model: &str, task: &str) -> Value {
    let (_, family, _, mode) = crate::components::capabilities::audio_specs().into_iter()
        .find(|(id, _, kind, _)| *id == model && *kind == task).unwrap();
    let mut row = crate::components::capabilities::route("audio.cpp", family, model, task, mode, true);
    row["planned_backend"] = json!("cpu");
    row["installed"] = json!(true);
    row["available"] = json!(true);
    row["reason"] = json!("not_running");
    row["route_id"] = json!(profiles::route_id(&row));
    let unit = match model {
        acpp::CRISPERWHISPER => "crisperwhisper-turbo",
        acpp::AUDIO8 => "audio8",
        _ => acpp_server::recognition::model(model).unwrap().component,
    };
    row["packages"] = json!([{
        "unitId":unit, "installed":true, "selected":true, "release_id":"one",
        "protocol":if task == "tts" { "audio8" } else { "asr" },
        "abi":"gguf", "variant":"q8_0", "generation":"a",
        "files":[{"role":"weights","fileId":"PRIVATE"}]
    }]);
    row
}

#[test]
fn package_and_task_are_part_of_admission_and_cache_identity() {
    let row = route(acpp::AUDIO8, "tts");
    let id = row["route_id"].as_str().unwrap();
    let resolve = |r: &Value| local_model(std::slice::from_ref(r), id, "tts");
    let first = resolve(&row).unwrap();
    assert!(local_model(&[row.clone(), row.clone()], id, "tts").is_err());
    assert!(local_model(std::slice::from_ref(&row), id, "asr").is_err());
    let mut changed = row.clone();
    changed["packages"][0]["generation"] = json!("b");
    assert_ne!(first.identity, resolve(&changed).unwrap().identity);
    changed["packages"][0]["installed"] = json!(false);
    assert!(resolve(&changed).is_err());
    changed["packages"] = json!([row["packages"][0],row["packages"][0]]);
    assert!(resolve(&changed).is_err());
}

fn speech_request(id: &str, key: &str) -> Request<Body> {
    Request::post("/v1/audio/speech").header(header::HOST, "127.0.0.1")
        .header(header::AUTHORIZATION, format!("Bearer {key}"))
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(json!({"input":"Hello.", "model":id, "response_format":"wav"}).to_string())).unwrap()
}

fn recording(id: &str, audio: &str, format: &str) -> Request<Body> {
    let body = format!("--b\r\nContent-Disposition: form-data; name=\"file\"; filename=\"clip.wav\"\r\n\r\n{audio}\r\n\
        --b\r\nContent-Disposition: form-data; name=\"model\"\r\n\r\n{id}\r\n\
        --b\r\nContent-Disposition: form-data; name=\"response_format\"\r\n\r\n{format}\r\n--b--\r\n");
    Request::post("/v1/audio/transcriptions").header(header::HOST, "127.0.0.1")
        .header(header::AUTHORIZATION, "Bearer test")
        .header(header::CONTENT_TYPE, "multipart/form-data; boundary=b")
        .body(Body::from(body)).unwrap()
}

async fn send(api: &Router, request: Request<Body>, expected: StatusCode) -> Vec<u8> {
    let response = api.clone().oneshot(request).await.unwrap();
    let status = response.status();
    let bytes = to_bytes(response.into_body(), 65536).await.unwrap();
    assert_eq!(status, expected, "{}", String::from_utf8_lossy(&bytes));
    if !status.is_success() {
        assert_eq!(serde_json::from_slice::<Value>(&bytes).unwrap()["error"]["type"], "invalid_request_error");
    }
    bytes.to_vec()
}

async fn synthesise(State(st): State<AppState>, Path(pid): Path<String>) -> Json<Value> {
    let book = json!(crate::speech::load(&st.workspace, &pid).unwrap());
    let profile = &book["settings"]["params"]["model_profile"];
    assert_eq!(profile["route_id"], route(acpp::AUDIO8, "tts")["route_id"]);
    let id = st.jobs.enqueue(JobMeta::new(JobKind::Synth, Some(&pid)), Box::new(|_| Ok(json!({})))).await.unwrap();
    Json(json!({"job_id":id}))
}

async fn recognise(State(st): State<AppState>, Path(pid): Path<String>) -> Json<Value> {
    let ws = st.workspace.clone();
    let meta = JobMeta::new(JobKind::Analyze, Some(&pid));
    let source = crate::listening::load(&ws, &pid).unwrap().source;
    let audio = std::fs::read_to_string(ws.join(&pid).join(source)).unwrap();
    let cancel = audio == "cancel";
    let (release, wait) = std::sync::mpsc::channel();
    let id = st.jobs.enqueue(meta, Box::new(move |_| {
        if cancel {
            wait.recv_timeout(Duration::from_secs(5)).map_err(|e| e.to_string())?;
            crate::jobs::check_cancelled()?;
        }
        let mut project = json!(crate::listening::load(&ws, &pid)?);
        let profiles = project["settings"]["profiles"].clone();
        let id = profiles["asr"]["route_id"].as_str().unwrap();
        project["made"] = json!({"by":"local", "profiles":profiles, "lang":"auto", "detected_lang":"en"});
        project["lines"] = json!([{"text":format!("{id}:{audio}"), "timing":"none", "speaker":"0"}]);
        let project = serde_json::from_value(project).map_err(|e| e.to_string())?;
        crate::listening::save(&ws, &pid, &project)?;
        Ok(json!({}))
    })).await.unwrap();
    if cancel {
        let status = st.jobs.cancel(&id).await.unwrap();
        if status["status"] == "cancelling" {
            release.send(()).unwrap();
        }
        assert_eq!(st.jobs.wait(&id, 5).await.unwrap()["status"], "cancelled");
    }
    Json(json!({"job_id":id}))
}

#[tokio::test]
async fn http_routes_dispatch_local_profiles_and_reject_wrong_credentials_and_tasks() {
    let root = tempfile::tempdir().unwrap();
    let state = AppState::new(root.path());
    let api = crate::build_router(state.clone());
    let tts = route(acpp::AUDIO8, "tts");
    let asr = route(acpp::CRISPERWHISPER, "asr");
    // Parakeet v3 requires a live hotwords probe when tcpp_vocab is registered.
    let other = route(acpp::ULTRA, "asr");
    let mut missing = route(acpp::NEMOTRON, "asr");
    missing["packages"][0]["installed"] = json!(false);
    let caps = json!({"routes":[tts, asr, other, missing]});
    let speech = tts["route_id"].as_str().unwrap();
    let first = asr["route_id"].as_str().unwrap();
    let second = other["route_id"].as_str().unwrap();
    let file = root.path().join("test.wav");
    std::fs::write(&file, b"spoken").unwrap();
    let inner = Router::new()
        .route("/engine/capabilities", get(|| async {
            Json(json!({"engine_capabilities":CATALOGUE.with(Clone::clone)}))
        }))
        .route("/projects/{pid}/synth", post(synthesise))
        .route("/projects/{pid}/export", post(move || async move { Json(json!({"path":file})) }))
        .route("/listen/{pid}/transcribe", post(recognise))
        .with_state(state)
        .fallback_service(api.clone());
    TOKEN.scope("test", CATALOGUE.scope(caps, crate::listening::TEST_LISTEN_API.scope(inner, async {
        CATALOGUE.with(|catalogue| {
            let routes = catalogue["routes"].as_array().unwrap();
            for (id, task) in [(speech, "tts"), (first, "asr"), (second, "asr")] {
                local_model(routes, id, task).unwrap_or_else(|reason| panic!("{task} {id}: {reason}"));
            }
            let unavailable = local_model(routes, missing["route_id"].as_str().unwrap(), "asr");
            assert_eq!(unavailable.err().as_deref(), Some("package_unavailable"));
        });
        let list = Request::get("/v1/models").header(header::HOST, "127.0.0.1")
            .header(header::AUTHORIZATION, "Bearer test").body(Body::empty()).unwrap();
        let data = send(&api, list, StatusCode::OK).await;
        let models = std::str::from_utf8(&data).unwrap();
        let listed: Value = serde_json::from_slice(&data).unwrap();
        let entries = listed["data"].as_array().unwrap();
        for id in ["tts-1","whisper-1",speech,first,second] {
            assert!(entries.iter().any(|entry| entry["id"] == id), "missing {id}: {models}");
        }
        assert!(!models.contains("PRIVATE") && !models.contains(missing["route_id"].as_str().unwrap()));
        send(&api, speech_request(speech, "wrong"), StatusCode::UNAUTHORIZED).await;
        for request in [
            speech_request("unknown", "test"), speech_request(first, "test"),
            recording(speech, "one", "json"), recording("unknown", "one", "json"),
            recording(missing["route_id"].as_str().unwrap(), "one", "json"),
        ] {
            send(&api, request, StatusCode::BAD_REQUEST).await;
        }
        assert_eq!(send(&api, speech_request(speech, "test"), StatusCode::OK).await, b"spoken");
        for (id, audio) in [(first,"one"), (second,"one"), (first,"one"), (first,"two")] {
            let bytes = send(&api, recording(id, audio, "verbose_json"), StatusCode::OK).await;
            let result: Value = serde_json::from_slice(&bytes).unwrap();
            assert_eq!(result["text"], format!("{id}:{audio}"));
            assert_eq!(result["language"], "en");
            assert_eq!(result["segments"], json!([]));
            assert_eq!(result["words"], json!([]));
        }
        send(&api, recording(first, "one", "srt"), StatusCode::BAD_REQUEST).await;
        send(&api, recording(first, "cancel", "json"), StatusCode::BAD_REQUEST).await;
        send(&api, recording(first, "after", "json"), StatusCode::OK).await;
        let path = root.path().join("input.wav");
        let mut ids = Vec::new();
        for (model, bytes) in [(first,"abc"), (second,"abc"), (first,"abc"), (first,"def")] {
            std::fs::write(&path, bytes).unwrap();
            let args = json!({"path":path,"model":model,"format":"json"});
            let reply = crate::app::tools::chat_call("transcribe_file", &args).await.unwrap();
            let result: Value = serde_json::from_str(&reply.text).unwrap();
            assert_eq!(result["model"], model);
            assert_eq!(result["by"], "local");
            assert!(result["transcript"].as_str().unwrap().contains(bytes));
            ids.push(result["project_id"].clone());
        }
        assert_eq!(ids[0], ids[2]);
        assert_ne!(ids[0], ids[1]);
        assert_ne!(ids[0], ids[3]);
    }))).await;
}
