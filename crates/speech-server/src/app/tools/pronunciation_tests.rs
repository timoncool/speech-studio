use super::*;
use uuid::Uuid;

fn tool(name: &str) -> &'static Tool {
    tools().iter().find(|tool| tool.name == name).unwrap()
}

#[test]
fn exact_forms_and_family_bound_ids() {
    let target = json!({"pid":"book","bid":"line","revision":1,"take":3});
    let mut preview = target.clone();
    preview["selection"] = json!({"start":0,"end":5,"literal":"замок","vowel":1});
    let mut zh = target.clone();
    zh["selection"] = json!({"start":1,"end":2,"literal":"中","pinyin":"zhong1"});
    let ipa = json!({"pid":"book","bid":"line","revision":1,"selection":{"start":0,"end":5,"source":"замок"}});
    let fixture = json!({"pid":"book","bid":"line","revision":1,"mode":"compat"});
    for (name, args) in [
        ("block_stress_words", &target), ("block_stress_agent_preview", &preview),
        ("block_stress_agent_preview", &zh), ("block_ipa_suggest_request", &ipa),
        ("drama_ipa_preview", &fixture),
    ] {
        let prepare = tool(name).call;
        assert!(matches!(prepare(args).unwrap().payload, Payload::Pronunciation(_)));
        assert_eq!(tool_step("one",name,args)["args"],Value::Null);
        for field in ["origin","caller","profile","request_id","audio","include_local_stress_hints","nonce","adopt","text"] {
            let mut forged = args.clone();
            forged[field] = json!("PRIVATE");
            assert!(prepare(&forged).is_err());
        }
        for rev in [Value::Null,json!("1"),json!(1.5),json!(-1),json!(9007199254740992u64)] {
            let mut bad = args.clone();
            bad["revision"] = rev;
            assert!(prepare(&bad).is_err());
        }
    }
    for take in [json!(0),json!(-1),json!(4294967296u64),json!("3")] {
        preview["take"] = take;
        assert!((tool("block_stress_agent_preview").call)(&preview).is_err());
    }
    zh["selection"]["pinyin"] = json!("zhong6");
    assert!((tool("block_stress_agent_preview").call)(&zh).is_err());
    zh["selection"]["pinyin"] = json!("zhong1");
    zh["selection"]["vowel"] = json!(0);
    assert!((tool("block_stress_agent_preview").call)(&zh).is_err());
    for ipa in [false,true] {
        let id = Uuid::from_u128((Uuid::new_v4().as_u128() & !1) | u128::from(ipa));
        for name in ["block_stress_agent_preview","block_stress_agent_render","block_stress_agent_status",
            "block_ipa_suggest_generate","block_ipa_suggest_status"] {
            let args = json!({"request_id":id.to_string()});
            assert_eq!((tool(name).call)(&args).is_ok(), ipa == name.starts_with("block_ipa"));
            assert!((tool(name).call)(&json!({"request_id":id.to_string(),"take":1})).is_err());
        }
    }
}

async fn rpc(api: &Router, client: Uuid, profile: &str, method: &str, params: Value) -> Value {
    let req = Request::post(format!("/mcp?profile={profile}"))
        .header("host","127.0.0.1:8797").header("content-type","application/json")
        .header("x-speech-client",client.to_string())
        .body(Body::from(json!({"jsonrpc":"2.0","id":1,"method":method,"params":params}).to_string())).unwrap();
    let response = api.clone().oneshot(req).await.unwrap();
    let reply: Value = serde_json::from_slice(&reply_of(response).await.unwrap().bytes).unwrap();
    assert!(!reply.to_string().contains("PRIVATE"));
    reply
}

#[tokio::test]
async fn saved_fixture_uses_the_unmodified_router_and_never_accepts_text() {
    if !crate::mcp::isolated_test("app::tools::pronunciation_tests::saved_fixture_uses_the_unmodified_router_and_never_accepts_text") {
        return;
    }
    let root = tempfile::tempdir().unwrap();
    let mut state = crate::AppState::new(root.path());
    state.models_root = root.path().join("models");
    let workspace = state.workspace.clone();
    let api = crate::build_router(state);
    let client = Uuid::new_v4();
    for mode in ["plain","ipa","compat"] {
        let create = Request::post("/projects").header("host","127.0.0.1:8797")
            .header("content-type","application/json")
            .body(Body::from(json!({"corpus":"ru_drama_ipa","drama_ipa_mode":mode}).to_string())).unwrap();
        let created = reply_of(api.clone().oneshot(create).await.unwrap()).await.unwrap();
        assert_eq!(created.status, StatusCode::OK);
        let body: Value = serde_json::from_slice(&created.bytes).unwrap();
        let pid = body["project_id"].as_str().unwrap();
        let rev = crate::app::project_revision_at(&workspace.join(pid)).unwrap();
        let block = &body["project"]["chapters"][0]["blocks"][3];
        let call = json!({"name":"drama_ipa_preview","arguments":{
            "pid":pid,"bid":block["id"],"revision":rev,"mode":mode
        }});
        let direct = rpc(&api,client,"full","tools/call",call.clone()).await;
        let result = &direct["result"]["structuredContent"];
        assert_eq!(result["mode"],mode,"{direct}");
        assert_eq!(result["wire"].as_str().unwrap().matches("<|phoneme_start|>").count(),
            if mode == "plain" { 0 } else { 2 });
        if mode == "compat" && result["available"] == false {
            assert!(result["forecast"].is_null());
        }
        for key in ["quality","delivery","audio","file","job_id","dll_sha256"] {
            assert!(result.get(key).is_none());
        }
        let mut injected = call.clone();
        injected["arguments"]["text"] = json!("PRIVATE");
        let mut stale = call.clone();
        stale["arguments"]["revision"] = json!(rev + 1);
        let batch = json!({"name":"studio_batch","arguments":{"keep_going":true,"calls":[injected,stale,call]}});
        let response = rpc(&api,client,"full","tools/call",batch).await;
        let calls = &response["result"]["structuredContent"]["calls"];
        assert!(calls[0]["error"].is_string());
        assert!(calls[1]["error"].is_string());
        assert_eq!(calls[2]["result"],*result);
        assert_eq!(crate::app::project_revision_at(&workspace.join(pid)).unwrap(),rev);
    }
}

#[test]
fn bounded_word_positions_are_scalars_not_bytes_or_utf16() {
    let words = pronunciation::candidates("ёлка кое-как", "ru").unwrap();
    assert_eq!(words["words"][1],json!({"start":5,"end":12,"literal":"кое-как","vowels":[6,7,10]}));
    let points = pronunciation::candidates("𠀀中","zh").unwrap();
    assert_eq!(points["words"][1],json!({"start":1,"end":2,"literal":"中"}));
    assert!(pronunciation::candidates(&"中".repeat(129),"zh").is_err());
    assert!(pronunciation::candidates("[[PRIVATE]]","ru").is_err());
}

#[tokio::test]
async fn discovery_and_private_ipa_lifecycle() {
    if !crate::mcp::isolated_test("app::tools::pronunciation_tests::discovery_and_private_ipa_lifecycle") { return; }
    let root = tempfile::tempdir().unwrap();
    let workspace = root.path().join("workspace");
    std::fs::create_dir(&workspace).unwrap();
    std::fs::write(workspace.join("acting.json"), br#"{"m1":true,"m2":false}"#).unwrap();
    let state = crate::AppState::new(root.path());
    let mut book = crate::speech::from_text("PRIVATE","замок","Reader");
    book.settings.lang = "ru".into();
    book.settings.engine = crate::engines::supertonic::ENGINE.into();
    book.settings.voice = Some("F1".into());
    book.settings.auto_stress = false;
    book.settings.normalize = false;
    book.chapters[0].blocks[0].id = "line".into();
    book.chapters[0].blocks[0].voice = Some("F1".into());
    crate::speech::save(&workspace,"book",&book).unwrap();
    crate::app::service::record_port(8797);
    let api = crate::build_router(state.clone()).layer(axum::Extension(state));
    let client = Uuid::new_v4();
    let names: Vec<_> = tools().iter().filter(|t| pronunciation::known(t.name)).collect();
    assert_eq!(names.len(), 8);
    for profile in ["live","full"] {
        let list = rpc(&api,client,profile,"tools/list",json!({})).await;
        let listed = list["result"]["tools"].as_array().unwrap();
        for tool in &names {
            assert_eq!(listed.iter().any(|item| item["name"] == tool.name), profile == "full");
            assert_eq!((tool.schema)()["additionalProperties"], false);
            assert_eq!(annotations(tool.name)["destructiveHint"], false);
            assert!(!Caller::Chat.allows(tool.name));
        }
    }
    let open = crate::AppState::author_performance_request(8797,"book","one",None,None,false).unwrap();
    let response = api.clone().oneshot(open).await.unwrap();
    let nonce = response.headers()["x-acting-nonce"].to_str().unwrap();
    let author = |operation: &'static str, body: Value| {
        let request = crate::AppState::author_pronunciation_request(8797,"book","line","one",nonce,1,operation,body).unwrap();
        let api = api.clone();
        async move {
            let response = api.oneshot(request).await.unwrap();
            serde_json::from_slice::<Value>(&reply_of(response).await.unwrap().bytes).unwrap()
        }
    };
    assert_eq!(author("pending",json!({})).await["pending"], json!([]));
    let args = json!({"pid":"book","bid":"line","revision":1,"selection":{"start":0,"end":5,"source":"замок"}});
    let propose = json!({"name":"block_ipa_suggest_request","arguments":args});
    assert!(rpc(&api,client,"live","tools/call",propose.clone()).await["error"].is_object());
    let mut wrong = propose.clone();
    wrong["arguments"]["revision"] = json!(2);
    assert_eq!(rpc(&api,client,"full","tools/call",wrong).await["result"]["isError"],true);
    let mut forged = propose.clone();
    forged["arguments"]["origin"] = json!("window:main");
    let denied = json!({"name":"studio_batch","arguments":{"calls":[forged]}});
    let reply = rpc(&api,client,"full","tools/call",denied).await;
    assert!(reply["result"]["structuredContent"]["calls"][0]["error"].is_string());
    assert_eq!(author("pending",json!({})).await["pending"],json!([]));
    let response = rpc(&api,client,"full","tools/call",propose).await;
    let pending = &response["result"]["structuredContent"];
    assert_eq!(pending["status"],"pending","{response}");
    assert_eq!(tool_done("one",&Ok::<_,String>(pending))["summary"],"");
    assert_eq!(tool_done::<Value>("one",&Err(nonce.into()))["summary"],"");
    assert_eq!(pending.as_object().unwrap().len(),3);
    assert!(!pending.to_string().contains("замок"));
    let id = json!({"request_id":pending["request_id"]});
    let generate = json!({"name":"block_ipa_suggest_generate","arguments":id});
    let status = json!({"name":"block_ipa_suggest_status","arguments":id});
    let batch = json!({"name":"studio_batch","arguments":{"calls":[generate,status]}});
    let before = rpc(&api,client,"full","tools/call",batch.clone()).await;
    assert_eq!(before["result"]["structuredContent"]["calls"][0]["result"],*pending);
    let other = rpc(&api,Uuid::new_v4(),"full","tools/call",status.clone()).await;
    assert_eq!(other["result"]["isError"],true);
    let inbox = author("pending",json!({})).await;
    let item = &inbox["pending"][0];
    assert_ne!(item["request_id"],pending["request_id"]);
    assert_eq!(item["display_code"],pending["display_code"]);
    let decision = json!({"request_id":item["request_id"],"intent":item["intent"]});
    let another = crate::AppState::author_performance_request(8797,"book","two",None,None,false).unwrap();
    let other_editor = api.clone().oneshot(another).await.unwrap();
    let other_nonce = other_editor.headers()["x-acting-nonce"].to_str().unwrap();
    let wrong = crate::AppState::author_pronunciation_request(8797,"book","line","two",other_nonce,1,"allow",decision.clone()).unwrap();
    assert_eq!(api.clone().oneshot(wrong).await.unwrap().status(),StatusCode::FORBIDDEN);
    assert_eq!(author("allow",decision).await["status"],"allowed");
    let after = rpc(&api,client,"full","tools/call",batch).await;
    let calls = &after["result"]["structuredContent"]["calls"];
    let ready = &calls[0]["result"];
    assert_eq!(ready["status"],"ready","{after}");
    assert_eq!(ready["result"]["selection"]["source"],"замок");
    assert_eq!(*ready,calls[1]["result"]);
    assert_eq!(rpc(&api,client,"full","tools/call",generate).await["result"]["structuredContent"],*ready);
    assert_eq!(author("revoke",json!({"request_id":item["request_id"]})).await["status"],"revoked");
    let closed = rpc(&api,client,"full","tools/call",status).await;
    assert_eq!(closed["result"]["structuredContent"]["status"],"revoked");
    assert!(!closed.to_string().contains("замок"));
}

#[tokio::test]
async fn dictionary_direct_and_batch_reject_unpinned_writes() {
    for (name, rev) in [("dictionary_set",json!("A".repeat(64))), ("project_dictionary_set",json!("1"))] {
        for args in [json!({"pid":"book","entries":[]}), json!({"pid":"book","entries":[],"rev":rev})] {
            let direct = run_for_agent(tool(name), &args).await.err().unwrap();
            assert_eq!(direct,"invalid_revision");
            let calls = batch(&json!({"calls":[{"name":name,"arguments":args}]}), Caller::Agent).await.unwrap();
            assert_eq!(calls["calls"][0]["error"],direct);
        }
    }
}

#[tokio::test]
async fn concurrent_dictionary_snapshots_publish_once_per_winner() {
    if !crate::mcp::isolated_test("app::tools::pronunciation_tests::concurrent_dictionary_snapshots_publish_once_per_winner") {
        return;
    }
    let root = tempfile::tempdir().unwrap();
    let state = crate::AppState::new(root.path());
    crate::speech::save(&state.workspace,"book",&crate::speech::from_text("PRIVATE","Hello","Reader")).unwrap();
    let _router = crate::build_router(state);
    for (read, write, args) in [
        ("dictionary_get","dictionary_set",json!({})),
        ("project_dictionary_get","project_dictionary_set",json!({"pid":"book"})),
    ] {
        let Answer::Json(first) = run_for_agent(tool(read), &args).await.unwrap() else { panic!() };
        let mut update = args;
        update["rev"] = first["rev"].clone();
        update["entries"] = json!([{"id":"one","find":"cat","say":"PRIVATE"}]);
        let mut events = crate::app::events::subscribe();
        let Answer::Json(saved) = run_for_agent(tool(write), &update).await.unwrap() else { panic!() };
        assert_ne!(saved["rev"], first["rev"]);
        update["entries"] = json!([]);
        let stale = batch(&json!({"calls":[{"name":write,"arguments":update}]}),Caller::Agent).await.unwrap();
        assert!(stale["calls"][0]["error"].as_str().unwrap().contains("_changed"));
        assert!(run_for_agent(tool(write), &update).await.err().unwrap().contains("_changed"));
        let mut changes = 0;
        let mut journal = 0;
        while !events.is_empty() {
            let event = events.try_recv().unwrap();
            assert!(!event.contains("PRIVATE"));
            let notice: Value = serde_json::from_str(&event).unwrap();
            if notice["changed"] == "journal" { journal += 1; }
            else if notice["by"] == "agent" { changes += 1; }
        }
        assert_eq!((changes, journal), (1,1));
    }
    let history = std::fs::read_to_string(root.path().join("journal.jsonl")).unwrap();
    assert_eq!(history.lines().count(),2);
    assert!(!history.contains("PRIVATE"));
}
