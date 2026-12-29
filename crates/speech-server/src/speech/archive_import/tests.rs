use super::*;
use std::io::Cursor;
use ImportState::*;

fn paths(workspace: &TempDir, library: &TempDir) -> SpeechPaths {
    SpeechPaths {
        repo_root: workspace.path().to_owned(),
        workspace: workspace.path().join("projects"),
        voices_dir: library.path().join("voices"),
        models_root: workspace.path().join("models"),
    }
}

fn prepare(p: &SpeechPaths) -> voices::http::PreparedVoiceArchive {
    let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
    for (file, bytes) in [
        ("Anna.wav", "new voice"), ("Anna.txt", "hello"), ("Shared.wav", "original"),
    ] {
        zip.start_file(file, zip::write::SimpleFileOptions::default()).unwrap();
        zip.write_all(bytes.as_bytes()).unwrap();
    }
    voices::http::prepare_voice_archive(&p.voices_dir, Cursor::new(zip.finish().unwrap().into_inner())).unwrap()
}

fn fixture() -> (TempDir, TempDir, SpeechPaths) {
    let workspace = tempfile::tempdir().unwrap();
    let library = tempfile::tempdir().unwrap();
    let p = paths(&workspace, &library);
    directory(&p.workspace).unwrap();
    directory(&p.voices_dir).unwrap();
    fs::write(p.voices_dir.join("Shared.wav"), b"original").unwrap();
    (workspace, library, p)
}

fn run(p: &SpeechPaths, pid: &str, archive: voices::http::PreparedVoiceArchive) -> Result<(), String> {
    let stage = private_stage(Some(&p.workspace))?;
    let dir = stage.path().join(pid);
    directory(&dir)?;
    coordinate(p, pid, stage, Some(archive), |private| {
        assert_eq!(fs::read(private.voices_dir.join("Anna.wav")).unwrap(), b"new voice");
        let mut project = crate::speech::from_text("Book", "Hello.", "Narrator");
        project.settings.voice = Some("Anna".into());
        fs::write(dir.join("project.json"), serde_json::to_vec(&project).unwrap()).unwrap();
        Ok(())
    })
}

fn interrupt(p: &SpeechPaths, point: &'static str) {
    let archive = prepare(p);
    assert_eq!(archive.same, ["Shared"]);
    voices::checked_zip::inject_failure(point);
    let error = run(p, "book", archive).unwrap_err();
    assert!(error.contains(point), "{error}");
}

fn assert_pair(p: &SpeechPaths, project: ImportState, voice: ImportState) {
    assert_eq!(project_state(&p.workspace, "book").unwrap(), project);
    for name in ["Anna", "ANNA", "Anna.words"] {
        assert_eq!(voice_state(&p.voices_dir, name).unwrap(), voice);
    }
    assert_eq!(voice_state(&p.voices_dir, "Shared").unwrap(), Ordinary);
    assert_eq!(fs::read(p.voices_dir.join("Shared.wav")).unwrap(), b"original");
}

#[test]
fn move_errors_unwind_under_the_original_reservations() {
    for point in ["move-voice", "move-project", "before-decision"] {
        let (_a, _b, p) = fixture();
        interrupt(&p, point);
        assert_pair(&p, Ordinary, Ordinary);
        assert!(!p.workspace.join("book").exists());
        for file in ["Anna.wav", "Anna.txt"] {
            assert!(!p.voices_dir.join(file).exists());
        }
        for root in [&p.workspace, &p.voices_dir] {
            assert!(entries(&root.join(CLAIMS)).unwrap().is_empty());
            assert!(!entries(root).unwrap().iter().any(|name| name.starts_with(".speech-import-")));
        }
        run(&p, "book", prepare(&p)).unwrap();
        assert_eq!(crate::app::project_revision_at(&p.workspace.join("book")).unwrap(), 1);
    }
}

#[test]
fn ordinary_reads_are_inert_and_writers_exclude_aliases_across_handles() {
    let a = tempfile::tempdir().unwrap();
    let b = tempfile::tempdir().unwrap();
    let p = paths(&a, &b);
    assert_eq!(project_state(&p.workspace, "book").unwrap(), Ordinary);
    assert_eq!(voice_state(&p.voices_dir, "Anna").unwrap(), Ordinary);
    assert!(voice_state(&p.voices_dir, "../Anna").is_err());
    assert!(project_state(&p.workspace, "D:book").is_err());
    assert!(!p.workspace.exists() && !p.voices_dir.exists());
    let _project = project_write_guard(&p.workspace, "book").unwrap();
    assert!(project_write_guard(&p.workspace, "BOOK").is_err());
    let _other = project_write_guard(&b.path().join("projects"), "book").unwrap();
    let _voice = voice_write_guard(&p.voices_dir, "Anna").unwrap();
    assert!(voice_write_guard(&p.voices_dir, "anna.words").is_err());
    let _independent = voice_write_guard(&p.voices_dir, "Annabel").unwrap();
}

#[test]
fn competing_process_cannot_reserve_a_locked_voice() {
    const CHILD_ROOT: &str = "SPEECH_TEST_CLAIM_ROOT";
    if let Some(root) = std::env::var_os(CHILD_ROOT) {
        let root = PathBuf::from(root);
        assert!(voice_write_guard(&root, "ANNA.words").is_err());
        let _other = voice_write_guard(&root, "Other").unwrap();
        println!("independent reservation checked");
        return;
    }
    let root = tempfile::tempdir().unwrap();
    let _owner = voice_write_guard(root.path(), "Anna").unwrap();
    let child = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "speech::archive_import::tests::competing_process_cannot_reserve_a_locked_voice", "--nocapture"])
        .env(CHILD_ROOT, root.path()).output().unwrap();
    assert!(child.status.success(), "{}", String::from_utf8_lossy(&child.stderr));
    assert!(String::from_utf8_lossy(&child.stdout).contains("independent reservation checked"));
}

#[test]
fn every_interruption_has_one_decision_and_repeatable_recovery() {
    for point in ["workspace-claim", "voice-claim", "prepared", "voice-file", "project-dir", "committed"] {
        let (_a, _b, p) = fixture();
        interrupt(&p, point);
        let committed = point == "committed";
        let state = if committed { Committed } else { Pending };
        assert_pair(&p, state, if point == "workspace-claim" { Ordinary } else { state });
        assert_eq!(p.workspace.join("book/project.json").exists(), committed || point == "project-dir");
        if committed || point == "project-dir" {
            assert_eq!(fs::read(p.voices_dir.join("Anna.wav")).unwrap(), b"new voice");
            assert_eq!(fs::read(p.voices_dir.join("Anna.txt")).unwrap(), b"hello");
            assert_eq!(fs::read(p.workspace.join("book/.project.rev")).unwrap(), b"1");
        }
        recover_imports(&p.workspace, &p.voices_dir).unwrap();
        assert_pair(&p, Ordinary, Ordinary);
        if committed {
            let book = crate::speech::load(&p.workspace, "book").unwrap();
            assert_eq!(book.settings.voice.as_deref(), Some("Anna"));
            assert_eq!(fs::read(p.voices_dir.join("Anna.wav")).unwrap(), b"new voice");
        } else {
            assert!(!p.workspace.join("book").exists());
            assert!(!p.voices_dir.join("Anna.wav").exists());
            assert!(!p.voices_dir.join("Anna.txt").exists());
        }
        fs::write(p.voices_dir.join("Anna.wav"), b"later").unwrap();
        recover_imports(&p.workspace, &p.voices_dir).unwrap();
        assert_eq!(fs::read(p.voices_dir.join("Anna.wav")).unwrap(), b"later");
    }
}

#[test]
fn active_owner_and_two_preparations_do_not_share_a_family() {
    let (_a, _b, p) = fixture();
    let first = prepare(&p);
    let second = prepare(&p);
    voices::checked_zip::inject_failure("prepared");
    assert!(run(&p, "book", first).unwrap_err().contains("prepared"));
    let active = reserve(&p.workspace, &project_keys("book").unwrap()).unwrap();
    recover_imports(&p.workspace, &p.voices_dir).unwrap();
    assert_pair(&p, Pending, Pending);
    assert!(run(&p, "other", second).is_err());
    assert!(!p.workspace.join("other").exists());
    assert!(voice_write_guard(&p.voices_dir, "Anna").is_err());
    drop(active);
    recover_imports(&p.workspace, &p.voices_dir).unwrap();
    run(&p, "book", prepare(&p)).unwrap();
    assert_pair(&p, Ordinary, Ordinary);
    assert_eq!(fs::read(p.voices_dir.join("Anna.wav")).unwrap(), b"new voice");
}

#[test]
fn unreadable_authority_and_corrupt_mirror_do_not_free_the_name() {
    let (_a, _b, p) = fixture();
    interrupt(&p, "project-dir");
    let unavailable = p.workspace.with_file_name("offline");
    fs::rename(&p.workspace, &unavailable).unwrap();
    assert!(voice_state(&p.voices_dir, "Anna").is_err());
    assert!(voice_write_guard(&p.voices_dir, "Anna").is_err());
    fs::rename(unavailable, &p.workspace).unwrap();
    let plan = records(&p.workspace, false).unwrap().pop().unwrap().0;
    fs::write(plan.record(&p.voices_dir, "claim"), b"damaged").unwrap();
    assert!(project_state(&p.workspace, "book").is_err());
    assert!(voice_state(&p.voices_dir, "Anna").is_err());
    assert!(recover_imports(&p.workspace, &p.voices_dir).is_err());
    assert_eq!(fs::read(p.voices_dir.join("Anna.wav")).unwrap(), b"new voice");
    assert_eq!(fs::read(p.workspace.join("book/.project.rev")).unwrap(), b"1");
}

#[test]
fn rollback_proves_the_entire_pair_before_moving_any_file() {
    for project in [false, true] {
        let (_a, _b, p) = fixture();
        interrupt(&p, "project-dir");
        let target = if project { p.workspace.join("book/project.json") } else { p.voices_dir.join("Anna.wav") };
        let saved = target.with_file_name("saved");
        fs::rename(&target, &saved).unwrap();
        fs::write(&target, b"replacement").unwrap();
        assert!(recover_imports(&p.workspace, &p.voices_dir).is_err());
        assert_pair(&p, Pending, Pending);
        assert_eq!(fs::read(target).unwrap(), b"replacement");
        assert_eq!(fs::read(p.voices_dir.join("Anna.txt")).unwrap(), b"hello");
        assert_eq!(fs::read(p.workspace.join("book/.project.rev")).unwrap(), b"1");
    }
}

#[test]
fn occupied_destination_and_changed_reuse_fail_before_publication() {
    let (_a, _b, p) = fixture();
    let prepared = prepare(&p);
    let original = p.workspace.join("book/project.json");
    directory(&p.workspace.join("book")).unwrap();
    fs::write(&original, b"foreign project").unwrap();
    assert!(run(&p, "book", prepared).is_err());
    assert_eq!(fs::read(&original).unwrap(), b"foreign project");
    assert_pair(&p, Ordinary, Ordinary);
    let prepared = prepare(&p);
    fs::write(p.voices_dir.join("Shared.wav"), b"changed").unwrap();
    assert!(run(&p, "another", prepared).is_err());
    assert_eq!(fs::read(p.voices_dir.join("Shared.wav")).unwrap(), b"changed");
    assert!(!p.voices_dir.join("Anna.wav").exists());
    assert!(!p.workspace.join("another").exists());
}

#[test]
fn recovery_refuses_an_external_link_and_the_wrong_volume() {
    let (_a, _b, p) = fixture();
    interrupt(&p, "project-dir");
    let other = tempfile::tempdir().unwrap();
    assert!(recover_imports(&p.workspace, other.path()).is_err());
    let outside = p.voices_dir.parent().unwrap().join("external");
    fs::write(&outside, b"new voice").unwrap();
    let target = p.voices_dir.join("Anna.wav");
    fs::remove_file(&target).unwrap();
    fs::hard_link(&outside, &target).unwrap();
    assert!(recover_imports(&p.workspace, &p.voices_dir).is_err());
    assert_eq!(fs::read(outside).unwrap(), b"new voice");
    assert_eq!(fs::read(target).unwrap(), b"new voice");
    assert_pair(&p, Pending, Pending);
}

#[test]
fn released_family_can_be_recovered_after_a_second_interruption() {
    let (_a, _b, p) = fixture();
    interrupt(&p, "project-dir");
    voices::checked_zip::inject_failure("voice-clean");
    assert!(recover_imports(&p.workspace, &p.voices_dir).unwrap_err().contains("voice-clean"));
    assert_pair(&p, Pending, Ordinary);
    let second = prepare(&p);
    voices::checked_zip::inject_failure("committed");
    assert!(run(&p, "second", second).unwrap_err().contains("committed"));
    for _ in 0..2 {
        recover_imports(&p.workspace, &p.voices_dir).unwrap();
        assert_pair(&p, Ordinary, Ordinary);
        assert!(!p.workspace.join("book").exists());
        assert_eq!(crate::speech::load(&p.workspace, "second").unwrap().settings.voice.as_deref(), Some("Anna"));
        assert_eq!(fs::read(p.voices_dir.join("Anna.wav")).unwrap(), b"new voice");
        assert!(records(&p.workspace, false).unwrap().is_empty());
        assert!(records(&p.voices_dir, true).unwrap().is_empty());
    }
}

#[test]
fn delayed_cleanup_never_rolls_back_a_new_revision() {
    let (_a, _b, p) = fixture();
    interrupt(&p, "committed");
    assert_pair(&p, Committed, Committed);
    let _project = project_write_guard(&p.workspace, "book").unwrap();
    let _voice = voice_write_guard(&p.voices_dir, "Anna").unwrap();
    fs::write(p.workspace.join("book/.project.rev"), b"9").unwrap();
    fs::write(p.voices_dir.join("Anna.wav"), b"updated").unwrap();
    drop((_project, _voice));
    voices::checked_zip::inject_failure("voice-clean");
    assert!(recover_imports(&p.workspace, &p.voices_dir).unwrap_err().contains("voice-clean"));
    assert_pair(&p, Committed, Ordinary);
    recover_imports(&p.workspace, &p.voices_dir).unwrap();
    assert_pair(&p, Ordinary, Ordinary);
    assert_eq!(fs::read(p.workspace.join("book/.project.rev")).unwrap(), b"9");
    assert_eq!(fs::read(p.voices_dir.join("Anna.wav")).unwrap(), b"updated");
}
