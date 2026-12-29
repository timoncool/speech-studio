use super::*;
use crate::speech;
use axum::body::{Body, to_bytes};
use axum::http::Method;
use tower::ServiceExt;

struct Fixture {
    _root: tempfile::TempDir,
    state: AppState,
    api: axum::Router,
    nonce: String,
    block: String,
}

impl Fixture {
    async fn new() -> Self {
        let root = tempfile::tempdir().unwrap();
        let workspace = root.path().join("workspace");
        std::fs::create_dir(&workspace).unwrap();
        std::fs::write(workspace.join("acting.json"), br#"{"m1":true,"m2":false}"#).unwrap();
        let state = AppState::new(root.path());
        let book = speech::from_text("Book", "Text.", "A");
        speech::save(&workspace, "book", &book).unwrap();
        let block = book.blocks().next().unwrap().id.clone();
        let api = crate::build_router(state.clone());
        let open = AppState::author_performance_request(8797, "book", "one", None, None, false).unwrap();
        let response = api.clone().oneshot(open).await.unwrap();
        let nonce = response.headers()[NONCE].to_str().unwrap().to_owned();
        Self { _root: root, state, api, nonce, block }
    }

    fn request(&self, action: &str, rev: u64, mut body: Value) -> Request {
        let mut req = AppState::author_performance_request(8797, "book", "one", Some(&self.nonce), Some(rev), false).unwrap();
        *req.uri_mut() = format!("/projects/book/performance/capture/{action}").parse().unwrap();
        *req.method_mut() = if body.get("confirmed").is_some() { Method::DELETE } else { Method::POST };
        req.headers_mut().insert(header::CONTENT_TYPE, "application/json".parse().unwrap());
        if body.get("request_id").is_none() {
            body["request_id"] = json!(Uuid::new_v4().to_string());
        }
        *req.body_mut() = Body::from(body.to_string());
        req
    }

    async fn send(&self, req: Request, status: StatusCode) -> Value {
        let response = self.api.clone().oneshot(req).await.unwrap();
        let actual = response.status();
        let bytes = to_bytes(response.into_body(), 2048).await.unwrap();
        assert_eq!(actual, status, "{}", String::from_utf8_lossy(&bytes));
        if bytes.is_empty() { return Value::Null; }
        serde_json::from_slice(&bytes).unwrap()
    }

    async fn start(&self, storage: &str) -> String {
        let body = json!({"block_id":self.block,"purpose":"style","sample_lang":"en","storage":storage});
        self.send(self.request("start", 1, body), StatusCode::OK).await["ticket"].as_str().unwrap().into()
    }

    async fn ready(&self, storage: &str) -> Value {
        let id = self.start(storage).await;
        let stopped = self.send(self.request("stop", 1, json!({"ticket":id})), StatusCode::OK).await;
        assert_eq!(stopped, json!({"frames":3,"sample_rate":16000}));
        json!({"ticket":id,"from":1,"to":2,"purpose":"style","storage":storage,
            "consent":true,"request_id":Uuid::new_v4().to_string()})
    }

    async fn consume(&self, ticket: &str, revision: u64) {
        let headers = self.request("stop", revision, json!({})).headers().clone();
        let take = |block: &str, role: Option<&str>| self.state.acting_leases.captures.take_signal(
            &self.state, &headers, "book".into(), revision, Uuid::parse_str(ticket).unwrap(), block, role);
        app::RequestContext::new("window:main".into(), Some(revision)).run(async {
            assert_eq!(take("other", None).unwrap_err(), "acting_forbidden");
            assert_eq!(take(&self.block, Some("other")).unwrap_err(), "acting_forbidden");
            let (sample, pcm) = take(&self.block, None).unwrap();
            assert_eq!((sample.audio.from, sample.audio.to, pcm.len()), (1, 2, 1));
            assert!((pcm[0] - 0.5).abs() < 0.001);
            assert!(take(&self.block, None).is_err());
        }).await;
    }
}

#[tokio::test]
async fn close_during_confirm_replay_revokes_reply_not_commit() {
    if !crate::mcp::isolated_test("speech::acting_api::capture_tests::close_during_confirm_replay_revokes_reply_not_commit") {
        return;
    }
    let f = Fixture::new().await;
    let body = f.ready("project").await;
    f.send(f.request("confirm", 1, body.clone()), StatusCode::OK).await;
    let workspace = f.state.workspace.clone();
    let (locked, ready) = tokio::sync::oneshot::channel();
    let (release, wait) = std::sync::mpsc::channel();
    let writer = tokio::task::spawn_blocking(move || {
        speech::storage::with_snapshot_lock(&workspace, "book", false, |_| {
            locked.send(()).unwrap();
            wait.recv_timeout(std::time::Duration::from_secs(10)).unwrap();
            Ok(())
        }).unwrap();
    });
    ready.await.unwrap();
    let waiting = std::sync::Arc::new(tokio::sync::Notify::new());
    let mut replay = f.request("confirm", 1, body.clone());
    replay.extensions_mut().insert(waiting.clone());
    let pending = tokio::spawn(f.api.clone().oneshot(replay));
    tokio::time::timeout(std::time::Duration::from_secs(5), waiting.notified()).await.unwrap();
    let close = AppState::author_performance_request(8797, "book", "one", Some(&f.nonce), None, true).unwrap();
    f.send(close, StatusCode::NO_CONTENT).await;
    release.send(()).unwrap();
    writer.await.unwrap();
    assert_eq!(pending.await.unwrap().unwrap().status(), StatusCode::FORBIDDEN);
    let book = speech::load(&f.state.workspace, "book").unwrap();
    let samples = book.performance.unwrap().samples.unwrap();
    assert_eq!(samples.len(), 1);
    assert_eq!(body["ticket"], samples[0].id);
    assert!(samples[0].consent);
}

#[tokio::test]
async fn altered_frame_outside_consent_blocks_signal_without_consuming_it() {
    if !crate::mcp::isolated_test("speech::acting_api::capture_tests::altered_frame_outside_consent_blocks_signal_without_consuming_it") {
        return;
    }
    let f = Fixture::new().await;
    let body = f.ready("project").await;
    f.send(f.request("confirm", 1, body.clone()), StatusCode::OK).await;
    let ticket = body["ticket"].as_str().unwrap();
    let book = speech::load(&f.state.workspace, "book").unwrap();
    let sample = &book.performance.as_ref().unwrap().samples.as_ref().unwrap()[0];
    let dir = f.state.workspace.join("book");
    let op = speech::storage::operation_id(&dir, sample).unwrap();
    let source = dir.join(format!("performance-{op}.wav"));
    let original = std::fs::read(&source).unwrap();
    let altered = crate::audio::wavio::encode_wav(&[0.25, 0.5, 0.0], 16000, 1);
    std::fs::write(&source, altered).unwrap();
    let headers = f.request("stop", 2, json!({})).headers().clone();
    app::RequestContext::new("window:main".into(), Some(2)).run(async {
        let result = f.state.acting_leases.captures.take_signal(
            &f.state, &headers, "book".into(), 2, Uuid::parse_str(ticket).unwrap(), &f.block, None);
        assert_eq!(result.unwrap_err(), "acting_unavailable");
    }).await;
    std::fs::write(source, original).unwrap();
    f.consume(ticket, 2).await;
}

#[tokio::test]
async fn private_capture_guards_and_close() {
    if !crate::mcp::isolated_test("speech::acting_api::capture_tests::private_capture_guards_and_close") { return; }
    let f = Fixture::new().await;
    let id = f.start("session").await;
    let stop = |rev| f.request("stop", rev, json!({"ticket":id}));
    let mut local = stop(1);
    local.extensions_mut().clear();
    let mut other = stop(1);
    other.headers_mut().insert("x-speech-window", "other".parse().unwrap());
    for req in [local, other] { f.send(req, StatusCode::FORBIDDEN).await; }
    f.send(stop(2), StatusCode::CONFLICT).await;
    let close = AppState::author_performance_request(8797, "book", "one", Some(&f.nonce), None, true).unwrap();
    f.send(close, StatusCode::NO_CONTENT).await;
    f.send(stop(1), StatusCode::FORBIDDEN).await;
}

#[tokio::test]
async fn project_consent_replay_and_delete() {
    if !crate::mcp::isolated_test("speech::acting_api::capture_tests::project_consent_replay_and_delete") { return; }
    let f = Fixture::new().await;
    let body = f.ready("project").await;
    let ticket = body["ticket"].as_str().unwrap();
    for (key, value) in [("consent", json!(false)), ("storage", json!("session")), ("to", json!(4)), ("path", json!("file"))] {
        let mut bad = body.clone();
        bad["request_id"] = json!(Uuid::new_v4().to_string());
        bad[key] = value;
        f.send(f.request("confirm", 1, bad), StatusCode::BAD_REQUEST).await;
    }
    assert!(speech::load(&f.state.workspace, "book").unwrap().performance.is_none());
    for _ in 0..2 {
        let reply = f.send(f.request("confirm", 1, body.clone()), StatusCode::OK).await;
        assert_eq!(reply, json!({"sample_id":ticket,"storage":"project"}));
    }
    let mut changed = body.clone();
    changed["from"] = json!(0);
    f.send(f.request("confirm", 1, changed), StatusCode::CONFLICT).await;
    f.send(f.request("cancel", 2, json!({"ticket":ticket})), StatusCode::CONFLICT).await;
    f.consume(ticket, 2).await;
    f.send(f.request(ticket, 2, json!({"ticket":ticket,"confirmed":true})), StatusCode::OK).await;
    let doc = speech::load(&f.state.workspace, "book").unwrap().performance.unwrap();
    assert!(!doc.samples.unwrap()[0].consent);
}

#[tokio::test]
async fn temporary_intervals_and_early_cancel() {
    if !crate::mcp::isolated_test("speech::acting_api::capture_tests::temporary_intervals_and_early_cancel") { return; }
    let f = Fixture::new().await;
    let id = f.start("session").await;
    f.send(f.request("cancel", 1, json!({"ticket":id})), StatusCode::OK).await;
    f.send(f.request("stop", 1, json!({"ticket":id})), StatusCode::CONFLICT).await;
    for storage in ["session", "parameters"] {
        let body = f.ready(storage).await;
        f.send(f.request("confirm", 1, body.clone()), StatusCode::OK).await;
        f.consume(body["ticket"].as_str().unwrap(), 1).await;
    }
    assert!(speech::load(&f.state.workspace, "book").unwrap().performance.is_none());
}

#[tokio::test]
async fn line_source_and_revision() {
    if !crate::mcp::isolated_test("speech::acting_api::capture_tests::line_source_and_revision") { return; }
    let f = Fixture::new().await;
    let body = json!({"block_id":f.block,"purpose":"line","sample_lang":"en","storage":"project",
        "reading":{"id":f.block,"rev":1,"digest":crate::performance::types::digest("Text.")}});
    let started = f.send(f.request("start", 1, body), StatusCode::OK).await;
    f.send(f.request("stop", 1, started.clone()), StatusCode::OK).await;
    let confirm = json!({"ticket":started["ticket"],"from":1,"to":2,"purpose":"line","storage":"project","consent":true});
    f.send(f.request("confirm", 1, confirm), StatusCode::OK).await;
    f.consume(started["ticket"].as_str().unwrap(), 2).await;
}

#[tokio::test]
async fn deletion_keeps_accepted_take() {
    if !crate::mcp::isolated_test("speech::acting_api::capture_tests::deletion_keeps_accepted_take") { return; }
    use speech::storage;
    let f = Fixture::new().await;
    let ws = &f.state.workspace;
    let (book, wav, _) = storage::performance_tests::recording(ws, "other");
    storage::with_writer(ws, "other", 1, |_| {
        let sample = &book.performance.as_ref().unwrap().samples.as_ref().unwrap()[0];
        storage::save_samples(ws, "other", &book, &[(sample, &wav)])
    }).unwrap();
    let owner = Owner { window: "main".into(), editor: "one".into(), pid: "other".into() };
    let nonce = f.state.acting_leases.open(owner.clone(), None).unwrap();
    app::RequestContext::new("window:main".into(), Some(2)).run(async {
        let ticket = lease::Ticket::begin(&f.state, owner, nonce, 2, "performance/capture",
            Uuid::new_v4(), b"delete").unwrap().unwrap();
        storage::delete_sample_guarded(ws, "other", "demo-17", 2,
            |publish| ticket.commit_locked(&f.state, publish)).unwrap();
    }).await;
    let saved = speech::load(ws, "other").unwrap();
    let (history, _) = saved.acting_history("b17", 1).unwrap();
    assert_eq!(history.qc, crate::performance::types::Qc::Unavailable);
    assert!(!history.reproducible);
    assert_eq!(saved.blocks().next().unwrap().takes.len(), 1);
}

#[tokio::test]
async fn changed_revision_releases_recorder() {
    if !crate::mcp::isolated_test("speech::acting_api::capture_tests::changed_revision_releases_recorder") { return; }
    let f = Fixture::new().await;
    let mut revision = 1;
    for (action, current, status) in [
        ("stop", false, StatusCode::CONFLICT),
        ("cancel", false, StatusCode::CONFLICT),
        ("stop", true, StatusCode::CONFLICT),
        ("cancel", true, StatusCode::OK),
    ] {
        let body = json!({"block_id":f.block,"purpose":"style","sample_lang":"en","storage":"project"});
        let started = f.send(f.request("start", revision, body), StatusCode::OK).await;
        let ws = &f.state.workspace;
        let mut book = speech::load(ws, "book").unwrap();
        book.name = format!("Revision {revision}");
        speech::save(ws, "book", &book).unwrap();
        revision += 1;
        let expected = if current { revision } else { revision - 1 };
        f.send(f.request(action, expected, started.clone()), status).await;
        f.send(f.request("stop", revision, started), StatusCode::CONFLICT).await;
    }
    assert!(speech::load(&f.state.workspace, "book").unwrap().performance.is_none());
}

#[tokio::test]
async fn cancellation_wins_while_confirmation_waits_for_writer() {
    if !crate::mcp::isolated_test("speech::acting_api::capture_tests::cancellation_wins_while_confirmation_waits_for_writer") {
        return;
    }
    let f = Fixture::new().await;
    for storage in ["project", "parameters"] {
        let body = f.ready(storage).await;
        let (locked, ready) = tokio::sync::oneshot::channel();
        let (release, wait) = std::sync::mpsc::channel();
        let workspace = f.state.workspace.clone();
        let writer = tokio::task::spawn_blocking(move || {
            speech::storage::with_snapshot_lock(&workspace, "book", false, |_| {
                locked.send(()).unwrap();
                wait.recv_timeout(std::time::Duration::from_secs(10)).unwrap();
                Ok(())
            }).unwrap();
        });
        ready.await.unwrap();
        let waiting = std::sync::Arc::new(tokio::sync::Notify::new());
        let mut confirm = f.request("confirm", 1, body.clone());
        confirm.extensions_mut().insert(waiting.clone());
        let pending = tokio::spawn(f.api.clone().oneshot(confirm));
        tokio::time::timeout(std::time::Duration::from_secs(5), waiting.notified()).await.unwrap();
        let cancel = f.request("cancel", 1, json!({"ticket":body["ticket"]}));
        tokio::time::timeout(std::time::Duration::from_secs(5), f.send(cancel, StatusCode::OK)).await.unwrap();
        release.send(()).unwrap();
        writer.await.unwrap();
        assert_eq!(pending.await.unwrap().unwrap().status(), StatusCode::CONFLICT);
        f.send(f.request("confirm", 1, body), StatusCode::CONFLICT).await;
        assert_eq!(app::project_revision_at(&f.state.workspace.join("book")).unwrap(), 1);
        assert!(speech::load(&f.state.workspace, "book").unwrap().performance.is_none());
    }
}
