use super::*;
use crate::app::component_sessions::{Action, Plan, Request};
use serde_json::json;
use uuid::Uuid;

fn fixture(root: &Path) -> (Downloads, Plan) {
    std::fs::create_dir(root.join("models")).unwrap();
    let sessions = crate::model_storage::sessions(root);
    let snapshot = crate::engines::profiles::packages::fixture();
    sessions.set_fixture(snapshot.clone());
    let plan = sessions.prepare(Request {
        unit_id: "audio8".into(), release_id: "one".into(), variant: "q8_0".into(),
        digest: snapshot.digest(), action: Action::Install, offline: false,
    }).unwrap();
    (Downloads::open(root), plan)
}

fn view(downloads: &Downloads, window: Uuid) -> Value {
    let mut value = serde_json::to_value(downloads.snapshot().unwrap()).unwrap();
    downloads.decorate_subscriptions(&mut value, Some(window));
    value
}

#[test]
fn shared_generation_detaches_only_the_caller_and_stops_on_last_cancel() {
    let root = tempfile::tempdir().unwrap();
    let (d, plan) = fixture(root.path());
    let [a, b, observer] = std::array::from_fn(|_| Uuid::new_v4());
    let mut held = None;
    let job = d.enqueue_for(vec![], None, None, None, Some(plan.token().unwrap()), Some(a), |run| {
        held = Some(run);
        Ok(())
    }).unwrap();
    let join = |window| d.enqueue_for(vec![], None, None, None, Some(plan.token().unwrap()),
        Some(window), |_| panic!("duplicate worker")).unwrap();
    let revision = d.snapshot().unwrap().queue.revision;
    assert_eq!(join(a), job);
    assert_eq!(d.snapshot().unwrap().queue.revision, revision);
    assert_eq!(join(b), job);
    let mut response = view(&d, observer);
    response["download"] = json!(job);
    response["queue"]["items"][0]["attempt"] = json!(2);
    d.decorate_subscriptions(&mut response, Some(observer));
    assert_eq!(response["download"]["subscription"], "other");
    assert_eq!(response["active"]["subscribers"], 2);
    assert!(response["queue"]["items"][0].get("subscription").is_none());
    for window in [a, b, observer] {
        assert!(!response.to_string().contains(&window.to_string()));
    }
    let control = |window, action| d.control_for(&job.id, 1, action, Some(window));
    assert!(!d.pause());
    assert_eq!(d.control(&job.id, 1, "cancel").unwrap_err().code, "busy");
    assert_eq!(control(observer, "pause").unwrap_err().code, "busy");
    assert_eq!(control(a, "pause").unwrap(), job);
    assert_eq!(view(&d, a)["active"]["subscription"], "paused");
    assert_eq!(view(&d, b)["active"]["subscription"], "joined");
    assert_eq!(control(a, "pause").unwrap_err().code, "busy");
    d.apply_progress(&job.id, &json!({"downloaded":2}));
    let resumed = control(a, "resume").unwrap();
    assert_eq!((resumed.attempt, resumed.downloaded), (1, 2));
    assert_eq!(control(b, "cancel").unwrap(), resumed);
    assert_eq!(view(&d, b)["active"]["subscription"], "cancelled");
    assert_eq!(join(b), resumed);
    assert_eq!(control(a, "cancel").unwrap(), resumed);
    assert_eq!(lock(&d.inner.pause).load(Ordering::SeqCst), RUNNING);
    assert_eq!(control(b, "cancel").unwrap().status, DownloadStatus::Cancelled);
    assert_eq!(lock(&d.inner.pause).load(Ordering::SeqCst), PAUSED);
    held.unwrap()();
    assert!(view(&d, b)["active"].get("subscription").is_none());
}

#[test]
fn failed_detach_is_atomic_and_interrupted_attempt_has_no_owners() {
    let root = tempfile::tempdir().unwrap();
    let (d, plan) = fixture(root.path());
    let [a, b] = std::array::from_fn(|_| Uuid::new_v4());
    let token = plan.token().unwrap();
    let job = d.enqueue_for(vec![], None, None, None, Some(token.clone()), Some(a), |_| Ok(())).unwrap();
    d.enqueue_generation_for(&plan, Some(b)).unwrap();
    let before = view(&d, a);
    let path = &d.inner.state_path;
    let saved = path.with_extension("backup");
    std::fs::rename(path, &saved).unwrap();
    std::fs::create_dir(path).unwrap();
    assert_eq!(d.control_for(&job.id, 1, "pause", Some(a)).unwrap_err().code, "io");
    assert_eq!(view(&d, a), before);
    std::fs::remove_dir(path).unwrap();
    std::fs::rename(saved, path).unwrap();
    drop(d);
    let restored = Downloads::open(root.path());
    assert_eq!(restored.active().unwrap().status, DownloadStatus::Interrupted);
    assert!(view(&restored, a)["active"].get("subscribers").is_none());
    let retry = restored.enqueue_for(vec![], None, None, Some((&job.id, 1, false)), Some(token),
        Some(b), |_| Ok(())).unwrap();
    assert_eq!(retry.attempt, 2);
    restored.apply_progress(&job.id, &json!({"downloaded":3}));
    assert_eq!(restored.active().unwrap(), retry);
    assert_eq!(restored.control_for(&job.id, 1, "cancel", Some(a)).unwrap_err().code, "busy");
    assert_eq!(view(&restored, a)["active"]["subscription"], "other");
    assert_eq!(view(&restored, b)["active"]["subscribers"], 1);
    assert_eq!(restored.control_for(&job.id, 2, "pause", Some(a)).unwrap().status, DownloadStatus::Paused);
}

#[tokio::test]
async fn http_second_window_attaches_and_releases_without_restarting_the_transfer() {
    use axum::body::{to_bytes, Body};
    use axum::http::Request as HttpRequest;
    use tower::ServiceExt;

    let root = tempfile::tempdir().unwrap();
    let (d, plan) = fixture(root.path());
    let mut state = crate::AppState::new(root.path());
    state.downloads = d.clone();
    let app = crate::build_router(state);
    let [a, b] = std::array::from_fn(|_| Uuid::new_v4());
    let mut held = None;
    let job = d.enqueue_for(vec![], None, None, None, Some(plan.token().unwrap()), Some(a), |run| {
        held = Some(run);
        Ok(())
    }).unwrap();
    let http = |path: &'static str, body: Option<Value>, window: String| {
        let router = app.clone();
        async move {
            let request = if body.is_some() { HttpRequest::post(path) } else { HttpRequest::get(path) };
            let reply = router.oneshot(request.header("host", "127.0.0.1:8797")
                .header("x-speech-window", window)
                .header("content-type", "application/json")
                .body(Body::from(body.map(|v| v.to_string()).unwrap_or_default())).unwrap()).await.unwrap();
            let status = reply.status();
            let bytes = to_bytes(reply.into_body(), 4 * 1024 * 1024).await.unwrap();
            (status.as_u16(), serde_json::from_slice::<Value>(&bytes).unwrap())
        }
    };
    let digest: String = crate::model_storage::sessions(root.path()).catalogue().digest()
        .iter().map(|v| format!("{v:02x}")).collect();
    let install = json!({"package":{"unitId":"audio8","releaseId":"one","variant":"q8_0",
        "digest":digest,"action":"install","offline":false}});
    assert_eq!(http("/setup/download", Some(install.clone()), "junk".into()).await.0, 400);
    let (code, joined) = http("/setup/download", Some(install.clone()), b.to_string()).await;
    assert_eq!(code, 200, "{joined}");
    assert_eq!(joined["download"]["id"], job.id);
    assert_eq!(joined["download"]["subscribers"], 2);
    assert_eq!(joined["download"]["subscription"], "joined");
    let action = |kind| Some(json!({"action":kind,"id":job.id,"attempt":1}));
    let (code, paused) = http("/setup/cancel", action("pause"), a.to_string()).await;
    assert_eq!(code, 200, "{paused}");
    assert_eq!(paused["download"]["subscription"], "paused");
    let (_, status) = http("/setup/status?summary=1", None, b.to_string()).await;
    assert_eq!(status["active"]["subscription"], "joined");
    assert_eq!(status["queue"]["items"][0]["subscription"], "joined");
    assert_eq!(status["active"]["subscribers"], 1);
    let (code, progress) = http("/setup/status?progress=1", None, b.to_string()).await;
    assert_eq!(code, 200);
    assert_eq!(progress["active"], status["active"]);
    assert_eq!(progress["queue"], status["queue"]);
    assert!(progress.get("components").is_none());
    let (_, back) = http("/setup/download", action("resume"), a.to_string()).await;
    assert_eq!(back["download"]["attempt"], 1);
    assert_eq!(back["download"]["subscribers"], 2);
    let (_, left) = http("/setup/cancel", action("cancel"), b.to_string()).await;
    assert_eq!(left["download"]["subscription"], "cancelled");
    assert_eq!(lock(&d.inner.pause).load(Ordering::SeqCst), RUNNING);
    assert_eq!(d.snapshot().unwrap().queue.items.len(), 1);
    assert_eq!(http("/setup/cancel", action("cancel"), a.to_string()).await.0, 200);
    assert_eq!(lock(&d.inner.pause).load(Ordering::SeqCst), PAUSED);
    held.unwrap()();
}

#[test]
fn queued_subscriptions_follow_promotion_and_clear_on_plan_failure() {
    let root = tempfile::tempdir().unwrap();
    let (d, plan) = fixture(root.path());
    let [a, b] = std::array::from_fn(|_| Uuid::new_v4());
    let mut held = None;
    let first = d.start_with(vec!["langid".into()], None, |run| {
        held = Some(run);
        Ok(())
    }).unwrap();
    let queued = d.enqueue_generation_for(&plan, Some(a)).unwrap();
    assert_eq!(queued.position, Some(1));
    assert_eq!(d.enqueue_generation_for(&plan, Some(b)).unwrap(), queued);
    assert_eq!(d.control_for(&queued.id, 1, "cancel", Some(a)).unwrap(), queued);
    let status = view(&d, b);
    assert!(status["active"].get("subscription").is_none());
    assert_eq!(status["queue"]["items"][1]["subscription"], "joined");
    d.control(&first.id, 1, "cancel").unwrap();
    lock(&d.inner.state).queue.items[1].transfer_target = Some("changed".into());
    held.unwrap()();
    let failed = d.active().unwrap();
    assert_eq!(failed.id, queued.id);
    assert_eq!(failed.error_code.as_deref(), Some("requirement_changed"));
    assert!(view(&d, b)["active"].get("subscription").is_none());
}
