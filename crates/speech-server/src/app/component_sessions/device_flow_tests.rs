use super::devices::tests::{llama_lease, llama_plan, llama_studio};

#[tokio::test]
async fn stale_snapshot_cannot_confirm_after_another_device_is_planned() {
    let (root, app) = llama_studio();
    let sessions = &app.sessions;
    let first = llama_plan(sessions, "cuda-a", 10).unwrap();
    let snapshot = sessions.pin().unwrap();
    let lease = llama_lease(&snapshot).unwrap();
    lease.confirm("cuda-a", &first.generation).unwrap();

    let next = llama_plan(sessions, "cuda-b", 10).unwrap();
    assert_eq!(llama_lease(&snapshot).err().unwrap().to_string(), "selection_changed");
    assert_eq!(llama_lease(&sessions.pin().unwrap()).err().unwrap().to_string(), "busy");
    drop(lease);

    let second = llama_lease(&sessions.pin().unwrap()).unwrap();
    second.confirm("cuda-b", &next.generation).unwrap();
    drop(second);
    let reopened = super::Sessions::open(root.path());
    let status = reopened.device_status("llama").unwrap();
    assert_eq!(status.requested.confirmed.unwrap().requested_target_id, "cuda-b");
    assert!(status.running.is_empty());
    assert!(status.pending);
}

#[tokio::test]
async fn failed_second_start_rolls_back_without_changing_user_data_or_weights() {
    let (root, app) = llama_studio();
    let sessions = &app.sessions;
    let project = root.path().join("project.json");
    let voice = root.path().join("voice.wav");
    let weights = root.path().join("models/asr/primary/a/model.gguf");
    std::fs::write(&project, b"project fixture").unwrap();
    std::fs::write(&voice, b"voice fixture").unwrap();
    let hash = |path: &std::path::Path| speech_setup::sha256_file(path, &|| false).unwrap().unwrap();
    let before = [&project, &voice, &weights].map(|path| hash(path));

    let first = llama_plan(sessions, "cuda-a", 10).unwrap();
    let lease = llama_lease(&sessions.pin().unwrap()).unwrap();
    lease.confirm("cuda-a", &first.generation).unwrap();
    drop(lease);
    let next = llama_plan(sessions, "cuda-b", 10).unwrap();
    let failed = llama_lease(&sessions.pin().unwrap()).unwrap();
    assert_eq!(failed.confirm("cuda-a", &next.generation).unwrap_err().to_string(), "device_changed");
    drop(failed);
    let status = sessions.device_status("llama").unwrap();
    assert_eq!(status.requested.confirmed.unwrap().requested_target_id, "cuda-a");
    sessions.rollback_device("llama", next.revision).unwrap();
    let reopened = super::Sessions::open(root.path());
    let status = reopened.device_status("llama").unwrap();
    assert_eq!(status.requested.request.requested_target_id, "cuda-a");
    assert!(status.running.is_empty());
    assert_eq!([&project, &voice, &weights].map(|path| hash(path)), before);
}
