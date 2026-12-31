use super::*;

#[tokio::test]
async fn saved_dictation_language_is_resolved_for_each_start() {
    if run_with_private_models() { return; }
    let _serial = record::CAPTURE_TEST.lock().await;
    let temp = tempfile::tempdir().unwrap();
    let _language = crate::i18n::test_language("ru");
    let state = AppState::new(temp.path());
    let root = &state.models_root;
    let key = "tinyasr_dictation_lang";
    assert!(models::is_selection_key(key));
    for value in ["auto", "en", "zh-Hant"] {
        assert!(models::is_selection_value(key, value), "{value}");
    }
    for value in ["", "EN", "zh_hant", "zz", "en-US", "../en"] {
        assert!(!models::is_selection_value(key, value), "{value}");
    }
    models::set_selection(root, "asr_engine", "tinyasr").unwrap();
    models::set_selection(root, "tinyasr_pack", "tinyasr-en-ru-uk").unwrap();
    let seen = Arc::new(Mutex::new(Vec::new()));
    let sessions = Sessions {
        active: Arc::default(),
        open: Arc::new({
            let seen = seen.clone();
            move |_, _, lang, _, _, selection, tinyasr| {
                seen.lock().unwrap().push((lang, selection, tinyasr));
                Err(PACK)
            }
        }),
    };
    for (saved, requested, engine, expected) in [
        ("en", "auto", "", "en"),
        ("zh-Hant", "auto", "tinyasr", "zh-Hant"),
        ("en", "ru", "tinyasr", "ru"),
        ("auto", "auto", "tinyasr", "ru"),
        ("en", "auto", "parakeet", "auto"),
    ] {
        models::set_selection(root, key, saved).unwrap();
        let action = serde_json::from_value(json!({"op":"start","lang":requested,"engine":engine})).unwrap();
        let mut effective = None;
        assert_eq!(sessions.apply_with_language(&state, "window:test".into(), action, &mut effective).unwrap_err(), PACK);
        assert_eq!(effective.as_deref(), Some(expected));
        let seen = seen.lock().unwrap();
        let (language, selection, tinyasr) = seen.last().unwrap();
        assert_eq!(language, expected);
        assert_eq!(*tinyasr, engine != "parakeet");
        assert_eq!(selection[key], saved);
        assert_eq!(selection["tinyasr_pack"], "tinyasr-en-ru-uk");
        assert!(record::in_use().is_none());
    }
    std::fs::write(root.join("active.json"), br#"{"asr_engine":"tinyasr","tinyasr_dictation_lang":"EN"}"#).unwrap();
    let action = serde_json::from_value(json!({"op":"start","lang":"auto"})).unwrap();
    assert_eq!(sessions.apply(&state, "window:test".into(), action).unwrap_err(), MODEL);
    assert!(record::in_use().is_none());

    models::set_selection(root, key, "en").unwrap();
    let real = Sessions::default();
    for (requested, expected) in [("auto", "en"), ("ru", "ru")] {
        let action = serde_json::from_value(json!({"op":"start","lang":requested})).unwrap();
        let mut effective = None;
        assert_eq!(real.apply_with_language(&state, "window:test".into(), action, &mut effective).unwrap_err(), PACK);
        assert_eq!(effective.as_deref(), Some(expected));
        assert!(record::in_use().is_none());
    }
}

#[test]
fn preference_changes_do_not_invalidate_an_active_recognizer() {
    let before = json!({"asr_engine":"parakeet", "tinyasr_dictation_lang":"en"});
    assert!(same_selection(&before, &json!({"asr_engine":"parakeet", "tinyasr_dictation_lang":"ru"})));
    assert!(same_selection(&before, &json!({"asr_engine":"parakeet"})));
    assert!(!same_selection(&before, &json!({"asr_engine":"whisper", "tinyasr_dictation_lang":"en"})));
    assert!(!same_selection(&before, &json!({"asr_engine":"parakeet", "asr_backend":"cpu"})));
    assert!(!same_selection(&before, &json!({"asr_engine":"parakeet", "tts":"q6_k"})));
    let ordered: Value = serde_json::from_str(r#"{"asr_engine":"parakeet","asr_backend":"cpu","tinyasr_dictation_lang":"en"}"#).unwrap();
    let reordered: Value = serde_json::from_str(r#"{"asr_backend":"cpu","tinyasr_dictation_lang":"ru","asr_engine":"parakeet"}"#).unwrap();
    assert!(same_selection(&ordered, &reordered));
    assert!(same_selection(&reordered, &ordered));
    let changed: Value = serde_json::from_str(r#"{"asr_backend":"gpu","asr_engine":"parakeet"}"#).unwrap();
    assert!(!same_selection(&ordered, &changed));
}

#[test]
fn missing_pack_files_are_recoverable_but_other_acquire_errors_are_not() {
    let missing = std::io::Error::from(std::io::ErrorKind::NotFound);
    assert_eq!(pack_acquire_failure(missing.into()), PACK);
    let denied = std::io::Error::from(std::io::ErrorKind::PermissionDenied);
    assert_eq!(pack_acquire_failure(denied.into()), MODEL);
    assert_eq!(pack_acquire_failure(anyhow::anyhow!("pin_mismatch")), MODEL);
}

#[tokio::test]
async fn local_keeps_the_engine_decision_when_selection_changes() {
    if run_with_private_models() { return; }
    let temp = tempfile::tempdir().unwrap();
    let state = AppState::new(temp.path());
    models::set_selection(&state.models_root, "asr_engine", "tinyasr").unwrap();
    let selection = json!({"tinyasr_dictation_lang":"en"});
    assert!(matches!(local(&state, "auto".into(), "", vec![], selection.clone(), false), Err(MODEL)));
    assert!(matches!(local(&state, "en".into(), "", vec![], selection, true), Err(PACK)));
    let saved_parakeet = json!({"asr_engine":"parakeet", "tinyasr_dictation_lang":"en"});
    assert!(matches!(local(&state, "auto".into(), "", vec![], saved_parakeet, false), Err(MODEL)));
}

#[test]
fn pinned_selection_does_not_block_writers_or_switch_recognizers() {
    use std::sync::mpsc;
    for explicit in [false, true] {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("models");
        models::set_selection(&root, "asr", "ultra-int8").unwrap();
        if explicit { models::set_selection(&root, "asr_engine", "parakeet").unwrap(); }
        let selection = models::try_load_selection(&root).unwrap();
        let (ready_tx, ready_rx) = mpsc::channel();
        let (resume_tx, resume_rx) = mpsc::channel();
        let worker_root = root.clone();
        let pinned = selection.clone();
        let worker = std::thread::spawn(move || {
            models::with_selection(&worker_root, &pinned, || {
                ready_tx.send(()).unwrap();
                resume_rx.recv_timeout(Duration::from_secs(5)).unwrap();
                let selected = models::try_load_selection(&worker_root).unwrap();
                assert_eq!(selected, pinned);
                match models::resolve_asr_choice(&worker_root, &worker_root, &selected) {
                    models::AsrChoice::Server { model, .. } => assert_eq!(model.file, "parakeet-ultra-Q8_0.gguf"),
                    other => panic!("unexpected recognizer: {}", other.describe()),
                }
            });
            assert_eq!(check_selection(&worker_root, &pinned), Err(MODEL));
            assert_eq!(models::try_load_selection(&worker_root).unwrap()["asr_engine"], "tinyasr");
        });
        ready_rx.recv_timeout(Duration::from_secs(5)).unwrap();
        let writer_root = root.clone();
        let (done_tx, done_rx) = mpsc::channel();
        let writer = std::thread::spawn(move || {
            models::set_selection(&writer_root, "tinyasr_dictation_lang", "en").unwrap();
            models::set_selection(&writer_root, "asr_engine", "tinyasr").unwrap();
            done_tx.send(()).unwrap();
        });
        let done = done_rx.recv_timeout(Duration::from_secs(5));
        resume_tx.send(()).unwrap();
        writer.join().unwrap();
        worker.join().unwrap();
        done.unwrap();
    }
}

#[tokio::test]
async fn deleted_selected_pack_weights_return_recovery_options() {
    use axum::{body::Body, http::Request, middleware::from_fn, routing::post, Router};
    use crate::app::component_sessions::{self, Action as PackageAction, Request as PackageRequest};
    use crate::components::packages::Snapshot;
    use sha2::{Digest, Sha256};
    use tower::ServiceExt;

    if run_with_private_models() { return; }
    let _serial = record::CAPTURE_TEST.lock().await;
    let temp = tempfile::tempdir().unwrap();
    let input = tempfile::tempdir().unwrap();
    let state = AppState::new(temp.path());
    let sessions = crate::model_storage::sessions(temp.path());
    let unit = "tinyasr-zh";
    let revision = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    let name = format!("{unit}-q4_0.gguf");
    let path = format!("TinyASR-GGUF/{name}");
    let bytes = b"GGUF1";
    let hash: String = Sha256::digest(bytes).iter().map(|byte| format!("{byte:02x}")).collect();
    let doc = json!({"format":1,"files":[{
        "file_id":"test-weights","role":"weights","root":"models","path":path,"marker":path,
        "url":format!("https://huggingface.co/amx-community/TinyASR-GGUF/resolve/{revision}/{name}"),
        "bytes":bytes.len(),"sha256":hash,"extract":"none"
    }],"units":[{
        "unit_id":unit,"kind":"model","family":"audio",
        "label":{"en":"Test","ru":"Тест","zh":"测试","es":"Prueba","fr":"Test","pt":"Teste"},
        "releases":[{"release_id":revision,"version":"1","order":1,"protocol":"tinyasr","abi":"gguf",
            "builds":[{"os":"any","arch":"any","backend":"any","variant":"q4_0","needs":[],
                "roles":[{"role":"weights","file_id":"test-weights"}]}]}]
    }]});
    sessions.set_fixture(Snapshot::fixture(serde_json::from_value(doc).unwrap()));
    let plan = sessions.prepare(PackageRequest {
        unit_id: unit.into(), release_id: revision.into(), variant: "q4_0".into(),
        digest: sessions.catalogue().digest(), action: PackageAction::Update, offline: true,
    }).unwrap();
    let source = input.path().join("models").join(&path);
    std::fs::create_dir_all(source.parent().unwrap()).unwrap();
    std::fs::write(&source, bytes).unwrap();
    plan.import_from_dir(input.path()).unwrap();
    let weights = {
        let pinned = sessions.pin().unwrap();
        assert!(component_sessions::tinyasr::active(&pinned, unit));
        pinned.acquire(unit).unwrap().lookup(&format!("models/{path}")).unwrap()
    };
    std::fs::remove_file(weights).unwrap();
    let pinned = sessions.pin().unwrap();
    assert!(component_sessions::tinyasr::active(&pinned, unit));
    assert_eq!(pinned.acquire(unit).err().unwrap().downcast_ref::<std::io::Error>().unwrap().kind(), std::io::ErrorKind::NotFound);
    drop(pinned);
    models::set_selection(&state.models_root, "tinyasr_dictation_lang", "zh-Hant").unwrap();
    let dictation = Sessions::default();
    let api = Router::new().route("/record/dictation", post(handle))
        .layer(Extension(dictation.clone()))
        .layer(from_fn(tools::track))
        .layer(from_fn(app::guard::origin_guard))
        .with_state(state);
    let request = Request::post("/record/dictation")
        .header(header::HOST, "localhost")
        .header(header::ORIGIN, "http://localhost:5173")
        .header(header::CONTENT_TYPE, "application/json")
        .header("x-speech-window", "12345678-1234-4567-8123-123456789012")
        .body(Body::from(json!({"op":"start","lang":"auto","engine":"tinyasr"}).to_string())).unwrap();
    let response = api.oneshot(request).await.unwrap();
    assert_eq!(response.status(), PACK.0);
    let body = axum::body::to_bytes(response.into_body(), 4096).await.unwrap();
    assert_eq!(serde_json::from_slice::<Value>(&body).unwrap(), json!({
        "error":PACK.1,"args":{"language":"zh-Hant","packages":["tinyasr-zh"]}
    }));
    assert!(dictation.active.lock().unwrap().is_none());
    assert!(record::in_use().is_none());
}

// AppState and the shared component sessions both read the override during
// construction. Removing it in the test runner would race parallel tests.
pub(super) fn run_with_private_models() -> bool {
    const ROOT: &str = "SPEECH_STUDIO_MODELS_ROOT";
    if std::env::var_os(ROOT).is_none() {
        return false;
    }
    let thread = std::thread::current();
    let name = thread.name().expect("named test thread");
    assert!(name.contains("::record_api::dictation::"));
    let status = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", name])
        .env_remove(ROOT)
        .status().unwrap();
    assert!(status.success(), "{name}: {status}");
    true
}

#[tokio::test]
async fn dictation_only_accepts_catalog_tags_for_the_selected_tinyasr() {
    use crate::app::component_sessions::tinyasr::{languages_for, PACKS};
    if run_with_private_models() { return; }
    let _serial = record::CAPTURE_TEST.lock().await;
    let temp = tempfile::tempdir().unwrap();
    let state = AppState::new(temp.path());
    let models = temp.path().join("models");
    assert_eq!(state.models_root, models);
    assert!(state.sessions.pin().unwrap().belongs_to(temp.path(), &models));
    std::fs::create_dir_all(&models).unwrap();
    let active = models.join("active.json");
    let sessions = Sessions::default();
    let rejected = |body: Value, expected: Failure| {
        let action = serde_json::from_value(body.clone()).unwrap();
        assert_eq!(sessions.apply(&state, "window:test".into(), action).unwrap_err(), expected, "{body}");
        assert!(sessions.active.lock().unwrap().is_none());
        assert!(record::in_use().is_none());
    };
    std::fs::write(&active, br#"{"asr_engine":"tinyasr","tinyasr_pack":"tinyasr-en-es-it-pt"}"#).unwrap();
    for lang in ["", "zz", "auto ", " ru", "ru-RU", "es-419", "en-001", "en-US-u-hc-h12",
        "zh-Hant-x", "uz-Hant", "../ru", "zh/Hant", "ru\u{0}"] {
        rejected(json!({"op":"start","lang":lang}), INVALID);
        rejected(json!({"op":"start","lang":lang,"engine":"tinyasr"}), INVALID);
    }
    let tags = PACKS.iter().flat_map(|(unit, _, _)| languages_for(unit).iter().copied());
    for tag in tags.clone() {
        let alias = tag.to_ascii_uppercase().replace('-', "_");
        rejected(json!({"op":"start","lang":alias}), PACK);
        for engine in ["whisper", "parakeet", "nemotron"] {
            rejected(json!({"op":"start","lang":alias,"engine":engine}), INVALID);
        }
    }
    std::fs::write(active, br#"{"asr_engine":"parakeet"}"#).unwrap();
    for tag in tags {
        rejected(json!({"op":"start","lang":tag.to_ascii_uppercase()}), INVALID);
    }
}

#[tokio::test]
async fn explicit_tinyasr_never_prepares_parakeet_or_opens_the_mic_without_a_pack() {
    if run_with_private_models() { return; }
    let _serial = record::CAPTURE_TEST.lock().await;
    let temp = tempfile::tempdir().unwrap();
    let state = AppState::new(temp.path());
    let sessions = Sessions::default();
    for (locale, unit) in [
        ("ru", "tinyasr-en-ru-uk"), ("fr", "tinyasr-fr-de"), ("es", "tinyasr-en-es-it-pt"),
        ("pt", "tinyasr-en-es-it-pt"), ("zh", "tinyasr-zh"),
    ] {
        let _language = crate::i18n::test_language(locale);
        assert_eq!(app::asr::missing_parts(&state.repo_root, &state.models_root, "tinyasr"), [unit]);
        for lang in ["auto", locale] {
            let action = serde_json::from_value(json!({"op":"start","lang":lang,"engine":"tinyasr"})).unwrap();
            assert_eq!(sessions.apply(&state, "window:test".into(), action).unwrap_err(), PACK);
            assert!(sessions.active.lock().unwrap().is_none());
            assert!(record::in_use().is_none());
        }
    }
    let _language = crate::i18n::test_language("en");
    let options = app::asr::missing_parts(&state.repo_root, &state.models_root, "tinyasr");
    assert!(options.contains(&"tinyasr-en-ru-uk".to_owned()) && options.contains(&"tinyasr-uz".to_owned()));
    assert!(options.iter().all(|id| crate::app::component_sessions::tinyasr::languages_for(id).contains(&"en")));
    let error = app::asr::choice_of(&state.repo_root, &state.models_root, "fr", "", "tinyasr").err().unwrap();
    assert!(error.contains("tinyasr-fr-de"));
    assert!(!error.contains("tinyasr-en-"));
}

#[test]
fn saved_tinyasr_does_not_download_and_explicit_parakeet_still_wins() {
    let temp = tempfile::tempdir().unwrap();
    let repo = temp.path();
    let root = repo.join("models");
    std::fs::create_dir(&root).unwrap();
    let active = root.join("active.json");
    let saved = br#"{"asr_engine":"tinyasr","asr_backend":"cpu"}"#;
    std::fs::write(&active, saved).unwrap();
    let _language = crate::i18n::test_language("ru");
    let error = app::asr::ensure(repo, &root, "", &|_| panic!("unexpected download")).unwrap_err();
    assert!(error.contains("tinyasr-en-ru-uk"));
    let parakeet = app::asr::missing_parts(repo, &root, "parakeet");
    assert!(parakeet.iter().any(|id| id.contains("parakeet")));
    assert!(parakeet.iter().all(|id| !id.starts_with("tinyasr")));
    assert_eq!(std::fs::read(active).unwrap(), saved);
}
