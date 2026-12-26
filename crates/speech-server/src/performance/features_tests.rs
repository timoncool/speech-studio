use super::*;
use std::cell::Cell;

fn tone(hz: f64, amplitude: f64, samples: usize) -> Vec<f32> {
    (0..samples).map(|i| {
        let phase = std::f64::consts::TAU * hz * i as f64 / RATE as f64;
        (amplitude * phase.sin()) as f32
    }).collect()
}

fn close(actual: f64, expected: f64, tolerance: f64) {
    assert!((actual - expected).abs() < tolerance, "{actual} vs {expected}");
}

#[test]
fn yin_includes_both_limits_and_rejects_the_first_out_of_band_period() {
    for hz in [65.0, 100.0, 200.0, 400.0, 500.0] {
        let a = analyze(&tone(hz, 0.5, 16_000), RATE).unwrap();
        let m = a.melody.unwrap();
        let pitches: Vec<_> = a.frames.iter().filter_map(|f| f.pitch.ok()).collect();
        assert_eq!(pitches.len(), 95, "{hz} Hz");
        close(1200.0 * (m.median_hz / hz).log2(), 0.0, 2.0);
        for p in &pitches {
            close(1200.0 * (p.hz / hz).log2(), 0.0, 4.0);
            close(p.relative_st.unwrap(), 0.0, 0.04);
        }
        close(m.coverage, 0.95, 1e-9);
        close(m.confidence, pitches.iter().map(|p| p.confidence).sum::<f64>() / 100.0, 1e-9);
        assert!((0.94..=0.95).contains(&m.confidence));
    }
    let high = analyze(&tone(750.0, 0.5, 16_000), RATE).unwrap();
    assert!(high.frames.iter().all(|f| f.pitch.is_err()));
    assert_eq!(high.melody.unwrap_err(), Missing::Aperiodic);
}

#[test]
fn yin_requires_all_samples_and_a_continuously_active_window() {
    let mut x = tone(200.0, 0.4, 888);
    for n in [887, 888] {
        let a = analyze(&x[..n], RATE).unwrap();
        assert_eq!(a.frames.iter().filter(|f| f.pitch.is_ok()).count(), n - 887);
        assert_eq!(a.melody.unwrap_err(), Missing::Insufficient);
        assert_eq!(a.active_samples, n);
    }
    x[320..480].fill(0.0);
    let a = analyze(&x, RATE).unwrap();
    assert!(a.frames.iter().all(|f| f.pitch.is_err()));
    assert_eq!(a.frames[2].relative_db, Err(Missing::Silence));
    let short = analyze(&x[..320], RATE).unwrap();
    assert_eq!(short.contrast_db, Err(Missing::Insufficient));
    assert_eq!(short.frames[0].relative_db, Err(Missing::Insufficient));
}

#[test]
fn silence_dc_and_noise_are_not_zero_hz() {
    let silent = analyze(&[0.0; 3200], RATE).unwrap();
    assert_eq!(silent.contrast_db, Err(Missing::Silence));
    assert_eq!(silent.melody.unwrap_err(), Missing::Silence);
    assert_eq!(silent.rhythm_preview(&[]).unwrap_err(), Missing::Silence);
    let dc = analyze(&[0.4; 3200], RATE).unwrap();
    assert_eq!(dc.melody.unwrap_err(), Missing::Aperiodic);
    assert_eq!(dc.contrast_db, Ok(0.0));
    let mut state = 41u32;
    let noise: Vec<_> = (0..4800).map(|_| {
        state = state.wrapping_mul(1664525).wrapping_add(1013904223);
        state as f32 / u32::MAX as f32 - 0.5
    }).collect();
    let a = analyze(&noise, RATE).unwrap();
    assert!(a.frames.iter().all(|f| f.pitch.is_err() && f.relative_db.is_ok()));
    let report = a.style("n", Tone::NonTonal, true).unwrap();
    assert!(report.features["contrast_db"].low > 0.0);
    assert_eq!(report.unavailable["span_st"], Missing::Aperiodic);
}

#[test]
fn admission_before_downsampling_and_exact_native_limits() {
    for x in [&[][..], &[f32::NAN], &[f32::INFINITY], &[f32::NEG_INFINITY]] {
        assert_eq!(analyze(x, RATE).unwrap_err(), Missing::InvalidInput);
    }
    for sr in [0, 7999, 96001, u32::MAX] {
        assert_eq!(analyze(&[0.3], sr).unwrap_err(), Missing::InvalidInput);
    }
    let mut hot = vec![0.2; 9600];
    hot[22] = -0.999;
    assert_eq!(admit_native_pcm(&hot), Err(Missing::Clipped));
    assert_eq!(analyze(&hot, 96_000).unwrap_err(), Missing::Clipped);
    assert_eq!(analyze_rhythm(&[1.0], RATE).unwrap_err(), Missing::Clipped);
    for rate in [8000, 16_000, 44_100, 96_000] {
        let x = vec![0.0; rate as usize * 120 + 1];
        assert_eq!(analyze(&x, rate).unwrap_err(), Missing::TooLong);
        if rate == RATE {
            assert_eq!(analyze_rhythm(&x[..x.len() - 1], rate).unwrap().samples, 120 * RATE as usize);
        }
    }
}

#[test]
fn cancellation_before_validation_during_mask_and_between_pitch_windows() {
    assert_eq!(analyze_until(&[], 0, || true).unwrap_err(), Missing::Cancelled);
    let x = tone(100.0, 0.4, 16_000);
    let calls = Cell::new(0);
    let cancel = |at| {
        calls.set(calls.get() + 1);
        calls.get() == at
    };
    assert_eq!(analyze_rhythm_until(&x, RATE, || cancel(9)).unwrap_err(), Missing::Cancelled);
    calls.set(0);
    assert_eq!(analyze_until(&x, RATE, || cancel(110)).unwrap_err(), Missing::Cancelled);
    calls.set(0);
    assert_eq!(analyze_until(&x, 8000, || cancel(2)).unwrap_err(), Missing::Cancelled);
}

fn stepped(high: f64) -> Analysis {
    let mut x = tone(100.0, 0.5, 4800);
    x.extend(tone(high, 0.25, 4800));
    analyze(&x, RATE).unwrap()
}

#[test]
fn independent_octave_and_energy_change_and_relative_only_wire_summary() {
    let a = stepped(200.0);
    close(a.melody.unwrap().span_st, 12.0, 0.01);
    close(a.contrast_db.unwrap(), 6.02, 0.01);
    close(a.frames[2].relative_db.unwrap(), 3.01, 0.01);
    close(a.frames[50].relative_db.unwrap(), -3.01, 0.01);
    assert_eq!(a.style(" ", Tone::NonTonal, true).unwrap_err(), Missing::InvalidInput);
    let report = a.style("obs-1", Tone::NonTonal, true).unwrap();
    let value = serde_json::to_value(&report).unwrap();
    assert_eq!(value.as_object().unwrap().len(), 5);
    assert_eq!(value["version"], "acting-yin-16k-v1");
    assert_eq!(value["tone"], "non_tonal");
    assert!(value["unavailable"].as_object().unwrap().is_empty());
    assert!(value["pitch_missing"].is_null());
    assert_eq!(report.features.len(), 3);
    for key in ["contrast_db", "span_st", "final_st_per_s"] {
        let feature = &report.features[key];
        assert_eq!(feature.observations, ["obs-1"]);
        assert_eq!(feature.origin, Origin::Measured);
        assert_eq!(feature.low, feature.high);
        assert!((0.0..=1.0).contains(&feature.confidence));
        assert_eq!(value["features"][key].as_object().unwrap().len(), 5);
    }
    assert_eq!(report.features["span_st"].confidence, a.melody.unwrap().confidence);
    close(report.features["final_st_per_s"].low, 0.0, 0.01);
}

#[test]
fn final_slope_uses_only_last_unbroken_run() {
    let mut x = tone(100.0, 0.4, 6400);
    x.extend([0.0; 1600]);
    x.extend(tone(200.0, 0.4, 9 * HOP));
    let m = analyze(&x, RATE).unwrap().melody.unwrap();
    assert_eq!(m.final_st_per_s, Err(Missing::Insufficient));
    x.extend(tone(200.0, 0.4, HOP));
    x.extend([0.0; 800]);
    let slope = analyze(&x, RATE).unwrap().melody.unwrap().final_st_per_s.unwrap();
    close(slope, 0.0, 0.01);
}

#[test]
fn sparse_pitch_and_explicit_exclusion_preserve_rhythm_and_energy() {
    let mut x = tone(100.0, 0.4, 3200);
    x.extend([0.2; 9600]);
    let a = analyze(&x, RATE).unwrap();
    assert!(a.melody.unwrap().coverage < 0.5);
    assert_eq!(a.style("a", Tone::NonTonal, true).unwrap().pitch_missing, Some(Missing::Insufficient));
    let rhythm = analyze_rhythm(&x, RATE).unwrap();
    assert_eq!(a.active_samples, rhythm.active_samples);
    assert_eq!(a.contrast_db, rhythm.contrast_db);
    assert!(rhythm.frames.iter().all(|f| matches!(f.pitch, Err(Missing::Excluded))));
    for report in [a.style("a", Tone::NonTonal, false), rhythm.style("a", Tone::NonTonal, true)] {
        let report = report.unwrap();
        assert_eq!(report.pitch_missing, Some(Missing::Excluded));
        assert_eq!(report.features.len(), 1);
        assert_eq!(report.unavailable["final_st_per_s"], Missing::Excluded);
    }
}

#[test]
fn resampled_cut_uses_one_floor_at_shared_boundaries_and_actual_last_sample() {
    let a = analyze_rhythm(&vec![0.1; 44_101], 44_100).unwrap();
    assert!(a.samples.abs_diff(16_000) <= 1);
    let cut = [1234, 45_335];
    let boundary = 1234 + 220;
    assert_eq!(a.native_interval(cut, [1234, boundary]), Ok([0, 79]));
    assert_eq!(a.native_interval(cut, [boundary, cut[1]]), Ok([79, a.samples]));
    for interval in [[1233, 1500], [1400, 1400], [1234, 1235], [1300, 45_336]] {
        assert_eq!(a.native_interval(cut, interval), Err(Missing::Boundary));
    }
    assert_eq!(a.native_interval([1234, 45_339], [1300, 1500]), Err(Missing::Boundary));
}

#[test]
fn mask_agrees_with_real_qc_for_inner_gaps_edges_and_partial_final_hop() {
    let mut x = vec![0.0; 2 * HOP];
    x.extend(tone(200.0, 0.5, 5 * HOP));
    x.extend([0.0; 3 * HOP]);
    x.extend(tone(100.0, 0.5, 6 * HOP));
    x.extend([0.001; 8 * HOP]);
    x.extend(tone(100.0, 0.5, 4 * HOP));
    for suffix in [vec![0.0; 250], vec![0.4; 31]] {
        let pcm = [x.as_slice(), &suffix].concat();
        let qc = flags::measure(&pcm, RATE, false, false);
        let a = analyze(&pcm, RATE).unwrap();
        let rhythm = analyze_rhythm(&pcm, RATE).unwrap();
        let cut = [7101, 7101 + pcm.len()];
        let local = |t: f64| (t * RATE as f64).round() as usize;
        let speech = [local(qc.speech_start_s), local(qc.speech_end_s)];
        assert_eq!(speech, [320, if suffix[0] == 0.0 { 4480 } else { pcm.len() }]);
        assert!(qc.speech_end_s <= qc.raw_s);
        assert_eq!(a.native_interval(cut, speech.map(|s| s + cut[0])).unwrap(), speech);
        let expected: Vec<_> = qc.quiet.iter().map(|&(s, t)| [local(s), local(t)]).collect();
        assert_eq!(expected, [[1120, 1600], [2560, 3840]]);
        for result in [&a, &rhythm] {
            let frames = &result.frames;
            assert_eq!(frames.iter().find(|f| f.active).unwrap().samples[0], speech[0]);
            assert_eq!(frames.iter().rfind(|f| f.active).unwrap().samples[1], speech[1]);
            assert_eq!(frames.last().unwrap().samples[1], pcm.len());
            assert_eq!(result.active_samples, speech[1] - speech[0] - 11 * HOP);
            let gaps = result.gaps(&[], &[]).unwrap();
            let inner: Vec<_> = gaps.iter().filter(|g| g.kind == GapKind::Unconfirmed).map(|g| g.samples).collect();
            assert_eq!(inner, expected);
            assert_eq!(gaps.iter().filter(|g| g.kind == GapKind::Edge).count(), if suffix[0] == 0.0 { 2 } else { 1 });
        }
    }
}

const WORDS: PaceRule<'static> = PaceRule { unit: Unit::Word, language: "ru", version: "words-v1" };

fn sequence(sound: usize, pauses: &[usize]) -> (Analysis, Vec<Interval>) {
    let mut pcm = vec![0.0; HOP];
    let mut units = Vec::new();
    for pause in std::iter::once(0).chain(pauses.iter().copied()) {
        pcm.resize(pcm.len() + pause * HOP, 0.0);
        let a = pcm.len();
        pcm.resize(a + sound * HOP, 0.3);
        units.push([a, pcm.len()]);
    }
    pcm.extend([0.0; HOP]);
    (analyze_rhythm(&pcm, RATE).unwrap(), units)
}

#[test]
fn insertion_provenance_is_explicit_and_preview_has_no_word_anchors() {
    let (a, words) = sequence(10, &[5, 5]);
    let inserted = [[words[0][1], words[1][0]]];
    let gaps = a.gaps(&words, &inserted).unwrap();
    let kinds: Vec<_> = gaps.iter().map(|g| g.kind).collect();
    assert_eq!(kinds, [GapKind::Edge, GapKind::Inserted, GapKind::Between(1), GapKind::Edge]);
    assert_eq!(a.gaps(&words[..2], &[]).unwrap()[2].kind, GapKind::Unconfirmed);
    let preview = a.rhythm_preview(&inserted).unwrap();
    assert_eq!(preview.pauses, 1);
    close(preview.inner_fraction, 5.0 / 35.0, 1e-9);
    assert_eq!(a.rhythm_preview(&[]).unwrap().pauses, 2);
    assert_eq!(a.gaps(&[words[2], words[0]], &[]).unwrap_err(), Missing::Boundary);
    assert_eq!(a.gaps(&[words[0], words[0]], &[]).unwrap_err(), Missing::Boundary);
    assert_eq!(a.gaps(&[], &[inserted[0], inserted[0]]).unwrap_err(), Missing::Boundary);
    assert_eq!(a.gaps(&[], &words).unwrap_err(), Missing::Unverified);
}

#[test]
fn verified_pace_k8_and_qc_prior_are_distinct() {
    let (a, words) = sequence(20, &[24, 25]);
    let pace = a.measured_pace(&words, WORDS).unwrap();
    close(pace.active_per_s, 5.0, 1e-9);
    close(pace.full_per_s, 3.0 / 1.11, 1e-9);
    close(a.k8_wpm(&words).unwrap(), 180.0 / 0.84, 1e-9);
    assert_eq!(a.k8_wpm(&[]), Err(Missing::Insufficient));
    assert_eq!(a.measured_pace(&words[..1], WORDS).unwrap_err(), Missing::Insufficient);
    assert_eq!(a.measured_pace(&[[0, HOP], words[1]], WORDS).unwrap_err(), Missing::Unverified);
    let prior = QcPrior::from(flags::Norm { secs_per_syllable: Some(0.2), lufs: Some(-12.5) });
    assert_eq!(prior, QcPrior { secs_per_syllable: Some(0.2), lufs: Some(-12.5) });
    for bad in [f64::NAN, f64::INFINITY, -0.1, 0.0] {
        let prior = QcPrior::from(flags::Norm { secs_per_syllable: Some(bad), lufs: Some(f64::NEG_INFINITY) });
        assert_eq!(prior, QcPrior { secs_per_syllable: None, lufs: None });
    }
}

#[test]
fn reviewed_pause_ratios_require_full_paired_coverage_and_do_not_clamp() {
    use Boundary::*;
    let classes = [Word, Phrase, Sentence, Phrase];
    let (a, units) = sequence(10, &[1, 5, 20, 7]);
    let (b, base_units) = sequence(20, &[3, 4, 10, 4]);
    let demo = a.reviewed_rhythm(&units, WORDS, &classes, &[]).unwrap();
    let base = b.reviewed_rhythm(&base_units, WORDS, &classes, &[]).unwrap();
    let stats = &demo.classes[&Phrase];
    assert_eq!((stats.boundaries, stats.pauses), (2, 2));
    close(stats.median_active_fraction.unwrap(), 6.0 / 50.0, 1e-9);
    close(demo.relative_to(&base, Phrase).unwrap(), 1.5, 1e-9);
    assert_eq!(demo.relative_to(&base, Word), Err(Missing::Incompatible));
    assert_eq!(demo.relative_to(&base, Sentence), Ok(2.0));
    assert_eq!(base.relative_to(&demo, Sentence), Ok(0.5));
    let inserted = [[units[1][1], units[2][0]]];
    let partial = a.reviewed_rhythm(&units, WORDS, &classes, &inserted).unwrap();
    assert_eq!(partial.classes[&Phrase].pauses, 1);
    assert_eq!(partial.relative_to(&base, Phrase), Err(Missing::Insufficient));
    assert_eq!(base.relative_to(&partial, Phrase), Err(Missing::Insufficient));
    assert_eq!(a.reviewed_rhythm(&units, WORDS, &classes[..2], &[]).unwrap_err(), Missing::Unverified);
    let (continuous, words) = sequence(10, &[0]);
    let no_pause = continuous.reviewed_rhythm(&words, WORDS, &[Word], &[]).unwrap();
    assert_eq!(no_pause.classes[&Word].median_active_fraction, Err(Missing::Insufficient));
    assert_eq!(no_pause.relative_to(&no_pause, Sentence), Err(Missing::Insufficient));
}

#[test]
fn pace_transfer_checks_rule_and_interpolates_geometrically() {
    let (a, words) = sequence(10, &[5]);
    let (b, slow) = sequence(20, &[10]);
    let demo = a.measured_pace(&words, WORDS).unwrap();
    let base = b.measured_pace(&slow, WORDS).unwrap();
    close(pace_target(base, demo, base, 0.5).unwrap(), 5.0 * 2f64.sqrt(), 1e-9);
    assert_eq!(pace_target(base, demo, base, 0.0), Ok(5.0));
    assert_eq!(pace_target(base, demo, base, 1.0), Ok(10.0));
    for rule in [
        PaceRule { version: "words-v2", ..WORDS },
        PaceRule { language: "fr", ..WORDS },
        PaceRule { unit: Unit::Syllable, ..WORDS },
        PaceRule { unit: Unit::Mora, ..WORDS },
    ] {
        let other = b.measured_pace(&slow, rule).unwrap();
        assert_eq!(pace_target(base, demo, other, 0.5), Err(Missing::Incompatible));
        let one = a.reviewed_rhythm(&words, WORDS, &[Boundary::Word], &[]).unwrap();
        let two = b.reviewed_rhythm(&slow, rule, &[Boundary::Word], &[]).unwrap();
        assert_eq!(one.relative_to(&two, Boundary::Word), Err(Missing::Incompatible));
    }
    for value in [-0.1, 1.1, f64::NAN] {
        assert_eq!(pace_target(base, demo, base, value), Err(Missing::InvalidInput));
    }
    for value in [0.0, -1.0, f64::INFINITY] {
        let invalid = Pace { active_per_s: value, ..demo };
        assert_eq!(pace_target(base, invalid, base, 1.0), Err(Missing::InvalidInput));
    }
}

#[test]
fn lexical_tone_is_not_style_and_only_confirmed_line_deltas_survive() {
    let a = stepped(200.0);
    let base = stepped(150.0);
    for tone in [Tone::Review, Tone::MatchedNeutral] {
        let report = a.style("id", tone, true).unwrap();
        assert_eq!(report.features.len(), 1);
        assert_eq!(report.unavailable["span_st"], Missing::LexicalTone);
        assert_eq!(report.pitch_missing, Some(Missing::LexicalTone));
    }
    assert_eq!(a.line_pitch(Tone::Review, Some(&base)).unwrap_err(), Missing::LexicalTone);
    assert_eq!(a.line_pitch(Tone::MatchedNeutral, None).unwrap_err(), Missing::Unverified);
    let delta = a.line_pitch(Tone::MatchedNeutral, Some(&base)).unwrap();
    close(delta.span_st, 12.0 * (200.0f64 / 150.0).log2(), 0.01);
    close(delta.final_st_per_s.unwrap(), 0.0, 0.01);
    close(delta.confidence, a.melody.unwrap().confidence.min(base.melody.unwrap().confidence), 1e-9);
    let demo = a.style("a", Tone::NonTonal, true).unwrap();
    let neutral = base.style("b", Tone::NonTonal, true).unwrap();
    let target = |tone, range| pitch_target(tone, 5.0, range, &demo, &neutral, 1.0);
    close(target(Tone::NonTonal, [3.0, 10.0]).unwrap(), 5.0 / 1.5f64.log2(), 0.01);
    assert_eq!(target(Tone::NonTonal, [3.0, 7.0]), Err(Missing::Incompatible));
    assert_eq!(target(Tone::Review, [3.0, 10.0]), Err(Missing::LexicalTone));
}

#[test]
fn aggregate_preserves_disagreement_and_rejects_mixed_or_duplicate_evidence() {
    let one = stepped(150.0).style("one", Tone::NonTonal, true).unwrap();
    let mut two = stepped(200.0).style("two", Tone::NonTonal, true).unwrap();
    let first = || Observation { language: "ru", phrase_type: "ask", report: &one };
    let second = || Observation { report: &two, ..first() };
    let summary = aggregate(&[first(), second()]).unwrap();
    let span = &summary["span_st"];
    let low = one.features["span_st"].low;
    let high = two.features["span_st"].low;
    close(span.median, (low + high) / 2.0, 1e-9);
    close(span.iqr.high - span.iqr.low, (high - low) / 2.0, 1e-9);
    assert_eq!(span.iqr.confidence, one.features["span_st"].confidence.min(two.features["span_st"].confidence));
    assert_eq!(span.iqr.observations, ["one", "two"]);
    assert_eq!(aggregate(&[first(), first()]).unwrap_err(), Missing::InvalidInput);
    for incompatible in [Observation { language: "zh", ..second() }, Observation { phrase_type: "tell", ..second() }] {
        assert_eq!(aggregate(&[first(), incompatible]).unwrap_err(), Missing::Incompatible);
    }
    two.features.get_mut("span_st").unwrap().confidence = f64::NAN;
    assert_eq!(aggregate(&[Observation { report: &two, ..first() }]).unwrap_err(), Missing::InvalidInput);
}
