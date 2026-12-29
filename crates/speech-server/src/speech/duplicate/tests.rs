use super::*;
use crate::speech::project::{Chapter, Take};
use axum::{body::{to_bytes, Body}, extract::Request, Router};
use serde_json::{json, Value};
use tower::ServiceExt;

fn fixture() -> (tempfile::TempDir, AppState, Router) {
    let root = tempfile::tempdir().unwrap();
    let state = AppState::new(root.path());
    let mut book = crate::speech::from_text("Book", "word word", "Reader");
    let first = &mut book.chapters[0].blocks[0];
    first.id = "a".into();
    first.direction = "soft".into();
    first.lang = "en".into();
    let second = Block {
        id: "b".into(), text: "word word".into(), speaker: "Reader".into(),
        takes: vec![Take { n: 1, file: "b.wav".into(), duration: 1.0, ..Default::default() }],
        active: Some(1), pinned: Some(1), review: "approved".into(), approved_take: Some(1),
        start: Some(1.0), end: Some(2.0), cut_previous: true, ..Default::default()
    };
    book.chapters.push(Chapter { id: "second".into(), title: "Two".into(), blocks: vec![second] });
    storage::save(&state.workspace, "book", &book).unwrap();
    storage::edit_ipa(&state.workspace, "book", 1, notes::Change::Create {
        source: notes::Occurrence {
            block_id: "a".into(), digest: crate::performance::types::digest("word word"),
            from: 5, to: 9, expected: "word".into(),
        },
        ipa: "PRIVATE".into(),
    }).unwrap();
    let api = crate::build_router(state.clone());
    (root, state, api)
}

fn request(body: Value) -> Request {
    let mut req = AppState::author_ipa_request(8797, "book", "a", 2, Some(body)).unwrap();
    *req.uri_mut() = "/projects/book/duplicate-blocks".parse().unwrap();
    req.headers_mut().remove("x-project-rev");
    req
}

async fn send(api: &Router, req: Request, status: StatusCode) -> Value {
    let response = api.clone().oneshot(req).await.unwrap();
    assert_eq!(response.status(), status);
    if status == StatusCode::OK {
        assert_eq!(response.headers()["x-project-rev"], "3");
    }
    let bytes = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    assert!(!String::from_utf8_lossy(&bytes).contains("PRIVATE"));
    serde_json::from_slice(&bytes).unwrap()
}

#[tokio::test]
async fn mixed_selection_reopens_in_book_order() {
    if !crate::mcp::isolated_test("speech::duplicate::tests::mixed_selection_reopens_in_book_order") {
        return;
    }
    let (_root, state, api) = fixture();
    let open = || storage::load(&state.workspace, "book").unwrap();
    let before = open();
    let mut events = app::subscribe_project_events();
    let result = send(&api, request(json!({"revision":2,"ids":["b","a"]})), StatusCode::OK).await;
    let event: Value = serde_json::from_str(&events.try_recv().unwrap()).unwrap();
    assert_eq!(event, json!({"changed":"project","pid":"book","rev":3,"by":"window:main","job":false}));
    assert!(events.try_recv().is_err());
    let ids = result["ids"].as_array().unwrap();
    assert_eq!(ids.len(), 2);
    let after = open();
    let get = axum::http::Request::get("/projects/book").header("host", "localhost")
        .header("x-speech-window", "main").body(Body::empty()).unwrap();
    assert_eq!(result["project"], send(&api, get, StatusCode::OK).await);
    assert!(result["project"].get("ipa_annotations").is_none());
    for (i, chapter) in after.chapters.iter().enumerate() {
        assert_eq!(chapter.blocks.len(), 2);
        assert_eq!(chapter.blocks[0], before.chapters[i].blocks[0]);
        let copy = &chapter.blocks[1];
        assert_eq!(ids[i], copy.id);
        assert_eq!(copy.text, "word word");
        assert!(copy.takes.is_empty() && copy.active.is_none() && copy.pinned.is_none());
        assert!(copy.review.is_empty() && copy.approved_take.is_none());
        assert!(!copy.cut_previous && copy.start.is_none() && copy.end.is_none());
    }
    let copy = &after.chapters[0].blocks[1];
    assert_eq!((&*copy.direction, &*copy.lang), ("soft", "en"));
    let original = notes::current("book", &before, "a").unwrap();
    let duplicated = notes::current("book", &after, &copy.id).unwrap();
    assert_eq!(duplicated.len(), 1);
    assert_ne!(original[0].id, duplicated[0].id);
    assert_eq!(duplicated[0].ipa, "PRIVATE");
    assert_eq!((duplicated[0].source.from, duplicated[0].source.to), (5, 9));
    assert!(notes::current("book", &after, ids[1].as_str().unwrap()).unwrap().is_empty());
    let remove = json!({"change":{"remove":{"id":duplicated[0].id}}});
    let req = AppState::author_ipa_request(8797, "book", &copy.id, 3, Some(remove)).unwrap();
    assert_eq!(api.oneshot(req).await.unwrap().status(), StatusCode::OK);
    let edited = open();
    assert!(notes::current("book", &edited, &copy.id).unwrap().is_empty());
    assert!(notes::current("book", &edited, "a").unwrap() == original);
}

#[tokio::test]
async fn rejects_whole_batch_and_untrusted_callers() {
    if !crate::mcp::isolated_test("speech::duplicate::tests::rejects_whole_batch_and_untrusted_callers") {
        return;
    }
    let (_root, state, api) = fixture();
    let dir = state.workspace.join("book");
    let read = || std::fs::read(dir.join("project.json")).unwrap();
    let before = read();
    for ids in [json!([]), json!(["a","a"]), json!(["a","missing"]), json!([" "])] {
        send(&api, request(json!({"revision":2,"ids":ids})), StatusCode::UNPROCESSABLE_ENTITY).await;
    }
    for body in [json!([2,["a"]]), json!({"ids":["a"]}), json!({"revision":2,"ids":[1]}),
        json!({"revision":2,"ids":["a"],"ipa":"PRIVATE"})] {
        send(&api, request(body), StatusCode::BAD_REQUEST).await;
    }
    let valid = || request(json!({"revision":2,"ids":["a"]}));
    let mut agent = valid();
    agent.headers_mut().insert("x-speech-agent", "1".parse().unwrap());
    let mut forged = valid();
    forged.extensions_mut().clear();
    for req in [agent, forged] {
        send(&api, req, StatusCode::FORBIDDEN).await;
    }
    for name in ["duplicate_blocks", "project_duplicate_blocks"] {
        assert!(!app::agent::tools().iter().any(|tool| tool.name == name));
        assert!(app::agent::chat_call(name, &json!({"pid":"book","revision":2,"ids":["a"]})).await.is_err());
    }
    std::fs::create_dir(dir.join("project.json.tmp")).unwrap();
    send(&api, valid(), StatusCode::SERVICE_UNAVAILABLE).await;
    assert_eq!(read(), before);
    assert_eq!(app::project_revision_at(&dir).unwrap(), 2);
}

#[tokio::test]
async fn exact_revision_has_one_winner() {
    if !crate::mcp::isolated_test("speech::duplicate::tests::exact_revision_has_one_winner") {
        return;
    }
    let (_root, state, api) = fixture();
    let run = || api.clone().oneshot(request(json!({"revision":2,"ids":["a"]})));
    let (left, right) = tokio::join!(run(), run());
    let codes = [left.unwrap().status(), right.unwrap().status()];
    assert!(codes.contains(&StatusCode::OK) && codes.contains(&StatusCode::CONFLICT));
    assert_eq!(app::project_revision_at(&state.workspace.join("book")).unwrap(), 3);
    assert_eq!(storage::load(&state.workspace, "book").unwrap().blocks().count(), 3);
}

#[tokio::test]
async fn damaged_active_range_is_not_absent() {
    if !crate::mcp::isolated_test("speech::duplicate::tests::damaged_active_range_is_not_absent") {
        return;
    }
    let (_root, state, api) = fixture();
    let dir = state.workspace.join("book");
    let file = dir.join("project.json");
    let mut raw: Value = serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
    raw["ipa_annotations"]["entries"][0]["source"]["expected"] = json!("xxxx");
    let bytes = serde_json::to_vec(&raw).unwrap();
    std::fs::write(&file, &bytes).unwrap();
    send(&api, request(json!({"revision":2,"ids":["b","a"]})), StatusCode::UNPROCESSABLE_ENTITY).await;
    assert_eq!(std::fs::read(file).unwrap(), bytes);
    assert_eq!(app::project_revision_at(&dir).unwrap(), 2);
}

#[tokio::test]
async fn redo_needs_author_rebind() {
    if !crate::mcp::isolated_test("speech::duplicate::tests::redo_needs_author_rebind") {
        return;
    }
    let (_root, state, api) = fixture();
    let open = || storage::load(&state.workspace, "book").unwrap();
    let before = serde_json::to_value(open()).unwrap();
    let result = send(&api, request(json!({"revision":2,"ids":["a"]})), StatusCode::OK).await;
    let id = result["ids"][0].as_str().unwrap();
    let put = |rev: u64, value: &Value| axum::http::Request::put("/projects/book")
        .header("host", "localhost").header("x-speech-window", "main")
        .header("x-project-rev", rev).header("content-type", "application/json")
        .body(Body::from(value.to_string())).unwrap();
    assert_eq!(api.clone().oneshot(put(3, &before)).await.unwrap().status(), StatusCode::OK);
    assert!(open().blocks().all(|block| block.id != id));
    assert_eq!(api.clone().oneshot(put(4, &result["project"])).await.unwrap().status(), StatusCode::OK);
    let restored = open();
    assert!(notes::current("book", &restored, id).unwrap().is_empty());
    let stale = restored.ipa_annotations.as_ref().unwrap().for_block(id).next().unwrap();
    assert!(stale.stale);
    let mut forged = result["project"].clone();
    forged["ipa_annotations"] = json!(restored.ipa_annotations);
    send(&api, put(5, &forged), StatusCode::BAD_REQUEST).await;
    let again = api.clone().oneshot(request(json!({"revision":5,"ids":[id]}))).await.unwrap();
    assert_eq!(again.status(), StatusCode::OK);
    let after = open();
    let new_id = &after.chapters[0].blocks[2].id;
    assert_eq!(after.ipa_annotations.as_ref().unwrap().for_block(new_id).count(), 0);
    let change = json!({"change":{"rebind":{"id":stale.id,"source":stale.source,"ipa":stale.ipa}}});
    let req = AppState::author_ipa_request(8797, "book", id, 6, Some(change)).unwrap();
    assert_eq!(api.oneshot(req).await.unwrap().status(), StatusCode::OK);
    assert_eq!(notes::current("book", &open(), id).unwrap()[0].id, stale.id);
}
