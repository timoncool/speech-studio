use std::sync::{mpsc, Barrier};
use std::time::Duration;

use super::*;
use crate::app::{project_revision_at, subscribe_project_events, RequestContext, PROJECT_CHANGED};
use crate::speech::{package, project as sp, SpeechPaths};

fn book(name: &str) -> SpeechProject {
    let mut project = sp::from_text(name, "Hello", "Narrator");
    project.dictionary.push(Entry {
        id: name.into(),
        find: "cat".into(),
        say: "kitten".into(),
        ..Default::default()
    });
    project
}

fn pair(dir: &Path) -> [Vec<u8>; 2] {
    [fs::read(dir.join(PROJECT_FILE)).unwrap(), fs::read(dictionary_file(dir)).unwrap()]
}

fn snapshot(dir: &Path) -> std::collections::BTreeMap<String, Vec<u8>> {
    fs::read_dir(dir).unwrap().map(|entry| {
        let entry = entry.unwrap();
        (entry.file_name().into_string().unwrap(), fs::read(entry.path()).unwrap())
    }).collect()
}

fn changes(rx: &mut tokio::sync::broadcast::Receiver<String>, pid: &str) -> Vec<Value> {
    let mut events = Vec::new();
    loop {
        match rx.try_recv() {
            Ok(raw) => {
                let event: Value = serde_json::from_str(&raw).unwrap();
                if event["pid"] == pid {
                    events.push(event);
                }
            }
            Err(tokio::sync::broadcast::error::TryRecvError::Empty) => return events,
            Err(error) => panic!("{error}"),
        }
    }
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Stop {
    Backups,
    Pending,
    Dictionary,
    Project,
}

fn interrupt(dir: &Path, next: &SpeechProject, stop: Stop) {
    let mut thin = next.clone();
    thin.dictionary.clear();
    let text = serde_json::to_vec_pretty(&thin).unwrap();
    write_atomic(&dir.join("project.json.tmp"), &text).unwrap();
    let pending = stage_dictionary(dir, &next.dictionary, &text).unwrap().unwrap();
    if stop == Stop::Backups {
        return;
    }
    pending.record(dir).unwrap();
    if stop == Stop::Pending {
        return;
    }
    fs::rename(dir.join("dictionary.json.tmp"), dictionary_file(dir)).unwrap();
    if stop == Stop::Dictionary {
        return;
    }
    fs::rename(dir.join("project.json.tmp"), dir.join(PROJECT_FILE)).unwrap();
}

fn reopen(ws: &Path, pid: &str) -> SpeechProject {
    let hash = digest(&fs::read(dictionary_file(&ws.join(pid))).unwrap());
    CACHE.lock().unwrap().retain(|(key, _)| *key != hash);
    load(ws, pid).unwrap()
}

#[test]
fn every_interruption_reopens_one_snapshot_even_for_equal_lengths() {
    for stop in [Stop::Backups, Stop::Pending, Stop::Dictionary, Stop::Project] {
        let root = tempfile::tempdir().unwrap();
        let ws = root.path();
        let pid = sp::new_id();
        let dir = ws.join(&pid);
        let old = book("old");
        let mut next = old.clone();
        next.name = "new".into();
        next.dictionary[0].id = "new".into();
        save(ws, &pid, &old).unwrap();
        assert_eq!(load(ws, &pid).unwrap(), old);
        let before = pair(&dir);
        let modified = fs::metadata(dictionary_file(&dir)).unwrap().modified().unwrap();
        let mut events = subscribe_project_events();
        interrupt(&dir, &next, stop);
        if matches!(stop, Stop::Dictionary | Stop::Project) {
            fs::File::options().write(true).open(dictionary_file(&dir)).unwrap().set_modified(modified).unwrap();
        }
        let after = pair(&dir);
        assert_eq!(before.each_ref().map(Vec::len), after.each_ref().map(Vec::len));
        let expected = if stop == Stop::Project { &next } else { &old };
        assert_eq!(&load(ws, &pid).unwrap(), expected, "{stop:?}");
        assert_eq!(&reopen(ws, &pid), expected);
        assert_eq!(pair(&dir), if stop == Stop::Project { after } else { before });
        assert!(!dir.join(PENDING).exists());
        assert_eq!(project_revision_at(&dir).unwrap(), 1);
        assert!(changes(&mut events, &pid).is_empty());
        save(ws, &pid, &next).unwrap();
        assert_eq!(reopen(ws, &pid), next);
        assert_eq!(snapshot(&dir).len(), 3);
    }
}

#[test]
fn mixed_or_unverifiable_files_are_not_guessed_at_or_discarded() {
    for damage in ["missing", "wrong", "record"] {
        let root = tempfile::tempdir().unwrap();
        let ws = root.path();
        let pid = sp::new_id();
        let dir = ws.join(&pid);
        let old = book("old");
        save(ws, &pid, &old).unwrap();
        interrupt(&dir, &book("new"), Stop::Dictionary);
        let backup = dir.join("dictionary.json.bak");
        match damage {
            "missing" => fs::remove_file(backup).unwrap(),
            "wrong" => fs::copy(dictionary_file(&dir), backup).map(|_| ()).unwrap(),
            _ => fs::write(dir.join(PENDING), b"broken").unwrap(),
        }
        let before = snapshot(&dir);
        assert!(load(ws, &pid).is_err());
        assert!(save(ws, &pid, &old).is_err());
        assert!(edit(ws, &pid, |_| panic!("unverified edit")).is_err());
        assert!(attach_dictionary(ws, &pid, &mut old.clone()).is_err());
        assert_eq!(snapshot(&dir), before);
    }
}

#[test]
fn initial_dictionary_rollback_restores_absence_and_dictionary_only_commit_survives_cleanup() {
    let root = tempfile::tempdir().unwrap();
    let ws = root.path();
    let pid = sp::new_id();
    let dir = ws.join(&pid);
    let empty = sp::from_text("empty", "Hello", "Narrator");
    save(ws, &pid, &empty).unwrap();
    let original = snapshot(&dir);
    interrupt(&dir, &book("new"), Stop::Dictionary);
    with_project_lock(ws, &pid, || {
        assert_eq!(snapshot(&dir), original);
        Ok(())
    }).unwrap();
    assert_eq!(load(ws, &pid).unwrap(), empty);
    let mut changed = empty.clone();
    changed.dictionary = book("rules").dictionary;
    interrupt(&dir, &changed, Stop::Dictionary);
    assert_eq!(reopen(ws, &pid), changed);
    let mut cleared = changed.clone();
    cleared.dictionary.clear();
    interrupt(&dir, &cleared, Stop::Project);
    fs::remove_file(dir.join("dictionary.json.bak")).unwrap();
    assert_eq!(reopen(ws, &pid), cleared);
    assert_eq!(fs::read(dictionary_file(&dir)).unwrap(), b"[]");
}

#[test]
fn first_pair_can_be_interrupted_without_inventing_a_project() {
    let root = tempfile::tempdir().unwrap();
    let ws = root.path();
    let pid = sp::new_id();
    let dir = ws.join(&pid);
    fs::create_dir(&dir).unwrap();
    let project = book("first");
    interrupt(&dir, &project, Stop::Dictionary);
    assert!(load(ws, &pid).is_err());
    assert!(snapshot(&dir).is_empty());
    assert_eq!(project_revision_at(&dir).unwrap(), 0);
    save(ws, &pid, &project).unwrap();
    assert_eq!(project_revision_at(&dir).unwrap(), 1);
    assert_eq!(snapshot(&dir).len(), 3);
    assert_eq!(reopen(ws, &pid), project);
}

#[test]
fn unchanged_dictionary_does_not_need_a_backup() {
    let root = tempfile::tempdir().unwrap();
    let ws = root.path();
    let pid = sp::new_id();
    let dir = ws.join(&pid);
    save(ws, &pid, &book("first")).unwrap();
    fs::create_dir(dir.join("dictionary.json.bak")).unwrap();
    fs::create_dir(dir.join("dictionary.json.tmp")).unwrap();
    edit(ws, &pid, |p| p.name = "second".into()).unwrap();
    let project = load(ws, &pid).unwrap();
    assert_eq!(project.name, "second");
    assert_eq!(project.dictionary[0].id, "first");
}

#[test]
fn pending_recovery_cannot_bypass_the_floor_and_clean_explicit_restore_can_enter() {
    for interrupted in [false, true] {
        let root = tempfile::tempdir().unwrap();
        let ws = root.path();
        let pid = sp::new_id();
        let dir = ws.join(&pid);
        let original = book("old");
        save(ws, &pid, &original).unwrap();
        if interrupted {
            interrupt(&dir, &book("new"), Stop::Dictionary);
        }
        let before = snapshot(&dir);
        let returned = root.path().join("returned");
        crate::AppState::delete_with_revision(&dir, || {
            assert!(load(ws, &pid).unwrap_err().starts_with(PROJECT_CHANGED));
            fs::rename(&dir, &returned).map_err(|error| error.to_string())
        }).unwrap();
        with_project_lock(ws, &pid, || {
            assert!(!dir.exists());
            fs::rename(&returned, &dir).map_err(|error| error.to_string())
        }).unwrap();
        assert!(load(ws, &pid).unwrap_err().starts_with(PROJECT_CHANGED));
        assert!(save(ws, &pid, &book("late")).unwrap_err().starts_with(PROJECT_CHANGED));
        assert_eq!(snapshot(&dir), before);
        let restore = || crate::AppState::restore_with_revision(&dir, || panic!("already returned"));
        if interrupted {
            assert!(with_project_lock::<()>(ws, &pid, || panic!("blocked")).is_err());
            assert!(restore().unwrap_err().contains(PENDING));
            assert!(project_revision_at(&dir).unwrap_err().starts_with(PROJECT_CHANGED));
            assert_eq!(snapshot(&dir), before);
        } else {
            with_project_lock(ws, &pid, restore).unwrap();
            assert_eq!(project_revision_at(&dir).unwrap(), 2);
            assert_eq!(load(ws, &pid).unwrap(), original);
        }
    }
}

#[tokio::test]
async fn failed_first_save_and_failed_changes_do_not_publish_or_consume_revisions() {
    let root = tempfile::tempdir().unwrap();
    let ws = root.path();
    let pid = sp::new_id();
    let dir = ws.join(&pid);
    let mut events = subscribe_project_events();
    let old = book("old");
    let blocked = dir.join("project.json.tmp");
    fs::create_dir_all(&blocked).unwrap();
    let request = RequestContext::new("window:first".into(), Some(0)).document(0, true);
    let outcome = request.outcome();
    assert!(request.run(async { save(ws, &pid, &old) }).await.is_err());
    assert_eq!(outcome.saved_revision(), None);
    assert_eq!(project_revision_at(&dir).unwrap(), 0);
    assert!(changes(&mut events, &pid).is_empty());
    fs::remove_dir(&blocked).unwrap();
    assert!(snapshot(&dir).is_empty());
    RequestContext::new("window:first".into(), Some(0)).document(0, true)
        .run(async { save(ws, &pid, &old) }).await.unwrap();
    assert_eq!(changes(&mut events, &pid).len(), 1);
    let before = snapshot(&dir);
    assert_eq!(before.len(), 3);
    let request = RequestContext::new("window:edit".into(), Some(1)).document(1, true);
    let outcome = request.outcome();
    let failure = request.run(async {
        try_edit(ws, &pid, |p| {
            *p = book("lost");
            Err::<(), _>("refused".to_string())
        })
    }).await;
    assert_eq!(failure.unwrap_err(), "refused");
    assert_eq!(outcome.saved_revision(), None);
    assert!(!outcome.conflicted());
    assert_eq!(snapshot(&dir), before);
    assert_eq!(load(ws, &pid).unwrap(), old);
    assert_eq!(project_revision_at(&dir).unwrap(), 1);
    assert!(changes(&mut events, &pid).is_empty());
    let request = RequestContext::new("window:edit".into(), Some(1)).document(1, true);
    let outcome = request.outcome();
    let next = book("new");
    let result = request.run(async {
        try_edit(ws, &pid, |p| {
            *p = next.clone();
            Ok(37)
        })
    }).await.unwrap();
    assert_eq!(result, 37);
    assert_eq!(outcome.saved_revision(), Some(2));
    assert!(!outcome.conflicted());
    assert_eq!(project_revision_at(&dir).unwrap(), 2);
    assert_eq!(reopen(ws, &pid), next);
    assert_eq!(changes(&mut events, &pid), [
        serde_json::json!({"changed":"project","pid":pid,"rev":2,"by":"window:edit","job":false})
    ]);
}

#[cfg(windows)]
#[tokio::test]
async fn a_denied_second_rename_restores_the_pair_before_returning_the_error() {
    use std::os::windows::fs::OpenOptionsExt;
    use windows_sys::Win32::Storage::FileSystem::FILE_SHARE_READ;

    let root = tempfile::tempdir().unwrap();
    let ws = root.path();
    let pid = sp::new_id();
    let dir = ws.join(&pid);
    let old = book("old");
    save(ws, &pid, &old).unwrap();
    let before = snapshot(&dir);
    let mut events = subscribe_project_events();
    let reader = fs::OpenOptions::new().read(true).share_mode(FILE_SHARE_READ).open(path(ws, &pid)).unwrap();
    let request = RequestContext::new("window:blocked".into(), Some(1)).document(1, true);
    let outcome = request.outcome();
    let error = request.run(async { save(ws, &pid, &book("new")) }).await.unwrap_err();
    drop(reader);
    assert!(error.starts_with(&format!("{}:", path(ws, &pid).display())), "{error}");
    assert_eq!(snapshot(&dir), before);
    assert_eq!(reopen(ws, &pid), old);
    assert_eq!(project_revision_at(&dir).unwrap(), 1);
    assert_eq!(outcome.saved_revision(), None);
    assert!(!outcome.conflicted());
    assert!(changes(&mut events, &pid).is_empty());
}

#[tokio::test]
async fn exact_pair_save_rejects_same_window_drift_and_incompatible_base_before_retry() {
    let root = tempfile::tempdir().unwrap();
    let ws = root.path();
    let pid = sp::new_id();
    let dir = ws.join(&pid);
    let window = |base| RequestContext::new("window:one".into(), Some(base)).document(base, true);
    window(0).run(async { save(ws, &pid, &book("old")) }).await.unwrap();
    let base = RequestContext::revision_for_snapshot(&dir).unwrap();
    let original = load(ws, &pid).unwrap();
    let request = window(base);
    let outcome = request.outcome();
    let next = book("new");
    window(base).run(async { edit(ws, &pid, |p| *p = next.clone()) }).await.unwrap();
    let before = snapshot(&dir);
    let mut events = subscribe_project_events();
    let error = request.run(async {
        RequestContext::with_exact_revision(base, || save(ws, &pid, &original))
    }).await.unwrap_err();
    assert!(error.starts_with(PROJECT_CHANGED));
    assert!(outcome.conflicted());
    assert_eq!(outcome.saved_revision(), None);
    let incompatible = window(base);
    let outcome = incompatible.outcome();
    let error = incompatible.run(async {
        RequestContext::with_exact_revision::<()>(base + 1, || panic!("incompatible callback"))
    }).await.unwrap_err();
    assert!(error.starts_with(PROJECT_CHANGED));
    assert!(outcome.conflicted());
    assert_eq!(outcome.saved_revision(), None);
    assert_eq!(snapshot(&dir), before);
    assert!(!dir.join(PENDING).exists());
    let fresh = RequestContext::revision_for_snapshot(&dir).unwrap();
    assert_eq!(fresh, base + 1);
    assert_eq!(reopen(ws, &pid), next);
    assert!(changes(&mut events, &pid).is_empty());
    let retry = window(fresh);
    let outcome = retry.outcome();
    retry.run(async {
        RequestContext::with_exact_revision(fresh, || save(ws, &pid, &original))
    }).await.unwrap();
    assert_eq!(outcome.saved_revision(), Some(fresh + 1));
    assert!(!outcome.conflicted());
    assert_eq!(project_revision_at(&dir).unwrap(), fresh + 1);
    assert_eq!(reopen(ws, &pid), original);
    assert_eq!(changes(&mut events, &pid), [
        serde_json::json!({"changed":"project","pid":pid,"rev":fresh+1,"by":"window:one","job":false})
    ]);
}

#[test]
fn a_writer_is_stable_across_creation_and_aliases_but_not_shared_between_roots() {
    let root = tempfile::tempdir().unwrap();
    let ws = root.path().join("missing/workspace");
    let other = root.path().join("other");
    let pid = sp::new_id();
    let initial = writer_key(&ws, &pid).unwrap();
    with_project_lock(&ws, &pid, || {
        assert!(!ws.exists());
        Ok(())
    }).unwrap();
    save(&ws, &pid, &book("first")).unwrap();
    let dir = ws.join(&pid);
    let alias = dir.join("..");
    assert_eq!(initial, writer_key(&alias, &pid).unwrap());
    #[cfg(windows)]
    assert_eq!(initial, writer_key(&ws, &pid.to_ascii_uppercase()).unwrap());
    let (sent, received) = mpsc::channel();
    let (start, started) = mpsc::channel();
    let (finished, done) = mpsc::channel();
    std::thread::scope(|scope| {
        edit(&ws, &pid, |p| {
            scope.spawn(|| {
                save(&other, &pid, &book("other")).unwrap();
                sent.send(load(&other, &pid).unwrap()).unwrap();
            });
            assert_eq!(received.recv_timeout(Duration::from_secs(5)).unwrap().name, "other");
            scope.spawn(|| {
                start.send(()).unwrap();
                save(&alias, &pid, &book("last")).unwrap();
                finished.send(()).unwrap();
            });
            started.recv_timeout(Duration::from_secs(5)).unwrap();
            assert_eq!(done.recv_timeout(Duration::from_millis(50)), Err(mpsc::RecvTimeoutError::Timeout));
            *p = book("middle");
        }).unwrap();
        done.recv_timeout(Duration::from_secs(5)).unwrap();
    });
    assert_eq!(load(&ws, &pid).unwrap().name, "last");
    assert_eq!(project_revision_at(&dir).unwrap(), 3);
    assert_eq!(project_revision_at(&other.join(&pid)).unwrap(), 1);
}

#[test]
fn concurrent_open_edit_save_and_locked_operations_see_whole_pairs() {
    let root = tempfile::tempdir().unwrap();
    let ws = root.path();
    let pid = sp::new_id();
    let dir = ws.join(&pid);
    save(ws, &pid, &book("first")).unwrap();
    let barrier = Barrier::new(4);
    std::thread::scope(|scope| {
        scope.spawn(|| {
            barrier.wait();
            for n in 0..8 {
                save(ws, &pid, &book(&format!("save{n}"))).unwrap();
            }
        });
        scope.spawn(|| {
            barrier.wait();
            for n in 0..8 {
                edit(ws, &pid, |p| {
                    assert_eq!(p.name, p.dictionary[0].id);
                    *p = book(&format!("edit{n}"));
                }).unwrap();
            }
        });
        scope.spawn(|| {
            barrier.wait();
            for _ in 0..16 {
                with_project_lock(ws, &pid, || {
                    let [document, dictionary] = pair(&dir);
                    let thin: SpeechProject = serde_json::from_slice(&document).unwrap();
                    let entries: Vec<Entry> = serde_json::from_slice(&dictionary).unwrap();
                    assert_eq!(thin.name, entries[0].id);
                    assert!(!dir.join(PENDING).exists());
                    Ok(())
                }).unwrap();
            }
        });
        barrier.wait();
        for _ in 0..16 {
            let p = load(ws, &pid).unwrap();
            assert_eq!(p.name, p.dictionary[0].id);
        }
    });
    assert_eq!(project_revision_at(&dir).unwrap(), 17);
}

#[test]
fn inline_migration_and_explicit_clear_round_trip_through_packages() {
    let root = tempfile::tempdir().unwrap();
    let paths = SpeechPaths {
        repo_root: root.path().into(),
        workspace: root.path().join("workspace"),
        voices_dir: root.path().join("voices"),
        models_root: root.path().join("models"),
    };
    let ws = &paths.workspace;
    let pid = sp::new_id();
    let dir = ws.join(&pid);
    save(ws, &pid, &book("side")).unwrap();
    let legacy = book("legacy");
    fs::write(path(ws, &pid), serde_json::to_vec(&legacy).unwrap()).unwrap();
    let loaded = load(ws, &pid).unwrap();
    assert_eq!(loaded, legacy);
    save(ws, &pid, &loaded).unwrap();
    let round_trip = |expected: &SpeechProject| {
        let thin: SpeechProject = serde_json::from_slice(&fs::read(path(ws, &pid)).unwrap()).unwrap();
        assert!(thin.dictionary.is_empty());
        assert_eq!(&reopen(ws, &pid), expected);
        let (name, _) = package::pack(&paths, &pid, false).unwrap();
        let bytes = fs::read(dir.join("exports").join(name)).unwrap();
        let (copy, _) = package::unpack(&paths, &bytes).unwrap();
        assert_eq!(&load(ws, &copy).unwrap(), expected);
    };
    round_trip(&legacy);
    edit(ws, &pid, |p| p.dictionary.clear()).unwrap();
    let mut empty = legacy.clone();
    empty.dictionary.clear();
    round_trip(&empty);
    save(ws, &pid, &legacy).unwrap();
    save(ws, &pid, &empty).unwrap();
    round_trip(&empty);
}
