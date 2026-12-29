use super::*;
use crate::performance::types::*;
use crate::performance::alignment_line::{Observation, RecognizedLine};

pub(in crate::performance) fn fixture(source: &str) -> (Reading, LanguagePlan, RangeMap) {
    let example: serde_json::Value = serde_json::from_str(include_str!("../../../../contracts/performance-v1/example.json")).unwrap();
    let mut plan: LanguagePlan = serde_json::from_value(example["plans"][0]["snapshot"]["languagePlan"].clone()).unwrap();
    plan.segments.clear();
    let revision = TextRevision { id: "b".into(), rev: 1, digest: digest(source) };
    let reading = Reading {
        original: revision.clone(), selected: revision, approved: true,
        requires_translation: false, prepared_digest: digest(source),
    };
    let range = [0, source.chars().count() as u32];
    let layer = TextMap {
        src_hash: digest(source), dst_hash: digest(source),
        steps: vec![MapStep { src: range, dst: range, rule: "copy".into(), kind: MapKind::Copy, group: None, owner: None }],
    };
    (reading, plan, RangeMap { version: "one".into(), sn: layer.clone(), nu: layer.clone(), ue: layer })
}

#[test]
fn repeated_word_requires_exact_occurrence_and_all_three_links() {
    let source = "кот\r\nкот";
    let (reading, plan, mut map) = fixture(source);
    let project = |map: &RangeMap, from| {
        let alignment = Alignment { reading: &reading, plan: &plan, map, source, normalized: source, stressed: source, engine: source };
        let focus = Focus { from, to: from + 3, expected: "кот".into() };
        alignment.project(&focus, &|at| at != 4, None)
    };
    assert_eq!(project(&map, 4), Err(Status::Stale));
    assert_eq!(project(&map, 5), Ok([5, 8]));
    for index in 0..3 {
        let saved = map.clone();
        [&mut map.sn, &mut map.nu, &mut map.ue][index].src_hash = digest("other");
        assert_eq!(project(&map, 5), Err(Status::Stale));
        map = saved;
    }
}

#[test]
fn confirmed_han_word_cannot_be_split_or_reused_after_language_change() {
    let source = "中文";
    let (reading, mut plan, map) = fixture(source);
    plan.speech_lang.effective = "zh".into();
    let context = LineReviewContext {
        project_id: "p".into(), block_id: "b".into(), sample_id: "s".into(), sample_rev: 1,
        audio: AudioSlice { hash: digest("audio"), format: "wav".into(), from: 0, to: 100, sample_rate: 24000 },
        transcript_rev: 1, transcript_digest: digest(source), original: reading.original.clone(),
        selected: reading.selected.clone(), prepared_digest: digest(source),
        language_plan_digest: line_language_plan_digest(&plan).unwrap(), language_plan_rev: 1,
    };
    let receipt = LineReviewReceipt {
        schema: Version, context: context.clone(), pronunciation_confirmed: true, anchors: vec![],
        units: (0..2).map(|i| LineLexicalUnit {
            source: [i, i + 1], transcript: [i, i + 1], frames: [30, 80], speech_lang: "zh".into(),
        }).collect(),
    };
    let evidence = LineReviewEvidence::from_server_review(receipt).unwrap();
    let project = |plan: &LanguagePlan, expected: &str| {
        let alignment = Alignment { reading: &reading, plan, map: &map, source, normalized: source, stressed: source, engine: source };
        let focus = Focus { from: 0, to: expected.chars().count() as u32, expected: expected.into() };
        alignment.project(&focus, &|at| at <= 2, Some((&evidence, &context)))
    };
    assert_eq!(project(&plan, "中"), Err(Status::Inapplicable));
    assert_eq!(project(&plan, source), Ok([0, 2]));
    plan.speech_lang.effective = "ru".into();
    assert_eq!(project(&plan, source), Err(Status::Stale));
}

pub(in crate::performance) fn review_context(alignment: &Alignment<'_>, transcript: &str) -> LineReviewContext {
    LineReviewContext {
        project_id: "line-fixture".into(), block_id: "b".into(), sample_id: "line-17".into(), sample_rev: 1,
        audio: AudioSlice {
            hash: digest("synthetic"), format: "pcm_s16le_mono".into(),
            from: 320, to: 20000, sample_rate: 16000,
        },
        transcript_rev: 2, transcript_digest: digest(transcript),
        original: alignment.reading.original.clone(), selected: alignment.reading.selected.clone(),
        prepared_digest: alignment.reading.prepared_digest.clone(),
        language_plan_digest: line_language_plan_digest(alignment.plan).unwrap(), language_plan_rev: 3,
    }
}

fn word<'a>(text: &'a str, frames: [u32; 2], language: &'a str) -> Observation<'a> {
    Observation { text, frames, language }
}

#[test]
fn ru_021_native_frames_pause_and_stale_review() {
    let source = "Я не говорил";
    let (reading, plan, map) = fixture(source);
    let alignment = Alignment { reading: &reading, plan: &plan, map: &map, source, normalized: source, stressed: source, engine: source };
    let context = review_context(&alignment, source);
    let transcript = Transcript { text: source.into(), rev: 2, confirmed: true };
    let words = [
        word("я", [500, 1800], "ru"), word("не", [3000, 4800], "ru"),
        word("говорил", [5600, 18000], "ru"),
    ];
    let mut pcm = vec![0.0; 19680];
    for w in &words {
        pcm[(w.frames[0] - 320) as usize..(w.frames[1] - 320) as usize].fill(0.4);
    }
    let mut line = RecognizedLine {
        context: &context, original: source, transcript: &transcript, words: &words,
        pronunciation_confirmed: true, anchors: &[LineAnchor { after: 4, frame: 5000 }], pcm: &pcm,
    };
    let evidence = alignment.review_line(&line, &context, &|_| true).unwrap();
    let units = &evidence.revalidate(&context).unwrap().units;
    assert_eq!(units.len(), 3);
    for ((unit, span), observed) in units.iter().zip([[0, 1], [2, 4], [5, 12]]).zip(&words) {
        assert_eq!((unit.source, unit.transcript, unit.frames), (span, span, observed.frames));
    }
    assert_eq!(evidence.source_pause(0), Some([4800, 5600]));
    let focus = Focus { from: 2, to: 12, expected: "не говорил".into() };
    let project = |frame, ctx| alignment.project_at(&focus, frame, &|_| true, &evidence, ctx);
    for frame in [3000, 4799, 5600, 17999] {
        assert_eq!(project(frame, &context), Ok([2, 12]));
    }
    for frame in [1800, 4800, 5599, 18000] {
        assert_eq!(project(frame, &context), Err(Status::Inapplicable));
    }
    let mut stale = context.clone();
    stale.transcript_rev += 1;
    assert_eq!(project(3000, &stale), Err(Status::Stale));
    stale = context.clone();
    stale.transcript_digest = digest("other");
    line.context = &stale;
    assert_eq!(alignment.review_line(&line, &stale, &|_| true).unwrap_err(), Status::Stale);
    line.context = &context;
    line.anchors = &[LineAnchor { after: 4, frame: 5600 }];
    assert!(alignment.review_line(&line, &context, &|_| true).is_err());
    line.anchors = &[LineAnchor { after: 4, frame: 5000 }];
    let mut clipped = pcm.clone();
    clipped[3000] = 1.0;
    line.pcm = &clipped;
    assert!(alignment.review_line(&line, &context, &|_| true).is_err());
    let loud = vec![0.4; pcm.len()];
    line.pcm = &loud;
    assert!(alignment.review_line(&line, &context, &|_| true).is_err());
}

#[test]
fn zh_whole_timed_words_and_only_matching_comma() {
    let source = "我们，去";
    let (reading, mut plan, map) = fixture(source);
    plan.speech_lang.effective = "zh".into();
    plan.profile.id = "zh".into();
    let alignment = Alignment { reading: &reading, plan: &plan, map: &map, source, normalized: source, stressed: source, engine: source };
    let transcript = Transcript { text: "我们,去".into(), rev: 2, confirmed: true };
    let context = review_context(&alignment, &transcript.text);
    let mut pcm = vec![0.4; 19680];
    pcm[4480..5280].fill(0.0);
    let review = |words: &[Observation<'_>]| {
        let line = RecognizedLine {
            context: &context, original: source, transcript: &transcript, words,
            pronunciation_confirmed: true, anchors: &[LineAnchor { after: 2, frame: 5000 }], pcm: &pcm,
        };
        alignment.review_line(&line, &context, &|_| true)
    };
    let mut words = [word("我们", [500, 4800], "zh"), word(",", [4900, 5100], "zh"), word("去", [5600, 18000], "zh")];
    let evidence = review(&words).unwrap();
    assert_eq!(evidence.source_pause(0), Some([4800, 5600]));
    for (to, text, valid) in [(1, "我", false), (2, "我们", true), (4, source, false)] {
        let focus = Focus { from: 0, to, expected: text.into() };
        assert_eq!(alignment.project_at(&focus, 500, &|_| true, &evidence, &context).is_ok(), valid);
    }
    words[1].text = "，";
    assert!(review(&words).is_ok());
    words[0].text = "我们。";
    assert!(review(&words).is_err());
    words[0].text = "我们";
    for wrong in ["。", "、", ",,", "去"] {
        words[1].text = wrong;
        assert!(review(&words).is_err());
    }
}

#[test]
fn ru_compound_repeat_and_missing_observation() {
    let source = "куда-то куда-то";
    let (reading, plan, map) = fixture(source);
    let alignment = Alignment { reading: &reading, plan: &plan, map: &map, source, normalized: source, stressed: source, engine: source };
    let transcript = Transcript { text: source.into(), rev: 2, confirmed: true };
    let context = review_context(&alignment, source);
    let mut words = [
        word("куда-то", [400, 1500], "ru"), word("куда", [2000, 3000], "ru"), word("то", [3300, 4000], "ru"),
    ];
    let review = |words: &[Observation<'_>]| {
        let line = RecognizedLine {
            context: &context, original: source, transcript: &transcript, words,
            pronunciation_confirmed: true, anchors: &[], pcm: &[],
        };
        alignment.review_line(&line, &context, &|_| true)
    };
    let evidence = review(&words).unwrap();
    assert_eq!(evidence.source_pause(0), None);
    let project = |text: &str, frame| {
        let focus = Focus { from: 8, to: 8 + text.chars().count() as u32, expected: text.into() };
        alignment.project_at(&focus, frame, &|_| true, &evidence, &context)
    };
    assert_eq!(project("куда-то", 3300), Ok([8, 15]));
    assert!(project("куда-то", 400).is_err());
    assert!(project("куда-то", 3000).is_err());
    assert!(project("куда", 2000).is_err());
    assert!(review(&words[..2]).is_err());
    words[2].language = "zh";
    assert!(review(&words).is_err());
    words[2].language = "ru";
    words[2].frames = [2999, 4000];
    assert!(review(&words).is_err());
}
