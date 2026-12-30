use super::*;
use super::super::features::{analyze, Boundary, PaceRule, Unit, RATE};
use super::super::types::{
    digest, Language, LanguageSource, LineLexicalUnit, LineReviewReceipt, ReadingProfile,
    TextRevision, Version,
};

const RU: &str = "Всё ушло.";
const ZH: &str = "我明天回来。";

fn take<'a>(number: u32, language: &'a str, text: &'a str, tone: Tone) -> Take<'a> {
    let audio = AudioSlice {
        hash: digest(&number.to_string()),
        format: "wav".into(),
        from: 100,
        to: 6500,
        sample_rate: RATE,
    };
    let revision = TextRevision { id: "line".into(), rev: 1, digest: digest(text) };
    let lang = Language {
        selected: language.into(),
        effective: language.into(),
        source: LanguageSource::Block,
        engine_code: None,
        pronunciation: None,
    };
    let pcm: Vec<_> = (0..6400).map(|i| {
        let t = i as f32 / RATE as f32;
        let phase = std::f32::consts::TAU * t * (200.0 + number as f32 * 40.0 * t);
        (0.25 + t * number as f32 * 0.2) * phase.sin()
    }).collect();
    let analysis = analyze(&pcm, RATE).unwrap();
    let style = analysis.style(&Take::observation_id(&audio), tone, true);
    let rhythm = analysis.reviewed_rhythm(
        &[[0, 3200], [3200, 6400]],
        PaceRule { unit: Unit::Word, language, version: "1" },
        &[Boundary::Word],
        &[],
    );
    let pauses = analysis.rhythm_preview(&[]);
    Take {
        saved: FrozenTake {
            block: "private/block".into(),
            take: number,
            audio: audio.clone(),
            recipe_hash: digest(&format!("recipe-{number}")),
            voice_fingerprint: digest("speaker"),
            speech_lang: language.into(),
            profile: "pilot".into(),
            character_id: "role".into(),
            scene_id: Some("scene".into()),
            mood_id: Some("calm".into()),
            style_rev: Some("style@1".into()),
        },
        text,
        reading: Reading {
            original: revision.clone(),
            selected: revision,
            approved: true,
            requires_translation: false,
            prepared_digest: digest(text),
        },
        languages: LanguagePlan {
            source_lang: lang.clone(),
            text_lang: lang.clone(),
            speech_lang: lang,
            voice_ref_lang: None,
            sample_lang: None,
            direction_lang: None,
            profile: ReadingProfile {
                id: "pilot".into(),
                version: "1".into(),
                rules: vec![],
                segmenter: "test".into(),
                alignment_unit: "word".into(),
                metric_unit: if language == "zh" { "normalized_scalar" } else { "word" }.into(),
                pronunciation: vec![],
            },
            segments: vec![],
        },
        engine: "test",
        build: "1",
        model_hash: "model",
        parameters_hash: "settings",
        seed: 123,
        context_hash: "neighbors",
        reference: Some(AudioSlice { hash: digest("reference"), ..audio.clone() }),
        cohort: "test",
        budget: 2,
        measured: Observations {
            parts: vec![Part {
                source: [0, text.chars().count() as u32],
                timing: AudioSegment {
                    from: audio.from, to: audio.to, sample_lang: language.into(), confirmed: true,
                },
                heard: Ok(text),
            }],
            audio,
            qc: Qc::Passed,
            listener: Some(vec![]),
            analysis: Ok(analysis),
            style,
            rhythm,
            pauses,
            focus: None,
            voice: None,
        },
    }
}

fn ru<'a>() -> (Take<'a>, Take<'a>) {
    (take(1, "ru", RU, Tone::NonTonal), take(2, "ru", RU, Tone::NonTonal))
}

fn pair<'a>(control: &'a Take<'a>, attempt: &'a Take<'a>) -> Comparison<'a> {
    Comparison { control, attempt, focus: None, neutral: None, calibration: None, cancelled: false }
}

#[test]
fn measured_pair_swaps_without_a_winner_or_private_payload() {
    let (mut a, mut b) = ru();
    let x = [12345.0, 0.0];
    let y = [3.0, 4.0];
    for (take, values) in [(&mut a, &x), (&mut b, &y)] {
        take.measured.voice = Some(VoiceVector {
            permitted: true, independent: true, extractor: "extractor", values,
        });
    }
    let forward = compare(&calibrated(&a, &b));
    let reverse = compare(&calibrated(&b, &a));
    assert_eq!(forward.outcome, Outcome::Comparable);
    assert_eq!(forward.outcome, reverse.outcome);
    assert!(!forward.authorizes_adoption && !reverse.authorizes_adoption);
    let m = forward.measurements.as_ref().unwrap();
    let r = reverse.measurements.as_ref().unwrap();
    assert_eq!(m.cosine, Ok(0.6));
    assert_eq!(m.cosine, r.cosine);
    assert_eq!(m.active_per_s.as_ref().unwrap().control, 5.0);
    assert_eq!(m.inner_fraction.as_ref().unwrap().attempt, 0.0);
    let span = m.span_st.as_ref().unwrap();
    assert!(span.attempt > span.control);
    assert_eq!(r.span_st, Ok(Pair { control: span.attempt, attempt: span.control }));
    assert_eq!(r.contrast_db.as_ref().unwrap().attempt, m.contrast_db.as_ref().unwrap().control);
    let json = serde_json::to_string(&forward).unwrap();
    for secret in [RU, "private/", &a.saved.audio.hash, "wav", "12345.0", "extractor", "winner", "frames"] {
        assert!(!json.contains(secret));
    }
}

#[test]
fn cancelled_or_incompatible_never_scores_either_side() {
    let (a, mut b) = ru();
    b.saved.character_id = "other".into();
    b.saved.mood_id = None;
    b.reading.prepared_digest = digest("changed");
    b.build = "2";
    b.parameters_hash = "changed";
    b.seed += 1;
    b.context_hash = "changed";
    b.saved.voice_fingerprint = digest("changed");
    b.reference.as_mut().unwrap().from += 1;
    b.cohort = "other";
    b.budget += 1;
    b.measured.audio.from += 1;
    b.measured.parts[0].source[1] -= 1;
    let report = compare(&pair(&a, &b));
    assert_eq!(report.outcome, Outcome::Excluded);
    assert_eq!(report.mismatches, [
        Mismatch::Role, Mismatch::Reading, Mismatch::State, Mismatch::Engine,
        Mismatch::Parameters, Mismatch::Seed, Mismatch::Context, Mismatch::Voice,
        Mismatch::Reference, Mismatch::Cohort, Mismatch::Budget, Mismatch::Segments,
        Mismatch::AttemptSlice,
    ]);
    assert!(report.checks.is_none() && report.measurements.is_none());
    let cancelled = compare(&Comparison { cancelled: true, ..pair(&a, &b) });
    assert_eq!(cancelled.mismatches, [Mismatch::Cancelled]);
    assert!(cancelled.checks.is_none() && cancelled.measurements.is_none());
    assert!(!cancelled.authorizes_adoption);
    assert_eq!(compare(&pair(&a, &a)).mismatches, [Mismatch::SameTake]);
}

#[test]
fn segment_boundaries_and_native_cut_must_be_attested() {
    let (mut a, mut b) = ru();
    a.measured.parts[0].timing.confirmed = false;
    assert_eq!(compare(&pair(&a, &b)).mismatches, [Mismatch::Segments]);
    a.measured.parts[0].timing.confirmed = true;
    b.saved.audio.to += 100;
    b.measured.audio.to += 100;
    assert_eq!(compare(&pair(&a, &b)).mismatches, [Mismatch::AttemptSlice]);
    b.measured.analysis = Err(Missing::Cancelled);
    assert_eq!(compare(&pair(&a, &b)).mismatches, [Mismatch::Cancelled]);
}

#[test]
fn wer_keeps_yo_but_not_stress_and_separates_control_from_attempt() {
    let (mut a, mut b) = ru();
    a.measured.parts[0].heard = Ok("ВСЁ ушл+о\u{301}");
    b.measured.parts[0].heard = Ok("Все ушло");
    let report = compare(&pair(&a, &b));
    assert_eq!(report.outcome, Outcome::Listen);
    let checks = report.checks.unwrap();
    assert_eq!(checks.control.segments, [Lexical::Wer(0.0)]);
    assert_eq!(checks.attempt.segments, [Lexical::Wer(0.5)]);
    b.measured.parts[0].heard = Err(Missing::Unverified);
    let checks = compare(&pair(&b, &a)).checks.unwrap();
    assert_eq!(checks.control.segments, [Lexical::Unavailable(Missing::Unverified)]);
    assert_eq!(checks.attempt.segments, [Lexical::Wer(0.0)]);
}

#[test]
fn cer_counts_scalars_and_zero_does_not_override_a_listener() {
    let text = "𠀀买，卖。";
    let a = take(1, "zh", text, Tone::Review);
    let mut b = take(2, "zh", text, Tone::Review);
    b.measured.parts[0].heard = Ok("𠀀 卖卖");
    let report = compare(&pair(&a, &b));
    assert_eq!(report.outcome, Outcome::Listen);
    assert_eq!(report.checks.unwrap().attempt.segments, [Lexical::Cer(1.0 / 3.0)]);
    assert_eq!(report.measurements.unwrap().span_st.unwrap_err().control, Some(Missing::LexicalTone));
    b.measured.parts[0].heard = Ok(text);
    b.measured.listener = Some(vec![ListenerIssue::LexicalTone]);
    let report = compare(&pair(&a, &b));
    assert_eq!(report.outcome, Outcome::Excluded);
    let checks = report.checks.unwrap();
    assert_eq!(checks.attempt.segments, [Lexical::Cer(0.0)]);
    assert_eq!(checks.attempt.listener, Some(vec![ListenerIssue::LexicalTone]));
    assert_eq!(checks.control.listener, Some(vec![]));
}

#[test]
fn supported_non_tonal_readings_use_the_declared_word_metric_and_real_pitch() {
    let mut a = take(1, "en", "Clear skies.", Tone::NonTonal);
    let mut b = take(2, "en", "Clear skies.", Tone::NonTonal);
    b.measured.parts[0].heard = Ok("Clear eyes");
    let report = compare(&pair(&a, &b));
    assert!(report.measurements.unwrap().span_st.is_ok());
    let checks = report.checks.unwrap();
    assert_eq!(checks.control.segments, [Lexical::Wer(0.0)]);
    assert_eq!(checks.attempt.segments, [Lexical::Wer(0.5)]);
    a.languages.profile.metric_unit = "not-a-word".into();
    assert_eq!(Checks::for_take(&a).segments, [Lexical::UnknownLanguage]);
}

#[test]
fn no_metric_is_inferred_for_unknown_language() {
    let a = take(1, "und", "A line", Tone::NonTonal);
    let b = take(2, "und", "A line", Tone::NonTonal);
    let report = compare(&pair(&a, &b));
    assert_eq!(report.outcome, Outcome::Listen);
    assert_eq!(report.checks.unwrap().control.segments, [Lexical::UnknownLanguage]);
    assert!(report.measurements.unwrap().span_st.is_err());
}

#[test]
fn qc_and_listener_states_do_not_fill_in_for_each_other() {
    let (a, mut b) = ru();
    for (qc, expected) in [
        (Qc::Pending, Outcome::Listen), (Qc::Unavailable, Outcome::Listen),
        (Qc::Failed, Outcome::Excluded), (Qc::Passed, Outcome::Comparable),
    ] {
        b.measured.qc = qc;
        let report = compare(&pair(&a, &b));
        assert_eq!(report.outcome, expected);
        assert_eq!(report.checks.unwrap().attempt.qc, qc);
        assert!(!report.authorizes_adoption);
    }
    b.measured.listener = None;
    assert_eq!(compare(&pair(&a, &b)).outcome, Outcome::Listen);
}

#[test]
fn coverage_is_inclusive_per_side_and_not_feature_confidence() {
    let (mut a, mut b) = ru();
    a.measured.analysis.as_mut().unwrap().melody.as_mut().unwrap().coverage = 0.70;
    a.measured.style.as_mut().unwrap().features.get_mut("span_st").unwrap().confidence = 0.61;
    assert_eq!(compare(&pair(&a, &b)).outcome, Outcome::Comparable);
    b.measured.analysis.as_mut().unwrap().melody.as_mut().unwrap().coverage = 0.69999;
    let report = compare(&pair(&a, &b));
    assert_eq!(report.outcome, Outcome::Listen);
    let m = report.measurements.unwrap();
    assert_eq!(m.span_st, Err(Pair { control: None, attempt: Some(Missing::Insufficient) }));
    assert!(m.final_st_per_s.is_err());
    assert!(m.contrast_db.is_ok());
    let reversed = compare(&pair(&b, &a)).measurements.unwrap();
    assert_eq!(reversed.span_st, Err(Pair { control: Some(Missing::Insufficient), attempt: None }));
}

#[test]
fn tonal_pitch_only_compares_residuals_against_confirmed_same_reading() {
    let a = take(1, "zh", ZH, Tone::MatchedNeutral);
    let b = take(2, "zh", ZH, Tone::MatchedNeutral);
    let neutral = take(3, "zh", ZH, Tone::Review);
    let mut request = pair(&a, &b);
    assert!(compare(&request).measurements.unwrap().span_st.is_err());
    request.neutral = Some(Neutral {
        reading: &neutral.reading, confirmed: false,
        analysis: neutral.measured.analysis.as_ref().unwrap(),
    });
    assert!(compare(&request).measurements.unwrap().span_st.is_err());
    request.neutral.as_mut().unwrap().confirmed = true;
    let residuals = compare(&request).measurements.unwrap().span_st.unwrap();
    assert!(residuals.control < residuals.attempt && residuals.attempt < 0.0);
    let other = take(4, "zh", "别的。", Tone::Review);
    request.neutral.as_mut().unwrap().reading = &other.reading;
    assert!(compare(&request).measurements.unwrap().span_st.is_err());
    let raw = take(5, "zh", ZH, Tone::NonTonal);
    let raw2 = take(6, "zh", ZH, Tone::NonTonal);
    assert!(compare(&pair(&raw, &raw2)).measurements.unwrap().span_st.is_err());
}

#[test]
fn style_needs_measured_points_for_this_slice_and_honors_missing_reasons() {
    let (mut a, mut b) = ru();
    let x = a.measured.style.as_mut().unwrap();
    x.features.get_mut("contrast_db").unwrap().origin = Origin::Proposed;
    x.features.get_mut("span_st").unwrap().high = f64::INFINITY;
    x.unavailable.insert("final_st_per_s".into(), Missing::Boundary);
    let y = b.measured.style.as_mut().unwrap();
    y.features.get_mut("contrast_db").unwrap().observations = vec!["other".into()];
    y.features.get_mut("span_st").unwrap().confidence = f64::NAN;
    let m = compare(&pair(&a, &b)).measurements.unwrap();
    assert_eq!(m.contrast_db, Err(Pair {
        control: Some(Missing::Unverified), attempt: Some(Missing::Unverified),
    }));
    assert_eq!(m.span_st, Err(Pair {
        control: Some(Missing::InvalidInput), attempt: Some(Missing::InvalidInput),
    }));
    assert_eq!(m.final_st_per_s.unwrap_err().control, Some(Missing::Boundary));
    b.measured.style.as_mut().unwrap().version = "wrong";
    a.measured.style.as_mut().unwrap().pitch_missing = Some(Missing::Aperiodic);
    let m = compare(&pair(&a, &b)).measurements.unwrap();
    assert_eq!(m.span_st, Err(Pair {
        control: Some(Missing::Aperiodic), attempt: Some(Missing::Incompatible),
    }));
}

#[test]
fn preview_is_not_pace_and_incompatible_rules_are_not_paired() {
    let (a, mut b) = ru();
    b.measured.rhythm.as_mut().unwrap().pace.full_per_s = 2.0;
    let m = compare(&pair(&a, &b)).measurements.unwrap();
    assert_eq!(m.active_per_s.unwrap().attempt, 5.0);
    b.measured.rhythm.as_mut().unwrap().pace.rule.unit = Unit::Syllable;
    let m = compare(&pair(&a, &b)).measurements.unwrap();
    assert!(m.active_per_s.is_err());
    assert!(m.inner_fraction.is_ok());
    b.measured.rhythm = Err(Missing::Unverified);
    b.measured.pauses.as_mut().unwrap().inner_fraction = f64::NAN;
    let m = compare(&pair(&a, &b)).measurements.unwrap();
    assert_eq!(m.active_per_s.unwrap_err().attempt, Some(Missing::Unverified));
    assert_eq!(m.inner_fraction.unwrap_err().attempt, Some(Missing::InvalidInput));
}

fn review(take: &Take<'_>) -> (LineReviewContext, LineReviewEvidence) {
    let context = LineReviewContext {
        project_id: "project".into(),
        block_id: take.saved.block.clone(),
        sample_id: "sample".into(),
        sample_rev: 1,
        audio: take.saved.audio.clone(),
        transcript_rev: 1,
        transcript_digest: digest(take.text),
        original: take.reading.original.clone(),
        selected: take.reading.selected.clone(),
        prepared_digest: take.reading.prepared_digest.clone(),
        language_plan_digest: line_language_plan_digest(&take.languages).unwrap(),
        language_plan_rev: 1,
    };
    let receipt = LineReviewReceipt {
        schema: Version,
        context: context.clone(),
        units: [[100, 500], [500, 2000], [500, 2000], [2000, 4000], [4000, 6400]]
            .into_iter().enumerate().map(|(i, frames)| {
                let range = [i as u32, i as u32 + 1];
                LineLexicalUnit { source: range, transcript: range, frames, speech_lang: "zh".into() }
            }).collect(),
        pronunciation_confirmed: true,
        anchors: vec![],
    };
    (context, LineReviewEvidence::from_recognized_review(receipt, vec![6, 7, 7, 8, 9]).unwrap())
}

#[test]
fn focus_needs_complete_timed_words_and_separate_prominence() {
    let mut a = take(1, "zh", ZH, Tone::Review);
    let mut b = take(2, "zh", ZH, Tone::Review);
    let (ctx_a, review_a) = review(&a);
    let (ctx_b, review_b) = review(&b);
    let target = Focus { from: 1, to: 3, expected: "明天".into() };
    a.measured.focus = Some(FocusMeasurement {
        target: &target, review: &review_a, context: &ctx_a, prominence_db: Ok(1.0),
    });
    b.measured.focus = Some(FocusMeasurement {
        target: &target, review: &review_b, context: &ctx_b, prominence_db: Err(Missing::Insufficient),
    });
    fn measure(a: &Take<'_>, b: &Take<'_>, focus: &Focus) -> Metric {
        compare(&Comparison { focus: Some(focus), ..pair(a, b) })
            .measurements.unwrap().focus_db.unwrap()
    }
    assert_eq!(measure(&a, &b, &target).unwrap_err().attempt, Some(Missing::Insufficient));
    b.measured.focus.as_mut().unwrap().prominence_db = Ok(2.0);
    assert_eq!(measure(&a, &b, &target), Ok(Pair { control: 1.0, attempt: 2.0 }));
    let partial = Focus { from: 2, to: 3, expected: "天".into() };
    a.measured.focus.as_mut().unwrap().target = &partial;
    b.measured.focus.as_mut().unwrap().target = &partial;
    assert_eq!(measure(&a, &b, &partial).unwrap_err().control, Some(Missing::Boundary));
    let stale = Focus { expected: "明".into(), ..partial };
    assert_eq!(measure(&a, &b, &stale).unwrap_err().attempt, Some(Missing::Boundary));
}

fn calibrated<'a>(a: &'a Take<'a>, b: &'a Take<'a>) -> Comparison<'a> {
    Comparison {
        calibration: Some(VoiceCalibration {
            voice_fingerprint: &a.saved.voice_fingerprint,
            speech_lang: "ru",
            profile: "pilot",
            extractor: "extractor",
            dimensions: 2,
        }),
        ..pair(a, b)
    }
}

#[test]
fn cosine_requires_permission_independence_calibration_and_two_valid_vectors() {
    let (mut a, mut b) = ru();
    for take in [&mut a, &mut b] {
        take.measured.voice = Some(VoiceVector {
            permitted: true, independent: true, extractor: "extractor", values: &[1.0, 2.0],
        });
    }
    assert_eq!(compare(&pair(&a, &b)).measurements.unwrap().cosine, Err(Missing::Unverified));
    for (values, expected) in [
        (&[0.0, 0.0][..], Missing::InvalidInput),
        (&[1.0][..], Missing::Incompatible),
        (&[1.0, f32::NAN][..], Missing::InvalidInput),
    ] {
        b.measured.voice.as_mut().unwrap().values = values;
        let report = compare(&calibrated(&a, &b));
        assert_eq!(report.outcome, Outcome::Listen);
        assert_eq!(report.measurements.unwrap().cosine, Err(expected));
    }
    b.measured.voice.as_mut().unwrap().values = &[3.0, 4.0];
    b.measured.voice.as_mut().unwrap().independent = false;
    assert_eq!(compare(&calibrated(&a, &b)).measurements.unwrap().cosine, Err(Missing::Excluded));
    b.measured.voice.as_mut().unwrap().independent = true;
    a.measured.voice.as_mut().unwrap().permitted = false;
    assert_eq!(compare(&calibrated(&a, &b)).measurements.unwrap().cosine, Err(Missing::Excluded));
}
