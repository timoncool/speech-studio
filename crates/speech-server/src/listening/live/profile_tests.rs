use super::*;
use crate::engines::profiles;
use acpp_server::Mode;

fn route(engine: &str, mode: Mode) -> Value {
    let mut row = crate::components::capabilities::route(engine, "gigaam_asr",
        acpp::live_id(acpp::GIGAAM).unwrap(), "asr", mode, false);
    row["planned_backend"] = json!(if cfg!(target_os = "macos") { "metal" } else { "cpu" });
    row["installed"] = json!(true);
    row["available"] = json!(true);
    row["generation"] = json!("model-generation");
    row["files"] = json!(["private-path"]);
    row["reason"] = json!("not_running");
    row["route_id"] = json!(profiles::route_id(&row));
    row
}

#[test]
fn only_current_streaming_route_matches_and_snapshot_omits_files() {
    let rows = [route("audio.cpp", Mode::Streaming), route("other", Mode::Streaming),
        route("audio.cpp", Mode::Offline)];
    let selected = LiveProfile::route(&rows, rows[0]["route_id"].as_str().unwrap(), "asr").unwrap();
    assert_eq!(stage(selected)["generation"], "model-generation");
    assert!(!stage(selected).to_string().contains("private-path"));
    for row in &rows[1..] {
        assert!(LiveProfile::route(&rows, row["route_id"].as_str().unwrap(), "asr").is_err());
    }
    assert!(LiveProfile::route(&rows, rows[0]["route_id"].as_str().unwrap(), "turn").is_err());
    assert!(serde_json::from_value::<LiveProfile>(json!({"gate":false})).is_err());
    assert!(serde_json::from_value::<LiveProfile>(json!({"input":"offline"})).is_err());
}

#[test]
fn current_streaming_choice_is_bound_by_model_and_backend_not_label() {
    let _slot = TEST_SLOT.lock().unwrap();
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let models = root.join("models");
    std::fs::create_dir(&models).unwrap();
    std::fs::write(models.join("active.json"), br#"{"asr_backend":"cpu"}"#).unwrap();
    let rows = [route("audio.cpp", Mode::Streaming)];
    let profile: LiveProfile = serde_json::from_value(json!({"asr":rows[0]["route_id"]})).unwrap();
    let choice = validate_profile(root, &models, "ru", &profile, &rows).unwrap().unwrap();
    let mut binding = Binding::default();
    binding.recognize(&choice, rows[0]["planned_backend"].as_str().unwrap());
    start_with(root, &models, "ru", || Ok((binding, |_| Ok(std::thread::spawn(|| {}))))).unwrap();
    configure(root, &models, None, None, None, profile, &rows).unwrap();
    let active = state()["live_profile"].clone();
    assert_eq!(active["asr"]["route_id"], rows[0]["route_id"]);
    assert_eq!(active["asr"]["generation"], "model-generation");
    assert_eq!(active["asr"]["engine"], "audio.cpp");
    std::fs::write(models.join("active.json"), br#"{"asr_backend":"vulkan"}"#).unwrap();
    if cfg!(target_os = "macos") {
        let mut conflicting = rows.clone();
        conflicting[0]["planned_backend"] = json!("vulkan");
        let id = profiles::route_id(&conflicting[0]);
        conflicting[0]["route_id"] = json!(id);
        let invalid = serde_json::from_value(json!({"asr":id})).unwrap();
        assert_eq!(validate_profile(root, &models, "ru", &invalid, &conflicting).err().as_deref(), Some("backend_conflict"));
    } else {
        assert_eq!(switch(root, &models, "gigaam").unwrap_err(), "backend_conflict");
    }
    assert_eq!(state()["live_profile"], active);
    finish().unwrap();
}

#[test]
fn change_preserves_audio_and_lines_cancels_busy_gate_and_rejects_late_draft() {
    let _slot = TEST_SLOT.lock().unwrap();
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let models = root.join("models");
    let key = "live-profile-occupied";
    let held = acpp::one_at_a_time(key);
    let (ready, waiting) = channel();
    start_with(root, &models, "ru", || Ok(("first".into(), move |stop: Arc<LiveStop>| {
        Ok(std::thread::spawn(move || {
            ready.send(()).unwrap();
            assert_eq!(open_live_request(key, &stop, |_| Ok(())).unwrap_err(), crate::jobs::CANCELLED);
        }))
    }))).unwrap();
    waiting.recv_timeout(Duration::from_secs(3)).unwrap();
    let (old, audio) = with(|l| (l.stop.clone(), l.worker.as_ref().unwrap().audio.clone())).unwrap();
    audio.lock().unwrap().pending.extend([0.1, 0.2]);
    type_line("once").unwrap();
    publish_partial(&old, 1.0, "draft".into(), vec![], true);
    let first = state();
    assert_eq!(first["draft"]["text"], "draft");
    let profile = serde_json::from_value(json!({"input":"half_duplex","turn":"timer"})).unwrap();
    configure(root, &models, None, None, None, profile, &[]).unwrap();
    let active = state();
    assert_eq!(active["live_profile"]["input"], "half_duplex");
    assert_eq!(active["live_profile"]["turn"], "timer");
    assert_eq!(active["live_profile"]["lang"], "ru");
    assert_eq!(active["draft"], first["draft"]);
    let invalid = LiveProfile { asr: Some("missing".into()), ..Default::default() };
    assert!(configure(root, &models, None, None, None, invalid, &[]).is_err());
    assert!(configure(root, &models, None, first["live_profile"]["generation"].as_u64(),
        None, LiveProfile::default(), &[]).is_err());
    assert_eq!(state(), active);
    switch_with(root, &models, |_| Ok(("second".into(), |_| Ok(std::thread::spawn(|| {}))))).unwrap();
    drop(held);
    assert!(old.switched());
    let current = with(|l| l.worker.as_ref().unwrap().audio.clone()).unwrap();
    assert!(Arc::ptr_eq(&current, &audio));
    assert_eq!(current.lock().unwrap().pending, [0.1, 0.2]);
    publish_partial(&old, 1.0, "late".into(), vec![], true);
    let new = state();
    assert_ne!(active["live_profile"]["generation"], new["live_profile"]["generation"]);
    assert!(new["partial"].is_null() && new["draft"].is_null());
    assert_eq!(finish().unwrap(), [(0.0, 0.0, "once".into())]);
    assert!(finish().unwrap().is_empty());
    assert!(state()["live_profile"].is_null());
    assert!(open_live_request(key, &LiveStop::default(), |_| Ok(())).is_ok());
}
