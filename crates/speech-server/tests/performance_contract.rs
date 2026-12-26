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
