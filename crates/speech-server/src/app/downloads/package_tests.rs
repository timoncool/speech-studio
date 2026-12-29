use super::*;

#[test]
fn mode_rechecks_saved_device_before_start_and_after_pause() {
    use crate::components::capabilities::targets::target_id;
    use serde_json::json;
    for pause in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        std::fs::create_dir(root.join("models")).unwrap();
        let active = root.join("models/active.json");
        let mut settings = json!({"tts_backend":"cpu","qwen_tts_quant":"Q8_0",
            "device_selection":{"tts_backend":{"backend":"cpu","target":target_id("cpu", ())}}});
        std::fs::write(&active, settings.to_string()).unwrap();
        let downloads = Downloads::open(root);
        let mut held = None;
        let job = downloads.start_with(vec![], Some("qwen-base:Q8_0".into()), |run| {
            held = Some(run);
            Ok(())
        }).unwrap();
        if pause { downloads.control(&job.id, job.attempt, "pause").unwrap(); }
        settings["device_selection"]["tts_backend"]["target"] = json!(target_id("cuda", "b"));
        std::fs::write(&active, settings.to_string()).unwrap();
        held.unwrap()();
        let reopened = Downloads::open(root);
        if pause {
            assert_eq!(reopened.control(&job.id, job.attempt, "resume").unwrap_err().code, "requirement_blocked");
            assert_eq!(reopened.active().unwrap().status, DownloadStatus::Paused);
        } else {
            assert_eq!(reopened.active().unwrap().error_code.as_deref(), Some("requirement_blocked"));
        }
        assert_eq!(std::fs::read_to_string(active).unwrap(), settings.to_string());
    }
}

#[test]
fn package_fifo_rejects_stale_digest_and_offline_missing_and_preserves_cancel() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    std::fs::create_dir(root.join("models")).unwrap();
    let sessions = crate::model_storage::sessions(root);
    let snapshot = crate::engines::profiles::packages::fixture();
    sessions.set_fixture(snapshot.clone());
    let downloads = Downloads::open(root);
    let row = packages::rows(root).unwrap().remove(0);
    let mut request = serde_json::json!({"unitId":"audio8","releaseId":"one","variant":"q8_0",
        "digest":row["digest"],"action":"install","offline":true});
    let submit = |value| downloads.package(serde_json::from_value(value).unwrap(), None);
    assert_eq!(submit(request.clone()).unwrap_err().code, "offline_missing");
    request["digest"] = "0".repeat(64).into();
    assert_eq!(submit(request.clone()).unwrap_err().code, "digest_changed");
    request["digest"] = serde_json::json!(snapshot.digest());
    request["offline"] = false.into();
    let plan = sessions.prepare(serde_json::from_value(request).unwrap()).unwrap();
    let mut held = None;
    let job = downloads.enqueue(vec![], None, None, None, Some(plan.token().unwrap()), |run| {
        held = Some(run);
        Ok(())
    }).unwrap();
    let duplicate = downloads.enqueue(vec![], None, None, None, Some(plan.token().unwrap()),
        |_| panic!("duplicate package worker")).unwrap();
    assert_eq!(duplicate, job);
    assert_eq!(downloads.begin_mutation(None).err().unwrap().code, "busy");
    downloads.control(&job.id, job.attempt, "cancel").unwrap();
    held.unwrap()();
    assert_eq!(Downloads::open(root).active().unwrap().status, DownloadStatus::Cancelled);
    assert_eq!(packages::rows(root).unwrap()[0]["downloadBytes"], 3);
}

#[test]
fn interrupted_package_cannot_resume_under_a_different_root() {
    let first = tempfile::tempdir().unwrap();
    let second = tempfile::tempdir().unwrap();
    let snapshot = crate::engines::profiles::packages::fixture();
    for root in [first.path(), second.path()] {
        std::fs::create_dir(root.join("models")).unwrap();
        crate::model_storage::sessions(root).set_fixture(snapshot.clone());
    }
    let sessions = crate::model_storage::sessions(first.path());
    let plan = sessions.prepare(crate::app::component_sessions::Request {
        unit_id: "audio8".into(), release_id: "one".into(), variant: "q8_0".into(),
        digest: snapshot.digest(), action: crate::app::component_sessions::Action::Install, offline: false,
    }).unwrap();
    let downloads = Downloads::open(first.path());
    let job = downloads.enqueue(vec![], None, None, None, Some(plan.token().unwrap()), |_| Ok(())).unwrap();
    drop(downloads);
    let state = "models/.setup-download.json";
    std::fs::copy(first.path().join(state), second.path().join(state)).unwrap();
    let restored = Downloads::open(second.path());
    let interrupted = restored.active().unwrap();
    assert_eq!(interrupted.status, DownloadStatus::Interrupted);
    let retry = restored.enqueue(interrupted.ids, None, interrupted.resume_target.clone(),
        Some((&job.id, job.attempt)), interrupted.resume_target, |_| panic!("moved root"));
    assert_eq!(retry.unwrap_err().code, "requirement_changed");
    assert_eq!(restored.snapshot().unwrap().queue.items.len(), 1);
    assert!(!second.path().join("models/active.json").exists());
}

#[test]
fn package_rejects_host_fields_and_online_import() {
    let root = tempfile::tempdir().unwrap();
    let downloads = Downloads::open(root.path());
    let mut package = serde_json::json!({"unitId":"primary","releaseId":"a","variant":"q8_0",
        "digest":"0".repeat(64),"action":"update","offline":false});
    let target = serde_json::from_value(package.clone()).unwrap();
    assert_eq!(downloads.package(target, Some(root.path())).unwrap_err().code, "invalid_request");
    package["url"] = Value::String("https://example.invalid".into());
    assert!(serde_json::from_value::<packages::Target>(package).is_err());
    assert!(downloads.snapshot().unwrap().queue.items.is_empty());
}
