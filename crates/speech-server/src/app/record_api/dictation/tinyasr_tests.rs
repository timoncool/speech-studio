use super::*;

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
