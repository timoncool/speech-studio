use super::{AppState, AxPath, IntoResponse, Json, Response, State, StatusCode};
use crate::app::{self, refuse, PROJECT_CHANGED};
use crate::speech::{acting_api::Expected, ipa_annotations as notes, say::archive, storage};
use axum::{http::HeaderMap, Extension};
use serde::Deserialize;
use serde_json::{json, Value};

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum Action {
    Preview(notes::Change),
    Change(notes::Change),
}

pub(crate) async fn get(
    State(state): State<AppState>, AxPath(ids): AxPath<(String, String)>,
    Extension(Expected(rev)): Extension<Expected>, headers: HeaderMap,
) -> Response {
    run(state, ids, rev, headers, None).await
}

pub(crate) async fn post(
    State(state): State<AppState>, AxPath(ids): AxPath<(String, String)>,
    Extension(Expected(rev)): Extension<Expected>, headers: HeaderMap,
    body: Result<axum::body::Bytes, axum::extract::rejection::BytesRejection>,
) -> Response {
    let bytes = match body {
        Ok(bytes) => bytes,
        Err(error) => return refuse(error.status(), "bad_request", "body"),
    };
    // Derived struct visitors also accept positional sequences. Keep typed parsing
    // on the original bytes so duplicate keys cannot disappear into a JSON map.
    let named = serde_json::from_slice::<Value>(&bytes).is_ok_and(|body| {
        let Some(operation) = body.as_object().and_then(|fields| fields.values().next()) else { return false };
        let Some(payload) = operation.as_object().and_then(|fields| fields.values().next()) else { return false };
        payload.is_object() && payload.get("source").is_none_or(Value::is_object)
    });
    if !named {
        return refuse(StatusCode::BAD_REQUEST, "bad_request", "operation");
    }
    let Ok(action) = serde_json::from_slice(&bytes) else {
        return refuse(StatusCode::BAD_REQUEST, "bad_request", "operation");
    };
    run(state, ids, rev, headers, Some(action)).await
}

async fn run(
    state: AppState, (pid, bid): (String, String), rev: Option<u64>, headers: HeaderMap, action: Option<Action>,
) -> Response {
    if app::agent::by_agent(&headers) || app::current_actor() != "window:main" {
        return refuse(StatusCode::FORBIDDEN, "acting_window_only", "window");
    }
    let Some(rev) = rev else {
        return refuse(StatusCode::BAD_REQUEST, "invalid_revision", "revision");
    };
    if !crate::platform::workspace::is_pid(&pid) || bid.trim().is_empty() {
        return refuse(StatusCode::BAD_REQUEST, "bad_request", "target");
    }
    let result = tokio::task::spawn_blocking(app::carry(move || {
        let workspace = &state.workspace;
        let dir = workspace.join(&pid);
        if archive::card(workspace, &pid).is_some() {
            return Err("protected IPA block".into());
        }
        let (mut book, digest, writable) = storage::with_snapshot_lock(workspace, &pid, false, |snapshot| {
            if app::project_revision_at(&dir)? != rev {
                return Err(PROJECT_CHANGED.into());
            }
            notes::check_identity(workspace, &pid)?;
            let path = crate::speech::project_path(workspace, &pid);
            let exists = match snapshot.get(&path) {
                Some(previous) => previous.is_some(),
                None => path.try_exists().map_err(|_| "invalid document")?,
            };
            if !exists { return Err("missing IPA project".into()); }
            let book = storage::load_snapshot(workspace, &pid, snapshot)?;
            if app::project_revision_at(&dir)? != rev {
                return Err(PROJECT_CHANGED.into());
            }
            let (digest, writable) = notes::target(&book, &bid)?;
            Ok((book, digest, writable))
        })?;
        let Some(action) = action else {
            let active = notes::current(&pid, &book, &bid)?;
            let stale: Vec<_> = book.ipa_annotations.iter().flat_map(|doc| doc.for_block(&bid))
                .filter(|note| note.stale).collect();
            return Ok(json!({"pid":pid,"block_id":bid,"rev":rev,"digest":digest,"writable":writable,
                "entries":active,"stale":stale}));
        };
        let preview = matches!(action, Action::Preview(_));
        let (Action::Preview(change) | Action::Change(change)) = action;
        let checked = notes::Change::Author { workspace: workspace.to_path_buf(), bid, digest, change: Box::new(change) };
        if preview {
            checked.apply(&pid, &mut book)?;
            return Ok(json!({"rev":rev,"preview":true}));
        }
        let id = storage::edit_ipa(workspace, &pid, rev, checked)?;
        Ok::<Value, String>(json!({"rev":rev + 1,"id":id}))
    })).await;
    match result {
        Ok(Ok(value)) => ([("x-project-rev", value["rev"].to_string())], Json(value)).into_response(),
        Ok(Err(e)) if e.starts_with(PROJECT_CHANGED) => refuse(StatusCode::CONFLICT, PROJECT_CHANGED, "revision"),
        Ok(Err(e)) if e == AppState::IMPORT_PENDING => AppState::import_error(e),
        Ok(Err(e)) => match e.as_str() {
            "protected IPA block" => refuse(StatusCode::FORBIDDEN, "protected_block", "block"),
            "missing IPA project" | "missing IPA block" | "missing IPA note" =>
                refuse(StatusCode::NOT_FOUND, "not_found", "target"),
            "invalid IPA digest" | "invalid IPA note" | "wrong IPA block" =>
                refuse(StatusCode::BAD_REQUEST, "bad_request", "annotation"),
            "invalid IPA occurrence" | "invalid IPA range" | "invalid IPA start" | "IPA occurrence mismatch"
            | "IPA range splits a grapheme" | "duplicate IPA occurrence" =>
                refuse(StatusCode::UNPROCESSABLE_ENTITY, "invalid_range", "source"),
            _ => refuse(StatusCode::SERVICE_UNAVAILABLE, "project_unavailable", "project"),
        },
        Err(_) => refuse(StatusCode::INTERNAL_SERVER_ERROR, "project_unavailable", "project"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{body::{to_bytes, Body}, extract::Request, Router};
    use tower::ServiceExt;

    fn fixture() -> (tempfile::TempDir, AppState, Router) {
        let root = tempfile::tempdir().unwrap();
        let state = AppState::new(root.path());
        let mut book = crate::speech::from_text("Book", "word word", "Reader");
        book.chapters[0].blocks[0].id = "line".into();
        storage::save(&state.workspace, "ipanotes", &book).unwrap();
        let api = crate::build_router(state.clone());
        (root, state, api)
    }

    fn author(rev: u64, action: Option<Value>) -> Request {
        AppState::author_ipa_request(8797, "ipanotes", "line", rev, action).unwrap()
    }

    fn public(path: &str, rev: u64, value: Option<Value>) -> Request {
        let builder = axum::http::Request::builder().uri(path).header("host", "localhost")
            .header("x-speech-window", "main").header("x-project-rev", rev);
        match value {
            Some(body) => builder.method("PUT").header("content-type", "application/json")
                .body(Body::from(body.to_string())).unwrap(),
            None => builder.body(Body::empty()).unwrap(),
        }
    }

    async fn send(api: &Router, request: Request, status: StatusCode) -> Value {
        let response = api.clone().oneshot(request).await.unwrap();
        assert_eq!(response.status(), status);
        let bytes = to_bytes(response.into_body(), usize::MAX).await.unwrap();
        serde_json::from_slice(&bytes).unwrap()
    }

    fn create(view: &Value) -> Value {
        json!({"create":{"source":{"block_id":"line","digest":view["digest"],"from":5,"to":9,"expected":"word"},
            "ipa":"wɜːd"}})
    }

    #[tokio::test]
    async fn private_before_first_take() {
        if !crate::mcp::isolated_test("speech::api::ipa_annotations::tests::private_before_first_take") {
            return;
        }
        let (_root, state, api) = fixture();
        let view = send(&api, author(1, None), StatusCode::OK).await;
        assert_eq!(view["entries"], json!([]));
        assert_eq!(view["writable"], true);
        let op = create(&view);
        for body in [None, Some(json!({"preview":op})), Some(json!({"change":op}))] {
            let mut spoof = author(1, body.clone());
            spoof.extensions_mut().clear();
            let mut agent = author(1, body.clone());
            agent.headers_mut().insert("x-speech-agent", "1".parse().unwrap());
            let mut other = author(1, body);
            other.headers_mut().insert("x-speech-window", "other".parse().unwrap());
            for request in [spoof, agent, other] {
                send(&api, request, StatusCode::FORBIDDEN).await;
            }
        }
        let mut invalid = op.clone();
        invalid["create"]["source"]["expected"] = json!("WORD");
        send(&api, author(1, Some(json!({"change":invalid}))), StatusCode::UNPROCESSABLE_ENTITY).await;
        send(&api, author(1, Some(json!({"change":op,"preview":op}))), StatusCode::BAD_REQUEST).await;
        let mut events = app::subscribe_project_events();
        send(&api, author(1, Some(json!({"preview":op}))), StatusCode::OK).await;
        assert_eq!(app::project_revision_at(&state.workspace.join("ipanotes")).unwrap(), 1);
        assert!(!std::iter::from_fn(|| events.try_recv().ok()).any(|event| event.contains("ipanotes")));
        let saved = send(&api, author(1, Some(json!({"change":op}))), StatusCode::OK).await;
        assert_eq!(saved["rev"], 2);
        let event = std::iter::from_fn(|| events.try_recv().ok()).find(|e| e.contains("ipanotes")).unwrap();
        assert!(!event.contains("wɜːd") && !event.contains("digest"));
        let path = "/projects/ipanotes";
        let book = send(&api, public(path, 2, None), StatusCode::OK).await;
        assert!(book.get("ipa_annotations").is_none() && !book.to_string().contains("wɜːd"));
        let mut forged = book.clone();
        forged["ipa_annotations"] = Value::Null;
        send(&api, public(path, 2, Some(forged)), StatusCode::BAD_REQUEST).await;
        let reply = send(&api, public(path, 2, Some(book)), StatusCode::OK).await;
        assert!(reply.get("ipa_annotations").is_none() && !reply.to_string().contains("wɜːd"));
        let view = send(&api, author(3, None), StatusCode::OK).await;
        assert_eq!(view["entries"][0]["source"], op["create"]["source"]);
        assert_eq!(view["entries"][0]["ipa"], "wɜːd");
        let remove = json!({"change":{"remove":{"id":saved["id"]}}});
        send(&api, author(3, Some(remove)), StatusCode::OK).await;
        let empty = send(&api, author(4, None), StatusCode::OK).await;
        assert_eq!(empty["entries"], json!([]));
    }

    #[tokio::test]
    async fn malformed_digest_is_not_a_source_conflict() {
        let (_root, _state, api) = fixture();
        let view = send(&api, author(1, None), StatusCode::OK).await;
        let op = create(&view);
        let saved = send(&api, author(1, Some(json!({"change":op}))), StatusCode::OK).await;
        for (digest, status) in [
            (String::new(), StatusCode::BAD_REQUEST),
            ("a".repeat(63), StatusCode::BAD_REQUEST),
            ("g".repeat(64), StatusCode::BAD_REQUEST),
            ("0".repeat(64), StatusCode::CONFLICT),
        ] {
            let mut payload = op["create"].clone();
            payload["source"]["digest"] = json!(digest);
            let create = json!({"create":payload});
            payload["id"] = saved["id"].clone();
            for operation in [create, json!({"rebind":payload})] {
                send(&api, author(2, Some(json!({"preview":operation}))), status).await;
                send(&api, author(2, Some(json!({"change":operation}))), status).await;
            }
        }
        send(&api, author(2, None), StatusCode::OK).await;
    }

    #[tokio::test]
    async fn encoded_block_id_round_trips_without_normalization() {
        let (_root, state, api) = fixture();
        let bid = "chapter:1";
        storage::edit(&state.workspace, "ipanotes", |book| {
            book.chapters[0].blocks[0].id = bid.into();
        }).unwrap();
        let request = |rev, action| AppState::author_ipa_request(8797, "ipanotes", bid, rev, action).unwrap();
        let read = request(2, None);
        assert_eq!(read.uri().path(), "/projects/ipanotes/blocks/chapter%3A1/ipa-annotations");
        let view = send(&api, read, StatusCode::OK).await;
        assert_eq!(view["block_id"], bid);
        let mut op = create(&view);
        op["create"]["source"]["block_id"] = json!(bid);
        send(&api, request(2, Some(json!({"preview":op}))), StatusCode::OK).await;
        send(&api, request(2, Some(json!({"change":op}))), StatusCode::OK).await;
        let saved = send(&api, request(3, None), StatusCode::OK).await;
        assert_eq!(saved["entries"][0]["source"], op["create"]["source"]);
    }

    #[tokio::test]
    async fn corrupt_stored_source_is_not_a_request_error() {
        let (_root, state, api) = fixture();
        let view = send(&api, author(1, None), StatusCode::OK).await;
        let op = create(&view);
        let saved = send(&api, author(1, Some(json!({"change":op}))), StatusCode::OK).await;
        let path = crate::speech::project_path(&state.workspace, "ipanotes");
        let original: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        let remove = json!({"remove":{"id":saved["id"]}});
        for (field, value) in [("digest", "bad"), ("expected", "WORD")] {
            let mut book = original.clone();
            book["ipa_annotations"]["entries"][0]["source"][field] = json!(value);
            let bytes = serde_json::to_vec(&book).unwrap();
            std::fs::write(&path, &bytes).unwrap();
            for action in [None, Some(json!({"preview":remove})), Some(json!({"change":remove}))] {
                let error = send(&api, author(2, action), StatusCode::SERVICE_UNAVAILABLE).await;
                assert_eq!(error["error"], "project_unavailable");
            }
            assert_eq!(std::fs::read(&path).unwrap(), bytes);
            assert_eq!(app::project_revision_at(&state.workspace.join("ipanotes")).unwrap(), 2);
        }
    }

    #[tokio::test]
    async fn case_variant_cannot_create_first_note() {
        let (_root, state, api) = fixture();
        let view = send(&api, author(1, None), StatusCode::OK).await;
        let op = create(&view);
        let alias = "IPAnotes";
        let revision = app::project_revision_at(&state.workspace.join(alias)).unwrap();
        for action in [None, Some(json!({"preview":op})), Some(json!({"change":op}))] {
            let request = AppState::author_ipa_request(8797, alias, "line", revision, action).unwrap();
            send(&api, request, StatusCode::NOT_FOUND).await;
        }
        let book = storage::load(&state.workspace, "ipanotes").unwrap();
        assert!(book.ipa_annotations.is_none());
        send(&api, author(1, Some(json!({"change":op}))), StatusCode::OK).await;
        let view = send(&api, author(2, None), StatusCode::OK).await;
        assert_eq!(view["entries"][0]["source"], op["create"]["source"]);
    }

    #[tokio::test]
    async fn deletion_after_preview_conflicts_with_change() {
        let (_root, state, api) = fixture();
        let view = send(&api, author(1, None), StatusCode::OK).await;
        let op = create(&view);
        send(&api, author(1, Some(json!({"preview":op}))), StatusCode::OK).await;
        let dir = state.workspace.join("ipanotes");
        AppState::delete_with_revision(&dir, || {
            std::fs::rename(&dir, dir.with_extension("bin")).map_err(|error| error.to_string())
        }).unwrap();
        let error = send(&api, author(1, Some(json!({"change":op}))), StatusCode::CONFLICT).await;
        assert_eq!(error["error"], PROJECT_CHANGED);
        assert!(!dir.exists());
    }

    #[tokio::test]
    async fn missing_kind_denies_read_preview_and_change() {
        let (_root, state, api) = fixture();
        let view = send(&api, author(1, None), StatusCode::OK).await;
        let saved = send(&api, author(1, Some(json!({"change":create(&view)}))), StatusCode::OK).await;
        let path = crate::speech::project_path(&state.workspace, "ipanotes");
        let mut book: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        book.as_object_mut().unwrap().remove("kind").unwrap();
        let bytes = serde_json::to_vec(&book).unwrap();
        std::fs::write(&path, &bytes).unwrap();
        let ordinary = send(&api, public("/projects/ipanotes", 2, None), StatusCode::INTERNAL_SERVER_ERROR).await;
        assert_eq!(ordinary["error"], "no_project");
        let serialized = ordinary.to_string();
        assert!(!serialized.contains("ipa_annotations"));
        assert!(!serialized.contains(view["digest"].as_str().unwrap()));
        assert!(!serialized.contains(book["ipa_annotations"]["entries"][0]["ipa"].as_str().unwrap()));
        let remove = json!({"remove":{"id":saved["id"]}});
        for action in [None, Some(json!({"preview":remove})), Some(json!({"change":remove}))] {
            let error = send(&api, author(2, action), StatusCode::SERVICE_UNAVAILABLE).await;
            assert_eq!(error["error"], "project_unavailable");
            assert!(error.get("entries").is_none());
        }
        assert_eq!(std::fs::read(path).unwrap(), bytes);
    }

    #[tokio::test]
    async fn positional_operations_and_sources_cannot_write() {
        let (_root, _state, api) = fixture();
        let view = send(&api, author(1, None), StatusCode::OK).await;
        let op = create(&view);
        let saved = send(&api, author(1, Some(json!({"change":op}))), StatusCode::OK).await;
        let source = json!({"block_id":"line","digest":view["digest"],"from":0,"to":4,"expected":"word"});
        let sequence = json!(["line",view["digest"],0,4,"word"]);
        for operation in [
            json!({"remove":[saved["id"]]}),
            json!({"create":[source,"test"]}),
            json!({"rebind":[saved["id"],source,"test"]}),
            json!({"create":{"source":sequence,"ipa":"test"}}),
            json!({"rebind":{"id":saved["id"],"source":sequence,"ipa":"test"}}),
        ] {
            send(&api, author(2, Some(json!({"preview":operation}))), StatusCode::BAD_REQUEST).await;
            send(&api, author(2, Some(json!({"change":operation}))), StatusCode::BAD_REQUEST).await;
        }
        let view = send(&api, author(2, None), StatusCode::OK).await;
        assert_eq!(view["entries"][0]["id"], saved["id"]);
        assert_eq!(view["entries"][0]["source"], op["create"]["source"]);
    }

    #[tokio::test]
    async fn dictionary_wins_between_preview_and_change() {
        let (_root, state, api) = fixture();
        let op = create(&send(&api, author(1, None), StatusCode::OK).await);
        send(&api, author(1, Some(json!({"preview":op}))), StatusCode::OK).await;
        let path = "/projects/ipanotes/dictionary";
        let rules = json!({"entries":[{"id":"e1","find":"cat","say":"kitten"}]});
        send(&api, public(path, 1, Some(rules)), StatusCode::OK).await;
        let change = || Some(json!({"change":op}));
        send(&api, author(1, change()), StatusCode::CONFLICT).await;
        send(&api, author(2, change()), StatusCode::OK).await;
        send(&api, author(2, change()), StatusCode::CONFLICT).await;
        let rules = send(&api, public(path, 3, None), StatusCode::OK).await;
        assert_eq!(rules["entries"][0]["say"], "kitten");
        let view = send(&api, author(3, None), StatusCode::OK).await;
        assert_eq!(view["entries"].as_array().unwrap().len(), 1);
        assert_eq!(app::project_revision_at(&state.workspace.join("ipanotes")).unwrap(), 3);
    }

    #[tokio::test]
    async fn cleared_block_keeps_stale_note_readable_and_removable() {
        for text in ["", "   "] {
            let (_root, _state, api) = fixture();
            let op = create(&send(&api, author(1, None), StatusCode::OK).await);
            let saved = send(&api, author(1, Some(json!({"change":op}))), StatusCode::OK).await;
            let path = "/projects/ipanotes";
            let mut book = send(&api, public(path, 2, None), StatusCode::OK).await;
            book["chapters"][0]["blocks"][0]["text"] = json!(text);
            send(&api, public(path, 2, Some(book)), StatusCode::OK).await;

            let view = send(&api, author(3, None), StatusCode::OK).await;
            assert_eq!(view["entries"], json!([]));
            assert_eq!(view["stale"][0]["id"], saved["id"]);
            assert_eq!(view["stale"][0]["source"], op["create"]["source"]);
            let invalid = create(&view);
            let rebind = json!({"rebind":{"id":saved["id"],"source":invalid["create"]["source"],"ipa":"test"}});
            for change in [invalid, rebind] {
                send(&api, author(3, Some(json!({"change":change}))), StatusCode::UNPROCESSABLE_ENTITY).await;
            }
            let remove = json!({"remove":{"id":saved["id"]}});
            send(&api, author(3, Some(json!({"preview":remove}))), StatusCode::OK).await;
            assert_eq!(send(&api, author(3, None), StatusCode::OK).await, view);
            send(&api, author(3, Some(json!({"change":remove}))), StatusCode::OK).await;
            let empty = send(&api, author(4, None), StatusCode::OK).await;
            assert_eq!(empty["entries"], json!([]));
            assert_eq!(empty["stale"], json!([]));
        }
    }

    #[tokio::test]
    async fn stale_requires_rebind_and_pin_blocks_writes() {
        let (_root, state, api) = fixture();
        let op = create(&send(&api, author(1, None), StatusCode::OK).await);
        let saved = send(&api, author(1, Some(json!({"change":op}))), StatusCode::OK).await;
        storage::edit(&state.workspace, "ipanotes", |book| book.chapters[0].blocks[0].text = "word".into()).unwrap();
        let view = send(&api, author(3, None), StatusCode::OK).await;
        assert_eq!(view["entries"], json!([]));
        assert_eq!(view["stale"][0]["source"]["from"], 5);
        let mut rebind = json!({"rebind":{"id":saved["id"],"source":op["create"]["source"],"ipa":"wɜːd"}});
        send(&api, author(3, Some(json!({"change":rebind}))), StatusCode::CONFLICT).await;
        rebind["rebind"]["source"] = json!({"block_id":"line","digest":view["digest"],"from":0,"to":4,"expected":"word"});
        send(&api, author(3, Some(json!({"change":rebind}))), StatusCode::OK).await;
        let remove = json!({"remove":{"id":saved["id"]}});
        send(&api, author(4, Some(json!({"preview":remove}))), StatusCode::OK).await;
        storage::edit(&state.workspace, "ipanotes", |book| {
            let block = &mut book.chapters[0].blocks[0];
            block.takes.push(crate::speech::project::Take { n:1, file:"one.wav".into(), ..Default::default() });
            block.pinned = Some(1);
            block.active = Some(1);
        }).unwrap();
        send(&api, author(4, Some(json!({"change":remove}))), StatusCode::CONFLICT).await;
        for change in [remove, rebind, op] {
            send(&api, author(5, Some(json!({"change":change}))), StatusCode::FORBIDDEN).await;
        }
        let view = send(&api, author(5, None), StatusCode::OK).await;
        assert_eq!(view["writable"], false);
        assert_eq!(view["entries"][0]["source"]["from"], 0);
        assert_eq!(view["stale"], json!([]));
    }
}
