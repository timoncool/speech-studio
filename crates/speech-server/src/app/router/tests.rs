use super::*;
use axum::body::{to_bytes, Body};
use axum::http::{header, Method, Request, StatusCode};
use serde_json::{json, Value};
use tower::ServiceExt;

#[tokio::test]
async fn pronunciation_requests_require_author_capability_and_lease() {
    if !mcp::isolated_test("app::router::tests::pronunciation_requests_require_author_capability_and_lease") { return; }
    let root = tempfile::tempdir().unwrap();
    let workspace = root.path().join("workspace");
    std::fs::create_dir(&workspace).unwrap();
    std::fs::write(workspace.join("acting.json"), br#"{"m1":true,"m2":false}"#).unwrap();
    let state = AppState::new(root.path());
    let mut book = crate::speech::from_text("Book", "Text.", "A");
    book.chapters[0].blocks[0].id = "line".into();
    crate::speech::save(&workspace, "book", &book).unwrap();
    let api = build_router(state);
    let open = AppState::author_performance_request(8797, "book", "one", None, None, false).unwrap();
    let response = api.clone().oneshot(open).await.unwrap();
    let nonce = response.headers()["x-acting-nonce"].to_str().unwrap();
    for operation in ["pending", "allow", "reject", "revoke", "owner-status"] {
        let request = || AppState::author_pronunciation_request(
            8797, "book", "line", "one", nonce, 1, operation, json!({}),
        ).unwrap();
        let mut spoof = request();
        spoof.extensions_mut().clear();
        let mut other = request();
        other.headers_mut().insert("x-acting-editor", "two".parse().unwrap());
        let mut agent = request();
        agent.headers_mut().insert("x-speech-agent", "1".parse().unwrap());
        let mut duplicate = request();
        duplicate.headers_mut().append("x-acting-nonce", nonce.parse().unwrap());
        for denied in [spoof, other, agent, duplicate] {
            assert_eq!(api.clone().oneshot(denied).await.unwrap().status(), StatusCode::FORBIDDEN);
        }
        let mut wrong = request();
        *wrong.method_mut() = Method::GET;
        assert_eq!(api.clone().oneshot(wrong).await.unwrap().status(), StatusCode::METHOD_NOT_ALLOWED);
        let mut duplicate = request();
        duplicate.headers_mut().append("x-project-rev", "1".parse().unwrap());
        assert_eq!(api.clone().oneshot(duplicate).await.unwrap().status(), StatusCode::BAD_REQUEST);
        let mut stale = request();
        stale.headers_mut().insert("x-project-rev", "0".parse().unwrap());
        assert_eq!(api.clone().oneshot(stale).await.unwrap().status(), StatusCode::CONFLICT);
        let expected = if operation == "pending" { StatusCode::OK } else { StatusCode::BAD_REQUEST };
        assert_eq!(api.clone().oneshot(request()).await.unwrap().status(), expected);
    }
}

#[tokio::test]
async fn stress_audition_is_native_author_only() {
    if !mcp::isolated_test("app::router::tests::stress_audition_is_native_author_only") { return; }
    let root = tempfile::tempdir().unwrap();
    let state = AppState::new(root.path());
    let mut book = crate::speech::from_text("Book", "замок", "Reader");
    book.settings.lang = "ru".into();
    book.chapters[0].blocks[0].id = "line".into();
    crate::speech::save(&state.workspace, "book", &book).unwrap();
    let api = build_router(state);
    for operation in ["words", "preview", "render", "status", "audio", "cancel", "adopt", "pinyin-receipt", "pinyin-assess"] {
        let mut body = json!({"take":1});
        if operation == "pinyin-assess" {
            body["assessment"] = json!("uncertain");
        } else if !matches!(operation, "words" | "preview" | "pinyin-receipt") {
            body = json!({"preview_token":uuid::Uuid::new_v4().to_string()});
        }
        if operation == "preview" {
            body["selection"] = json!({"start":0,"end":5,"literal":"замок","vowel":0});
        }
        let request = || AppState::author_stress_audition_request(
            8797, "book", "line", 1, operation, body.clone(),
        ).unwrap();
        assert_eq!(request().uri().path(), format!("/projects/book/blocks/line/stress-audition/{operation}"));
        let mut spoof = request();
        spoof.extensions_mut().clear();
        let mut other = request();
        other.headers_mut().insert("x-speech-window", "other".parse().unwrap());
        let mut agent = request();
        agent.headers_mut().insert("x-speech-agent", "1".parse().unwrap());
        let mut duplicate = request();
        duplicate.headers_mut().append("x-speech-window", "main".parse().unwrap());
        for denied in [spoof, other, agent, duplicate] {
            assert_eq!(api.clone().oneshot(denied).await.unwrap().status(), StatusCode::FORBIDDEN);
        }
        let mut wrong = request();
        *wrong.method_mut() = Method::GET;
        assert_eq!(api.clone().oneshot(wrong).await.unwrap().status(), StatusCode::METHOD_NOT_ALLOWED);
        let mut duplicate = request();
        duplicate.headers_mut().append("x-project-rev", "1".parse().unwrap());
        let mut missing = request();
        missing.headers_mut().remove("x-project-rev");
        for invalid in [missing, duplicate] {
            assert_eq!(api.clone().oneshot(invalid).await.unwrap().status(), StatusCode::BAD_REQUEST);
        }
        let stale = AppState::author_stress_audition_request(8797, "book", "line", 0, operation, body.clone()).unwrap();
        assert_eq!(api.clone().oneshot(stale).await.unwrap().status(), StatusCode::CONFLICT);
        let response = api.clone().oneshot(request()).await.unwrap();
        let status = response.status();
        let reply: Value = serde_json::from_slice(&to_bytes(response.into_body(), usize::MAX).await.unwrap()).unwrap();
        if operation == "words" {
            assert_eq!(status, StatusCode::OK);
            assert_eq!(reply["reason"], "missing_source");
        } else if operation == "preview" {
            assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
            assert_eq!(reply["error"], "missing_source");
        } else {
            assert_eq!(status, StatusCode::CONFLICT);
            assert_eq!(reply["error"], if operation.starts_with("pinyin-") { "stale_receipt" } else { "stale_preview" });
            let name = format!("stress_audition_{operation}");
            for (tool, arguments) in [
                (name.clone(), body.clone()),
                ("studio_batch".into(), json!({"calls":[{"name":name,"arguments":body}]})),
            ] {
                let rpc = Request::post("/mcp").header(header::HOST, "localhost")
                    .header(header::ORIGIN, "http://localhost")
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(json!({"jsonrpc":"2.0","id":1,"method":"tools/call",
                        "params":{"name":tool,"arguments":arguments}}).to_string())).unwrap();
                let response = api.clone().oneshot(rpc).await.unwrap();
                let answer: Value = serde_json::from_slice(&to_bytes(response.into_body(), usize::MAX).await.unwrap()).unwrap();
                if tool == name {
                    assert_eq!(answer["error"]["code"], -32602);
                } else {
                    assert!(answer["result"]["structuredContent"]["calls"][0]["error"].as_str().unwrap().contains(&name));
                }
            }
        }
    }
}

#[tokio::test]
async fn unlink_requires_native_author_and_live_editor_lease() {
    if !mcp::isolated_test("app::router::tests::unlink_requires_native_author_and_live_editor_lease") {
        return;
    }
    let root = tempfile::tempdir().unwrap();
    let workspace = root.path().join("workspace");
    std::fs::create_dir(&workspace).unwrap();
    std::fs::write(workspace.join("acting.json"), br#"{"m1":true,"m2":false}"#).unwrap();
    let state = AppState::new(root.path());
    let start = std::time::Instant::now();
    state.acting_leases.set_time(start);
    crate::speech::save(&workspace, "book", &crate::speech::from_text("Book", "Text.", "A")).unwrap();
    let api = build_router(state.clone());
    let open = AppState::author_performance_request(8797, "book", "one", None, None, false).unwrap();
    let response = api.clone().oneshot(open).await.unwrap();
    let nonce = response.headers()["x-acting-nonce"].to_str().unwrap();
    let post = |pid: &str, editor: &str, token: Option<&str>| {
        let mut req = AppState::author_performance_request(8797, pid, editor, token, None, false).unwrap();
        *req.uri_mut() = format!("/projects/{pid}/blocks/b17/performance/unlink").parse().unwrap();
        *req.method_mut() = Method::POST;
        req.headers_mut().insert(header::CONTENT_TYPE, "application/json".parse().unwrap());
        *req.body_mut() = Body::from(json!({
            "request_id":uuid::Uuid::new_v4().to_string(), "expected_revision":1, "confirmed":true,
            "take":1, "plan_id":"plan-1", "recipe_hash":"a".repeat(64)
        }).to_string());
        req
    };
    let valid = || post("book", "one", Some(nonce));
    let mut local = valid();
    local.extensions_mut().clear();
    let mut other = valid();
    other.headers_mut().insert("x-speech-window", "other".parse().unwrap());
    let mut agent = valid();
    agent.headers_mut().insert("x-speech-agent", "1".parse().unwrap());
    for req in [local, other, agent, post("book", "one", None), post("book", "two", Some(nonce)),
        post("other", "one", Some(nonce)), post("book", "one", Some(&uuid::Uuid::new_v4().to_string()))]
    {
        assert_eq!(api.clone().oneshot(req).await.unwrap().status(), StatusCode::FORBIDDEN);
    }
    state.acting_leases.set_time(start + std::time::Duration::from_millis(599999));
    assert_eq!(api.clone().oneshot(valid()).await.unwrap().status(), StatusCode::NOT_FOUND);
    state.acting_leases.set_time(start + std::time::Duration::from_secs(600));
    assert_eq!(api.oneshot(valid()).await.unwrap().status(), StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn private_book_refusals_are_localized_and_readable_by_the_local_window() {
    if !mcp::isolated_test("app::router::tests::private_book_refusals_are_localized_and_readable_by_the_local_window") {
        return;
    }
    let root = tempfile::tempdir().unwrap();
    let api = build_router(AppState::new(root.path()));
    let id = uuid::Uuid::new_v4().to_string();
    let window = uuid::Uuid::new_v4().to_string();
    let origin = "http://localhost:5173";
    let mut translations = std::collections::HashSet::new();
    let mut invalid_ids = std::collections::HashSet::new();
    for lang in crate::i18n::LANGUAGES {
        crate::i18n::set_language(lang).unwrap();
        let mut details = std::collections::HashSet::new();
        for path in ["/books/preview", "/projects/from-book", &format!("/books/imports/{id}/cancel")] {
            for copies in [0, 2] {
                let mut req = Request::post(path).header(header::HOST, "localhost").header(header::ORIGIN, origin);
                if !path.ends_with("/cancel") {
                    req = req.header(IMPORT_HEADER, id.as_str());
                }
                for _ in 0..copies {
                    req = req.header("x-speech-window", window.as_str());
                }
                let response = api.clone().oneshot(req.body(Body::empty()).unwrap()).await.unwrap();
                assert_eq!(response.status(), StatusCode::FORBIDDEN);
                assert_eq!(response.headers()[header::ACCESS_CONTROL_ALLOW_ORIGIN], origin);
                let bytes = to_bytes(response.into_body(), 4096).await.unwrap();
                let refusal: Value = serde_json::from_slice(&bytes).unwrap();
                assert_eq!(refusal["error"], "forbidden");
                let detail = refusal["detail"].as_str().unwrap();
                assert!(!detail.trim().is_empty() && !detail.contains(&id) && !detail.contains(&window));
                details.insert(detail.to_owned());
            }
        }
        assert_eq!(details.len(), 1);
        assert!(translations.insert(details.into_iter().next().unwrap()), "{lang}");
        let mut details = std::collections::HashSet::new();
        for path in ["/books/preview", "/projects/from-book", "/books/imports/not-a-uuid/cancel", "/books/imports/%FF/cancel"] {
            let mut req = Request::post(path).header(header::HOST, "localhost").header(header::ORIGIN, origin)
                .header("x-speech-window", window.as_str());
            if path == "/books/preview" {
                req = req.header(IMPORT_HEADER, "not-a-uuid");
            } else if path == "/projects/from-book" {
                req = req.header(IMPORT_HEADER, id.as_str()).header(IMPORT_HEADER, id.as_str());
            }
            let response = api.clone().oneshot(req.body(Body::empty()).unwrap()).await.unwrap();
            assert_eq!(response.status(), StatusCode::BAD_REQUEST);
            let bytes = to_bytes(response.into_body(), 4096).await.unwrap();
            let refusal: Value = serde_json::from_slice(&bytes).unwrap();
            assert_eq!(refusal["error"], "bad_request");
            let detail = refusal["detail"].as_str().unwrap();
            assert!(detail.contains("UUID") && !detail.contains(&id) && !detail.contains("not-a-uuid"));
            details.insert(detail.to_owned());
        }
        assert_eq!(details.len(), 1);
        assert!(invalid_ids.insert(details.into_iter().next().unwrap()), "{lang}");
    }
}

#[tokio::test]
async fn private_book_cancellation_is_not_an_agent_action() {
    if !mcp::isolated_test("app::router::tests::private_book_cancellation_is_not_an_agent_action") {
        return;
    }
    let root = tempfile::tempdir().unwrap();
    let state = AppState::new(root.path());
    let api = build_router(state.clone());
    let window = uuid::Uuid::new_v4().to_string();
    let id = uuid::Uuid::new_v4();
    let (entered, waiting) = tokio::sync::oneshot::channel();
    let body = Body::from_stream(futures_util::stream::once(async move {
        entered.send(()).unwrap();
        std::future::pending::<Result<String, std::io::Error>>().await
    }));
    let request = |path: &str| Request::post(path)
        .header(header::HOST, "localhost")
        .header(header::ORIGIN, "http://localhost")
        .header("x-speech-window", window.as_str());
    let upload = request("/books/preview").header(IMPORT_HEADER, id.to_string())
        .header(header::CONTENT_TYPE, "multipart/form-data; boundary=test")
        .body(body).unwrap();
    let active = tokio::spawn(api.clone().oneshot(upload));
    waiting.await.unwrap();

    for (origin, expected) in [
        ("http://localhost:5173", StatusCode::OK),
        ("tauri://localhost", StatusCode::OK),
        ("https://outside.test", StatusCode::FORBIDDEN),
        ("://localhost", StatusCode::FORBIDDEN),
    ] {
        let preflight = Request::builder().method(Method::OPTIONS)
            .uri(format!("/books/imports/{id}/cancel"))
            .header(header::HOST, "localhost")
            .header(header::ORIGIN, origin)
            .header(header::ACCESS_CONTROL_REQUEST_METHOD, "POST")
            .header(header::ACCESS_CONTROL_REQUEST_HEADERS, "x-speech-window")
            .body(Body::empty()).unwrap();
        let response = api.clone().oneshot(preflight).await.unwrap();
        assert_eq!(response.status(), expected);
        if expected == StatusCode::OK {
            assert_eq!(response.headers()[header::ACCESS_CONTROL_ALLOW_ORIGIN], origin);
        } else {
            assert!(!response.headers().contains_key(header::ACCESS_CONTROL_ALLOW_ORIGIN));
        }
    }

    let rpc = |path: &str, method: &str, params: Value| {
        let req = request(path).header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(json!({"jsonrpc":"2.0","id":1,"method":method,"params":params}).to_string())).unwrap();
        let api = api.clone();
        async move {
            let response = api.oneshot(req).await.unwrap();
            assert_eq!(response.status(), StatusCode::OK);
            let bytes = to_bytes(response.into_body(), usize::MAX).await.unwrap();
            serde_json::from_slice::<Value>(&bytes).unwrap()
        }
    };
    let forged = json!({"id":id.to_string(),"window":window,
        "headers":{"x-speech-window":window,"x-book-import-id":id.to_string(),"Origin":"http://localhost"}});
    let names = ["book_import_cancel", "cancel_book_import", "setup_ipa_dictionaries_confirm", "confirm_dictionary", "drama_ipa_preview"];
    let full_preview = |path: &str, name: &str| path == "/mcp" && name == "drama_ipa_preview";
    for name in names {
        assert!(crate::app::agent::chat_call(name, &forged).await.is_err());
        assert!(!crate::app::agent::chat_tools().iter().any(|tool| tool["function"]["name"] == name));
    }
    for path in ["/mcp", "/mcp?profile=audiobook"] {
        let list = rpc(path, "tools/list", json!({})).await;
        let listed = |name: &str| list["result"]["tools"].as_array().unwrap().iter().any(|tool| tool["name"] == name);
        for name in ["book_preview", "book_chapter", "project_create_from_book"] {
            assert!(listed(name), "{path}: {name}");
        }
        for name in names {
            assert_eq!(listed(name), full_preview(path, name));
            let reply = rpc(path, "tools/call", json!({"name":name,"arguments":forged})).await;
            if full_preview(path, name) {
                assert_eq!(reply["result"]["isError"], true);
                assert_eq!(reply["result"]["content"][0]["text"], "invalid_pronunciation_request");
                assert!(reply["result"].get("structuredContent").is_none());
            } else {
                assert_eq!(reply["error"]["code"], -32602);
            }
        }
        let calls = names.map(|name| json!({"name":name,"arguments":forged}));
        let batch = rpc(path, "tools/call", json!({"name":"studio_batch","arguments":{"calls":calls,"keep_going":true}})).await;
        if path == "/mcp" {
            assert!(listed("studio_batch"));
            for (index, name) in names.iter().enumerate() {
                let call = &batch["result"]["structuredContent"]["calls"][index];
                assert_eq!(call["name"], *name);
                let error = call["error"].as_str().unwrap();
                if full_preview(path, name) {
                    assert_eq!(error, "invalid_pronunciation_request");
                } else {
                    assert!(error.contains(*name));
                }
                assert!(call.get("result").is_none());
            }
        } else {
            assert!(!listed("studio_batch"));
            assert_eq!(batch["error"]["code"], -32602);
        }
    }
    let file = root.path().join("agent.txt");
    std::fs::write(&file, "A book with a short chapter.").unwrap();
    let preview = rpc("/mcp", "tools/call", json!({"name":"book_preview","arguments":{
        "path":file,"headers":forged["headers"],"id":id.to_string()
    }})).await;
    let cache = preview["result"]["structuredContent"]["id"].as_str().unwrap();
    let chapter = rpc("/mcp", "tools/call", json!({"name":"book_chapter","arguments":{"id":cache,"index":0}})).await;
    assert_eq!(chapter["result"]["structuredContent"]["text"], "A book with a short chapter.");
    let created = rpc("/mcp", "tools/call", json!({"name":"project_create_from_book","arguments":{
        "id":cache,"chapters":[{"index":0}],"headers":forged["headers"],"window":window
    }})).await;
    let pid = created["result"]["structuredContent"]["project_id"].as_str().unwrap();
    assert!(state.workspace.join(pid).join("project.json").is_file());
    assert!(!active.is_finished());
    let cancel = request(&format!("/books/imports/{id}/cancel")).body(Body::empty()).unwrap();
    assert_eq!(api.clone().oneshot(cancel).await.unwrap().status(), StatusCode::OK);
    let response = active.await.unwrap().unwrap();
    assert_eq!(response.status(), StatusCode::CONFLICT);
    assert_eq!(serde_json::from_slice::<Value>(&to_bytes(response.into_body(), usize::MAX).await.unwrap()).unwrap()["error"],
        "book-import-cancelled");
    assert!(state.book_operations.start(Some(id)).is_some());
    let journal = Request::get("/journal").header(header::HOST, "localhost").body(Body::empty()).unwrap();
    let response = api.oneshot(journal).await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let bytes = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let lines: Vec<Value> = serde_json::from_slice(&bytes).unwrap();
    assert!(lines.iter().any(|line| line["source"] == "agent" && line["verb"] == "create" && line["kind"] == "project"));
    let text = String::from_utf8_lossy(&bytes);
    assert!(!text.contains(&window) && !text.contains(&id.to_string()));
    assert!(!names.iter().any(|name| text.contains(*name)));
}

#[tokio::test]
async fn assembled_router_keeps_guards_protocols_methods_and_body_limits() {
    const CHILD: &str = "SPEECH_TEST_ROUTER_CHILD";
    if std::env::var_os(CHILD).is_none() {
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "app::router::tests::assembled_router_keeps_guards_protocols_methods_and_body_limits",
                "--nocapture",
            ])
            .env(CHILD, "1")
            .env("SPEECH_STUDIO_API_TOKEN", "router-contract-token")
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        return;
    }
    // Router assembly installs process-wide tools and journal state; isolate it from other unit tests.
    let root = tempfile::tempdir().unwrap();
    let state = AppState::new(root.path());
    let api = build_router(state);
    let request = |method, path: &str, body: Body| {
        Request::builder()
            .method(method)
            .uri(path)
            .header(header::HOST, "127.0.0.1:8797")
            .body(body)
            .unwrap()
    };

    let confirm = || AppState::author_dictionary_request(8797, Some(json!({
        "id":"ipa-ruaccent-homographs", "version":"stale", "sha256":"bad"
    })));
    assert_eq!(confirm().uri().path(), "/setup/ipa-dictionaries/confirm");
    assert_eq!(api.clone().oneshot(confirm()).await.unwrap().status(), StatusCode::CONFLICT);
    let mut spoof = confirm();
    spoof.extensions_mut().clear();
    let mut other = confirm();
    other.headers_mut().insert("x-speech-window", "other".parse().unwrap());
    let mut agent = confirm();
    agent.headers_mut().insert("x-speech-agent", "1".parse().unwrap());
    for denied in [spoof, other, agent] {
        assert_eq!(api.clone().oneshot(denied).await.unwrap().status(), StatusCode::FORBIDDEN);
    }
    for method in [Method::GET, Method::PUT, Method::DELETE, Method::PATCH] {
        let mut wrong = confirm();
        *wrong.method_mut() = method;
        assert_eq!(api.clone().oneshot(wrong).await.unwrap().status(), StatusCode::METHOD_NOT_ALLOWED);
    }
    for native in [false, true] {
        let mut status = AppState::author_dictionary_request(8797, None);
        if !native { status.extensions_mut().clear(); }
        let response = api.clone().oneshot(status).await.unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let body: Value = serde_json::from_slice(&to_bytes(response.into_body(), 8 << 20).await.unwrap()).unwrap();
        assert_eq!(body.get("ipaDictionaries").is_some(), native);
    }

    let draft = || AppState::author_ipa_suggestions_request(8797, "book", "line", 0, json!({})).unwrap();
    let preview = || AppState::author_drama_ipa_request(8797, "book", "line", 0);
    assert_eq!(preview().uri().path(), "/text/drama-ipa/preview");
    assert_eq!(api.clone().oneshot(preview()).await.unwrap().status(), StatusCode::BAD_REQUEST);
    let mut spoof = preview();
    spoof.extensions_mut().clear();
    let mut other = preview();
    other.headers_mut().insert("x-speech-window", "other".parse().unwrap());
    let mut agent = preview();
    agent.headers_mut().insert("x-speech-agent", "1".parse().unwrap());
    let mut duplicate = preview();
    duplicate.headers_mut().append("x-speech-window", "main".parse().unwrap());
    for denied in [spoof, other, agent, duplicate] {
        assert_eq!(api.clone().oneshot(denied).await.unwrap().status(), StatusCode::FORBIDDEN);
    }
    for method in [Method::GET, Method::PUT, Method::DELETE, Method::PATCH] {
        let mut wrong = preview();
        *wrong.method_mut() = method;
        assert_eq!(api.clone().oneshot(wrong).await.unwrap().status(), StatusCode::METHOD_NOT_ALLOWED);
    }
    assert_eq!(draft().uri().path(), "/projects/book/blocks/line/ipa-annotations/suggestions");
    assert_eq!(api.clone().oneshot(draft()).await.unwrap().status(), StatusCode::BAD_REQUEST);
    let mut spoof = draft();
    spoof.extensions_mut().clear();
    let mut other = draft();
    other.headers_mut().insert("x-speech-window", "other".parse().unwrap());
    let mut agent = draft();
    agent.headers_mut().insert("x-speech-agent", "1".parse().unwrap());
    let mut duplicate = draft();
    duplicate.headers_mut().append("x-speech-window", "main".parse().unwrap());
    for denied in [spoof, other, agent, duplicate] {
        assert_eq!(api.clone().oneshot(denied).await.unwrap().status(), StatusCode::FORBIDDEN);
    }
    let mut oversized = draft();
    *oversized.body_mut() = Body::from(vec![b' '; 256 * 1024 + 1]);
    assert_eq!(api.clone().oneshot(oversized).await.unwrap().status(), StatusCode::PAYLOAD_TOO_LARGE);
    for method in [Method::GET, Method::PUT, Method::DELETE, Method::PATCH] {
        let mut wrong = draft();
        *wrong.method_mut() = method;
        assert_eq!(api.clone().oneshot(wrong).await.unwrap().status(), StatusCode::METHOD_NOT_ALLOWED);
    }

    for path in ["/health", "/setup/status", "/mcp/status"] {
        let response = api.clone().oneshot(request(Method::GET, path, Body::empty())).await.unwrap();
        assert_eq!(response.status(), StatusCode::OK, "{path}");
        let value: Value = serde_json::from_slice(&to_bytes(response.into_body(), usize::MAX).await.unwrap()).unwrap();
        if path == "/setup/status" {
            assert_eq!(value["ready"], false);
            assert!(value["components"].as_array().unwrap().len() > 20);
            assert!(value["active"].is_null());
        }
    }
    let mut foreign = request(Method::GET, "/v1/models", Body::empty());
    foreign.headers_mut().insert(header::HOST, "evil.example".parse().unwrap());
    assert_eq!(api.clone().oneshot(foreign).await.unwrap().status(), StatusCode::FORBIDDEN);
    let mut origin = request(Method::POST, "/setup/download", Body::from("{}"));
    origin.headers_mut().insert(header::ORIGIN, "https://evil.example".parse().unwrap());
    assert_eq!(api.clone().oneshot(origin).await.unwrap().status(), StatusCode::FORBIDDEN);
    let mut no_host = Request::builder().uri("/health").body(Body::empty()).unwrap();
    no_host.headers_mut().remove(header::HOST);
    assert_eq!(api.clone().oneshot(no_host).await.unwrap().status(), StatusCode::FORBIDDEN);
    assert_eq!(
        api.clone()
            .oneshot(request(Method::POST, "/health", Body::empty()))
            .await
            .unwrap()
            .status(),
        StatusCode::METHOD_NOT_ALLOWED
    );

    let mut preflight = request(Method::OPTIONS, "/setup/download", Body::empty());
    preflight
        .headers_mut()
        .insert(header::ORIGIN, "http://localhost:5173".parse().unwrap());
    preflight
        .headers_mut()
        .insert(header::ACCESS_CONTROL_REQUEST_METHOD, "POST".parse().unwrap());
    let response = api.clone().oneshot(preflight).await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(response.headers()[header::ACCESS_CONTROL_ALLOW_ORIGIN], "http://localhost:5173");
    let unauthorized = api
        .clone()
        .oneshot(request(Method::GET, "/v1/models", Body::empty()))
        .await
        .unwrap();
    assert_eq!(unauthorized.status(), StatusCode::UNAUTHORIZED);
    let mut authorized = request(Method::GET, "/v1/models", Body::empty());
    authorized
        .headers_mut()
        .insert(header::AUTHORIZATION, "Bearer router-contract-token".parse().unwrap());
    let response = api.clone().oneshot(authorized).await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let value: Value = serde_json::from_slice(&to_bytes(response.into_body(), usize::MAX).await.unwrap()).unwrap();
    assert_eq!(value["object"], "list");

    for (method, params) in [
        (
            "initialize",
            json!({"protocolVersion":"2024-11-05","capabilities":{},"clientInfo":{"name":"test","version":"1"}}),
        ),
        ("tools/list", json!({})),
    ] {
        let mut req = request(
            Method::POST,
            "/mcp",
            Body::from(json!({"jsonrpc":"2.0","id":7,"method":method,"params":params}).to_string()),
        );
        req.headers_mut().insert(header::CONTENT_TYPE, "application/json".parse().unwrap());
        let response = api.clone().oneshot(req).await.unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let value: Value = serde_json::from_slice(&to_bytes(response.into_body(), usize::MAX).await.unwrap()).unwrap();
        assert_eq!(value["id"], 7);
        assert!(value["error"].is_null(), "{value}");
        if method == "tools/list" {
            assert!(value["result"]["tools"].as_array().unwrap().len() > 50);
        }
    }
    let big = format!("{{\"ids\":[],\"padding\":\"{}\"}}", "x".repeat(3 * 1024 * 1024));
    let mut req = request(Method::POST, "/setup/download", Body::from(big));
    req.headers_mut().insert(header::CONTENT_TYPE, "application/json".parse().unwrap());
    let response = api.clone().oneshot(req).await.unwrap();
    assert_eq!(
        response.status(),
        StatusCode::BAD_REQUEST,
        "the regular API keeps its disabled default body limit"
    );
    let value: Value = serde_json::from_slice(&to_bytes(response.into_body(), usize::MAX).await.unwrap()).unwrap();
    assert_eq!(value["code"], "no_ids");
    let mut req = request(Method::POST, "/mcp/window/result", Body::from(vec![b' '; 64 * 1024 * 1024 + 1]));
    req.headers_mut().insert(header::CONTENT_TYPE, "application/json".parse().unwrap());
    assert_eq!(api.oneshot(req).await.unwrap().status(), StatusCode::PAYLOAD_TOO_LARGE);
    assert!(!root.path().join("models/active.json").exists());
}
