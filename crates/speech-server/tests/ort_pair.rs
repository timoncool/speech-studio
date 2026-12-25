//! Run each ignored test separately with its exact name: ORT state is process-wide.

use std::env;
use std::f32::consts::TAU;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use dub_faces::{wespeaker_path, VoiceEmbedder, VOICE_DIM};
use speech_text::ort_runtime::ort_session;
use speech_text::ruaccent::{shared, Stresser};

const SAMPLE_RATE: usize = 16_000;

fn models_root() -> PathBuf {
    let root = env::var_os("SPEECH_STUDIO_ROOT")
        .filter(|value| !value.is_empty())
        .expect("set SPEECH_STUDIO_ROOT to the studio directory");
    let models = PathBuf::from(root).join("models");
    assert!(models.is_dir(), "missing SPEECH_STUDIO_ROOT/models: {}", models.display());
    let dll = PathBuf::from(env::var_os("ORT_DYLIB_PATH").expect("set ORT_DYLIB_PATH to the runtime library"));
    assert!(dll.is_file(), "ORT_DYLIB_PATH is not a file: {}", dll.display());
    models
}

fn check_ruaccent(models: &Path) -> Arc<Stresser> {
    let stresser = shared(models, &ort_session).expect("RUAccent shared");
    assert_eq!(stresser.annotate("Молоко").expect("RUAccent").text, "Молок+о");
    let mut corpus = include_str!("../data/ru_hard_corpus.tsv").lines();
    for _ in 0..2 {
        let row = corpus.next().expect("missing замок context");
        let (text, expected) = row.strip_prefix("homograph\t").expect("homograph").split_once('\t').expect("reading");
        assert!(text.contains("замок"), "{text}");
        assert_eq!(stresser.annotate(text).expect("RUAccent homograph").text, expected, "{text}");
    }
    stresser
}

fn signal() -> Vec<f32> {
    (0..SAMPLE_RATE * 3 / 2)
        .map(|i| {
            let t = i as f32 / SAMPLE_RATE as f32;
            let phase = TAU * (130.0 * t + 50.0 * t * t);
            (0.4 + 0.2 * (TAU * 3.0 * t).sin()) * phase.sin() + 0.15 * (2.0 * phase).sin()
        })
        .collect()
}

fn validate_embedding(values: &[f32]) -> Result<(), String> {
    if values.len() != VOICE_DIM {
        return Err(format!("expected {VOICE_DIM} values, got {}", values.len()));
    }
    if let Some(index) = values.iter().position(|x| !x.is_finite()) {
        return Err(format!("non-finite value at {index}"));
    }
    let norm = values.iter().map(|x| x * x).sum::<f32>().sqrt();
    if (norm - 1.0).abs() > 1e-4 {
        return Err(format!("expected unit L2 norm, got {norm}"));
    }
    Ok(())
}

fn check_wespeaker(embedder: &mut VoiceEmbedder, samples: &[f32]) -> Vec<f32> {
    let values = embedder.embed_samples(samples).expect("WeSpeaker inference");
    validate_embedding(&values).expect("WeSpeaker embedding");
    values
}

fn check_repeat(models: &Path, first: &Arc<Stresser>, embedder: &mut VoiceEmbedder, samples: &[f32], baseline: &[f32]) {
    let repeated = check_ruaccent(models);
    assert!(Arc::ptr_eq(first, &repeated), "RUAccent shared instance changed");
    let values = check_wespeaker(embedder, samples);
    for (index, (a, b)) in baseline.iter().zip(&values).enumerate() {
        assert!((a - b).abs() <= 1e-5, "WeSpeaker[{index}]: {a} vs {b}");
    }
}

#[test]
#[ignore = "requires SPEECH_STUDIO_ROOT and ORT_DYLIB_PATH; run in a fresh process"]
fn ruaccent_first() {
    let models = models_root();
    let samples = signal();
    let stresser = check_ruaccent(&models);
    let mut embedder = VoiceEmbedder::load_on(&wespeaker_path(&models), false).expect("WeSpeaker CPU");
    let baseline = check_wespeaker(&mut embedder, &samples);
    check_repeat(&models, &stresser, &mut embedder, &samples, &baseline);
}

#[test]
#[ignore = "requires SPEECH_STUDIO_ROOT and ORT_DYLIB_PATH; run in a fresh process"]
fn wespeaker_first() {
    let models = models_root();
    let samples = signal();
    let mut embedder = VoiceEmbedder::load_on(&wespeaker_path(&models), false).expect("WeSpeaker CPU");
    let baseline = check_wespeaker(&mut embedder, &samples);
    let stresser = check_ruaccent(&models);
    check_repeat(&models, &stresser, &mut embedder, &samples, &baseline);
}

#[test]
fn oracle() {
    let mut values = [0.0; 256];
    assert!(validate_embedding(&values).is_err());
    values[0] = 1.0;
    validate_embedding(&values).unwrap();
    assert!(validate_embedding(&values[..255]).is_err());
    for invalid in [1.0, f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
        values[255] = invalid;
        assert!(validate_embedding(&values).is_err());
    }

    let samples = signal();
    assert_eq!(SAMPLE_RATE, 16_000);
    assert_eq!(samples.len(), 24_000);
    assert_eq!(samples, signal());
    assert!(samples.iter().all(|x| x.is_finite() && x.abs() < 1.0));
    assert!(samples.iter().any(|&x| x > 0.1));
    assert!(samples.iter().any(|&x| x < -0.1));
}
