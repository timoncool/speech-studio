use super::*;

fn submission_fixture(root: &Path) -> (SpeechPaths, SpeechProject) {
    let paths = SpeechPaths {
        repo_root: root.into(), workspace: root.join("workspace"),
        models_root: root.join("models"), voices_dir: root.join("voices"),
    };
    std::fs::create_dir(&paths.models_root).unwrap();
    std::fs::write(paths.models_root.join("active.json"), br#"{"tts_backend":"cpu","qwen_tts_quant":"Q4_K_M"}"#).unwrap();
    let mut project = SpeechProject::default();
    project.settings.lang = "en".into();
    project.settings.engine = "qwen3-tts".into();
    project.settings.one_voice = false;
    project.settings.auto_stress = false;
    project.chapters.push(sp::Chapter {
        id: "chapter".into(),
        blocks: vec![
            Block { id: "library".into(), voice: Some("Anna".into()), text: "Hello".into(), ..Default::default() },
            Block { id: "preset".into(), voice: Some("ryan".into()), text: "Goodbye".into(), ..Default::default() },
        ],
        ..Default::default()
    });
    (paths, project)
}

#[test]
fn mixed_submission_keeps_each_blocks_talker() {
    let root = tempfile::tempdir().unwrap();
    let (paths, project) = submission_fixture(root.path());
    let base = "qwen-base:Q4_K_M".to_owned();
    let custom = "qwen-custom:Q4_K_M".to_owned();
    let library = "library".to_owned();
    let preset = "preset".to_owned();
    let blocks = speech_selection(&paths, &project, &[library.clone(), preset.clone()]).unwrap().render;
    let plans = synthesis_targets(&paths, &project, &blocks).unwrap();
    assert_eq!(submitted_mode(&plans, &library), Some(&base));
    assert_eq!(submitted_mode(&plans, &preset), Some(&custom));
    assert_ne!(submitted_mode(&plans, &library), Some(&custom));
}

#[test]
fn independent_submissions_keep_their_own_targets() {
    let root = tempfile::tempdir().unwrap();
    let (paths, project) = submission_fixture(root.path());
    let blocks = speech_selection(&paths, &project, &["library".into()]).unwrap().render;
    let old = synthesis_targets(&paths, &project, &blocks).unwrap();
    crate::engines::models::set_selection(&paths.models_root, "qwen_tts_quant", "Q8_0").unwrap();
    let current = synthesis_targets(&paths, &project, &blocks).unwrap();
    assert_eq!(current[0].key, "qwen-base:Q8_0");
    assert_eq!(old[0].key, "qwen-base:Q4_K_M");
    let result = crate::app::SynthesisPlan::ensure_matching(root.path(), &paths.models_root, &[current[0].key.clone()], &old,
        &|_| panic!("unexpected transfer"));
    assert!(result.unwrap_err().contains("selection changed"));
}

async fn deferred_preset(paths: &SpeechPaths, queue: &crate::jobs::JobQueue, pid: &str) -> Value {
    let (paths, queue, pid) = (paths.clone(), queue.clone(), pid.to_owned());
    let response = tokio::spawn(async move {
        crate::speech::synthesis::enqueue(&paths, &queue, pid, json!({"ids":["preset"], "seed":42})).await
    }).await.unwrap();
    let status = response.status();
    let body: Value = serde_json::from_slice(&axum::body::to_bytes(response.into_body(), usize::MAX).await.unwrap()).unwrap();
    assert!(status.is_success(), "{body}");
    body
}

#[tokio::test]
async fn independent_submissions_carry_their_own_targets_to_job_queue_workers() {
    use crate::jobs::{JobKind, JobMeta, JobQueue};
    let root = tempfile::tempdir().unwrap();
    let (paths, project) = submission_fixture(root.path());
    let old = sp::new_id();
    let current = sp::new_id();
    for pid in [&old, &current] {
        crate::speech::save(&paths.workspace, pid, &project).unwrap();
    }
    let queue = JobQueue::new();
    let (release, gate) = std::sync::mpsc::channel();
    queue.enqueue(JobMeta::new(JobKind::Synth, None), Box::new(move |_| {
        gate.recv().unwrap();
        Ok(Value::Null)
    })).await.unwrap();
    let first = deferred_preset(&paths, &queue, &old).await;
    crate::engines::models::set_selection(&paths.models_root, "qwen_tts_quant", "Q8_0").unwrap();
    let second = deferred_preset(&paths, &queue, &current).await;
    assert_ne!(first["job_id"], second["job_id"]);
    // Only the still-current submission may reach the storage writer.
    let _no_transfer = crate::model_storage::reserve(root.path()).unwrap();
    let busy = crate::model_storage::writer(root.path()).unwrap_err().detail;
    release.send(()).unwrap();
    for (pid, response, expected) in [(old, first, t!("render-model-changed")), (current, second, busy)] {
        assert!(response.get("queued").is_none());
        let job = queue.wait(response["job_id"].as_str().unwrap(), 10).await.unwrap();
        assert_eq!(job["status"], "error");
        assert_eq!(job["error"], expected);
        assert!(!takes_dir(&paths, &pid).exists());
    }
}

#[tokio::test]
async fn active_project_dequeues_each_scope_with_its_own_snapshot() {
    for final_quant in ["Q4_K_M", "Q8_0"] {
        run_active_project(final_quant).await;
    }
}

async fn run_active_project(final_quant: &str) {
    use crate::jobs::{JobKind, JobMeta, JobQueue};
    let root = tempfile::tempdir().unwrap();
    let (paths, mut project) = submission_fixture(root.path());
    let first = project.block_mut("library").unwrap();
    first.engine = Some("higgs".into());
    first.voice = None;
    let pid = sp::new_id();
    crate::speech::save(&paths.workspace, &pid, &project).unwrap();
    let queue = JobQueue::new();
    let (started, running) = tokio::sync::oneshot::channel();
    let (release, gate) = std::sync::mpsc::channel();
    let (worker, id) = (paths.clone(), pid.clone());
    let (job_id, done) = queue.enqueue_awaitable(JobMeta::new(JobKind::Synth, Some(&pid)), Box::new(move |_| {
        let scope = Scope { ids: Some(vec!["library".into()]), ..Default::default() };
        let started = std::cell::Cell::new(Some(started));
        synth(&worker, &id, scope, Vec::new().into(), &|event| {
            assert_eq!(event["stage"], "speech_synth");
            started.take().unwrap().send(()).unwrap();
            gate.recv().unwrap();
        })
    })).await.unwrap();
    running.await.unwrap();
    let first = deferred_preset(&paths, &queue, &pid).await;
    assert_eq!(first, json!({"job_id":job_id, "queued":1}));
    crate::engines::models::set_selection(&paths.models_root, "qwen_tts_quant", "Q8_0").unwrap();
    let second = deferred_preset(&paths, &queue, &pid).await;
    assert_eq!(second, json!({"job_id":job_id, "queued":2}));
    let pending = queue_of(&pid);
    assert_eq!(pending.len(), 2);
    for (item, key) in pending.iter().zip(["qwen-custom:Q4_K_M", "qwen-custom:Q8_0"]) {
        assert_eq!(item.targets.len(), 1);
        assert_eq!(item.targets[0].key, key);
        assert_eq!(item.targets[0].submitted_blocks, ["preset"]);
        assert_eq!(item.scope.seed, Some(42));
        assert_eq!(serde_json::to_value(item).unwrap(), json!({"n":item.n,"scope":item.scope,"added":item.added}));
    }
    assert_eq!(unqueue(&pid, Some(1)), 1);
    crate::speech::edit(&paths.workspace, &pid, |project| project.block_mut("library").unwrap().hidden = true).unwrap();
    crate::engines::models::set_selection(&paths.models_root, "qwen_tts_quant", final_quant).unwrap();
    let _no_transfer = crate::model_storage::reserve(root.path()).unwrap();
    let expected = if final_quant == "Q8_0" {
        crate::model_storage::writer(root.path()).unwrap_err().detail
    } else {
        t!("render-model-changed")
    };
    release.send(()).unwrap();
    assert_eq!(done.await.unwrap().unwrap_err(), expected);
    assert!(!voicing(&pid));
    assert!(!takes_dir(&paths, &pid).exists());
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
    crate::engines::hw::with_binding_hardware(|| {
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
    });
}

#[test]
#[cfg(not(target_os = "macos"))]
fn supertonic_allows_settings_writes_during_cold_load_and_rejects_a_changed_device() {
    crate::engines::hw::with_binding_hardware(|| {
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
    });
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
    assert_eq!(preflight(&p, &project, &ids, &scope).unwrap()[0].key, "supertonic");
    project.settings.engine = "higgs".into();
    project.settings.one_voice = false;
    project.settings.voice = Some("library-voice".into());
    project.chapters[0].blocks[0].engine = Some("supertonic".into());
    let blocks = planned_blocks(&p, &project, &ids, &scope).unwrap();
    assert_eq!(preflight(&p, &project, &ids, &scope).unwrap_err().0, "no_voice");
    let error = prepare_modes(&p, &project, &blocks, |_| panic!("must not download")).unwrap_err();
    assert!(error.contains("library-voice"), "{error}");
    project.chapters[0].blocks[0].engine = Some("qwen3-tts".into());
    std::fs::write(p.models_root.join("active.json"), br#"{"qwen_tts_quant":"invalid"}"#).unwrap();
    let (code, error) = preflight(&p, &project, &ids, &scope).unwrap_err();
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
