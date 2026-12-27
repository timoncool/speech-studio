use super::*;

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
