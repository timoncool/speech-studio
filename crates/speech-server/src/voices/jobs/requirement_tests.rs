use super::*;

#[test]
fn design_rechecks_quant_and_backend_inside_binding() {
    let root = tempfile::tempdir().unwrap();
    let p = VoicePaths {
        repo_root: root.path().into(), models_root: root.path().join("models"), voices_dir: root.path().join("voices"),
    };
    crate::engines::ready_binding_fixture(root.path(), "qwen-design:Q8_0", "cpu");
    #[cfg(not(target_os = "macos"))]
    crate::engines::ready_binding_fixture(root.path(), "qwen-design:Q4_K_M", "vulkan");
    let ready = crate::engines::ready_binding_fixture(root.path(), "qwen-design:Q4_K_M", "cpu");
    let prepared = prepare_design(&p, |_| Ok(vec![ready])).unwrap();
    for (quant, backend) in [
        ("Q8_0", "cpu"),
        #[cfg(not(target_os = "macos"))]
        ("Q4_K_M", "vulkan"),
    ] {
        std::fs::write(p.models_root.join("active.json"), json!({
            "qwen_tts_quant":quant, "tts_backend":backend
        }).to_string()).unwrap();
        let result: Result<(), String> = crate::engines::with_prepared(&p.repo_root, &p.models_root, &prepared, || {
            crate::engines::qwen_tts::build(&p.models_root)?;
            panic!("replacement engine must not be opened")
        });
        assert!(result.is_err());
    }
}

#[test]
fn voice_design_only_prepares_the_selected_design_and_stops_before_loading() {
    let root = tempfile::tempdir().unwrap();
    let p = VoicePaths {
        repo_root: root.path().into(), models_root: root.path().join("models"), voices_dir: root.path().join("voices"),
    };
    std::fs::create_dir_all(p.models_root.join("qwen3-tts")).unwrap();
    for quant in ["Q4_K_M", "Q8_0"] {
        std::fs::write(p.models_root.join("active.json"), json!({"tts_backend":"cpu","qwen_tts_quant":quant}).to_string()).unwrap();
        let base = crate::engines::qwen_tts::talker(&p.models_root, quant, true).unwrap();
        std::fs::write(base, b"bad").unwrap();
        let error = prepare_design(&p, |keys| {
            assert_eq!(keys, [format!("qwen-design:{quant}")]);
            Err(crate::jobs::CANCELLED.into())
        }).unwrap_err();
        assert_eq!(error, crate::jobs::CANCELLED);
        let incomplete = prepare_design(&p, |_| Ok(Vec::new())).unwrap_err();
        assert!(incomplete.contains("codec"), "{incomplete}");
        assert!(!p.voices_dir.exists());
    }
}
