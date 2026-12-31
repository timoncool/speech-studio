use super::*;

#[tokio::test]
async fn design_selection_is_carried_to_the_worker_before_any_transfer() {
    let root = tempfile::tempdir().unwrap();
    let p = VoicePaths {
        repo_root: root.path().into(), models_root: root.path().join("models"), voices_dir: root.path().join("voices"),
    };
    std::fs::create_dir(&p.models_root).unwrap();
    let active = p.models_root.join("active.json");
    std::fs::write(&active, br#"{"qwen_tts_quant":"Q4_K_M","tts_backend":"cpu"}"#).unwrap();
    let roots = std::sync::Arc::new((p.repo_root.clone(), p.models_root.clone()));
    let job = crate::app::submission_scope(Some(roots), async move {
        crate::app::carry_job(move |()| design(&p, "warm", "Hello", "en", 1, &|_| panic!("unexpected transfer")))
    }).await;
    std::fs::write(&active, br#"{"qwen_tts_quant":"Q8_0","tts_backend":"cpu"}"#).unwrap();
    let error = std::thread::spawn(move || job(())).join().unwrap().unwrap_err();
    assert!(error.contains("selection changed"), "{error}");
    assert!(!root.path().join("voices/.design").exists());
}

#[test]
fn worker_rechecks_the_resident_before_each_candidate() {
    let root = tempfile::tempdir().unwrap();
    let models = root.path().join("models");
    let plan = crate::engines::ready_binding_fixture(root.path(), "qwen-design:Q4_K_M", "cpu");
    let codec = root.path().join(plan.parts.iter().find(|p| p.role == "codec").unwrap().dest_rel.unwrap());
    let binding = crate::engines::Binding::new(root.path(), &models, plan);
    std::thread::spawn(move || {
        binding.run(|| Ok(())).unwrap();
        let replacement = codec.with_extension("other");
        std::fs::File::create(&replacement).unwrap().set_len(std::fs::metadata(&codec).unwrap().len()).unwrap();
        std::fs::remove_file(&codec).unwrap();
        std::fs::rename(replacement, codec).unwrap();
        for _ in 0..2 {
            assert!(binding.run::<()>(|| panic!("stale engine called")).is_err());
        }
    }).join().unwrap();
}

#[test]
fn design_rechecks_quant_and_backend_inside_binding() {
    crate::engines::hw::with_binding_hardware(|| {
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
    });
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
