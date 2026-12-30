use super::*;
use crate::voices::{snapshot::{capture, capture_in, same_snapshot, same_snapshot_in}, VoicePaths};
use std::fs;

#[test]
fn original_keeps_processing_state_but_follows_the_current_parent_after_rename() {
    let root = tempfile::tempdir().unwrap();
    let dir = root.path();
    let originals = dir.join(ORIGINALS);
    fs::create_dir(&originals).unwrap();
    fs::write(dir.join("Parent.wav"), b"parent").unwrap();
    fs::write(dir.join("Child.wav"), b"clean").unwrap();
    fs::write(originals.join("Child.flac"), b"raw").unwrap();
    fs::write(originals.join("Child.lab"), "raw text").unwrap();
    fs::write(originals.join("Child.json"), br#"{"variant_of":"Historical"}"#).unwrap();
    write_card(dir, "Child", &VoiceCard {
        cleaned: true, source: "live".into(), variant_of: "Parent".into(), ..Default::default()
    }).unwrap();
    let before = capture_in(dir, "Child", "original").unwrap();
    assert_eq!(before.card.variant_of, "Parent");
    assert_eq!(before.card.source, "live");
    assert!(!before.card.cleaned);
    std::thread::scope(|scope| {
        scope.spawn(|| rename(dir, "Parent", "Renamed")).join().unwrap().unwrap();
    });
    assert!(!same_snapshot_in(dir, &before).unwrap());
    let after = capture_in(dir, "Child", "original").unwrap();
    assert_eq!(after.card.variant_of, "Renamed");
    assert_eq!(after.parent.as_ref().unwrap().name, "Renamed");
    assert_eq!(after.transcript.as_deref(), Some("raw text"));
    assert_eq!(fs::read(&after.freeze_audio().unwrap().path).unwrap(), b"raw");
}

#[test]
fn ambiguous_audio_invalidates_a_snapshot_without_redirecting_the_decoder() {
    let root = tempfile::tempdir().unwrap();
    let dir = root.path();
    fs::write(dir.join("A.flac"), b"first").unwrap();
    let before = capture_in(dir, "A", "current").unwrap();
    fs::write(dir.join("A.wav"), b"other").unwrap();
    assert!(!same_snapshot_in(dir, &before).unwrap());
    assert_eq!(fs::read(&before.freeze_audio().unwrap().path).unwrap(), b"first");
    assert!(capture_in(dir, "A", "current").is_err());
}

#[test]
fn invalid_preferred_text_does_not_fall_through_to_another_transcript() {
    let root = tempfile::tempdir().unwrap();
    let dir = root.path();
    fs::write(dir.join("A.wav"), b"voice").unwrap();
    fs::write(dir.join("A.lab"), "old").unwrap();
    fs::write(dir.join("A.txt"), [0xff]).unwrap();
    assert!(read_transcript(dir, "A").is_none());
    assert!(crate::voices::checked_voice_reads(|| Ok(crate::voices::read_transcript(dir, "A"))).is_err());
    assert!(get(dir, "A").is_err());
    assert!(capture_in(dir, "A", "current").is_err());
}

#[test]
fn identical_size_and_time_do_not_authorize_new_bytes() {
    let root = tempfile::tempdir().unwrap();
    let dir = root.path();
    let audio = dir.join("A.wav");
    fs::write(&audio, b"first").unwrap();
    fs::write(dir.join("A.lab"), "first text").unwrap();
    let paths = VoicePaths { voices_dir: dir.into(), models_root: dir.into(), repo_root: dir.into() };
    let snapshot = {
        let _guard = lock(dir, "A").unwrap();
        capture(&paths, "A", "current").unwrap()
    };
    assert!(same_snapshot(&paths, &snapshot).unwrap());
    assert_eq!(snapshot.revision, voice_revision(dir, "A").unwrap());
    let frozen = snapshot.freeze_audio().unwrap();
    let modified = audio.metadata().unwrap().modified().unwrap();
    fs::write(&audio, b"other").unwrap();
    fs::File::options().write(true).open(&audio).unwrap().set_modified(modified).unwrap();
    assert!(!same_snapshot(&paths, &snapshot).unwrap());
    assert!(snapshot.freeze_audio().is_err());
    assert_eq!(fs::read(&frozen.path).unwrap(), b"first");
    frozen.verify().unwrap();
    let path = frozen.path.clone();
    drop(frozen);
    assert!(!path.exists());
}

#[test]
fn replacement_never_redirects_an_open_recording_or_its_text() {
    let root = tempfile::tempdir().unwrap();
    let dir = root.path();
    fs::write(dir.join("A.wav"), b"first").unwrap();
    fs::write(dir.join("A.wav.txt"), " pack ").unwrap();
    fs::write(dir.join("A.lab"), "lab").unwrap();
    let snapshot = capture_in(dir, "A", "current").unwrap();
    std::thread::scope(|scope| {
        scope.spawn(|| {
            rename(dir, "A", "B").unwrap();
            fs::write(dir.join("A.wav"), b"other").unwrap();
            fs::write(dir.join("A.txt"), "new").unwrap();
        }).join().unwrap();
    });
    assert!(!same_snapshot_in(dir, &snapshot).unwrap());
    assert_eq!(snapshot.transcript.as_deref(), Some("pack"));
    assert_eq!(fs::read(&snapshot.freeze_audio().unwrap().path).unwrap(), b"first");
    assert_eq!(get(dir, "A").unwrap().transcript.as_deref(), Some("new"));
}

#[test]
fn optional_parts_and_publication_are_part_of_the_snapshot() {
    let root = tempfile::tempdir().unwrap();
    let dir = root.path();
    fs::write(dir.join("A.wav"), b"first").unwrap();
    let bare = capture_in(dir, "A", "current").unwrap();
    assert!(bare.transcript.is_none() && bare.words.is_none());
    fs::write(dir.join("A.txt"), "").unwrap();
    assert!(!same_snapshot_in(dir, &bare).unwrap());
    let empty = capture_in(dir, "A", "current").unwrap();
    assert_eq!(empty.transcript.as_deref(), Some(""));
    fs::write(dir.join("A.words.json"), "[]").unwrap();
    assert!(!same_snapshot_in(dir, &empty).unwrap());
    let timed = capture_in(dir, "A", "current").unwrap();
    assert_eq!(timed.words, Some(vec![]));
    fs::remove_file(dir.join("A.words.json")).unwrap();
    assert!(!same_snapshot_in(dir, &timed).unwrap());
    fs::create_dir(dir.join(WORK)).unwrap();
    fs::write(dir.join(".work/A.pending"), [1]).unwrap();
    assert!(!same_snapshot_in(dir, &empty).unwrap());
    assert!(capture_in(dir, "A", "current").is_err());
}

#[test]
fn atomic_sidecar_replacement_does_not_wait_for_a_snapshot_to_drop() {
    let root = tempfile::tempdir().unwrap();
    let dir = root.path();
    fs::write(dir.join("A.wav"), b"voice").unwrap();
    write_card(dir, "A", &VoiceCard::default()).unwrap();
    write_transcript(dir, "A", "before").unwrap();
    write_words(dir, "A", &[]).unwrap();
    let first = capture_in(dir, "A", "current").unwrap();
    write_card(dir, "A", &VoiceCard::default()).unwrap();
    assert_eq!(voice_revision(dir, "A").unwrap(), first.revision);
    assert!(!same_snapshot_in(dir, &first).unwrap());
    let second = capture_in(dir, "A", "current").unwrap();
    write_transcript(dir, "A", "after").unwrap();
    write_words(dir, "A", &[Word { word: "after".into(), start: 0.0, end: 1.0 }]).unwrap();
    assert!(!same_snapshot_in(dir, &second).unwrap());
    assert_eq!(second.transcript.as_deref(), Some("before"));
    assert_eq!(second.words, Some(vec![]));
}

#[test]
fn variants_require_the_same_live_parent_and_attribution() {
    let root = tempfile::tempdir().unwrap();
    let dir = root.path();
    for name in ["A", "B", "C"] {
        fs::write(dir.join(format!("{name}.wav")), b"same").unwrap();
    }
    let link = |child: &str, parent: &str| {
        write_card(dir, child, &VoiceCard { variant_of: parent.into(), variant: "soft".into(), ..Default::default() }).unwrap();
    };
    link("B", "A");
    let first = capture_in(dir, "B", "current").unwrap();
    assert_eq!(first.parent.as_ref().unwrap().name, "A");
    fs::create_dir_all(dir.join(WORK)).unwrap();
    fs::write(dir.join(".work/A.pending"), [1]).unwrap();
    assert!(!same_snapshot_in(dir, &first).unwrap());
    assert!(capture_in(dir, "B", "current").is_err());
    fs::remove_file(dir.join(".work/A.pending")).unwrap();
    assert!(same_snapshot_in(dir, &first).unwrap());
    fs::rename(dir.join("A.wav"), dir.join("old.wav")).unwrap();
    fs::write(dir.join("A.wav"), b"same").unwrap();
    assert!(!same_snapshot_in(dir, &first).unwrap());
    let second = capture_in(dir, "B", "current").unwrap();
    write_card(dir, "A", &VoiceCard { source: "studio".into(), ..Default::default() }).unwrap();
    assert!(!same_snapshot_in(dir, &second).unwrap());
    let third = capture_in(dir, "B", "current").unwrap();
    link("B", "C");
    assert!(!same_snapshot_in(dir, &third).unwrap());
    let fourth = capture_in(dir, "B", "current").unwrap();
    link("C", "B");
    assert!(!same_snapshot_in(dir, &fourth).unwrap());
    assert!(capture_in(dir, "B", "current").is_err());
    fs::remove_file(dir.join("C.wav")).unwrap();
    assert!(capture_in(dir, "B", "current").is_err());
}

#[test]
fn external_sidecar_cannot_supply_the_transcript() {
    let root = tempfile::tempdir().unwrap();
    let dir = root.path().join("voices");
    fs::create_dir(&dir).unwrap();
    fs::write(dir.join("A.wav"), b"first").unwrap();
    let outside = root.path().join("outside");
    fs::write(&outside, "external").unwrap();
    fs::hard_link(outside, dir.join("A.txt")).unwrap();
    assert!(capture_in(&dir, "A", "current").is_err());
}

#[test]
fn archived_aliases_only_invalidate_snapshots_that_use_the_archive() {
    for owner in ["A", "Parent"] {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path();
        let originals = dir.join(ORIGINALS);
        fs::create_dir(&originals).unwrap();
        fs::write(dir.join("Parent.wav"), b"parent").unwrap();
        fs::write(dir.join("A.wav"), b"clean").unwrap();
        fs::write(dir.join("A.txt"), "current text").unwrap();
        fs::write(dir.join("A.json"), r#"{"variant_of":"Parent"}"#).unwrap();
        fs::write(originals.join("A.wav"), b"raw").unwrap();
        let current = capture_in(dir, "A", "current").unwrap();
        let original = capture_in(dir, "A", "original").unwrap();

        fs::write(originals.join(format!("{owner}.words.wav")), b"other").unwrap();
        assert!(same_snapshot_in(dir, &current).unwrap());
        assert!(!same_snapshot_in(dir, &original).unwrap());
        assert!(capture_in(dir, "A", "original").is_err());
        let live = capture_in(dir, "A", "current").unwrap();
        assert_eq!(live.transcript.as_deref(), Some("current text"));
        assert_eq!(fs::read(&live.freeze_audio().unwrap().path).unwrap(), b"clean");

        fs::write(dir.join(format!("{owner}.words.wav")), b"other").unwrap();
        assert!(!same_snapshot_in(dir, &current).unwrap());
        assert!(capture_in(dir, "A", "current").is_err());
    }
}

#[test]
fn original_uses_its_own_text_and_audio_but_tracks_the_current_target() {
    let root = tempfile::tempdir().unwrap();
    let dir = root.path();
    fs::create_dir(dir.join(ORIGINALS)).unwrap();
    for (folder, value) in [(dir.to_owned(), "clean"), (dir.join(ORIGINALS), "raw")] {
        fs::write(folder.join("A.wav"), value).unwrap();
        fs::write(folder.join("A.txt"), value).unwrap();
    }
    let original = capture_in(dir, "A", "original").unwrap();
    assert_eq!(original.source, "original");
    assert_eq!(original.transcript.as_deref(), Some("raw"));
    assert_eq!(fs::read(&original.freeze_audio().unwrap().path).unwrap(), b"raw");
    let current = capture_in(dir, "A", "current").unwrap();
    assert_eq!(current.transcript.as_deref(), Some("clean"));
    fs::write(dir.join("A.txt"), "edited").unwrap();
    assert!(!same_snapshot_in(dir, &original).unwrap());
    assert!(!same_snapshot_in(dir, &current).unwrap());
}
