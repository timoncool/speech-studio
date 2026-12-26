use std::fs;
use std::io::ErrorKind;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use axum::{http::StatusCode, response::Response};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::jobs::JobQueue;
use crate::platform::fs::write_atomic;
use crate::speech::{self, project as sp, storage::with_project_lock};

const FILE: &str = ".live-session.json";

#[derive(Clone, Copy)]
pub(in crate::speech) enum Scope {
    Library,
    Live,
    All,
}

impl Scope {
    pub(in crate::speech) fn parse(query: &[(String, String)], default: Self) -> Result<Self, Response> {
        let mut values = query.iter().filter(|(name, _)| name == "scope").map(|(_, value)| value.as_str());
        match (values.next(), values.next()) {
            (None, _) => Ok(default),
            (Some("library"), None) => Ok(Self::Library),
            (Some("live"), None) => Ok(Self::Live),
            (Some("all"), None) => Ok(Self::All),
            _ => Err(crate::app::refuse(StatusCode::BAD_REQUEST, "bad_scope", "expected one scope: library, live or all")),
        }
    }

    pub(in crate::speech) fn includes(self, live: bool) -> bool {
        match self {
            Self::Library => !live,
            Self::Live => live,
            Self::All => true,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Status {
    Open,
    Ended,
    Stopped,
    Failed,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Marker {
    version: u8,
    origin: String,
    session: String,
    created_at: u64,
    #[serde(deserialize_with = "Option::<u64>::deserialize")]
    ended_at: Option<u64>,
    status: Status,
    pinned: bool,
}

impl Marker {
    fn read(workspace: &Path, pid: &str) -> Result<Option<Self>, String> {
        let path = workspace.join(pid).join(FILE);
        let meta = match fs::symlink_metadata(&path) {
            Ok(meta) => meta,
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error.to_string()),
        };
        if !meta.is_file() || meta.len() > 4096 || !fs::symlink_metadata(workspace.join(pid)).map_err(|e| e.to_string())?.is_dir() {
            return Err("invalid Live marker path or size".into());
        }
        let bytes = fs::read(&path).map_err(|e| e.to_string())?;
        let marker: Self = serde_json::from_slice(&bytes).map_err(|e| e.to_string())?;
        if marker.version != 1 || marker.origin != "say" || marker.session != pid
            || marker.created_at == 0 || marker.created_at > sp::now()
            || (marker.status == Status::Open) != marker.ended_at.is_none()
            || marker.ended_at.is_some_and(|end| end < marker.created_at || end > sp::now())
        {
            return Err("invalid Live marker identity or times".into());
        }
        Ok(Some(marker))
    }

    fn write(&self, workspace: &Path) -> Result<(), String> {
        let bytes = serde_json::to_vec(self).map_err(|e| e.to_string())?;
        write_atomic(&workspace.join(&self.session).join(FILE), &bytes)
    }
}

// Called inside read_snapshot. Unverified provenance never hides an ordinary project.
pub(in crate::speech) fn card(workspace: &Path, pid: &str) -> Option<Value> {
    match Marker::read(workspace, pid) {
        Ok(marker) => marker.map(|m| json!({"session": m.session, "created_at": m.created_at, "ended_at": m.ended_at})),
        Err(error) => {
            tracing::warn!("say: ignoring {pid}/{FILE}: {error}");
            None
        }
    }
}

pub(super) fn create(workspace: &Path, pid: &str, project: &sp::SpeechProject) -> Result<Arc<Activity>, String> {
    if !sp::is_pid(pid) {
        return Err(format!("bad project id {pid}"));
    }
    speech::validate(project)?;
    let marker = Marker {
        version: 1,
        origin: "say".into(),
        session: pid.into(),
        created_at: sp::now(),
        ended_at: None,
        status: Status::Open,
        pinned: false,
    };
    let dir = workspace.join(pid);
    fs::create_dir(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    if let Err(error) = marker.write(workspace) {
        return match fs::remove_dir(&dir) {
            Ok(()) => Err(error),
            Err(e) => Err(format!("{error}; {}: {e}", dir.display())),
        };
    }
    if let Err(error) = speech::save(workspace, pid, project) {
        let cleanup = with_project_lock(workspace, pid, || {
            let saved = Marker::read(workspace, pid)?.ok_or("missing Live marker")?;
            if saved.created_at != marker.created_at || saved.status != Status::Open || saved.pinned {
                return Err("Live marker changed during creation".into());
            }
            fs::remove_file(dir.join(FILE)).map_err(|e| e.to_string())?;
            fs::remove_dir(&dir).map_err(|e| format!("{}: {e}", dir.display()))
        });
        return match cleanup {
            Ok(()) => Err(error),
            Err(e) => Err(format!("{error}; Live cleanup failed: {e}")),
        };
    }
    Ok(Arc::new(Activity { created_at: marker.created_at, outcome: Mutex::new(Status::Ended) }))
}

// Each accepted batch owns a reference from the session lock through enqueue and
// its terminal job observer. Removing the input session alone cannot end playback.
pub(super) struct Activity {
    created_at: u64,
    outcome: Mutex<Status>,
}

impl Activity {
    pub(super) fn failed(&self) {
        let mut outcome = self.outcome.lock().unwrap_or_else(|p| p.into_inner());
        if *outcome != Status::Stopped {
            *outcome = Status::Failed;
        }
    }

    pub(super) fn stopped(&self) {
        *self.outcome.lock().unwrap_or_else(|p| p.into_inner()) = Status::Stopped;
    }

    fn finish(&self, workspace: &Path, pid: &str) -> Result<(), String> {
        with_project_lock(workspace, pid, || {
            crate::app::project_revision_at(&workspace.join(pid))?;
            let mut marker = Marker::read(workspace, pid)?.ok_or("missing Live marker")?;
            if marker.created_at != self.created_at {
                return Err("Live session changed".into());
            }
            if marker.ended_at.is_none() {
                marker.status = *self.outcome.lock().unwrap_or_else(|p| p.into_inner());
                marker.ended_at = Some(sp::now());
                marker.write(workspace)?;
            }
            Ok(())
        })
    }

    pub(super) async fn close(self: Arc<Self>, workspace: &Path, pid: &str, queue: &JobQueue) -> Result<(), String> {
        if Arc::strong_count(&self) == 1 && !busy(queue, pid).await {
            return self.finish(workspace, pid);
        }
        let (workspace, pid, queue) = (workspace.to_owned(), pid.to_owned(), queue.clone());
        tokio::spawn(async move {
            while Arc::strong_count(&self) > 1 || busy(&queue, &pid).await {
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
            if let Err(error) = self.finish(&workspace, &pid) {
                tracing::error!("say: cannot close {pid}: {error}");
            }
        });
        Ok(())
    }
}

pub(in crate::speech) async fn busy(queue: &JobQueue, pid: &str) -> bool {
    let open = super::sessions().contains_key(pid);
    open
        || queue.active_for(pid).await.is_some()
        || speech::jobs::voicing(pid)
        || speech::live::aired_blocks().iter().any(|a| a.project == pid && a.to > Instant::now())
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use crate::speech::{api, live, say, SpeechPaths};
    use crate::{jobs, AppState};
    use axum::extract::{Path as AxPath, Query, State};
    use axum::response::IntoResponse;
    use axum::Json;
    use std::collections::{HashMap, HashSet};

    pub(in crate::speech::say) fn warm(_: &SpeechPaths, _: &str, _: Option<&str>, _: &str) -> Result<(), String> {
        Ok(())
    }

    pub(in crate::speech::say) async fn enqueue(paths: &SpeechPaths, queue: &JobQueue, pid: String, body: Value) -> Response {
        assert_eq!(body["aloud"], true);
        if let Some((job, jobs::JobKind::Synth)) = queue.active_for(&pid).await {
            return Json(json!({"job_id":job, "queued":1})).into_response();
        }
        speech::edit(&paths.workspace, &pid, |project| {
            for id in body["ids"].as_array().unwrap() {
                let block = project.block_mut(id.as_str().unwrap()).unwrap();
                block.takes.push(sp::Take { n: 1, file: format!("{}-1.flac", block.id), created: sp::now(), ..Default::default() });
                block.active = Some(1);
            }
        }).unwrap();
        Json(json!({})).into_response()
    }

    async fn ok(response: Response) -> Value {
        let status = response.status();
        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX).await.unwrap();
        let value: Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(status, StatusCode::OK, "{value}");
        value
    }

    async fn start(st: &AppState) -> String {
        let reply = ok(say::start(State(st.clone()), Json(json!({"name":"Talk"}))).await).await;
        let pid = reply["session"].as_str().unwrap();
        let marker = Marker::read(&st.workspace, pid).unwrap().unwrap();
        assert!(marker.ended_at.is_none() && !marker.pinned);
        assert!(say::sessions().contains_key(pid));
        pid.to_owned()
    }

    async fn text(st: &AppState, pid: &str, piece: &str, end: bool) -> Value {
        ok(say::text(State(st.clone()), AxPath(pid.into()), Json(json!({"text":piece, "end":end}))).await).await
    }

    async fn state(st: &AppState, pid: &str) -> Value {
        ok(say::state(State(st.clone()), AxPath(pid.into()), Query(HashMap::new())).await).await
    }

    async fn cards(st: &AppState, query: &str) -> Vec<Value> {
        let params = Query::try_from_uri(&format!("/projects?{query}").parse().unwrap()).unwrap();
        let result = ok(api::list(State(st.clone()), params).await).await;
        assert!(result.get("errors").is_none(), "{result}");
        result["projects"].as_array().unwrap().clone()
    }

    async fn history(st: &AppState, query: &str) -> Vec<Value> {
        let params = Query::try_from_uri(&format!("/history?{query}").parse().unwrap()).unwrap();
        let result = ok(api::history(State(st.clone()), params).await).await;
        result["takes"].as_array().unwrap().clone()
    }

    #[tokio::test]
    async fn a_refused_start_and_an_id_collision_leave_no_marker() {
        let _slot = crate::listening::recognition::TEST_SLOT.lock().unwrap_or_else(|p| p.into_inner());
        let root = tempfile::tempdir().unwrap();
        let st = AppState::new(root.path());
        let request = || say::start(State(st.clone()), Json(json!({})));
        assert_eq!(request().await.status(), StatusCode::CONFLICT);
        let _window = live::events(Query(HashMap::new())).await;
        let bad = say::start(State(st.clone()), Json(json!({"engine":"unknown"}))).await;
        assert_eq!(bad.status(), StatusCode::BAD_REQUEST);
        let stale = crate::app::RequestContext::new("window:stale".into(), Some(99));
        assert_eq!(stale.run(request()).await.status(), StatusCode::INTERNAL_SERVER_ERROR);
        assert_eq!(fs::read_dir(&st.workspace).unwrap().count(), 0);

        let project = sp::from_text("Talk", "Original", "N");
        speech::save(&st.workspace, "existing", &project).unwrap();
        let dir = st.workspace.join("existing");
        fs::write(dir.join("keep"), "untouched").unwrap();
        let original = fs::read(dir.join("project.json")).unwrap();
        assert!(create(&st.workspace, "existing", &project).is_err());
        assert!(!dir.join(FILE).exists());
        assert_eq!(fs::read(dir.join("project.json")).unwrap(), original);
        assert_eq!(fs::read(dir.join("keep")).unwrap(), b"untouched");
    }

    #[tokio::test]
    async fn closing_input_waits_for_job_failure_and_playback() {
        let _slot = crate::listening::recognition::TEST_SLOT.lock().unwrap_or_else(|p| p.into_inner());
        let _air = live::AIR_TEST.lock().unwrap_or_else(|p| p.into_inner());
        let root = tempfile::tempdir().unwrap();
        let st = AppState::new(root.path());
        let _window = live::events(Query(HashMap::new())).await;
        let pid = start(&st).await;
        let (release, wait) = std::sync::mpsc::channel();
        let job = st.jobs.enqueue(jobs::JobMeta::new(jobs::JobKind::Synth, Some(&pid)), Box::new(move |_| {
            wait.recv_timeout(Duration::from_secs(5)).unwrap();
            Err("synthetic failure".into())
        })).await.unwrap();
        let reply = text(&st, &pid, "Again.", true).await;
        assert_eq!(state(&st, &pid).await["open"], false);
        let marker = || Marker::read(&st.workspace, &pid).unwrap().unwrap();
        assert!(marker().ended_at.is_none());
        let now = Instant::now();
        live::air_for_test(&pid, reply["blocks"][0].as_str().unwrap(), now, now + Duration::from_secs(60));
        release.send(()).unwrap();
        assert_eq!(st.jobs.wait(&job, 5).await.unwrap()["status"], "error");
        tokio::time::timeout(Duration::from_secs(5), async {
            while state(&st, &pid).await["phrases"][0]["state"] != "failed" {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        }).await.unwrap();
        assert!(busy(&st.jobs, &pid).await);
        assert!(marker().ended_at.is_none());
        live::silence(&pid);
        tokio::time::timeout(Duration::from_secs(5), async {
            while marker().ended_at.is_none() {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        }).await.unwrap();
        assert!(marker().status == Status::Failed);
        say::SAID.lock().unwrap().retain(|(_, id, _, _)| *id != pid);
    }

    #[tokio::test]
    async fn interruption_keeps_input_open_but_stop_and_empty_end_are_terminal() {
        let _floor = speech::FLOOR_SLOT.lock().await;
        let _slot = crate::listening::recognition::TEST_SLOT.lock().unwrap_or_else(|p| p.into_inner());
        let _air = live::AIR_TEST.lock().unwrap_or_else(|p| p.into_inner());
        let root = tempfile::tempdir().unwrap();
        let st = AppState::new(root.path());
        let _window = live::events(Query(HashMap::new())).await;
        let pid = start(&st).await;
        assert_eq!(text(&st, &pid, "Again.", false).await["voicing"], 0);
        tokio::time::timeout(Duration::from_secs(5), async {
            while state(&st, &pid).await["phrases"].as_array().unwrap().is_empty() {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        }).await.unwrap();
        let block = state(&st, &pid).await["phrases"][0]["id"].as_str().unwrap().to_owned();
        let now = Instant::now();
        live::air_for_test(&pid, &block, now, now + Duration::from_secs(60));
        assert!(say::interrupt(&st.workspace, &st.jobs));
        let interrupted = state(&st, &pid).await;
        assert_eq!(interrupted["phrases"][0]["state"], "interrupted");
        assert_eq!(interrupted["open"], true);
        assert!(Marker::read(&st.workspace, &pid).unwrap().unwrap().ended_at.is_none());
        ok(say::stop(State(st.clone()), AxPath(pid.clone())).await).await;
        let stopped = Marker::read(&st.workspace, &pid).unwrap().unwrap();
        assert!(stopped.status == Status::Stopped && stopped.ended_at.is_some());
        ok(say::stop(State(st.clone()), AxPath(pid.clone())).await).await;
        assert_eq!(Marker::read(&st.workspace, &pid).unwrap().unwrap().ended_at, stopped.ended_at);
        say::SAID.lock().unwrap().retain(|(_, id, _, _)| *id != pid);

        let empty = start(&st).await;
        assert_eq!(text(&st, &empty, "", true).await["voicing"], 0);
        let closed = Marker::read(&st.workspace, &empty).unwrap().unwrap();
        assert!(closed.status == Status::Ended && closed.ended_at.is_some());
        assert_eq!(state(&st, &empty).await["phrases"], json!([]));

        let crashed = start(&st).await;
        say::sessions().remove(&crashed);
        ok(say::stop(State(st.clone()), AxPath(crashed.clone())).await).await;
        assert!(Marker::read(&st.workspace, &crashed).unwrap().unwrap().ended_at.is_none());
    }

    #[tokio::test]
    async fn separate_calls_and_twenty_repeated_pieces_survive_without_memory() {
        let _slot = crate::listening::recognition::TEST_SLOT.lock().unwrap_or_else(|p| p.into_inner());
        let root = tempfile::tempdir().unwrap();
        let st = AppState::new(root.path());
        let _window = live::events(Query(HashMap::new())).await;
        let mut sessions = HashSet::new();
        for i in 0..20 {
            let pid = start(&st).await;
            assert!(sessions.insert(pid.clone()));
            let count = if i == 0 { 20 } else { 1 };
            for n in 0..count {
                assert_eq!(text(&st, &pid, "Again. ", n + 1 == count).await["voicing"], 1);
            }
            assert!(!say::sessions().contains_key(&pid));
            let result = state(&st, &pid).await;
            assert_eq!(result["open"], false);
            let phrases = result["phrases"].as_array().unwrap();
            assert_eq!(phrases.len(), count);
            assert!(phrases.iter().all(|p| p["text"] == "Again." && p["state"] == "said"));
            assert_eq!(phrases.iter().map(|p| p["id"].as_str().unwrap()).collect::<HashSet<_>>().len(), count);
        }
        say::SAID.lock().unwrap().retain(|(_, pid, _, _)| !sessions.contains(pid));
        let restarted = AppState::new(root.path());
        assert!(cards(&restarted, "").await.is_empty());
        assert!(history(&restarted, "").await.is_empty());
        let live = cards(&restarted, "scope=live").await;
        assert_eq!(live.len(), 20);
        for card in live {
            assert!(sessions.contains(card["pid"].as_str().unwrap()));
            assert_eq!(card["live"]["session"], card["pid"]);
            assert!(card["live"]["ended_at"].is_u64());
            assert_eq!(card["live"].as_object().unwrap().len(), 3);
        }
        assert_eq!(history(&restarted, "scope=live").await.len(), 39);
    }

    #[tokio::test]
    async fn only_the_server_marker_separates_cards_and_takes() {
        let _slot = crate::listening::recognition::TEST_SLOT.lock().unwrap_or_else(|p| p.into_inner());
        let root = tempfile::tempdir().unwrap();
        let st = AppState::new(root.path());
        let _window = live::events(Query(HashMap::new())).await;
        let pid = start(&st).await;
        text(&st, &pid, "Hello.", true).await;
        let marker = st.workspace.join(&pid).join(FILE);
        let bytes = fs::read(&marker).unwrap();
        let mut body = ok(api::get(State(st.clone()), AxPath(pid.clone())).await).await;
        body["name"] = json!("Renamed");
        body["live"] = Value::Null;
        ok(api::put(State(st.clone()), AxPath(pid.clone()), Json(body)).await).await;
        assert_eq!(fs::read(&marker).unwrap(), bytes);
        assert_eq!(cards(&st, "scope=live").await[0]["name"], "Renamed");

        let mut old = speech::load(&st.workspace, &pid).unwrap();
        old.name = "Talk".into();
        speech::save(&st.workspace, "legacy", &old).unwrap();
        let mut forged = serde_json::to_value(old).unwrap();
        let mut fake: Value = serde_json::from_slice(&bytes).unwrap();
        fake["session"] = json!("legacy");
        forged["live"] = fake.clone();
        forged[FILE] = fake;
        ok(api::put(State(st.clone()), AxPath("legacy".into()), Json(forged)).await).await;
        assert!(!st.workspace.join("legacy").join(FILE).exists());
        let recording = crate::listening::ListenProject::new("Talk", "source.wav", "recording");
        crate::listening::save(&st.workspace, "recording", &recording).unwrap();
        let request = json!({"name":"Talk", "key":"speak_text", "text":"Hello."});
        let made = ok(api::create(State(st.clone()), Json(request.clone())).await).await;
        let reused = ok(api::create(State(st.clone()), Json(request)).await).await;
        assert_eq!(reused["existing"], true);
        assert_eq!(made["project_id"], reused["project_id"]);
        let paths = api::paths(&st);
        let (file, _) = speech::package::pack(&paths, &pid, false).unwrap();
        let package = fs::read(st.workspace.join(&pid).join("exports").join(file)).unwrap();
        let (imported, _) = speech::package::unpack(&paths, &package).unwrap();
        assert!(!st.workspace.join(&imported).join(FILE).exists());

        for (scope, ordinary, live) in [("", true, false), ("scope=library", true, false), ("scope=live", false, true), ("scope=all", true, true)] {
            let projects = cards(&st, scope).await;
            assert_eq!(projects.len(), usize::from(ordinary) * 4 + usize::from(live));
            assert_eq!(projects.iter().any(|c| c["pid"] == pid && c["live"]["session"] == pid), live);
            for other in [json!("legacy"), json!("recording"), made["project_id"].clone(), json!(imported)] {
                assert_eq!(projects.iter().any(|c| c["pid"] == other && c.get("live").is_none()), ordinary);
            }
            let takes = history(&st, scope).await;
            for (id, visible) in [(&pid[..], live), ("legacy", ordinary)] {
                assert_eq!(takes.iter().any(|t| t["pid"] == id), visible);
                let only = history(&st, &format!("pid={id}&{scope}")).await;
                assert_eq!(only.len(), usize::from(scope.is_empty() || visible));
                assert!(only.iter().all(|t| t["pid"] == id));
            }
        }
        assert!(history(&st, "pid=..&scope=all").await.is_empty());
        let mut wrong: Value = serde_json::from_slice(&bytes).unwrap();
        wrong["session"] = json!("other");
        for invalid in [wrong.to_string(), "{".into(), r#"{"origin":"say"}"#.into()] {
            fs::write(&marker, &invalid).unwrap();
            assert!(cards(&st, "scope=live").await.is_empty());
            assert!(cards(&st, "").await.iter().any(|c| c["pid"] == pid));
            assert!(history(&st, "").await.iter().any(|t| t["pid"] == pid));
            assert_eq!(fs::read_to_string(&marker).unwrap(), invalid);
        }
        say::SAID.lock().unwrap().retain(|(_, id, _, _)| *id != pid);
    }
}
