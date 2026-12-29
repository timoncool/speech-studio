use super::*;
use axum::body::to_bytes;
use crate::speech::project as sp;
use std::fs;

fn fixture(root: &std::path::Path) -> (SpeechPaths, String) {
    let paths = SpeechPaths {
        repo_root: root.into(),
        workspace: root.join("workspace"),
        voices_dir: root.join("voices"),
        models_root: root.join("models"),
    };
    let mut project = sp::from_text("Book", "Hello.", "Narrator");
    project.settings.engine = "higgs".into();
    project.settings.lang = "en".into();
    project.settings.auto_stress = false;
    project.settings.qc.heuristics.clear();
    let blocks = &mut project.chapters[0].blocks;
    blocks[0].id = "first".into();
    blocks.push(sp::Block { id: "next".into(), text: "Next.".into(), ..blocks[0].clone() });
    let pid = sp::new_id();
    crate::speech::save(&paths.workspace, &pid, &project).unwrap();
    (paths, pid)
}

fn install(paths: &SpeechPaths) {
    for quant in ["q8_0", "q6_k"] {
        let dir = paths.models_root.join(format!("higgs-{quant}"));
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join(format!("{quant}.gguf")), b"marker").unwrap();
    }
    fs::write(paths.models_root.join("active.json"), r#"{"tts":"q8_0","tts_backend":"cpu"}"#).unwrap();
}

async fn submit(paths: &SpeechPaths, queue: &jobs::JobQueue, pid: &str) -> Value {
    let response = enqueue(paths, queue, pid.into(), json!({
        "ids":["next"], "force":true, "seed":17,
        "selection":{"tts":"q6_k","tts_backend":"vulkan"}
    })).await;
    let status = response.status();
    let value: Value = serde_json::from_slice(&to_bytes(response.into_body(), usize::MAX).await.unwrap()).unwrap();
    assert_eq!(status, StatusCode::OK, "{value}");
    value
}

async fn assert_conflict(paths: &SpeechPaths, queue: &jobs::JobQueue, pid: &str, id: &str) {
    let job = queue.wait(id, 10).await.unwrap();
    assert_eq!(job["status"], "error", "{job}");
    assert_eq!(job["error"], t!("render-model-changed"));
    assert!(!speech_jobs::voicing(pid));
    let project = crate::speech::load(&paths.workspace, pid).unwrap();
    assert!(project.blocks().all(|b| b.error.is_none() && b.takes.is_empty()));
    assert!(!paths.workspace.join(pid).join("takes").exists());
}

#[tokio::test]
async fn malformed_dictionary_keeps_the_parse_error_without_exposing_the_root() {
    let root = tempfile::tempdir().unwrap();
    let (paths, pid) = fixture(root.path());
    let path = crate::text::pron_dict::global_path(&paths.repo_root);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(&path, "{").unwrap();
    let queue = jobs::JobQueue::new();
    let response = enqueue(&paths, &queue, pid, json!({})).await;
    assert_eq!(response.status(), StatusCode::CONFLICT);
    let body: Value = serde_json::from_slice(&to_bytes(response.into_body(), usize::MAX).await.unwrap()).unwrap();
    assert_eq!(body["error"], "dictionary_error");
    let detail = body["detail"].as_str().unwrap();
    assert!(detail.contains("pronunciation.json") && detail.contains("EOF"), "{detail}");
    assert!(!detail.contains(&root.path().display().to_string()));
    assert!(queue.list(None).await.is_empty());
}

#[tokio::test]
async fn new_job_keeps_the_server_quant_until_dispatch() {
    run_pending("q6_k", "cpu").await;
}

#[tokio::test]
async fn new_job_keeps_the_server_backend_until_dispatch() {
    run_pending("q8_0", "vulkan").await;
}

#[tokio::test]
async fn new_job_rejects_a_switch_to_the_client_supplied_selection() {
    run_pending("q6_k", "vulkan").await;
}

async fn run_pending(quant: &str, backend: &str) {
    let _language = crate::i18n::test_language("en");
    let root = tempfile::tempdir().unwrap();
    let (paths, pid) = fixture(root.path());
    install(&paths);
    let queue = jobs::JobQueue::new();
    let (started, ready) = tokio::sync::oneshot::channel();
    let (release, waiting) = std::sync::mpsc::channel();
    queue.enqueue(jobs::JobMeta::new(jobs::JobKind::Synth, None), Box::new(move |_| {
        started.send(()).unwrap();
        waiting.recv_timeout(std::time::Duration::from_secs(10)).unwrap();
        Ok(Value::Null)
    })).await.unwrap();
    ready.await.unwrap();
    let response = submit(&paths, &queue, &pid).await;
    assert!(response.get("queued").is_none());
    let active = json!({"tts": quant, "tts_backend": backend});
    fs::write(paths.models_root.join("active.json"), active.to_string()).unwrap();
    release.send(()).unwrap();
    assert_conflict(&paths, &queue, &pid, response["job_id"].as_str().unwrap()).await;
}

#[tokio::test]
async fn appended_request_checks_its_backend_when_the_running_scope_finishes() {
    run_appended(false).await;
}

#[tokio::test]
async fn later_voice_failure_does_not_hide_an_earlier_conflict() {
    run_appended(true).await;
}

async fn run_appended(later_failure: bool) {
    let _language = crate::i18n::test_language("en");
    let root = tempfile::tempdir().unwrap();
    let (paths, pid) = fixture(root.path());
    let queue = jobs::JobQueue::new();
    let (started, ready) = tokio::sync::oneshot::channel();
    let (release, waiting) = std::sync::mpsc::channel();
    let p = paths.clone();
    let project_id = pid.clone();
    let id = queue.enqueue(jobs::JobMeta::new(jobs::JobKind::Synth, Some(&pid)), Box::new(move |_| {
        let started = std::cell::Cell::new(Some(started));
        let first = Scope { ids: Some(vec!["first".into()]), ..Default::default() };
        speech_jobs::synth(&p, &project_id, first, Vec::new().into(), &|event| {
            assert_eq!(event["stage"], "speech_synth");
            started.take().unwrap().send(()).unwrap();
            waiting.recv_timeout(std::time::Duration::from_secs(10)).unwrap();
            crate::speech::edit(&p.workspace, &project_id, |project| project.block_mut("first").unwrap().hidden = true).unwrap();
        })
    })).await.unwrap();
    ready.await.unwrap();
    install(&paths);
    assert_eq!(submit(&paths, &queue, &pid).await, json!({"job_id":id, "queued":1}));
    let public = serde_json::to_value(speech_jobs::queue_of(&pid)).unwrap();
    assert_eq!(public[0]["scope"], json!({"ids":["next"], "from":null, "force":true, "seed":17}));
    if later_failure {
        fs::write(paths.models_root.join("active.json"), r#"{"tts":"q6_k","tts_backend":"cpu"}"#).unwrap();
        assert_eq!(submit(&paths, &queue, &pid).await, json!({"job_id":id, "queued":2}));
        crate::speech::edit(&paths.workspace, &pid, |project| {
            project.settings.voice = Some("DeletedNarrator".into());
        }).unwrap();
        release.send(()).unwrap();
        let job = queue.wait(&id, 10).await.unwrap();
        assert_eq!(job["status"], "error", "{job}");
        let message = job["error"].as_str().unwrap();
        assert!(message.contains(&t!("render-model-changed")), "{message}");
        assert!(message.contains("DeletedNarrator"), "{message}");
        assert!(!speech_jobs::voicing(&pid));
        assert!(!paths.workspace.join(&pid).join("takes").exists());
    } else {
        fs::write(paths.models_root.join("active.json"), r#"{"tts":"q8_0","tts_backend":"vulkan"}"#).unwrap();
        release.send(()).unwrap();
        assert_conflict(&paths, &queue, &pid, &id).await;
    }
}

#[tokio::test]
async fn a_missing_project_is_refused_before_aloud_or_queue_work() {
    let root = tempfile::tempdir().unwrap();
    let paths = SpeechPaths {
        repo_root: root.path().into(),
        workspace: root.path().join("workspace"),
        voices_dir: root.path().join("voices"),
        models_root: root.path().join("models"),
    };
    let queue = jobs::JobQueue::new();
    let response = enqueue(&paths, &queue, "absent".into(), json!({"aloud":true,"ids":["block"]})).await;
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
    let value: Value = serde_json::from_slice(&to_bytes(response.into_body(), usize::MAX).await.unwrap()).unwrap();
    assert_eq!(value["error"], "no_project");
    assert!(!value["detail"].as_str().unwrap().is_empty());
    assert!(queue.list(None).await.is_empty());
    assert!(!paths.workspace.exists());
}
