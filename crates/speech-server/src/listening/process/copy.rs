use super::{joined, preview, refuse, storage, AppState, AxPath, Bytes, IntoResponse, Json, Path,
    Response, State, StatusCode, Value, MAX_REV, PROJECT_CHANGED};
use crate::listening::ListenProject;
use serde_json::json;
use std::fs;

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct CopyRequest {
    rev: u64,
}

pub(crate) async fn process_copy(
    State(state): State<AppState>, AxPath((pid, id)): AxPath<(String, String)>, body: Bytes,
) -> Response {
    let rev = match serde_json::from_slice::<CopyRequest>(&body) {
        Ok(request) if body.iter().find(|b| !b.is_ascii_whitespace()) == Some(&b'{') && request.rev <= MAX_REV => request.rev,
        _ => return refuse(StatusCode::BAD_REQUEST, "bad_request", "Expected revision"),
    };
    // Dropping the request must also stop a detached blocking worker before publication.
    let (sender, receiver) = tokio::sync::oneshot::channel::<()>();
    let result = joined(tokio::task::spawn_blocking(move || {
        publish(&state.workspace, &pid, &id, rev, || sender.is_closed(), |_| Ok(()))
    }).await);
    drop(receiver);
    match result {
        Ok(Ok(value)) => Json(value).into_response(),
        Ok(Err(e)) if e.starts_with(PROJECT_CHANGED) => refuse(StatusCode::CONFLICT, PROJECT_CHANGED, PROJECT_CHANGED),
        Ok(Err(e)) if e == preview::EXPIRED => refuse(StatusCode::GONE, preview::EXPIRED, e),
        Ok(Err(e)) if e == "preview_not_found" => refuse(StatusCode::NOT_FOUND, "preview_not_found", e),
        Ok(Err(e)) if matches!(e.as_str(), "invalid_preview" | "single track required") =>
            refuse(StatusCode::BAD_REQUEST, "invalid_preview", e),
        Ok(Err(e)) => {
            tracing::warn!("Listening copy: {e}");
            refuse(StatusCode::INTERNAL_SERVER_ERROR, "copy_failed", "Could not publish preview")
        }
        Err(response) => response,
    }
}

fn publish(
    root: &Path, pid: &str, id: &str, rev: u64, cancelled: impl FnOnce() -> bool,
    before_export: impl FnOnce(&Path) -> Result<(), String>,
) -> Result<Value, String> {
    let lease = preview::resolve(root, pid, id, rev)?;
    let info = &lease.info;
    if lease.tracks.len() != 1 || !matches!(info.operation.as_str(), "isolate_speech" | "sidon" | "overtone" | "deformer")
        || !info.start.is_finite() || info.start < 0.0 || !info.end.is_finite() || info.end <= info.start
        || ((info.end - info.start) * info.rate as f64 - info.frames as f64).abs() > 0.5
    {
        return Err("invalid_preview".into());
    }
    let project_id = crate::platform::ids::new_id();
    let target = root.join(&project_id);
    let staging = tempfile::Builder::new().prefix(".listen-copy-").tempdir_in(root).map_err(|e| e.to_string())?;
    let dir = staging.path().join(&project_id);
    let exports = dir.join("exports");
    fs::create_dir_all(&exports).map_err(|e| e.to_string())?;
    let source = dir.join("source.wav");
    let file = fs::File::create_new(&source).map_err(|e| e.to_string())?;
    let digest = lease.write_single(&file)?;
    file.sync_all().map_err(|e| e.to_string())?;
    drop(file);
    {
        let mut reader = hound::WavReader::open(&source).map_err(|_| "invalid_preview")?;
        let spec = reader.spec();
        if !matches!(spec.channels, 1 | 2) || spec.sample_rate != info.rate || reader.duration() != info.frames {
            return Err("invalid_preview".into());
        }
        match spec.sample_format {
            hound::SampleFormat::Float => reader.samples::<f32>().try_for_each(|sample| {
                if sample.map_err(|_| "invalid_preview")?.is_finite() { Ok(()) } else { Err("invalid_preview") }
            })?,
            hound::SampleFormat::Int => reader.samples::<i32>().try_for_each(|sample| sample.map(|_| ()).map_err(|_| "invalid_preview"))?,
        }
    }
    let export_file = format!("processed-{digest}.wav");
    let export = exports.join(&export_file);
    before_export(&export)?;
    let output = fs::File::create_new(export).map_err(|e| e.to_string())?;
    if lease.write_single(&output)? != digest {
        return Err("invalid_preview".into());
    }
    output.sync_all().map_err(|e| e.to_string())?;
    drop(output);
    let origin = format!("listen-copy:v1:{project_id}:{pid}:{rev}:{}:{}:{export_file}", info.start, info.end);
    let mut project = ListenProject::new(&format!("{} · {}", storage::load(root, pid)?.name, info.operation), "source.wav", &origin);
    project.duration = info.frames as f64 / info.rate as f64;
    storage::save_exact(staging.path(), &project_id, 0, &project)?;
    preview::resolve(root, pid, id, rev)?;
    AppState::publish_at_revision(&root.join(pid), rev, || {
        if target.try_exists().map_err(|e| e.to_string())? {
            return Err("project already exists".into());
        }
        lease.check_live(id)?;
        if cancelled() {
            return Err(crate::jobs::CANCELLED.into());
        }
        fs::rename(dir, target).map_err(|e| e.to_string())
    })?;
    Ok(json!({"project_id":project_id,"export_file":export_file}))
}

#[cfg(test)]
mod tests {
    use super::*;
    use super::super::tests::{fixture, PID};
    use crate::jobs;
    use axum::body::{to_bytes, Body};
    use axum::http::Request;
    use tower::ServiceExt;

    async fn render(root: &Path, rev: u64, count: usize, truncated: bool) -> (String, Vec<u8>) {
        let source = preview::Source::capture(root, PID, rev, 0.75).unwrap();
        let directory = tempfile::tempdir().unwrap();
        let track = directory.path().join("0.wav");
        let info = super::super::Request {
            operation: "isolate_speech".into(), model: "roformer".into(), rev, start: 0.25, end: 0.75,
        }.select(PID, &source.path, &track).unwrap();
        if truncated {
            fs::OpenOptions::new().write(true).open(&track).unwrap().set_len(100).unwrap();
        }
        if count == 2 {
            fs::copy(&track, directory.path().join("1.wav")).unwrap();
        }
        let bytes = fs::read(track).unwrap();
        let queue = jobs::JobQueue::new();
        let meta = jobs::JobMeta::new(jobs::JobKind::Separate, Some(PID));
        let job = queue.enqueue(meta, Box::new(move |_| preview::publish(source, info, directory, count))).await.unwrap();
        let result = queue.wait(&job, 10).await.unwrap();
        (result["result"]["preview_id"].as_str().unwrap().to_owned(), bytes)
    }

    #[tokio::test]
    async fn failed_publication_removes_staging() {
        let root = tempfile::tempdir().unwrap();
        let ws = root.path();
        let (_, rev) = fixture(ws);
        let entries = || fs::read_dir(ws).unwrap().map(|e| e.unwrap().file_name()).collect::<std::collections::BTreeSet<_>>();
        let before = entries();
        for (count, truncated) in [(2, false), (1, true)] {
            let (id, _) = render(ws, rev, count, truncated).await;
            assert_eq!(publish(ws, PID, &id, rev, || false, |_| Ok(())).unwrap_err(), "invalid_preview");
            assert_eq!(entries(), before);
        }
        let (id, _) = render(ws, rev, 1, false).await;
        assert!(publish(ws, PID, &id, rev, || false, |path| {
            fs::create_dir(path).unwrap();
            Ok(())
        }).is_err());
        assert_eq!(entries(), before);
        assert_eq!(publish(ws, PID, &id, rev, || true, |_| Ok(())).unwrap_err(), jobs::CANCELLED);
        assert_eq!(entries(), before);
        assert_eq!(publish(ws, PID, &id, rev, || false, |_| {
            preview::revoke(&id);
            Ok(())
        }).unwrap_err(), preview::EXPIRED);
        assert_eq!(entries(), before);
        let (id, _) = render(ws, rev, 1, false).await;
        assert_eq!(publish(ws, PID, &id, rev, || false, |_| {
            let mut edited = storage::load(ws, PID).unwrap();
            edited.name = "local".into();
            storage::save(ws, PID, &edited).unwrap();
            Ok(())
        }).unwrap_err(), PROJECT_CHANGED);
        assert_eq!(storage::load(ws, PID).unwrap().name, "local");
        assert_eq!(entries(), before);
    }

    #[tokio::test]
    async fn mcp_copy_and_export() {
        use crate::app::agent::{tools, run_for_agent, Answer};
        if !crate::mcp::isolated_test("listening::process::copy::tests::mcp_copy_and_export") {
            return;
        }
        let root = tempfile::tempdir().unwrap();
        let state = AppState::new(root.path());
        let ws = &state.workspace;
        let (source, _) = fixture(ws);
        let mut project = storage::load(ws, PID).unwrap();
        project.lines.push(crate::listening::Line { text: "local".into(), ..Default::default() });
        project.key = "original".into();
        project.recognition_generation = 3;
        storage::save(ws, PID, &project).unwrap();
        let before = storage::snapshot(ws, PID).unwrap();
        let rev = before.1;
        let original = fs::read(&source).unwrap();
        let document = ws.join(PID).join("project.json");
        let saved = fs::read(&document).unwrap();
        let (id, expected) = render(ws, rev, 1, false).await;
        let router = crate::build_router(state.clone());
        let journal = state.repo_root.join("journal.jsonl");
        let events = || {
            if !journal.try_exists().unwrap() { return 0; }
            fs::read_to_string(&journal).unwrap().lines().filter(|line| {
                let event: Value = serde_json::from_str(line).unwrap();
                event["source"] == "agent" && event["kind"] == "listening" && event["verb"] == "create"
            }).count()
        };
        let args = json!({"pid":PID,"preview_id":id,"rev":rev});
        let denied = Request::post("/mcp?profile=live").header("host","localhost").header("content-type","application/json")
            .body(Body::from(json!({"jsonrpc":"2.0","id":1,"method":"tools/call",
                "params":{"name":"listen_process_copy","arguments":args}}).to_string())).unwrap();
        let response = router.clone().oneshot(denied).await.unwrap();
        let reply: Value = serde_json::from_slice(&to_bytes(response.into_body(), usize::MAX).await.unwrap()).unwrap();
        assert_eq!(reply["error"]["code"], -32602);
        let post = |pid: &str, body: Value| {
            let request = Request::post(format!("/listen/{pid}/process/{id}/copy")).header("host","localhost")
                .header("content-type","application/json").body(Body::from(body.to_string())).unwrap();
            router.clone().oneshot(request)
        };
        assert_eq!(post("other", json!({"rev":rev})).await.unwrap().status(), StatusCode::NOT_FOUND);
        assert_eq!(post(PID, json!({"rev":rev,"path":"x"})).await.unwrap().status(), StatusCode::BAD_REQUEST);
        assert_eq!(post(PID, json!({"rev":rev+1})).await.unwrap().status(), StatusCode::CONFLICT);
        let tool = tools().iter().find(|tool| tool.name == "listen_process_copy").unwrap();
        let mut stale = args.clone();
        stale["rev"] = json!(rev+1);
        assert!(run_for_agent(tool, &stale).await.is_err());
        assert_eq!(events(), 0);
        let Answer::Json(value) = run_for_agent(tool, &args).await.unwrap() else { panic!("expected copy") };
        assert_eq!(events(), 1);
        preview::revoke(&id);
        assert_eq!(post(PID, json!({"rev":rev})).await.unwrap().status(), StatusCode::GONE);
        assert!(run_for_agent(tool, &args).await.is_err());
        assert_eq!(events(), 1);
        let new_pid = value["project_id"].as_str().unwrap();
        let file = value["export_file"].as_str().unwrap();
        assert_ne!(PID, new_pid);
        let copy = storage::load(ws, new_pid).unwrap();
        assert_eq!(copy.origin, format!("listen-copy:v1:{new_pid}:{PID}:{rev}:0.25:0.75:{file}"));
        assert_eq!(copy.duration, 0.5);
        assert!(copy.lines.is_empty() && copy.made.is_none() && copy.key.is_empty() && copy.recognition_generation == 0);
        let audio = ws.join(new_pid).join(&copy.source);
        assert_eq!(fs::read(&audio).unwrap(), expected);
        let request = Request::get(format!("/projects/{new_pid}/exports/{file}")).header("host","localhost")
            .body(Body::empty()).unwrap();
        let response = router.oneshot(request).await.unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let bytes = to_bytes(response.into_body(), usize::MAX).await.unwrap();
        assert_eq!(bytes.as_ref(), expected.as_slice());
        let reader = hound::WavReader::new(std::io::Cursor::new(bytes)).unwrap();
        assert_eq!((reader.spec().sample_rate, reader.spec().channels, reader.duration()), (8000, 2, 4000));
        fs::write(ws.join(new_pid).join("exports").join(file), b"replaced").unwrap();
        assert_eq!(fs::read(audio).unwrap(), expected);
        assert_eq!(storage::snapshot(ws, PID).unwrap(), before);
        assert_eq!(fs::read(document).unwrap(), saved);
        assert_eq!(fs::read(source).unwrap(), original);
    }
}
