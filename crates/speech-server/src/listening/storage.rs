//! Listening project persistence and file availability, outside the project model.

use super::project::{ListenProject, KIND};
use serde_json::Value;
use std::path::{Path, PathBuf};

pub fn project_dir(workspace: &Path, pid: &str) -> PathBuf {
    workspace.join(pid)
}

pub fn load(workspace: &Path, pid: &str) -> Result<ListenProject, String> {
    crate::AppState::check_import(workspace, pid)?;
    let p = crate::platform::workspace::project_file(workspace, pid);
    #[cfg(test)]
    crate::AppState::count_project_read(&p);
    let text = std::fs::read_to_string(&p).map_err(|e| {
        if e.kind() == std::io::ErrorKind::NotFound {
            t!("project-missing", pid = pid.to_string())
        } else {
            format!("{}: {e}", p.display())
        }
    })?;
    crate::AppState::check_import(workspace, pid)?;
    let v: Value = serde_json::from_str(&text).map_err(|e| format!("{}: {e}", p.display()))?;
    if v.get("kind").and_then(Value::as_str) != Some(KIND) {
        return Err(format!("project {pid} is not a listening project"));
    }
    let mut project: ListenProject = serde_json::from_value(v).map_err(|e| format!("{}: {e}", p.display()))?;
    project.validate_generation()?;
    project.validate_marks()?;
    project.bind_marks(pid)?;
    Ok(project)
}

pub(super) fn snapshot(workspace: &Path, pid: &str) -> Result<(ListenProject, u64), String> {
    if !crate::platform::workspace::is_pid(pid) {
        return Err(format!("bad project id {pid}"));
    }
    let dir = project_dir(workspace, pid);
    let revision = crate::app::project_revision_at(&dir)?;
    let project = load(workspace, pid);
    if crate::app::project_revision_at(&dir)? != revision {
        return Err(format!("{}: project {pid} changed during read", crate::app::PROJECT_CHANGED));
    }
    Ok((project?, revision))
}

pub(super) fn save_exact(workspace: &Path, pid: &str, revision: u64, project: &ListenProject) -> Result<(), String> {
    crate::app::with_exact_project_revision(revision, || save(workspace, pid, project))
}

pub(super) fn commit_recognition(workspace: &Path, pid: &str, revision: u64, mut project: ListenProject) -> Result<(), String> {
    project.validate_generation()?;
    project.recognition_generation += 1;
    project.speaker_marks.clear();
    project.speaker_marks_pid.clear();
    // Serialize the final write with cancellation, not the recognition work.
    if let Some(job) = crate::jobs::current().filter(|job| job.analysis_id.is_some()) {
        let mut result = None;
        job.commit_preview(|| result = Some(save_exact(workspace, pid, revision, &project)))?;
        return result.expect("commit_preview ran the publication");
    }
    save_exact(workspace, pid, revision, &project)
}

pub fn save(workspace: &Path, pid: &str, project: &ListenProject) -> Result<(), String> {
    project.validate()?;
    if !crate::platform::workspace::is_pid(pid) {
        return Err(format!("bad project id {pid}"));
    }
    let dir = project_dir(workspace, pid);
    let mut document = std::borrow::Cow::Borrowed(project);
    let marks_pid = if project.speaker_marks.is_empty() { "" } else { pid };
    if project.speaker_marks_pid != marks_pid {
        document.to_mut().bind_marks(pid)?;
    }
    let text = serde_json::to_string_pretty(document.as_ref()).map_err(|e| e.to_string())?;
    crate::app::save_with_revision(&dir, || {
        if !project.speaker_marks.is_empty() && dir.join("project.json").try_exists().map_err(|e| e.to_string())? {
            project.check_mark_targets(&load(workspace, pid)?)?;
        }
        crate::platform::fs::write_atomic(&dir.join("project.json"), text.as_bytes())
    })
}

/// Файл записи проекта.
pub fn source_path(workspace: &Path, pid: &str, project: &ListenProject) -> Result<PathBuf, String> {
    crate::AppState::check_import(workspace, pid)?;
    let p = project_dir(workspace, pid).join(&project.source);
    if project.source.is_empty() || !p.is_file() {
        return Err(t!("listen-no-source"));
    }
    Ok(p)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::listening::project::{Line, Made};
    use axum::body::{to_bytes, Body};
    use axum::http::{Request, StatusCode};
    use serde_json::json;
    use tower::ServiceExt;

    const PID: &str = "recording1";

    type ReadGate = (PathBuf, std::sync::mpsc::Sender<()>, std::sync::mpsc::Receiver<()>);
    static GATE: std::sync::Mutex<Option<ReadGate>> = std::sync::Mutex::new(None);

    impl ListenProject {
        pub(crate) fn card_read(dir: &Path) {
            let gate = GATE.lock().unwrap().take_if(|(target, _, _)| target == dir);
            if let Some((_, read, published)) = gate {
                read.send(()).unwrap();
                published.recv().unwrap();
            }
        }
    }

    #[tokio::test]
    async fn card_across_commit() {
        use axum::extract::{Query, State};
        use std::time::{Duration, UNIX_EPOCH};

        let root = tempfile::tempdir().unwrap();
        let state = crate::AppState::new(root.path());
        let ws = &state.workspace;
        let dir = project_dir(ws, PID);
        let file = dir.join("project.json");
        let stamp = UNIX_EPOCH + Duration::from_secs(1700000000);
        let stamp_file = || std::fs::File::options().write(true).open(&file).unwrap().set_modified(stamp).unwrap();
        let mut a = ListenProject::new("A", "a.wav", "test");
        a.duration = 1.0;
        a.lines.push(Line { text: "x".into(), ..Default::default() });
        save(ws, PID, &a).unwrap();
        stamp_file();
        let before = std::fs::read(&file).unwrap();
        let (mut b, revision) = snapshot(ws, PID).unwrap();
        b.name = "B".into();
        b.source = "b.wav".into();
        b.duration = 2.0;
        b.lines[0].text = " ".into();
        let list = || {
            let state = state.clone();
            async move {
                let response = crate::speech::http::list(State(state), Query(vec![])).await;
                assert_eq!(response.status(), StatusCode::OK);
                let bytes = to_bytes(response.into_body(), usize::MAX).await.unwrap();
                serde_json::from_slice::<Value>(&bytes).unwrap()
            }
        };
        let expected = |project| {
            let mut card = crate::listening::summary(project);
            card["pid"] = json!(PID);
            card["kind"] = json!(KIND);
            card["mtime"] = json!(1700000000);
            json!({"projects":[card]})
        };
        assert_eq!(list().await, expected(&a));
        assert_eq!(snapshot(ws, PID).unwrap(), (a.clone(), revision));
        assert_eq!(std::fs::read(&file).unwrap(), before);
        let (read, observed) = std::sync::mpsc::channel();
        let (published, release) = std::sync::mpsc::channel();
        *GATE.lock().unwrap() = Some((dir, read, release));
        let writer = {
            let ws = ws.clone();
            let next = b.clone();
            let file = file.clone();
            std::thread::spawn(move || {
                observed.recv().unwrap();
                commit_recognition(&ws, PID, revision, next).unwrap();
                std::fs::File::options().write(true).open(file).unwrap().set_modified(stamp).unwrap();
                published.send(()).unwrap();
            })
        };
        let during = list().await;
        writer.join().unwrap();
        assert_eq!(during, json!({"projects":[]}), "a changed revision must skip the contested card");
        let after = std::fs::read(&file).unwrap();
        assert_eq!(before.len(), after.len());
        b.recognition_generation += 1;
        assert_eq!(load(ws, PID).unwrap(), b);
        assert_eq!(list().await, expected(&b));
        assert_eq!(snapshot(ws, PID).unwrap(), (b, revision + 1));
        assert_eq!(std::fs::read(&file).unwrap(), after);
        assert_eq!(file.metadata().unwrap().modified().unwrap(), stamp);
    }

    fn interview(ws: &Path) -> ListenProject {
        let dir = project_dir(ws, PID);
        std::fs::create_dir_all(&dir).unwrap();
        let legacy = json!({
            "kind":"listening", "version":1, "source":"source.wav", "duration":10.0,
            "speakers":{"a":"Анна","b":"Lee"},
            "lines":[
                {"id":"l0","speaker":"a","text":"да","start":0,"end":0.25,
                 "words":[{"text":"да","start":0,"end":0.25,"cut":true}]},
                {"id":"l1","speaker":"a","text":"да","start":8,"end":8.25,"flag":"credit","evidence":"mix",
                 "words":[{"text":"да","start":8,"end":8.25}]},
                {"id":"l2","speaker":"b","text":"нет no","start":8,"end":9,
                 "words":[{"text":"нет","start":8,"end":8.25},{"text":"no","start":8.5,"end":9}]}
            ]
        });
        std::fs::write(dir.join("project.json"), legacy.to_string()).unwrap();
        let mut project = load(ws, PID).unwrap();
        assert!(project.speaker_marks.is_empty());
        assert!(json!(project).get("speaker_marks").is_none());
        project.speaker_marks = serde_json::from_value(json!([
            {"generation":0,"line_id":"l1","word_index":0,"start":8,"end":8.25,"kind":"together","other_speaker":"b"},
            {"generation":0,"line_id":"l2","word_index":1,"start":8.5,"end":9,"kind":"uncertain"}
        ])).unwrap();
        project
    }

    async fn put(router: &axum::Router, rev: u64, body: &Value, expected: StatusCode) -> Value {
        let request = Request::put("/listen/recording1").header("host", "127.0.0.1:8797")
            .header("x-project-rev", rev).header("content-type", "application/json")
            .header("x-speech-window", "one").body(Body::from(body.to_string())).unwrap();
        let (parts, response) = router.clone().oneshot(request).await.unwrap().into_parts();
        let bytes = to_bytes(response, usize::MAX).await.unwrap();
        assert_eq!(parts.status, expected, "{bytes:?}");
        serde_json::from_slice(&bytes).unwrap()
    }

    #[tokio::test]
    async fn marked_put_preserves_legacy_words_and_rejects_stale_edits_without_writing() {
        let root = tempfile::tempdir().unwrap();
        let state = crate::AppState::new(root.path());
        let ws = state.workspace.clone();
        let router = crate::build_router(state);
        let project = interview(&ws);
        let before = load(&ws, PID).unwrap();
        let saved = put(&router, 0, &json!(project), StatusCode::OK).await;
        let (mut reopened, rev) = snapshot(&ws, PID).unwrap();
        assert_eq!(json!(reopened), saved);
        assert_eq!(reopened.speaker_marks, project.speaker_marks);
        assert_eq!(reopened.lines, before.lines);
        assert_eq!(reopened.speakers, before.speakers);
        assert_eq!(reopened.cut_ranges(), before.cut_ranges());
        assert_eq!(reopened.speaker_stats(), before.speaker_stats());
        let path = project_dir(&ws, PID).join("project.json");
        let bytes = std::fs::read(&path).unwrap();
        for (field, value, status) in [
            ("recognition_generation", json!(1), StatusCode::CONFLICT),
            ("source", json!("other.wav"), StatusCode::CONFLICT),
            ("speaker_marks_pid", json!("recording2"), StatusCode::CONFLICT),
            ("speaker_marks", Value::Null, StatusCode::BAD_REQUEST),
        ] {
            let mut bad = saved.clone();
            bad[field] = value;
            put(&router, rev, &bad, status).await;
            assert_eq!(std::fs::read(&path).unwrap(), bytes);
        }
        let mut stale = saved.clone();
        stale["speaker_marks"][0]["generation"] = json!(1);
        assert_eq!(put(&router, rev, &stale, StatusCode::CONFLICT).await["error"], "project_changed");
        put(&router, 0, &saved, StatusCode::CONFLICT).await;
        assert_eq!(std::fs::read(&path).unwrap(), bytes);
        assert_eq!(snapshot(&ws, PID).unwrap().1, rev);
        reopened.name = "renamed".into();
        reopened.lines[1].hidden = true;
        let mut rename = json!(reopened);
        rename.as_object_mut().unwrap().remove("speaker_marks");
        assert_eq!(put(&router, rev, &rename, StatusCode::OK).await, json!(reopened));
        assert_eq!(load(&ws, PID).unwrap(), reopened);
        rename["speaker_marks"] = json!([]);
        let cleared = put(&router, rev + 1, &rename, StatusCode::OK).await;
        assert!(cleared.get("speaker_marks").is_none());
        assert!(load(&ws, PID).unwrap().speaker_marks.is_empty());
    }

    #[test]
    fn reused_word_source_and_project_are_rejected_and_only_committed_asr_resets_marks() {
        let root = tempfile::tempdir().unwrap();
        let ws = root.path();
        let project = interview(ws);
        save(ws, PID, &project).unwrap();
        let (marked, rev) = snapshot(ws, PID).unwrap();
        assert!(save(ws, "recording2", &marked).is_err());
        let mut changed = marked.clone();
        changed.source = "replacement.wav".into();
        assert!(save(ws, PID, &changed).is_err());
        changed = marked.clone();
        changed.lines[1].words[0].text = "no".into();
        assert!(save(ws, PID, &changed).is_err());
        assert!(commit_recognition(ws, PID, rev - 1, marked.clone()).is_err());
        assert_eq!(snapshot(ws, PID).unwrap(), (marked.clone(), rev));
        commit_recognition(ws, PID, rev, marked.clone()).unwrap();
        let fresh = load(ws, PID).unwrap();
        assert_eq!(fresh.recognition_generation, 1);
        assert!(fresh.speaker_marks.is_empty());
        assert_eq!(fresh.lines, marked.lines);
        assert!(save(ws, PID, &marked).is_err());
        assert_eq!(load(ws, PID).unwrap(), fresh);
    }

    #[tokio::test]
    async fn cancellation_before_transcript_publication_preserves_revision_and_marks() {
        use crate::jobs::{JobKind, JobMeta, JobQueue};
        let root = tempfile::tempdir().unwrap();
        let ws = root.path();
        save(ws, PID, &interview(ws)).unwrap();
        let original = snapshot(ws, PID).unwrap();
        let (project, rev) = original.clone();
        let path = ws.to_owned();
        let queue = JobQueue::new();
        let (ready, started) = tokio::sync::oneshot::channel();
        let (release, gate) = std::sync::mpsc::channel();
        let id = queue.enqueue(JobMeta::new(JobKind::Analyze, Some(PID)), Box::new(move |_| {
            ready.send(()).unwrap();
            gate.recv().unwrap();
            commit_recognition(&path, PID, rev, project)?;
            Ok(Value::Null)
        })).await.unwrap();
        started.await.unwrap();
        assert_eq!(queue.cancel(&id).await.unwrap()["status"], "cancelling");
        release.send(()).unwrap();
        assert_eq!(queue.wait(&id, 10).await.unwrap()["status"], "cancelled");
        assert_eq!(snapshot(ws, PID).unwrap(), original);
    }

    #[test]
    fn cut_does_not_transfer_marks_to_renumbered_words() {
        let root = tempfile::tempdir().unwrap();
        let ws = root.path();
        let mut project = interview(ws);
        project.made = Some(Made { by: "parakeet".into(), at: 123, lang: "ru".into(), ..Default::default() });
        commit_recognition(ws, PID, 0, project.clone()).unwrap();
        project.recognition_generation = 1;
        for mark in &mut project.speaker_marks {
            mark.generation = project.recognition_generation;
        }
        save(ws, PID, &project).unwrap();
        let mut samples = vec![0.0; 160_000];
        samples[..4000].fill(0.25);
        samples[128_000..132_000].fill(0.5);
        samples[136_000..144_000].fill(0.25);
        crate::audio::wavio::write_mono_f32(&project_dir(ws, PID).join("source.wav"), &samples, 16_000).unwrap();
        let before = snapshot(ws, PID).unwrap();
        let paths = crate::listening::ListenPaths {
            workspace: ws.into(), repo_root: ws.into(), models_root: ws.join("models"), sortformer_onnx: ws.join("none"),
        };
        let result = crate::listening::jobs::cut(&paths, PID, &|_| {}).unwrap();
        let edited_pid = result["pid"].as_str().unwrap();
        assert_ne!(edited_pid, PID);
        let (edited, revision) = snapshot(ws, edited_pid).unwrap();
        assert_eq!((edited.recognition_generation, revision), (0, 1));
        assert_eq!(edited.made, project.made);
        assert!(edited.speaker_marks.is_empty());
        assert_eq!(edited.lines[0].id, "l0");
        assert!(edited.lines[0].start < 8.0);
        assert_eq!(edited.speakers, project.speakers);
        assert_eq!(snapshot(ws, PID).unwrap(), before);
    }

    #[test]
    fn legacy_snapshot_rejects_late_jobs_and_counts_identical_recognitions() {
        let root = tempfile::tempdir().unwrap();
        let ws = root.path();
        let pid = "recording1";
        let dir = project_dir(ws, pid);
        std::fs::create_dir(&dir).unwrap();
        let path = dir.join("project.json");
        std::fs::write(&path, r#"{"kind":"listening","version":1,"source":"source.wav"}"#).unwrap();
        let (mut result, base) = snapshot(ws, pid).unwrap();
        assert_eq!((result.recognition_generation, base), (0, 0));
        let mut user = result.clone();
        user.reference = "new reference".into();
        user.source = "new.wav".into();
        save(ws, pid, &user).unwrap();
        let bytes = std::fs::read(&path).unwrap();
        result.lines.push(Line { id: "l0".into(), text: "hello".into(), ..Default::default() });
        result.made = Some(Made { by: "parakeet".into(), at: 123, lang: "en".into(), ..Default::default() });
        let error = commit_recognition(ws, pid, base, result.clone()).unwrap_err();
        assert!(error.starts_with(crate::app::PROJECT_CHANGED));
        assert_eq!(std::fs::read(&path).unwrap(), bytes);
        assert_eq!(snapshot(ws, pid).unwrap(), (user.clone(), 1));

        let (mut fresh, revision) = snapshot(ws, pid).unwrap();
        fresh.lines = result.lines;
        fresh.made = result.made;
        commit_recognition(ws, pid, revision, fresh.clone()).unwrap();
        let bytes = std::fs::read(&path).unwrap();
        let error = commit_recognition(ws, pid, revision, fresh.clone()).unwrap_err();
        assert!(error.starts_with(crate::app::PROJECT_CHANGED));
        assert_eq!(std::fs::read(&path).unwrap(), bytes);
        fresh.recognition_generation = 1;
        assert_eq!(snapshot(ws, pid).unwrap(), (fresh.clone(), 2));
        let (repeat, revision) = snapshot(ws, pid).unwrap();
        commit_recognition(ws, pid, revision, repeat).unwrap();
        fresh.recognition_generation = 2;
        assert_eq!(snapshot(ws, pid).unwrap(), (fresh, 3));
    }

    #[test]
    fn exhausted_generation_does_not_save() {
        let root = tempfile::tempdir().unwrap();
        let ws = root.path();
        let pid = "recording2";
        let mut project = ListenProject::new("test", "source.wav", "original");
        project.recognition_generation = 9_007_199_254_740_991;
        save(ws, pid, &project).unwrap();
        let path = project_dir(ws, pid).join("project.json");
        let bytes = std::fs::read(&path).unwrap();
        let (result, revision) = snapshot(ws, pid).unwrap();
        assert!(commit_recognition(ws, pid, revision, result).unwrap_err().contains("recognition_generation"));
        assert_eq!(std::fs::read(&path).unwrap(), bytes);
        assert_eq!(snapshot(ws, pid).unwrap(), (project, revision));
    }
}
