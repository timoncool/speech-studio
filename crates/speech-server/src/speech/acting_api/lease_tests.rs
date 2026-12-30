use super::*;
use crate::jobs::JobKind;
use crate::speech;
use axum::body::{to_bytes, Body};
use lease::Ticket;
use std::time::{Duration, Instant};
use tower::ServiceExt;

const PRIVATE_MARKER: &str = "Private-lease-secret";

fn fixture() -> (tempfile::TempDir, AppState, Owner) {
    let root = tempfile::tempdir().unwrap();
    let workspace = root.path().join("workspace");
    std::fs::create_dir(&workspace).unwrap();
    std::fs::write(workspace.join("acting.json"), br#"{"m1":true,"m2":false}"#).unwrap();
    let state = AppState::new(root.path());
    let book = speech::from_text(PRIVATE_MARKER, &format!("{PRIVATE_MARKER} text."), "A");
    speech::save(&workspace, "book", &book).unwrap();
    let owner = Owner { window: "main".into(), editor: "one".into(), pid: "book".into() };
    (root, state, owner)
}

#[tokio::test]
async fn discovery() {
    if !crate::mcp::isolated_test("speech::acting_api::lease_tests::discovery") {
        return;
    }
    let (root, state, _) = fixture();
    let api = crate::build_router(state.clone());
    let request = |pid, editor, nonce, rev, close| {
        AppState::author_performance_request(8797, pid, editor, nonce, rev, close).unwrap()
    };
    let send = |req| api.clone().oneshot(req);
    let response = send(request("book", "one", None, Some(1), false)).await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(response.headers()["x-project-rev"], "1");
    assert_eq!(response.headers()["cache-control"], "no-store");
    let nonce = response.headers()[NONCE].to_str().unwrap().to_owned();
    let body: Value = serde_json::from_slice(&to_bytes(response.into_body(), 4096).await.unwrap()).unwrap();
    assert_eq!(body["pid"], "book");
    assert_eq!(body["rev"], 1);
    assert_eq!(body["capture"], false);
    assert_eq!(body["m2"], false);
    assert_eq!(body["ttl_seconds"], 600);
    let mut book = speech::load(&state.workspace, "book").unwrap();
    assert_eq!(body["blocks"][0]["id"], book.chapters[0].blocks[0].id);
    assert_eq!(body["linePrivateAuditionEnabled"], false);
    assert!(!body.to_string().contains(PRIVATE_MARKER) && !body.to_string().contains(&nonce));
    assert_eq!(send(request("missing", "one", None, None, false)).await.unwrap().status(), StatusCode::NOT_FOUND);
    let refresh = || request("book", "one", Some(&nonce), None, false);
    for case in ["forged", "agent", "live", "duplicate", "editor", "project", "context"] {
        let mut req = refresh();
        match case {
            "forged" => req.extensions_mut().clear(),
            "agent" => { req.headers_mut().insert("x-speech-agent", "1".parse().unwrap()); }
            "live" => { req.headers_mut().insert("x-speech-window", "live".parse().unwrap()); }
            "duplicate" => { req.headers_mut().append(NONCE, nonce.parse().unwrap()); }
            "editor" => req = request("book", "two", Some(&nonce), None, true),
            "project" => req = request("other", "one", Some(&nonce), None, false),
            _ => (),
        }
        let actor = if case == "context" { "agent" } else { "studio" };
        let response = app::RequestContext::new(actor.into(), None).run(send(req)).await.unwrap();
        assert_eq!(response.status(), StatusCode::FORBIDDEN, "{case}");
        assert!(!response.headers().contains_key(NONCE));
    }
    let doc: Value = serde_json::from_str(include_str!("../../../../../contracts/performance-v1/example.json")).unwrap();
    book.performance = Some(serde_json::from_value(json!({
        "schema":1,"characters":doc["characters"],"styles":doc["styles"]
    })).unwrap());
    speech::save(&state.workspace, "book", &book).unwrap();
    assert_eq!(send(request("book", "one", Some(&nonce), Some(1), false)).await.unwrap().status(), StatusCode::CONFLICT);
    let response = send(refresh()).await.unwrap();
    assert_eq!(response.headers()[NONCE], nonce);
    let body: Value = serde_json::from_slice(&to_bytes(response.into_body(), 4096).await.unwrap()).unwrap();
    assert_eq!(body["rev"], 2);
    assert_eq!(body["blocks"][0]["role_id"], doc["characters"][0]["id"]);
    assert_eq!(body["roles"][0], doc["characters"][0]["id"]);
    for _ in 0..2 {
        let response = send(request("book", "one", Some(&nonce), None, true)).await.unwrap();
        assert_eq!(response.status(), StatusCode::NO_CONTENT);
    }
    assert_eq!(send(refresh()).await.unwrap().status(), StatusCode::FORBIDDEN);
    assert!(!std::fs::read_to_string(state.workspace.join("book/project.json")).unwrap().contains(&nonce));
    std::fs::write(state.workspace.join("acting.json"), br#"{"m1":false,"m2":false}"#).unwrap();
    let disabled = crate::build_router(AppState::new(root.path()));
    assert_eq!(disabled.oneshot(refresh()).await.unwrap().status(), StatusCode::NOT_FOUND);
}

#[test]
fn late_discovery_cannot_restore_stale_access() {
    let leases = Leases::default();
    let owner = Owner { window: "main".into(), editor: "one".into(), pid: "book".into() };
    let start = Instant::now();
    leases.set_time(start);
    let nonce = leases.open(owner.clone(), None).unwrap();
    leases.discovery(nonce, 2, false, false).unwrap();
    assert_eq!(leases.discovery(nonce, 1, true, true).unwrap_err().status(), StatusCode::CONFLICT);
    assert_eq!(leases.with_editor(&owner, nonce, 2, |batch, private| Ok((batch, private))).unwrap(), (false, false));
    leases.close(&owner, nonce).unwrap();
    assert_eq!(leases.discovery(nonce, 2, true, true).unwrap_err().status(), StatusCode::FORBIDDEN);
    let fresh = leases.open(owner.clone(), None).unwrap();
    leases.set_time(start + lease::TTL);
    assert_eq!(leases.discovery(fresh, 2, true, true).unwrap_err().status(), StatusCode::FORBIDDEN);
}

#[test]
fn boundary() {
    let leases = Leases::default();
    let owner = Owner { window: "main".into(), editor: "one".into(), pid: "book".into() };
    let start = Instant::now();
    leases.set_time(start);
    let old = leases.open(owner.clone(), None).unwrap();
    let nonce = leases.open(owner.clone(), None).unwrap();
    assert_ne!(old, nonce);
    assert!(leases.verify(&owner, old).is_err());
    leases.close(&owner, old).unwrap();
    let other = Owner { window: "two".into(), ..owner.clone() };
    assert!(leases.close(&other, nonce).is_err());
    leases.set_time(start + Duration::from_millis(599999));
    assert_eq!(leases.open(owner.clone(), Some(nonce)).unwrap(), nonce);
    leases.set_time(start + Duration::from_secs(600));
    assert!(leases.verify(&owner, nonce).is_err());
    assert!(leases.close(&owner, nonce).is_err());
    assert_ne!(leases.open(owner, None).unwrap(), nonce);
}

#[tokio::test]
async fn exact_once() {
    let (_root, state, owner) = fixture();
    let leases = &state.acting_leases;
    let nonce = leases.open(owner.clone(), None).unwrap();
    let id = Uuid::new_v4();
    let begin = |rev, operation, content| Ticket::begin(&state, owner.clone(), nonce, rev, operation, id, content);
    assert!(begin(1, "a", b"x").is_err());
    app::RequestContext::new("window:main".into(), None).run(async {
        let ticket = begin(1, "a", b"x").unwrap().unwrap();
        let stale = begin(1, "b", b"x").unwrap().unwrap();
        assert!(begin(1, "a", b"x").unwrap().is_none());
        assert_eq!(begin(1, "a", b"y").err(), Some("request_conflict"));
        let mut book = speech::load(&state.workspace, "book").unwrap();
        book.name = "Saved".into();
        ticket.commit(&state, &book).unwrap();
        assert!(ticket.commit(&state, &book).is_err());
        assert!(begin(1, "a", b"x").unwrap().is_none());
        assert!(stale.commit(&state, &book).unwrap_err().starts_with(app::PROJECT_CHANGED));
        let late = begin(2, "c", b"x").unwrap().unwrap();
        leases.close(&owner, nonce).unwrap();
        assert!(late.commit(&state, &book).is_err());
        assert_eq!(speech::load(&state.workspace, "book").unwrap().name, "Saved");
        assert_eq!(app::project_revision_at(&state.workspace.join("book")).unwrap(), 2);
    }).await;
}

#[tokio::test]
async fn stale_ticket_never_enters_private_publication() {
    let (_root, state, owner) = fixture();
    let leases = &state.acting_leases;
    let nonce = leases.open(owner.clone(), None).unwrap();
    app::RequestContext::new("window:main".into(), None).run(async {
        let ticket = Ticket::begin(&state, owner.clone(), nonce, 1, "private", Uuid::new_v4(), b"x").unwrap().unwrap();
        let mut book = speech::load(&state.workspace, "book").unwrap();
        book.name = "New revision".into();
        speech::save(&state.workspace, "book", &book).unwrap();
        let error = speech::storage::with_write_snapshot(&state.workspace, "book", |_| {
            ticket.commit_locked(&state, || panic!("stale private publication"))
        }).unwrap_err();
        assert!(error.starts_with(app::PROJECT_CHANGED));
        leases.verify(&owner, nonce).unwrap();
        assert_eq!(app::project_revision_at(&state.workspace.join("book")).unwrap(), 2);
    }).await;
}

#[tokio::test]
async fn late_job() {
    let (_root, state, owner) = fixture();
    let leases = &state.acting_leases;
    let nonce = leases.open(owner.clone(), None).unwrap();
    let (release, wait) = std::sync::mpsc::channel::<()>();
    let unrelated = state.jobs.enqueue(crate::jobs::JobMeta::new(JobKind::VoiceTransfer, None), Box::new(move |_| {
        wait.recv_timeout(Duration::from_secs(10)).unwrap();
        Ok(json!({}))
    })).await.unwrap();
    app::RequestContext::new("window:main".into(), None).run(async {
        let ticket = Ticket::begin(&state, owner.clone(), nonce, 1, "a", Uuid::new_v4(), b"x").unwrap().unwrap();
        leases.close(&owner, nonce).unwrap();
        let job = ticket.enqueue(&state, JobKind::VoiceTransfer, |_, _| panic!("cancelled work ran")).await.unwrap();
        assert_eq!(state.jobs.wait(&job, 5).await.unwrap()["status"], "cancelled");
    }).await;
    release.send(()).unwrap();
    assert_eq!(state.jobs.wait(&unrelated, 5).await.unwrap()["status"], "done");
}

#[tokio::test]
async fn expired_before_job_id_never_starts_work() {
    let (_root, state, owner) = fixture();
    let leases = &state.acting_leases;
    let start = Instant::now();
    leases.set_time(start);
    let nonce = leases.open(owner.clone(), None).unwrap();
    app::RequestContext::new("window:main".into(), None).run(async {
        let ticket = Ticket::begin(&state, owner, nonce, 1, "a", Uuid::new_v4(), b"x").unwrap().unwrap();
        leases.set_time(start + lease::TTL);
        let job = ticket.enqueue(&state, JobKind::VoiceTransfer, |_, _| panic!("expired work ran")).await.unwrap();
        assert_eq!(state.jobs.wait(&job, 5).await.unwrap()["status"], "cancelled");
    }).await;
}

#[tokio::test]
async fn running_cancel_blocks_late_commit_and_replay() {
    let (_root, state, owner) = fixture();
    let leases = &state.acting_leases;
    let nonce = leases.open(owner.clone(), None).unwrap();
    let id = Uuid::new_v4();
    let (release, wait) = std::sync::mpsc::channel::<()>();
    let (running, started) = tokio::sync::oneshot::channel();
    let worker = state.clone();
    app::RequestContext::new("window:main".into(), None).run(async {
        let begin = || Ticket::begin(&state, owner.clone(), nonce, 1, "a", id, b"x");
        let ticket = begin().unwrap().unwrap();
        let job = ticket.enqueue(&state, JobKind::VoiceTransfer, move |ticket, _| {
            let mut book = speech::load(&worker.workspace, "book")?;
            book.name = "Late".into();
            running.send(()).unwrap();
            wait.recv_timeout(Duration::from_secs(10)).unwrap();
            ticket.commit(&worker, &book)?;
            Ok(json!({}))
        }).await.unwrap();
        started.await.unwrap();
        assert_eq!(state.jobs.cancel(&job).await.unwrap()["status"], "cancelling");
        release.send(()).unwrap();
        assert_eq!(state.jobs.wait(&job, 5).await.unwrap()["status"], "cancelled");
        assert!(begin().unwrap().is_none());
        assert_eq!(speech::load(&state.workspace, "book").unwrap().name, PRIVATE_MARKER);
        assert_eq!(app::project_revision_at(&state.workspace.join("book")).unwrap(), 1);
    }).await;
}

#[tokio::test]
async fn commit_wins() {
    let (_root, state, owner) = fixture();
    let leases = &state.acting_leases;
    let nonce = leases.open(owner.clone(), None).unwrap();
    let (release, wait) = std::sync::mpsc::channel::<()>();
    let (saved, published) = tokio::sync::oneshot::channel();
    let worker = state.clone();
    let job = app::RequestContext::new("window:main".into(), None).run(async {
        let ticket = Ticket::begin(&state, owner.clone(), nonce, 1, "a", Uuid::new_v4(), b"x").unwrap().unwrap();
        ticket.enqueue(&state, JobKind::VoiceTransfer, move |ticket, _| {
            let mut book = speech::load(&worker.workspace, "book")?;
            book.name = "Winner".into();
            ticket.commit(&worker, &book)?;
            saved.send(()).unwrap();
            wait.recv_timeout(Duration::from_secs(10)).unwrap();
            Ok(json!({}))
        }).await.unwrap()
    }).await;
    published.await.unwrap();
    leases.close(&owner, nonce).unwrap();
    assert_eq!(state.jobs.cancel(&job).await.unwrap_err(), crate::jobs::CancelError::Finished);
    release.send(()).unwrap();
    assert_eq!(state.jobs.wait(&job, 5).await.unwrap()["status"], "done");
    assert_eq!(speech::load(&state.workspace, "book").unwrap().name, "Winner");
}
