use super::*;
use super::tests::{fixture, PID};
use std::fs;
use std::sync::{Arc, Mutex};

static TEST_ROOT: Mutex<Option<PathBuf>> = Mutex::new(None);

pub(super) fn separator(root: &Path) -> Option<Arc<dyn Fn(&Path, &Path) -> Result<(), String> + Send + Sync>> {
    if TEST_ROOT.lock().unwrap().as_deref() != Some(root) {
        return None;
    }
    Some(Arc::new(|input, track| fs::copy(input, track).map(|_| ()).map_err(|e| e.to_string())))
}

fn request(rev: u64) -> Value {
    json!({"operation":"isolate_speech","model":"roformer","rev":rev,"start":0.25,"end":0.75})
}

#[tokio::test]
async fn closed_dispatch_precedes_enqueue_and_isolation_uses_the_selected_frames() {
    let root = tempfile::tempdir().unwrap();
    let state = AppState::new(root.path());
    let ws = &state.workspace;
    let (_, rev) = fixture(ws);
    let post = |body: Value| process(State(state.clone()), AxPath(PID.into()), HeaderMap::new(), body.to_string().into());
    for (key, value, status) in [
        ("operation", json!("unknown"), StatusCode::BAD_REQUEST),
        ("operation", json!("region_keep"), StatusCode::FORBIDDEN),
        ("operation", json!("dialogue_keep"), StatusCode::BAD_REQUEST),
        ("model", json!("other"), StatusCode::BAD_REQUEST),
        ("profile", json!("sidon"), StatusCode::BAD_REQUEST),
        ("region_keep", json!(true), StatusCode::BAD_REQUEST),
        ("rev", json!(rev + 1), StatusCode::CONFLICT),
    ] {
        let mut body = request(rev);
        body[key] = value;
        assert_eq!(post(body).await.status(), status);
    }
    assert!(state.jobs.list(None).await.is_empty());
    *TEST_ROOT.lock().unwrap() = Some(ws.clone());
    let response = post(request(rev)).await;
    assert_eq!(response.status(), StatusCode::OK);
    let bytes = axum::body::to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let job: Value = serde_json::from_slice(&bytes).unwrap();
    let done = state.jobs.wait(job["job_id"].as_str().unwrap(), 10).await.unwrap();
    *TEST_ROOT.lock().unwrap() = None;
    let result = &done["result"];
    assert_eq!(result["tracks"], json!([{"index":0,"frames":4000}]), "{done}");
    let id = result["preview_id"].as_str().unwrap();
    assert!(preview::resolve(ws, "recording2", id, rev).is_err());
    assert_eq!(preview::resolve(ws, PID, id, rev).unwrap().info.rev, rev);
    let (project, _) = storage::snapshot(ws, PID).unwrap();
    storage::save_exact(ws, PID, rev, &project).unwrap();
    let audio = process_audio(State(state), AxPath((PID.into(), id.into(), 0))).await;
    assert_eq!(audio.status(), StatusCode::CONFLICT);
}

#[tokio::test]
async fn agent_batch_cannot_promote_a_preview_to_a_write() {
    use crate::app::agent::{tools, run_for_agent, Answer};
    if !crate::mcp::isolated_test("listening::process::slot_tests::agent_batch_cannot_promote_a_preview_to_a_write") {
        return;
    }
    let mut calls = Vec::new();
    for (key, value) in [
        ("operation", json!("region_keep")), ("operation", json!("dialogue_keep")),
        ("operation", json!("beat")), ("model", json!("foreign")), ("keep", json!(true)),
    ] {
        let mut args = request(1);
        args["pid"] = json!(PID);
        args[key] = value;
        calls.push(json!({"name":"listen_process","arguments":args}));
    }
    let batch = tools().iter().find(|tool| tool.name == "studio_batch").unwrap();
    let args = json!({"calls":calls,"keep_going":true});
    let Answer::Json(answer) = run_for_agent(batch, &args).await.unwrap() else { panic!() };
    let rows = answer["calls"].as_array().unwrap();
    assert_eq!(rows.len(), calls.len());
    for row in rows {
        let error = row["error"].as_str().unwrap();
        assert!(error.contains("only isolate_speech") || error.contains("invalid preview arguments"));
    }
}

#[tokio::test]
async fn markers_share_the_lease_but_never_supply_a_track_or_copy() {
    let root = tempfile::tempdir().unwrap();
    let state = AppState::new(root.path());
    let ws = &state.workspace;
    let (path, rev) = fixture(ws);
    let work = tempfile::tempdir().unwrap();
    let request: Request = serde_json::from_value(request(rev)).unwrap();
    let selected = work.path().join("selected.wav");
    let mut info = request.select(PID, &path, &selected).unwrap();
    info.operation = "beat".into();
    let capture = || preview::Source::capture(ws, PID, rev, info.end).unwrap();
    let directory = || tempfile::tempdir().unwrap();
    assert_eq!(preview::publish(capture(), info.clone(), directory(), 0).unwrap_err(), "empty preview");
    for frames in [vec![], vec![4000], vec![1, 1], vec![2, 1]] {
        assert_eq!(preview::publish_output(capture(), info.clone(), directory(), preview::Output::Markers(frames))
            .unwrap_err(), "invalid preview markers");
    }
    let tracks = directory();
    fs::copy(selected, tracks.path().join("0.wav")).unwrap();
    fs::copy(path, tracks.path().join("1.wav")).unwrap();
    assert_eq!(preview::publish(capture(), info.clone(), tracks, 2).unwrap_err(), "preview dimensions mismatch");
    let source = capture();
    let staging = directory();
    let dir = staging.path().to_owned();
    let meta = jobs::JobMeta::new(jobs::JobKind::Separate, Some(PID));
    let job = state.jobs.enqueue(meta, Box::new(move |_| {
        preview::publish_output(source, info, staging, preview::Output::Markers(vec![0, 3999]))
    })).await.unwrap();
    let done = state.jobs.wait(&job, 10).await.unwrap();
    let result = &done["result"];
    assert_eq!(result["tracks"], json!([]), "{done}");
    assert_eq!(result["markers"], json!([0, 3999]));
    let id = result["preview_id"].as_str().unwrap();
    let lease = preview::resolve(ws, PID, id, rev).unwrap();
    assert!(lease.tracks.is_empty());
    assert_eq!(fs::read_dir(dir).unwrap().count(), 0);
    assert_eq!(result["expires_at_ms"], lease.info.expires_at_ms);
    assert!(region_lease(ws, PID, id, rev, "beat").is_err());
    let response = process_audio(State(state.clone()), AxPath((PID.into(), id.into(), 0))).await;
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
    assert_eq!(storage::snapshot(ws, PID).unwrap().1, rev);
}
