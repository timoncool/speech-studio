use std::{collections::BTreeMap, fs, path::Path, sync::mpsc, time::Duration};

use serde_json::{json, Value};

use super::{context::RequestContext, events, revisions};
use crate::AppState;

#[derive(Clone, Copy, Debug)]
enum Kind {
    Speech,
    Listening,
}

impl Kind {
    fn save(self, ws: &Path, pid: &str, name: &str, valid: bool) -> Result<(), String> {
        match self {
            Self::Speech => {
                let mut p = crate::speech::from_text(name, "Текст.", "Анна");
                if !valid {
                    p.settings.params.temperature = 9.0;
                }
                crate::speech::save(ws, pid, &p)
            }
            Self::Listening => {
                let mut p = crate::listening::ListenProject::new(name, "source.wav", "recording");
                if !valid {
                    p.source = "../outside.wav".into();
                }
                crate::listening::save(ws, pid, &p)
            }
        }
    }

    fn load(self, ws: &Path, pid: &str) -> Result<Value, String> {
        match self {
            Self::Speech => crate::speech::load(ws, pid).map(|p| serde_json::to_value(p).unwrap()),
            Self::Listening => crate::listening::load(ws, pid).map(|p| serde_json::to_value(p).unwrap()),
        }
    }
}

fn pid() -> String {
    crate::platform::ids::new_id()
}

#[tokio::test]
async fn startup_defers_committed_cleanup_to_the_live_owner_and_keeps_later_edits() {
    let root = tempfile::tempdir().unwrap();
    let state = AppState::new(root.path());
    let id = pid();
    let document = crate::speech::from_text("import", "Text.", "Reader");
    state.interrupt_test_import(&id, "committed", json!(document));
    let claims = state.workspace.join(".archive-claims");
    let before = contents(&claims);
    assert_eq!(before.len(), 1);
    let owner = crate::speech::archive_import::project_write_guard(&state.workspace, &id).unwrap();
    let mut restarted = AppState::new(root.path());
    restarted.voices_dir = root.path().join("testLibrary");
    restarted.recover_archive_imports();
    assert_eq!(contents(&claims), before);
    drop(owner);
    crate::speech::edit(&state.workspace, &id, |book| book.name = "edited".into()).unwrap();
    let file = state.workspace.join(&id).join("project.json");
    let saved = fs::read(&file).unwrap();
    for _ in 0..2 {
        restarted.recover_archive_imports();
        assert!(contents(&claims).is_empty());
        assert_eq!(fs::read(&file).unwrap(), saved);
        assert_eq!(Kind::Speech.load(&state.workspace, &id).unwrap()["name"], "edited");
        assert_eq!(revisions::revision_at(&state.workspace.join(&id)).unwrap(), 2);
    }
}

#[tokio::test]
async fn startup_retries_only_known_claims_when_the_library_returns() {
    for point in ["project-dir", "committed"] {
        let root = tempfile::tempdir().unwrap();
        let state = AppState::new(root.path());
        let id = pid();
        let ordinary = pid();
        Kind::Speech.save(&state.workspace, &ordinary, "ordinary", true).unwrap();
        let document = crate::speech::from_text("import", "Text.", "Reader");
        state.interrupt_test_import(&id, point, json!(document));
        let library = root.path().join("testLibrary");
        let offline = root.path().join("offline");
        fs::rename(&library, &offline).unwrap();
        let mut restarted = AppState::new(root.path());
        restarted.voices_dir = library.clone();
        restarted.recover_archive_imports();
        assert!(!library.exists());
        assert!(Kind::Speech.load(&state.workspace, &id).is_err());
        assert_eq!(Kind::Speech.load(&state.workspace, &ordinary).unwrap()["name"], "ordinary");
        fs::rename(offline, library).unwrap();
        for _ in 0..2 {
            restarted.recover_archive_imports();
            if point == "committed" {
                assert_eq!(Kind::Speech.load(&state.workspace, &id).unwrap()["name"], "import");
                assert_eq!(revisions::revision_at(&state.workspace.join(&id)).unwrap(), 1);
            } else {
                assert!(!state.workspace.join(&id).exists());
            }
        }
    }
}

#[tokio::test]
async fn import_decision_is_root_local_and_precedes_revision_or_restore() {
    let root = tempfile::tempdir().unwrap();
    let other = tempfile::tempdir().unwrap();
    let state = AppState::new(root.path());
    let ws = &state.workspace;
    let id = "recording";
    let dir = ws.join(id);
    let project = crate::listening::ListenProject::new("private title", "source.wav", "recording");
    state.interrupt_test_import(id, "project-dir", json!(project));
    Kind::Listening.save(other.path(), id, "ordinary", true).unwrap();
    assert_eq!(Kind::Listening.load(other.path(), id).unwrap()["name"], "ordinary");
    assert_eq!(super::journal::project_name_in(other.path(), id).as_deref(), Some("ordinary"));
    assert_eq!(super::journal::project_name_in(ws, id), None);
    let original = fs::read(dir.join("project.json")).unwrap();
    fs::remove_file(dir.join(".project.rev")).unwrap();
    for kind in [Kind::Speech, Kind::Listening] {
        assert_eq!(kind.load(ws, id).unwrap_err(), AppState::IMPORT_PENDING);
        assert_eq!(kind.save(ws, id, "overwrite", true).unwrap_err(), AppState::IMPORT_PENDING);
    }
    assert_eq!(crate::listening::source_path(ws, id, &project).unwrap_err(), AppState::IMPORT_PENDING);
    assert_eq!(revisions::revision_at(&dir).unwrap_err(), AppState::IMPORT_PENDING);
    assert_eq!(revisions::save_with_revision(&dir, || panic!()).unwrap_err(), AppState::IMPORT_PENDING);
    assert_eq!(AppState::delete_with_revision(&dir, || panic!()).unwrap_err(), AppState::IMPORT_PENDING);
    assert_eq!(AppState::restore_with_revision(&dir, || panic!()).unwrap_err(), AppState::IMPORT_PENDING);
    assert!(!dir.join(".project.rev").exists());
    assert!(!ws.join(".recording.deleted").exists());
    assert_eq!(fs::read(dir.join("project.json")).unwrap(), original);
    fs::write(dir.join(".project.rev"), b"1").unwrap();
    let mirror = root.path().join("testLibrary/.archive-claims");
    let receipt = fs::read_dir(mirror).unwrap().next().unwrap().unwrap().path();
    let held = receipt.with_extension("held");
    fs::rename(&receipt, &held).unwrap();
    let error = Kind::Listening.load(ws, id).unwrap_err();
    assert_ne!(error, AppState::IMPORT_PENDING);
    assert!(error.contains("claim"), "{error}");
    assert!(super::journal::project_name_in(ws, id).is_none());
    fs::rename(held, receipt).unwrap();

    let decision = fs::read_dir(ws.join(".archive-claims")).unwrap().next().unwrap().unwrap().path();
    std::thread::scope(|scope| {
        let (ready, waiting) = mpsc::channel();
        let (resume, release) = mpsc::channel();
        scope.spawn(move || {
            assert_eq!(Kind::Listening.load(ws, id).unwrap_err(), AppState::IMPORT_PENDING);
            ready.send(()).unwrap();
            release.recv_timeout(Duration::from_secs(10)).unwrap();
            assert_eq!(Kind::Listening.load(ws, id).unwrap()["name"], "private title");
            assert!(crate::listening::source_path(ws, id, &project).unwrap().is_file());
            assert_eq!(super::journal::project_name_in(ws, id).as_deref(), Some("private title"));
        });
        waiting.recv_timeout(Duration::from_secs(10)).unwrap();
        fs::rename(&decision, decision.with_extension("committed")).unwrap();
        resume.send(()).unwrap();
    });
    assert_eq!(revisions::revision_at(&dir).unwrap(), 1);
    Kind::Listening.save(ws, id, "published", true).unwrap();
    assert_eq!(revisions::revision_at(&dir).unwrap(), 2);
}

#[test]
fn competing_import_reservation_precedes_both_writers_without_blocking_reads() {
    let root = tempfile::tempdir().unwrap();
    let ws = root.path();
    let id = "book";
    Kind::Speech.save(ws, id, "original", true).unwrap();
    let before = contents(&ws.join(id));
    let reservation = crate::speech::archive_import::project_write_guard(ws, id).unwrap();
    std::thread::scope(|scope| {
        scope.spawn(|| {
            assert_eq!(Kind::Speech.load(ws, id).unwrap()["name"], "original");
            for kind in [Kind::Speech, Kind::Listening] {
                let error = kind.save(ws, id, "competing", true).unwrap_err();
                assert!(error.contains("import busy"), "{error}");
            }
        });
    });
    assert_eq!(contents(&ws.join(id)), before);
    drop(reservation);
    Kind::Speech.save(ws, id, "saved", true).unwrap();
    assert_eq!(Kind::Speech.load(ws, id).unwrap()["name"], "saved");
}

#[test]
fn legacy_read_only_projects_need_no_import_or_revision_files() {
    for kind in [Kind::Speech, Kind::Listening] {
        let root = tempfile::tempdir().unwrap();
        let ws = root.path();
        let dir = ws.join("legacy");
        fs::create_dir(&dir).unwrap();
        let document = match kind {
            Kind::Speech => json!(crate::speech::from_text("legacy", "Text.", "Narrator")),
            Kind::Listening => json!(crate::listening::ListenProject::new("legacy", "source.wav", "recording")),
        };
        let file = dir.join("project.json");
        fs::write(&file, document.to_string()).unwrap();
        let permissions = fs::metadata(&file).unwrap().permissions();
        let mut readonly = permissions.clone();
        readonly.set_readonly(true);
        fs::set_permissions(&file, readonly).unwrap();
        let before = contents(&dir);
        assert_eq!(kind.load(ws, "legacy").unwrap()["name"], "legacy");
        assert_eq!(super::journal::project_name_in(ws, "legacy").as_deref(), Some("legacy"));
        assert_eq!(revisions::revision_at(&dir).unwrap(), 0);
        assert_eq!(contents(&dir), before);
        assert_eq!(fs::read_dir(ws).unwrap().count(), 1);
        fs::set_permissions(file, permissions).unwrap();
    }
}

fn changes(rx: &mut tokio::sync::broadcast::Receiver<String>, pid: &str) -> Vec<Value> {
    let mut found = Vec::new();
    loop {
        match rx.try_recv() {
            Ok(text) => {
                let event: Value = serde_json::from_str(&text).unwrap();
                if event["pid"] == pid {
                    found.push(event);
                }
            }
            Err(tokio::sync::broadcast::error::TryRecvError::Lagged(_)) => continue,
            Err(tokio::sync::broadcast::error::TryRecvError::Empty) => break,
            Err(e) => panic!("{e}"),
        }
    }
    found
}

fn contents(dir: &Path) -> BTreeMap<String, Vec<u8>> {
    fs::read_dir(dir).unwrap().map(|entry| {
        let entry = entry.unwrap();
        (entry.file_name().into_string().unwrap(), fs::read(entry.path()).unwrap())
    }).collect()
}

fn saved_project(kind: Kind, ws: &Path, id: &str) -> BTreeMap<String, Vec<u8>> {
    kind.save(ws, id, "original", true).unwrap();
    let dir = ws.join(id);
    if matches!(kind, Kind::Listening) {
        let wav = b"RIFF\x26\0\0\0WAVEfmt \x10\0\0\0\x01\0\x01\0\x40\x1f\0\0\x80\x3e\0\0\x02\0\x10\0data\x02\0\0\0\x01\0";
        fs::write(dir.join("source.wav"), wav).unwrap();
    }
    fs::write(dir.join("keep"), b"unrelated").unwrap();
    assert_eq!(kind.load(ws, id).unwrap()["name"], "original");
    assert_eq!(revisions::revision_at(&dir).unwrap(), 1);
    contents(&dir)
}

async fn refused_save(kind: Kind, ws: &Path, id: &str, base: Option<u64>) {
    let mut rx = events::subscribe();
    let mut request = RequestContext::new("window:late".into(), base);
    if let Some(rev) = base {
        request = request.document(rev, true);
    }
    let outcome = request.outcome();
    let error = request.run(async { kind.save(ws, id, "late", true) }).await.unwrap_err();
    assert!(error.starts_with(revisions::PROJECT_CHANGED), "{error}");
    assert!(outcome.conflicted());
    assert_eq!(outcome.saved_revision(), None);
    assert!(changes(&mut rx, id).is_empty());
}

fn with_late_writer(kind: Kind, ws: &Path, id: &str, exercise: impl FnOnce(&dyn Fn())) {
    const WAIT: Duration = Duration::from_secs(5);
    let runtime = tokio::runtime::Handle::current();
    let (start, attempts) = mpsc::channel();
    let (finished, done) = mpsc::channel();
    std::thread::scope(|scope| {
        scope.spawn(move || loop {
            match attempts.recv_timeout(WAIT) {
                Ok(()) => runtime.block_on(refused_save(kind, ws, id, None)),
                Err(mpsc::RecvTimeoutError::Disconnected) => break,
                Err(error) => panic!("{error}"),
            }
            finished.send(()).unwrap();
        });
        exercise(&move || {
            start.send(()).unwrap();
            done.recv_timeout(WAIT).unwrap();
        });
    });
}

#[tokio::test]
async fn editor_puts_in_flight_across_delete_and_restore_leave_list_and_get_consistent() {
    use axum::body::{to_bytes, Body};
    use axum::http::{Request, StatusCode};
    use tower::ServiceExt;

    let request = |method: &str, path: &str, body| {
        Request::builder().method(method).uri(path)
            .header("host", "127.0.0.1:8797")
            .header("content-type", "application/json")
            .header("x-speech-window", "editor")
            .body(body).unwrap()
    };
    async fn decode(response: axum::response::Response) -> Value {
        let bytes = to_bytes(response.into_body(), usize::MAX).await.unwrap();
        serde_json::from_slice(&bytes).unwrap()
    }

    for kind in [Kind::Speech, Kind::Listening] {
        let root = tempfile::tempdir().unwrap();
        let state = AppState::new(root.path());
        let id = pid();
        let dir = state.workspace.join(&id);
        let mut original = saved_project(kind, &state.workspace, &id);
        let mut edits = kind.load(&state.workspace, &id).unwrap();
        edits["name"] = json!("late");
        let app = state.router_with_test_bin();
        let path = format!("/projects/{id}");
        let editor = match kind {
            Kind::Speech => path.clone(),
            Kind::Listening => format!("/listen/{id}"),
        };
        let send = |method: &str, uri: &str| app.clone().oneshot(request(method, uri, Body::empty()));
        // Body extraction starts after the middleware observes the revision. Neither
        // PUT supplies a client revision, so only that observation fences the restore.
        let pause_put = || {
            let (started, ready) = tokio::sync::oneshot::channel();
            let (resume, release) = tokio::sync::oneshot::channel();
            let data = edits.to_string();
            let body = Body::from_stream(futures_util::stream::once(async move {
                started.send(()).unwrap();
                release.await.unwrap();
                Ok::<_, std::io::Error>(data)
            }));
            let result = tokio::spawn(app.clone().oneshot(request("PUT", &editor, body)));
            (ready, resume, result)
        };
        let (first, resume_deleted, deleted) = pause_put();
        let (second, resume_restored, restored) = pause_put();
        first.await.unwrap();
        second.await.unwrap();
        assert_eq!(send("DELETE", &path).await.unwrap().status(), StatusCode::OK);
        resume_deleted.send(()).unwrap();
        let rejected = deleted.await.unwrap().unwrap();
        assert_eq!(rejected.status(), StatusCode::CONFLICT, "{kind:?}");
        assert_eq!(decode(rejected).await["error"], "project_changed");
        assert!(!dir.try_exists().unwrap());
        assert_eq!(contents(&dir.with_extension("bin")), original);
        assert_eq!(decode(send("GET", "/projects").await.unwrap()).await, json!({"projects":[]}));

        let (restore, list, get) = tokio::join!(
            send("POST", &format!("{path}/restore")),
            send("GET", "/projects"),
            send("GET", &editor),
        );
        let restore = restore.unwrap();
        assert_eq!(restore.status(), StatusCode::OK);
        assert_eq!(restore.headers()["x-project-rev"], "2");
        resume_restored.send(()).unwrap();
        let rejected = restored.await.unwrap().unwrap();
        assert_eq!(rejected.status(), StatusCode::CONFLICT, "{kind:?}");
        assert_eq!(decode(rejected).await["error"], "project_changed");
        original.insert(".project.rev".into(), b"2".to_vec());
        assert_eq!(contents(&dir), original);

        let fresh = send("GET", &editor).await.unwrap();
        assert_eq!(fresh.status(), StatusCode::OK);
        assert_eq!(fresh.headers()["x-project-rev"], "2");
        let document = decode(fresh).await;
        assert_eq!(document["name"], "original");
        let cards = decode(send("GET", "/projects").await.unwrap()).await;
        assert!(cards.get("errors").is_none());
        assert_eq!(cards["projects"].as_array().unwrap().len(), 1);
        let card = &cards["projects"][0];
        assert_eq!(card["pid"], id);
        assert_eq!(card["kind"], document["kind"]);
        assert_eq!(card["name"], document["name"]);
        let during = decode(list.unwrap()).await;
        assert!(during == json!({"projects":[]}) || during == cards, "{during}");
        let during = get.unwrap();
        if during.status() == StatusCode::OK {
            assert_eq!(during.headers()["x-project-rev"], "2");
            assert_eq!(decode(during).await, document);
        } else {
            assert_eq!(during.status(), StatusCode::CONFLICT);
            assert_eq!(decode(during).await["error"], "project_changed");
        }
    }
}

#[tokio::test]
async fn late_storage_writes_leave_the_destination_free_for_explicit_restore_and_retry() {
    for kind in [Kind::Speech, Kind::Listening] {
        let root = tempfile::tempdir().unwrap();
        let ws = root.path().join("workspace");
        let bin = tempfile::tempdir_in(root.path()).unwrap();
        let id = pid();
        let dir = ws.join(&id);
        let item = bin.path().join(&id);
        let floor = ws.join(".deleted-revisions.json");
        let mut original = saved_project(kind, &ws, &id);
        let mut moves = 0;
        with_late_writer(kind, &ws, &id, |attempt| {
            AppState::delete_with_revision(&dir, || {
                let protected = fs::read(&floor).unwrap();
                attempt();
                assert_eq!(contents(&dir), original);
                fs::rename(&dir, &item).unwrap();
                attempt();
                assert!(!dir.try_exists().unwrap());
                assert_eq!(fs::read(&floor).unwrap(), protected);
                Ok(())
            }).unwrap();
            let protected = contents(&ws);
            assert_eq!(protected.len(), 1);
            assert!(protected.contains_key(".deleted-revisions.json"));
            attempt();
            assert_eq!(contents(&ws), protected);
            assert_eq!(contents(&item), original);
            let failure = AppState::restore_with_revision_checked(&dir, || Err("bin unavailable".into())).unwrap_err();
            assert_eq!(failure.to_string(), "bin unavailable");
            revisions::forget(&dir);
            attempt();
            assert_eq!(contents(&ws), protected);
            assert_eq!(contents(&item), original);
            AppState::restore_with_revision_checked(&dir, || {
                attempt();
                assert_eq!(contents(&ws), protected);
                moves += 1;
                fs::rename(&item, &dir).unwrap();
                attempt();
                assert_eq!(contents(&dir), original);
                assert_eq!(fs::read(&floor).unwrap(), protected[".deleted-revisions.json"]);
                Ok(())
            }).unwrap();
        });
        assert_eq!(moves, 1);
        assert!(!floor.try_exists().unwrap());
        let restored = revisions::revision_at(&dir).unwrap();
        assert!(restored > 1);
        original.insert(".project.rev".into(), restored.to_string().into_bytes());
        assert_eq!(contents(&dir), original);
        let second = AppState::restore_with_revision_checked(&dir, || panic!("second move")).unwrap_err();
        assert!(second.is_already_exists());
        refused_save(kind, &ws, &id, Some(1)).await;
        assert_eq!(contents(&dir), original);
        assert_eq!(revisions::revision_at(&dir).unwrap(), restored);

        let mut rx = events::subscribe();
        let fresh = RequestContext::new("window:fresh".into(), Some(restored)).document(restored, true);
        let outcome = fresh.outcome();
        fresh.run(async { kind.save(&ws, &id, "fresh", true) }).await.unwrap();
        assert_eq!(outcome.saved_revision(), Some(restored + 1));
        assert!(!outcome.conflicted());
        assert_eq!(changes(&mut rx, &id), [
            json!({"changed":"project", "pid":id, "rev":restored + 1, "by":"window:fresh", "job":false})
        ]);
        assert_eq!(kind.load(&ws, &id).unwrap()["name"], "fresh");
        original.insert("project.json".into(), fs::read(dir.join("project.json")).unwrap());
        original.insert(".project.rev".into(), (restored + 1).to_string().into_bytes());
        assert_eq!(contents(&dir), original);
    }
}

#[tokio::test]
async fn real_storage_writes_cannot_open_an_immediate_put_back_or_a_replacement() {
    for kind in [Kind::Speech, Kind::Listening] {
        for replacement in [false, true] {
            let root = tempfile::tempdir().unwrap();
            let ws = root.path().join("workspace");
            let id = pid();
            let dir = ws.join(&id);
            let item = root.path().join("bin");
            let floor = ws.join(".deleted-revisions.json");
            let mut original = saved_project(kind, &ws, &id);
            with_late_writer(kind, &ws, &id, |attempt| {
                let error = AppState::delete_with_revision(&dir, || {
                    fs::rename(&dir, &item).unwrap();
                    if replacement {
                        fs::create_dir(&dir).unwrap();
                        for (name, bytes) in &original {
                            fs::write(dir.join(name), bytes).unwrap();
                        }
                    } else {
                        fs::rename(&item, &dir).unwrap();
                    }
                    attempt();
                    assert_eq!(contents(&dir), original);
                    if replacement { Err("failed after move".into()) } else { Ok(()) }
                }).unwrap_err();
                assert!(error.contains(if replacement { "failed after move" } else { "project was not deleted" }));
                let protected = fs::read(&floor).unwrap();
                revisions::forget(&dir);
                attempt();
                assert!(revisions::revision_at(&dir).unwrap_err().starts_with(revisions::PROJECT_CHANGED));
                assert_eq!(fs::read(&floor).unwrap(), protected);
                assert_eq!(contents(&dir), original);
            });
            AppState::restore_with_revision_checked(&dir, || panic!("already returned")).unwrap();
            assert_eq!(revisions::revision_at(&dir).unwrap(), 2);
            assert!(!floor.try_exists().unwrap());
            original.insert(".project.rev".into(), b"2".to_vec());
            assert_eq!(contents(&dir), original);
        }
    }
}

#[test]
fn only_valid_models_and_ids_can_create_a_new_workspace() {
    for kind in [Kind::Speech, Kind::Listening] {
        let root = tempfile::tempdir().unwrap();
        let ws = root.path().join("new/workspace");
        assert!(kind.save(&ws, "a", "invalid", false).is_err());
        for invalid in ["", "nested/id", "../other", &"x".repeat(41)] {
            assert!(kind.save(&ws, invalid, "invalid", true).unwrap_err().contains("bad project id"));
        }
        assert!(!ws.try_exists().unwrap());
        kind.save(&ws, "a", "first", true).unwrap();
        assert_first_revision_files(&ws.join("a"));
    }
}

#[tokio::test]
async fn rejected_first_writes_leave_legacy_metadata_and_the_destination_untouched() {
    for kind in [Kind::Speech, Kind::Listening] {
        let root = tempfile::tempdir().unwrap();
        let ws = root.path();
        let id = pid();
        let dir = ws.join(&id);
        let legacy = ws.join(format!(".{id}.rev"));
        let deleted = ws.join(format!(".{id}.deleted"));
        fs::write(ws.join("keep"), b"unrelated").unwrap();
        fs::write(&deleted, b"0").unwrap();
        let before = contents(ws);
        refused_save(kind, ws, &id, None).await;
        assert_eq!(contents(ws), before);
        fs::remove_file(deleted).unwrap();
        for value in ["broken", "9007199254740991"] {
            fs::write(&legacy, value).unwrap();
            let before = contents(ws);
            let mut rx = events::subscribe();
            let request = RequestContext::new("window:first".into(), None);
            let outcome = request.outcome();
            assert!(request.run(async { kind.save(ws, &id, "first", true) }).await.is_err());
            assert!(!outcome.conflicted());
            assert_eq!(outcome.saved_revision(), None);
            assert!(changes(&mut rx, &id).is_empty());
            assert_eq!(contents(ws), before);
        }
        revisions::forget(&dir);
        fs::write(&legacy, b"4").unwrap();
        let before = contents(ws);
        refused_save(kind, ws, &id, Some(5)).await;
        refused_save(kind, ws, &id, Some(3)).await;
        assert_eq!(contents(ws), before);
        kind.save(ws, &id, "first", true).unwrap();
        assert_eq!(fs::read(dir.join(".project.rev")).unwrap(), b"5");
        assert!(!legacy.try_exists().unwrap());
        assert_eq!(fs::read(ws.join("keep")).unwrap(), b"unrelated");
    }
}

#[tokio::test]
async fn a_failed_first_writer_allows_a_real_retry_at_revision_zero() {
    for kind in [Kind::Speech, Kind::Listening] {
        let root = tempfile::tempdir().unwrap();
        let ws = root.path();
        let id = pid();
        let dir = ws.join(&id);
        let mut rx = events::subscribe();
        let error = revisions::save_with_revision(&dir, || {
            assert_eq!(fs::read(dir.join(".project.rev")).unwrap(), b"1");
            Err("disk full".into())
        }).unwrap_err();
        assert_eq!(error, "disk full");
        assert!(contents(&dir).is_empty());
        assert_eq!(revisions::revision_at(&dir).unwrap(), 0);
        assert!(changes(&mut rx, &id).is_empty());
        let retry = RequestContext::new("window:retry".into(), Some(0)).document(0, true);
        let outcome = retry.outcome();
        retry.run(async { kind.save(ws, &id, "retry", true) }).await.unwrap();
        assert_eq!(outcome.saved_revision(), Some(1));
        assert!(!outcome.conflicted());
        assert_eq!(changes(&mut rx, &id).len(), 1);
        assert_first_revision_files(&dir);
    }
}

#[test]
fn invalid_models_are_refused_before_creating_a_directory_or_revision() {
    let root = tempfile::tempdir().unwrap();
    let mut rx = events::subscribe();
    for kind in [Kind::Speech, Kind::Listening] {
        let id = pid();
        assert!(kind.save(root.path(), &id, "invalid", false).is_err());
        assert!(!root.path().join(&id).exists());
        assert_eq!(revisions::revision(&id), 0);
        assert!(changes(&mut rx, &id).is_empty());
    }
}

#[test]
fn legacy_loads_deserialize_without_applying_save_validation() {
    let root = tempfile::tempdir().unwrap();
    for (kind, value) in [
        (
            Kind::Speech,
            json!({"kind":"speech", "name":"legacy", "settings":{"params":{"temperature":9.0}}}),
        ),
        (Kind::Listening, json!({"kind":"listening", "name":"legacy", "source":"../old.wav"})),
    ] {
        let id = pid();
        let file = root.path().join(&id).join("project.json");
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        let bytes = serde_json::to_vec(&value).unwrap();
        fs::write(&file, &bytes).unwrap();
        assert_eq!(kind.load(root.path(), &id).unwrap()["name"], "legacy");
        let save = match kind {
            Kind::Speech => crate::speech::save(root.path(), &id, &crate::speech::load(root.path(), &id).unwrap()),
            Kind::Listening => crate::listening::save(root.path(), &id, &crate::listening::load(root.path(), &id).unwrap()),
        };
        assert!(save.is_err());
        assert_eq!(fs::read(&file).unwrap(), bytes);
        assert_eq!(revisions::revision(&id), 0);
    }
}

fn assert_first_revision_files(dir: &Path) {
    let mut names = Vec::new();
    for entry in fs::read_dir(dir).unwrap() {
        let entry = entry.unwrap();
        assert!(entry.file_type().unwrap().is_file(), "{}", entry.path().display());
        names.push(entry.file_name().into_string().unwrap());
    }
    names.sort();
    assert_eq!(names, [".project.rev", "project.json"]);
    assert_eq!(fs::read(dir.join(".project.rev")).unwrap(), b"1");
}

#[tokio::test]
async fn successful_saves_publish_once_with_actor_revision_and_persisted_content() {
    let root = tempfile::tempdir().unwrap();
    for kind in [Kind::Speech, Kind::Listening] {
        let id = pid();
        let mut rx = events::subscribe();
        let request = RequestContext::new("window:storage-test".into(), Some(0));
        let outcome = request.outcome();
        request
            .run(async {
                kind.save(root.path(), &id, "Сохранено", true).unwrap();
            })
            .await;
        assert_eq!(kind.load(root.path(), &id).unwrap()["name"], "Сохранено");
        assert_eq!(revisions::revision(&id), 1);
        assert_eq!(outcome.saved_revision(), Some(1));
        assert!(!outcome.conflicted());
        assert_eq!(
            changes(&mut rx, &id),
            [json!({"changed":"project", "pid":id, "rev":1, "by":"window:storage-test", "job":false})]
        );
        let dir = root.path().join(&id);
        assert_first_revision_files(&dir);
        let expected = match kind {
            Kind::Speech => serde_json::to_string_pretty(&crate::speech::load(root.path(), &id).unwrap()).unwrap(),
            Kind::Listening => serde_json::to_string_pretty(&crate::listening::load(root.path(), &id).unwrap()).unwrap(),
        };
        assert_eq!(fs::read_to_string(dir.join("project.json")).unwrap(), expected);
    }
}

#[tokio::test]
async fn reopening_and_renaming_preserves_project_identity_and_rejects_stale_writes() {
    use crate::{listening, speech};

    for kind in [Kind::Speech, Kind::Listening] {
        let root = tempfile::tempdir().unwrap();
        let ws = root.path();
        let id = pid();
        let other = pid();
        assert_ne!(id, other);
        assert_saved_at(ws, &other, 0, || kind.save(ws, &other, "Сосед", true)).await;
        let other_dir = ws.join(&other);
        let untouched = contents(&other_dir);
        let mut other_events = events::subscribe();

        let dir = ws.join(&id);
        match kind {
            Kind::Speech => {
                let original = speech::from_text("Книга", "Рассвет.", "Анна");
                let chapter = &original.chapters[0];
                let block = &chapter.blocks[0];
                assert!(!chapter.id.is_empty() && !block.id.is_empty());
                assert_saved_at(ws, &id, 0, || speech::save(ws, &id, &original)).await;

                let mut edited = speech::load(ws, &id).unwrap();
                assert_eq!(edited.name, "Книга");
                edited.name = "Новое издание".into();
                assert_saved_at(ws, &id, 1, || speech::save(ws, &id, &edited)).await;

                let reopened = speech::load(ws, &id).unwrap();
                assert_eq!(reopened.name, "Новое издание");
                assert_eq!(reopened.chapters[0].id, chapter.id);
                assert_eq!(reopened.chapters[0].blocks[0].id, block.id);
                assert_eq!(reopened.chapters[0].blocks[0].text, "Рассвет.");
                assert_conflict_at(ws, &id, 1, || speech::save(ws, &id, &original)).await;
            }
            Kind::Listening => {
                let mut original = listening::ListenProject::new("Запись", "interview.wav", "recording");
                original.lines.push(listening::Line {
                    id: pid(),
                    start: 0.25,
                    end: 1.75,
                    text: "Доброе утро.".into(),
                    ..Default::default()
                });
                assert_saved_at(ws, &id, 0, || listening::save(ws, &id, &original)).await;

                let mut edited = listening::load(ws, &id).unwrap();
                assert_eq!(edited.name, "Запись");
                edited.name = "Интервью".into();
                assert_saved_at(ws, &id, 1, || listening::save(ws, &id, &edited)).await;

                let reopened = listening::load(ws, &id).unwrap();
                assert_eq!(reopened.name, "Интервью");
                assert_eq!(reopened.source, "interview.wav");
                assert_eq!(reopened.lines, original.lines);
                assert_conflict_at(ws, &id, 1, || listening::save(ws, &id, &original)).await;
            }
        }
        assert_conflict_at(ws, &id, 0, || kind.save(ws, &id, "Замена", true)).await;
        assert_eq!(revisions::revision_at(&dir).unwrap(), 2);
        assert_eq!(fs::read(dir.join(".project.rev")).unwrap(), b"2");
        assert_eq!(contents(&other_dir), untouched);
        assert_eq!(revisions::revision_at(&other_dir).unwrap(), 1);
        assert!(changes(&mut other_events, &other).is_empty());
    }
}

async fn assert_saved_at(ws: &Path, id: &str, base: u64, save: impl FnOnce() -> Result<(), String>) {
    let mut rx = events::subscribe();
    let request = RequestContext::new("window:reopen".into(), Some(base));
    let outcome = request.outcome();
    request.run(async { save() }).await.unwrap();
    let rev = base + 1;
    assert_eq!(outcome.saved_revision(), Some(rev));
    assert!(!outcome.conflicted());
    assert_eq!(changes(&mut rx, id), [
        json!({"changed":"project", "pid":id, "rev":rev, "by":"window:reopen", "job":false})
    ]);
    let dir = ws.join(id);
    assert_eq!(revisions::revision_at(&dir).unwrap(), rev);
    assert_eq!(fs::read_to_string(dir.join(".project.rev")).unwrap(), rev.to_string());
    assert!(!dir.join("save.pending").try_exists().unwrap());
}

async fn assert_conflict_at(ws: &Path, id: &str, base: u64, save: impl FnOnce() -> Result<(), String>) {
    let dir = ws.join(id);
    let before = contents(&dir);
    let mut rx = events::subscribe();
    let request = RequestContext::new("window:reopen".into(), Some(base));
    let outcome = request.outcome();
    let error = request.run(async { save() }).await.unwrap_err();
    assert!(error.starts_with(revisions::PROJECT_CHANGED), "{error}");
    assert!(outcome.conflicted());
    assert_eq!(outcome.saved_revision(), None);
    assert!(changes(&mut rx, id).is_empty());
    assert_eq!(contents(&dir), before);
}

#[tokio::test]
async fn lifecycle_never_grants_same_author_undo_over_a_newer_revision() {
    let root = tempfile::tempdir().unwrap();
    let id = pid();
    let ws = root.path();
    let dir = ws.join(&id);
    let bin = dir.with_extension("bin");
    saved_project(Kind::Speech, ws, &id);
    let window = || RequestContext::new("window:one".into(), Some(1)).document(1, true);
    window().run(async { Kind::Speech.save(ws, &id, "new", true) }).await.unwrap();
    let before = contents(&dir);
    let stale = window();
    let outcome = stale.outcome();
    let error = stale.run(async {
        AppState::delete_with_revision(&dir, || panic!("stale delete reached bin"))
    }).await.unwrap_err();
    assert!(error.starts_with(revisions::PROJECT_CHANGED) && outcome.conflicted());
    assert_eq!(contents(&dir), before);
    AppState::delete_with_revision(&dir, || fs::rename(&dir, &bin).map_err(|e| e.to_string())).unwrap();
    let error = window().run(async {
        AppState::restore_with_revision(&dir, || panic!("stale restore reached bin"))
    }).await.unwrap_err();
    assert!(error.starts_with(revisions::PROJECT_CHANGED));
    assert!(!dir.exists());
    assert_eq!(contents(&bin), before);
}

#[tokio::test]
async fn revision_conflicts_keep_the_saved_bytes_and_emit_no_second_change() {
    let root = tempfile::tempdir().unwrap();
    for kind in [Kind::Speech, Kind::Listening] {
        let id = pid();
        RequestContext::new("agent".into(), None)
            .run(async {
                kind.save(root.path(), &id, "first", true).unwrap();
            })
            .await;
        let file = root.path().join(&id).join("project.json");
        let before = fs::read(&file).unwrap();
        let mut rx = events::subscribe();
        let request = RequestContext::new("window".into(), Some(0));
        let outcome = request.outcome();
        let error = request
            .run(async { kind.save(root.path(), &id, "overwrite", true) })
            .await
            .unwrap_err();
        assert!(error.starts_with(revisions::PROJECT_CHANGED));
        assert!(outcome.conflicted());
        assert_eq!(outcome.saved_revision(), None);
        assert_eq!(fs::read(file).unwrap(), before);
        assert_eq!(revisions::revision(&id), 1);
        assert!(changes(&mut rx, &id).is_empty());
        assert_first_revision_files(&root.path().join(&id));
    }
}

#[tokio::test]
async fn failed_writers_keep_the_previous_revision_outcome_and_destination() {
    let root = tempfile::tempdir().unwrap();
    for kind in [Kind::Speech, Kind::Listening] {
        let id = pid();
        let dir = root.path().join(&id);
        let dest = dir.join("project.json");
        fs::create_dir_all(&dir).unwrap();
        match kind {
            Kind::Speech => {
                fs::write(&dest, b"previous project bytes").unwrap();
                fs::create_dir(dir.join("project.json.tmp")).unwrap();
            }
            Kind::Listening => {
                fs::create_dir(&dest).unwrap();
                fs::write(dest.join("keep"), b"destination marker").unwrap();
            }
        }
        let mut rx = events::subscribe();
        let request = RequestContext::new("window".into(), None);
        let outcome = request.outcome();
        assert!(request.run(async { kind.save(root.path(), &id, "fails", true) }).await.is_err());
        assert_eq!(revisions::revision(&id), 0);
        assert_eq!(outcome.saved_revision(), None);
        assert!(!outcome.conflicted());
        assert!(changes(&mut rx, &id).is_empty());
        match kind {
            Kind::Speech => assert_eq!(fs::read(&dest).unwrap(), b"previous project bytes"),
            Kind::Listening => {
                assert_eq!(fs::read(dest.join("keep")).unwrap(), b"destination marker");
                assert_eq!(fs::read_dir(&dir).unwrap().count(), 1, "atomic writer cleans up its staging file");
            }
        }
    }
}

#[test]
fn parent_directory_errors_do_not_write_or_advance_a_revision() {
    let root = tempfile::tempdir().unwrap();
    let ws = root.path().join("workspace");
    fs::write(&ws, b"a file blocks workspace creation").unwrap();
    for kind in [Kind::Speech, Kind::Listening] {
        let id = pid();
        let err = kind.save(&ws, &id, "fails", true).unwrap_err();
        assert!(err.starts_with(&format!("{}:", ws.join(&id).display())));
        assert_eq!(revisions::revision(&id), 0);
    }
    assert_eq!(fs::read(ws).unwrap(), b"a file blocks workspace creation");
}

#[test]
fn readers_keep_path_details_for_io_encoding_and_field_type_errors() {
    let root = tempfile::tempdir().unwrap();
    for kind in [Kind::Speech, Kind::Listening] {
        let id = pid();
        let file = root.path().join(&id).join("project.json");
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::create_dir(&file).unwrap();
        assert!(kind
            .load(root.path(), &id)
            .unwrap_err()
            .starts_with(&format!("{}:", file.display())));
        fs::remove_dir(&file).unwrap();
        for bytes in [
            vec![0xff],
            format!(
                "{{\"kind\":\"{}\",\"created\":[]}}",
                match kind {
                    Kind::Speech => "speech",
                    Kind::Listening => "listening",
                }
            )
            .into_bytes(),
        ] {
            fs::write(&file, &bytes).unwrap();
            assert!(kind
                .load(root.path(), &id)
                .unwrap_err()
                .starts_with(&format!("{}:", file.display())));
            assert_eq!(fs::read(&file).unwrap(), bytes);
        }
    }
}

#[test]
fn speech_edits_still_serialize_read_modify_write_and_return_the_change_result() {
    let root = tempfile::tempdir().unwrap();
    let id = pid();
    let project = crate::speech::SpeechProject {
        created: 100,
        ..Default::default()
    };
    crate::speech::save(root.path(), &id, &project).unwrap();
    let barrier = std::sync::Barrier::new(4);
    std::thread::scope(|scope| {
        let mut workers = Vec::new();
        for _ in 0..4 {
            workers.push(scope.spawn(|| {
                barrier.wait();
                (0..10)
                    .map(|_| {
                        crate::speech::edit(root.path(), &id, |p| {
                            let before = p.created;
                            p.created += 1;
                            before
                        })
                        .unwrap()
                    })
                    .collect::<Vec<_>>()
            }));
        }
        let mut old: Vec<_> = workers.into_iter().flat_map(|w| w.join().unwrap()).collect();
        old.sort();
        assert_eq!(old, (100..140).collect::<Vec<_>>());
    });
    assert_eq!(crate::speech::load(root.path(), &id).unwrap().created, 140);
    assert_eq!(revisions::revision(&id), 41);
}

#[test]
fn an_invalid_speech_edit_keeps_the_file_and_returns_a_save_error() {
    let root = tempfile::tempdir().unwrap();
    let id = pid();
    Kind::Speech.save(root.path(), &id, "before", true).unwrap();
    let file = root.path().join(&id).join("project.json");
    let before = fs::read(&file).unwrap();
    let result = crate::speech::edit(root.path(), &id, |p| {
        p.kind = "other".into();
        37
    });
    assert_eq!(result.unwrap_err(), "this is a other project, not a speech one");
    assert_eq!(fs::read(file).unwrap(), before);
    assert_eq!(revisions::revision(&id), 1);
}

#[tokio::test]
async fn saves_in_real_jobs_keep_inherited_authorship_and_job_events() {
    let root = tempfile::tempdir().unwrap();
    let queue = crate::jobs::JobQueue::new();
    for kind in [Kind::Speech, Kind::Listening] {
        let id = pid();
        let owned_id = id.clone();
        let ws = root.path().to_path_buf();
        let mut rx = events::subscribe();
        let (_, done) = RequestContext::new("window:job-storage".into(), Some(999))
            .run(queue.enqueue_awaitable(
                crate::jobs::JobMeta::new(crate::jobs::JobKind::Synth, None),
                Box::new(move |_| {
                    kind.save(&ws, &owned_id, "from job", true)?;
                    Ok(json!({}))
                }),
            ))
            .await
            .unwrap();
        tokio::time::timeout(std::time::Duration::from_secs(5), done)
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        assert_eq!(
            changes(&mut rx, &id),
            [json!({"changed":"project", "pid":id, "rev":1, "by":"window:job-storage", "job":true})]
        );
        assert_eq!(kind.load(root.path(), &id).unwrap()["name"], "from job");
    }
}
