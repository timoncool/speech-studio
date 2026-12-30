use super::*;
use axum::body::to_bytes;
use tower::ServiceExt;

#[test]
fn private_snapshot_is_scoped_expiring_and_single_use() {
    let plans = Plans::default();
    let snapshot = json!({"rev":1, "audio":"a", "pid":"book", "bid":"line"});
    let token = plans.issue("window:main".into(), snapshot.clone()).unwrap();
    assert!(plans.consume("window:other", token, &snapshot).is_err());
    let mut changed = snapshot.clone();
    changed["audio"] = json!("b");
    assert!(plans.consume("window:main", token, &changed).is_err());
    assert_eq!(plans.consume("window:main", token, &snapshot).unwrap(), snapshot);
    assert!(plans.consume("window:main", token, &snapshot).is_err());
    let token = plans.issue("window:main".into(), snapshot.clone()).unwrap();
    plans.0.lock().unwrap()[0].expires = Instant::now();
    assert!(plans.consume("window:main", token, &snapshot).is_err());
}

#[test]
fn one_actual_phrase_only() {
    assert_eq!(single_phrase("З+амок.").unwrap(), "За́мок.");
    assert_eq!(single_phrase("Замок. Замок.").unwrap_err(), "multiple_phrases");
    assert!(single_phrase(&"замок ".repeat(60)).is_err());
}

fn fixture(paths: &jobs::SpeechPaths, source: &str) -> project::SpeechProject {
    let mut book = project::from_text("Book", source, "Reader");
    book.settings.engine = supertonic::ENGINE.into();
    book.settings.lang = "ru".into();
    book.settings.auto_stress = false;
    book.settings.normalize = false;
    book.settings.voice = Some("F1".into());
    book.settings.params.seed_mode = "inc".into();
    book.settings.params.seed = 40;
    let block = &mut book.chapters[0].blocks[0];
    block.id = "line".into();
    block.voice = Some("F1".into());
    block.text = source.into();
    let dir = jobs::takes_dir(paths, "book");
    std::fs::create_dir_all(&dir).unwrap();
    let wav = dir.join("line-3.wav");
    let mut writer = hound::WavWriter::create(&wav, hound::WavSpec {
        channels: 1, sample_rate: 24000, bits_per_sample: 16, sample_format: hound::SampleFormat::Int,
    }).unwrap();
    for _ in 0..2400 { writer.write_sample(12i16).unwrap(); }
    writer.finalize().unwrap();
    let key = jobs::block_identity(paths, &book, &book.chapters[0].blocks[0]).unwrap().render;
    let block = &mut book.chapters[0].blocks[0];
    block.active = Some(3);
    block.takes.push(project::Take {
        n: 3, file: "line-3.wav".into(), bytes: wav.metadata().unwrap().len(), duration: 0.1,
        source: "synth".into(), voice: "F1".into(), engine: "supertonic:int8".into(), seed: 42,
        key, text: source.into(), native_speed: 1.0, ..Default::default()
    });
    book
}

#[test]
fn real_preparation_preserves_seed_and_rejects_dictionary_and_fixture_substitution() {
    let root = tempfile::tempdir().unwrap();
    let paths = jobs::SpeechPaths {
        repo_root: root.path().to_path_buf(),
        workspace: root.path().join("workspace"),
        models_root: root.path().join("models"),
        voices_dir: root.path().join("voices"),
    };
    for literal in ["ёлка", "е\u{308}лка", "з+амок", "за́мок"] {
        let mut book = fixture(&paths, literal);
        let inspect = |book: &project::SpeechProject| {
            source(&paths, "book", book, &book.chapters[0].blocks[0], 3, &words::scan(literal))
        };
        let (prepared, snapshot) = inspect(&book).unwrap();
        assert_eq!(snapshot["params"]["seed"], 42);
        assert_eq!(snapshot["params"]["seed_mode"], "fixed");
        assert_eq!(snapshot["voice"], "F1");
        let marked = words::mark(literal, &prepared, 0, 1).unwrap();
        assert_eq!(marked.matches('+').count(), 1);
        assert_eq!(single_phrase(&marked).unwrap().matches('\u{301}').count(), 1);
        book.settings.lang = "en".into();
        assert_eq!(inspect(&book).unwrap_err(), "unsupported_language");
        book.settings.lang = "ru".into();
        book.settings.engine = crate::engines::models::DRAMA_TTS.into();
        assert_eq!(inspect(&book).unwrap_err(), "missing_contract");
    }
    let mut book = fixture(&paths, "замок");
    let block = &book.chapters[0].blocks[0];
    let list = words::scan(&block.text);
    let mut stale = book.clone();
    stale.chapters[0].blocks[0].active = Some(2);
    assert_eq!(source(&paths, "book", &stale, &stale.chapters[0].blocks[0], 3, &list).unwrap_err(), "stale_take");
    stale.chapters[0].blocks[0].active = Some(3);
    stale.chapters[0].blocks[0].takes[0].key.clear();
    assert_eq!(source(&paths, "book", &stale, &stale.chapters[0].blocks[0], 3, &list).unwrap_err(), "stale_take");
    book.dictionary.push(crate::text::pron_dict::Entry {
        id: "replace".into(), find: "замок".into(), say: "дворец".into(), ..Default::default()
    });
    let block = &book.chapters[0].blocks[0];
    assert_eq!(source(&paths, "book", &book, block, 3, &words::scan(&block.text)).unwrap_err(), "unmapped_text");
}

#[tokio::test]
async fn preview_second_occurrence_without_writing_or_synthesizing() {
    if !crate::mcp::isolated_test("speech::stress_audition::tests::preview_second_occurrence_without_writing_or_synthesizing") {
        return;
    }
    let root = tempfile::tempdir().unwrap();
    let state = AppState::new(root.path());
    let paths = api::paths(&state);
    let book = fixture(&paths, "замок замок");
    storage::save(&paths.workspace, "book", &book).unwrap();
    let file = crate::speech::project_path(&paths.workspace, "book");
    let before = std::fs::read(&file).unwrap();
    assert!(jobs::queue_of("book").is_empty());
    let api = crate::build_router(state);
    let post = |operation, body| {
        let request = AppState::author_stress_audition_request(8797, "book", "line", 1, operation, body).unwrap();
        api.clone().oneshot(request)
    };
    let words = post("words", json!({"take":3})).await.unwrap();
    assert_eq!(words.status(), StatusCode::OK);
    let reply: Value = serde_json::from_slice(&to_bytes(words.into_body(), usize::MAX).await.unwrap()).unwrap();
    assert_eq!(reply["words"][1]["vowels"], json!([7,9]));
    let body = json!({"take":3,"selection":{"start":6,"end":11,"literal":"замок","vowel":1}});
    let response = post("preview", body.clone()).await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let reply: Value = serde_json::from_slice(&to_bytes(response.into_body(), usize::MAX).await.unwrap()).unwrap();
    assert_eq!(reply["source"], "замок замок");
    assert_eq!(reply["lexical"], "замок зам+ок");
    assert_eq!(reply["engine_text"], "замок замо́к");
    assert!(uuid::Uuid::parse_str(reply["preview_token"].as_str().unwrap()).is_ok());
    for (field, value) in [("start", json!(5)), ("literal", json!("Замок")), ("vowel", json!(2)), ("ipa", json!("[tag]"))] {
        let mut invalid = body.clone();
        invalid["selection"][field] = value;
        assert_eq!(post("preview", invalid).await.unwrap().status(), StatusCode::UNPROCESSABLE_ENTITY);
    }
    for field in ["seed", "voice", "wire"] {
        let mut forged = body.clone();
        forged[field] = json!(1);
        assert_eq!(post("preview", forged).await.unwrap().status(), StatusCode::BAD_REQUEST);
    }
    let mut foreign = body;
    foreign["take"] = json!(2);
    assert_eq!(post("preview", foreign).await.unwrap().status(), StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(std::fs::read(file).unwrap(), before);
    assert!(jobs::queue_of("book").is_empty());
    assert_eq!(app::project_revision_at(&paths.workspace.join("book")).unwrap(), 1);
    assert_eq!(std::fs::read_dir(jobs::takes_dir(&paths, "book")).unwrap().count(), 1);
}
