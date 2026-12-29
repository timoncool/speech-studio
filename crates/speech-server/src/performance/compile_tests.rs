use super::*;

const TEXT: &str = "Hi";

fn language(code: &str) -> Language {
    Language {
        selected: code.into(), effective: code.into(), source: LanguageSource::Block,
        engine_code: None, pronunciation: None,
    }
}

struct Fixture {
    snapshot: JobSnapshot,
    map: RangeMap,
    permitted: BTreeSet<u32>,
}

impl Fixture {
    fn new() -> Self {
        let hash = digest(TEXT);
        let revision = TextRevision { id: "text".into(), rev: 1, digest: hash.clone() };
        let map = TextMap {
            src_hash: hash.clone(), dst_hash: hash.clone(),
            steps: vec![MapStep {
                src: [0, 2], dst: [0, 2], kind: MapKind::Copy,
                rule: "copy".into(), group: None, owner: None,
            }],
        };
        Self {
            snapshot: JobSnapshot {
                project_id: "p".into(), revision: 1, block_id: "b".into(),
                reading: Reading {
                    original: revision.clone(), selected: revision, approved: true,
                    requires_translation: false, prepared_digest: hash.clone(),
                },
                language_plan: LanguagePlan {
                    source_lang: language("en"), text_lang: language("en"), speech_lang: language("en"),
                    voice_ref_lang: None, sample_lang: None, direction_lang: None, segments: vec![],
                    profile: ReadingProfile {
                        id: "reader".into(), version: "1".into(), rules: vec![], segmenter: "words".into(),
                        alignment_unit: "word".into(), metric_unit: "word".into(), pronunciation: vec![],
                    },
                },
                dictionary_hash: hash.clone(), settings_hash: hash.clone(), voice_fingerprint: hash.clone(),
                references: vec![], neighbors_hash: hash.clone(),
                selected: SelectionSnapshot {
                    active: None, approved: None, pinned: None, review: None,
                    trim_hash: hash.clone(), qc_hash: hash.clone(), cue_hash: hash,
                },
                transition: TransitionSnapshot {
                    mode: LinkMode::Off, source: Source::Library, previous: None,
                    style_source: None, unavailable: None,
                },
                reference_mode: Requested::Auto, map_version: "map".into(),
                original_key: "selected".into(), proposed_key: "current".into(),
            },
            map: RangeMap { version: "map".into(), sn: map.clone(), nu: map.clone(), ue: map },
            permitted: BTreeSet::from([0, 1, 2]),
        }
    }

    fn input(&self) -> Input<'_> {
        Input {
            id: "plan", snapshot: &self.snapshot, original_key: "selected", proposed_key: "current",
            projection: Projection {
                reading: &self.snapshot.reading, language: &self.snapshot.language_plan, map: &self.map,
                source: TEXT, normalized: TEXT, stressed: TEXT, engine_text: TEXT, permitted: &self.permitted,
            },
            route: Route::TtsStyle, engine: "higgs", adapter_version: "1",
            voice_id: "voice", voice_kind: VoiceKind::Clone, voice_fingerprint: &self.snapshot.voice_fingerprint,
            reference: None, sample: None, review: None, conversion: None, converter: None,
            languages: BTreeMap::from([("en", LanguageSupport {
                axes: BTreeSet::from(["pace", "pitch"]), tone: Tone::NonTonal,
            })]),
            accepted_rows: &[], focus: None, locks: BTreeSet::new(),
            controls: vec![], report: None, targets: BTreeMap::new(),
        }
    }
}

fn pace(scope: Scope, command: &'static str) -> Control<'static> {
    Control { scope, axis: "pace", command, strength: 1.0, required: false, observation: None }
}

#[test]
fn structural_conversion_is_not_permission_to_render() {
    let fixture = Fixture::new();
    let s = &fixture.snapshot;
    let audio = AudioSlice { hash: digest("source"), format: "wav".into(), from: 40, to: 320, sample_rate: 16000 };
    let target = AudioSlice { hash: digest("target"), ..audio.clone() };
    let mut sample = PerformanceSample {
        id: "line".into(), rev: 2, purpose: Purpose::Line, asset_id: Some("asset".into()),
        audio: audio.clone(), sample_lang: "en".into(), segments: vec![],
        transcript: Some(Transcript { text: TEXT.into(), rev: 1, confirmed: true }),
        quality: vec![], storage: Storage::Project, consent: true,
        availability: Availability::Available, reading: Some(s.reading.selected.clone()),
    };
    let context = LineReviewContext {
        project_id: s.project_id.clone(), block_id: s.block_id.clone(), sample_id: sample.id.clone(),
        sample_rev: 2, audio: audio.clone(), transcript_rev: 1, transcript_digest: digest(TEXT),
        original: s.reading.original.clone(), selected: s.reading.selected.clone(),
        prepared_digest: digest(TEXT), language_plan_digest: line_language_plan_digest(&s.language_plan).unwrap(),
        language_plan_rev: 1,
    };
    let evidence = LineReviewEvidence::from_server_review(LineReviewReceipt {
        schema: Version, context: context.clone(), pronunciation_confirmed: true, anchors: vec![],
        units: vec![LineLexicalUnit {
            source: [0, 2], transcript: [0, 2], frames: [40, 320], speech_lang: "en".into(),
        }],
    }).unwrap();
    let conversion = Conversion {
        sample_id: sample.id.clone(), sample_rev: 2, input: audio, target: target.clone(),
        voice_rev: 1, consent: true, storage: Storage::Project, full_line: true, transcript_confirmed: true,
        graph_version: "g".into(), preparation_version: "p".into(), postprocess_version: "v".into(),
    };
    let mut input = fixture.input();
    input.route = Route::VoiceConversion;
    input.engine = "test-converter";
    input.conversion = Some(&conversion);
    input.sample = Some(&sample);
    input.review = Some((&context, &evidence));
    assert_eq!(compile(&input), Err(Inapplicable));
    input.converter = Some(Converter {
        engine: "test-converter", confirmed_full_line: &conversion.input, input_frames: 320, library_frames: 320,
        approved_local_available: true, graph_version: "g", preparation_version: "p", postprocess_version: "v",
        library_audio: &target, voice_rev: 1, target_consent: true,
    });
    let plan = compile(&input).unwrap();
    assert_eq!(plan.check(Some(&sample)), Ok(()));
    input.converter.as_mut().unwrap().input_frames = 319;
    assert_eq!(compile(&input), Err(Invalid));
    input.converter.as_mut().unwrap().input_frames = 320;
    input.converter.as_mut().unwrap().target_consent = false;
    assert_eq!(compile(&input), Err(Inapplicable));
    input.converter.as_mut().unwrap().target_consent = true;
    input.controls.push(pace(Scope::Project, "slow"));
    assert_eq!(compile(&input), Err(Inapplicable));
    input.controls.clear();
    input.review = None;
    assert_eq!(compile(&input), Err(Inapplicable));
    input.route = Route::TtsLine;
    input.engine = "higgs";
    input.converter = None;
    input.conversion = None;
    assert_eq!(compile(&input), Err(Inapplicable));
    input.review = Some((&context, &evidence));
    assert_eq!(compile(&input).unwrap().route, Route::TtsLine);
    sample.reading.as_mut().unwrap().rev += 1;
    let mut stale = fixture.input();
    stale.route = Route::TtsLine;
    stale.sample = Some(&sample);
    stale.review = Some((&context, &evidence));
    assert_eq!(compile(&stale), Err(Stale));
}

#[test]
fn priority_locks_zero_and_duplicate_scenes() {
    let fixture = Fixture::new();
    let row = Row {
        chapter: "ch".into(), scene: "sc".into(), block: "b".into(), order: 0, role: "role".into(),
        mood: None, style: None, origin: None, locks: vec![], tempo: None, step: None, focus: None,
        language: fixture.snapshot.language_plan.clone(), reading: fixture.snapshot.reading.clone(), conflict: false,
    };
    let rows = [row.clone(), row];
    let mut input = fixture.input();
    input.accepted_rows = &rows;
    assert_eq!(compile(&input), Err(Invalid));
    input.accepted_rows = &rows[..1];
    let focus = Focus { from: 0, to: 2, expected: TEXT.into() };
    input.focus = Some(&focus);
    for (scope, command) in [
        (Scope::Project, "a"), (Scope::Role, "b"), (Scope::Scene, "c"),
        (Scope::Block, "d"), (Scope::Selection, "e"),
    ] {
        input.controls.push(pace(scope, command));
        let plan = compile(&input).unwrap();
        assert_eq!(plan.commands, [command]);
        assert_eq!(plan.losses.len(), input.controls.len() - 1);
    }
    let before = compile(&input).unwrap();
    input.controls.reverse();
    assert_eq!(compile(&input).unwrap(), before);
    input.locks.insert("pace");
    let locked = compile(&input).unwrap();
    assert!(locked.commands.is_empty());
    assert!(locked.losses.contains(&"pace:Selection:locked".into()));
    input.locks.clear();
    input.controls[0].strength = 0.0;
    assert!(compile(&input).unwrap().commands.is_empty());
    input.controls[0].strength = f64::NAN;
    assert_eq!(compile(&input), Err(Invalid));
}

#[test]
fn unsupported_is_a_loss_or_a_blocker() {
    let fixture = Fixture::new();
    let mut input = fixture.input();
    input.controls.push(Control { axis: "unknown", ..pace(Scope::Block, "x") });
    let plan = compile(&input).unwrap();
    assert!(plan.commands.is_empty());
    assert_eq!(plan.losses, ["unknown:Block:unsupported"]);
    input.controls[0].required = true;
    assert_eq!(compile(&input), Err(Inapplicable));
}

#[test]
fn missing_pitch_and_mixed_tone_do_not_become_zero() {
    let mut fixture = Fixture::new();
    let language_plan = &mut fixture.snapshot.language_plan;
    language_plan.segments.push(Segment {
        from: 1, to: 2, expected: "i".into(), text_lang: language("zh"),
        speech_lang: language("zh"), profile: language_plan.profile.clone(),
    });
    let mut input = fixture.input();
    input.controls.push(Control {
        axis: "pitch", observation: Some("span_st"), ..pace(Scope::Block, "rise")
    });
    assert_eq!(compile(&input), Err(Inapplicable));
    input.languages.insert("zh", LanguageSupport { axes: BTreeSet::from(["pitch"]), tone: Tone::Review });
    assert_eq!(compile(&input).unwrap().losses, ["pitch:Block:span_st:LexicalTone"]);
    input.languages.get_mut("zh").unwrap().tone = Tone::NonTonal;
    let empty = StyleReport {
        version: features::VERSION, tone: Tone::NonTonal, features: BTreeMap::new(),
        unavailable: BTreeMap::new(), pitch_missing: None,
    };
    input.report = Some(&empty);
    assert_eq!(compile(&input).unwrap().losses, ["pitch:Block:span_st:Insufficient"]);
    let unavailable = StyleReport {
        unavailable: BTreeMap::from([("span_st".into(), features::Missing::Silence)]),
        version: features::VERSION, tone: Tone::NonTonal, features: BTreeMap::new(), pitch_missing: None,
    };
    input.report = Some(&unavailable);
    assert_eq!(compile(&input).unwrap().losses, ["pitch:Block:span_st:Silence"]);
    let excluded = StyleReport {
        version: features::VERSION, tone: Tone::NonTonal, features: BTreeMap::new(),
        unavailable: BTreeMap::new(), pitch_missing: Some(features::Missing::Excluded),
    };
    input.report = Some(&excluded);
    let plan = compile(&input).unwrap();
    assert_eq!(plan.losses, ["pitch:Block:span_st:Excluded"]);
    assert!(plan.commands.is_empty() && plan.targets.is_empty());
}

#[test]
fn actual_render_and_diagnostic_keys_are_independent() {
    let fixture = Fixture::new();
    let mut input = fixture.input();
    assert_eq!(keys(&compile(&input).unwrap(), "render", None).unwrap().render_key, "render");
    input.controls.push(pace(Scope::Block, "fast"));
    input.targets = BTreeMap::from([("pace".into(), 1.1), ("contrast".into(), 2.0)]);
    let plan = compile(&input).unwrap();
    let mut actual = Applied {
        artifacts: BTreeMap::from([("model", "v1"), ("runtime", "v2")]),
        audio: BTreeMap::new(), seed: Some(u64::MAX), fit_multiplier: Some(1.05),
    };
    let first = keys(&plan, "render", Some(&actual)).unwrap();
    input.targets = BTreeMap::from([("contrast".into(), 2.0), ("pace".into(), 1.1)]);
    actual.artifacts = BTreeMap::from([("runtime", "v2"), ("model", "v1")]);
    assert_eq!(compile(&input).unwrap(), plan);
    input.id = "another";
    assert_eq!(keys(&compile(&input).unwrap(), "render", Some(&actual)).unwrap(), first);
    input.targets.insert("pace".into(), 1.2);
    let goal = keys(&compile(&input).unwrap(), "render", Some(&actual)).unwrap();
    assert_ne!(goal.target_key, first.target_key);
    assert_eq!(goal.render_key, first.render_key);
    actual.seed = Some(u64::MAX - 1);
    assert_ne!(keys(&plan, "render", Some(&actual)).unwrap().render_key, first.render_key);
    actual.seed = Some(u64::MAX);
    actual.artifacts.insert("model", "v2");
    assert_ne!(keys(&plan, "render", Some(&actual)).unwrap().render_key, first.render_key);
    actual.artifacts.insert("model", "v1");
    actual.fit_multiplier = Some(1.06);
    assert_ne!(keys(&plan, "render", Some(&actual)).unwrap().render_key, first.render_key);
    input.proposed_key = "legacy";
    assert_eq!(compile(&input), Err(Stale));
}
