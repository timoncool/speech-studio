use super::*;

#[test]
fn voice_tags_keep_the_legacy_metadata_transcript_and_missing_voice_tokens() {
    let root = tempfile::tempdir().unwrap();
    assert_eq!(voice_tag(root.path(), None), "base");
    assert_eq!(voice_tag(root.path(), Some("absent")), "missing:absent");
    let audio = root.path().join("Anna.wav");
    std::fs::write(&audio, b"abc").unwrap();
    std::fs::File::options()
        .write(true)
        .open(&audio)
        .unwrap()
        .set_times(std::fs::FileTimes::new().set_modified(std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_700_000_000)))
        .unwrap();
    std::fs::write(root.path().join("Anna.txt"), "Привет").unwrap();
    let check = |transcript: Option<&str>| {
        let legacy = format!("Anna|3|1700000000|{}", blake3::hash(transcript.unwrap_or_default().as_bytes()));
        // Transcript, no word timings, rotation off, no parent voice.
        let inputs = serde_json::to_vec(&serde_json::json!([transcript, null, false, null])).unwrap();
        let expected = format!("Anna|{}|{}", blake3::hash(b"abc"), blake3::hash(&inputs));
        let tag = VoiceTag::read(root.path(), Some("Anna"));
        assert_eq!(tag.previous.as_deref(), Some(legacy.as_str()));
        assert_eq!(tag.legacy(1_700_000_000, false), None);
        assert_eq!(tag.legacy(1_700_000_001, false), Some(legacy.as_str()));
        assert_eq!(voice_tag(root.path(), Some("Anna")), expected);
        expected
    };
    let expected = check(Some("Привет"));
    std::fs::write(root.path().join("Anna.txt"), "Новая фраза").unwrap();
    assert_ne!(check(Some("Новая фраза")), expected);
    std::fs::remove_file(root.path().join("Anna.txt")).unwrap();
    assert_ne!(check(None), expected);
}
