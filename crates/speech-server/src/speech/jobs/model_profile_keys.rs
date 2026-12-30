use super::*;
use sp::model_profile_tests::params;
use crate::engines::{audio8, profiles};

fn fixture(root: &Path) -> (SpeechPaths, SpeechProject) {
    let paths = SpeechPaths {
        repo_root: root.into(), workspace: root.join("workspace"),
        voices_dir: root.join("voices"), models_root: root.join("models"),
    };
    let mut book = sp::from_lines("Book", "First.\nSecond.", "Reader");
    book.settings.engine = audio8::ENGINE.into();
    book.settings.auto_stress = false;
    book.chapters[0].blocks[1].speaker = "Other".into();
    (paths, book)
}

#[test]
fn mat3_host_book_options_and_manual_stress_are_local() {
    let root = tempfile::tempdir().unwrap();
    let (paths, mut book) = fixture(root.path());
    book.settings.engine = speech_engines::catalog::MAT3.into();
    book.settings.lang = "ru".into();
    book.settings.params.seed_mode = "fixed".into();
    book.chapters[0].blocks[0].text = "З+амок.".into();
    book.chapters[0].blocks[1].text = "Зам+ок.".into();
    let cache = KeyLru::default();
    let read = |book: &SpeechProject| {
        let keys = keys_cached_in(&paths, book, &cache);
        book.blocks().map(|b| {
            let key = &keys[&b.id];
            assert_eq!(key.len(), 20);
            let options = prep_opts(&paths, book, "ru", book.engine_of(b), None, &[], false);
            let prepared = preparation::prepare(&b.text, &options).unwrap();
            assert_eq!(prepared.engine_text, b.text);
            assert_eq!(local_phrases(&prepared.text, "ru", book.engine_of(b), 200).0[0].0, b.text);
            key.clone()
        }).collect::<Vec<_>>()
    };
    let baseline = read(&book);
    for (key, value) in [("gender", "male"), ("emotion", "happy"), ("style", "calm"),
        ("ref_mode", "auto"), ("prev_text", "Вчера."), ("seed", "12")]
    {
        let mut params = book.settings.params.clone();
        if key == "seed" { params.seed = 12; } else { params.mat3.insert(key.into(), value.into()); }
        book.chapters[0].blocks[0].params = Some(params);
        let changed = read(&book);
        assert_ne!(baseline[0], changed[0], "{key}");
        assert_eq!(baseline[1], changed[1]);
    }
}

#[test]
#[ignore = "requires the verified Speech Mat-TTS release and installed generations"]
fn mat3_host_real_book_two_scenes() -> Result<(), String> {
    let root = PathBuf::from(std::env::var("MAT_ROOT").map_err(|e| e.to_string())?);
    let (mut paths, mut book) = fixture(&root);
    paths.models_root = crate::app::models_root(&root);
    book.settings.engine = speech_engines::catalog::MAT3.into();
    book.settings.lang = "ru".into();
    book.settings.params.seed_mode = "fixed".into();
    let mut first = book.settings.params.clone();
    first.mat3.insert("prev_text".into(), "Вчера я уехал.".into());
    first.mat3.insert("style".into(), "calm".into());
    book.chapters[0].blocks[0].params = Some(first);
    book.chapters[0].blocks[0].text = "За рекой стоял з+амок.".into();
    book.chapters[0].blocks[1].text = "Наконец наступила весна.".into();
    let pid = sp::new_id();
    let render = |index: usize| -> Result<Vec<f32>, String> {
        let block = &book.chapters[0].blocks[index];
        let (key, captured) = attempt_key(&paths, &book, block)?;
        let snapshot = captured?.ok_or("missing Mat-TTS snapshot")?;
        assert_eq!(key, keys_checked(&paths, &book)?[&block.id]);
        let (samples, _, take) = synth_local(&paths, &pid, &book, block, 1, &[], None, Some(&snapshot))?;
        assert_eq!(take.engine, snapshot.tag());
        assert!(samples.iter().all(|s| s.is_finite()));
        assert!(samples.iter().any(|s| s.abs() > 0.01));
        Ok(samples)
    };
    let independent = render(1)?;
    assert_ne!(render(0)?, independent);
    assert_eq!(render(1)?.len(), independent.len());
    tts_host::unload();
    Ok(())
}

#[test]
fn cached_role_edit_reopen_and_undo() {
    let root = tempfile::tempdir().unwrap();
    let (p, mut book) = fixture(root.path());
    let cache = KeyLru::default();
    let pid = sp::new_id();
    let read = |book: &SpeechProject| {
        crate::speech::save(&p.workspace, &pid, book).unwrap();
        let saved = crate::speech::load(&p.workspace, &pid).unwrap();
        let keys = keys_cached_in(&p, &saved, &cache);
        assert_eq!(keys, keys_checked(&p, &saved).unwrap());
        saved.blocks().map(|b| {
            let key = key_for_text(&p, &saved, b, &b.text);
            assert_eq!(keys[&b.id], key);
            assert_eq!(key.len(), 20);
            key
        }).collect::<Vec<_>>()
    };
    let old = read(&book);
    book.cast_params.insert("Reader".into(), params(1));
    let a = read(&book);
    book.cast_params.insert("Reader".into(), params(2));
    let b = read(&book);
    assert_ne!(a[0], old[0]);
    assert_ne!(a[0], b[0]);
    assert_eq!(a[1], old[1]);
    assert_eq!(b[1], old[1]);
    book.cast_params.insert("Reader".into(), params(1));
    assert_eq!(read(&book), a);
    book.cast_params.clear();
    assert_eq!(read(&book), old);
}

#[test]
fn model_key_omits_request_but_includes_session() {
    let a = params(1).model_profile.unwrap();
    let mut b = params(2).model_profile.unwrap();
    let key = |selection: &profiles::ProfileSelection| selection.model_key(audio8::ENGINE).unwrap();
    assert_eq!(key(&a), key(&b));
    b.session.insert("incremental_streaming".into(), profiles::Parameter::Flag(false));
    assert_ne!(key(&a), key(&b));
    let before_target = key(&b);
    b.target_id = Some(format!("t1-{}", "a".repeat(64)));
    assert_ne!(key(&b), before_target);
    let snapshot = tts_host::HostSnapshot::capture(Path::new("."), audio8::ENGINE, None).unwrap().unwrap();
    snapshot.select_profile(&a).unwrap();
    assert!(snapshot.select_profile(&b).is_err());
    let tts_host::HostSnapshot::Fixed { profile, .. } = snapshot else { panic!("fixed Audio8") };
    assert_eq!(profile.get(), Some(&key(&a)));
    assert!(a.model_key("higgs").is_err());
}

#[test]
fn invalid_inputs_cannot_hit_the_preparation_cache() {
    let root = tempfile::tempdir().unwrap();
    let (p, mut book) = fixture(root.path());
    book.settings.params = params(1);
    let cache = KeyLru::default();
    let valid = keys_cached_in(&p, &book, &cache);
    book.settings.params.model_profile.as_mut().unwrap().session.insert("seed".into(), profiles::Parameter::Integer(1));
    assert!(keys_checked(&p, &book).is_err());
    let first = book.blocks().next().unwrap();
    assert!(key_for_text(&p, &book, first, &first.text).starts_with('!'));
    assert_ne!(keys_cached_in(&p, &book, &cache), valid);
}

#[test]
fn same_name_new_audio_only_changes_library_inputs() {
    let root = tempfile::tempdir().unwrap();
    let (p, mut book) = fixture(root.path());
    book.settings.params = params(1);
    book.settings.voice = Some("Reader".into());
    book.chapters[0].blocks[1].own_ref = Some(sp::OwnRef {
        file: "own.wav".into(), text: "Sample.".into(), whole: true,
    });
    std::fs::create_dir_all(&p.voices_dir).unwrap();
    let path = p.voices_dir.join("Reader.wav");
    let cache = KeyLru::default();
    let record = |sample| crate::audio::wavio::write_mono_f32(&path, &vec![sample; 16000], 16000).unwrap();
    record(0.1);
    let modified = path.metadata().unwrap().modified().unwrap();
    let read = |sample| {
        record(sample);
        std::fs::File::options().write(true).open(&path).unwrap().set_modified(modified).unwrap();
        let keys = keys_cached_in(&p, &book, &cache);
        for b in book.blocks() {
            assert_eq!(keys[&b.id], key_for_text(&p, &book, b, &b.text));
        }
        keys
    };
    let a = read(0.1);
    let b = read(0.2);
    let blocks = &book.chapters[0].blocks;
    assert_ne!(a[&blocks[0].id], b[&blocks[0].id]);
    assert_eq!(a[&blocks[1].id], b[&blocks[1].id]);
    assert_eq!(read(0.1), a);
}

#[test]
fn continuation_tracks_the_recorded_take_not_the_sources_current_settings() {
    let root = tempfile::tempdir().unwrap();
    let (p, mut book) = fixture(root.path());
    book.settings.engine = "higgs".into();
    let mut row = crate::components::capabilities::route(
        "audio.cpp", "higgs_audio_tts", "higgs", "clon", acpp_server::Mode::Streaming, false,
    );
    row["planned_backend"] = "cpu".into();
    book.settings.params.model_profile = Some(serde_json::from_value(json!({"route_id":profiles::route_id(&row)})).unwrap());
    book.settings.continuation = true;
    let source = &mut book.chapters[0].blocks[0];
    source.active = Some(1);
    source.takes.push(Take { n: 1, duration: 2.0, file: "a.flac".into(), key: "a".into(), ..Default::default() });
    let read = |book: &SpeechProject| {
        let b = &book.chapters[0].blocks[1];
        let key = key_for_text(&p, book, b, &b.text);
        assert_eq!(keys_checked(&p, book).unwrap()[&b.id], key);
        key
    };
    let a = read(&book);
    book.chapters[0].blocks[0].params = Some(tts_host::Params::default());
    assert_eq!(read(&book), a);
    book.chapters[0].blocks[0].takes[0].key = "b".into();
    assert_ne!(read(&book), a);
    book.chapters[0].blocks[0].takes[0].key = "a".into();
    assert_eq!(read(&book), a);
}
