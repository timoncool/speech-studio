use super::*;
use acpp_server::asset::Build;
use serde_json::json;

#[test]
fn eng_stream_file_and_microphone_share_weights_but_not_sessions() {
    let studio = tempfile::tempdir().unwrap();
    let root = studio.path().join("models");
    for id in [acpp::NEMOTRON, acpp::ULTRA, acpp::GIGAAM, acpp::GIGAAM_MULTILINGUAL] {
        let model = recognition::model(id).unwrap();
        let path = acpp_server::recognition::model_path(&root, model);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::File::create(&path).unwrap();
        let entries = acpp::server_models(&root, None, None);
        let file = entries.iter().find(|entry| entry.id == id).unwrap();
        let live_id = acpp::live_id(id).unwrap();
        let live = entries.iter().find(|entry| entry.id == live_id).unwrap();
        assert_eq!(file.mode, acpp_server::Mode::Offline);
        assert_eq!(live.mode, acpp_server::Mode::Streaming);
        assert_eq!(file.path, path);
        assert_eq!(live.path, path);
        assert_eq!(live.family, file.family);
        assert_eq!(live.task, "asr");
        assert_eq!(file.task, "asr");
        assert!(acpp::live_id(live_id).is_none());
        assert!(recognition_options(live_id, None).is_err());
        let (language, _) = recognition_options(id, None).unwrap();
        assert_eq!(matches!(language, Language::Told), matches!(id, acpp::NEMOTRON | acpp::GIGAAM_MULTILINGUAL));
    }
    assert!(acpp::live_id("unknown").is_none());
    assert!(recognition_options("unknown", None).is_err());
}

#[test]
fn eng_stream_saved_selection_keeps_server_and_card_on_reopen() {
    let studio = tempfile::tempdir().unwrap();
    let repo = studio.path();
    let root = repo.join("models");
    std::fs::create_dir(&root).unwrap();
    save(&root, "stream-card", "cpu");
    for (engine, id) in [("parakeet", acpp::ULTRA), ("nemotron", acpp::NEMOTRON)] {
        let mut selection = crate::engines::models::load_selection(&root);
        selection["asr_engine"] = json!(engine);
        selection["asr"] = json!("ultra-int8");
        let file = crate::engines::models::resolve_asr_choice(repo, &root, &selection);
        assert!(matches!(&file, AsrChoice::Server { model, .. } if model.id == id));
        for _ in 0..2 {
            let snapshot = acpp::audio_snapshot(repo).unwrap();
            let live = file.live_choice(&selection, &snapshot, false).unwrap();
            let AsrChoice::Server { model, langid_choice, .. } = live else { panic!("not a server route") };
            assert_eq!(model.id, id);
            assert_eq!(langid_choice, "cpu");
            for entry in [id, acpp::live_id(id).unwrap()] {
                let plan = ServerPlan::new(repo, &root, Build::Cuda13, entry, snapshot.clone()).unwrap();
                assert_eq!(plan.key(), "stream-card");
                plan.dispatch(|stage| {
                    assert_eq!(stage.id, entry);
                    Ok(())
                }).unwrap();
            }
        }
    }
}

fn save(root: &Path, target: &str, diar: &str) {
    let settings = json!({
        "asr_backend":"gpu", "langid_backend":"cpu", "vad_backend":"cpu", "diar_backend":diar,
        "device_selection":{"asr_backend":{"backend":"gpu","target":target,"indexed":true}}
    });
    std::fs::write(root.join("active.json"), settings.to_string()).unwrap();
}

#[test]
fn same_model_on_two_cards_keeps_the_helper_on_cpu_and_the_process_unchanged() {
    let before = std::env::var_os("DUB_ASR_BACKEND");
    let studios = [tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap()];
    let plans = studios.iter().zip(["cuda-a", "cuda-b"]).map(|(studio, card)| {
        let repo = studio.path();
        let root = repo.join("models");
        std::fs::create_dir(&root).unwrap();
        save(&root, card, "cpu");
        let helper = HelperPlan::new(&root, "langid", &acpp_server::recognition::LANGID).unwrap();
        assert_eq!(helper.plan.build, Build::for_this_mac().unwrap_or(Build::Cpu));
        assert_eq!(helper.plan.id, "langid");
        let vad = HelperPlan::new(&root, "vad", &acpp_server::recognition::VAD).unwrap();
        assert_eq!(vad.plan.build, Build::for_this_mac().unwrap_or(Build::Cpu));
        assert_eq!(vad.plan.id, "silero-vad");
        ServerPlan::new(repo, &root, Build::Cuda13, acpp::NEMOTRON, acpp::audio_snapshot(repo).unwrap()).unwrap()
    }).collect::<Vec<_>>();
    save(&plans[0].models_root, "cuda-a", "vulkan");
    let mut received = Vec::new();
    for plan in &plans {
        plan.dispatch(|p| {
            received.push((p.id, p.key().to_owned()));
            Ok(())
        }).unwrap();
    }
    assert_eq!(received, [(acpp::NEMOTRON, "cuda-a".to_string()), (acpp::NEMOTRON, "cuda-b".to_string())]);
    save(&plans[0].models_root, "cuda-b", "cpu");
    assert_eq!(plans[0].dispatch::<()>(|_| panic!("retargeted")).unwrap_err(), "selection_changed");
    assert_eq!(std::env::var_os("DUB_ASR_BACKEND"), before);
}

#[test]
fn ordered_batch_keeps_language_and_failed_slot_on_the_same_plan() {
    let studio = tempfile::tempdir().unwrap();
    let repo = studio.path();
    let root = repo.join("models");
    std::fs::create_dir(&root).unwrap();
    save(&root, "batch-card", "cpu");
    let plan = ServerPlan::new(repo, &root, Build::Cuda13, acpp::NEMOTRON, acpp::audio_snapshot(repo).unwrap()).unwrap();
    let files = [PathBuf::from("b.wav"), PathBuf::from("a.wav"), PathBuf::from("b.wav")];
    for lang in ["auto", "en"] {
        let mut requests = Vec::new();
        let results = serial_batch(&files, lang, |file, language| {
            server_recognition(plan.key(), None, &mut None, |_| plan.dispatch(|stage| Ok(Arc::new(stage.key().to_owned()))),
                |card| {
                    assert_eq!(card.as_str(), "batch-card");
                    assert_eq!(language, lang);
                    requests.push(file.to_owned());
                    if requests.len() == 2 { Err(dub_asr::AsrError::Parakeet("bad audio".into())) }
                    else { Ok(requests.len()) }
                })
        });
        assert_eq!(requests, files);
        assert!(matches!(results.as_slice(), [Ok(1), Err(_), Ok(3)]));
    }
}

#[test]
fn unverified_abi_never_binds_the_first_card() {
    let studio = tempfile::tempdir().unwrap();
    let root = studio.path().join("models");
    std::fs::create_dir(&root).unwrap();
    save(&root, "cuda-b", "cpu");
        let mut selection = super::super::models::load_selection(&root);
        selection["device_selection"]["vad_backend"] = json!({"backend":"gpu","target":"wrong","indexed":true});
        std::fs::write(root.join("active.json"), selection.to_string()).unwrap();
        let err = HelperPlan::new(&root,"vad",&acpp_server::recognition::VAD).err().expect("no silent fallback");
        assert_eq!(err, "selection_changed");
        selection["vad_backend"] = json!("gpu");
        selection["device_selection"]["vad_backend"] = json!({"backend":"gpu","indexed":true});
        std::fs::write(root.join("active.json"), selection.to_string()).unwrap();
        let snapshot = acpp::audio_snapshot(studio.path()).unwrap();
        let err = ServerPlan::new(studio.path(), &root, Build::Cuda13, "silero-vad", snapshot)
            .err().expect("missing identity may not bind device #0");
        assert_eq!(err, "device_missing");
}

#[test]
fn missing_card_and_warm_rejection_stop_before_transcription() {
    let studio = tempfile::tempdir().unwrap();
    let repo = studio.path();
    let root = repo.join("models");
    std::fs::create_dir(&root).unwrap();
    save(&root, "cuda-b", "cpu");
    let plan = ServerPlan::new(repo, &root, Build::Cuda13, acpp::CRISPERWHISPER, acpp::audio_snapshot(repo).unwrap()).unwrap();
    let mut last = Some(Arc::new(17));
    for reason in ["device_missing", "backend_unconfirmed"] {
        let result: Result<(), _> = server_recognition(plan.key(), None, &mut last,
            |_| plan.dispatch(|_| Err(reason.into())), |_| panic!("used unconfirmed server"));
        assert!(matches!(result, Err(dub_asr::AsrError::Parakeet(message)) if message == reason));
        assert_eq!(last.as_deref(), Some(&17));
    }
}
