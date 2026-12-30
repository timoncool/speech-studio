use super::*;
use axum::body::to_bytes;
use tower::ServiceExt;
use std::sync::atomic::{AtomicUsize, Ordering};
use uuid::Uuid;

thread_local! {
    pub(super) static ROUTER_HOST: std::cell::Cell<Option<Arc<dyn render::Host>>> = const { std::cell::Cell::new(None) };
}

struct Boundary {
    calls: AtomicUsize,
    mode: &'static str,
    entered: tokio::sync::Notify,
    release: Mutex<std::sync::mpsc::Receiver<()>>,
}

impl Boundary {
    fn pause(&self) {
        self.entered.notify_one();
        self.release.lock().unwrap().recv_timeout(Duration::from_secs(10)).unwrap();
    }
}

impl render::Host for Boundary {
    fn build(&self, _: &jobs::SpeechPaths, _: &project::SpeechProject, _: &project::Block) -> Result<Value, String> {
        if self.mode == "zh" { return Ok(json!({"transport":mandarin::METHOD,"version":"test"})); }
        if self.mode == "ru-only" { return Err("missing_contract".into()); }
        Ok(json!({"test":"installed"}))
    }

    fn synth(&self, _: &jobs::SpeechPaths, _: &str, _: &project::SpeechProject, _: &project::Block,
        request: &tts_host::Request, guard: &dyn Fn() -> Result<(), String>) -> Result<tts_host::Synth, String> {
        guard()?;
        assert!(crate::jobs::current().unwrap().probe);
        if self.mode == "zh" {
            assert_eq!(request.lang, "zh");
            assert_eq!(request.text, "我到银行看他<|phoneme_start|>xing2<|phoneme_end|>走。");
            assert!(request.preset.is_none() && request.ref_wav.unwrap().is_file());
            assert!(request.ref_text.is_some() && request.instruct.is_none() && request.live.is_none());
        } else {
            assert_eq!(request.text, "замо́к");
            assert_eq!(request.preset, Some("F1"));
            assert!(request.instruct.is_none() && request.ref_wav.is_none() && request.live.is_none());
        }
        assert_eq!(request.params.seed_mode, "fixed");
        assert_eq!(request.params.seed, 42);
        self.calls.fetch_add(1, Ordering::SeqCst);
        if self.mode == "synth" { self.pause(); }
        if self.mode == "failure" { return Err("host failed".into()); }
        Ok(tts_host::Synth {
            seed: request.fresh_seed, temperature: 0.5, seconds: 0.2, sr: jobs::SR as i32,
            samples: (0..4800).map(|i| (i as f32 * 0.1).sin() * 0.25).collect(),
            defects: Vec::new(), flawed: None, reference_digest: None,
        })
    }

    fn encode(&self, samples: &[f32], guard: &dyn Fn() -> Result<(), String>)
        -> Result<crate::audio::media::acting_process::TemporaryFlac, String>
    {
        if self.mode == "encode" { return Err("codec failed".into()); }
        let flac = render::Host::encode(&render::Native, samples, guard)?;
        if matches!(self.mode, "encoded" | "changed") { self.pause(); }
        Ok(flac)
    }
}

async fn audition_token(state: &AppState, plans: &Plans) -> Uuid {
    let body = json!({"take":3,"selection":{"start":0,"end":5,"literal":"замок","vowel":1}});
    let preview = app::RequestContext::new("window:main".into(), None).run(serve(
        state.clone(), ("book".into(), "line".into()), Some(1), HeaderMap::new(),
        Ok(body.to_string().into()), true, plans.clone(),
    )).await;
    let value = response_json(preview).await;
    Uuid::parse_str(value["preview_token"].as_str().unwrap()).unwrap()
}

async fn response_json(response: Response) -> Value {
    let status = response.status();
    let bytes = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let value: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(status, StatusCode::OK, "{value}");
    value
}

#[tokio::test]
async fn one_private_job_and_explicit_adoption() {
    if !crate::mcp::isolated_test("speech::stress_audition::tests::one_private_job_and_explicit_adoption") { return; }
    for mode in ["success", "synth", "encoded", "changed", "failure", "encode", "stale", "before", "queued"] {
        let root = tempfile::tempdir().unwrap();
        let state = AppState::new(root.path());
        let paths = api::paths(&state);
        let book = fixture(&paths, "замок");
        storage::save(&paths.workspace, "book", &book).unwrap();
        let document = crate::speech::project_path(&paths.workspace, "book");
        let before = std::fs::read(&document).unwrap();
        let dir = jobs::takes_dir(&paths, "book");
        let source = dir.join("line-3.wav");
        let original = std::fs::read(&source).unwrap();
        let (release, wait) = std::sync::mpsc::channel();
        let host = Arc::new(Boundary {
            calls: AtomicUsize::new(0), mode, entered: Default::default(), release: Mutex::new(wait),
        });
        let plans = Plans(Default::default(), host.clone());
        let queue = crate::jobs::JobQueue::new();
        let token = audition_token(&state, &plans).await;
        let other = audition_token(&state, &plans).await;
        let call = |token, operation| render::action(paths.clone(), queue.clone(), plans.clone(), "window:main",
            "book".into(), "line".into(), 1, token, operation);
        assert!(render::action(paths.clone(), queue.clone(), plans.clone(), "window:foreign",
            "book".into(), "line".into(), 1, token, "render").await.is_err());
        if mode == "before" {
            call(token, "cancel").await.unwrap();
            assert_eq!(response_json(call(token, "render").await.unwrap()).await["status"], "cancelled");
            plans.0.lock().unwrap()[1].expires = Instant::now();
            assert!(call(other, "render").await.is_err());
            assert!(queue.list(None).await.is_empty());
            assert_eq!(host.calls.load(Ordering::SeqCst), 0);
            continue;
        }
        if mode == "stale" {
            let mut changed = original.clone();
            *changed.last_mut().unwrap() ^= 1;
            std::fs::write(&source, changed).unwrap();
        }
        if mode == "queued" {
            let (go, gate) = std::sync::mpsc::channel();
            let (_, done) = queue.enqueue_awaitable(crate::jobs::JobMeta::probe(None), Box::new(move |_| {
                gate.recv_timeout(Duration::from_secs(5)).unwrap();
                Ok(Value::Null)
            })).await.unwrap();
            let issued = response_json(call(token, "render").await.unwrap()).await;
            let id = issued["job_id"].as_str().unwrap();
            assert_eq!(issued["status"], "queued");
            call(token, "cancel").await.unwrap();
            assert_eq!(queue.snapshot(id).await.unwrap()["status"], "cancelled");
            go.send(()).unwrap();
            done.await.unwrap().unwrap();
            assert_eq!(host.calls.load(Ordering::SeqCst), 0);
            assert_eq!(std::fs::read(&document).unwrap(), before);
            continue;
        }
        let (first, repeat) = tokio::join!(call(token, "render"), call(token, "render"));
        let first = response_json(first.unwrap()).await;
        if mode == "stale" {
            assert_eq!(first["status"], "stale");
            assert_eq!(response_json(repeat.unwrap()).await["status"], "stale");
            assert!(queue.list(None).await.is_empty());
            assert_eq!(host.calls.load(Ordering::SeqCst), 0);
            assert_eq!(std::fs::read(&document).unwrap(), before);
            continue;
        }
        let id = first["job_id"].as_str().unwrap().to_owned();
        assert_eq!(response_json(repeat.unwrap()).await["job_id"], id);
        assert_eq!(response_json(call(token, "status").await.unwrap()).await["job_id"], id);
        if matches!(mode, "synth" | "encoded") {
            tokio::time::timeout(Duration::from_secs(15), host.entered.notified()).await.unwrap();
            assert_eq!(call(other, "render").await.unwrap_err(), "audition_busy");
            call(token, "cancel").await.unwrap();
            assert_eq!(call(other, "render").await.unwrap_err(), "audition_busy");
            release.send(()).unwrap();
        } else if mode == "changed" {
            tokio::time::timeout(Duration::from_secs(15), host.entered.notified()).await.unwrap();
            let mut changed = original.clone();
            *changed.last_mut().unwrap() ^= 1;
            std::fs::write(&source, changed).unwrap();
            release.send(()).unwrap();
        }
        let terminal = queue.wait(&id, 20).await.unwrap();
        let status = tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                let value = response_json(call(token, "status").await.unwrap()).await;
                if !matches!(value["status"].as_str(), Some("queued" | "running" | "cancelling")) { break value; }
                tokio::task::yield_now().await;
            }
        }).await.unwrap();
        assert_eq!(host.calls.load(Ordering::SeqCst), 1, "{mode}: {terminal}");
        assert_eq!(queue.list(None).await.len(), 1);
        assert!(terminal["result"].is_null());
        assert_eq!(std::fs::read(&document).unwrap(), before);
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1);
        if mode != "success" {
            let expected = match mode {
                "synth" | "encoded" => "cancelled",
                "changed" => "stale",
                _ => "failed",
            };
            assert_eq!(status["status"], expected, "{mode}: {terminal}");
            assert!(call(token, "audio").await.is_err());
            assert!(call(token, "adopt").await.is_err());
            continue;
        }
        assert_eq!(status["status"], "ready", "{terminal}");
        assert_eq!(status["candidate"]["engine_text"], "замо́к");
        assert_eq!(status["candidate"]["qc"]["text_checked"], false);
        assert_eq!(status["candidate"]["params"]["seed"], 42);
        let audio = to_bytes(call(token, "audio").await.unwrap().into_body(), usize::MAX).await.unwrap();
        assert!(audio.starts_with(b"fLaC"));
        let published = dir.join("line-4.flac");
        std::fs::write(&published, b"foreign").unwrap();
        assert!(call(token, "adopt").await.is_err());
        assert_eq!(std::fs::read(&published).unwrap(), b"foreign");
        assert_eq!(std::fs::read(&document).unwrap(), before);
        std::fs::remove_file(&published).unwrap();
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            let locked = std::fs::OpenOptions::new().read(true).share_mode(1).open(&document).unwrap();
            assert!(call(token, "adopt").await.is_err());
            drop(locked);
            assert!(!published.exists());
            assert_eq!(std::fs::read(&document).unwrap(), before);
        }
        for _ in 0..2 {
            assert_eq!(response_json(call(token, "adopt").await.unwrap()).await["take"], 4);
        }
        call(token, "cancel").await.unwrap();
        assert_eq!(std::fs::read(&published).unwrap().as_slice(), audio.as_ref());
        assert_eq!(std::fs::read(&source).unwrap(), original);
        let adopted = storage::load(&paths.workspace, "book").unwrap();
        let block = &adopted.chapters[0].blocks[0];
        assert_eq!(block.active, Some(4));
        assert!(!project::active_approved(block));
        assert_eq!(block.takes.len(), 2);
        assert_eq!(block.takes[1].spoken_text.as_deref(), Some("замо́к"));
        assert_eq!(block.takes[1].seed, 42);
        assert_eq!(block.takes[0].file, "line-3.wav");
        assert!(adopted.dictionary.is_empty());
        storage::edit(&paths.workspace, "book", |book| book.chapters[0].blocks[0].active = Some(3)).unwrap();
        assert_eq!(storage::load(&paths.workspace, "book").unwrap().chapters[0].blocks[0].active, Some(3));
        assert_eq!(host.calls.load(Ordering::SeqCst), 1);
    }
}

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

fn mandarin_router(state: AppState, text: &str, mode: &'static str) -> (axum::Router, Arc<Boundary>) {
    let paths = api::paths(&state);
    let mut book = fixture(&paths, text);
    let engine = crate::engines::models::DRAMA_TTS;
    book.settings.engine = engine.into();
    book.settings.lang = "zh".into();
    std::fs::create_dir_all(&paths.voices_dir).unwrap();
    let samples: Vec<_> = (0..72000).map(|i| (i as f32 * 0.1).sin() * 0.25).collect();
    crate::audio::wavio::write_mono_f32(&paths.voices_dir.join("F1.wav"), &samples, 24000).unwrap();
    std::fs::write(paths.voices_dir.join("F1.txt"), "这是我的声音。").unwrap();
    let voice = crate::voices::VoiceGeneration::read(&paths.voices_dir, "F1").unwrap().unwrap();
    let input = voice.render(&paths.voices_dir, "F1", jobs::ref_limit(&paths.models_root), 3).unwrap();
    let key = jobs::block_identity(&paths, &book, &book.chapters[0].blocks[0]).unwrap().render;
    let take = &mut book.chapters[0].blocks[0].takes[0];
    take.key = key;
    take.engine = engine.into();
    take.origin = Some(project::TakeOrigin::Rendered {
        app_version:"1.0".into(), engine:engine.into(), model:engine.into(),
        weights:project::WeightOrigin::Unknown, manifest_revisions:vec![],
        voice:project::VoiceOrigin::Library {
            audio_revision:voice.revision().into(), reference_revision:input.piece_revision().into(),
            source_revision:None, restrictions:project::Restrictions::Unknown,
        },
        language:Some("zh".into()), direction_digest:None, engine_speed:Some(1.0),
        rates:vec![1.0], rate_chars:vec![text.chars().count()], fit_stretch:1.0,
    });
    drop(input);
    storage::save(&paths.workspace, "book", &book).unwrap();
    let boundary = Arc::new(Boundary {
        mode, calls:AtomicUsize::new(0), entered:Default::default(),
        release:Mutex::new(std::sync::mpsc::channel().1),
    });
    ROUTER_HOST.set(Some(boundary.clone()));
    (crate::build_router(state), boundary)
}

#[tokio::test]
async fn mandarin_scalar_offsets_and_graphemes() {
    if !crate::mcp::isolated_test("speech::stress_audition::tests::mandarin_scalar_offsets_and_graphemes") { return; }
    let root = tempfile::tempdir().unwrap();
    let text = "“𠀀银”行走行\u{fe00}。";
    let (api, boundary) = mandarin_router(AppState::new(root.path()), text, "zh");
    let preview = |start: usize| {
        let body = json!({"take":3,"selection":{"start":start,"end":start+1,"literal":"行","pinyin":"xing2"}});
        let request = AppState::author_stress_audition_request(8797, "book", "line", 1, "preview", body).unwrap();
        api.clone().oneshot(request)
    };
    let reply = response_json(preview(4).await.unwrap()).await;
    assert_eq!(reply["source"], text);
    assert_eq!(reply["engine_text"], "“𠀀银”<|phoneme_start|>xing2<|phoneme_end|>走行\u{fe00}。");
    for start in [5, 6] {
        let response = preview(start).await.unwrap();
        assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY);
        let error: Value = serde_json::from_slice(&to_bytes(response.into_body(), usize::MAX).await.unwrap()).unwrap();
        assert_eq!(error["error"], "invalid_occurrence");
        assert!(error.get("preview_token").is_none());
    }
    assert_eq!(boundary.calls.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn mandarin_rejects_adapter_deletions() {
    if !crate::mcp::isolated_test("speech::stress_audition::tests::mandarin_rejects_adapter_deletions") { return; }
    let root = tempfile::tempdir().unwrap();
    let (api, boundary) = mandarin_router(AppState::new(root.path()), ",我到银行看他行走。", "zh");
    let body = json!({"take":3,"selection":{"start":7,"end":8,"literal":"行","pinyin":"xing2"}});
    let request = AppState::author_stress_audition_request(8797, "book", "line", 1, "preview", body).unwrap();
    let response = api.oneshot(request).await.unwrap();
    assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY);
    let error: Value = serde_json::from_slice(&to_bytes(response.into_body(), usize::MAX).await.unwrap()).unwrap();
    assert_eq!(error["error"], "unmapped_text");
    assert_eq!(boundary.calls.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn mandarin_requires_its_own_transport() {
    if !crate::mcp::isolated_test("speech::stress_audition::tests::mandarin_requires_its_own_transport") { return; }
    let root = tempfile::tempdir().unwrap();
    let (api, boundary) = mandarin_router(AppState::new(root.path()), "我到银行看他行走。", "ru-only");
    for (operation, body, status) in [
        ("words", json!({"take":3}), StatusCode::OK),
        ("preview", json!({"take":3,"selection":{"start":6,"end":7,"literal":"行","pinyin":"xing2"}}),
            StatusCode::UNPROCESSABLE_ENTITY),
    ] {
        let request = AppState::author_stress_audition_request(8797, "book", "line", 1, operation, body).unwrap();
        let response = api.clone().oneshot(request).await.unwrap();
        assert_eq!(response.status(), status);
        let reply: Value = serde_json::from_slice(&to_bytes(response.into_body(), usize::MAX).await.unwrap()).unwrap();
        assert_eq!(reply["reason"], "missing_contract");
        assert!(reply["preview_token"].is_null());
    }
    assert_eq!(boundary.calls.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn mandarin_native_route_and_private_reopen() {
    if !crate::mcp::isolated_test("speech::stress_audition::tests::mandarin_native_route_and_private_reopen") { return; }
    let root = tempfile::tempdir().unwrap();
    let state = AppState::new(root.path());
    let paths = api::paths(&state);
    let (api, boundary) = mandarin_router(state, "我到银行看他行走。", "zh");
    let post = |revision, operation: &str, body| {
        let request = AppState::author_stress_audition_request(8797, "book", "line", revision, operation, body).unwrap();
        api.clone().oneshot(request)
    };
    let words = response_json(post(1, "words", json!({"take":3})).await.unwrap()).await;
    assert_eq!(words["words"][3]["lexical_hint"], "hang2");
    assert_eq!(words["words"][6]["lexical_hint"], "xing2");
    let selection = json!({"take":3,"selection":{"start":6,"end":7,"literal":"行","pinyin":"xing2"}});
    for bad in ["xing0", "xíng", "XING2", "xing2zou3", "zz2"] {
        let mut invalid = selection.clone();
        invalid["selection"]["pinyin"] = json!(bad);
        assert_eq!(post(1, "preview", invalid).await.unwrap().status(), StatusCode::UNPROCESSABLE_ENTITY);
    }
    assert_eq!(boundary.calls.load(Ordering::SeqCst), 0);
    for field in ["vowel", "ipa", "unknown"] {
        let mut invalid = selection.clone();
        invalid["selection"][field] = json!(0);
        assert_eq!(post(1, "preview", invalid).await.unwrap().status(), StatusCode::BAD_REQUEST);
    }
    let preview = response_json(post(1, "preview", selection).await.unwrap()).await;
    let token = json!({"preview_token":preview["preview_token"]});
    response_json(post(1, "render", token.clone()).await.unwrap()).await;
    tokio::time::timeout(Duration::from_secs(20), async {
        loop {
            let status = response_json(post(1, "status", token.clone()).await.unwrap()).await;
            if status["status"] == "ready" { break; }
            assert!(matches!(status["status"].as_str(), Some("queued" | "running")), "{status}");
            tokio::time::sleep(Duration::from_millis(30)).await;
        }
    }).await.unwrap();
    assert_eq!(boundary.calls.load(Ordering::SeqCst), 1);
    let adopted = response_json(post(1, "adopt", token.clone()).await.unwrap()).await;
    assert_eq!(adopted["take"], 4);
    assert_eq!(post(2, "adopt", token).await.unwrap().status(), StatusCode::CONFLICT);
    let read = |rev| post(rev, "pinyin-receipt", json!({"take":4}));
    let before = response_json(read(2).await.unwrap()).await;
    assert_eq!(before["pinyin_receipt"]["requested_pinyin"], "xing2");
    assert_eq!(before["pinyin_receipt"]["assessment"], Value::Null);
    let hearing = json!({"take":4,"assessment":"reading","pinyin":"hang2"});
    response_json(post(2, "pinyin-assess", hearing.clone()).await.unwrap()).await;
    assert_eq!(post(2, "pinyin-assess", hearing).await.unwrap().status(), StatusCode::CONFLICT);
    let reopened = response_json(read(3).await.unwrap()).await;
    assert_eq!(reopened["pinyin_receipt"]["assessment"]["pinyin"], "hang2");
    for (operation, body) in [
        ("pinyin-receipt", json!({"take":4})),
        ("pinyin-assess", json!({"take":4,"assessment":"clear"})),
    ] {
        for (header, value) in [("x-speech-window", "other"), ("x-speech-agent", "1")] {
            let mut request = AppState::author_stress_audition_request(
                8797, "book", "line", 3, operation, body.clone(),
            ).unwrap();
            request.headers_mut().insert(header, value.parse().unwrap());
            let denied = api.clone().oneshot(request).await.unwrap();
            assert_eq!(denied.status(), StatusCode::FORBIDDEN);
            let error = String::from_utf8(to_bytes(denied.into_body(), usize::MAX).await.unwrap().to_vec()).unwrap();
            for key in ["pinyin_receipt", "xing2", "hang2"] { assert!(!error.contains(key)); }
        }
    }
    assert_eq!(response_json(read(3).await.unwrap()).await, reopened);
    let stored = storage::load(&paths.workspace, "book").unwrap();
    let public = serde_json::to_string(&stored).unwrap();
    for key in ["pinyin_receipt", "xing2", "hang2"] { assert!(!public.contains(key)); }
    let document = |method: axum::http::Method, body: Value| {
        let mut request = AppState::author_stress_audition_request(8797, "book", "line", 3, "words", body).unwrap();
        *request.method_mut() = method;
        *request.uri_mut() = "/projects/book".parse().unwrap();
        api.clone().oneshot(request)
    };
    let dto = response_json(document(axum::http::Method::GET, Value::Null).await.unwrap()).await;
    assert!(!dto.to_string().contains("pinyin_receipt"));
    let mut forged = dto.clone();
    forged["pinyin_receipts"] = json!([reopened["pinyin_receipt"]]);
    assert_eq!(document(axum::http::Method::PUT, forged).await.unwrap().status(), StatusCode::BAD_REQUEST);
    let updated = response_json(document(axum::http::Method::PUT, dto).await.unwrap()).await;
    assert!(!updated.to_string().contains("pinyin_receipt"));
    assert_eq!(response_json(read(4).await.unwrap()).await["pinyin_receipt"], reopened["pinyin_receipt"]);
    let bad = json!({"take":4,"assessment":"reading","pinyin":"zz2"});
    assert_eq!(post(4, "pinyin-assess", bad).await.unwrap().status(), StatusCode::UNPROCESSABLE_ENTITY);
    let unsure = response_json(post(4, "pinyin-assess", json!({"take":4,"assessment":"uncertain"})).await.unwrap()).await;
    assert_eq!(unsure["pinyin_receipt"]["assessment"]["kind"], "uncertain");
    let reply = response_json(post(5, "pinyin-assess", json!({"take":4,"assessment":"clear"})).await.unwrap()).await;
    assert!(reply["pinyin_receipt"]["assessment"].is_null());
    let source = jobs::takes_dir(&paths, "book").join("line-3.wav");
    let original = std::fs::read(&source).unwrap();
    let mut changed = original.clone();
    *changed.last_mut().unwrap() ^= 1;
    std::fs::write(&source, changed).unwrap();
    assert_eq!(read(6).await.unwrap().status(), StatusCode::CONFLICT);
    let assess = json!({"take":4,"assessment":"uncertain"});
    assert_eq!(post(6, "pinyin-assess", assess).await.unwrap().status(), StatusCode::CONFLICT);
    std::fs::write(source, original).unwrap();
    assert_eq!(response_json(read(6).await.unwrap()).await, reply);
    let audio = jobs::takes_dir(&paths, "book").join("line-4.flac");
    let mut bytes = std::fs::read(&audio).unwrap();
    bytes[5] ^= 1;
    std::fs::write(audio, bytes).unwrap();
    assert_eq!(read(6).await.unwrap().status(), StatusCode::CONFLICT);
    let mut replaced = stored.clone();
    replaced.chapters[0].blocks[0].takes.remove(0);
    assert!(!stored.pinyin_receipts[0].matches("book", &replaced));
    replaced = stored.clone();
    replaced.chapters[0].blocks[0].takes.last_mut().unwrap().created += 1;
    assert!(!stored.pinyin_receipts[0].matches("book", &replaced));
    replaced = stored.clone();
    replaced.chapters[0].blocks[0].text.push('。');
    assert!(!stored.pinyin_receipts[0].matches("book", &replaced));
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
