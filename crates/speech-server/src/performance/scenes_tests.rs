use super::*;
use super::types::*;

fn role(id: &str) -> CharacterProfile {
    CharacterProfile {
        id: id.into(),
        speaker: "shared".into(),
        traits: vec![],
        default_style_rev: Some("base@1".into()),
        moods: BTreeMap::from([
            ("calm".into(), "calm@2".into()),
            ("angry".into(), "angry@1".into()),
        ]),
        locks: vec!["voice".into()],
        speech_lang: Some("ru".into()),
        overrides: BTreeMap::new(),
        calibrations: vec![],
    }
}

fn language(tag: &str, source: LanguageSource) -> Language {
    Language {
        selected: tag.into(),
        effective: tag.into(),
        source,
        engine_code: None,
        pronunciation: None,
    }
}

fn blocks() -> Vec<Block<'static>> {
    ["a", "a", "b", "a", "a", "b"].iter().enumerate().map(|(i, &role)| {
        let id = format!("b{i}");
        let text = "Мы тут";
        let revision = TextRevision { id: id.clone(), rev: 1, digest: digest(text) };
        Block {
            id,
            chapter: "c1".into(),
            order: i as u32,
            visible: true,
            role: role.into(),
            text: text.into(),
            reading: Reading {
                original: revision.clone(), selected: revision, approved: true,
                requires_translation: false, prepared_digest: digest(text),
            },
            language: LanguagePlan {
                source_lang: language("en", LanguageSource::Legacy),
                text_lang: language("ru", LanguageSource::Block),
                speech_lang: language("ru", LanguageSource::Character),
                voice_ref_lang: None, sample_lang: None, direction_lang: None,
                profile: ReadingProfile {
                    id: "ru".into(), version: "1".into(), rules: vec![],
                    segmenter: "scalar".into(), alignment_unit: "word".into(),
                    metric_unit: "word".into(), pronunciation: vec![],
                },
                segments: vec![],
            },
            permitted: BTreeSet::from([0, 2, 3, 6]),
            manual: None, tempo: None, carry_from_previous_scene: false,
            focus: None, review: None,
        }
    }).collect()
}

fn change(block: &str, mood: Option<&str>) -> StateChange {
    StateChange {
        block_id: block.into(), character_id: "a".into(),
        mood_id: mood.map(String::from), reset: mood.is_none(), origin: Origin::User,
    }
}

fn scene() -> ScenePlan {
    ScenePlan {
        id: "opening".into(), chapter: "c1".into(),
        first_block: "b0".into(), last_block: "b5".into(),
        participants: vec!["a".into(), "b".into()], addressees: vec!["b".into()],
        intent: "ask".into(),
        changes: vec![StateChange { origin: Origin::Proposed, ..change("b1", Some("calm")) }],
        tempo_marks: vec![], transitions: vec!["t".into(), "old".into()],
        transition_details: Some(vec![SceneTransition {
            id: "t".into(), block_id: "b1".into(), steps: 3, until_block: Some("b3".into()),
            action: SceneAction::Ask, strength: 0.4, addressee: Some("b".into()),
        }]),
        reset: false, origin: Origin::User,
    }
}

fn chapter<'a>(blocks: &'a [Block<'a>], roles: &'a [CharacterProfile]) -> ChapterInput<'a> {
    ChapterInput { id: "c1", revision: 42, blocks, roles, project_language: None }
}

#[test]
fn role_steps() {
    let mut lines = blocks();
    let roles = [role("a"), role("b")];
    let mut scenes = [scene()];
    lines[1].tempo = Some(("mark".into(), 1.1));
    scenes[0].tempo_marks.push("mark".into());
    let original = scenes.clone();
    let input = chapter(&lines, &roles);
    let plan = preview(input, &scenes).unwrap();
    assert_eq!(plan, preview(input, &scenes).unwrap());
    assert_eq!(original, scenes);
    assert_eq!(lines[1].tempo, Some(("mark".into(), 1.1)));
    let rows = &plan.rows;
    assert_eq!(rows[1].tempo, lines[1].tempo);
    assert_eq!(rows[1].step.as_ref().unwrap().number, 1);
    assert_eq!(rows[2].mood, None);
    let step = rows[3].step.as_ref().unwrap();
    assert_eq!(step.number, 2);
    assert_eq!(step.from_style.as_deref(), Some("base@1"));
    assert_eq!(step.transition.strength, 0.4);
    assert_eq!(step.transition.addressee.as_deref(), Some("b"));
    assert!(rows[4].step.is_none());
    assert_eq!(rows[4].style.as_deref(), Some("calm@2"));
    assert_eq!(plan.cues.len(), 2);
}

#[test]
fn manual_lock() {
    let mut lines = blocks();
    let mut roles = [role("a"), role("b")];
    lines[1].manual = Some(change("b1", Some("angry")));
    let plan = preview(chapter(&lines, &roles), &[scene()]).unwrap();
    assert_eq!(plan.rows[3].mood.as_deref(), Some("angry"));
    assert_eq!(plan.rows[3].origin, Some(Origin::User));
    assert!(plan.cues.is_empty());
    roles[0].locks.push("style".into());
    let locked = preview(chapter(&lines, &roles), &[scene()]).unwrap();
    assert!(locked.rows[1].conflict);
    assert_eq!(locked.rows[3].style.as_deref(), Some("base@1"));
    assert!(locked.cues.is_empty());
}

#[test]
fn boundaries() {
    let mut lines = blocks();
    let roles = [role("a"), role("b")];
    lines[2].visible = false;
    let plan = preview(chapter(&lines, &roles), &[scene()]).unwrap();
    assert_eq!(plan.rows.len(), 5);
    assert_eq!(plan.rows[2].block, "b3");
    assert_eq!(plan.rows[2].mood, None);
    assert_eq!(plan.cues.len(), 1);
    lines[2].visible = true;
    for line in &mut lines[2..] {
        line.order += 1;
    }
    let plan = preview(chapter(&lines, &roles), &[scene()]).unwrap();
    assert_eq!(plan.rows[3].mood, None);
    assert_eq!(plan.cues.len(), 1);
}

#[test]
fn carry_reset() {
    let mut lines = blocks();
    let roles = [role("a"), role("b")];
    let mut start = scene();
    start.last_block = "b2".into();
    start.transition_details = None;
    let next = ScenePlan {
        id: "next".into(), first_block: "b3".into(), transitions: vec![],
        transition_details: Some(vec![]), changes: vec![], ..scene()
    };
    let mut scenes = [next, start];
    let run = |lines: &[Block<'_>], scenes: &[ScenePlan]| preview(chapter(lines, &roles), scenes).unwrap();
    assert_eq!(run(&lines, &scenes).rows[3].mood, None);
    lines[3].carry_from_previous_scene = true;
    let carried = run(&lines, &scenes);
    assert_eq!(carried.rows[3].mood.as_deref(), Some("calm"));
    assert!(carried.cues.is_empty());
    scenes[0].reset = true;
    assert_eq!(run(&lines, &scenes).rows[3].mood, None);
    scenes[0].reset = false;
    scenes[0].changes.push(change("b4", None));
    assert_eq!(run(&lines, &scenes).rows[4].mood, None);
    scenes[0].changes.clear();
    assert_eq!(run(&lines, &scenes), carried);
}

#[test]
fn scope() {
    let mut lines = blocks();
    let roles = [role("a"), role("b")];
    let input = chapter(&lines, &roles);
    for details in [None, Some(vec![])] {
        let mut plan = scene();
        plan.transition_details = details;
        plan.chapter = "other-id-same-title".into();
        assert_eq!(preview(input, &[plan.clone()]), Err(Stale));
        plan.chapter = "c1".into();
        plan.first_block = "absent".into();
        assert_eq!(preview(input, &[plan.clone()]), Err(Stale));
        plan.first_block = "b3".into();
        plan.last_block = "b2".into();
        assert_eq!(preview(input, &[plan]), Err(Invalid));
    }
    let mut overlap = scene();
    overlap.id = "second".into();
    overlap.transitions.clear();
    overlap.transition_details = None;
    assert_eq!(preview(input, &[scene(), overlap]), Err(Invalid));
    assert_eq!(preview(input, &[scene(), scene()]), Err(Invalid));
    let mut plan = scene();
    plan.changes.clear();
    assert_eq!(preview(input, &[plan]), Err(Inapplicable));
    lines[1].role = "absent".into();
    assert_eq!(preview(chapter(&lines, &roles), &[scene()]), Err(Inapplicable));
    lines[1].role = "a".into();
    lines[1].tempo = Some(("mark".into(), f64::NAN));
    assert_eq!(preview(chapter(&lines, &roles), &[scene()]), Err(Invalid));
}

#[test]
fn stale_cue() {
    let mut lines = blocks();
    let roles = [role("a"), role("b")];
    let input = chapter(&lines, &roles);
    let plan = preview(input, &[scene()]).unwrap();
    let cue = &plan.cues[0];
    assert_eq!(plan.check_cue(cue), Ok(()));
    let updated = preview(ChapterInput { revision: 43, ..input }, &[scene()]).unwrap();
    assert_eq!(updated.check_cue(cue), Err(Stale));
    lines[0].reading.prepared_digest = digest("edited");
    let updated = preview(chapter(&lines, &roles), &[scene()]).unwrap();
    assert_eq!(updated.check_cue(cue), Err(Stale));
    assert_eq!(updated.check_cue(&plan.cues[1]), Ok(()));
    for (action, strength) in [(SceneAction::Unknown, 1.0), (SceneAction::Ask, 0.0)] {
        let mut plan = scene();
        let detail = &mut plan.transition_details.as_mut().unwrap()[0];
        detail.action = action;
        detail.strength = strength;
        assert!(preview(chapter(&lines, &roles), &[plan]).unwrap().cues.is_empty());
    }
}

#[test]
fn languages() {
    let mut lines = blocks();
    let roles = [role("a"), role("b")];
    let project = language("fr", LanguageSource::Project);
    let run = |lines: &[Block<'_>], roles: &[CharacterProfile]| {
        preview(ChapterInput { project_language: Some(&project), ..chapter(lines, roles) }, &[scene()])
    };
    assert!(run(&lines, &roles).is_ok());
    lines[1].language.speech_lang = project.clone();
    assert_eq!(run(&lines, &roles), Err(Stale));
    lines[1].language.speech_lang = language("de", LanguageSource::Block);
    let segment = Segment {
        from: 3, to: 6, expected: "тут".into(),
        text_lang: language("ru", LanguageSource::Segment),
        speech_lang: language("ru", LanguageSource::Segment),
        profile: lines[1].language.profile.clone(),
    };
    lines[1].language.segments.push(segment);
    assert_eq!(run(&lines, &roles).unwrap().rows[1].language.speech_at(3).effective, "ru");
    lines[1].permitted.remove(&3);
    assert_eq!(run(&lines, &roles), Err(Inapplicable));
    lines[1].permitted.insert(3);
    lines[1].language.segments[0].speech_lang.effective = "und".into();
    assert_eq!(run(&lines, &roles), Err(Inapplicable));
}

#[test]
fn exact_focus() {
    let mut lines = blocks();
    let roles = [role("a"), role("b")];
    let line = &mut lines[1];
    line.text = "我们".into();
    line.permitted = BTreeSet::from([0, 1, 2]);
    line.language.speech_lang = language("zh", LanguageSource::Block);
    line.reading.original.digest = digest(&line.text);
    line.reading.selected = line.reading.original.clone();
    line.reading.prepared_digest = digest(&line.text);
    let context = LineReviewContext {
        project_id: "p".into(), block_id: line.id.clone(), sample_id: "s".into(), sample_rev: 1,
        audio: AudioSlice { hash: digest("pcm"), format: "pcm".into(), from: 0, to: 50, sample_rate: 16000 },
        transcript_rev: 1, transcript_digest: digest(&line.text),
        original: line.reading.original.clone(), selected: line.reading.selected.clone(),
        prepared_digest: line.reading.prepared_digest.clone(),
        language_plan_digest: line_language_plan_digest(&line.language).unwrap(), language_plan_rev: 1,
    };
    let evidence = LineReviewEvidence::from_recognized_review(LineReviewReceipt {
        schema: Version, context: context.clone(), anchors: vec![], pronunciation_confirmed: true,
        units: (0..2).map(|i| LineLexicalUnit {
            source: [i, i + 1], transcript: [i, i + 1], frames: [10, 40], speech_lang: "zh".into(),
        }).collect(),
    }, vec![7, 7]).unwrap();
    let mut reviewed = lines.to_vec();
    let run = |lines: &[Block<'_>]| preview(chapter(lines, &roles), &[scene()]);
    reviewed[1].review = Some((&context, &evidence));
    reviewed[1].focus = Some(Focus { from: 1, to: 2, expected: "们".into() });
    assert!(run(&reviewed).unwrap().rows[1].focus.is_none());
    reviewed[1].focus = Some(Focus { from: 0, to: 2, expected: "我们".into() });
    assert_eq!(run(&reviewed).unwrap().rows[1].focus, reviewed[1].focus);
    reviewed[1].focus.as_mut().unwrap().expected = "你们".into();
    assert_eq!(run(&reviewed), Err(Stale));
}
