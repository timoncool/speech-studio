use super::*;

#[tokio::test]
async fn mixed_submission_keeps_each_blocks_talker() {
    let root = tempfile::tempdir().unwrap();
    let models = root.path().join("models");
    std::fs::create_dir(&models).unwrap();
    std::fs::write(models.join("active.json"), br#"{"tts_backend":"cpu","qwen_tts_quant":"Q4_K_M"}"#).unwrap();
    let base = "qwen-base:Q4_K_M".to_owned();
    let custom = "qwen-custom:Q4_K_M".to_owned();
    let library = "library".to_owned();
    let preset = "preset".to_owned();
    let job = crate::app::submission_scope(None, async {
        crate::app::check_requirements(root.path(), &models, &[base.clone(), custom.clone()],
            crate::app::Readiness::Repairable).unwrap();
        crate::app::remember_blocks(&BTreeMap::from([(library.clone(), base.clone()), (preset.clone(), custom.clone())]));
        crate::app::carry_job(|()| crate::app::take_submission().unwrap().unwrap())
    }).await;
    let plans = job(());
    assert_eq!(submitted_mode(&plans, &library), Some(&base));
    assert_eq!(submitted_mode(&plans, &preset), Some(&custom));
    assert_ne!(submitted_mode(&plans, &library), Some(&custom));
}

#[tokio::test]
async fn independent_submissions_carry_their_own_targets_to_job_queue_workers() {
    let root = tempfile::tempdir().unwrap();
    let models = root.path().join("models");
    std::fs::create_dir(&models).unwrap();
    let mut jobs = Vec::new();
    for quant in ["Q4_K_M", "Q8_0"] {
        std::fs::write(models.join("active.json"), json!({"tts_backend":"cpu","qwen_tts_quant":quant}).to_string()).unwrap();
        jobs.push(crate::app::submission_scope(None, async {
            crate::app::check_requirements(root.path(), &models, &[format!("qwen-base:{quant}")],
                crate::app::Readiness::Repairable).unwrap();
            crate::app::carry_job(|()| crate::app::take_submission().unwrap().unwrap())
        }).await);
    }
    let current = jobs.pop().unwrap()(());
    assert_eq!(current[0].key, "qwen-base:Q8_0");
    let old = jobs.pop().unwrap()(());
    assert_eq!(old[0].key, "qwen-base:Q4_K_M");
    let result = crate::app::SynthesisPlan::ensure_matching(root.path(), &models, &[current[0].key.clone()], &old,
        &|_| panic!("unexpected transfer"));
    assert!(result.unwrap_err().contains("selection changed"));
}

#[test]
fn external_library_named_models_does_not_move_the_native_runtime() {
    let data = Path::new("service");
    let library = Path::new("shared/models");
    assert_eq!(tts_host::profile_for(library, Some(library), data), data);
    assert_eq!(tts_host::profile_for(library, None, data), Path::new("shared"));
}

#[test]
fn base_uses_the_verified_service_for_cold_and_worker_requests() {
    use crate::engines::{acpp, qwen_tts, ready_binding_fixture, Binding};
    let root = tempfile::tempdir().unwrap();
    let data = root.path().join("service");
    let shared = root.path().join("shared");
    let models = shared.join("models");
    let plan = ready_binding_fixture(&data, "qwen-base:Q4_K_M", "cpu");
    let build = plan.build.unwrap();
    std::fs::create_dir_all(shared.join("tools")).unwrap();
    std::fs::rename(data.join("models"), &models).unwrap();
    let binding = Binding::new(&data, &models, plan);
    let resolve = move || binding.run(|| acpp::server_root(&shared, &models, build, qwen_tts::ENGINE));
    assert_eq!(resolve().unwrap(), data);
    assert_eq!(std::thread::spawn(resolve).join().unwrap().unwrap(), data);
}

#[test]
fn embedded_profile_owns_preview_tools_even_for_an_external_library() {
    use crate::engines::tts_host::{register_profile, service_profile};
    let root = tempfile::tempdir().unwrap();
    let roots = std::sync::Arc::new((root.path().join("service"), root.path().join("shared/models")));
    register_profile(&roots);
    assert_eq!(service_profile(&roots.1).unwrap(), Some(roots.0.clone()));
}

#[test]
fn native_api_cannot_adopt_a_replaced_library_after_eviction() {
    use crate::engines::{qwen_tts, ready_binding_fixture};
    let root = tempfile::tempdir().unwrap();
    let loaded = std::sync::OnceLock::new();
    let first = ready_binding_fixture(root.path(), "qwen-design:Q4_K_M", "cpu");
    qwen_tts::check_library(&loaded, &first).unwrap();
    qwen_tts::check_library(&loaded, &first).unwrap();
    let dll = root.path().join("models/qwen3-tts").join(qwen_tts::LIBRARY);
    std::fs::rename(dll, root.path().join("old-library")).unwrap();
    let next = ready_binding_fixture(root.path(), "qwen-custom:Q4_K_M", "cpu");
    assert!(qwen_tts::check_library(&loaded, &next).unwrap_err().contains("restart"));
}

#[test]
fn a_repair_invalidates_the_same_host_key_but_unchanged_files_do_not() {
    use crate::engines::{ready_binding_fixture, Binding};
    for key in ["qwen-base:Q4_K_M", "qwen-design:Q4_K_M", "supertonic"] {
        let root = tempfile::tempdir().unwrap();
        let data = root.path();
        let models = data.join("models");
        let first = ready_binding_fixture(data, key, "cpu");
        let rel = first.parts.iter().find(|part| matches!(part.role, "codec" | "style")).unwrap().dest_rel.unwrap();
        let resident = Binding::new(data, &models, first.clone());
        assert!(!Binding::new(data, &models, first).requires_eviction(&resident));
        std::fs::rename(data.join(rel), data.join("old-pin")).unwrap();
        let repaired = ready_binding_fixture(data, key, "cpu");
        let next = Binding::new(data, &models, repaired);
        assert!(next.requires_eviction(&resident), "{key}");
        next.run(|| Ok(())).unwrap();
    }
}

#[test]
fn supertonic_defers_preview_until_the_data_root_is_known() {
    let root = tempfile::tempdir().unwrap();
    let models = root.path().join("separate/models");
    std::fs::create_dir_all(&models).unwrap();
    std::fs::write(models.join("active.json"), br#"{"tts_backend":"cpu"}"#).unwrap();
    assert!(tts_host::RenderSnapshot::capture(&models, "supertonic", Some("M1".into())).unwrap().is_none());
    let error = tts_host::supertonic(&root.path().join("profile"), &models).err().unwrap();
    assert!(error.contains("graph"), "{error}");
    assert!(!models.join(".setup-download.json").exists());
}

#[test]
fn unbound_preview_checks_the_exact_server_before_reference_work() {
    let root = tempfile::tempdir().unwrap();
    let models = root.path().join("models");
    let plan = crate::engines::ready_binding_fixture(root.path(), "qwen-base:Q4_K_M", "cpu");
    let server = plan.parts.iter().find(|p| p.role == "server").unwrap();
    let rel = server.dest_rel.unwrap();
    let path = match crate::setup::manifest().into_iter().find(|c| c.id == server.component_id).unwrap()
        .files.iter().find(|f| f.dest_rel == rel).unwrap().extract {
        speech_setup::Extract::None => root.path().join(rel),
        _ => root.path().join(format!("{rel}.json")),
    };
    std::fs::remove_file(path).unwrap();
    let error = tts_host::RenderSnapshot::capture(&models, crate::engines::qwen_tts::ENGINE, None).unwrap_err();
    assert!(error.contains("server"), "{error}");
    assert!(!models.join(".setup-download.json").exists());
}

#[test]
fn binding_rejects_same_length_replacements_after_preparation() {
    use std::io::Write;
    for role in ["codec", "talker"] {
        let root = tempfile::tempdir().unwrap();
        let models = root.path().join("models");
        let plan = crate::engines::ready_binding_fixture(root.path(), "qwen-base:Q4_K_M", "cpu");
        let part = plan.parts.iter().find(|p| p.role == role).unwrap();
        let path = root.path().join(part.dest_rel.unwrap());
        crate::engines::with_prepared(root.path(), &models, &plan, || {
            let capture = || tts_host::RenderSnapshot::capture(&models, crate::engines::qwen_tts::ENGINE, None);
            assert!(capture()?.is_some());
            let replacement = path.with_extension("replacement");
            let mut file = std::fs::File::create(&replacement).unwrap();
            file.set_len(part.bytes).unwrap();
            file.write_all(b"x").unwrap();
            drop(file);
            std::fs::remove_file(&path).unwrap();
            std::fs::rename(replacement, &path).unwrap();
            assert!(capture().is_err(), "{role}");
            Ok(())
        }).unwrap();
    }
}

#[test]
#[cfg(not(target_os = "macos"))]
fn changing_backend_between_takes_and_before_retry_stops_binding() {
    let root = tempfile::tempdir().unwrap();
    let p = SpeechPaths {
        repo_root: root.path().into(), workspace: root.path().join("workspace"),
        models_root: root.path().join("models"), voices_dir: root.path().join("voices"),
    };
    crate::engines::ready_binding_fixture(root.path(), "qwen-base:Q4_K_M", "vulkan");
    let plan = crate::engines::ready_binding_fixture(root.path(), "qwen-base:Q4_K_M", "cpu");
    let keys = [plan.key.clone()];
    let prepared = [plan];
    let calls = std::cell::Cell::new(0);
    let take = || -> Result<(), String> {
        let snapshot = tts_host::RenderSnapshot::capture(&p.models_root, crate::engines::qwen_tts::ENGINE, None)?;
        assert!(snapshot.is_some());
        calls.set(calls.get() + 1);
        Ok(())
    };
    render_prepared(&p, &keys, &prepared, || {
        take()?;
        crate::engines::models::set_selection(&p.models_root, "tts_backend", "vulkan").unwrap();
        assert!(take().is_err());
        Ok(())
    }).unwrap();
    assert!(render_prepared(&p, &keys, &prepared, take).is_err());
    assert_eq!(calls.get(), 1);
    // The fixture supplies sparse stand-ins, not valid hashes for an unbound preview.
    let next = crate::engines::ready_binding_fixture(root.path(), "qwen-base:Q4_K_M", "vulkan");
    crate::engines::with_prepared(root.path(), &p.models_root, &next, take).unwrap();
    assert_eq!(calls.get(), 2);
}

#[test]
#[cfg(not(target_os = "macos"))]
fn supertonic_allows_settings_writes_during_cold_load_and_rejects_a_changed_device() {
    use crate::engines::{models, ready_binding_fixture, supertonic::checked_load, with_prepared};
    let root = tempfile::tempdir().unwrap();
    let directory = root.path().join("models");
    let vulkan = ready_binding_fixture(root.path(), "supertonic", "vulkan");
    let cpu = ready_binding_fixture(root.path(), "supertonic", "cpu");
    let backend = cpu.build.unwrap().backend();
    with_prepared(root.path(), &directory, &cpu, || {
        checked_load(&directory, || {
            models::set_selection(&directory, "local_backend", "vulkan").unwrap();
            Ok((backend, ()))
        })?;
        assert!(checked_load(&directory, || Ok((vulkan.build.unwrap().backend(), ()))).is_err());
        assert!(checked_load(&directory, || {
            models::set_selection(&directory, "tts_backend", "vulkan").unwrap();
            Ok((backend, ()))
        }).is_err());
        Ok(())
    }).unwrap();
}

#[test]
fn enqueue_accepts_repairable_modes_while_preview_reports_missing_files() {
    let root = tempfile::tempdir().unwrap();
    let p = SpeechPaths {
        repo_root: root.path().into(), workspace: root.path().join("workspace"),
        models_root: root.path().join("models"), voices_dir: root.path().join("voices"),
    };
    std::fs::create_dir(&p.models_root).unwrap();
    std::fs::write(p.models_root.join("active.json"), br#"{"tts_backend":"cpu"}"#).unwrap();
    let mut project = SpeechProject::default();
    project.settings.lang = "en".into();
    project.settings.engine = "supertonic".into();
    project.settings.voice = Some("M1".into());
    project.chapters.push(sp::Chapter {
        id: "chapter".into(),
        blocks: vec![Block { id: "one".into(), text: "Hello".into(), ..Default::default() }],
        ..Default::default()
    });
    let scope = Scope { ids: Some(vec!["one".into()]), force: true, ..Default::default() };
    let ids = wanted(&project, &scope);
    assert_eq!(not_ready(&p, &project, &ids).unwrap().0, "model_missing");
    assert_eq!(preflight(&p, &project, &ids, &scope), None);
    project.settings.engine = "higgs".into();
    project.settings.one_voice = false;
    project.settings.voice = Some("library-voice".into());
    project.chapters[0].blocks[0].engine = Some("supertonic".into());
    let blocks = planned_blocks(&p, &project, &ids, &scope).unwrap();
    assert_eq!(preflight(&p, &project, &ids, &scope).unwrap().0, "no_voice");
    let error = prepare_modes(&p, &project, &blocks, |_| panic!("must not download")).unwrap_err();
    assert!(error.contains("library-voice"), "{error}");
    project.chapters[0].blocks[0].engine = Some("qwen3-tts".into());
    std::fs::write(p.models_root.join("active.json"), br#"{"qwen_tts_quant":"invalid"}"#).unwrap();
    let (code, error) = preflight(&p, &project, &ids, &scope).unwrap();
    assert_eq!(code, "no_voice");
    assert!(error.contains("library-voice"), "{error}");
    assert!(!p.models_root.join(".setup-download.json").exists());
}

#[test]
fn selected_blocks_share_one_preparation_before_voice_work() {
    let root = tempfile::tempdir().unwrap();
    let p = SpeechPaths {
        repo_root: root.path().into(), workspace: root.path().join("workspace"),
        models_root: root.path().join("models"), voices_dir: root.path().join("voices"),
    };
    std::fs::create_dir(&p.models_root).unwrap();
    let mut project = SpeechProject::default();
    project.settings.engine = "higgs".into();
    project.settings.one_voice = false;
    let blocks = [
        ("qwen3-tts", "Anna"), ("qwen3-tts-ru", "Anna"), ("qwen3-tts", "ryan"),
        ("supertonic", "M1"), ("qwen3-tts", "Bob"), ("qwen3-tts", ""), ("supertonic", "F1"), ("higgs", ""),
    ].into_iter().enumerate().map(|(i, (engine, voice))| Block {
        id: i.to_string(), text: if i == 5 { String::new() } else { "Hello".into() },
        engine: Some(engine.into()), voice: Some(voice.into()), hidden: i == 6, ..Default::default()
    }).collect();
    project.chapters.push(sp::Chapter { id: "chapter".into(), blocks, ..Default::default() });
    let scope = Scope { ids: Some((0..7).map(|i| i.to_string()).collect()), ..Default::default() };
    let ids = wanted(&project, &scope);
    let blocks = speech_selection(&p, &project, &ids).unwrap().render;
    assert_eq!(blocks.len(), 5);
    assert!(prepare_modes(&p, &project, &[], |_| panic!()).unwrap().is_empty());
    for quant in ["Q4_K_M", "Q8_0"] {
        std::fs::write(p.models_root.join("active.json"), json!({"tts_backend":"cpu","qwen_tts_quant":quant}).to_string()).unwrap();
        let expected = [format!("qwen-base:{quant}"), format!("qwen-base-ru:{quant}"), format!("qwen-custom:{quant}"), "supertonic".into()];
        let targets = synthesis_targets(&p, &project, &blocks).unwrap();
        assert_eq!(targets.iter().map(|p| p.key.as_str()).collect::<Vec<_>>(), expected);
        let other = if quant == "Q4_K_M" { "Q8_0" } else { "Q4_K_M" };
        crate::engines::models::set_selection(&p.models_root, "qwen_tts_quant", other).unwrap();
        let changed = prepare_modes(&p, &project, &blocks, |keys| {
            crate::app::SynthesisPlan::ensure_matching(&p.repo_root, &p.models_root, keys, &targets,
                &|_| panic!("must not start a replacement transfer"))
        }).unwrap_err();
        assert!(changed.contains("selection changed"), "{changed}");
        crate::engines::models::set_selection(&p.models_root, "qwen_tts_quant", quant).unwrap();
        assert_eq!(mode_keys(&p, &project, &blocks[2..3]), [expected[2].clone()]);
        let result = prepare_modes(&p, &project, &blocks, |keys| {
            assert_eq!(keys, expected);
            Err(crate::jobs::CANCELLED.into())
        });
        assert_eq!(result.unwrap_err(), crate::jobs::CANCELLED);
        let missing = prepare_modes(&p, &project, &blocks, |_| Ok(Vec::new())).unwrap_err();
        assert!(missing.contains("codec"), "{missing}");
        let absent = prepare_modes(&p, &project, &blocks[3..4], |_| Ok(Vec::new())).unwrap_err();
        assert!(absent.contains("style"), "{absent}");
    }
}
