use super::{evidence, raw_take::Native, style};
use crate::performance::features::{self, Boundary, Missing, Observation, PaceRule, Tone, Unit, RATE};
use std::cell::Cell;

fn native(pcm: Vec<f32>) -> Native {
    Native { rate: RATE, cut: [217, 217 + pcm.len()], pcm }
}

fn tone(frames: usize) -> Vec<f32> {
    (0..frames).map(|i| 0.4 * (i as f32 * std::f32::consts::TAU * 100.0 / RATE as f32).sin()).collect()
}

#[test]
fn cut_is_not_applied_twice() {
    let mut signal = tone(16000);
    for s in &mut signal[8000..] { *s *= 0.1; }
    let expected = features::analyze_rhythm(&signal, RATE).unwrap().contrast_db.unwrap();
    let mut twice = native(signal.clone());
    twice.pcm.drain(..217);
    assert_eq!(style::measure(twice, "a", Tone::Review, false, || false).unwrap_err(), Missing::Boundary);
    let report = style::measure(native(signal), "a", Tone::Review, false, || false).unwrap();
    assert_eq!(report.features["contrast_db"].low, expected);
    assert!(expected > 18.0);
}

#[test]
fn missing_is_not_zero() {
    let measure = |pcm| style::measure(native(pcm), "a", Tone::NonTonal, true, || false);
    for (pcm, reason) in [(vec![0.0; 8000], Missing::Silence), (tone(160), Missing::Insufficient)] {
        let report = measure(pcm).unwrap();
        assert!(report.features.is_empty());
        assert_eq!(report.unavailable["contrast_db"], reason);
    }
    for (pcm, reason) in [(vec![1.0], Missing::Clipped), (vec![f32::NAN], Missing::InvalidInput),
        (vec![0.0; 120 * RATE as usize + 1], Missing::TooLong)]
    {
        assert_eq!(measure(pcm).unwrap_err(), reason);
    }
}

#[test]
fn pitch_requires_language_and_coverage() {
    let measure = |language: &str, pcm| style::measure(native(pcm), "a", style::tone(language), true, || false).unwrap();
    for language in ["zh", "zh-Hans", "und"] {
        let report = measure(language, tone(16000));
        assert_eq!(report.unavailable["span_st"], Missing::LexicalTone);
        assert!(!report.features.contains_key("span_st"));
    }
    assert!(measure("ru", tone(16000)).features.contains_key("span_st"));
    assert!(measure("RU", tone(16000)).features.contains_key("span_st"));
    let mut sparse = tone(3200);
    sparse.extend([0.2; 9600]);
    assert_eq!(measure("ru", sparse).unavailable["span_st"], Missing::Insufficient);
}

#[test]
fn cancelled_in_analysis() {
    let calls = Cell::new(0);
    let result = style::measure(native(tone(16000)), "a", Tone::NonTonal, true, || {
        calls.set(calls.get() + 1);
        calls.get() == 12
    });
    assert_eq!(result.unwrap_err(), Missing::Cancelled);
}

#[test]
fn reviewed_pairs_only() {
    let mut pcm = vec![0.3; 4800];
    pcm[1600..3200].fill(0.0);
    let analysis = features::analyze_rhythm(&pcm, RATE).unwrap();
    let a = analysis.style("a", Tone::NonTonal, false).unwrap();
    let b = analysis.style("b", Tone::NonTonal, false).unwrap();
    let observations = |second| [
        Observation { phrase_type: "question", language: "ru", report: &a },
        Observation { phrase_type: "question", language: "ru", report: second },
    ];
    let rhythm = |unit| evidence::reviewed(&analysis, [100, 4900], &[[100, 1700], [3300, 4900]],
        PaceRule { unit, language: "ru", version: "v1" }, &[Boundary::Phrase], &[]).unwrap();
    let pair = [rhythm(Unit::Word), rhythm(Unit::Word)];
    assert_eq!(evidence::relative(&observations(&b), &pair, true, Boundary::Phrase), Ok(1.0));
    assert_eq!(evidence::relative(&observations(&b), &pair, false, Boundary::Phrase), Err(Missing::Unverified));
    assert_eq!(evidence::calibration(&observations(&a), &pair).unwrap_err(), Missing::InvalidInput);
    let mixed = [rhythm(Unit::Word), rhythm(Unit::Mora)];
    assert_eq!(evidence::calibration(&observations(&b), &mixed).unwrap_err(), Missing::Incompatible);
}
