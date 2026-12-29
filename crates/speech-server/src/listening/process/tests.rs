use super::*;
use axum::body::{to_bytes, Body};
use axum::http::Request as Http;
use axum::Router;
use std::fs;
use std::sync::{Arc, Mutex};
use tower::ServiceExt;

pub(super) const PID: &str = "recording1";
type Separator = Arc<dyn Fn(&Path, &Path) -> Result<(), String> + Send + Sync>;
static FIXTURE: Mutex<Option<(PathBuf, Separator)>> = Mutex::new(None);

pub(super) fn separator(root: &Path) -> Option<Separator> {
    FIXTURE.lock().unwrap().as_ref().filter(|(owner, _)| owner == root).map(|(_, f)| f.clone())
}

pub(super) fn fixture(root: &Path) -> (PathBuf, u64) {
    let mut project = crate::listening::ListenProject::new("Example", "source.wav", "private");
    project.duration = 1.0;
    storage::save(root, PID, &project).unwrap();
    let path = root.join(PID).join("source.wav");
    let mut wav = hound::WavWriter::create(&path, hound::WavSpec {
        channels: 2, sample_rate: 8000, bits_per_sample: 16, sample_format: hound::SampleFormat::Int,
    }).unwrap();
    for i in 0..8000i16 {
        wav.write_sample(i).unwrap();
        wav.write_sample(-i).unwrap();
    }
    wav.finalize().unwrap();
    (path, storage::snapshot(root, PID).unwrap().1)
}

fn arguments(rev: u64) -> Value {
    json!({"pid":PID,"operation":"isolate_speech","model":"roformer","rev":rev,"start":0.12508,"end":0.25004})
}

async fn call(name: &str, args: Value) -> Result<Value, String> {
    use crate::app::agent::{tools, run_for_agent, Answer};
    let tool = tools().iter().find(|tool| tool.name == name).unwrap();
    let Answer::Json(value) = run_for_agent(tool, &args).await? else { panic!("expected JSON") };
    Ok(value)
}

async fn http(router: &Router, path: &str, body: Option<Value>, status: StatusCode) -> Bytes {
    let request = if let Some(value) = body {
        Http::post(path).header("content-type", "application/json").header("host", "127.0.0.1:8797")
            .body(Body::from(value.to_string())).unwrap()
    } else {
        Http::get(path).header("host", "127.0.0.1:8797").body(Body::empty()).unwrap()
    };
    let response = router.clone().oneshot(request).await.unwrap();
    let actual = response.status();
    let bytes = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    assert_eq!(actual, status, "{path}: {bytes:?}");
    bytes
}

#[test]
fn half_open_frames_use_actual_source_length() {
    let root = tempfile::tempdir().unwrap();
    let (path, rev) = fixture(root.path());
    let mut request = Request { operation:"isolate_speech".into(), model:"roformer".into(), rev, start:0.0, end:1.0 };
    let out = root.path().join("out.wav");
    let info = request.select(PID, &path, &out).unwrap();
    assert_eq!(info.frames, 8000);
    for (start, end) in [(0.00001, 0.00002), (0.9, 1.00001)] {
        request.start = start;
        request.end = end;
        assert!(request.select(PID, &path, &out).is_err());
    }
    request.end = f64::INFINITY;
    assert!(request.validate().is_err());
    request.start = f64::NAN;
    request.end = 1.0;
    assert!(request.validate().is_err());
}

#[tokio::test]
async fn preview_only_even_if_http_adds_keep_actions() {
    if !crate::mcp::isolated_test("listening::process::tests::preview_only_even_if_http_adds_keep_actions") {
        return;
    }
    let root = tempfile::tempdir().unwrap();
    let state = AppState::new(root.path());
    let ws = &state.workspace;
    let (source, rev) = fixture(ws);
    let router = crate::build_router(state.clone());
    let file = ws.join(PID).join("project.json");
    let before = fs::read(&file).unwrap();
    let original = fs::read(&source).unwrap();
    let mut calls = Vec::new();
    for (field, value, reason) in [
        ("operation", json!(""), "only isolate_speech"),
        ("operation", json!("other"), "only isolate_speech"),
        ("operation", json!("dialogue_keep"), "only isolate_speech"),
        ("operation", json!("region_keep"), "only isolate_speech"),
        ("operation", json!("copy"), "only isolate_speech"),
        ("model", json!("custom"), "only isolate_speech"),
        ("region_keep", json!(true), "invalid preview arguments"),
        ("dialogue_keep", json!(true), "invalid preview arguments"),
        ("copy", json!(true), "invalid preview arguments"),
        ("destination", json!(root.path()), "invalid preview arguments"),
        ("extra", json!(null), "invalid preview arguments"),
        ("rev", json!(MAX_REV + 1), "invalid revision"),
        ("rev", json!("0"), "invalid preview arguments"),
        ("start", json!(-1), "invalid revision"),
        ("end", json!(0), "invalid revision"),
    ] {
        let mut args = arguments(rev);
        args[field] = value;
        let error = call("listen_process", args.clone()).await.unwrap_err();
        assert!(error.contains(reason), "{error}");
        calls.push(json!({"name":"listen_process","arguments":args}));
        args.as_object_mut().unwrap().remove("pid");
        let status = if args["operation"] == "region_keep" {
            StatusCode::FORBIDDEN
        } else {
            StatusCode::BAD_REQUEST
        };
        let response = http(&router, "/listen/recording1/process", Some(args), status).await;
        if status == StatusCode::FORBIDDEN {
            assert_eq!(serde_json::from_slice::<Value>(&response).unwrap()["error"], "window_only");
        }
    }
    let batch = call("studio_batch", json!({"calls":calls,"keep_going":true})).await.unwrap();
    let results = batch["calls"].as_array().unwrap();
    assert_eq!(results.len(), calls.len());
    for row in results {
        let error = row["error"].as_str().unwrap();
        assert!(error.contains("only isolate_speech") || error.contains("invalid preview arguments") || error.contains("invalid revision"));
    }
    let mut stale = arguments(rev + 1);
    stale.as_object_mut().unwrap().remove("pid");
    http(&router, "/listen/recording1/process", Some(stale), StatusCode::CONFLICT).await;
    assert!(state.jobs.list(None).await.is_empty());
    assert_eq!(fs::read(file).unwrap(), before);
    assert_eq!(fs::read(source).unwrap(), original);
    assert!(!root.path().join("agent-files").exists());
}

#[tokio::test]
async fn mcp_preview_audio_cancel_retry_and_owner_change() {
    if !crate::mcp::isolated_test("listening::process::tests::mcp_preview_audio_cancel_retry_and_owner_change") {
        return;
    }
    let root = tempfile::tempdir().unwrap();
    let state = AppState::new(root.path());
    let ws = &state.workspace;
    let (path, rev) = fixture(ws);
    let before = storage::snapshot(ws, PID).unwrap();
    let router = crate::build_router(state.clone());
    let snapshot = call("listen_get", json!({"pid":PID})).await.unwrap();
    assert_eq!(snapshot["_studio_rev"], rev);
    let success: Separator = Arc::new(|input, output| fs::copy(input, output).map(|_| ()).map_err(|e| e.to_string()));
    *FIXTURE.lock().unwrap() = Some((ws.clone(), success.clone()));
    let started = call("listen_process", arguments(rev)).await.unwrap();
    let job_id = started["job_id"].as_str().unwrap();
    assert_eq!(started, json!({"job_id":job_id}));
    let done = state.jobs.wait(job_id, 10).await.unwrap();
    assert_eq!(done["status"], "done", "{done}");
    let job = call("job_get", json!({"job_id":job_id,"response_format":"detailed"})).await.unwrap();
    let result = &job["result"];
    assert_eq!(result["project_id"], PID);
    assert_eq!(result["rev"], rev);
    assert_eq!(result["start"], 1001.0 / 8000.0);
    assert_eq!(result["end"], 0.25);
    assert_eq!(result["rate"], 8000);
    assert_eq!(result["tracks"], json!([{"index":0,"frames":999}]));
    assert!(!result.to_string().contains("wav"));
    let id = result["preview_id"].as_str().unwrap();
    let url = format!("/listen/{PID}/process/{id}/0");
    let bytes = http(&router, &url, None, StatusCode::OK).await;
    let audio = json!({"pid":PID,"preview_id":id,"index":0});
    let file = call("listen_process_audio", audio.clone()).await.unwrap();
    assert_eq!(file["mime"], "audio/wav");
    assert_eq!(fs::read(file["file"].as_str().unwrap()).unwrap(), bytes.as_ref());
    let mut wav = hound::WavReader::new(std::io::Cursor::new(bytes.clone())).unwrap();
    assert_eq!(wav.duration(), 999);
    assert_eq!(wav.samples::<i16>().take(2).collect::<Result<Vec<_>,_>>().unwrap(), [1001, -1001]);
    for (field, value) in [("pid",json!("recording2")),("index",json!(1)),("preview_id",json!("../source.wav")),("index",json!("0"))] {
        let mut bad = audio.clone();
        bad[field] = value;
        assert!(call("listen_process_audio", bad).await.is_err());
    }
    http(&router, &format!("/listen/{PID}/process/{id}/1"), None, StatusCode::NOT_FOUND).await;
    http(&router, &format!("/listen/other/process/{id}/0"), None, StatusCode::NOT_FOUND).await;
    http(&router, &format!("/listen/{PID}/process/..%2Fsource.wav/0"), None, StatusCode::NOT_FOUND).await;

    let (send, receive) = tokio::sync::oneshot::channel();
    let gate = Mutex::new(Some(send));
    let (release, wait) = std::sync::mpsc::channel();
    let wait = Mutex::new(wait);
    *FIXTURE.lock().unwrap() = Some((ws.clone(), Arc::new(move |input, output| {
        fs::copy(input, output).unwrap();
        gate.lock().unwrap().take().unwrap().send(output.to_owned()).unwrap();
        wait.lock().unwrap().recv_timeout(std::time::Duration::from_secs(10)).unwrap();
        Ok(())
    })));
    let running = call("listen_process", arguments(rev)).await.unwrap();
    let partial = tokio::time::timeout(std::time::Duration::from_secs(10), receive).await.unwrap().unwrap();
    let cancel = call("job_cancel", running.clone()).await.unwrap();
    assert_eq!(cancel["status"], "cancelling");
    release.send(()).unwrap();
    let cancelled = state.jobs.wait(running["job_id"].as_str().unwrap(), 10).await.unwrap();
    assert_eq!(cancelled["status"], "cancelled");
    assert!(cancelled["result"].is_null());
    assert!(!partial.exists());
    *FIXTURE.lock().unwrap() = Some((ws.clone(), success));
    let retry = call("listen_process", arguments(rev)).await.unwrap();
    let repeated = state.jobs.wait(retry["job_id"].as_str().unwrap(), 10).await.unwrap();
    assert_eq!(repeated["status"], "done");
    assert_ne!(repeated["result"]["preview_id"], id);
    assert_eq!(http(&router, &url, None, StatusCode::OK).await, bytes);
    assert_eq!(storage::snapshot(ws, PID).unwrap(), before);
    *FIXTURE.lock().unwrap() = Some((ws.clone(), Arc::new(|_, _| Err("failed: private/source.wav".into()))));
    let failed = call("listen_process", arguments(rev)).await.unwrap();
    let failed = state.jobs.wait(failed["job_id"].as_str().unwrap(), 10).await.unwrap();
    assert_eq!(failed["status"], "error");
    assert!(failed["result"].is_null());
    assert!(!failed.to_string().contains("private/source.wav"));
    assert_eq!(http(&router, &url, None, StatusCode::OK).await, bytes);
    let key = crate::listening::file_key(&path, "separate").unwrap();
    let existing = ws.join(".separate").join(key);
    fs::create_dir_all(&existing).unwrap();
    fs::write(existing.join("vocals.flac"), b"legacy").unwrap();
    let cached = http(&router, "/separate", Some(json!({"path":path})), StatusCode::OK).await;
    assert_eq!(serde_json::from_slice::<Value>(&cached).unwrap()["done"], true);
    let mut changed = fs::read(&path).unwrap();
    changed[100] ^= 1;
    fs::write(path, changed).unwrap();
    http(&router, &url, None, StatusCode::CONFLICT).await;
}
