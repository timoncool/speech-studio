use super::*;
use serde_json::json;

#[test]
fn saved_cuda_identity_is_addressable_only_with_child_isolation() {
    let mut cards = [
        VisibleCard { id: target_id("cuda", 11), backend: "gpu", slot: 0, legacy: Some(0), supported: true },
        VisibleCard { id: target_id("cuda", 22), backend: "gpu", slot: 1, legacy: Some(1), supported: true },
    ];
    let mut selection = json!({"tts_backend":"auto", "gpu_index":"1"});
    migrate_devices(&mut selection, &cards).unwrap();
    let saved = &selection["device_selection"]["tts_backend"];
    assert_eq!(check_audio_target(saved, &cards).unwrap().unwrap().id, cards[1].id);
    assert_eq!(check_target(saved, &cards), Err("device_selection_unsupported"));
    assert_eq!(check_audio_target(saved, &cards[..1]).err(), Some("device_missing"));
    assert_eq!(check_audio_target(saved, &cards[1..]).unwrap().unwrap().slot, 1);
    cards[1].supported = false;
    assert_eq!(check_audio_target(saved, &cards).err(), Some("backend_unavailable"));
    cards[1].supported = true;
    cards[0].id = cards[1].id.clone();
    assert_eq!(check_audio_target(saved, &cards).err(), Some("identity_unknown"));
    cards[1].backend = "vulkan";
    cards[1].id = target_id("vulkan", 22);
    let vulkan = json!({"backend":"vulkan", "target":cards[1].id});
    assert_eq!(check_audio_target(&vulkan, &cards).err(), Some("device_selection_unsupported"));
}

#[test]
fn legacy_modes_are_independent_and_auto_is_not_inheritance() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    write_selection(root, &json!({
        "local_backend":"cpu", "tts_backend":"auto", "asr_backend":"cuda", "sep_backend":"vulkan",
        "gpu_index":"auto", "future":{"secret":"kept"}, "or_key":"private", "srv_key":"private",
        "higgs_model":r"C:\private\model", "CUDA_VISIBLE_DEVICES":"private"
    })).unwrap();
    let cards = [
        VisibleCard { id:target_id("cuda", 1), backend:"gpu", slot:0, legacy:Some(0), supported:true },
        VisibleCard { id:target_id("vulkan", 2), backend:"vulkan", slot:0, legacy:None, supported:true },
    ];
    migrate_library(root, &cards).unwrap();
    let original = try_load_selection(root).unwrap();
    assert_eq!(original["device_selection"]["sep_backend"]["target"], cards[1].id);
    assert_eq!(original["device_selection"]["asr_backend"]["target"], cards[0].id);
    assert_eq!(server_choice(root, "diar_backend"), "cpu");
    assert_eq!(server_choice(root, "tts_backend"), "auto");
    set_selection(root, "local_backend", "gpu").unwrap();
    assert_eq!(server_choice(root, "diar_backend"), "gpu");
    for key in ["tts_backend", "asr_backend", "sep_backend"] {
        assert_eq!(try_load_selection(root).unwrap()["device_selection"][key], original["device_selection"][key]);
    }
    let saved = try_load_selection(root).unwrap();
    assert_eq!(saved["future"], original["future"]);
    assert_eq!(saved["or_key"], "private");
    let public = redact_selection(&saved, true, false).to_string();
    for forbidden in ["private", "kept", "t1-", "CUDA_VISIBLE_DEVICES"] {
        assert!(!public.contains(forbidden));
    }
    assert!(set_selection(root, "asr_backend", "other").is_err());
    assert_eq!(try_load_selection(root).unwrap(), saved);
}

#[test]
fn failed_preset_write_is_atomic_and_unrelated_concurrent_edits_survive() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let original = json!({"or_key":"private", "asr_backend":"cpu", "tts_backend":"vulkan"});
    write_selection(root, &original).unwrap();
    std::fs::create_dir(root.join("active.json.tmp")).unwrap();
    assert!(crate::engines::presets::apply(root, "cloud").is_err());
    assert_eq!(try_load_selection(root).unwrap(), original);
    std::fs::remove_dir(root.join("active.json.tmp")).unwrap();
    std::thread::scope(|scope| {
        scope.spawn(|| crate::engines::presets::apply(root, "cloud").unwrap());
        scope.spawn(|| set_selection(root, "bench", "1").unwrap());
        scope.spawn(|| set_selection(root, "qc_asr", "0").unwrap());
    });
    let saved = try_load_selection(root).unwrap();
    assert_eq!(saved["or_key"], "private");
    assert_eq!(saved["bench"], "1");
    assert_eq!(saved["qc_asr"], "0");
    assert_eq!(saved["tts_backend"], "cpu");
    assert_eq!(saved["tts_provider"], "openrouter");
}
