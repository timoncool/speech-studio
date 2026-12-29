use super::*;
use crate::app::{component_sessions::Sessions, diagnostics::component_summary};
use serde_json::json;
use std::fs;

#[test]
fn legacy_queue_and_partial_files_survive_both_profiles_and_second_open() {
    let temp = tempfile::tempdir().unwrap();
    let library = temp.path().join("Общая библиотека");
    for (name, status, expected) in [
        ("Local AppData/Speech Studio", "downloading", DownloadStatus::Interrupted),
        ("Моя студия Portable", "paused", DownloadStatus::Paused),
    ] {
        let root = temp.path().join(name);
        fs::create_dir_all(&root).unwrap();
        let models = if status == "paused" { root.join("models") } else { library.clone() };
        fs::create_dir_all(models.join("qwen3-tts")).unwrap();
        let state = Downloads::open_in(&root, &models).inner.state_path.clone();
        fs::create_dir_all(state.parent().unwrap()).unwrap();
        let active = json!({"id":"legacy", "ids":["qwen3-tts-engine"], "status":status,
            "phase":"download","downloaded":5,"total":9,"speedBps":0,"waitingS":0,
            "parts":[{"id":"codec","done":5,"total":9}],"startedAt":12,"updatedAt":13});
        fs::write(&state, json!({"active":active}).to_string()).unwrap();
        let partial = ["part", "done"].map(|suffix| {
            let path = models.join(format!("qwen3-tts/qwen-tokenizer-12hz-Q8_0.gguf.{suffix}"));
            let bytes = format!("{name}:{suffix}");
            fs::write(&path, &bytes).unwrap();
            (path, blake3::hash(bytes.as_bytes()))
        });
        let first = Downloads::open_in(&root, &models).snapshot().unwrap();
        let job = first.active.unwrap();
        assert_eq!((job.status, job.attempt, job.downloaded, job.parts[0].done), (expected, 1, 5, 5));
        assert_eq!(first.queue.items, [job]);
        let saved = fs::read(&state).unwrap();
        let reopened = Downloads::open_in(&root, &models).snapshot().unwrap();
        assert_eq!(reopened.queue.items, first.queue.items);
        assert_eq!(reopened.queue.revision, first.queue.revision);
        assert_eq!(fs::read(state).unwrap(), saved);
        for (path, digest) in partial {
            assert_eq!(blake3::hash(&fs::read(path).unwrap()), digest);
        }
    }
}

#[test]
fn diagnostic_failure_never_copies_queue_or_channel_details() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let secret = "SENTINEL https://private.invalid/token C:/Users/name proxy voice project";
    let downloads = Downloads::open(root);
    let sessions = Sessions::open(root);
    let summary = |downloads| {
        let mut channel = crate::components::state(root);
        channel.refresh_error = Some(secret.into());
        channel.check_status = "rejected";
        let data = component_summary(&sessions, downloads, channel);
        assert_eq!(data["channelFailure"]["reason"], "rejected");
        assert_eq!(data["digest"].as_str().unwrap().len(), 64);
        assert!(data["revision"].as_u64().unwrap() > 0);
        assert!(!data.to_string().contains("SENTINEL"));
        data
    };
    let mut job = super::tests::job(DownloadStatus::Failed);
    job.phase = secret.into();
    job.error = Some(secret.into());
    job.error_code = Some(secret.into());
    job.ids = vec![secret.into()];
    lock(&downloads.inner.state).queue.record(Some(&job));
    assert_eq!(summary(&downloads)["failure"], json!({"stage":"queue","reason":"failed","action":"verify_installation"}));
    fs::create_dir_all(root.join("models")).unwrap();
    fs::write(&downloads.inner.state_path, secret).unwrap();
    assert_eq!(summary(&Downloads::open(root))["failure"]["reason"], "invalid_record");
}
