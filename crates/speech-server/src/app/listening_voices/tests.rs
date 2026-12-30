use std::fs;

use super::*;
use crate::listening::{Line, ListenProject, Word};
use crate::voices as library;

fn fixture(root: &Path) -> (String, std::path::PathBuf) {
    let workspace = root.join("workspace");
    let pid = crate::platform::ids::new_id();
    let mut project = ListenProject::new("Recording", "source.wav", "file");
    project.settings.lang = "ru".into();
    project.speakers = [("a".into(), "Alice".into()), ("b".into(), "Bob".into())].into();
    project.lines = vec![Line {
        id: "line1".into(),
        start: 0.5,
        end: 5.5,
        speaker: "a".into(),
        text: "Привет.".into(),
        words: vec![Word {
            text: "Привет.".into(),
            start: 0.5,
            end: 5.5,
            cut: false,
        }],
        ..Default::default()
    }];
    crate::listening::save(&workspace, &pid, &project).unwrap();
    let dir = crate::listening::project_dir(&workspace, &pid);
    fs::create_dir(dir.join("work")).unwrap();
    let samples: Vec<f32> = (0..96_000).map(|i| 0.2 * (i as f32 * 0.05).sin()).collect();
    crate::audio::wavio::write_mono_f32(&dir.join("source.wav"), &samples, 16_000).unwrap();
    crate::audio::wavio::write_mono_f32(&dir.join("work/audio16.wav"), &samples, 16_000).unwrap();
    (pid, workspace)
}

#[test]
fn pinned_recording_cut_keeps_both_margins_and_replaces_previous_output() {
    let root = tempfile::tempdir().unwrap();
    let (pid, workspace) = fixture(root.path());
    let source = workspace.join(pid).join("source.wav");
    let recording = library::RenderInput::open_project_audio(&source).unwrap();
    let cut = root.path().join("reference.flac");
    fs::write(&cut, b"previous").unwrap();
    crate::audio::media::keep_audio_ranges(&source, &cut, &[(0.35, 5.70)]).unwrap();
    recording.verify(&source).unwrap();
    let decoded = root.path().join("decoded.wav");
    crate::audio::media::to_16k_mono(&cut, &decoded).unwrap();
    let (samples, rate) = crate::audio::wavio::read_mono_f32(&decoded).unwrap();
    let (original, original_rate) = crate::audio::wavio::read_mono_f32(&source).unwrap();
    assert_eq!((rate, original_rate), (16_000, 16_000));
    let expected = &original[5_600..91_200];
    assert_eq!(samples.len(), expected.len());
    assert!(samples.iter().zip(expected).all(|(a, b)| (a - b).abs() < 0.0001));
    let before = fs::read(&cut).unwrap();
    assert!(crate::audio::media::keep_audio_ranges(&source, &cut, &[]).is_err());
    assert_eq!(fs::read(&cut).unwrap(), before);
}

#[test]
fn listening_import_publishes_timed_words_alongside_normalized_audio() {
    let root = tempfile::tempdir().unwrap();
    let (pid, workspace) = fixture(root.path());
    let source = workspace.join(pid).join("source.wav");
    let voices = root.path().join("voices");
    let mut card = library::guess_card("Alice");
    card.source = "listening".into();
    card.lang = "ru".into();
    card.transcript_auto = true;
    let words = [library::ref_pick::Word { word: "Привет.".into(), start: 0.5, end: 5.5 }];
    let imported = library::import_listening_reference(
        &voices, "Alice", &source, &card, "Привет.", &words,
    ).unwrap();
    assert_eq!(json!(imported), "Alice");
    drop(imported);
    let audio = library::audio_path(&voices, "Alice").unwrap();
    let (samples, rate) = crate::audio::wavio::read_mono_f32(&audio).unwrap();
    assert!((samples.len() as f64 / rate as f64 - 6.0).abs() < 0.01);
    assert_eq!(library::get(&voices, "Alice").unwrap().transcript.as_deref(), Some("Привет."));
    let saved = library::read_words(&voices, "Alice").unwrap();
    assert_eq!(json!(saved), json!(words));
}

#[test]
fn selected_speaker_becomes_a_library_voice_with_the_same_reference_text_and_word_times() {
    let root = tempfile::tempdir().unwrap();
    let (pid, workspace) = fixture(root.path());
    let source = workspace.join(&pid).join("project.json");
    let before = fs::read(&source).unwrap();
    let voices = root.path().join("voices");
    let made = extract(&workspace, &voices, &root.path().join("models"), &pid, Some("a")).unwrap();
    assert_eq!(made["made"].as_array().unwrap().len(), 1);
    assert_eq!(made["made"][0]["speaker"], "a");
    assert_eq!(made["made"][0]["voice"], "Alice");
    assert_eq!(made["skipped"], json!([]));
    let voice = library::get(&voices, "Alice").unwrap();
    assert_eq!(voice.transcript.as_deref(), Some("Привет."));
    assert_eq!(voice.card.source, "listening");
    assert_eq!(voice.card.lang, "ru");
    assert!(voice.card.transcript_auto);
    assert!(library::audio_path(&voices, "Bob").is_none());
    let words = library::read_words(&voices, "Alice").unwrap();
    assert_eq!(words[0].word, "Привет.");
    assert!((words[0].start - 0.15).abs() < 1e-6);
    assert!((words[0].end - 5.15).abs() < 1e-6);
    assert_eq!(fs::read(source).unwrap(), before);
}

#[test]
fn insufficient_words_are_skipped_and_missing_prepared_audio_keeps_its_error() {
    let _language = crate::i18n::test_language("ru");
    let root = tempfile::tempdir().unwrap();
    let (pid, workspace) = fixture(root.path());
    let voices = root.path().join("voices");
    assert_eq!(
        extract(&workspace, &voices, &root.path().join("models"), &pid, Some("b")).unwrap(),
        json!({"made":[],"skipped":["Bob"]})
    );
    assert!(!voices.exists());
    fs::remove_file(workspace.join(&pid).join("work/audio16.wav")).unwrap();
    assert_eq!(
        extract(&workspace, &voices, root.path(), &pid, None).unwrap_err(),
        t!("listen-transcribe-first")
    );
}
