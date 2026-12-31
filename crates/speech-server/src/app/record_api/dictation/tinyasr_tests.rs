use super::*;

#[tokio::test]
async fn explicit_tinyasr_never_prepares_parakeet_or_opens_the_mic_without_a_pack() {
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
