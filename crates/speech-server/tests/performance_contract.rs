#[path = "../src/performance/focus_range.rs"]
mod focus_range;
#[allow(dead_code)]
#[path = "../src/performance/types.rs"]
mod types;

use serde_json::{from_str, from_value, json, to_value, Value};
use types::Status::*;
use types::*;

const EXAMPLE: &str = include_str!("../../../contracts/performance-v1/example.json");
const LEGACY: &str = include_str!("../../../contracts/performance-v1/legacy.json");
const REVIEW: &str = include_str!("../../../contracts/performance-v1/line-review-example.json");
const REGISTRY: &str = include_str!("../data/acting/speech-studio-acting-corpora.json");
const RU: &str = include_str!("../data/acting/speech-studio-ru-acting.json");
const ZH: &str = include_str!("../data/acting/speech-studio-zh-acting.json");

fn example() -> Performance {
    from_str(EXAMPLE).unwrap()
}

fn plan() -> PerformancePlan {
    example().plans.unwrap().remove(0)
}

fn sample() -> PerformanceSample {
    example().samples.unwrap().remove(0)
}

#[test]
fn shared_wire_roundtrip_and_rejections() {
    let dto = example();
    assert_eq!(to_value(&dto).unwrap(), from_str::<Value>(EXAMPLE).unwrap());
    let plan = &dto.plans.as_ref().unwrap()[0];
    plan.check(Some(&sample())).unwrap();
    let text = sample().transcript.unwrap().text;
    let focus = &dto.bindings.as_ref().unwrap()[0].focus.as_ref().unwrap()[0];
    assert_eq!(
        plan.range_map.project(&text, &text, &text, &text, focus),
        Ok([5, 11])
    );
    for bad in [
        json!({"schema":2}),
        json!({"schema":1,"plans":null}),
        json!({"schema":1,"unexpected":1}),
        json!({}),
    ] {
        assert!(from_value::<Performance>(bad).is_err());
    }
    for (pointer, value) in [
        ("/bindings/0/intensity", json!(-0.5)),
        ("/bindings/0/intent", Value::Null),
        ("/bindings/0/blockId", json!(" ")),
        ("/bindings/0/sample/purpose", json!("invalid")),
        ("/styles/0/features/pace/observations", json!([" "])),
        ("/takes/0/seed", json!("18446744073709551616")),
        ("/takes/0/seed", json!("01")),
        ("/takes/0/seed", json!(42)),
        ("/takes/0/take", json!(0)),
        ("/samples/0/audio/hash", json!("path")),
        ("/samples/0/audio/sampleRate", json!(0)),
        ("/samples/0/audio/from", json!(1.5)),
        ("/plans/0/snapshot/revision", json!(9007199254740992_u64)),
        ("/plans/0/rangeMap/sn/steps/0/src", json!([0, 1, 2])),
    ] {
        let mut wire: Value = from_str(EXAMPLE).unwrap();
        *wire.pointer_mut(pointer).unwrap() = value;
        assert!(from_value::<Performance>(wire).is_err(), "{pointer}");
    }
    let mut binding = example().bindings.unwrap().remove(0);
    binding.intensity = Some(0.);
    assert_eq!(to_value(&binding).unwrap()["intensity"], 0.);
    binding.intensity = None;
    assert!(to_value(&binding).unwrap().get("intensity").is_none());
    let failure: Failure =
        from_value(json!({"schema":1,"status":409,"reason":"changed_neighbor"})).unwrap();
    assert_eq!(failure.status, Stale);
    assert!(from_value::<Failure>(json!({"schema":1,"status":500,"reason":"failed_qc"})).is_err());
}

#[test]
fn legacy_and_extended_envelopes_preserve_all_other_fields() {
    #[derive(serde::Serialize, serde::Deserialize)]
    struct Envelope {
        #[serde(
            default,
            deserialize_with = "types::present",
            skip_serializing_if = "types::omit_performance"
        )]
        performance: Option<Performance>,
        #[serde(flatten)]
        legacy: std::collections::BTreeMap<String, Value>,
    }
    let legacy: Value = from_str(LEGACY).unwrap();
    let project: Envelope = from_value(legacy.clone()).unwrap();
    assert!(project.performance.is_none());
    assert_eq!(to_value(&project).unwrap(), legacy);
    let mut wire = legacy.clone();
    for empty in [json!({"schema":1}), json!({"schema":1,"bindings":[],"plans":[]})] {
        wire["performance"] = empty;
        let project: Envelope = from_value(wire.clone()).unwrap();
        assert!(project.performance.as_ref().unwrap().is_empty());
        assert_eq!(to_value(&project).unwrap(), legacy);
    }
    wire["performance"] = from_str(EXAMPLE).unwrap();
    assert_eq!(to_value(from_value::<Envelope>(wire.clone()).unwrap()).unwrap(), wire);
    for invalid in [Value::Null, json!({"schema":2})] {
        wire["performance"] = invalid;
        assert!(from_value::<Envelope>(wire.clone()).is_err());
    }
}

#[test]
fn frozen_reference_is_not_the_card() {
    let card = String::from("  exact excerpt  ");
    for engine in ["qwen3-tts", "qwen3-tts-ru"] {
        let prepare = |kind, mode, text| prepare_reference(engine, kind, mode, text);
        let mut policy = plan().reference_policy.unwrap();
        let x = prepare(VoiceKind::Clone, Some(Requested::XVectorOnly), Some(&card))
            .unwrap()
            .unwrap();
        assert_eq!(x.ref_text, None);
        assert_eq!(x.x_vector_only_mode, Some(true));
        policy.check(&x, &policy.audio).unwrap();
        let context = prepare(VoiceKind::Clone, Some(Requested::InContext), Some(&card))
            .unwrap()
            .unwrap();
        assert_eq!(context.ref_text, Some(card.as_str()));
        assert_eq!(context.x_vector_only_mode, None);
        policy.requested = Requested::InContext;
        policy.effective = Effective::InContext;
        policy.transcript_hash = Some(digest(card.trim()));
        assert_eq!(policy.check(&context, &policy.audio), Err(Stale));
        policy.transcript_hash = Some(digest(&card));
        policy.check(&context, &policy.audio).unwrap();
        let mut moved = policy.audio.clone();
        moved.from += 1;
        assert_eq!(policy.check(&context, &moved), Err(Stale));
        assert_eq!(prepare(VoiceKind::Clone, None, Some(&card)).unwrap(), Some(context));
        assert_eq!(prepare(VoiceKind::Clone, None, None).unwrap(), Some(x));
        assert_eq!(
            prepare(VoiceKind::Clone, Some(Requested::InContext), Some("  ")),
            Err(Inapplicable)
        );
        for kind in [VoiceKind::Preset, VoiceKind::VoiceDesign] {
            assert_eq!(prepare(kind, Some(Requested::XVectorOnly), None), Err(Inapplicable));
            assert_eq!(prepare(kind, None, None), Ok(None));
        }
    }
    assert_eq!(
        prepare_reference("higgs", VoiceKind::Clone, Some(Requested::InContext), Some(&card)),
        Err(Inapplicable)
    );
    assert_eq!(card, "  exact excerpt  ");
}

fn step(src: [u32; 2], dst: [u32; 2], kind: MapKind) -> MapStep {
    MapStep {
        src,
        dst,
        kind,
        rule: "fixture".into(),
        group: None,
        owner: None,
    }
}

fn mapping(src: &str, dst: &str, steps: Vec<MapStep>) -> TextMap {
    TextMap {
        src_hash: digest(src),
        dst_hash: digest(dst),
        steps,
    }
}

fn acting_focus(case: &Value) -> Focus {
    from_value(json!({
        "from": case["range"][0], "to": case["range"][1], "expected": case["focus"]
    })).unwrap()
}

#[test]
fn registered_practice_and_holdout_ranges_match_the_literal_readings() {
    let registry: Value = from_str(REGISTRY).unwrap();
    for (lang, data, count, holdout, reference) in [
        ("ru", RU, 24, vec![], "RU22"),
        ("zh", ZH, 36, vec!["ZHA01", "ZHA02", "ZHA03", "ZHA04"], "ZH18"),
    ] {
        let entry = registry["corpora"].as_array().unwrap().iter()
            .find(|item| item["lang"] == lang).unwrap();
        let corpus: Value = from_str(data).unwrap();
        assert_eq!(entry["file"], format!("speech-studio-{lang}-acting.json"));
        assert_eq!(entry["id"], corpus["corpus"]);
        assert_eq!(entry["profile"], corpus["profile"]);
        assert_eq!(corpus["lang"], lang);
        assert_eq!(corpus["offsets"], "Unicode scalar, zero-based, half-open");
        let cases = corpus["cases"].as_array().unwrap();
        assert_eq!(cases.len(), count);
        let stage = &corpus["reference_checks"]["second_stage"];
        assert_eq!(stage["held_out"], reference);
        assert_ne!(stage["anchor_candidate"], stage["held_out"]);
        assert!(cases.iter().any(|case| case["id"] == reference));
        let mut held = Vec::new();
        for case in cases {
            let id = case["id"].as_str().unwrap();
            if case["holdout"] == true {
                held.push(id);
            }
            assert_eq!(case["range"].is_null(), case["focus"].is_null(), "{id}");
            if !case["range"].is_null() {
                let focus = acting_focus(case);
                assert_eq!(focus.check(case["text"].as_str().unwrap()), Ok(()), "{id}");
            }
        }
        assert_eq!(held, holdout);
    }
}

// Each tuple ends one contiguous fixture step. Copy and whole replacements are
// symmetric at their endpoints; an engine cut becomes an unowned prefix.
fn paired_maps(src: &str, dst: &str, ends: &[(MapKind, u32, u32)]) -> (TextMap, TextMap) {
    use MapKind::*;
    let mut forward = Vec::new();
    let mut reverse = Vec::new();
    let (mut a, mut b) = (0, 0);
    for &(kind, x, y) in ends {
        let inverse = match kind {
            Copy | Replace => kind,
            Delete => Insert,
            Insert => panic!("unexpected insertion in fixture"),
        };
        forward.push(step([a, x], [b, y], kind));
        reverse.push(step([b, y], [a, x], inverse));
        (a, b) = (x, y);
    }
    (mapping(src, dst, forward), mapping(dst, src, reverse))
}

#[test]
fn acting_ranges_project_and_return_through_each_text_map() {
    use MapKind::*;
    for data in [RU, ZH] {
        let corpus: Value = from_str(data).unwrap();
        let cases = corpus["cases"].as_array().unwrap();
        let checks = corpus["alignment_checks"].as_array().unwrap();
        assert_eq!(checks.len(), 6);
        for check in checks {
            let id = check["case_id"].as_str().unwrap();
            let case = cases.iter().find(|case| case["id"] == id).unwrap();
            assert_ne!(case["holdout"], true);
            assert_ne!(case["id"], corpus["reference_checks"]["second_stage"]["held_out"]);
            let source = case["text"].as_str().unwrap();
            let normalized = check["normalized"].as_str().unwrap();
            let stressed = check["stressed"].as_str().unwrap();
            let mut focus = acting_focus(case);
            let (sn, ns) = paired_maps(source, normalized, match id {
                "RU07" => &[(Copy, 2, 2), (Replace, 7, 21), (Copy, 16, 30),
                            (Replace, 21, 50), (Copy, 22, 51)],
                "RU18" => &[(Copy, 2, 2), (Replace, 3, 6), (Copy, 32, 35)],
                "RU19" => &[(Copy, 39, 39)],
                "RU20" => &[(Copy, 5, 5), (Replace, 8, 8), (Copy, 18, 18),
                            (Replace, 21, 21), (Copy, 28, 28)],
                "RU23" | "RU24" => &[(Copy, 20, 20), (Replace, 25, 39), (Copy, 26, 40)],
                "ZH02" => &[(Copy, 6, 6)],
                "ZH07" => &[(Copy, 1, 1), (Replace, 6, 7), (Copy, 9, 10),
                            (Replace, 14, 14), (Copy, 15, 15)],
                "ZH08" => &[(Copy, 7, 7)],
                "ZH14" => &[(Copy, 13, 13)],
                "ZH15" | "ZH16" => &[(Copy, 2, 2), (Replace, 7, 8), (Copy, 9, 10)],
                _ => panic!("missing map for {id}"),
            });
            let end = stressed.chars().count() as u32;
            let (nu, un) = match id {
                "RU07" => paired_maps(normalized, stressed, &[
                    (Copy, 2, 2), (Replace, 21, 23), (Copy, 30, 32),
                    (Replace, 50, 55), (Copy, 51, 56),
                ]),
                "RU18" => paired_maps(normalized, stressed, &[
                    (Copy, 10, 10), (Replace, 16, 17), (Copy, 26, 27),
                    (Replace, 34, 36), (Copy, 35, 37),
                ]),
                "RU19" => paired_maps(normalized, stressed, &[
                    (Copy, 5, 5), (Replace, 11, 12), (Copy, 18, 19), (Replace, 25, 27),
                    (Copy, 32, 34), (Replace, 38, 41), (Copy, 39, 42),
                ]),
                "RU20" => paired_maps(normalized, stressed, &[
                    (Copy, 9, 9), (Replace, 15, 15), (Copy, 22, 22),
                    (Replace, 27, 28), (Copy, 28, 29),
                ]),
                "RU23" | "RU24" => paired_maps(normalized, stressed, &[
                    (Replace, 20, 23), (Replace, 39, 44), (Copy, 40, 45),
                ]),
                _ => paired_maps(normalized, stressed, &[(Copy, end, end)]),
            };
            let (cut, engine_range, spoken) = match id {
                "RU07" => (2, [0, 21], "пятн+адцать тр+идцать"),
                "RU18" => (7, [20, 29], "верн+улся"),
                "RU19" => (15, [19, 26], "сказ+ал"),
                "RU20" => (5, [13, 16], "всё"),
                "RU23" | "RU24" => (23, [0, 21], "пятн+адцать тр+идцать"),
                "ZH02" => (1, [0, 2], "明天"),
                "ZH07" => (1, [0, 6], "十五点三十分"),
                "ZH08" => (3, [1, 3], "等等"),
                "ZH14" => (9, [0, 2], "明天"),
                "ZH15" | "ZH16" => (2, [0, 6], "十五点三十分"),
                _ => unreachable!(),
            };
            let engine = scalar_slice(stressed, [cut, end]).unwrap();
            let (ue, eu) = paired_maps(stressed, engine, &[(Delete, cut, 0), (Copy, end, end - cut)]);
            let map = RangeMap { version: "1".into(), sn, nu, ue };
            let project = |f: &Focus| map.project(source, normalized, stressed, engine, f);
            let (n, u) = match check["expected"].as_str().unwrap() {
                "project" => (
                    from_value(check["normalized_range"].clone()).unwrap(),
                    from_value(check["stressed_range"].clone()).unwrap(),
                ),
                "blocked_422" => {
                    assert!(check["normalized_range"].is_null() && check["stressed_range"].is_null());
                    assert_eq!(project(&focus), Err(Inapplicable), "{id}");
                    let [from, to] = from_value::<[u32; 2]>(check["atomic_source"].clone()).unwrap();
                    focus = Focus { from, to, expected: "15:30".into() };
                    match id {
                        "RU23" | "RU24" => ([20, 39], [23, 44]),
                        "ZH15" | "ZH16" => ([2, 8], [2, 8]),
                        _ => panic!("unexpected atomic case {id}"),
                    }
                }
                other => panic!("{id}: {other}"),
            };
            let original = [focus.from, focus.to];
            assert_eq!(map.sn.project(source, normalized, original), Ok(n), "{id}");
            assert_eq!(map.nu.project(normalized, stressed, n), Ok(u), "{id}");
            assert_eq!(project(&focus), Ok(engine_range), "{id}");
            assert_eq!(scalar_slice(engine, engine_range), Ok(spoken), "{id}");
            let back_u = eu.project(engine, stressed, engine_range).unwrap();
            let back_n = un.project(stressed, normalized, back_u).unwrap();
            assert_eq!((back_u, back_n), (u, n), "{id}");
            assert_eq!(ns.project(normalized, source, back_n), Ok(original), "{id}");
            assert_eq!(
                map.project(&format!("{source}!"), normalized, stressed, engine, &focus),
                Err(Stale), "{id}"
            );
            assert_eq!(project(&Focus { expected: "edited".into(), ..focus.clone() }), Err(Stale));
            assert_eq!(project(&Focus { to: focus.from, ..focus }), Err(Invalid));
            let mut broken = map;
            broken.ue.steps[1].src[0] += 1;
            assert_eq!(broken.ue.check(stressed, engine), Err(Invalid), "{id}");
        }
    }
}

#[test]
fn selected_segment_uses_registry_languages_and_trusted_grapheme_boundaries() {
    let registry: Value = from_str(REGISTRY).unwrap();
    let checks = registry["language_checks"].as_array().unwrap();
    let mixed = checks.iter().find(|case| case["id"] == "mixed").unwrap();
    let text = mixed["text"].as_str().unwrap();
    let mut snapshot = plan().snapshot;
    let reading = &mut snapshot.reading;
    reading.selected.digest = digest(text);
    reading.original = reading.selected.clone();
    let language = &mut snapshot.language_plan;
    let segment = &mixed["segments"][0];
    let [from, to] = from_value::<[u32; 2]>(segment["range"].clone()).unwrap();
    let profile = registry["corpora"].as_array().unwrap().iter()
        .find(|entry| entry["lang"] == segment["speechLang"]).unwrap();
    let selected = |tag: &Value| Language {
        selected: tag.as_str().unwrap().into(),
        effective: tag.as_str().unwrap().into(),
        source: LanguageSource::Segment,
        engine_code: None,
        pronunciation: None,
    };
    language.segments.push(Segment {
        from, to,
        expected: segment["expected"].as_str().unwrap().into(),
        text_lang: selected(&segment["textLang"]),
        speech_lang: selected(&segment["speechLang"]),
        profile: ReadingProfile {
            id: profile["profile"].as_str().unwrap().into(),
            metric_unit: profile["unit"].as_str().unwrap().into(),
            ..language.profile.clone()
        },
    });
    let permitted = |i| matches!(i, 11 | 15);
    assert_eq!(language.check(text, reading, &permitted), Ok(()));
    assert_eq!(language.speech_at(from - 1).effective, mixed["speechLang"]);
    assert_eq!(language.speech_at(from).effective, "zh");
    assert_eq!(language.speech_at(to - 1).effective, "zh");
    assert_eq!(language.speech_at(to).effective, "ru");
    assert_eq!(language.check(&format!("{text}!"), reading, &permitted), Err(Stale));

    let cluster = checks.iter().find(|case| case["id"] == "cluster").unwrap();
    let text = cluster["text"].as_str().unwrap();
    reading.selected.digest = digest(text);
    reading.original = reading.selected.clone();
    let segment = &mut language.segments[0];
    [segment.from, segment.to] = from_value::<[u32; 2]>(cluster["invalidRange"].clone()).unwrap();
    segment.text_lang = selected(&cluster["textLang"]);
    segment.speech_lang = segment.text_lang.clone();
    segment.profile.id = "fr".into();
    segment.expected = "e".into();
    let boundaries = |i| matches!(i, 3 | 5);
    assert_eq!(language.check(text, reading, &boundaries), Err(Inapplicable));
    language.segments[0].to = 5;
    language.segments[0].expected = "e\u{301}".into();
    assert_eq!(language.check(text, reading, &boundaries), Ok(()));
}

#[test]
fn repeated_han_focus_needs_the_selected_word_and_current_review_witness() {
    let corpus: Value = from_str(ZH).unwrap();
    let case = corpus["cases"].as_array().unwrap().iter().find(|c| c["id"] == "ZH08").unwrap();
    let text = case["text"].as_str().unwrap();
    let focus = acting_focus(case);
    focus.check(text).unwrap();
    let mut receipt: LineReviewReceipt = from_str(REVIEW).unwrap();
    let context = &mut receipt.context;
    context.selected.digest = digest(text);
    context.original = context.selected.clone();
    context.transcript_digest = digest(text);
    context.prepared_digest = digest(text);
    receipt.anchors.clear();
    receipt.units = [
        ([0, 1], [500, 1100]), ([1, 2], [500, 1100]), ([3, 4], [1300, 1600]),
        ([4, 5], [1600, 2300]), ([5, 6], [1600, 2300]),
    ].into_iter().map(|(source, frames)| LineLexicalUnit {
        source, transcript: source, frames, speech_lang: "zh".into(),
    }).collect();
    let evidence = LineReviewEvidence::from_server_review(receipt.clone()).unwrap();
    assert_eq!(evidence.revalidate(&receipt.context), Ok(&receipt));
    assert!(evidence.contains_focus(&focus));
    let partial = Focus { from: 4, to: 5, expected: "等".into() };
    partial.check(text).unwrap();
    assert!(!evidence.contains_focus(&partial));
    let mut changed = receipt.context;
    changed.selected.digest = digest("等等，再等等！");
    assert_eq!(evidence.revalidate(&changed), Err(Stale));
}

#[test]
fn exact_scalar_maps_follow_the_chosen_occurrence_across_all_three_stages() {
    use MapKind::*;
    for (source, normalized, stressed, engine, n, u) in [
        ("12\r\n12", "12\r\nдвенадцать", "12\r\nдвен+адцать", "двен+адцать", 14, 15),
        ("中文\r\n12", "中文\r\n十二", "中文\r\n十二", "十二", 6, 6),
    ] {
        let sn = mapping(source, normalized, vec![
            step([0, 4], [0, 4], Copy),
            step([4, 6], [4, n], Replace),
        ]);
        let nu = if n == u {
            mapping(normalized, stressed, vec![step([0, n], [0, u], Copy)])
        } else {
            let mut mark = step([8, 8], [8, 9], Insert);
            mark.owner = Some([8, 9]);
            mapping(normalized, stressed, vec![
                step([0, 8], [0, 8], Copy),
                mark,
                step([8, n], [9, u], Copy),
            ])
        };
        let ue = mapping(stressed, engine, vec![
            step([0, 4], [0, 0], Delete),
            step([4, u], [0, u - 4], Copy),
        ]);
        let map = RangeMap { version: "1".into(), sn, nu, ue };
        let mut focus = Focus { from: 4, to: 6, expected: "12".into() };
        assert_eq!(map.project(source, normalized, stressed, engine, &focus), Ok([0, u - 4]));
        assert_eq!(map.project(source, normalized, stressed, "other", &focus), Err(Stale));
        focus.expected = "21".into();
        assert_eq!(map.project(source, normalized, stressed, engine, &focus), Err(Stale));
        focus.from = 5;
        focus.expected = "2".into();
        assert_eq!(map.project(source, normalized, stressed, engine, &focus), Err(Inapplicable));
    }
    assert_ne!(digest("ё"), digest("е\u{308}"));
    assert_eq!(scalar_slice("𠀀\r\n文", [3, 4]), Ok("文"));
    assert_eq!(scalar_slice("𠀀", [0, 2]), Err(Invalid));
}

#[test]
fn malformed_maps_and_stale_text() {
    use MapKind::*;
    let mut m = mapping(
        "abc",
        "a+c",
        vec![
            step([0, 1], [0, 1], Copy),
            step([1, 2], [1, 1], Delete),
            step([2, 2], [1, 2], Insert),
            step([2, 3], [2, 3], Copy),
        ],
    );
    assert_eq!(m.project("abc", "a+c", [1, 2]), Err(Inapplicable));
    assert_eq!(m.check("abc", "a-c"), Err(Stale));
    m.steps[2].dst[0] = 0;
    assert_eq!(m.check("abc", "a+c"), Err(Invalid));
    m.steps[2].dst[0] = 1;
    m.steps.pop();
    assert_eq!(m.check("abc", "a+c"), Err(Invalid));
    let mut p = plan();
    p.range_map.nu.dst_hash = digest("edited");
    assert_eq!(p.check(Some(&sample())), Err(Stale));
}

#[test]
fn marks_belong_to_the_unit_not_its_neighbors() {
    use MapKind::*;
    let mut m = mapping(
        "a b c",
        "a +b! c",
        vec![
            step([0, 2], [0, 2], Copy),
            step([2, 2], [2, 3], Insert),
            step([2, 3], [3, 4], Copy),
            step([3, 3], [4, 5], Insert),
            step([3, 5], [5, 7], Copy),
        ],
    );
    m.steps[1].owner = Some([2, 3]);
    m.steps[3].owner = Some([2, 3]);
    assert_eq!(m.project("a b c", "a +b! c", [2, 3]), Ok([2, 5]));
    assert_eq!(m.project("a b c", "a +b! c", [0, 2]), Ok([0, 2]));
    assert_eq!(m.project("a b c", "a +b! c", [3, 5]), Ok([5, 7]));
    m.steps[1].owner = Some([0, 3]);
    assert_eq!(m.project("a b c", "a +b! c", [2, 3]), Err(Inapplicable));
    m.steps[1].owner = Some([1, 3]);
    assert_eq!(m.check("a b c", "a +b! c"), Err(Invalid));
    m.steps[1].owner = None;
    m.steps[3].owner = None;
    assert_eq!(m.project("a b c", "a +b! c", [2, 3]), Ok([3, 4]));
    assert_eq!(m.project("a b c", "a +b! c", [0, 5]), Err(Inapplicable));
}

#[test]
fn language_uses_the_selected_reading_and_trusted_boundaries() {
    let mut snap = plan().snapshot;
    let language = &mut snap.language_plan;
    let reading = &mut snap.reading;
    let text = "Завтра 明天!";
    let original = "明天!";
    reading.original.digest = digest(original);
    reading.selected.id = "translation".into();
    reading.selected.digest = digest(text);
    reading.requires_translation = true;
    let zh = language.voice_ref_lang.clone().unwrap();
    language.source_lang = zh.clone();
    let allow = |_: u32| true;
    language.check(text, reading, &allow).unwrap();
    assert_eq!(language.check(original, reading, &allow), Err(Stale));
    reading.approved = false;
    assert_eq!(language.check(text, reading, &allow), Err(Inapplicable));
    reading.approved = true;

    let before = line_language_plan_digest(language).unwrap();
    let segment = Segment {
        from: 7,
        to: 9,
        expected: "明天".into(),
        text_lang: zh.clone(),
        speech_lang: Language {
            effective: "zh".into(),
            source: LanguageSource::Segment,
            ..zh.clone()
        },
        profile: language.profile.clone(),
    };
    language.segments.push(segment.clone());
    assert_ne!(line_language_plan_digest(language).unwrap(), before);
    assert_eq!(language.check(text, reading, &|i| i != 9), Err(Inapplicable));
    language.check(text, reading, &allow).unwrap();
    assert_eq!(language.speech_at(6).effective, "ru");
    assert_eq!(language.speech_at(7).effective, "zh");
    assert_eq!(language.speech_at(9).effective, "ru");
    language.segments.push(segment);
    assert_eq!(language.check(text, reading, &allow), Err(Invalid));
    language.segments.clear();
    language.speech_lang.effective = "fr".into();
    language.sample_lang = Some(Language { effective: "es".into(), ..zh.clone() });
    let fr = &language.speech_lang;
    assert_eq!(resolve_speech(&zh, None, None, None, None), &zh);
    assert_eq!(resolve_speech(&zh, Some(&zh), Some(fr), None, None).effective, "fr");
    assert_eq!(resolve_speech(&zh, None, Some(fr), Some(&zh), None), &zh);
    assert_eq!(resolve_speech(&zh, None, None, Some(&zh), Some(fr)).effective, "fr");

    let mut p = plan();
    let mut old = p.snapshot.clone();
    for target in ["fr", "zh", "ru"] {
        p.snapshot.language_plan.speech_lang.effective = target.into();
        assert_eq!(old.check(&p.snapshot), Err(Stale));
        old = p.snapshot.clone();
    }
    assert_eq!(old.check(&p.snapshot), Ok(()));
}

#[test]
fn line_and_style_have_different_prerequisites() {
    let mut p = plan();
    let mut line = sample();
    line.sample_lang = "es".into();
    assert_eq!(p.check(Some(&line)), Err(Inapplicable));
    line.sample_lang = "ru".into();
    line.reading.as_mut().unwrap().rev += 1;
    assert_eq!(p.check(Some(&line)), Err(Stale));
    p.route = Route::TtsStyle;
    assert_eq!(p.check(Some(&sample())), Err(Inapplicable));
    line.purpose = Purpose::Style;
    assert_eq!(line.check(), Err(Invalid));
    line.reading = None;
    line.sample_lang = "es".into();
    p.sample.as_mut().unwrap().purpose = Purpose::Style;
    p.check(Some(&line)).unwrap();
}

fn candidate() -> Candidate {
    from_value(json!({
        "request_id":"r", "expected_revision":1,
        "performance":{"plan_id":"plan-1","route":"tts_line","variant":"one","budget":1}
    })).unwrap()
}

#[test]
fn first_use_stale_selection_live_link_and_conflicts() {
    let mut p = plan();
    let mut candidate = candidate();
    candidate.check(&p).unwrap();
    let mut accept: Accept = from_value(json!({
        "request_id":"r", "expected_revision":1, "plan_id":"plan-1",
        "candidate_take":2, "selection":"use_first", "confirmed":true
    })).unwrap();
    accept.check(&p, &p.snapshot, true).unwrap();
    assert_eq!(accept.check(&p, &p.snapshot, false), Err(Inapplicable));
    accept.selection = Selection::Approve;
    assert_eq!(accept.check(&p, &p.snapshot, true), Err(Inapplicable));
    p.snapshot.selected.active = Some(1);
    accept.comparison = Some("fresh-token".into());
    accept.fingerprint = Some("fingerprint".into());
    accept.approved_take = Some(1);
    accept.check(&p, &p.snapshot, true).unwrap();
    accept.confirmed = false;
    assert_eq!(accept.check(&p, &p.snapshot, true), Err(Inapplicable));
    accept.confirmed = true;
    let mut stale = p.snapshot.clone();
    stale.selected.pinned = Some(1);
    assert_eq!(accept.check(&p, &stale, true), Err(Stale));
    candidate.match_previous = Some(MatchPrevious { block: "b16".into(), take: 3 });
    assert_eq!(candidate.check(&p), Err(Inapplicable));
    candidate.voice = Some("voice-1".into());
    assert_eq!(candidate.check(&p), Err(Invalid));
    candidate.voice = None;
    let audio = p.reference_policy.take().unwrap().audio;
    p.engine = "drama".into();
    p.snapshot.reference_mode = Requested::Auto;
    p.snapshot.transition = TransitionSnapshot {
        mode: LinkMode::Live,
        source: Source::MatchPrevious,
        previous: Some(FrozenTake {
            block: "b16".into(),
            take: 3,
            audio,
            recipe_hash: digest("left"),
            voice_fingerprint: p.snapshot.voice_fingerprint.clone(),
            speech_lang: "ru".into(),
            profile: "ru".into(),
            character_id: "a".into(),
            scene_id: None,
            mood_id: None,
            style_rev: None,
        }),
        style_source: None,
        unavailable: None,
    };
    p.check(Some(&sample())).unwrap();
    candidate.check(&p).unwrap();
    candidate.match_previous = None;
    candidate.check(&p).unwrap();
    let mut changed = p.snapshot.clone();
    changed.transition.previous.as_mut().unwrap().audio.hash = digest("replaced left file");
    assert_eq!(p.snapshot.check(&changed), Err(Stale));
    p.snapshot.transition.mode = LinkMode::Explicit;
    assert_eq!(candidate.check(&p), Err(Invalid));
}

#[test]
fn conversion_is_not_a_fallback_or_voice_swap() {
    let mut p = plan();
    let mut line = sample();
    p.route = Route::VoiceConversion;
    p.engine = "fixture-converter".into();
    p.snapshot.reference_mode = Requested::Auto;
    let target = p.reference_policy.take().unwrap().audio;
    assert_eq!(p.check(Some(&line)), Err(Invalid));
    p.conversion = Some(Conversion {
        sample_id: line.id.clone(),
        sample_rev: line.rev,
        input: line.audio.clone(),
        target,
        voice_rev: 1,
        consent: true,
        storage: line.storage,
        full_line: true,
        transcript_confirmed: true,
        graph_version: "v1".into(),
        preparation_version: "v1".into(),
        postprocess_version: "v1".into(),
    });
    p.check(Some(&line)).unwrap();
    let mut request = candidate();
    request.performance.route = Route::VoiceConversion;
    request.check(&p).unwrap();
    request.rate = Some(1.);
    assert_eq!(request.check(&p), Err(Inapplicable));
    line.consent = false;
    assert_eq!(p.check(Some(&line)), Err(Inapplicable));
    line.consent = true;
    line.rev += 1;
    assert_eq!(p.check(Some(&line)), Err(Stale));
    line.rev -= 1;
    line.transcript.as_mut().unwrap().confirmed = false;
    assert_eq!(p.check(Some(&line)), Err(Inapplicable));
    line.transcript.as_mut().unwrap().confirmed = true;
    let target = p.conversion.as_ref().unwrap().target.clone();
    p.conversion.as_mut().unwrap().target = line.audio.clone();
    assert_eq!(p.check(Some(&line)), Err(Inapplicable));
    p.conversion.as_mut().unwrap().target = target;
    line.availability = Availability::Deleted;
    assert_eq!(line.check(), Err(Invalid));
    line.asset_id = None;
    line.transcript = None;
    line.check().unwrap();
    assert_eq!(p.check(Some(&line)), Err(Inapplicable));
}

#[test]
fn scene_transition_details_roundtrip_without_reinterpreting_legacy_ids() {
    let wire: Value = from_str(EXAMPLE).unwrap();
    let scene_wire = &wire["scenes"][0];
    let scene: ScenePlan = from_value(scene_wire.clone()).unwrap();
    assert_eq!(to_value(&scene).unwrap(), *scene_wire);
    let blocks = ["b15", "b16", "b17", "b18", "b19", "b20", "b21"];
    let index = |id: &str| blocks.iter().position(|candidate| *candidate == id);
    assert_eq!(scene.check_transitions(index), Ok(()));
    let mut legacy = scene_wire.clone();
    legacy.as_object_mut().unwrap().remove("transitionDetails");
    let old: ScenePlan = from_value(legacy.clone()).unwrap();
    assert!(old.transition_details.is_none());
    assert_eq!(to_value(&old).unwrap(), legacy);
    assert_eq!(old.check_transitions(|_| None), Ok(()));

    let mut unknown = scene_wire.clone();
    unknown["transitionDetails"][0]["action"] = json!("unknown");
    let explicit: ScenePlan = from_value(unknown.clone()).unwrap();
    assert_eq!(explicit.transition_details.as_ref().unwrap()[0].action, SceneAction::Unknown);
    assert_eq!(to_value(explicit).unwrap(), unknown);
    for (pointer, invalid) in [
        ("/transitionDetails", Value::Null),
        ("/transitionDetails/0/action", json!("future_action")),
        ("/transitionDetails/0/steps", json!(0)),
        ("/transitionDetails/0/strength", json!(1.01)),
        ("/transitionDetails/0/blockId", json!({"path":"fixture.wav"})),
    ] {
        let mut invalid_wire = scene_wire.clone();
        *invalid_wire.pointer_mut(pointer).unwrap() = invalid;
        assert!(from_value::<ScenePlan>(invalid_wire).is_err(), "{pointer}");
    }
    for (field, invalid, status) in [
        ("id", "no-legacy-id", Invalid),
        ("blockId", "b15", Invalid),
        ("untilBlock", "b16", Invalid),
        ("untilBlock", "b21", Invalid),
        ("untilBlock", "missing", Stale),
        ("addressee", "unlisted", Inapplicable),
    ] {
        let mut invalid_wire = scene_wire.clone();
        invalid_wire["transitionDetails"][0][field] = json!(invalid);
        let changed: ScenePlan = from_value(invalid_wire).unwrap();
        assert_eq!(changed.check_transitions(index), Err(status), "{field}={invalid}");
    }
    let mut repeated = scene.clone();
    let details = repeated.transition_details.as_mut().unwrap();
    details.push(details[0].clone());
    assert_eq!(repeated.check_transitions(index), Err(Invalid));
}

#[test]
fn server_line_review_witness_binds_current_context_and_measured_pauses() {
    let wire: Value = from_str(REVIEW).unwrap();
    let receipt: LineReviewReceipt = from_value(wire.clone()).unwrap();
    assert_eq!(to_value(&receipt).unwrap(), wire);
    let evidence = LineReviewEvidence::from_server_review(receipt.clone()).unwrap();
    assert_eq!(evidence.revalidate(&receipt.context).unwrap(), &receipt);
    assert!(!format!("{evidence:?}").contains(&receipt.context.sample_id));
    assert_eq!(evidence.source_pause(0), None);
    let evidence = evidence.with_source_pauses(&[[4800, 5600]]).unwrap();
    assert_eq!(evidence.source_pause(0), Some([4800, 5600]));
    assert!(evidence.contains_focus(&Focus { from: 2, to: 4, expected: "же".into() }));
    for core in [[4799, 5100], [4800, 5000], [4900, 5601]] {
        let fresh = LineReviewEvidence::from_server_review(receipt.clone()).unwrap();
        assert!(matches!(fresh.with_source_pauses(&[core]), Err(Inapplicable)));
    }
    for (field, replacement) in [
        ("projectId", json!("different-project")),
        ("blockId", json!("different-block")),
        ("sampleId", json!("different-sample")),
        ("sampleRev", json!(2)),
        ("transcriptRev", json!(3)),
        ("transcriptDigest", json!(digest("different transcript"))),
        ("preparedDigest", json!(digest("different reading"))),
        ("languagePlanRev", json!(4)),
        ("languagePlanDigest", json!(digest("different language plan"))),
    ] {
        let mut current = wire["context"].clone();
        current[field] = replacement;
        assert_eq!(evidence.revalidate(&from_value(current).unwrap()), Err(Stale), "{field}");
    }
    let mut current = receipt.context.clone();
    current.audio.from -= 1;
    assert_eq!(evidence.revalidate(&current), Err(Stale));
    current = receipt.context.clone();
    current.audio.hash = digest("new PCM");
    assert_eq!(evidence.revalidate(&current), Err(Stale));
    current = receipt.context.clone();
    current.selected.rev += 1;
    assert_eq!(evidence.revalidate(&current), Err(Stale));

    let mut unsigned = receipt.clone();
    unsigned.pronunciation_confirmed = false;
    assert!(matches!(
        LineReviewEvidence::from_server_review(unsigned),
        Err(Inapplicable)
    ));
    let mut invalid = receipt.clone();
    invalid.anchors.push(LineAnchor { after: 12, frame: 4900 });
    assert!(matches!(LineReviewEvidence::from_server_review(invalid), Err(Invalid)));
    let mut invalid = receipt;
    invalid.units[1].frames = [1000, 1500];
    assert!(matches!(LineReviewEvidence::from_server_review(invalid), Err(Invalid)));
}

#[test]
fn line_outcome_is_versioned_not_permission() {
    for (status, response) in [
        ("confirmed", None),
        ("lexical_mismatch", Some(Inapplicable)),
        ("ambiguous_alignment", Some(Inapplicable)),
        ("pronunciation_required", Some(Inapplicable)),
        ("unavailable", Some(Inapplicable)),
        ("stale", Some(Stale)),
    ] {
        let value = json!({"schema":1,"status":status});
        let outcome: LineReviewOutcome = from_value(value.clone()).unwrap();
        assert_eq!(outcome.status.response_status(), response);
        assert_eq!(to_value(outcome).unwrap(), value);
    }
    for bad in [
        json!({"schema":2,"status":"confirmed"}),
        json!({"schema":1,"status":"unknown"}),
        json!({"schema":1,"status":"confirmed","permission":true}),
    ] {
        assert!(from_value::<LineReviewOutcome>(bad).is_err());
    }
}
