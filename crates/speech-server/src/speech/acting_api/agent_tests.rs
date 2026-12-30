use super::*;
use axum::body::{Body, to_bytes};
use axum::http::Request;
use tower::ServiceExt;

fn fixture() -> (tempfile::TempDir, AppState) {
    let root = tempfile::tempdir().unwrap();
    let workspace = root.path().join("workspace");
    std::fs::create_dir(&workspace).unwrap();
    std::fs::write(workspace.join("acting.json"), br#"{"m1":true,"m2":false}"#).unwrap();
    let state = AppState::new(root.path());
    let mut book = crate::speech::from_text("Private", "Private transcript.", "A");
    book.chapters[0].blocks[0].id = "line".into();
    book.cast.insert("A".into(), "shared".into());
    book.performance = Some(serde_json::from_value(json!({
        "schema":1,"characters":[{"id":"first","speaker":"A","traits":[],"moods":{},
            "locks":[],"overrides":{},"calibrations":[]}]
    })).unwrap());
    crate::speech::save(&workspace, "book", &book).unwrap();
    (root, state)
}

fn bind() -> Value {
    json!({"bind":{"style_blocks":["line"],"reading_blocks":[],"prosody_blocks":[],"batch":false}})
}

fn submit(request_id: Uuid) -> Value {
    json!({"action":"submit","target":{"mode":"style","bid":"line"},"request_id":request_id.to_string()})
}

#[test]
fn exact_targets_and_uuid_v4_only() {
    for invalid in ["garbage", "00000000-0000-0000-0000-000000000000",
        "00000000-0000-4000-0000-000000000000", "00000000-0000-1000-8000-000000000000"] {
        assert!(uuid(invalid).is_err());
    }
    for target in [
        json!({"mode":"reading"}), json!({"mode":"role","bid":"line","confirmed":true}),
        json!({"mode":"prosody","bid":"line","take":1}), json!({"mode":"cue","bid":"line"}),
        json!({"mode":"line","bid":"line","language":"en@1"}), json!({"mode":"blind","bid":"line"}),
        json!({"mode":"line_private","bid":"line","language":"ru@1","record":true}),
    ] {
        assert!(serde_json::from_value::<Target>(target).is_err());
    }
    assert!(serde_json::from_value::<Action>(json!({"action":"caps","nonce":"fake"})).is_err());
}

#[tokio::test]
async fn editor_expiry_revision_and_owner_gates() {
    let (_root, state) = fixture();
    let owner = Owner { pid:"book".into(), window:"main".into(), editor:"first".into() };
    for reason in ["closed", "expired", "revision"] {
        let mut bridge = Bridge { focused: Some(2), windows: HashSet::from([2]), ..Default::default() };
        let nonce = state.acting_leases.open(owner.clone(), None).unwrap();
        state.acting_leases.discovery(nonce, 1, false, false).unwrap();
        let command = |proposal| EditorRequest { window:2, expected_revision:1, proposal };
        bridge.decide(&state, owner.clone(), nonce, command(serde_json::from_value(bind()).unwrap())).unwrap();
        let client = Uuid::new_v4();
        let call = |bridge: &mut Bridge, action| bridge.call(state.repo_root.clone(), Some(client), "book".into(),
            1, action, |window, _, _| window == 2);
        let caps = call(&mut bridge, Action::Caps {}).unwrap();
        assert_eq!(caps["modes"]["batch"]["reason"], "unavailable");
        assert_eq!(caps["modes"]["line_private"]["reason"], "unavailable");
        let chapter = crate::speech::load(&state.workspace, "book").unwrap().chapters[0].id.clone();
        for ids in [vec![], vec!["line".into(); 2], vec!["line".into(); 33]] {
            let target = Target::Batch { chapter:chapter.clone(), selected_ids:ids };
            assert_eq!(call(&mut bridge, Action::Preview { target }).unwrap_err(), "invalid_target");
        }
        assert!(bridge.requests.is_empty());
        let receipt = call(&mut bridge, serde_json::from_value(submit(Uuid::new_v4())).unwrap()).unwrap();
        let id = receipt["proposal_id"].as_str().unwrap().to_owned();
        bridge.decide(&state, owner.clone(), nonce, command(Decision::Deliver { proposal_id:id.clone() })).unwrap();
        match reason {
            "closed" => state.acting_leases.close(&owner, nonce).unwrap(),
            "expired" => state.acting_leases.set_time(std::time::Instant::now() + super::super::lease::TTL),
            _ => {
                let book = crate::speech::load(&state.workspace, "book").unwrap();
                crate::speech::save(&state.workspace, "book", &book).unwrap();
            }
        }
        let opening = bridge.decide(&state, owner.clone(), nonce, command(Decision::Open { proposal_id:id.clone() }));
        assert_eq!(opening.unwrap_err(), if reason == "revision" { app::PROJECT_CHANGED } else { "expired" }, "{reason}");
        assert_eq!(call(&mut bridge, Action::Status { proposal_id:id }).unwrap()["status"], "expired", "{reason}");
    }
}

async fn rpc(api: &axum::Router, profile: &str, client: Uuid, name: &str, arguments: Value) -> Value {
    let body = json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":name,"arguments":arguments}});
    let request = Request::post(format!("/mcp?profile={profile}")).header("host","127.0.0.1:8797")
        .header("content-type","application/json").header("x-speech-client",client.to_string())
        .body(Body::from(body.to_string())).unwrap();
    let response = api.clone().oneshot(request).await.unwrap();
    serde_json::from_slice(&to_bytes(response.into_body(), 1 << 20).await.unwrap()).unwrap()
}

#[tokio::test]
async fn routed_proposals_are_private_replay_safe_and_not_jobs() {
    if !crate::mcp::isolated_test("speech::acting_api::agent::tests::routed_proposals_are_private_replay_safe_and_not_jobs") {
        return;
    }
    let (_root, state) = fixture();
    app::service::record_port(8797);
    let api = crate::build_router(state.clone());
    let open_window = || async {
        let request = Request::get("/mcp/window").header("host","127.0.0.1:8797").body(Body::empty()).unwrap();
        let mut stream = api.clone().oneshot(request).await.unwrap().into_body().into_data_stream();
        let hello = futures_util::StreamExt::next(&mut stream).await.unwrap().unwrap();
        let value: Value = serde_json::from_str(String::from_utf8_lossy(&hello).trim().trim_start_matches("data:").trim()).unwrap();
        (value["window"].as_u64().unwrap(), stream)
    };
    let (first, mut stream) = open_window().await;
    let (_, nonce) = AppState::author_open_performance("book","first",Some(1)).await.unwrap();
    let decide = |proposal: Value| AppState::author_style_plan("book","first",&nonce,1,
        json!({"window":first,"expected_revision":1,"proposal":proposal}));
    decide(bind()).await.unwrap();
    let tool = "project_performance_request";
    let poll = "project_performance_request_status";
    let cancel = "project_performance_request_cancel";
    let client = Uuid::new_v4();
    let other = Uuid::new_v4();
    let proposal = || json!({"pid":"book","expected_revision":1,"target":{"mode":"style","bid":"line"},
        "request_id":Uuid::new_v4().to_string()});
    let call = |client, args| rpc(&api, "full", client, tool, args);
    let current = rpc(&api, "full", client, "project_performance_status", json!({"pid":"book"})).await;
    assert_eq!(current["result"]["structuredContent"], json!({"available":true,"revision":1}));
    let caps = rpc(&api, "full", client, "project_performance_capabilities", json!({"pid":"book","expected_revision":1})).await;
    assert_eq!(caps["result"]["structuredContent"]["modes"]["style"]["available"], true, "{caps}");
    for secret in ["Private", "transcript", "recording", "path", "token", nonce.as_str()] {
        assert!(!caps.to_string().contains(secret));
    }
    let intent = proposal();
    assert!(rpc(&api, "live", client, tool, intent.clone()).await["error"].is_object());
    let mut invalid = intent.clone();
    invalid["request_id"] = json!("00000000-0000-1000-8000-000000000000");
    assert_eq!(call(client, invalid).await["result"]["isError"], true);
    let preview = json!({"pid":"book","expected_revision":1,"target":intent["target"]});
    let checked = rpc(&api, "full", client, "project_performance_preview", preview).await;
    assert_eq!(checked["result"]["structuredContent"]["preview"], intent["target"]);
    assert!(bridge().lock().unwrap().requests.is_empty());
    let request = call(client, intent.clone()).await;
    let receipt = &request["result"]["structuredContent"];
    assert_eq!(receipt["status"], "submitted", "{request}");
    let id = &receipt["proposal_id"];
    let event = tokio::time::timeout(std::time::Duration::from_secs(2), async {
        loop {
            let frame = futures_util::StreamExt::next(&mut stream).await.unwrap().unwrap();
            if String::from_utf8_lossy(&frame).contains("performance_review") { break frame; }
        }
    }).await.unwrap();
    assert!(String::from_utf8_lossy(&event).contains(id.as_str().unwrap()));
    assert!(!String::from_utf8_lossy(&event).contains(&nonce));
    assert_eq!(call(client, intent.clone()).await["result"]["structuredContent"], *receipt);
    let mut conflict = intent.clone();
    conflict["target"]["mode"] = json!("role");
    assert_eq!(call(client, conflict).await["result"]["isError"], true);
    let query = json!({"pid":"book","proposal_id":id});
    for name in [poll, cancel] {
        assert_eq!(rpc(&api, "full", other, name, query.clone()).await["result"]["isError"], true);
        let mut wrong_book = query.clone();
        wrong_book["pid"] = json!("another");
        assert_eq!(rpc(&api, "full", client, name, wrong_book).await["result"]["isError"], true);
    }
    let batch = json!({"calls":[{"name":cancel,"arguments":query}]});
    let withdrawn = rpc(&api,"full",client,"studio_batch",batch).await;
    assert_eq!(withdrawn["result"]["structuredContent"]["calls"][0]["result"]["status"], "cancelled", "{withdrawn}");
    assert!(decide(json!({"deliver":{"proposal_id":id}})).await.is_err());
    assert_eq!(call(client, intent).await["result"]["structuredContent"]["status"], "cancelled");
    for decision in ["open","reject","cancel","switch"] {
        let result = call(client, proposal()).await;
        let id = &result["result"]["structuredContent"]["proposal_id"];
        let query = json!({"pid":"book","proposal_id":id});
        decide(json!({"deliver":{"proposal_id":id}})).await.unwrap();
        if decision == "switch" {
            let (second, _second_stream) = open_window().await;
            let (_, another) = AppState::author_open_performance("book","second",Some(1)).await.unwrap();
            AppState::author_style_plan("book","second",&another,1,
                json!({"window":second,"expected_revision":1,"proposal":bind()})).await.unwrap();
            assert!(decide(json!({"open":{"proposal_id":id}})).await.is_err());
            assert!(AppState::author_style_plan("book","second",&another,1,
                json!({"window":second,"expected_revision":1,"proposal":{"open":{"proposal_id":id}}})).await.is_err());
        } else if decision == "cancel" {
            let withdrawn = rpc(&api, "full", client, cancel, query).await;
            assert_eq!(withdrawn["result"]["structuredContent"]["status"], "cancelled");
            assert!(decide(json!({"open":{"proposal_id":id}})).await.is_err());
            continue;
        } else {
            decide(json!({(decision):{"proposal_id":id}})).await.unwrap();
        }
        let result = rpc(&api, "full", client, poll, query.clone()).await;
        let expected = match decision { "open" => "opened", "reject" => "rejected", _ => "expired" };
        assert_eq!(result["result"]["structuredContent"]["status"], expected);
        assert_eq!(rpc(&api, "full", client, cancel, query).await["result"]["isError"], true);
    }
    assert_eq!(app::project_revision_at(&state.workspace.join("book")).unwrap(), 1);
}
