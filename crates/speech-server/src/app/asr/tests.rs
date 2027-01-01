use super::*;

#[test]
fn tinyasr_matches_whole_catalog_tags_before_region_normalization() {
    use super::super::component_sessions::tinyasr::{languages_for, PACKS};
    for &(unit, _, _) in PACKS {
        for &tag in languages_for(unit) {
            let alias = tag.to_ascii_uppercase().replace('-', "_");
            assert_eq!(tinyasr_language(&alias), Some(tag));
            let (language, packages) = tinyasr_options(&alias);
            assert_eq!(language, tag);
            assert_eq!(tinyasr_options(&format!("{alias}_u_hc_h12")).0, tag);
            assert!(packages.iter().any(|id| id == unit));
            assert!(packages.iter().all(|id| languages_for(id).contains(&tag)));
        }
    }
    for (locale, base) in [
        ("ru-RU", "ru"), ("EN_us", "en"), ("es-419", "es"), ("en-001", "en"),
        ("en-US-u-hc-h12", "en"), ("es_419_u_nu_latn", "es"), ("ru-x-a", "ru"),
        ("en-u-ca-gregory-x-test", "en"),
    ] {
        assert_eq!(tinyasr_language(locale), None);
        assert_eq!(tinyasr_options(locale), tinyasr_options(base));
    }
    for bad in ["zh-Latn", "uz-Hant", "ru-Cyrl-US", "uz-Latin-Russian-extra", "ru-../",
        "es-41", "es-4A9", "en-0001", "en-001-Latn", "zh-Latn-CN-u-hc-h12",
        "uz-Hant-u-nu-latn", "en-US-u", "en-US-u-x-test", "en-US-u-../"] {
        assert_eq!(tinyasr_language(bad), None);
        assert!(tinyasr_options(bad).1.is_empty());
    }
    let _language = crate::i18n::test_language("ru");
    assert_eq!(tinyasr_options("auto"), tinyasr_options("ru"));
    assert_eq!(tinyasr_language("auto"), None);
}

#[test]
fn eng_helpers_explicit_language_skips_detection_and_auto_requires_a_result() {
    use dub_asr::acpp::whisper_language;
    use acpp_server::language::heard_language;
    assert_eq!(whisper_language(" pt-BR ", || unreachable!()).unwrap(), "pt");
    assert!(whisper_language("eo", || unreachable!()).is_err());
    assert!(heard_language(&[0.; 7999], 8000, |_| unreachable!()).is_err());
    assert!(heard_language(&[0.; 8000], 8000, |_| Ok(Vec::new())).is_err());
    assert!(heard_language(&[0.; 8000], 8000, |_| Ok(vec![("eo".into(), 1.)])).is_err());
}

fn reference_catalog<'a>(repo: &'a Path, root: &'a Path) -> ReferenceCatalog<'a> {
    ReferenceCatalog {
        repo, root, label: AsrChoice::describe,
        installed: &|_, _, _| true,
        resolve: |repo, root, selection| {
            if selection["asr_engine"] != "whisper" {
                return models::resolve_asr_choice(repo, root, selection);
            }
            if !root.join(crate::engines::acpp::CRISPERWHISPER_DIR).join("model.safetensors").is_file() {
                return models::resolve_asr_choice(repo, root, &json!({"asr_engine":"parakeet","asr":"int8"}));
            }
            AsrChoice::CrisperWhisper {
                repo_root: repo.into(), models_root: root.into(), choice: "cpu", langid_choice: "cpu",
            }
        },
    }
}

#[test]
fn new_profile_prefers_local_tinyasr_without_overwriting_prior_recognizers() {
    assert!(tinyasr_default(&json!({}), true));
    assert!(!tinyasr_default(&json!({}), false));
    for previous in [json!({"asr_engine":"parakeet"}), json!({"asr":"int8"}),
        json!({"or_asr_on":"1"}), json!({"asr_engine":"whisper"})] {
        assert!(!tinyasr_default(&previous, true));
        assert!(tinyasr_requested(&previous, "tinyasr"));
    }
    assert!(tinyasr_default(&json!({"asr_engine":"tinyasr"}), false));
    assert!(!tinyasr_requested(&json!({"asr_engine":"tinyasr"}), "gigaam"));
    for &(unit, _, _) in super::super::component_sessions::tinyasr::PACKS {
        assert!(models::is_selection_value("tinyasr_pack", unit));
    }
    for malformed in ["", "en", "../tinyasr-ru", "tinyasr-engine", "tinyasr-silero", "auto "] {
        assert!(!models::is_selection_value("tinyasr_pack", malformed));
    }
}

#[test]
fn eng_stream_selection_reference_ids_are_strict_and_the_resolver_cannot_substitute() {
    assert_eq!(parse_reference_asr(None), Ok(None));
    assert_eq!(parse_reference_asr(Some(&json!("auto"))), Ok(None));
    for bad in [json!(null), json!(1), json!({}), json!(""), json!(" Auto"), json!("whisper"),
        json!("gigaam"), json!("parakeet"), json!("../nemotron"), json!("nemotron ")] {
        assert!(parse_reference_asr(Some(&bad)).is_err());
    }
    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path();
    let root = selection(repo, json!({"asr_backend":"cpu","asr":"ultra-int8","asr_engine":"parakeet","secret":"private"}));
    let before = std::fs::read(root.join("active.json")).unwrap();
    let whisper = root.join(crate::engines::acpp::CRISPERWHISPER_DIR).join("model.safetensors");
    let catalog = reference_catalog(repo, &root);
    assert!(catalog.choices("ru", Some("crisperwhisper-turbo")).is_empty());
    std::fs::create_dir_all(whisper.parent().unwrap()).unwrap();
    std::fs::write(&whisper, [0]).unwrap();
    for id in ["nemotron","parakeet-v3","parakeet-ultra","crisperwhisper-turbo","gigaam-v4","gigaam-multilingual"] {
        let request = parse_reference_asr(Some(&json!(id))).unwrap();
        let (_, receipt) = reference_with(&catalog, "RU_ru", "A", request.as_deref(), || unreachable!(),
            |choice, lang| {
                assert_eq!(reference_id(choice), id);
                assert_eq!(lang, "ru");
                Ok(Heard { text:"one".into(), words:vec![] })
            }).unwrap();
        assert_eq!(receipt["id"], id);
        assert_eq!(receipt["language"], "ru");
        assert!(!receipt["label"].as_str().unwrap().is_empty());
    }
    assert_eq!(reference_id(&catalog.choices("ru", None)[0]), "parakeet-ultra");
    let exe = repo.join("server");
    let library = repo.join("library");
    std::fs::write(&exe, [0]).unwrap();
    assert!(server_ready(&exe, true, || panic!("external server uses its own libraries")));
    let installed = |_: &Path, _: &Path, spec: &AsrChoice| {
        reference_id(spec) == "crisperwhisper-turbo" && server_ready(&exe, false, || library.is_file())
    };
    let catalog = ReferenceCatalog { installed: &installed, ..catalog };
    assert_eq!(catalog.options("zh")["models"], json!([]));
    std::fs::write(&library, [0]).unwrap();
    let options = catalog.options("zh-CN");
    assert_eq!(options["language"], "zh");
    assert_eq!(options["preferred"], "crisperwhisper-turbo");
    assert_eq!(options["models"].as_array().unwrap().len(), 1);
    assert_eq!(options["models"][0]["id"], "crisperwhisper-turbo");
    assert!(!options.to_string().contains("private"));
    std::fs::remove_file(&library).unwrap();
    assert_eq!(catalog.options("zh")["models"], json!([]));
    std::fs::write(&library, [0]).unwrap();
    std::fs::remove_file(&exe).unwrap();
    assert!(!server_ready(&exe, true, || true));
    assert_eq!(catalog.options("zh")["models"], json!([]));
    std::fs::write(&exe, [0]).unwrap();
    std::fs::remove_file(&whisper).unwrap();
    assert!(catalog.choices("ru", Some("crisperwhisper-turbo")).is_empty());
    assert_eq!(reference_asr_options(repo, &root, "auto").unwrap(), json!({"language":null,"preferred":null,"models":[]}));
    assert_eq!(std::fs::read(root.join("active.json")).unwrap(), before);
}

#[test]
fn reference_options_and_execution_require_complete_server_components() {
    use crate::setup::{Component, Delivery, Extract, FileSpec, Marker, Requirement};
    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path();
    let root = selection(repo, json!({"asr_backend":"cpu","asr_engine":"nemotron"}));
    let whisper = root.join(crate::engines::acpp::CRISPERWHISPER_DIR);
    let tools = repo.join("tools");
    std::fs::create_dir_all(&whisper).unwrap();
    std::fs::create_dir_all(&tools).unwrap();
    let weights = whisper.join("model.safetensors");
    let config = whisper.join("config.json");
    let gguf = tools.join("test.gguf");
    let exe = tools.join("server");
    let component = |id: &'static str, markers: &'static [Marker], files: &'static [FileSpec]| Component {
        id, name: id.into(), purpose: String::new(), requirement: Requirement::Optional,
        delivery: Delivery::Download, size: 0, files, markers, external_url: None,
    };
    let manifest = [
        component("asr-gguf-nemotron", &[Marker { rel: "tools/test.gguf", expect: 4 }], &[]),
        component("audiocpp-cpu", &[Marker { rel: "tools/server", expect: 3 }], &[]),
        component("crisperwhisper-turbo", &[], &[
            FileSpec { url: "", dest_rel: "models/crisperwhisper2-turbo/model.safetensors", size: 5, sha256: "", extract: Extract::None },
            FileSpec { url: "", dest_rel: "models/crisperwhisper2-turbo/config.json", size: 2, sha256: "", extract: Extract::None },
        ]),
    ];
    let installed = |_: &Path, _: &Path, spec: &AsrChoice| {
        server_weights_ready(repo, &root, &manifest, spec, Some(&whisper))
            && server_ready(&exe, false, || component_ready(repo, &manifest, "audiocpp-cpu"))
    };
    let catalog = ReferenceCatalog { installed: &installed, ..reference_catalog(repo, &root) };
    std::fs::write(&exe, [0; 3]).unwrap();
    std::fs::write(&gguf, [0]).unwrap();
    std::fs::write(&weights, [0; 5]).unwrap();
    assert_eq!(catalog.options("zh")["models"], json!([]));
    std::fs::write(&config, b"{}").unwrap();
    assert_eq!(catalog.options("zh")["preferred"], "crisperwhisper-turbo");
    assert!(reference_with(&catalog, "zh", "A", Some("nemotron"), || unreachable!(), |_, _| unreachable!()).is_err());
    let (_, receipt) = reference_with(&catalog, "zh", "A", None, || unreachable!(), |spec, _| {
        assert_eq!(reference_id(spec), "crisperwhisper-turbo");
        Ok(Heard { text: "text".into(), words: vec![] })
    }).unwrap();
    assert_eq!(receipt["id"], "crisperwhisper-turbo");
    std::fs::write(&gguf, [0; 4]).unwrap();
    assert_eq!(catalog.options("zh")["preferred"], "nemotron");
    std::fs::write(&exe, [0]).unwrap();
    assert_eq!(catalog.options("zh")["models"], json!([]));
    assert!(reference_with(&catalog, "zh", "A", None, || unreachable!(), |_, _| unreachable!()).is_err());
    assert!(server_ready(&exe, true, || unreachable!()));
    std::fs::write(&weights, [0]).unwrap();
    let spec = (catalog.resolve)(repo, &root, &json!({"asr_engine":"whisper"}));
    assert!(!server_weights_ready(repo, &root, &manifest, &spec, Some(&whisper)));
}

#[test]
fn chinese_reference_prefers_the_current_compatible_model_or_the_first_available() {
    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path();
    let root = repo.join("models");
    let whisper = root.join(crate::engines::acpp::CRISPERWHISPER_DIR).join("model.safetensors");
    std::fs::create_dir_all(whisper.parent().unwrap()).unwrap();
    std::fs::write(whisper, [0]).unwrap();
    let catalog = ReferenceCatalog {
        installed: &|_, _, spec| matches!(reference_id(spec), "nemotron" | "crisperwhisper-turbo"),
        ..reference_catalog(repo, &root)
    };
    for (engine, variant, preferred, other) in [
        ("parakeet", "ultra-int8", "nemotron", "crisperwhisper-turbo"),
        ("whisper", "", "crisperwhisper-turbo", "nemotron"),
    ] {
        selection(repo, json!({"asr_backend":"cpu","asr_engine":engine,"asr":variant}));
        let options = catalog.options("zh-CN");
        assert_eq!(options["preferred"], preferred);
        assert_eq!(options["models"].as_array().unwrap().len(), 2);
        assert_eq!(options["models"][0]["id"], preferred);
        assert_eq!(options["models"][1]["id"], other);
        assert_eq!(catalog.options("ZH_cn"), options);
        let (_, receipt) = reference_with(&catalog, "zh-CN", "A", None, || unreachable!(), |choice, lang| {
            assert_eq!((reference_id(choice), lang), (preferred, "zh"));
            Ok(Heard { text: "你好".into(), words: vec![] })
        }).unwrap();
        assert_eq!(receipt["id"], preferred);
    }
}

#[test]
fn reference_auto_uses_an_installed_model_but_honours_explicit_tinyasr() {
    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path();
    let root = selection(repo, json!({"asr_backend":"cpu","tinyasr_pack":"auto"}));
    let catalog = ReferenceCatalog {
        installed: &|_, _, spec| reference_id(spec) == "gigaam-v4",
        ..reference_catalog(repo, &root)
    };
    let (_, receipt) = reference_with(&catalog, "auto", "A", None,
        || Ok(vec![("ru".into(), 0.9), ("en".into(), 0.1)]),
        |choice, lang| {
            assert_eq!((reference_id(choice), lang), ("gigaam-v4", "ru"));
            Ok(Heard { text: "текст".into(), words: vec![] })
        }).unwrap();
    assert_eq!(receipt["id"], "gigaam-v4");
    selection(repo, json!({"tinyasr_pack":"tinyasr-en-ru-uk"}));
    assert!(reference_with(&catalog, "ru", "A", None, || unreachable!(), |_, _| unreachable!()).is_err());
    selection(repo, json!({"asr_engine":"tinyasr","tinyasr_pack":"tinyasr-zh"}));
    let result = reference_with(&catalog, "zh_Hant", "A", None, || unreachable!(), |_, _| unreachable!());
    assert!(matches!(result, Err(e) if e == t!("voice-reference-asr-override",
        engine = "tinyasr".to_string(), lang = "zh_Hant".to_string())));
    assert!(reference_with(&catalog, "ru", "A", None, || unreachable!(), |_, _| unreachable!()).is_err());
}

#[test]
fn reference_detection_requires_a_clear_first_language_even_if_only_second_is_supported() {
    let scores = |a, b| vec![("zh".to_string(), a), ("ru".to_string(), b)];
    assert_eq!(confident_language(&scores(0.65, 0.4)).unwrap(), "zh");
    for bad in [vec![], vec![("ru".into(), 1.0)], scores(0.649, 0.1), scores(0.65, 0.401),
        scores(f32::NAN, 0.0), scores(1.1, 0.0), scores(0.8, -0.1), scores(0.1, 0.9),
        vec![("ru".into(), 0.8), ("ru".into(), 0.2)], vec![("??".into(), 0.8), ("ru".into(), 0.2)]] {
        assert!(confident_language(&bad).is_err());
    }
    let tmp = tempfile::tempdir().unwrap();
    let root = selection(tmp.path(), json!({"asr_backend":"cpu"}));
    let catalog = reference_catalog(tmp.path(), &root);
    let russian = ReferenceCatalog { installed: &|_, _, c| reference_id(c) == "gigaam-v4", ..reference_catalog(tmp.path(), &root) };
    assert!(reference_with(&russian, "", "A", None, || Ok(scores(0.8, 0.2)), |_,_| unreachable!()).is_err());
    let checks = std::cell::Cell::new(0);
    let disappearing = ReferenceCatalog {
        installed: &|_, _, _| checks.replace(checks.get()+1) == 0, ..reference_catalog(tmp.path(), &root)
    };
    assert!(reference_with(&disappearing, "ru", "A", Some("gigaam-v4"), || unreachable!(), |_,_| unreachable!()).is_err());
    assert_eq!(checks.get(), 2);
    for reason in [crate::jobs::CANCELLED, "failure"] {
        let result = reference_with(&catalog, "auto", "A", None, || Ok(vec![("ru".into(), 0.9), ("zh".into(), 0.1)]),
            |choice, lang| {
                assert_eq!((reference_id(choice), lang), ("parakeet-v3", "ru"));
                Err(reason.into())
            });
        assert!(matches!(result, Err(e) if e == reason));
    }
}

fn selection(root: &Path, value: serde_json::Value) -> std::path::PathBuf {
    let models = root.join("models");
    std::fs::create_dir_all(&models).unwrap();
    std::fs::write(models.join("active.json"), value.to_string()).unwrap();
    models
}

#[test]
fn eng_stream_selection_qc_uses_the_chosen_model_before_installation_and_detects_a_switch() {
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
fn eng_stream_selection_preparation_uses_its_stage_backend_instead_of_other_stages() {
    let root = tempfile::tempdir().unwrap();
    let models = selection(
        root.path(),
        json!({"local_backend":"gpu", "asr_backend":"cpu", "sep_backend":"gpu", "diar_backend":"gpu"}),
    );
    // Parakeet v3 runs in the server's processor build
    let cpu = crate::engines::acpp::component(crate::engines::acpp::build_for("cpu").unwrap()).to_string();
    assert_eq!(missing_parts(root.path(), &models, "parakeet"), ["parakeet".to_string(), cpu.clone()]);
    selection(
        root.path(),
        json!({"local_backend":"cpu", "asr_backend":"gpu", "langid_backend":"cpu", "sep_backend":"cpu", "diar_backend":"cpu"}),
    );
    let mut whisper = vec!["crisperwhisper-turbo".to_string(), "langid".to_string()];
    let gpu = acpp::build_for("gpu");
    if let Ok(build) = &gpu {
        whisper.push(acpp::component(*build).to_string());
        whisper.extend(acpp::runtime_component(*build).map(String::from));
    }
    let mut split = whisper.clone();
    if !split.contains(&cpu) {
        split.insert(2, cpu);
    }
    let check = |expected: Vec<String>| {
        let parts = missing_for_selection(root.path(), &models, "whisper", models::load_selection(&models));
        if gpu.is_ok() {
            assert_eq!(parts.unwrap(), expected);
        } else {
            assert!(parts.is_err());
            assert!(missing_parts(root.path(), &models, "whisper").is_empty());
        }
    };
    check(split);
    selection(
        root.path(),
        json!({"local_backend":"cpu", "asr_backend":"gpu", "sep_backend":"cpu", "diar_backend":"cpu"}),
    );
    check(whisper);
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
fn eng_stream_selection_restart_preserves_the_original_on_rejected_device_changes() {
    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path();
    for engine in ["nemotron", "whisper"] {
        let original = json!({"asr_engine":engine, "asr_backend":"cpu", "langid_backend":"cpu"});
        let root = selection(repo, original.clone());
        let session = CheckModel::selected(repo, &root).unwrap();
        for key in ["asr_backend", "langid_backend"] {
            let mut changed = original.clone();
            changed[key] = json!("auto");
            selection(repo, changed);
            assert!(session.verify(repo, &root, false).is_err());
            let mut changed = original.clone();
            changed["device_selection"][key] = json!({"backend":"gpu","target":"other","indexed":true});
            selection(repo, changed);
            assert!(session.verify(repo, &root, false).is_err());
            let mut invalid = original.clone();
            invalid[key] = json!("invalid");
            selection(repo, invalid.clone());
            assert!(missing_for_selection(repo, &root, "", invalid).is_err());
            assert!(session.verify(repo, &root, false).is_err());
            selection(repo, original.clone());
            session.verify(repo, &root, false).unwrap();
        }
    }
}

#[test]
fn eng_remove_eng_stream_selection_auto_requires_language_helper_and_compatible_server() {
    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path();
    let root = selection(repo, json!({"asr_engine":"nemotron", "asr_backend":"cpu"}));
    let build = acpp::build_for("cpu").unwrap();
    let model = recognition::model("nemotron").unwrap();
    let weights = acpp_server::recognition::model_path(&root, model);
    let exe = acpp::exe(repo, build);
    assert!(exe.starts_with(repo));
    std::fs::create_dir_all(&exe).unwrap();
    std::fs::create_dir_all(weights.parent().unwrap()).unwrap();
    std::fs::write(&weights, b"truncated GGUF").unwrap();
    assert_eq!(missing_parts(repo, &root, ""), [model.component, "langid", acpp::component(build)]);
    assert!(choice(repo, &root, "ru", "voice").is_err());
    std::fs::remove_dir(&exe).unwrap();
    install_markers(repo, acpp::component(build));
    assert!(acpp::program(repo, build).unwrap().ready(repo, build));
    assert!(choice(repo, &root, "ru", "voice").is_err());
    assert!(choice(repo, &root, "auto", "voice").is_err());
    assert_eq!(missing_parts(repo, &root, ""), [model.component, "langid", acpp::component(build)]);
    let helper = acpp_server::recognition::helper_path(&root, &LANGID);
    std::fs::create_dir_all(helper.parent().unwrap()).unwrap();
    std::fs::File::create(&helper).unwrap().set_len(LANGID.download.size).unwrap();
    assert!(missing_parts(repo, &root, "").contains(&"langid".to_owned()));
}

fn install_markers(repo: &Path, id: &str) {
    for marker in crate::setup::manifest().iter().find(|c| c.id == id).unwrap().markers {
        let path = repo.join(marker.rel);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::File::create(path).unwrap().set_len(marker.expect).unwrap();
    }
}

#[test]
fn eng_stream_selection_each_request_resolves_current_selection_without_changing_previous_specification() {
    let root = tempfile::tempdir().unwrap();
    let models = selection(root.path(), json!({"local_backend":"cpu", "asr":"int8"}));
    let first = CheckModel::selected(root.path(), &models).unwrap().0;
    selection(root.path(), json!({"local_backend":"cpu", "asr":"ultra-int8"}));
    let second = CheckModel::selected(root.path(), &models).unwrap().0;
    assert!(
        matches!(first, crate::engines::asr::AsrChoice::Server {model, choice: "cpu", ..} if model.id == "parakeet-v3")
    );
    assert!(
        matches!(second, AsrChoice::Server {model, choice: "cpu", langid_choice: "cpu", ..} if model.id == "parakeet-ultra")
    );
    assert_ne!(first.label(), second.label());
}

#[test]
#[ignore = "SPEECH_LEGACY_MODELS and SPEECH_STUDIO_AUDIOCPP_SERVER: installed GGUFs, no network"]
fn eng_stream_selection_verified_models_and_server() {
    let old = std::path::PathBuf::from(std::env::var_os("SPEECH_LEGACY_MODELS").unwrap());
    let studio = tempfile::tempdir().unwrap();
    let repo = studio.path();
    let root = selection(repo, json!({"asr_engine":"nemotron", "local_backend":"cpu"}));
    let copy = |source: std::path::PathBuf, target: std::path::PathBuf| {
        std::fs::create_dir_all(target.parent().unwrap()).unwrap();
        std::fs::copy(source, target).unwrap();
    };
    for id in [acpp::NEMOTRON, acpp::PARAKEET, acpp::ULTRA] {
        let model = recognition::model(id).unwrap();
        let folder = if id == acpp::PARAKEET { "asr-gguf-parakeet" } else { model.dir };
        copy(old.join(folder).join(model.file), acpp_server::recognition::model_path(&root, model));
    }
    assert!(choice(repo, &root, "ru", "voice").is_ok());
    assert!(choice(repo, &root, "auto", "voice").is_err());
    assert_eq!(missing_parts(repo, &root, ""), ["langid"]);
    copy(acpp_server::recognition::helper_path(&old, &LANGID), acpp_server::recognition::helper_path(&root, &LANGID));
    assert!(missing_parts(repo, &root, "").is_empty());
    assert_eq!(reference_id(&choice(repo, &root, "auto", "voice").unwrap()), acpp::NEMOTRON);
    selection(repo, json!({"local_backend":"cpu","asr":"int8"}));
    let first = choice(repo, &root, "en", "voice").unwrap();
    selection(repo, json!({"local_backend":"cpu","asr":"ultra-int8"}));
    let second = choice(repo, &root, "en", "voice").unwrap();
    assert_eq!(reference_id(&first), acpp::PARAKEET);
    assert_eq!(reference_id(&second), acpp::ULTRA);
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
            engine = recognition::model("nemotron").unwrap().name,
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

#[test]
fn file_auto_uses_an_installed_recognizer_only_without_a_pin() {
    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path();
    let root = selection(repo, json!({"asr_backend":"cpu"}));
    let available = |_: &Path, _: &Path, c: &AsrChoice| reference_id(c) == "parakeet-v3";
    let catalog = ReferenceCatalog { installed: &available, ..reference_catalog(repo, &root) };
    let automatic = json!({"asr_backend":"cpu"});
    assert_eq!(reference_id(&catalog.automatic_file(&automatic, "", "ru").unwrap()), "parakeet-v3");
    assert!(catalog.automatic_file(&automatic, "", "auto").is_none());
    assert!(catalog.automatic_file(&automatic, "tinyasr", "ru").is_none());
    for pinned in [json!({"asr_engine":"tinyasr"}), json!({"tinyasr_pack":"tinyasr-en-ru-uk"}),
        json!({"asr":"ultra-int8"}), json!({"or_asr_on":"1"})] {
        assert!(catalog.automatic_file(&pinned, "", "ru").is_none());
    }
    let empty = ReferenceCatalog { installed: &|_,_,_| false, ..catalog };
    assert!(empty.automatic_file(&automatic, "", "ru").is_none());
}
