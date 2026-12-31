use super::*;
use crate::setup::component_status;
use std::cell::RefCell;

#[test]
fn dictionary_attempts_share_the_fifo_but_require_author_consent() {
    use crate::app::downloads::{Downloads, DownloadStatus};
    use crate::speech::dictionary_download::Dictionary;
    let dir = tempfile::tempdir().unwrap();
    let dl = Downloads::open(dir.path());
    let consent = Dictionary::IpaRuaccentHomographs.consent();
    let mut held = None;
    let first = dl.confirm_dictionary_with(consent, |run| {
        held = Some(run);
        Ok(())
    }).unwrap();
    assert_eq!(first.ids, ["ruaccent"]);
    assert_eq!(dl.confirm_dictionary(Dictionary::IpaRuaccentHomographs.consent()).unwrap(), first);
    let revision = dl.snapshot().unwrap().queue.revision;
    for action in ["pause", "cancel", "resume", "retry"] {
        assert_eq!(dl.control(&first.id, first.attempt, action).unwrap_err().code, "window_required");
    }
    assert_eq!(dl.start(vec!["ipa-ruaccent-homographs".into()]).unwrap_err().code, "window_required");
    assert_eq!(dl.snapshot().unwrap().queue.revision, revision);
    let second = dl.confirm_dictionary(Dictionary::IpaRuaccentYoHomographs.consent()).unwrap();
    assert_eq!(second.position, Some(1));
    assert_eq!(dl.author_stop(&second.id, 1, "cancel").unwrap().status, DownloadStatus::Cancelled);
    let draining = dl.author_stop(&first.id, 1, "pause").unwrap();
    assert_eq!(draining.status, DownloadStatus::Downloading);
    assert_eq!(draining.phase, "pausing");
    assert!(dl.begin_mutation(Some(&first.ids)).is_err());
    assert!(crate::model_storage::reserve(dir.path()).is_err());
    held.unwrap()();
    let snapshot = Downloads::open(dir.path()).snapshot().unwrap();
    assert_eq!(snapshot.queue.items.len(), 2);
    assert_eq!(snapshot.queue.items[0].status, DownloadStatus::Paused);
    assert_eq!(snapshot.queue.items[1].status, DownloadStatus::Cancelled);
    assert!(snapshot.queue.revision > revision);
    let reopened = Downloads::open(dir.path());
    let mut resumed = None;
    let retry = reopened.confirm_dictionary_with(Dictionary::IpaRuaccentHomographs.consent(), |run| {
        resumed = Some(run);
        Ok(())
    }).unwrap();
    assert_eq!(retry.id, first.id);
    assert_eq!(retry.attempt, 2);
    assert_eq!(reopened.author_stop(&first.id, 1, "pause").unwrap_err().code, "busy");
    reopened.author_stop(&retry.id, 2, "cancel").unwrap();
    resumed.unwrap()();
    assert_eq!(reopened.active().unwrap().status, DownloadStatus::Cancelled);
}

fn selection(root: &Path, value: Value) -> std::path::PathBuf {
    let models = root.join("models");
    std::fs::create_dir_all(&models).unwrap();
    std::fs::write(models.join("active.json"), value.to_string()).unwrap();
    models
}

fn sized(path: &Path, bytes: u64) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::File::create(path).unwrap().set_len(bytes).unwrap();
}

#[tokio::test]
async fn preset_inventory_keeps_custom_selection_and_reports_media_capability() {
    use crate::app::{capabilities_api, endpoints};
    use axum::extract::State;

    let root = tempfile::tempdir().unwrap();
    let mut state = crate::AppState::new(root.path());
    state.models_root = selection(root.path(), json!({
        "tts_provider": "google", "llm_provider": "server", "tts_backend": "auto"
    }));
    let file = state.models_root.join("active.json");
    let before = std::fs::read(&file).unwrap();
    let ffmpeg = capabilities_api::which_ffmpeg(&state).await;
    let response = endpoints::presets_list(State(state)).await;
    assert_eq!(response.status(), axum::http::StatusCode::OK);
    let bytes = axum::body::to_bytes(response.into_body(), 1024 * 1024).await.unwrap();
    let body: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(body["current"], "custom");
    #[cfg(not(all(target_os = "macos", target_arch = "aarch64")))]
    assert_eq!(body["presets"].as_array().unwrap().len(), crate::engines::presets::PRESETS.len());
    assert!(body["presets"].as_array().unwrap().iter().any(|p| p["id"] == "custom"));
    assert!(body["hardware"]["recommended"].is_string());
    assert!(body["hardware"]["platform"].is_string());
    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    assert_eq!(body["hardware"]["platform"], "macos-arm64");
    assert_eq!(body["hardware"]["ffmpeg_available"], ffmpeg);
    assert_eq!(std::fs::read(file).unwrap(), before);
}

#[tokio::test]
async fn verify29_apple_presets_require_live_local_models() {
    use crate::app::capabilities_api::APPLE_RUNTIME;
    use crate::engines::acpp;
    use axum::{body::Body, http::Request};
    use dub_llm::test_http::{serve, Reply};
    use tower::ServiceExt;

    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let media = crate::audio::media::smoke::installed_pair(&root.join("Homebrew tools"), true);
    let build = acpp::build_for("cpu").unwrap();
    let backend = acpp::backend_key(build.backend());
    let mut replies = Vec::new();
    for available in [false, true, true, true, true] {
        replies.push(Reply::json(200, if backend == "metal" {
            r#"{"backend":"metal","status":"ok"}"#
        } else { r#"{"backend":"cpu","status":"ok"}"# }));
        replies.push(Reply::json(200, if available {
            r#"{"data":[{"id":"supertonic","params":[]}]}"#
        } else { r#"{"data":[]}"# }));
    }
    let speech = serve(replies);
    let director = serve([true, true, true, false, false].into_iter().map(|available|
        Reply::json(200, if available { r#"{"data":[{"id":"gemma"}]}"# }
            else { r#"{"data":[{"id":"other"}]}"# })).collect());
    let mut st = crate::AppState::new(root);
    crate::engines::ready_binding_fixture(root, "supertonic", "cpu");
    st.models_root = selection(root, json!({
        "tts_backend":"cpu", "llm_provider":"server", "srv_url":director.base(), "srv_llm":"gemma"
    }));
    let file = st.models_root.join("active.json");
    let config = acpp::config(root, acpp::server_models(&st.models_root, None, None), build);
    std::fs::create_dir_all(&config.data_dir).unwrap();
    std::fs::write(config.config_path(), json!({
        "host":"127.0.0.1", "port":reqwest::Url::parse(&speech.base()).unwrap().port().unwrap(),
        "backend":backend,"device":0,"models":config.models
    }).to_string()).unwrap();
    let router = crate::build_router(st);
    let request = |id: Option<&'static str>, status: u16| {
        let router = router.clone();
        let runtime = (config.clone(), media.clone());
        async move {
            let (builder, body) = match id {
                Some(id) => (Request::post("/engine/preset").header("content-type", "application/json"),
                    Body::from(json!({"id":id}).to_string())),
                None => (Request::get("/engine/presets"), Body::empty()),
            };
            let req = builder.header("host", "127.0.0.1:8797").body(body).unwrap();
            let response = APPLE_RUNTIME.scope(runtime, router.oneshot(req)).await.unwrap();
            assert_eq!(response.status().as_u16(), status);
            let bytes = axum::body::to_bytes(response.into_body(), 1 << 20).await.unwrap();
            serde_json::from_slice::<Value>(&bytes).unwrap()
        }
    };
    let missing = request(None, 200).await;
    assert_eq!(missing["hardware"]["ready_tts"], json!([]));
    assert_eq!(missing["presets"][0]["availability"]["state"], "unconfirmed");
    let live = request(None, 200).await;
    assert_eq!(live["hardware"]["ready_tts"], json!(["supertonic"]));
    assert_eq!(live["presets"][0]["availability"]["state"], "ready");
    assert_eq!(request(Some("apple-local"), 200).await["ok"], true);
    let saved = std::fs::read(&file).unwrap();
    let reopened = request(None, 200).await;
    assert_eq!(reopened["current"], "apple-local");
    assert_eq!(reopened["presets"][0]["availability"]["llm"], Value::Null);
    assert_eq!(reopened["hardware"]["ready_tts"], json!(["supertonic"]));
    request(Some("apple-local"), 409).await;
    request(Some("custom"), 200).await;
    assert_eq!(std::fs::read(file).unwrap(), saved);
}

fn install_files(root: &Path, id: &str) {
    let component = manifest().into_iter().find(|c| c.id == id).unwrap();
    assert!(component.files.iter().all(|f| f.extract == setup::Extract::None));
    for f in component.files {
        sized(&root.join(f.dest_rel), f.size);
    }
}

#[test]
fn voxcpm_optional() {
    let all = manifest();
    let status = voxcpm_training(&all);
    if !voxcpm_runner::SUPPORTED {
        assert!(status.is_none());
        return;
    }
    let status = serde_json::to_value(status.unwrap()).unwrap();
    if crate::components::packages::Snapshot::current().offers_voxr() {
        assert_eq!(status["componentIds"], json!([voxcpm_runner::RUNNER, voxcpm_runner::MODEL_ID]));
        assert_eq!(status["runnerRevision"], voxcpm_runner::REV);
        assert_eq!(status.get("reason"), Some(&Value::Null));
    } else {
        assert_eq!(status["componentIds"], json!([voxcpm_runner::MODEL_ID]));
        assert_eq!(status.get("runnerRevision"), Some(&Value::Null));
        assert_eq!(status["reason"], "unconfirmed_release_report");
    }
    let model = all.iter().find(|c| c.id == voxcpm_runner::MODEL_ID).unwrap();
    assert_eq!(model.requirement, Requirement::Optional);
    let root = tempfile::tempdir().unwrap();
    let models = selection(root.path(), json!({"tts_engine":"voxcpm2"}));
    let before = std::fs::read(models.join("active.json")).unwrap();
    let ordinary = all.iter().find(|c| c.id == "voxcpm2").unwrap();
    sized(&root.path().join(ordinary.files[0].dest_rel), 1);
    let missing = voxcpm_runner::model_status(root.path(), &models, model);
    assert_eq!(missing.missing, [voxcpm_runner::MODEL.dest_rel]);
    assert!(!missing.installed);
    assert_eq!(std::fs::read(models.join("active.json")).unwrap(), before);
}

#[test]
fn ready_components_do_not_start_preparation_or_emit_progress() {
    let root = tempfile::tempdir().unwrap();
    let ultra = manifest().into_iter().find(|c| c.id == "parakeet-ultra").unwrap();
    let [file] = ultra.files else { panic!("expected one GGUF") };
    let mut model = eng_setup::fixture(ultra.id, file.dest_rel, b"GGUF", setup::Extract::None);
    model.markers = vec![setup::Marker { rel: file.dest_rel, expect: model.size }].leak();
    let path = root.path().join(file.dest_rel);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, b"bad!").unwrap();
    let models = root.path().join("models");
    assert!(!setup::status_at(root.path(), &models, &model).installed);
    std::fs::write(path, b"GGUF").unwrap();
    assert!(setup::status_at(root.path(), &models, &model).installed);
    ensure_components_with(
        root.path(),
        &[model],
        &["unknown", "parakeet-ultra"],
        &|_| panic!("already ready"),
        &|_, _, _, _| panic!("already ready"),
    )
    .unwrap();
    assert!(!root.path().join("models/active.json").exists());
}

#[test]
fn preparation_keeps_missing_order_progress_and_error_details() {
    let _language = crate::i18n::test_language("ru");
    let root = tempfile::tempdir().unwrap();
    install_files(root.path(), "parakeet-ultra");
    let first = manifest().into_iter().find(|c| c.id == "parakeet-ultra").unwrap().files[0].clone();
    sized(&root.path().join(first.dest_rel), first.size - 1);
    let events = RefCell::new(Vec::new());
    let err = ensure_components_with(
        root.path(),
        &manifest(),
        &["unknown", "parakeet", "parakeet-ultra", "parakeet"],
        &|event| events.borrow_mut().push(event),
        &|path, ids, cancel, progress| {
            assert_eq!(path, root.path());
            assert_eq!(ids, ["parakeet", "parakeet-ultra", "parakeet"]);
            assert!(!cancel());
            assert_eq!(
                events.borrow()[0],
                json!({"stage": "download", "msg": t!("setup-fetching-missing")})
            );
            progress(json!({"phase": "verify"}));
            Err(DlError::new("checksum", "pinned hash mismatch"))
        },
    )
    .unwrap_err();
    assert_eq!(err, "pinned hash mismatch");
    assert_eq!(events.borrow().len(), 2);
    assert!(!root.path().join("models/active.json").exists());
}

#[test]
fn remote_llm_preparation_does_not_install_local_components() {
    let root = tempfile::tempdir().unwrap();
    for provider in ["server", "openrouter", "agent"] {
        let models = selection(root.path(), json!({"llm_provider": provider}));
        ensure_llm_components_with(root.path(), &models, &|_| panic!("remote"), &|_, _, _, _| panic!("remote")).unwrap();
    }
}

#[test]
fn local_llm_preparation_reports_its_components_before_returning_failure() {
    let root = tempfile::tempdir().unwrap();
    let models = selection(root.path(), json!({"llm_provider": "local"}));
    let err = ensure_llm_components_with(root.path(), &models, &|_| {}, &|_, ids, _, _| {
        assert_eq!(ids, ["llama", "gemma"]);
        Err(DlError::new("io", "no space for model"))
    })
    .unwrap_err();
    assert_eq!(err, "no space for model");
}

#[test]
fn each_gpu_stage_requests_its_runtime_independently() {
    let root = tempfile::tempdir().unwrap();
    for gpu_stage in ["sep_backend", "asr_backend"] {
        let mut sel =
            json!({"local_backend":"cpu", "sep_backend":"cpu", "diar_backend":"cpu", "asr_backend":"cpu", "asr_engine":"whisper"});
        sel[gpu_stage] = json!("gpu");
        let models = selection(root.path(), sel);
        let calls = RefCell::new(Vec::new());
        ensure_job_components_with(root.path(), &models, false, false, &|_| {}, &|_, ids, _, _| {
            calls.borrow_mut().push(ids.to_vec());
            Ok(json!({}))
        })
        .unwrap();
        let expected: Vec<Vec<&str>> =
            if cfg!(target_os = "macos") { vec![] } else { vec![vec!["cuda-runtime", "onnxruntime-gpu", "cudnn"]] };
        assert_eq!(calls.into_inner(), expected, "{gpu_stage}");
    }
    // diarization runs on the audio.cpp server, not ONNX Runtime
    let models = selection(
        root.path(),
        json!({"local_backend":"gpu", "sep_backend":"cpu", "diar_backend":"gpu", "asr_backend":"cpu"}),
    );
    ensure_job_components_with(root.path(), &models, false, false, &|_| panic!("CPU"), &|_, _, _, _| panic!("CPU")).unwrap();
}

#[test]
fn required_preparation_failure_prevents_optional_diarization_download() {
    let root = tempfile::tempdir().unwrap();
    let models = selection(root.path(), json!({"local_backend":"cpu"}));
    let calls = RefCell::new(Vec::new());
    let err = ensure_job_components_with(root.path(), &models, true, true, &|_| {}, &|_, ids, _, _| {
        calls.borrow_mut().push(ids.to_vec());
        Err(DlError::new("io", "required download failed"))
    })
    .unwrap_err();
    assert_eq!(err, "required download failed");
    let server = crate::engines::acpp::component(crate::engines::acpp::build_for("cpu").unwrap()).to_string();
    assert_eq!(calls.into_inner(), [vec!["wespeaker".to_string(), server]]);
}

#[test]
fn optional_diarization_failure_stays_visible_and_does_not_abort_the_job() {
    let _language = crate::i18n::test_language("ru");
    let root = tempfile::tempdir().unwrap();
    let models = selection(root.path(), json!({"local_backend":"cpu"}));
    let events = RefCell::new(Vec::new());
    let calls = RefCell::new(Vec::new());
    ensure_job_components_with(
        root.path(),
        &models,
        false,
        true,
        &|ev| events.borrow_mut().push(ev),
        &|_, ids, _, _| {
            calls.borrow_mut().push(ids.to_vec());
            if ids == ["sortformer"] {
                Err(DlError::new("io", "diarization fixture error"))
            } else {
                Ok(json!({}))
            }
        },
    )
    .unwrap();
    let server = crate::engines::acpp::component(crate::engines::acpp::build_for("cpu").unwrap()).to_string();
    assert_eq!(calls.into_inner(), [vec![server], vec!["sortformer".to_string()]]);
    let events = events.into_inner();
    assert_eq!(events.len(), 2);
    assert_eq!(
        events[1],
        json!({"stage":"download", "msg":t!("setup-diarization-missing", error="diarization fixture error".to_string())})
    );
}

#[tokio::test]
async fn preparation_download_observes_cancellation_of_the_current_job() {
    let root = tempfile::tempdir().unwrap();
    let owned = root.path().to_path_buf();
    let (started, received) = tokio::sync::oneshot::channel();
    let (release, gate) = std::sync::mpsc::channel();
    let queue = jobs::JobQueue::new();
    let (id, done) = queue
        .enqueue_awaitable(
            jobs::JobMeta::new(jobs::JobKind::Synth, None),
            Box::new(move |_| {
                let started = RefCell::new(Some(started));
                ensure_components_with(&owned, &manifest(), &["wespeaker"], &|_| {}, &|_, _, cancel, _| {
                    assert!(!cancel());
                    started.borrow_mut().take().unwrap().send(()).unwrap();
                    gate.recv_timeout(std::time::Duration::from_secs(5)).unwrap();
                    assert!(cancel());
                    Err(DlError::new(setup::CANCELLED, jobs::CANCELLED))
                })
                .map(|_| json!(null))
            }),
        )
        .await
        .unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(5), received)
        .await
        .unwrap()
        .unwrap();
    queue.cancel(&id).await.unwrap();
    release.send(()).unwrap();
    assert_eq!(done.await.unwrap().unwrap_err(), jobs::CANCELLED);
}

// Component claims are process-wide even when the storage roots are distinct.
static PARAKEET_WRITES: std::sync::Mutex<()> = std::sync::Mutex::new(());

#[test]
fn completed_installation_activates_only_ready_variants_in_component_order() {
    let _exclusive = PARAKEET_WRITES.lock().unwrap();
    let root = tempfile::tempdir().unwrap();
    let models = selection(root.path(), json!({"asr":"int8","asr_engine":"nemotron","sep_backend":"cpu"}));
    let all = vec![
        repair_tests::tiny("parakeet", "models/test/base.bin"),
        repair_tests::tiny("parakeet-ultra", "models/test/ultra.bin"),
    ];
    let ids = ["parakeet-ultra".into(), "parakeet".into()];
    let prepare = || repair::Prepared::from_components(root.path(), &models, all.clone(), &ids, true).unwrap();
    std::fs::create_dir_all(models.join("test")).unwrap();
    std::fs::write(models.join("test/base.bin.part"), b"abc").unwrap();
    std::fs::write(models.join("test/ultra.bin.part"), b"bad").unwrap();
    assert!(prepare().run(&|| false, &|_| {}).is_err());
    assert!(!models.join("test/base.bin").exists());
    assert_eq!(models::load_selection(&models)["asr_engine"], "nemotron");
    std::fs::write(models.join("test/ultra.bin.part"), b"abc").unwrap();
    let result = prepare().run(&|| false, &|_| {}).unwrap();
    let active = models::load_selection(&models);
    assert_eq!(active["asr_engine"], "parakeet");
    assert_eq!(active["asr"], "ultra-int8");
    assert_eq!(active["sep_backend"], "cpu");
    assert_eq!(result["components"][1], json!({"id":"parakeet-ultra","installed":true,"missing":[]}));
    selection(root.path(), json!({"asr_engine":"nemotron"}));
    prepare().run(&|| false, &|_| {}).unwrap();
    assert_eq!(models::load_selection(&models)["asr_engine"], "nemotron");
}

#[test]
fn removal_clears_only_the_matching_variant_and_keeps_the_engine_and_other_stages() {
    let _exclusive = PARAKEET_WRITES.lock().unwrap();
    let root = tempfile::tempdir().unwrap();
    let models = selection(
        root.path(),
        json!({"asr_engine":"parakeet", "asr":"ultra-int8", "sep_backend":"gpu"}),
    );
    let report = remove_components(root.path(), &["parakeet-ultra".into()]).unwrap();
    assert!(report.removed.is_empty());
    assert!(report.errors.is_empty());
    assert_eq!(
        models::load_selection(&models),
        json!({"asr_engine":"parakeet", "sep_backend":"gpu"})
    );
    selection(root.path(), json!({"asr_engine":"parakeet", "asr":"int8"}));
    remove_components(root.path(), &["parakeet-ultra".into()]).unwrap();
    assert_eq!(models::load_selection(&models)["asr"], "int8");
}

#[test]
fn removal_reports_selection_write_failure_after_removing_files() {
    let _exclusive = PARAKEET_WRITES.lock().unwrap();
    let root = tempfile::tempdir().unwrap();
    let models = selection(root.path(), json!({"asr":"int8"}));
    std::fs::create_dir(models.join("active.json.tmp")).unwrap();
    let c = manifest().into_iter().find(|c| c.id == "parakeet").unwrap();
    let path = root.path().join(c.files[0].dest_rel);
    sized(&path, 7);
    let report = remove_components(root.path(), &[c.id.into()]).unwrap();
    assert!(!path.exists());
    assert_eq!(report.freed_bytes, 7);
    assert_eq!(report.removed, [c.id]);
    assert_eq!(report.errors.len(), 1);
    assert!(report.errors[0].starts_with("active.json (asr): "));
    assert_eq!(models::load_selection(&models)["asr"], "int8");
}

#[test]
fn status_is_read_only_even_with_invalid_engine_and_model_files() {
    let root = tempfile::tempdir().unwrap();
    let models = selection(
        root.path(),
        json!({"local_backend":"cpu", "asr_engine":"parakeet", "asr":"ultra-int8"}),
    );
    let before = std::fs::read(models.join("active.json")).unwrap();
    let mut all = manifest();
    let engine = acpp::component(acpp::build_for("cpu").unwrap());
    let server = all.iter().find(|c| c.id == engine).unwrap();
    let marker = root.path().join(server.markers[0].rel);
    sized(&marker, 1);
    let ultra = all.iter_mut().find(|c| c.id == "parakeet-ultra").unwrap();
    let [file] = ultra.files else { panic!("expected one GGUF") };
    let weights = root.path().join(file.dest_rel);
    std::fs::create_dir_all(weights.parent().unwrap()).unwrap();
    std::fs::write(&weights, b"bad!").unwrap();
    let pinned = eng_setup::fixture(ultra.id, file.dest_rel, b"GGUF", setup::Extract::None);
    ultra.files = pinned.files;
    ultra.size = pinned.size;
    ultra.markers = vec![setup::Marker { rel: file.dest_rel, expect: ultra.size }].leak();
    let invalid = setup_status(root.path());
    assert!(!invalid.components.iter().find(|c| c.id == "parakeet-ultra").unwrap().installed);
    assert!(!invalid.ready);
    let wrong_digest = status_from(root.path(), &models, &all);
    assert!(!wrong_digest.components.iter().find(|c| c.id == "parakeet-ultra").unwrap().installed);
    assert_eq!(std::fs::read(&weights).unwrap(), b"bad!");
    std::fs::write(&weights, b"GGUF").unwrap();
    let st = status_from(root.path(), &models, &all);
    assert!(st.components.iter().find(|c| c.id == "parakeet-ultra").unwrap().installed);
    assert!(!st.components.iter().find(|c| c.id == engine).unwrap().installed);
    assert_eq!(std::fs::metadata(marker).unwrap().len(), 1);
    assert_eq!(std::fs::read(weights).unwrap(), b"GGUF");
    assert!(!st.ready);
    assert_eq!(std::fs::read(models.join("active.json")).unwrap(), before);
    assert!(!models.join("active.json.tmp").exists());
    assert!(!models.join(".setup-download.json").exists());
}

fn model(id: &str, gb: f64, requirement: Requirement) -> ComponentStatus {
    ComponentStatus {
        #[cfg(windows)]
        drama_runtime: None,
        id: id.into(),
        name: id.into(),
        purpose: String::new(),
        requirement,
        delivery: Delivery::Download,
        size: 0,
        installed: false,
        bytes_on_disk: 0,
        space_needed: 0,
        missing: vec![],
        detail: None,
        external_url: None,
        vram: (gb * 1024.0 * 1024.0 * 1024.0) as u64,
        fits_vram: None,
        taken_from: None,
    }
}

fn models() -> Vec<ComponentStatus> {
    vec![
        model("higgs", 5.6, Requirement::Required),
        model("higgs-q6_k", 5.1, Requirement::Optional),
        model("higgs-q4_k_m", 4.2, Requirement::Optional),
        model("gemma", 8.5, Requirement::Required),
        model("gemma-q8_0", 14.0, Requirement::Optional),
        model("higgs-engine", 0.0, Requirement::Required),
    ]
}

fn required(comps: &[ComponentStatus]) -> Vec<&str> {
    comps
        .iter()
        .filter(|c| c.requirement == Requirement::Required)
        .map(|c| c.id.as_str())
        .collect()
}

#[test]
fn a_downloaded_variant_stands_for_its_model_on_the_first_run() {
    let mut comps = vec![
        model("parakeet", 1.1, Requirement::Required),
        model("parakeet-ultra", 0.7, Requirement::Optional),
        model("gemma", 8.5, Requirement::Required),
        model("higgs-engine", 0.0, Requirement::Required),
    ];
    comps[1].installed = true;
    installed_variant_covers_group(&mut comps);
    assert_eq!(
        required(&comps),
        ["gemma", "higgs-engine"],
        "ultra was picked, the int8 default is no longer owed"
    );

    let mut comps = models();
    installed_variant_covers_group(&mut comps);
    assert_eq!(
        required(&comps),
        ["higgs", "gemma", "higgs-engine"],
        "nothing downloaded keeps every default"
    );
}

#[test]
fn a_small_card_gets_the_largest_quant_that_fits_and_no_model_it_cannot_hold() {
    let mut comps = models();
    fit_to_vram(&mut comps, 6 * 1024 * 1024 * 1024);
    assert_eq!(required(&comps), ["higgs-q6_k", "higgs-engine"]);
    assert_eq!(comps[0].fits_vram, Some(false));
    assert_eq!(comps[1].fits_vram, Some(true));
    assert_eq!(comps[3].fits_vram, Some(false));
    assert_eq!(comps[5].fits_vram, None);

    let mut comps = models();
    fit_to_vram(&mut comps, 24 * 1024 * 1024 * 1024);
    assert_eq!(required(&comps), ["higgs", "gemma", "higgs-engine"]);
    assert!(comps.iter().filter(|c| c.vram > 0).all(|c| c.fits_vram == Some(true)));

    let mut comps = models();
    comps[0].installed = true;
    fit_to_vram(&mut comps, 6 * 1024 * 1024 * 1024);
    assert_eq!(required(&comps), ["higgs", "higgs-engine"]);

    let mut comps = models();
    fit_to_vram(&mut comps, 0);
    assert_eq!(required(&comps), ["higgs", "gemma", "higgs-engine"]);
    assert!(comps.iter().all(|c| c.fits_vram.is_none()));
}

#[test]
#[cfg(windows)]
fn drama_runtime_is_not_a_full_install_on_a_small_card() {
    let dir = tempfile::tempdir().unwrap();
    let all = manifest();
    let drama = all.iter().find(|c| c.id == "drama3").unwrap();
    let mut status = status_for(dir.path(), &dir.path().join("external"), std::slice::from_ref(drama), false);
    fit_to_vram(&mut status.components, 4 << 30);
    let component = &status.components[0];
    assert_eq!(component.fits_vram, Some(false));
    assert!(!component.installed);
    assert_eq!(component.bytes_on_disk, 0);
    assert_eq!(serde_json::to_value(component).unwrap()["dramaRuntime"], json!({
        "state":"missing", "currentVersion":null, "expectedVersion":null,
        "reason":"missing", "canRepair":null, "repairId":null,
        "ruIpa":false, "zhPinyin":false
    }));
}

#[test]
#[cfg(windows)]
fn drama_status_and_probes_reject_same_size_substitution_and_busy_image() {
    use crate::engines::drama_abi;
    use std::os::windows::fs::OpenOptionsExt;
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let models = root.join("models");
    let drama = manifest().into_iter().find(|c| c.id == "drama3").unwrap();
    let pin = drama.files.iter().find(|f| f.dest_rel == "models/drama-engine/drama_engine.dll").unwrap();
    let dll = root.join(pin.dest_rel);
    sized(&dll, pin.size);
    let inspect = |state, reason| {
        let status = status_for(root, &models, std::slice::from_ref(&drama), false);
        let component = &status.components[0];
        let runtime = component.drama_runtime.as_ref().unwrap();
        assert_eq!(runtime.state, state);
        assert_eq!(runtime.reason, Some(reason));
        assert_eq!((runtime.current_version, runtime.expected_version), (None, None));
        assert_eq!((runtime.can_repair, runtime.repair_id), (None, None));
        assert!(!component.installed && !runtime.ru_ipa && !runtime.zh_pinyin);
        assert_eq!(drama_abi::mandarin_version(root, &models).unwrap_err(), "drama_runtime_unverified");
    };
    let guard = std::fs::File::options().read(true).share_mode(1).open(&dll).unwrap();
    inspect(setup::DramaState::Busy, "busy");
    drop(guard);
    inspect(setup::DramaState::Incompatible, "hash_mismatch");
}

#[test]
#[cfg(not(target_os = "macos"))]
fn drama_downloads_on_a_6_gb_card_and_not_on_a_4_gb_one() {
    let drama = || {
        let mut comps = vec![model("drama3", 0.0, Requirement::Optional)];
        comps[0].vram = component_status(
            tempfile::tempdir().unwrap().path(),
            &manifest().into_iter().find(|c| c.id == "drama3").unwrap(),
        )
        .vram;
        comps
    };
    let mut comps = drama();
    fit_to_vram(&mut comps, 6 * 1024 * 1024 * 1024);
    assert_eq!(comps[0].fits_vram, Some(true), "its experts live in RAM, the card keeps a cache");
    let mut comps = drama();
    fit_to_vram(&mut comps, 4 * 1024 * 1024 * 1024);
    assert_eq!(comps[0].fits_vram, Some(false));
}
