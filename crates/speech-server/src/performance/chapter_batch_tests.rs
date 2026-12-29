use super::*;
use serde_json::json;

struct Fixture {
    book: SpeechProject,
    blocks: Vec<scenes::Block<'static>>,
    ids: Vec<(String, String)>,
}

impl Fixture {
    fn new(count: usize) -> Self {
        let mut book = crate::speech::from_text("Book", "Hello.", "Anna");
        book.settings.engine = "higgs".into();
        book.settings.lang = "en".into();
        let chapter = &mut book.chapters[0];
        chapter.id = "chapter".into();
        let mut template = chapter.blocks[0].clone();
        template.speaker = "Anna".into();
        chapter.blocks.clear();
        let mut blocks = Vec::new();
        let mut ids = Vec::new();
        let mut bindings = Vec::new();
        let lang = json!({"selected":"en","effective":"en","source":"block"});
        let language: LanguagePlan = serde_json::from_value(json!({
            "sourceLang":lang, "textLang":lang, "speechLang":lang, "segments":[],
            "profile":{"id":"en","version":"1","rules":[],"segmenter":"scalar",
                "alignmentUnit":"word","metricUnit":"word","pronunciation":[]}
        })).unwrap();
        for i in 0..count {
            let id = format!("b{i}");
            template.id = id.clone();
            chapter.blocks.push(template.clone());
            ids.push((id.clone(), "a".into()));
            book.reading_revisions.insert(format!("{id}@1"), template.text.clone());
            let revision = TextRevision { id: id.clone(), rev: 1, digest: digest(&template.text) };
            let reading = Reading {
                original: revision.clone(), selected: revision, approved: true,
                requires_translation: false, prepared_digest: digest(&template.text),
            };
            bindings.push(json!({"schema":1,"blockId":id,"mode":"inherit",
                "reading":reading,"languagePlan":language}));
            blocks.push(scenes::Block {
                id, chapter: chapter.id.clone(), order: i as u32, visible: true,
                role: "a".into(), text: template.text.clone(), reading, language: language.clone(),
                permitted: Default::default(), manual: None, tempo: None,
                carry_from_previous_scene: false, focus: None, review: None,
            });
        }
        book.performance = Some(serde_json::from_value(json!({
            "schema":1, "bindings":bindings,
            "characters":[{"id":"a","speaker":"Anna","traits":[],"moods":{"calm":"style@1"},
                "locks":[],"overrides":{},"calibrations":[]}]
        })).unwrap());
        Self { book, blocks, ids }
    }

    fn input(&self) -> scenes::ChapterInput<'_> {
        scenes::ChapterInput {
            id: "chapter", revision: 7, blocks: &self.blocks, project_language: None,
            roles: self.book.performance.as_ref().unwrap().characters.as_ref().unwrap(),
        }
    }

    fn request(&self) -> Request<'_> {
        Request { revision: 7, chapter: "chapter", selected: &self.ids, resume: None }
    }
}

fn quote(_: &BlockBinding, _: &[scenes::Row], seed: Option<u64>) -> Result<Quote, Blocked> {
    Ok(Quote {
        keys: Keys { render_key: format!("sound-{}", seed.unwrap_or(42)), target_key: "target".into() },
        losses: vec!["direction".into(), "pace".into()], cost: 3,
    })
}

#[test]
fn internal_limit_and_unique_stable_ids() {
    let mut f = Fixture::new(257);
    let run = |f: &Fixture| plan(&f.book, f.input(), f.request(), Some(&quote), None);
    assert_eq!(run(&f), Err(Status::Invalid));
    f.ids.pop();
    let rows = run(&f).unwrap();
    assert_eq!(rows.len(), 256);
    assert!(rows.iter().all(|row| matches!(row.decision, Decision::Ready { cost: 3, .. })));
    f.ids[1] = f.ids[0].clone();
    assert_eq!(run(&f), Err(Status::Invalid));
    f.ids[1].0 = "other-chapter".into();
    assert_eq!(run(&f), Err(Status::Stale));
    f.ids.clear();
    assert_eq!(run(&f), Err(Status::Invalid));
}

#[test]
fn resume_requires_current_revision_and_visible_id() {
    let mut f = Fixture::new(4);
    f.blocks[1].visible = false;
    f.book.chapters[0].blocks[1].hidden = true;
    let run = |revision, resume| plan(&f.book, f.input(),
        Request { revision, resume: Some(resume), ..f.request() }, Some(&quote), None);
    for id in ["1", "missing", "b1"] {
        assert_eq!(run(7, id), Err(Status::Stale));
    }
    assert_eq!(run(6, "b2"), Err(Status::Stale));
    assert_eq!(run(7, "b2").unwrap().iter().map(|r| r.id.as_str()).collect::<Vec<_>>(), ["b2", "b3"]);
}

#[test]
fn reorder_and_role_change_never_retarget_a_request() {
    let mut f = Fixture::new(3);
    f.book.chapters[0].blocks.swap(0, 2);
    assert_eq!(plan(&f.book, f.input(), f.request(), Some(&quote), None), Err(Status::Stale));
    f.blocks.swap(0, 2);
    for (i, block) in f.blocks.iter_mut().enumerate() {
        block.order = i as u32;
    }
    f.ids[1].1 = "other".into();
    let rows = plan(&f.book, f.input(), f.request(), Some(&quote), None).unwrap();
    assert_eq!(rows.iter().map(|r| r.id.as_str()).collect::<Vec<_>>(), ["b2", "b1", "b0"]);
    assert_eq!(rows[1].decision, Decision::Blocked { reason: Blocked::Incompatible });
    f.book.chapters[0].blocks[1].speaker = "Other".into();
    assert_eq!(plan(&f.book, f.input(), f.request(), Some(&quote), None), Err(Status::Stale));
}

#[test]
fn full_trajectory_precedes_resume_and_selection_without_writes() {
    let mut f = Fixture::new(4);
    f.book.performance.as_mut().unwrap().scenes = Some(vec![serde_json::from_value(json!({
        "id":"s","chapter":"chapter","firstBlock":"b0","lastBlock":"b3",
        "participants":["a"],"addressees":[],"intent":"ask","reset":false,"origin":"user",
        "changes":[{"blockId":"b0","characterId":"a","moodId":"calm","reset":false,"origin":"user"}],
        "tempoMarks":[],"transitions":[]
    })).unwrap()]);
    f.ids.drain(..3);
    let before = f.book.clone();
    let run = || plan(&f.book, f.input(), Request { resume: Some("b2"), ..f.request() },
        Some(&|binding, rows, seed| {
            assert_eq!(binding.block_id, "b3");
            assert_eq!(rows.len(), 4);
            assert_eq!(rows[3].style.as_deref(), Some("style@1"));
            quote(binding, rows, seed)
        }), None).unwrap();
    let rows = run();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows, run());
    assert_eq!(before, f.book);
}

#[test]
fn protected_hidden_and_draft_rows_never_reach_resolver() {
    let mut f = Fixture::new(5);
    let blocks = &mut f.book.chapters[0].blocks;
    blocks[0].hidden = true;
    f.blocks[0].visible = false;
    blocks[1].review = "approved".into();
    blocks[2].approved_take = Some(1);
    blocks[3].pinned = Some(1);
    f.book.performance.as_mut().unwrap().bindings.as_mut().unwrap()[4].reading = None;
    let rows = plan(&f.book, f.input(), f.request(), Some(&|_, _, _| panic!()), None).unwrap();
    for (row, reason) in rows.iter().zip([Blocked::Hidden, Blocked::Approved, Blocked::Approved,
        Blocked::Pinned, Blocked::Unconfirmed])
    {
        assert_eq!(row.decision, Decision::Blocked { reason });
        assert_eq!(row.binding, None);
    }
}

#[test]
fn unavailable_bindings_are_null_and_cloud_is_incompatible() {
    let mut f = Fixture::new(3);
    f.book.chapters[0].blocks[0].engine = Some("google".into());
    f.book.performance.as_mut().unwrap().bindings.as_mut().unwrap().pop();
    let rows = plan(&f.book, f.input(), f.request(), None, None).unwrap();
    let wire = serde_json::to_value(rows).unwrap();
    assert_eq!(wire[0]["reason"], "incompatible");
    for i in [1usize, 2] {
        assert_eq!(wire[i]["status"], "blocked");
        assert_eq!(wire[i]["reason"], "missing_contract");
        assert_eq!(wire[i].get("binding"), Some(&serde_json::Value::Null));
    }
}

#[test]
fn saved_seed_actual_flac_and_unavailable_qc() {
    let mut f = Fixture::new(1);
    let block = &mut f.book.chapters[0].blocks[0];
    block.active = Some(1);
    block.takes.push(Default::default());
    block.takes[0].n = 1;
    block.takes[0].seed = 17;
    block.takes[0].file = "take.flac".into();
    f.book.performance.as_mut().unwrap().takes = Some(vec![serde_json::from_value(json!({
        "blockId":"b0","take":1,"planId":"p","recipeHash":digest("recipe"),"seed":"17",
        "renderKey":"sound-17","targetKey":"target","evaluatorVersion":"1",
        "before":{},"after":{},"reasons":[],"qc":"passed","reproducible":true
    })).unwrap()]);
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("take.flac");
    // One constant mono frame, 16 samples at 16 kHz.
    let mut bytes = b"fLaC".to_vec();
    bytes.extend([128,0,0,34,0,16,0,16,0,0,0,0,0,0,3,232,0,240,0,0,0,16]);
    bytes.extend([0; 16]);
    bytes.extend([255,248,96,8,0,15,150,0,0,0,174,133]);
    std::fs::write(&path, &bytes).unwrap();
    let sha256 = Sha256::digest(&bytes).into();
    let run = || plan(&f.book, f.input(), f.request(), Some(&quote), Some(&|entry| {
        assert_eq!(entry.take, 1);
        Ok(Attestation { flac: File::open(&path).unwrap(), sha256, qc: Qc::Unavailable })
    })).unwrap();
    assert_eq!(run()[0].decision, Decision::Current { take: 1, qc: Qc::Unavailable });
    assert_eq!(plan(&f.book, f.input(), f.request(), Some(&quote), None).unwrap()[0].decision,
        Decision::Blocked { reason: Blocked::MissingContract });
    let end = bytes.len();
    bytes[end - 3..].copy_from_slice(&[1,46,128]);
    std::fs::write(&path, bytes).unwrap();
    assert_eq!(run()[0].decision, Decision::Ready {
        losses: vec!["direction".into(), "pace".into()], cost: 3,
    });
}
