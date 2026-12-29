use super::*;
use crate::performance::types::*;

fn fixture(source: &str) -> (Reading, LanguagePlan, RangeMap) {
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
