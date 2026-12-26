use super::*;

fn selection(root: &Path, value: serde_json::Value) -> std::path::PathBuf {
    let models = root.join("models");
    std::fs::create_dir_all(&models).unwrap();
    std::fs::write(models.join("active.json"), value.to_string()).unwrap();
    models
}

#[test]
fn qc_uses_the_chosen_model_before_installation_and_detects_a_switch() {
    let root = tempfile::tempdir().unwrap();
    let models = selection(root.path(), json!({"asr_backend":"cpu","asr_engine":"gigaam","asr":"v4"}));
    let selected = CheckModel::selected(root.path(), &models).unwrap();
    assert!(selected.supports("ru", false).unwrap());
    assert!(selected.supports("auto", true).unwrap());
    assert!(!selected.supports("de", false).unwrap());
    assert!(selected.supports("de", true).is_err());
    selected.verify(root.path(), &models, false).unwrap();
    assert!(selected.verify(root.path(), &models, true).is_err());
    selection(root.path(), json!({"asr_backend":"cpu","asr_engine":"gigaam","asr":"multilingual"}));
    assert!(selected.verify(root.path(), &models, false).is_err());
    selection(root.path(), json!({"asr_backend":"cpu","asr_engine":"whisper"}));
    let whisper = CheckModel::selected(root.path(), &models).unwrap();
    assert!(matches!(whisper.0, AsrChoice::CrisperWhisper { .. }));
    assert_eq!(whisper.verify(root.path(), &models, true).unwrap_err(), t!("listen-whisper-missing"));
    assert_eq!(std::fs::read_dir(models).unwrap().count(), 1);
}

#[test]
fn duplicate_paths_are_not_a_response_identity() {
    let root = tempfile::tempdir().unwrap();
    let file = root.path().join("same.wav");
    let files = [(file.clone(), "ru".into(), "first".into()), (file, "de".into(), "second".into())];
    assert!(matches!(transcribe_many(root.path(), root.path(), &files), Err(e) if e.contains("duplicate")));
}

#[test]
fn wav_batches_keep_request_slots_and_release_files_before_the_next_batch() {
    use std::cell::RefCell;
    let mut out: Vec<_> = (0..9).map(|_| None).collect();
    let previous = RefCell::new(Vec::<PathBuf>::new());
    let mut calls = 0;
    run_group(&[4, 2, 0, 5, 6, 1, 7, 8, 3], &mut out, 3, &|| Ok(()), |i, wav| {
        assert!(previous.borrow().iter().all(|p| !p.exists()));
        assert_eq!(wav.file_name().unwrap().to_str().unwrap(), format!("{i}.wav"));
        if i == 2 {
            return Err("damaged".into());
        }
        let file = std::fs::File::create(wav).unwrap();
        file.set_len(if i == 3 || i == 5 { BATCH_SECONDS * 16_000 * 2 } else { 64 }).unwrap();
        Ok(())
    }, |wavs| {
        calls += 1;
        assert!(wavs.iter().all(|wav| wav.exists()));
        assert!(wavs.len() <= 3);
        previous.replace(wavs.to_vec());
        let answer = |path: &PathBuf| Ok(Heard { text: path.file_stem().unwrap().to_str().unwrap().into(), words: Vec::new() });
        let mut results: Vec<_> = wavs.iter().map(answer).collect();
        match calls {
            2 => assert_eq!(wavs.len(), 1),
            3 => { results.pop(); }
            4 => results.push(answer(&wavs[0])),
            _ => {}
        }
        Ok(results)
    }).unwrap();
    assert_eq!(calls, 4);
    assert!(previous.borrow().iter().all(|p| !p.parent().unwrap().exists()));
    for (i, result) in out.into_iter().enumerate() {
        match (i, result.unwrap()) {
            (0 | 4 | 5, Ok(heard)) => assert_eq!(heard.text, i.to_string()),
            (2, Err(error)) => assert_eq!(error, "damaged"),
            (1 | 6 | 7 | 8 | 3, Err(error)) => assert!(error.contains("expected")),
            _ => panic!("wrong answer for {i}"),
        }
    }
}

#[test]
fn cancellation_or_owner_change_discards_in_flight_answers_and_wavs() {
    use std::cell::Cell;
    for during_conversion in [true, false] {
        let current = Cell::new(true);
        let path = std::cell::RefCell::new(PathBuf::new());
        let mut out = [None, None];
        let guard = || if current.get() { Ok(()) } else { Err(crate::jobs::CANCELLED.into()) };
        let result = run_group(&[0, 1], &mut out, 1, &guard, |i, wav| {
            assert_eq!(i, 0);
            std::fs::write(wav, [0]).unwrap();
            path.replace(wav.to_owned());
            current.set(!during_conversion);
            Ok(())
        }, |_| {
            assert!(!during_conversion);
            current.set(false);
            Ok(vec![Ok(Heard { text: "late".into(), words: Vec::new() })])
        });
        assert_eq!(result, Err(crate::jobs::CANCELLED.into()));
        assert!(out.iter().all(Option::is_none));
        assert!(!path.borrow().parent().unwrap().exists());
    }
}

#[test]
fn asr_preparation_uses_its_stage_backend_instead_of_other_stages() {
    let root = tempfile::tempdir().unwrap();
    let models = selection(
        root.path(),
        json!({"local_backend":"gpu", "asr_backend":"cpu", "sep_backend":"gpu", "diar_backend":"gpu"}),
    );
    // Parakeet v3 runs in the server's processor build
    let cpu = crate::engines::acpp::component(crate::engines::acpp::build_for("cpu").unwrap()).to_string();
    assert_eq!(missing_parts(root.path(), &models, "parakeet"), ["parakeet".to_string(), cpu]);
    selection(
        root.path(),
        json!({"local_backend":"cpu", "asr_backend":"gpu", "sep_backend":"cpu", "diar_backend":"cpu"}),
    );
    // CrisperWhisper: its weights, the language id on transcribe.cpp, and the server build of the card with its runtime
    let mut whisper: Vec<String> =
        ["crisperwhisper-turbo", "langid", crate::engines::models::tcpp_build(&models).dir()].map(String::from).to_vec();
    if let Ok(build) = crate::engines::acpp::build_for("gpu") {
        whisper.push(crate::engines::acpp::component(build).to_string());
        whisper.extend(crate::engines::acpp::runtime_component(build).map(String::from));
    }
    assert_eq!(missing_parts(root.path(), &models, "whisper"), whisper);
}

/// Russian speech VoxLingua107 names Belarusian goes to the model that knows Russian, in Russian, and so does speech
/// whose second candidate the model knows; speech in a language far from all of the model's (Georgian, Chinese) is
/// named as it is, for CrisperWhisper or a refusal by name.
#[test]
fn a_close_language_the_model_lacks_is_read_in_the_one_it_knows() {
    let parakeet = ["en", "ru", "uk", "de", "hr", "pl"];
    let ranked = |xs: &[(&str, f32)]| xs.iter().map(|(c, p)| (c.to_string(), *p)).collect::<Vec<_>>();
    assert_eq!(routed_language(&ranked(&[("be", 0.94), ("ru", 0.04), ("uk", 0.01)]), &parakeet).as_deref(), Some("ru"));
    assert_eq!(routed_language(&ranked(&[("be", 0.99), ("lt", 0.004), ("lv", 0.003)]), &parakeet).as_deref(), Some("ru"), "Belarusian alone: read as Russian");
    assert_eq!(routed_language(&ranked(&[("sl", 0.70), ("hr", 0.25), ("sr", 0.02)]), &parakeet).as_deref(), Some("hr"), "the second candidate is known");
    assert_eq!(routed_language(&ranked(&[("ka", 0.97), ("hy", 0.01), ("az", 0.01), ("ru", 0.005)]), &parakeet).as_deref(), Some("ka"), "Georgian is not read as Russian");
    assert_eq!(routed_language(&ranked(&[("zh", 0.90), ("yue", 0.05), ("ja", 0.03)]), &parakeet).as_deref(), Some("zh"));
    assert_eq!(routed_language(&ranked(&[("be", 0.94), ("ru", 0.04)]), &[]).as_deref(), Some("be"), "a recogniser that reads every language gets the language heard");
}

/// A project's language is the voice's only when the detector holds it likely: an English voice cloned into a Russian
/// project stays English, Russian heard as Belarusian is Russian, a project in «auto» names nothing.
#[test]
fn a_project_s_language_is_taken_only_when_the_detector_holds_it_likely() {
    let ranked = |xs: &[(&str, f32)]| xs.iter().map(|(c, p)| (c.to_string(), *p)).collect::<Vec<_>>();
    assert_eq!(hinted_language(&ranked(&[("en", 0.95), ("cy", 0.02), ("ga", 0.01), ("ru", 0.005)]), "ru"), None);
    assert_eq!(hinted_language(&ranked(&[("be", 0.60), ("ru", 0.40)]), "ru").as_deref(), Some("ru"));
    assert_eq!(hinted_language(&ranked(&[("be", 0.97), ("lt", 0.01), ("pl", 0.01)]), "ru").as_deref(), Some("ru"), "taken for its close language");
    assert_eq!(hinted_language(&ranked(&[("en", 0.95)]), "auto"), None);
}

#[test]
fn an_explicit_missing_recognizer_returns_an_error_without_installing() {
    let _language = crate::i18n::test_language("ru");
    let root = tempfile::tempdir().unwrap();
    let models = selection(root.path(), json!({"local_backend":"cpu", "asr_engine":"parakeet"}));
    let before = std::fs::read(models.join("active.json")).unwrap();
    assert_eq!(
        choice_of(root.path(), &models, "en", "voice", "whisper").unwrap_err(),
        t!("listen-whisper-missing")
    );
    assert!(!root.path().join("tools").exists());
    assert!(!models.join("whisper").exists());
    assert_eq!(std::fs::read(models.join("active.json")).unwrap(), before);
}

#[test]
fn each_request_resolves_current_selection_without_changing_previous_specification() {
    let root = tempfile::tempdir().unwrap();
    let models = selection(root.path(), json!({"local_backend":"cpu", "asr":"int8"}));
    for id in ["transcribe-engine-cpu", "parakeet", "parakeet-ultra"] {
        // installed means the markers at their pinned size: the content is not read here
        for m in crate::setup::manifest().iter().find(|c| c.id == id).unwrap().markers {
            let path = root.path().join(m.rel);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::File::create(path).unwrap().set_len(m.expect).unwrap();
        }
    }
    let first = choice(root.path(), &models, "en", "voice").unwrap();
    selection(root.path(), json!({"local_backend":"cpu", "asr":"ultra-int8"}));
    let second = choice(root.path(), &models, "en", "voice").unwrap();
    assert!(
        matches!(first, crate::engines::asr::AsrChoice::Server {model, choice: "cpu", ..} if model.id == "parakeet-v3")
    );
    assert!(
        matches!(second, crate::engines::asr::AsrChoice::Ggml {model, build: crate::engines::tcpp_asr::Build::Cpu, ..} if model.id == "parakeet-ultra")
    );
    assert_ne!(first.label(), second.label());
}

#[test]
fn an_explicit_engine_language_error_keeps_the_requested_engine() {
    let _language = crate::i18n::test_language("ru");
    let root = tempfile::tempdir().unwrap();
    let models = selection(root.path(), json!({"local_backend":"cpu"}));
    let err = choice_of(root.path(), &models, "zz", "voice", "nemotron").unwrap_err();
    assert_eq!(
        err,
        t!(
            "listen-gguf-lang",
            engine = crate::engines::tcpp_asr::model("nemotron").unwrap().name,
            lang = "zz".to_string()
        )
    );
}

#[test]
fn missing_parts_name_the_chosen_recogniser() {
    let root = tempfile::tempdir().unwrap();
    let models = root.path().join("models");
    let whisper = super::missing_parts(root.path(), &models, "whisper");
    assert!(whisper.iter().any(|id| id == "crisperwhisper-turbo"), "{whisper:?}");
    assert!(whisper.iter().any(|id| id == "langid"), "{whisper:?}");
    let nemotron = super::missing_parts(root.path(), &models, "nemotron");
    assert!(nemotron.iter().any(|id| id == "asr-gguf-nemotron"), "{nemotron:?}");
    assert!(!nemotron.iter().any(|id| id.starts_with("crisperwhisper")), "{nemotron:?}");
}

/// Outside the model's own languages the recording goes to CrisperWhisper, so «auto» picks the likeliest language it
/// can read: VoxLingua107 also names languages Whisper has no token for (Esperanto, Guarani, Interlingua).
#[test]
fn a_language_no_recogniser_knows_gives_way_to_the_likeliest_one_it_does() {
    let ranked = |cs: &[(&str, f32)]| cs.iter().map(|(c, p)| ((*c).to_string(), *p)).collect::<Vec<_>>();
    assert_eq!(recognisable_language(&ranked(&[("eo", 0.5), ("zh", 0.3), ("ru", 0.2)])).as_deref(), Some("zh"));
    assert_eq!(recognisable_language(&ranked(&[("ru", 0.6), ("be", 0.4)])).as_deref(), Some("ru"));
    // all candidates outside any recogniser: the top is named, to be refused by name
    assert_eq!(recognisable_language(&ranked(&[("gn", 0.7), ("ia", 0.3)])).as_deref(), Some("gn"));
    assert_eq!(recognisable_language(&[]), None);
}
