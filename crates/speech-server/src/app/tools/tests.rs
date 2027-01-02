use super::*;

mod director;

#[tokio::test]
async fn verify29_tools() {
    if !crate::mcp::isolated_test("app::tools::tests::verify29_tools") {
        return;
    }
    let root = tempfile::tempdir().unwrap();
    let mut state = crate::AppState::new(root.path());
    state.models_root = root.path().join("models");
    state.voices_dir = root.path().join("voices");
    state.llama_bin = root.path().join("local-server");
    std::fs::create_dir_all(&state.voices_dir).unwrap();
    crate::audio::wavio::write_mono_f32(&state.voices_dir.join("A.wav"), &[0.1; 32000], 16000).unwrap();
    let api = crate::build_router(state.clone());
    let rpc = |profile: &str, method: &str, params: Value| {
        let request = Request::post(format!("/mcp?profile={profile}"))
            .header("host", "localhost").header("content-type", "application/json")
            .body(Body::from(json!({"jsonrpc":"2.0","id":1,"method":method,"params":params}).to_string())).unwrap();
        let api = api.clone();
        async move {
            let response = api.oneshot(request).await.unwrap();
            assert_eq!(response.status(), StatusCode::OK);
            serde_json::from_slice::<Value>(&reply_of(response).await.unwrap().bytes).unwrap()
        }
    };
    let full = rpc("full", "tools/list", json!({})).await;
    let live = rpc("live", "tools/list", json!({})).await;
    for name in ["voice_transfer_reference","voice_transfer_suggest","voice_transfer","voice_transfer_sample","voice_transfer_keep"] {
        for (list, visible) in [(&full, true), (&live, false)] {
            assert_eq!(list["result"]["tools"].as_array().unwrap().iter().any(|t| t["name"] == name), visible, "{name}");
        }
        let denied = rpc("live", "tools/call", json!({"name":name})).await;
        assert_eq!(denied["error"]["code"], -32602);
    }
    let send = json!({"name":"voice_transfer_suggest","arguments":{"action":"confirm","token":"PRIVATE","input":{}}});
    let denied = rpc("full", "tools/call", send.clone()).await;
    assert_eq!(denied["result"]["isError"], true);
    assert!(!denied.to_string().contains("PRIVATE"));
    let reference = json!({"name":"A","source":"current","lang":"en","draft":"Private",
        "span":{"start":0,"end":16000}});
    let request = Request::post("/voices/transfer/reference")
        .header("host","localhost").header("origin","http://localhost")
        .header("x-speech-window","main").header("content-type","application/json")
        .body(Body::from(reference.to_string())).unwrap();
    let response = api.clone().oneshot(request).await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let review: Value = serde_json::from_slice(&reply_of(response).await.unwrap().bytes).unwrap();
    let id = review["reference_id"].as_str().unwrap();
    let key = uuid::Uuid::new_v4().to_string();
    // The blind A/B decision belongs to a window; a tool's preview key is
    // not a capability for either the labels or the biometric measurements.
    let reveal = Request::post("/voices/transfer/reveal")
        .header("host","localhost").header("content-type","application/json")
        .extension(super::voice_transfer::Owner(uuid::Uuid::parse_str(&key).unwrap()))
        .body(Body::from(json!({"ids":[id, "Other"]}).to_string())).unwrap();
    let denied = api.clone().oneshot(reveal).await.unwrap();
    assert_eq!(denied.status(), StatusCode::FORBIDDEN);
    let calls = json!([
        {"name":"voice_transfer_reference","arguments":reference},
        {"name":"voice_transfer_suggest","arguments":{"action":"prepare","input":{}}},
        send,
        {"name":"voice_transfer_sample","arguments":{"id":id,"preview_key":key}},
        {"name":"voice_transfer_keep","arguments":{"id":id,"preview_key":key,"name":"New"}},
        {"name":"voice_transfer","arguments":{"source":"A","lang":"en","text":"Target"}}
    ]);
    let batch = rpc("full","tools/call",json!({"name":"studio_batch","arguments":{"keep_going":true,"calls":calls}})).await;
    let results = batch["result"]["structuredContent"]["calls"].as_array().unwrap();
    assert_eq!(results.len(), 6);
    for (index, call) in calls.as_array().unwrap().iter().enumerate() {
        let single = rpc("full","tools/call",call.clone()).await;
        assert_eq!(single["result"]["isError"], true, "{single}");
        let error = results[index]["error"].as_str().unwrap();
        if index < 3 {
            assert!(error.contains("transfer_window_only"), "{error}");
        }
        assert!(!error.contains("PRIVATE"));
    }
    assert!(!state.voices_dir.join("New.wav").exists());

    // The matching in-process owner can propose, but cannot read the
    // cut or perform the native decision. A copy of HTTP headers is insufficient.
    let proposed = rpc("full", "tools/call", json!({"name":"voice_transfer_reference","arguments":{
        "action":"prepare","request_author":true, "name":"A","source":"current",
        "lang":"en","draft":"Only seen in the editor","span":{"start":0,"end":16000}
    }})).await;
    let receipt = &proposed["result"]["structuredContent"];
    let request_id = receipt["request_id"].as_str().expect("reference request");
    let secret = receipt["preview_key"].as_str().unwrap();
    assert_eq!(receipt.as_object().unwrap().len(), 3);
    assert_eq!(receipt["status"],"pending");
    assert!(!proposed.to_string().contains("Only seen"));
    let author = |operation: &str, body: Value| {
        let mut request = crate::app::acting_settings::author_request(8797, Some(json!({"operation":operation, "body":body})));
        *request.method_mut() = Method::POST;
        *request.uri_mut() = "/voices/transfer/review".parse().unwrap();
        request
    };
    let decision = json!({"id":request_id});
    for mut request in [author("pending",json!({})),author("approve",decision.clone()),author("audio",decision.clone())] {
        request.extensions_mut().clear();
        assert_eq!(api.clone().oneshot(request).await.unwrap().status(), StatusCode::FORBIDDEN);
    }
    let native = |operation: &str, data: Value| {
        let call = api.clone().oneshot(author(operation,data));
        async move {
            let response = call.await.unwrap();
            assert_eq!(response.status(), StatusCode::OK);
            assert_eq!(response.headers()["cache-control"], "no-store");
            serde_json::from_slice::<Value>(&reply_of(response).await.unwrap().bytes).unwrap()
        }
    };
    let pending = native("pending",json!({})).await;
    assert_eq!(pending["requests"][0]["id"],request_id);
    assert_eq!(pending["requests"][0]["draft"],"Only seen in the editor");
    assert!(!pending.to_string().contains(secret));
    let sample = native("audio",decision.clone()).await;
    assert!(sample["wav"].as_str().unwrap().starts_with("UklG"));
    let status = json!({"action":"status","request_id":request_id,"preview_key":secret});
    let wrong = rpc("full","tools/call",json!({"name":"voice_transfer_suggest","arguments":status})).await;
    assert_eq!(wrong["result"]["isError"], true);
    let poll = json!({"name":"voice_transfer_reference","arguments":status});
    let waiting = rpc("full","tools/call",poll.clone()).await;
    assert!(waiting["result"]["structuredContent"]["reference_id"].is_null());
    assert_eq!(native("approve",decision.clone()).await, json!({"ok":true}));
    assert_eq!(native("pending",json!({})).await,json!({"requests":[]}));
    let late = api.clone().oneshot(author("approve",decision)).await.unwrap();
    assert_eq!(late.status(),StatusCode::GONE);
    let done = rpc("full","tools/call",poll).await;
    let value = &done["result"]["structuredContent"];
    assert_eq!(value["status"],"done","{value}");
    assert!(value["generation"].is_string() && value["reference_id"].is_string());
    assert!(value["modes"].is_array());
    for private in [secret,"Only seen","/voices/", "draft","wav"] {
        assert!(!done.to_string().contains(private));
    }
    let leak = rpc("full","tools/call",json!({"name":"voice_transfer_sample","arguments":{
        "preview_key":secret,"id":value["reference_id"]
    }})).await;
    assert_eq!(leak["result"]["isError"],true);

    // The local selection must actually exist to propose a recipient.
    // No inference starts on prepare or cancel.
    let weights = crate::engines::models::resolve_mt(&state.models_root, &json!({})).0;
    assert!(weights.starts_with(root.path()));
    std::fs::create_dir_all(weights.parent().unwrap()).unwrap();
    std::fs::write(weights, b"test weights").unwrap();
    std::fs::write(&state.llama_bin, b"not executable").unwrap();
    let proposal = rpc("full","tools/call",json!({"name":"voice_transfer_suggest","arguments":{
        "action":"prepare","request_author":true,
        "input":{"provider":"local","text":"Private proposal","operation":"punctuate"}
    }})).await;
    let pending = &proposal["result"]["structuredContent"];
    assert_eq!(pending["status"], "pending");
    assert!(!proposal.to_string().contains("Private proposal"));
    let request_id = pending["request_id"].as_str().unwrap();
    let preview_key = pending["preview_key"].as_str().unwrap();
    assert_ne!(key, preview_key);
    for name in ["voice_transfer_reference","voice_transfer_suggest","voice_transfer_keep"] {
        for action in ["status","cancel"] {
            let call = json!({"name":name,"arguments":{"action":action,"request_id":request_id,"preview_key":key}});
            let direct = rpc("full","tools/call",call.clone()).await;
            assert_eq!(direct["result"]["isError"], true, "{direct}");
            let batch = rpc("full","tools/call",json!({"name":"studio_batch","arguments":{"calls":[call]}})).await;
            assert!(batch["result"]["structuredContent"]["calls"][0]["error"].is_string(), "{batch}");
            assert!(!direct.to_string().contains(&key) && !batch.to_string().contains(&key));
        }
    }

    let follow = |action: &str| json!({"name":"voice_transfer_suggest","arguments":{
        "action":action,"request_id":request_id,"preview_key":preview_key
    }});
    let status = rpc("full","tools/call",follow("status")).await;
    assert_eq!(status["result"]["structuredContent"]["status"], "pending");
    assert!(!status.to_string().contains(preview_key));
    let cancel = rpc("full","tools/call",json!({"name":"studio_batch","arguments":{"calls":[follow("cancel")]}})).await;
    assert_eq!(cancel["result"]["structuredContent"]["calls"][0]["result"]["status"], "cancelled");
    assert!(!cancel.to_string().contains(preview_key));

    use crate::jobs::{JobKind, JobMeta};
    let (release, blocked) = std::sync::mpsc::channel::<()>();
    let running = state.jobs.enqueue(JobMeta::new(JobKind::VoiceTransfer, None), Box::new(move |_| {
        blocked.recv_timeout(Duration::from_secs(10)).map_err(|error| error.to_string())?;
        Ok(json!({}))
    })).await.unwrap();
    let queued = state.jobs.enqueue(JobMeta::new(JobKind::VoiceTransfer, Some("voice:transfer")),
        Box::new(|_| panic!("cancelled preview ran"))).await.unwrap();
    let args = json!({"job_id":queued});
    let status = rpc("full","tools/call",json!({"name":"job_get","arguments":args})).await;
    assert_eq!(status["result"]["structuredContent"]["id"], queued);
    let cancelled = rpc("full","tools/call",json!({"name":"studio_batch","arguments":{"calls":[
        {"name":"job_cancel","arguments":args}, {"name":"studio_wait","arguments":args}
    ]}})).await;
    release.send(()).unwrap();
    assert_eq!(state.jobs.wait(&running, 5).await.unwrap()["status"], "done");
    let terminal = &cancelled["result"]["structuredContent"]["calls"][1]["result"]["state"];
    assert_eq!(terminal["id"], queued);
    assert_eq!(terminal["status"], "cancelled");
    assert!(terminal["result"].is_null());
}

async fn rpc(api: &Router, profile: &str, method: &str, params: Value) -> Value {
    use axum::{body::{to_bytes, Body}, http::Request};
    use tower::ServiceExt;

    let body = json!({"jsonrpc":"2.0","id":1,"method":method,"params":params});
    let request = Request::post(format!("/mcp?profile={profile}"))
        .header("host", "127.0.0.1")
        .header("content-type", "application/json")
        .body(Body::from(body.to_string())).unwrap();
    let response = api.clone().oneshot(request).await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    serde_json::from_slice(&to_bytes(response.into_body(), 4 << 20).await.unwrap()).unwrap()
}

#[test]
fn voice_listen_draft_cursor_is_optional_and_independent_of_heard() {
    let tool = tools().iter().find(|tool| tool.name == "voice_listen").unwrap();
    let schema = (tool.schema)();
    assert_eq!(schema["required"], json!([]));
    let cursor = &schema["properties"]["draft_after"];
    assert_eq!(cursor["type"], "integer");
    assert_eq!(cursor["minimum"], 0);
    assert_eq!(cursor["maximum"], u64::MAX);
    let snapshot = json!({
        "heard": 3, "lines": [], "listening": true, "gated": 1, "error": null,
        "partial": null, "draft": {"n": 7, "start": 1.2, "text": "ещё не всё"}
    });
    let answer = tool_result_copy(tool.name, snapshot.clone());
    assert_eq!(answer, snapshot);
    for (args, suffix) in [
        (json!({}), ""),
        (json!({"after":3,"seconds":5}), "?after=3&seconds=5"),
        (json!({"draft_after":0}), "?draft_after=0"),
        (json!({"after":answer["heard"],"draft_after":answer["draft"]["n"],"seconds":5}), "?after=3&draft_after=7&seconds=5"),
        (json!({"draft_after":u64::MAX}), "?draft_after=18446744073709551615"),
    ] {
        let call = (tool.call)(&args).unwrap();
        assert_eq!(call.method, Method::GET);
        assert_eq!(call.path, format!("/speech/listen/next{suffix}"));
        assert!(matches!(call.payload, Payload::None));
    }
    for invalid in [json!(null), json!(false), json!("0"), json!(-1), json!(1.5), json!(1e20), json!([]), json!({})] {
        assert!((tool.call)(&json!({"after":3,"draft_after":invalid})).is_err(), "{invalid}");
    }
}

#[tokio::test]
async fn voice_listen_mcp_keeps_final_lines_and_filters_gated_speech() {
    use crate::listening::recognition;
    if !crate::mcp::isolated_test("app::tools::tests::voice_listen_mcp_keeps_final_lines_and_filters_gated_speech") {
        return;
    }
    let root = tempfile::tempdir().unwrap();
    let api = crate::build_router(crate::AppState::new(root.path()));
    let listen = |args: Value| rpc(&api, "full", "tools/call", json!({"name":"voice_listen","arguments":args}));
    recognition::conversation_for_test(std::time::Instant::now() - std::time::Duration::from_secs(10), &[
        (1.0, 2.0, "первый", false, true),
        (3.0, 4.0, "скрытый", false, false),
        (5.0, 5.0, "второй", true, true),
    ]);
    let invalid = listen(json!({"draft_after":"0"})).await;
    assert_eq!(invalid["result"]["isError"], true, "{invalid}");
    let (all, tail, idle) = tokio::join!(
        listen(json!({})),
        listen(json!({"after":1,"draft_after":99,"seconds":1})),
        listen(json!({"after":2,"draft_after":0,"seconds":1})),
    );
    recognition::end_for_test();
    for response in [&all, &tail, &idle] {
        assert!(!response.to_string().contains("скрытый"));
        let reply = &response["result"]["structuredContent"];
        assert_eq!(reply["heard"], 2, "{response}");
        assert_eq!(reply["gated"], 1);
        assert_eq!(reply["listening"], true);
        assert_eq!(reply["draft"], Value::Null);
    }
    let lines = &all["result"]["structuredContent"]["lines"];
    assert_eq!(lines.as_array().unwrap().len(), 2);
    assert_eq!(lines[0]["text"], "первый");
    assert_eq!(lines[0]["echo"], false);
    assert_eq!(lines[1]["n"], 2);
    assert_eq!(lines[1]["typed"], true);
    assert_eq!(tail["result"]["structuredContent"]["lines"], json!([lines[1]]));
    assert_eq!(idle["result"]["structuredContent"]["lines"], json!([]));
}

#[tokio::test]
async fn mcp_agent_edits_one_of_twenty_lines_and_reopens_the_project() {
    const ROOT: &str = "SPEECH_TEST_ENSEMBLE_ROOT";
    const NAME: &str = "Синтетические субтитры Speech 82";
    let Some(root) = std::env::var_os(ROOT) else {
        // The journal, router and agent port are process-wide. Restart with only the disk state.
        let root = tempfile::tempdir().unwrap();
        for phase in ["edit", "reopen"] {
            let output = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", "app::tools::tests::mcp_agent_edits_one_of_twenty_lines_and_reopens_the_project", "--nocapture"])
                .env(ROOT, root.path())
                .env("SPEECH_TEST_ENSEMBLE_PHASE", phase)
                .output().unwrap();
            let stdout = String::from_utf8_lossy(&output.stdout);
            assert!(output.status.success() && stdout.contains("1 passed"), "{phase}: {stdout}\n{}", String::from_utf8_lossy(&output.stderr));
        }
        return;
    };
    let root = std::path::PathBuf::from(root);
    let edit = std::env::var("SPEECH_TEST_ENSEMBLE_PHASE").unwrap() == "edit";
    let mut state = crate::AppState::new(&root);
    state.models_root = root.join("test-models");
    if edit {
        std::fs::create_dir(&state.models_root).unwrap();
        crate::engines::models::set_selection(&state.models_root, "llm_provider", "agent").unwrap();
    }
    let roles = ["Анна", "Борис", "Вера", "Глеб", "Дарья", "Егор", "Жанна", "Илья", "Кира", "Лев"];
    let pid = "efa92db6ba";
    if edit {
        let lines = [
            "Я нашла на столе ключ, но дверь уже заперта.",
            "Сверю записи и вернусь до полудня.",
            "Ветер стих, теперь слышно реку.",
            "На карте остался только северный берег.",
            "Письмо пришло раньше, чем мы ожидали.",
            "Давайте сверим время по старым часам.",
            "В витрине отражается вечерний свет.",
            "Я оставил фонарь у лестницы.",
            "Здесь пахнет яблоками и мокрым камнем.",
            "Путь короткий, зато мост скользкий.",
            "Ключ оказался в книге, между двумя листами.",
            "Я отметил встречу карандашом на полях.",
            "К реке мы спустимся после дождя.",
            "Северный берег видно с верхней площадки.",
            "В письме всего одна точная дата.",
            "Часы идут верно, я проверил маятник.",
            "Вечером витрина станет совсем тёмной.",
            "Фонарь пригодится у каменных ступеней.",
            "Яблоки можно оставить в корзине.",
            "Мост открыт, но идите осторожно.",
        ];
        let cues: Vec<_> = lines.iter().enumerate().map(|(index, text)| {
            let start = (2 + 180 * (index / 10) + 7 * (index % 10)) as f64;
            crate::text::subimport::Cue {
                start, end: start + 4.0, text: text.to_string(), speaker: Some(roles[index % 10].into()),
            }
        }).collect();
        let book = crate::speech::from_cues(NAME, &cues, &t!("speech-narrator"));
        for _ in 0..3 {
            crate::speech::save(&state.workspace, pid, &book).unwrap();
        }
    }
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    crate::app::service::record_port(listener.local_addr().unwrap().port());
    let api = crate::build_router(state.clone());
    let server = api.clone();
    tokio::spawn(async move { axum::serve(listener, server).await.unwrap() });
    let init = rpc(&api, "full", "initialize", json!({"clientInfo":{"name":"ensemble","version":"1"}})).await;
    assert!(init["result"]["capabilities"]["tools"].is_object(), "{init}");
    let call = |name: &str, arguments: Value| {
        let reply = rpc(&api, "full", "tools/call", json!({"name":name,"arguments":arguments}));
        async move {
            let response = reply.await;
            assert_eq!(response["result"]["isError"], false, "{response}");
            response["result"]["structuredContent"].clone()
        }
    };
    let read = json!({"pid":pid,"response_format":"detailed"});
    let mut project = call("project_get", read.clone()).await;
    let snapshot = root.join("expected.json");
    if edit {
        assert_eq!(project["_studio_rev"], 3);
        let mut stale = project.clone();
        let blocks = project["chapters"][0]["blocks"].as_array_mut().unwrap();
        assert_eq!(blocks.len(), 20);
        for (index, block) in blocks.iter().enumerate() {
            assert_eq!(block["speaker"], roles[index % roles.len()]);
        }
        assert_eq!(blocks[0]["start"], 2.0);
        assert_eq!(blocks[0]["end"], 6.0);
        assert_eq!(blocks[0]["text"], "Я нашла на столе ключ, но дверь уже заперта.");
        blocks[0]["text"] = json!("Я нашла на столе ключ, а дверь уже заперта.");
        let saved = call("project_update", json!({"pid":pid,"project":project})).await;
        assert_eq!(saved["_studio_rev"], 4);
        let journal = call("journal_get", json!({})).await;
        let expected = json!({"chapters":project["chapters"],"cast":project["cast"],"journal":journal});
        std::fs::write(&snapshot, serde_json::to_vec(&expected).unwrap()).unwrap();

        stale["chapters"][0]["blocks"][0]["text"] = json!("Ключ пропал, а дверь открыта.");
        let conflict = rpc(&api, "full", "tools/call", json!({
            "name":"project_update","arguments":{"pid":pid,"project":stale}
        })).await;
        assert_eq!(conflict["result"]["isError"], true, "{conflict}");
        let error = conflict["result"]["content"][0]["text"].as_str().unwrap();
        assert!(error.contains("project_changed"), "{conflict}");
        project = call("project_get", read.clone()).await;
    }
    let journal = call("journal_get", json!({})).await;
    assert_eq!(journal.as_array().unwrap().len(), 1);
    assert_eq!(journal[0]["source"], "agent");
    assert_eq!(journal[0]["verb"], "update");
    assert_eq!(journal[0]["kind"], "project");
    assert_eq!(journal[0]["target"], NAME);
    let expected: Value = serde_json::from_slice(&std::fs::read(snapshot).unwrap()).unwrap();
    assert_eq!(journal, expected["journal"]);
    assert_eq!(project["_studio_rev"], 4);
    assert_eq!(crate::app::project_revision_at(&state.workspace.join(pid)).unwrap(), 4);
    assert_eq!(project["chapters"], expected["chapters"]);
    assert_eq!(project["cast"], expected["cast"]);
    if edit {
        return;
    }
    let chapter = &project["chapters"][0];
    let characters: Vec<_> = roles.iter().enumerate().map(|(i, name)| {
        json!({"name":name,"gender":if i % 2 == 0 { "female" } else { "male" },"age":"adult"})
    }).collect();
    let lines: Vec<_> = chapter["blocks"].as_array().unwrap().iter().enumerate().map(|(i, block)| {
        json!({"speaker":block["speaker"],"text":block["text"],"direction":if i == 0 { "спокойно" } else { "" }})
    }).collect();
    let answers = [json!({"characters":characters}), json!({"lines":lines})];
    for cancel_at in 0..2 {
        let job = call("project_cast_characters", json!({"pid":pid,"chapter":chapter["id"]})).await;
        let id = job["job_id"].as_str().unwrap();
        let args = json!({"job_id":id});
        for (pass, answer) in answers.iter().enumerate() {
            let pending = call("assistant_requests_wait", json!({"seconds":5})).await;
            let question = &pending["requests"][0];
            assert_eq!(question["kind"], "studio_model", "{pending}");
            assert_eq!(call("job_get", args.clone()).await["status"], "running");
            let reply = json!({"request_id":question["id"],"answer":answer});
            if pass < cancel_at {
                call("assistant_request_answer", reply).await;
                continue;
            }
            assert_eq!(call("job_cancel", args.clone()).await["status"], "cancelling");
            let late = rpc(&api, "full", "tools/call", json!({"name":"assistant_request_answer","arguments":reply})).await;
            assert_eq!(late["result"]["isError"], true, "{late}");
            assert_eq!(state.jobs.wait(id, 5).await.unwrap()["status"], "cancelled");
            assert_eq!(call("assistant_requests_wait", json!({"seconds":1})).await["requests"], json!([]));
            assert_eq!(call("project_get", read.clone()).await, project);
            assert_eq!(crate::app::project_revision_at(&state.workspace.join(pid)).unwrap(), 4);
            break;
        }
    }
}

#[tokio::test]
async fn mcp_assistant_respects_profile_and_recipient_on_the_shared_router() {
    use dub_llm::test_http::{serve, Reply};

    if !crate::mcp::isolated_test("app::tools::tests::mcp_assistant_respects_profile_and_recipient_on_the_shared_router") {
        return;
    }
    let root = tempfile::tempdir().unwrap();
    let mut state = crate::AppState::new(root.path());
    state.models_root = root.path().join("test-models");
    std::fs::create_dir(&state.models_root).unwrap();
    let settings = state.models_root.join("active.json");
    std::fs::write(&settings, r#"{"assistant":"agent"}"#).unwrap();
    let api = crate::build_router(state);
    let call = |name: &str, args: Value| rpc(&api, "full", "tools/call", json!({"name":name,"arguments":args}));
    let messages = json!([{"role":"user","content":"Private question"}]);
    let agent = json!({"assistant":"agent","messages":messages,"seconds":5});
    for (profile, visible) in [("full", true), ("live", false)] {
        let list = rpc(&api, profile, "tools/list", json!({})).await;
        let listed = list["result"]["tools"].as_array().unwrap();
        for name in ["assistant_models", "assistant_chat", "assistant_requests_wait", "assistant_request_answer"] {
            assert_eq!(listed.iter().any(|tool| tool["name"] == name), visible, "{profile}: {name}");
        }
    }
    let denied = rpc(&api, "live", "tools/call", json!({"name":"assistant_chat","arguments":agent})).await;
    assert_eq!(denied["error"]["code"], -32602);
    let catalog = call("assistant_models", json!({})).await;
    let models = &catalog["result"]["structuredContent"];
    assert_eq!(models["assistant"], "agent", "{catalog}");
    assert_eq!(models["agent_connected"], true);
    assert_eq!(models["agent_polling"], false);
    let (chat, ()) = tokio::join!(call("assistant_chat", agent.clone()), async {
        let waiting = call("assistant_requests_wait", json!({"seconds":2})).await;
        let id = &waiting["result"]["structuredContent"]["requests"][0]["id"];
        assert!(id.is_string(), "{waiting}");
        let invalid = call("assistant_request_answer", json!({"request_id":id,"answer":false})).await;
        assert_eq!(invalid["result"]["isError"], true, "{invalid}");
        let answered = call("assistant_request_answer", json!({"request_id":id,"answer":"Hello"})).await;
        assert_eq!(answered["result"]["isError"], false, "{answered}");
    });
    let stream = &chat["result"]["structuredContent"];
    assert_eq!(stream["ended"], true, "{chat}");
    assert!(stream["events"].as_array().unwrap().iter().any(|event| event["text"] == "Hello"));

    let server = serve(vec![
        Reply::json(200, r#"{"data":[{"id":"chat"}]}"#),
        Reply::bytes(200, "text/event-stream",
            b"data: {\"choices\":[{\"delta\":{\"content\":\"Local\"}}]}\n\ndata: [DONE]\n\n".to_vec()),
    ]);
    std::fs::write(&settings, json!({"assistant":"server","srv_url":server.base()}).to_string()).unwrap();
    let catalog = call("assistant_models", json!({})).await;
    let models = &catalog["result"]["structuredContent"];
    assert_eq!(models["assistant"], "server", "{catalog}");
    let local = json!({"assistant":"server","messages":messages,"model":models["models"][0]["id"],
        "server_id":models["server_id"]});
    let stale = call("assistant_chat", agent).await;
    assert_eq!(stale["result"]["isError"], true);
    assert!(stale["result"]["content"][0]["text"].as_str().unwrap().contains("assistant_changed"));
    assert_eq!(server.count(), 1);
    let chat = call("assistant_chat", local.clone()).await;
    let stream = &chat["result"]["structuredContent"];
    assert_eq!(stream["events"][0]["text"], "Local", "{chat}");
    assert_eq!(stream["events"][1], json!({"type":"done","cost":0.0}));
    let other = serve(vec![Reply::json(400, "{}")]);
    std::fs::write(&settings, json!({"assistant":"server","srv_url":other.base()}).to_string()).unwrap();
    let stale = call("assistant_chat", local).await;
    assert_eq!(stale["result"]["isError"], true);
    assert!(stale["result"]["content"][0]["text"].as_str().unwrap().contains("assistant_changed"));
    assert_eq!(server.count(), 2);
    assert_eq!(other.count(), 0);
}

#[tokio::test]
async fn transfer_job_uses_the_same_id_for_direct_status_and_batch_cancel() {
    use crate::jobs::{JobKind, JobMeta};

    if !crate::mcp::isolated_test("app::tools::tests::transfer_job_uses_the_same_id_for_direct_status_and_batch_cancel") {
        return;
    }
    let wait = tools().iter().find(|tool| tool.name == "studio_wait").unwrap();
    assert!((wait.schema)()["properties"]["until"]["enum"].as_array().unwrap().contains(&json!("voice_transfer")));
    let root = tempfile::tempdir().unwrap();
    let state = crate::AppState::new(root.path());
    let _api = crate::build_router(state.clone());
    let (release, blocked) = std::sync::mpsc::channel::<()>();
    let first = state.jobs.enqueue(JobMeta::new(JobKind::VoiceTransfer, None), Box::new(move |_| {
        blocked.recv_timeout(Duration::from_secs(10)).map_err(|error| error.to_string())?;
        Ok(json!({}))
    })).await.unwrap();
    let id = state.jobs.enqueue(JobMeta::new(JobKind::VoiceTransfer, Some("voice:transfer")),
        Box::new(|_| panic!("cancelled preview ran"))).await.unwrap();
    let args = json!({"job_id":id});
    let get_job = tools().iter().find(|tool| tool.name == "job_get").unwrap();
    let Answer::Json(job) = run_for_agent(get_job, &args).await.unwrap() else { panic!("expected job") };
    assert_eq!(job["kind"], "voice_transfer");
    assert_eq!(job["id"], id);
    assert_eq!(job["status"], "queued");
    let answer = chat_call("studio_batch", &json!({"calls":[
        {"name":"job_cancel","arguments":args},
        {"name":"studio_wait","arguments":args}
    ]})).await.unwrap();
    release.send(()).unwrap();
    assert_eq!(state.jobs.wait(&first, 5).await.unwrap()["status"], "done");
    let result: Value = serde_json::from_str(&answer.text).unwrap();
    let terminal = &result["calls"][1]["result"];
    assert_eq!(terminal["done"], true, "{result}");
    assert_eq!(terminal["state"]["id"], id);
    assert_eq!(terminal["state"]["status"], "cancelled");
    assert!(terminal["state"]["result"].is_null());
}

#[test]
fn say_reading_is_optional_and_pieces_are_verbatim() {
    let start = tools().iter().find(|tool| tool.name == "say_start").unwrap();
    let schema = (start.schema)();
    assert_eq!(schema["properties"]["reading"]["enum"], json!(["literal", "markdown"]));
    assert_eq!(schema["properties"]["reading"]["default"], "literal");
    assert!(!schema["required"].as_array().is_some_and(|keys| keys.contains(&json!("reading"))));
    for args in [json!({}), json!({"reading":"literal"}), json!({"reading":"markdown"})] {
        let call = (start.call)(&args).unwrap();
        assert_eq!(call.path, "/speech/say");
        let Payload::Json(body) = call.payload else { panic!("expected JSON") };
        assert_eq!(body, args);
    }
    let send = tools().iter().find(|tool| tool.name == "say_text").unwrap();
    let piece = "  [пример](https://example.invalid)  \n\n ";
    let call = (send.call)(&json!({"session":"sid","text":piece})).unwrap();
    let Payload::Json(body) = call.payload else { panic!("expected JSON") };
    assert_eq!(body["text"], piece);
}

#[tokio::test]
async fn say_start_returns_only_the_public_speech_id_after_redaction() {
    let tool = tools().iter().find(|tool| tool.name == "say_start").unwrap();
    let args = json!({});
    for id in ["ab19ce305d", "PRIVATE-session", "0123456789abcdef", "../invalid"] {
        let api = Router::new().route("/speech/say", axum::routing::post(move || async move {
            Json(json!({"session":id, "engine":"supertonic", "session_key":"PRIVATE-key",
                "other":{"session":"0123456789"}}))
        }));
        let answer = route_answer(api, (tool.call)(&args).unwrap(), tool.name, &args, |item| {
            assert!(item.unwrap().get("session").is_none());
        }).await;
        if id != "ab19ce305d" {
            assert!(answer.is_err());
            continue;
        }
        let Answer::Json(result) = answer.unwrap() else { panic!("expected JSON") };
        assert_eq!(result["session"], id);
        assert!(result["other"].get("session").is_none());
        assert!(!result.to_string().contains("PRIVATE"));
        assert!(redact(result).get("session").is_none());
    }
}

fn private_project() -> Value {
    let nested = json!({
        "wordNotes":"PRIVATE-words","IPA":"PRIVATE-ipa","ownRef":"PRIVATE-ref",
        "mannerNote":"PRIVATE-manner","working_plan":"PRIVATE-plan","ref_text":"PRIVATE-text",
        "referenceWords":"PRIVATE-timings","recording":"PRIVATE-clip","audio":"PRIVATE-audio",
        "path":"PRIVATE-path","grant":"PRIVATE-grant","nonce":"PRIVATE-nonce","sessionKey":"PRIVATE-session",
        "listen_proof":"PRIVATE-listen","applyRights":"PRIVATE-rights"
    });
    let legacy = json!({"id":"old","readingRevisions":{"x":"PRIVATE-old"},"nested":[nested]});
    let block = json!({
        "id":"b", "speaker":"performance", "text":"Grant, IPA, nonce: {\"performance\":\"prose\"}",
        "status":"ready", "active":2, "direction":"soft",
        "word_notes":[{"quote":"PRIVATE-quote","note":"PRIVATE-annotation"}], "note":"PRIVATE-note",
        "own_ref":{"text":"PRIVATE-reference","file":"PRIVATE-file","whole":true},
        "takes":[{"n":1,"key":"public-key","file":"normal.wav"},
                 {"n":2,"source":"own","file":"PRIVATE-take","text":"PRIVATE-spoken","qc":{"heard":"PRIVATE-heard"}}],
        "legacy_json":legacy.to_string()
    });
    json!({
        "kind":"speech", "name":"IPA", "key":"book-key",
        "cast":{"performance":"Grant","IPA":"Reader"}, "characters":{"nonce":{"age":"adult"}},
        "settings":{"proxy_url":"http://me:PRIVATE-proxy@example.invalid", "or_key":"PRIVATE-key"},
        "performance":{"future":{"opaque":"PRIVATE-performance"}},
        "reading_revisions":[{"body":"PRIVATE-revision"}], "_managed_takes":{"b":"PRIVATE-managed"},
        "chapters":[{"id":"c", "blocks":[block]}]
    })
}

#[tokio::test]
async fn tool_snapshot_projects_only_the_reply_and_keeps_the_saved_revision() {
    let original = private_project();
    let api = Router::new().route("/projects/book", axum::routing::get({
        let original = original.clone();
        move || async move { ([(REV_HEADER, "0")], Json(original)) }
    }).put(|uri: axum::http::Uri, Json(body): Json<Value>| async move {
        assert_eq!(uri.query(), Some("rev=0"));
        assert_eq!(body, private_project());
        ([(REV_HEADER, "1")], Json(body))
    }));
    for (name, rev) in [("project_get", 0), ("project_update", 1)] {
        let args = json!({"pid":"book","project":original,"base_rev":0,"response_format":"detailed","caller":"window"});
        let tool = tools().iter().find(|tool| tool.name == name).unwrap();
        let mut writes = 0;
        let result = route_answer(api.clone(), (tool.call)(&args).unwrap(), name, &args, |value| {
            writes += 1;
            assert_eq!(value.unwrap()["_studio_rev"], rev);
        }).await.unwrap();
        assert_eq!(writes, 1);
        let Answer::Json(copy) = result else { panic!("expected project snapshot") };
        assert!(!copy.to_string().contains("PRIVATE-"), "{copy}");
        assert_eq!(copy["_studio_rev"], rev);
        assert_eq!(copy["key"], "book-key");
        assert_eq!(copy["cast"], original["cast"]);
        assert_eq!(copy["characters"], original["characters"]);
        assert_eq!(copy["settings"], json!({"proxy_url":"http://me@example.invalid","or_key_set":true}));
        let block = &copy["chapters"][0]["blocks"][0];
        assert_eq!(block["text"], original["chapters"][0]["blocks"][0]["text"]);
        assert_eq!(block["speaker"], "performance");
        assert_eq!(block["status"], "ready");
        assert_eq!(block["takes"][0]["key"], "public-key");
        assert_eq!(block["takes"][1]["n"], 2);
        let legacy: Value = serde_json::from_str(block["legacy_json"].as_str().unwrap()).unwrap();
        assert_eq!(legacy["id"], "old");
        assert_eq!(redact(copy.clone()), copy);
        assert_eq!(args["project"], original);
        let local = api.clone().oneshot(Request::get("/projects/book").body(Body::empty()).unwrap()).await.unwrap();
        assert_eq!(serde_json::from_slice::<Value>(&reply_of(local).await.unwrap().bytes).unwrap(), original);
    }
}

#[tokio::test]
async fn public_dictionaries_keep_their_own_snapshot_and_literals() {
    for (name, header, rev) in [
        ("dictionary_get", crate::app::text_api::DICTIONARY_REV_HEADER, json!("ab".repeat(32))),
        ("project_dictionary_get", REV_HEADER, json!(0)),
    ] {
        let entries = json!([{"key":"nonce","note":"performance","find":"grant","say":"IPA","kind":"phonemes"}]);
        let page = json!({"entries":entries,"rev":rev,"total":1,"next":1,"more":false});
        let raw = page.clone();
        let token = rev.as_str().map(str::to_owned).unwrap_or_else(|| rev.to_string());
        let api = Router::new().fallback(move || async move { ([(header, token)], Json(raw)) });
        let args = json!({"pid":"book"});
        let tool = tools().iter().find(|tool| tool.name == name).unwrap();
        let answer = route_answer(api, (tool.call)(&args).unwrap(), name, &args, |_| {}).await.unwrap();
        let Answer::Json(value) = answer else { panic!("expected a dictionary page") };
        assert_eq!(value, page);
    }
}

#[tokio::test]
async fn composites_atomic_and_nested_failures_share_the_agent_projection() {
    if !crate::mcp::isolated_test("app::tools::tests::composites_atomic_and_nested_failures_share_the_agent_projection") {
        return;
    }
    let job = || async {
        Json(json!({"id":"j","kind":"export","status":"done","extra":"detail",
            "result":{"project":private_project(),"path":"exports/public.wav","key":"result-key"},
            "error":{"detail":json!({"grant":"PRIVATE-error","code":"kept"}).to_string()}}))
    };
    let api = Router::new()
        .route("/jobs/j", axum::routing::get(job))
        .route("/jobs", axum::routing::get(move || async move { Json(json!({"jobs":[job().await.0]})) }))
        .route("/setup/status", axum::routing::get(|| async { Json(json!({"ready":true})) }))
        .route("/url/fetches", axum::routing::get(|| async { Json(json!({"fetches":[]})) }))
        .route("/projects/stale", axum::routing::get(|| async {
            (StatusCode::CONFLICT, Json(json!({"error":"project_changed","detail":{"project":private_project()}})))
        }))
        .route("/separate", axum::routing::post(|| async { Json(json!({"job_id":"j"})) }))
        .route("/jobs/bad", axum::routing::get(|| async { r#"failure: {"session_key":"PRIVATE-incomplete""# }));
    install(api);
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("sample.wav");
    std::fs::write(&file, b"test").unwrap();
    let atomic = json!({"path":file});
    let full = one_call("separate_file", &atomic, std::time::Instant::now() + Duration::from_secs(1)).await.unwrap();
    assert_eq!(full["project"], private_project());
    for (name, args, path) in [
        ("studio_status", json!({}), "/finished_jobs/0/result"),
        ("studio_wait", json!({"job_id":"j"}), "/state/result"),
        ("jobs_list", json!({}), "/jobs/0/result"),
        ("job_get", json!({"job_id":"j"}), "/result"),
        ("job_get", json!({"job_id":"j","response_format":"detailed"}), "/result"),
        ("separate_file", atomic, ""),
    ] {
        let tool = tools().iter().find(|tool| tool.name == name).unwrap();
        let Answer::Json(value) = run_for_agent(tool, &args).await.unwrap() else { panic!("{name}") };
        assert!(!value.to_string().contains("PRIVATE-"), "{name}: {value}");
        assert_eq!(value.pointer(path).unwrap()["path"], "exports/public.wav");
        assert_eq!(value.pointer(path).unwrap()["key"], "result-key");
        if name == "job_get" {
            assert_eq!(value.get("extra").is_some(), args.get("response_format").is_some());
        }
    }
    let tool = tools().iter().find(|tool| tool.name == "job_get").unwrap();
    let Answer::Text(text) = run_for_agent(tool, &json!({"job_id":"bad"})).await.unwrap() else { panic!("expected text") };
    assert!(text.contains("failure") && !text.contains("PRIVATE-"));
    for keep_going in [false, true] {
        let args = json!({"keep_going":keep_going,"calls":[
            {"name":"job_get","arguments":{"job_id":"j"}},
            {"name":"project_get","arguments":{"pid":"stale"}},
            {"name":"studio_wait","arguments":{"job_id":"j"}}
        ]});
        let text = chat_call("studio_batch", &args).await.unwrap().text;
        assert!(!text.contains("PRIVATE-"), "{text}");
        let value: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(value["calls"].as_array().unwrap().len(), if keep_going { 3 } else { 2 });
        assert_eq!(value["calls"][0]["result"]["result"]["path"], "exports/public.wav");
        assert!(value["calls"][1]["error"].as_str().unwrap().contains("project_changed"));
    }
}

#[test]
fn only_a_known_guide_topic_is_visible_in_tool_steps() {
    let marker = "copperOrchard";
    let secret = marker.repeat(100);
    let url = format!("host:8080:user:{secret}");
    for (name, args) in [
        ("google_set_key", json!({"key":secret})),
        ("openrouter_set_key", json!({"key":secret})),
        ("openrouter_verify", json!({"key":secret})),
        ("cloud_set_key", json!({"provider":"test","api_key":secret})),
        ("local_server_key_set", json!({"api_key":secret})),
        ("proxy_test", json!({"url":url,"password":secret})),
        ("proxy_settings_set", json!({"url":url,"password":secret})),
        ("ui_type", json!({"value":secret})),
        ("settings_set", json!({"settings":{"custom":secret}})),
        ("url_probe_cookies_text", json!({"cookies_text":secret})),
        ("url_probe", json!({"cookies":secret,"url":format!("https://example.invalid/{secret}")})),
        ("project_create_from_url", json!({"cookies":secret,"url":format!("https://example.invalid/{secret}")})),
        ("unrecognised_tool", json!({"topic":"tags","other":secret})),
        ("studio_guide", json!({"topic":secret})),
        ("studio_guide", json!({"topic":["tags",secret]})),
        ("studio_batch", json!({"calls":[
            {"name":"studio_guide","arguments":{"topic":"tags"}},
            {"name":"google_set_key","arguments":{"key":secret}}
        ]})),
    ] {
        let event = tool_step("one", name, &args);
        assert!(!event.to_string().contains(marker), "{name}");
        assert_eq!(event, json!({"type":"tool","id":"one","name":name,"args":null}));
    }
    for (topic, _) in guides::TOPICS {
        let event = tool_step("guide", "studio_guide", &json!({"topic":topic,"extra":secret}));
        assert_eq!(event["args"], json!({"topic":topic}));
    }
}

#[test]
fn one_time_key_is_not_part_of_either_completion_event() {
    let marker = "blueHarbour";
    let value = json!({"key":marker.repeat(100),"state":{"configured":true}});
    let agent = Ok(Answer::Json(value.clone()));
    let chat = Ok(ChatAnswer { text: value.to_string(), image: None });
    let start = tool_step("create", "openai_api_key_create", &json!({}));
    assert_eq!(start["args"], Value::Null);
    for end in [tool_done("create", &agent), tool_done("create", &chat)] {
        assert!(!end.to_string().contains(marker));
        assert_eq!(end, json!({"type":"tool_done","id":"create","ok":true,"summary":""}));
    }
}

#[tokio::test]
async fn agent_steps_hide_results_and_errors_without_changing_the_direct_answer() {
    static PROBE: Tool = Tool {
        name: "test_agent_step_probe",
        description: "",
        schema: || json!({}),
        call: |args| match args.get("fail").and_then(Value::as_str) {
            Some(problem) => Err(problem.to_string()),
            None => composite("batch"),
        },
    };
    let marker = "amberValley";
    let secret = marker.repeat(100);
    let (sender, mut received) = tokio::sync::mpsc::channel(256);
    let following = follow_agent_steps(sender);
    let args = json!({"keep_going":true,"calls":[
        {"name":"studio_guide","arguments":{"topic":secret}},
        {"name":"studio_guide","arguments":{"topic":"tags"}}
    ]});
    let Ok(Answer::Json(result)) = run_for_agent(&PROBE, &args).await else {
        panic!("expected the batch result");
    };
    assert!(result["calls"][0]["error"].as_str().unwrap().contains(&secret));
    assert!(result["calls"][1]["result"].as_str().unwrap().contains("Expression tags"));
    let Err(problem) = run_for_agent(&PROBE, &json!({"fail":marker})).await else {
        panic!("expected a tool error");
    };
    assert_eq!(problem, marker);
    drop(following);

    // Other tests can publish unrelated calls to the same observer.
    let mut events = std::iter::from_fn(|| received.try_recv().ok());
    for ok in [true, false] {
        let start = events.find(|event| event["name"] == PROBE.name).unwrap();
        let id = start["id"].as_str().unwrap();
        let end = events.find(|event| event["id"] == id).unwrap();
        assert!(!start.to_string().contains(marker));
        assert!(!end.to_string().contains(marker));
        assert_eq!(start, json!({"type":"tool","id":id,"name":PROBE.name,"args":null}));
        assert_eq!(end, json!({"type":"tool_done","id":id,"ok":ok,"summary":""}));
    }
}

#[tokio::test]
async fn chat_batches_keep_the_same_tool_restrictions_and_stop_policy() {
    for keep_going in [false, true] {
        let answer = chat_call(
            "studio_batch",
            &json!({"keep_going":keep_going,"calls":[
                {"name":"assistant_request_answer","arguments":{"request_id":"absent","answer":"x"}},
                {"name":"studio_guide","arguments":{"topic":"tags"}}
            ]}),
        )
        .await
        .unwrap();
        let result: Value = serde_json::from_str(&answer.text).unwrap();
        assert_eq!(result["calls"][0]["error"], "Unknown tool: assistant_request_answer");
        assert_eq!(result["calls"].as_array().unwrap().len(), if keep_going { 2 } else { 1 });
        if keep_going {
            assert!(result["calls"][1]["result"].as_str().unwrap().contains("Expression tags"));
        }
    }
}

#[test]
fn chat_omits_key_creation_assistant_and_client_bound_requests() {
    let mut expected = Vec::new();
    assert!(tools().iter().any(|tool| tool.name == "openai_api_key_create"));
    for tool in tools() {
        assert!(Caller::Agent.allows(tool.name), "{}", tool.name);
        let allowed = !tool.name.starts_with("assistant_") && tool.name != "openai_api_key_create"
            && !pronunciation::known(tool.name);
        assert_eq!(Caller::Chat.allows(tool.name), allowed, "{}", tool.name);
        if allowed {
            expected.push(tool.name);
        }
    }
    let catalog = chat_tools();
    let offered: Vec<_> = catalog.iter().map(|tool| tool["function"]["name"].as_str().unwrap()).collect();
    assert_eq!(offered, expected);
}

#[tokio::test]
async fn chat_rejects_key_creation_before_preparing_the_call_but_agents_can_run_it() {
    static PREPARED: AtomicU64 = AtomicU64::new(0);
    static PROBE: Tool = Tool {
        name: "openai_api_key_create",
        description: "",
        schema: || json!({}),
        call: |_| {
            PREPARED.fetch_add(1, Ordering::Relaxed);
            Err("synthetic preparation error".into())
        },
    };
    let args = json!({"extra":"private argument"});
    let denied = run_tool(&PROBE, &args, Caller::Chat).await;
    assert_eq!(PREPARED.load(Ordering::Relaxed), 0);
    assert_eq!(denied.err().unwrap(), "Create the API key in Speech Studio under Settings > API.");
    let agent = run_for_agent(&PROBE, &args).await;
    assert_eq!(agent.err().unwrap(), "synthetic preparation error");
    assert_eq!(PREPARED.load(Ordering::Relaxed), 1);
}

#[tokio::test]
async fn chat_rejects_key_creation_directly_and_in_mixed_batches() {
    TEST_KEY_CREATOR
        .scope(|_| panic!("chat reached the key creator"), async {
            let name = "openai_api_key_create";
            let args = json!({"extra":"private argument"});
            let refusal = "Create the API key in Speech Studio under Settings > API.";
            assert_eq!(chat_call(name, &args).await.err().unwrap(), refusal);
            for keep_going in [false, true] {
                let batch = json!({"keep_going":keep_going,"calls":[
                    {"name":"studio_guide","arguments":{"topic":"tags"}},
                    {"name":name,"arguments":args},
                    {"name":"studio_guide","arguments":{"topic":"podcast"}}
                ]});
                let answer = chat_call("studio_batch", &batch).await.unwrap();
                let result: Value = serde_json::from_str(&answer.text).unwrap();
                let calls = result["calls"].as_array().unwrap();
                assert_eq!(calls.len(), if keep_going { 3 } else { 2 });
                assert!(calls[0]["result"].as_str().unwrap().contains("Expression tags"));
                assert_eq!(calls[1], json!({"name":name,"error":refusal}));
                if keep_going {
                    assert!(calls[2]["result"].as_str().unwrap().contains("podcast scriptwriter"));
                }
            }
        })
        .await;
}

// ---------------------------------------------------------------- every route is a tool (as in Dub Studio)

/// The routes of build_router: (METHOD, path pattern).
fn router_routes() -> Vec<(String, String)> {
    let source = include_str!("../router.rs").replace("\r\n", "\n");
    let body = source
        .split("pub fn build_router(")
        .nth(1)
        .expect("build_router")
        .split("\n}\n")
        .next()
        .unwrap();
    let text_source = include_str!("../text_api.rs").replace("\r\n", "\n");
    let text_routes = text_source
        .split("pub(crate) fn router(")
        .nth(1)
        .expect("text router")
        .split("\n}\n")
        .next()
        .unwrap();
    let body = body.replace(".merge(dict_api::router())", text_routes);
    let code: String = body
        .lines()
        .map(|line| line.split("//").next().unwrap_or_default())
        .collect::<Vec<_>>()
        .join("\n");
    let mut routes = Vec::new();
    for chunk in code.split(".route(").skip(1) {
        let path = chunk
            .trim_start()
            .strip_prefix('"')
            .and_then(|rest| rest.split('"').next())
            .expect("a route's path")
            .to_string();
        let handlers = chunk
            .split(".fallback(")
            .next()
            .unwrap()
            .split(".layer(")
            .next()
            .unwrap()
            .split(".with_state(")
            .next()
            .unwrap();
        for method in ["get", "post", "patch", "put", "delete"] {
            let call = format!("{method}(");
            let called = handlers
                .match_indices(&call)
                .any(|(at, _)| !handlers[..at].chars().last().is_some_and(|c| c.is_alphanumeric() || c == '_'));
            if called {
                routes.push((method.to_uppercase(), path.clone()));
            }
        }
    }
    routes
}

fn route_of(pattern: &str, path: &str) -> bool {
    let path = path.split('?').next().unwrap_or_default();
    let (wanted, given): (Vec<&str>, Vec<&str>) = (pattern.split('/').collect(), path.split('/').collect());
    wanted.len() == given.len()
        && wanted
            .iter()
            .zip(&given)
            .all(|(part, value)| part.starts_with('{') && !value.is_empty() || part == value)
}

/// Routes an agent is not given, and why.
const NOT_TOOLS: &[(&str, &str, &str)] = &[
    ("GET", "/engine/huggingface/settings", "private download credentials and third-party sharing status"),
    ("PUT", "/engine/huggingface/settings", "only the user may store a token or consent to sharing with a mirror"),
    ("DELETE", "/engine/huggingface/settings", "only the user may revoke local download credentials"),
    ("POST", "/projects/{pid}/blocks/{bid}/pronunciation-requests/pending", "only the leased editor may inspect pending intents"),
    ("POST", "/projects/{pid}/blocks/{bid}/pronunciation-requests/allow", "only the author can approve the exact occurrence"),
    ("POST", "/projects/{pid}/blocks/{bid}/pronunciation-requests/reject", "declining a proposal is a private author decision"),
    ("POST", "/projects/{pid}/blocks/{bid}/pronunciation-requests/revoke", "only the approving editor can withdraw its grant"),
    ("POST", "/projects/{pid}/blocks/{bid}/pronunciation-requests/owner-status", "owner progress is scoped to the original editor lease"),
    ("POST", "/projects/{pid}/blocks/{bid}/stress-audition/words", "only the native author may inspect occurrences of a private take"),
    ("POST", "/projects/{pid}/blocks/{bid}/stress-audition/preview", "the audition token belongs exclusively to the issuing author window"),
    ("POST", "/projects/{pid}/blocks/{bid}/stress-audition/render", "only the author can spend a pronunciation preview"),
    ("POST", "/projects/{pid}/blocks/{bid}/stress-audition/status", "private attempt progress belongs to its issuing window"),
    ("POST", "/projects/{pid}/blocks/{bid}/stress-audition/audio", "unselected audition audio is private to the author"),
    ("POST", "/projects/{pid}/blocks/{bid}/stress-audition/cancel", "only the owner can revoke its pronunciation attempt"),
    ("POST", "/projects/{pid}/blocks/{bid}/stress-audition/adopt", "selecting a pronunciation take requires an explicit author decision"),
    ("POST", "/projects/{pid}/blocks/{bid}/stress-audition/pinyin-receipt", "only the author can reopen a private Mandarin listening receipt"),
    ("POST", "/projects/{pid}/blocks/{bid}/stress-audition/pinyin-assess", "only the listener may record or clear a personal observation"),
    ("POST", "/text/drama-ipa/preview", "Only the native author can inspect a saved Drama fixture at its exact revision."),
    ("POST", "/setup/ipa-dictionaries/confirm", "Only the native author can accept a specific IPA dictionary licence and pin."),
    ("POST", "/projects/{pid}/blocks/{bid}/ipa-annotations/suggestions", "only the native author may inspect private drafts for a saved occurrence"),
    ("POST", "/projects/{pid}/duplicate-blocks", "only the native author window may copy private IPA bindings"),
    ("GET", "/projects/{pid}/blocks/{bid}/ipa-annotations", "private pronunciation notes belong to the native author window"),
    ("POST", "/projects/{pid}/blocks/{bid}/ipa-annotations", "only the author may preview or confirm an exact IPA binding"),
    ("POST", "/projects/{pid}/performance/capture/start", "only the owning author may start a private recording"),
    ("POST", "/projects/{pid}/performance/capture/stop", "only the owning author may stop a private recording"),
    ("POST", "/projects/{pid}/performance/capture/cancel", "only the owning author may cancel a private recording"),
    ("POST", "/projects/{pid}/performance/capture/confirm", "only the owning author may confirm a private recording"),
    ("DELETE", "/projects/{pid}/performance/capture/{sample_id}", "only the owning author may delete a private recording"),
    ("POST", "/projects/{pid}/blocks/{bid}/performance/line/analyze", "only the owning author window may recognize a private line recording"),
    ("POST", "/projects/{pid}/blocks/{bid}/performance/line/listen", "only the owning author window may hear the verified line interval"),
    ("POST", "/projects/{pid}/blocks/{bid}/performance/line/recheck", "only the owning author window may replace private transcript evidence"),
    ("POST", "/projects/{pid}/blocks/{bid}/performance/line/rhythm", "only the owning author window may transfer a reviewed pause or render a confirmed line boundary"),
    ("POST", "/projects/{pid}/blocks/{bid}/performance/line/preview", "only the owning author window may confirm the reading for a temporary line plan"),
    ("POST", "/projects/{pid}/blocks/{bid}/performance/line/retain", "only the owning author window may explicitly keep the admissible line source after a closed rehearsal"),
    ("POST", "/projects/{pid}/blocks/{bid}/performance/line/reopen", "only the owning author window may explicitly reopen a retained line source for another audition"),
    ("POST", "/projects/{pid}/blocks/{bid}/performance/line/audition/plan", "only the owning author window may authorize a reviewed session line"),
    ("POST", "/projects/{pid}/blocks/{bid}/performance/line/audition/start", "only the owning author window may spend a private session line plan"),
    ("POST", "/projects/{pid}/blocks/{bid}/performance/line/audition/listen", "only the owning author window may consume the session audition audio"),
    ("POST", "/projects/{pid}/blocks/{bid}/performance/style", "only the owning author may measure a private performance"),
    ("POST", "/projects/{pid}/performance/batch/preview", "only the leased author window may review chapter losses"),
    ("POST", "/projects/{pid}/performance/batch/start", "only the leased author window may approve selected chapter candidates"),
    ("POST", "/projects/{pid}/performance/batch/status", "only the leased author window may inspect its batch publications"),
    ("POST", "/projects/{pid}/performance/batch/cancel", "only the leased author window may stop its own chapter batch"),
    ("POST", "/projects/{pid}/performance/audition/plan", "only the leased author window may review the exact candidate recipe and losses"),
    ("POST", "/projects/{pid}/performance/audition/request", "only the leased author window may spend its one-shot performance ticket"),
    ("POST", "/projects/{pid}/performance/audition/status", "only the leased author window may inspect its private audition progress"),
    ("POST", "/projects/{pid}/performance/audition/cancel", "only the leased author window may withdraw its own pending audition"),
    ("POST", "/projects/{pid}/performance/audition/audio", "only the leased author window may listen to the private candidate slice"),
    ("POST", "/projects/{pid}/performance/audition/recheck", "only the leased author window may obtain fresh evidence for its candidate"),
    ("POST", "/projects/{pid}/performance/audition/accept", "only the leased author window may activate a verified performance take"),
    ("POST", "/projects/{pid}/performance/style-plan", "only the owning author may change private style bindings"),
    ("POST", "/projects/{pid}/performance/reference-review", "only the owning author window may hear and authorize the complete Qwen voice reference"),
    ("POST", "/projects/{pid}/blocks/{bid}/performance/prosody", "only the leased author window may audition, reveal or discard its blind pause pair"),
    ("POST", "/projects/{pid}/blocks/{bid}/performance/reading/preview", "only the owning author may inspect a private reading"),
    ("POST", "/projects/{pid}/blocks/{bid}/performance/reading", "only the owning author may confirm or undo a reading"),
    ("POST", "/projects/{pid}/blocks/{bid}/performance/unlink", "only the author may detach an accepted performance"),
    ("GET", "/projects/{pid}/performance", "only the native author window may obtain an editor lease and private block and role access"),
    ("DELETE", "/projects/{pid}/performance", "only the owning editor may revoke its lease and cancel its pending work"),
    ("GET", "/voices/transfer/reference", "only the selecting window can listen to the temporary reference"),
    ("POST", "/voices/transfer/reveal", "only the window that listened to both trials may reveal the blind comparison"),
    ("POST", "/voices/transfer/review", "native author only: review the private cut, recipient and save decision"),
    ("GET", "/voices/voxcpm/status", "the local author reviews private corpus inventory and device availability"),
    ("POST", "/voices/voxcpm/datasets", "the author supplies recordings, transcripts and explicit training consent"),
    ("GET", "/voices/voxcpm/datasets/{id}", "only the window may inspect private transcripts and consent history"),
    ("POST", "/voices/voxcpm/datasets/{id}", "the author corrects transcripts, chooses splits and controls consent"),
    ("GET", "/voices/voxcpm/datasets/{id}/clips/{clip_id}", "only the author window may audition private training recordings"),
    ("GET", "/voices/voxcpm/runs", "private training history links datasets to voice versions"),
    ("POST", "/voices/voxcpm/runs", "the author explicitly approves local training on a particular recording revision"),
    ("GET", "/voices/voxcpm/runs/{id}", "only the window reviews the training recipe and resulting voice identities"),
    ("POST", "/voices/voxcpm/runs/{id}/cancel", "the author chooses the specific training attempt to interrupt"),
    ("GET", "/voices/voxcpm/adapters", "the author privately reviews removable voice versions for reuse"),
    ("POST", "/voices/voxcpm/comparisons", "the author explicitly starts or repeats a private voice audition"),
    ("GET", "/voices/voxcpm/comparisons", "private audition history belongs to the author window"),
    ("GET", "/voices/voxcpm/comparisons/{id}", "only the author reviews this voice comparison"),
    ("GET", "/voices/voxcpm/comparisons/{id}/audio/{side}", "only the author may play a private audition take"),
    ("GET", "/speech/live/archive/policy", "only the person in the window chooses how long new Live sessions are kept; retention is not an agent setting"),
    ("PUT", "/speech/live/archive/policy", "only the person in the window chooses how long new Live sessions are kept; retention is not an agent setting"),
    ("POST", "/speech/live/archive/{pid}/promote", "only the person in the window promotes a Live session into the ordinary library; an agent must not pin or convert it"),
    ("POST", "/speech/live/archive/{pid}/lease", "Live archive leases belong to the real UI consumer that is reading or playing the session, not to an agent"),
    ("GET", "/settings/acting", "only the trusted local author window may inspect acting preferences, never an agent"),
    ("PUT", "/settings/acting", "only the trusted local author window may change acting preferences, never an agent"),
    ("POST", "/cloud/keys/{provider}/check", "only the user in Settings may send a locally stored API key to the external provider for verification"),
    ("POST", "/books/imports/{id}/cancel", "private cancellation of an upload or import by its own window, not an agent action"),
    ("POST", "/audio-tools/fish/batch", "interactive indexed WAV preview/download cancelled on window close, not a persistent job or MCP file"),
    (
        "GET",
        "/mcp/profiles",
        "only the window may read the editor snapshot; an agent cannot expand its context with other profiles' instructions",
    ),
    (
        "PUT",
        "/mcp/profiles",
        "only the person may change profiles and the default; an agent must not expand its own tool context",
    ),
    (
        "GET",
        "/setup/catalogue",
        "the component catalogue is maintained by the studio's signed update channel, not chosen by an agent",
    ),
    (
        "POST",
        "/setup/catalogue/check",
        "checking the signed component channel for a candidate is initiated by the person in the window",
    ),
    (
        "POST",
        "/setup/catalogue/accept",
        "only the person in the window may confirm the exact catalogue revision and digest they reviewed",
    ),
    (
        "POST",
        "/setup/catalogue/refresh",
        "refreshing the signed component catalogue changes the studio's pinned engine and model downloads, so it is not an agent action",
    ),
    (
        "POST",
        "/setup/catalogue/rollback",
        "rolling back the signed component catalogue changes the studio's pinned engine and model downloads, so it is not an agent action",
    ),
    (
        "PUT",
        "/settings/hf-mirror",
        "choosing the Hugging Face download mirror is a network setting changed by the user in Settings",
    ),
    (
        "GET",
        "/setup/storage",
        "inspecting the models folder relocation state is a Settings -> Storage UI view",
    ),
    (
        "POST",
        "/setup/storage/move",
        "moving the models folder across disks changes local storage layout and is only started by the user in Settings",
    ),
    ("POST", "/record/dictation", "private microphone and human input only, like /record/start"),
    (
        "POST",
        "/record/start",
        "the microphone is turned on only by the person, with their button in the window",
    ),
    (
        "POST",
        "/record/test",
        "the microphone is turned on only by the person, with their button in the window",
    ),
    (
        "POST",
        "/listen/record/start",
        "the microphone is turned on only by the person, with their button in the window",
    ),
];

/// Arguments for every property of a tool, and one set more for each other choice of an enum.
fn samples(tool: &Tool, file: &std::path::Path) -> Vec<Value> {
    let key = "d20b0e4a-23f8-4672-93f1-f559d890d4f1";
    let follow = |action: &str| json!({"action":action,"request_id":"cd36fde5-278f-41e4-8659-560af5e38abb","preview_key":key});
    match tool.name {
        "dictionary_set" => return vec![json!({"entries":[],"rev":"a".repeat(64)})],
        "project_dictionary_set" => return vec![json!({"pid":"book","entries":[],"rev":1})],
        "voice_listen_playback" => return vec![json!({
            "session_id":"session1","epoch":7,"reply_id":"reply1","played_frames":480
        })],
        "voice_transfer_reference" => return vec![
            json!({"action":"prepare","request_author":true,"name":"A","source":"current",
                "span":{"start":0,"end":16000},"lang":"en","draft":"Sample"}),
            follow("status"), follow("cancel"),
        ],
        "voice_transfer_suggest" => return vec![
            json!({"action":"prepare","request_author":true,"input":{"provider":"local","text":"Sample","operation":"punctuate"}}),
            json!({"action":"prepare","request_author":true,"input":{"provider":"server","text":"Sample",
                "operation":{"translate":{"lang":"ru","duration_s":1.5}}}}),
            follow("status"), follow("cancel"),
        ],
        "voice_transfer_sample" => return vec![json!({"id":"trial","preview_key":key})],
        "voice_transfer_keep" => return vec![
            json!({"id":"trial","preview_key":key,"name":"Copy"}),
            json!({"action":"prepare","request_author":true,"id":"trial","preview_key":key,"name":"Copy",
                "reference_id":"ref","generation":"g1"}),
            follow("status"), follow("cancel"),
        ],
        "voice_transfer" => return vec![
            json!({"source":"A","lang":"en","text":"Sample"}),
            json!({"mode":"timbre","source":"A","lang":"en","text":"Sample","reference_id":"ref",
                "generation":"g1","engine":"qwen3-tts","preview_key":key}),
            json!({"mode":"ref_text","source":"A","lang":"en","text":"Sample","reference_id":"ref",
                "generation":"g1","engine":"qwen3-tts","preview_key":key,"seed":3,"automatic_stress":true}),
            json!({"mode":"conversion","source":"A","source_revision":"a","target":"B",
                "target_revision":"b","method":format!("r1-{}", "a".repeat(64)),"generation":"g1"}),
        ],
        "listen_transcribe" => return vec![
            json!({"pid":"recording1"}),
            json!({"pid":"recording1","operation":"vad_preview","route_id":"test-vad","rev":1,"recognition_generation":0}),
            json!({"pid":"recording1","operation":"transcribe_ranges","route_id":"test-vad","rev":1,"recognition_generation":0,
                "source_version":"preview-version","rate":16000,"frames":32000,"segments":[{"start_sample":8000,"end_sample":24000}]}),
        ],
        "listen_speakers_match" => return vec![
            json!({"pid":"recording1"}),
            json!({"pid":"recording1","speaker":"0","reference_voice":"Lee","route_id":"test-paired","rev":1,"recognition_generation":0}),
        ],
        "models_select" => return vec![
            json!({"id":"higgs"}),
            json!({"route_id":"r1-test","release_id":"one"}),
            json!({"route_id":"r1-test","release_id":"one","targetId":"t1-test","revision":"rev",
                "planId":"05bb043a-3a42-4fdf-a437-81c7817fef0b"}),
        ],
        "models_download" => return vec![
            json!({"ids":["qwen"]}), json!({"requirement":"qwen-base:Q4_K_M"}),
            json!({"id":"B","attempt":1,"action":"resume"}),
            json!({"id":"B","attempt":2,"action":"retry"}),
        ],
        "models_cancel_download" => return vec![
            json!({}), json!({"id":"B","attempt":1,"action":"pause"}),
            json!({"id":"B","attempt":2,"action":"cancel"}),
        ],
        "studio_wait" => return vec![
            json!({}), json!({"job_id":"j"}), json!({"job_id":"url123"}),
            json!({"until":"download"}), json!({"until":"idle"}),
            json!({"download_id":"B"}), json!({"download_id":"B","attempt":2}),
        ],
        "listen_process" => return vec![json!({
            "pid":"recording1","operation":"isolate_speech","model":"roformer","rev":0,"start":0.0,"end":1.5
        })],
        "listen_process_copy" => return vec![json!({
            "pid":"recording1","preview_id":"1e897d021304455bbf88d469da903fd7","rev":1
        })],
        "listen_process_audio" => return vec![json!({
            "pid":"recording1","preview_id":"1e897d021304455bbf88d469da903fd7","index":0
        })],
        _ => {}
    }
    let schema = (tool.schema)();
    let properties = schema["properties"].as_object().cloned().unwrap_or_default();
    let sample = |name: &str, property: &Value| -> Value {
        if let Some(first) = property["enum"].as_array().and_then(|choices| choices.first()) {
            return first.clone();
        }
        let kind = match &property["type"] {
            Value::Array(kinds) => kinds[0].as_str().unwrap_or("string").to_string(),
            other => other.as_str().unwrap_or("string").to_string(),
        };
        match (kind.as_str(), name) {
            ("string", "preview_key") => json!(uuid::Uuid::new_v4().to_string()),
            ("integer", "from") if tool.name == "project_block_fragment" => json!(0),
            ("integer", _) => json!(1),
            ("number", _) => json!(1.5),
            ("boolean", _) => json!(true),
            ("array", _) if property["items"]["type"] == "integer" => json!([1]),
            ("array", n) if n.ends_with("paths") => json!([file.to_string_lossy()]),
            ("array", "messages") if tool.name == "assistant_chat" => json!([{"role":"user", "content":"Hi"}]),
            ("array", _) => json!(["x1"]),
            ("object", _) => json!({}),
            (_, n) if n.ends_with("path") || n == "file" => json!(file.to_string_lossy()),
            _ => json!("x1"),
        }
    };
    let base: serde_json::Map<String, Value> = properties
        .iter()
        .map(|(name, property)| (name.clone(), sample(name, property)))
        .collect();
    let mut all = vec![Value::Object(base.clone())];
    for (name, property) in &properties {
        for choice in property["enum"].as_array().into_iter().flatten().skip(1) {
            let mut other = base.clone();
            other.insert(name.clone(), choice.clone());
            all.push(Value::Object(other));
        }
    }
    director::extend_samples(tool, &mut all);
    if tool.name == "voice_listen_start" {
        for args in &mut all {
            args.as_object_mut().unwrap().remove("profile");
        }
        all.push(json!({"engine":"parakeet"}));
        all.push(json!({"profile":"haru_4b_q8_0"}));
    }
    all
}

impl Tool {
    pub(crate) fn playback_body(args: &Value) -> Value {
        let tool = tools().iter().find(|tool| tool.name == "voice_listen_playback").unwrap();
        let call = (tool.call)(args).unwrap();
        assert_eq!(call.method, Method::POST);
        assert_eq!(call.path, "/speech/listen/playback");
        let Payload::Json(body) = call.payload else { panic!("expected JSON") };
        assert_eq!(&body, args);
        body
    }
}

#[test]
fn native_live_tool_payloads() {
    let tool = tools().iter().find(|tool| tool.name == "voice_listen_playback").unwrap();
    let file = std::path::Path::new("unused");
    assert_eq!(reached_by(tool, file), vec![("POST".to_string(), "/speech/listen/playback".to_string())]);
    Tool::playback_body(&samples(tool, file)[0]);
    let start = tools().iter().find(|tool| tool.name == "voice_listen_start").unwrap();
    for args in [json!({"engine":"parakeet"}), json!({"profile":"haru_4b_q8_0"})] {
        let call = (start.call)(&args).unwrap();
        assert!(matches!(call.payload, Payload::Json(body) if body == args));
    }
    assert!((start.call)(&json!({"engine":"parakeet","profile":"haru_4b_q8_0"})).is_err());
}

fn inspect_call(tool: &Tool, args: &Value) -> Result<Call, String> {
    match tool.name {
        "models_download" => model_request(args, false),
        "models_cancel_download" => model_request(args, true),
        _ => (tool.call)(args),
    }
}

#[test]
fn model_queue_calls_preserve_selectors_and_reject_mixtures_across_router_install() {
    let name = "app::tools::tests::model_queue_calls_preserve_selectors_and_reject_mixtures_across_router_install";
    if !crate::mcp::isolated_test(name) {
        return;
    }
    assert!(API.get().is_none());
    check_model_selectors(inspect_call);
    install(Router::new()
        .route("/setup/status", axum::routing::get(|| async {
            Json(json!({"queue":{"revision":1,"items":[{"id":"B","attempt":2,"status":"queued","position":1}]}}))
        }))
        .route("/setup/cancel", axum::routing::post(|Json(body): Json<Value>| async move {
            assert_eq!(body, json!({"id":"B","attempt":2,"action":"cancel"}));
            Json(json!({"paused":false,"download":{"id":"B","attempt":2,"status":"cancelled"}}))
        })));
    check_model_selectors(inspect_call);
    tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap().block_on(async {
        tokio::task::spawn_blocking(|| check_model_selectors(|tool, args| (tool.call)(args))).await.unwrap();
        let cancel = tools().iter().find(|tool| tool.name == "models_cancel_download").unwrap();
        let args = json!({"id":"B","attempt":2,"action":"cancel"});
        let Answer::Json(value) = run_tool(cancel, &args, Caller::Agent).await.unwrap() else { panic!("expected JSON") };
        assert_eq!(value["paused"], false);
        assert_eq!(value["download"]["id"], args["id"]);
        assert_eq!(value["download"]["attempt"], args["attempt"]);
        assert_eq!(value["download"]["status"], "cancelled");
    });
}

#[test]
fn model_queue_calls_preserve_selectors_and_reject_mixtures() {
    check_model_selectors(inspect_call);
}

fn check_model_selectors(prepare: fn(&Tool, &Value) -> Result<Call, String>) {
    let tool = |name: &str| tools().iter().find(|tool| tool.name == name).unwrap();
    for (name, path) in [
        ("models_download", "/setup/download"), ("models_cancel_download", "/setup/cancel"),
        ("studio_wait", "composite:wait"), ("models_status", "/setup/status"),
    ] {
        let tool = tool(name);
        let schema = (tool.schema)();
        if name != "models_status" {
            assert_eq!(schema["properties"]["attempt"]["minimum"], 1);
            assert!(schema["oneOf"].is_array());
        }
        for args in samples(tool, Path::new(".")) {
            let call = prepare(tool, &args).unwrap();
            assert_eq!(call.path, path);
            if name.starts_with("models_") && name != "models_status" {
                assert_eq!(call.method, Method::POST);
                let Payload::Json(body) = call.payload else { panic!("expected JSON") };
                assert_eq!(body, args);
            }
        }
    }
    for args in [
        json!({"ids":["x"],"requirement":"supertonic"}),
        json!({"ids":["x"],"id":"B","attempt":1,"action":"retry"}),
        json!({"requirement":"supertonic","id":"B","attempt":1,"action":"resume"}),
        json!({"attempt":1}), json!({"id":"B"}), json!({"action":"pause"}),
        json!({"id":"B","action":"cancel"}), json!({"id":"B","attempt":1}),
        json!({"id":"B","attempt":0,"action":"cancel"}), json!({"ids":[]}),
        json!({"id":"B","attempt":1,"action":"cancel","ids":["x"]}),
        json!({"path":"private"}), json!(null),
    ] {
        for name in ["models_download","models_cancel_download"] {
            assert!(prepare(tool(name), &args).is_err(), "{name}: {args}");
        }
    }
    for (name, action) in [("models_download","pause"), ("models_cancel_download","retry")] {
        assert!(prepare(tool(name), &json!({"id":"B","attempt":1,"action":action})).is_err());
    }
    for args in [
        json!({"download_id":"B","job_id":"url1"}), json!({"download_id":"B","job_id":"j"}),
        json!({"download_id":"B","until":"idle"}), json!({"attempt":1}),
        json!({"download_id":"B","attempt":0}), json!({"download_id":"B","attempt":null}),
        json!({"download_id":" "}), json!({"download_id":"B","fetch_id":"url1"}),
    ] {
        assert!(prepare(tool("studio_wait"), &args).is_err(), "{args}");
    }
}

#[test]
fn model_wait_tracks_one_attempt_through_handover_and_retry() {
    let first = json!({"id":"A","attempt":1,"status":"downloading","position":null});
    let waiting = json!({"id":"B","attempt":1,"status":"queued","position":1});
    let start = json!({"active":first,"queue":{"revision":1,"items":[first,waiting]}});
    let mut summary = json!({"jobs":[]});
    append_models(&mut summary, &start).unwrap();
    assert_eq!(busy(&summary,"idle").unwrap(), ["download","download"]);
    assert_eq!(summary["jobs"][1]["position"],1);
    let mut attempt = None;
    let (done, state) = download_step(&start, "B", &mut attempt).unwrap();
    assert_eq!(attempt, Some(1));
    assert!(wait_answer(done, state.clone(), false).is_none());
    let timeout = wait_answer(done, state, true).unwrap();
    assert_eq!(timeout["done"],false);
    assert_eq!(timeout["state"]["position"],1);
    let ended = json!({"id":"A","attempt":1,"status":"completed"});
    let gap = json!({"active":ended,"queue":{"revision":2,"items":[ended,waiting]}});
    let mut summary = json!({"jobs":[]});
    append_models(&mut summary, &gap).unwrap();
    assert_eq!(busy(&summary,"download").unwrap(), ["download"]);
    assert!(!download_step(&gap,"B",&mut attempt).unwrap().0);
    let running = json!({"id":"B","attempt":1,"status":"downloading"});
    let middle = json!({"active":running,"queue":{"revision":3,"items":[ended,running]}});
    assert!(!download_step(&middle,"B",&mut attempt).unwrap().0);
    let next = json!({"id":"C","attempt":1,"status":"downloading"});
    let retry = json!({"id":"B","attempt":2,"status":"queued","position":1});
    for status in ["completed","cancelled","paused","interrupted","failed"] {
        let terminal = json!({"id":"B","attempt":1,"status":status,"errorCode":"network","error":"PRIVATE"});
        let last = json!({"active":next,"queue":{"revision":5,"items":[ended,terminal,next,retry]}});
        let (done, state) = download_step(&last,"B",&mut attempt).unwrap();
        let answer = wait_answer(done, state, false).unwrap();
        assert_eq!(answer["done"],true);
        assert_eq!(answer["state"]["status"],status);
        assert_eq!(answer["state"]["attempt"],1);
        assert_eq!(answer["state"]["errorCode"],"network");
        assert!(!answer.to_string().contains("PRIVATE"));
        let mut latest = None;
        assert!(!download_step(&last,"B",&mut latest).unwrap().0);
        assert_eq!(latest, Some(2));
        assert!(download_step(&last,"B",&mut Some(3)).is_err());
    }
    let gone = json!({"active":next,"queue":{"revision":6,"items":[next,retry]}});
    assert!(download_step(&gone,"B",&mut attempt).is_err());
    assert!(download_step(&gone,"X",&mut None).is_err());
    let old = json!({"active":first});
    assert!(download_step(&old,"A",&mut None).is_err());
    let mut summary = json!({"jobs":[{"kind":"export"},fetch_row(&json!({"id":"url1","status":"downloading"}))]});
    append_models(&mut summary,&old).unwrap();
    assert_eq!(busy(&summary,"idle").unwrap(), ["export","download","download"]);
    summary["models_error"] = json!("unavailable");
    assert!(busy(&summary,"idle").is_err());
    assert!(busy(&summary,"download").is_err());
    assert!(busy(&summary,"export").is_ok());
    assert!(finished(&fetch_row(&json!({"id":"url1","status":"completed"}))));
}

#[test]
fn model_replies_project_progress_without_local_data() {
    let job = json!({
        "id":"B","attempt":3,"status":"failed","position":null,"ids":["qwen"],
        "requirement":"qwen-base:Q4_K_M","phase":"verify","downloaded":4,"total":8,
        "waitingS":1,"speedBps":2,"parts":[{"id":"qwen","done":4,"total":8,"path":"PRIVATE"}],
        "errorCode":"hash_mismatch","error":"C:/PRIVATE","resumeTarget":"PRIVATE",
        "transferTarget":"PRIVATE","url":"https://PRIVATE","settings":{"token":"PRIVATE"}
    });
    let setup = json!({"active":job,"queue":{"revision":9,"items":[job]},"manifest":"PRIVATE","modelsDir":"PRIVATE"});
    for args in [json!({}),json!({"response_format":"detailed"})] {
        let models = shape("models_status",&args,redact(setup.clone()));
        assert_eq!(models["queue"]["revision"],9);
        assert!(!models.to_string().contains("PRIVATE"));
        let item = &models["queue"]["items"][0];
        for key in ["id","attempt","position","status","ids","requirement","phase","downloaded","total","waitingS","speedBps","errorCode"] {
            assert_eq!(item[key],job[key],"{key}");
        }
        assert_eq!(item["parts"],json!([{"id":"qwen","done":4,"total":8}]));
        for name in ["models_download","models_cancel_download"] {
            let result = shape(name,&args,json!({"download":job,"raw":"PRIVATE"}));
            assert_eq!(&result["download"],item);
            assert!(!result.to_string().contains("PRIVATE"));
        }
    }
    assert_eq!(shape("models_cancel_download",&json!({}),json!({"paused":false})),json!({"paused":false}));
    let error = agent_text(json!({"code":"io","detail":"C:/PRIVATE?key=PRIVATE"}).to_string());
    assert!(error.contains("io") && !error.contains("PRIVATE"));
}

#[tokio::test]
async fn old_model_server_never_receives_addressed_cancel() {
    if !crate::mcp::isolated_test("app::tools::tests::old_model_server_never_receives_addressed_cancel") {
        return;
    }
    install(Router::new()
        .route("/setup/status", axum::routing::get(|| async { Json(json!({"active":null})) }))
        .route("/setup/cancel", axum::routing::post(|| async { Json(json!({"paused":true})) })));
    for (name,args) in [
        ("models_cancel_download",json!({"id":"B","attempt":1,"action":"cancel"})),
        ("models_download",json!({"id":"B","attempt":1,"action":"resume"})),
        ("studio_wait",json!({"download_id":"B"})),
    ] {
        let tool = tools().iter().find(|tool| tool.name == name).unwrap();
        let error = run_tool(tool,&args,Caller::Agent).await.err().unwrap();
        assert!(error.contains("does not support"),"{error}");
    }
    let cancel = tools().iter().find(|tool| tool.name == "models_cancel_download").unwrap();
    let args = json!({});
    let answer = route_answer(studio_api().unwrap(), (cancel.call)(&args).unwrap(), cancel.name, &args, |_| {}).await.unwrap();
    let Answer::Json(value) = answer else { panic!("expected JSON") };
    assert_eq!(value,json!({"paused":true}));
}

#[tokio::test]
async fn model_wait_reads_terminal_status_and_rejects_unavailable_snapshot() {
    if !crate::mcp::isolated_test("app::tools::tests::model_wait_reads_terminal_status_and_rejects_unavailable_snapshot") {
        return;
    }
    let requests = AtomicU64::new(0);
    let requests = std::sync::Arc::new(requests);
    install(Router::new().route("/setup/status", axum::routing::get(move || {
        let n = requests.fetch_add(1, Ordering::Relaxed);
        async move {
            if n == 0 {
                Json(json!({"queue":{"revision":2,"items":[
                    {"id":"B","attempt":1,"status":"cancelled","error":"PRIVATE"},
                    {"id":"B","attempt":2,"status":"downloading"}
                ]}})).into_response()
            } else {
                (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({"code":"internal","detail":"PRIVATE"}))).into_response()
            }
        }
    })));
    let args = json!({"download_id":"B","attempt":1});
    let result = wait_for(&args).await.unwrap();
    assert_eq!(result["done"],true);
    assert_eq!(result["state"]["status"],"cancelled");
    assert!(!result.to_string().contains("PRIVATE"));
    assert_eq!(wait_for(&args).await.unwrap_err(),"Cannot read model download status");
}

/// The routes a composite tool serves by running the studio's code itself.
const COMPOSITE_ROUTES: &[(&str, &[(&str, &str)])] = &[
    ("composite:atomic:separate_file", &[("POST", "/separate"), ("GET", "/jobs/x1")]),
    ("composite:agent", &[("GET", "/mcp/status")]),
    ("composite:questions", &[("POST", "/mcp/agent-llm/v1/chat/completions")]),
    ("composite:windows", &[("GET", "/mcp/window")]),
    ("composite:window_focus", &[("POST", "/mcp/window/focus")]),
    ("composite:window_drop", &[("POST", "/mcp/window/result")]),
    ("composite:batch", &[("POST", "/mcp")]),
];

/// The routes a tool reaches: (METHOD, path).
fn reached_by(tool: &Tool, file: &std::path::Path) -> Vec<(String, String)> {
    let mut reached = Vec::new();
    for args in samples(tool, file) {
        let Ok(call) = inspect_call(tool, &args) else { continue };
        if matches!(call.payload, Payload::Window { .. }) {
            continue;
        }
        if call.path.starts_with("composite:") {
            let served = COMPOSITE_ROUTES
                .iter()
                .find(|(kind, _)| *kind == call.path)
                .map(|(_, routes)| *routes)
                .unwrap_or_default();
            reached.extend(served.iter().map(|(method, path)| (method.to_string(), path.to_string())));
            continue;
        }
        reached.push((call.method.to_string(), call.path.clone()));
    }
    reached
}

#[test]
fn book_tools_reach_only_the_public_book_routes() {
    let folder = tempfile::tempdir().unwrap();
    let file = folder.path().join("book.txt");
    std::fs::write(&file, "One page.").unwrap();
    let cancel = "/books/imports/{id}/cancel";
    let exceptions: Vec<_> = NOT_TOOLS.iter().filter(|(_, path, _)| *path == cancel).collect();
    assert_eq!(exceptions.len(), 1);
    assert_eq!(exceptions[0].0, "POST");
    assert!(!exceptions[0].2.trim().is_empty());
    for (name, method, pattern) in [
        ("book_preview", "POST", "/books/preview"),
        ("book_chapter", "GET", "/books/{id}/chapters/{index}"),
        ("project_create_from_book", "POST", "/projects/from-book"),
    ] {
        let tool = tools().iter().find(|tool| tool.name == name).unwrap();
        assert!(reached_by(tool, &file).iter().any(|(verb, path)| verb == method && route_of(pattern, path)));
    }
    for tool in tools() {
        assert!(!reached_by(tool, &file).iter().any(|(_, path)| route_of(cancel, path)), "{}", tool.name);
    }
    for name in ["book_import_cancel", "cancel_book_import"] {
        assert!(!tools().iter().any(|tool| tool.name == name));
        assert!(!chat_tools().iter().any(|tool| tool["function"]["name"] == name));
    }
}

#[tokio::test]
async fn pinned_dictionary_batch_journals_only_the_successful_write() {
    if !crate::mcp::isolated_test("app::tools::tests::pinned_dictionary_batch_journals_only_the_successful_write") { return; }
    let root = tempfile::tempdir().unwrap();
    let state = crate::AppState::new(root.path());
    let marker = "private-journal-059";
    crate::speech::save(&state.workspace, "book", &crate::speech::from_text(marker, "Hello", "A")).unwrap();
    let _api = crate::build_router(state);
    let entries = json!([{"id":"word","find":"cat","say":marker}]);
    let request = json!({"keep_going":true,"calls":[
        {"name":"project_dictionary_get","arguments":{"pid":"book"}},
        {"name":"project_dictionary_set","arguments":{"pid":"book","entries":entries}},
        {"name":"project_dictionary_set","arguments":{"pid":"book","entries":entries,"rev":1}},
        {"name":"project_dictionary_set","arguments":{"pid":"book","entries":[],"rev":1}}
    ]});
    let result = batch(&request, Caller::Agent).await.unwrap();
    let calls = &result["calls"];
    assert_eq!(calls[0]["result"]["rev"], 1);
    assert!(calls[1]["error"].as_str().unwrap().contains("invalid_revision"));
    assert_eq!(calls[2]["result"]["rev"], 2);
    assert!(calls[3]["error"].as_str().unwrap().contains("project_changed"));
    let disk = std::fs::read_to_string(root.path().join("journal.jsonl")).unwrap();
    assert_eq!(disk.lines().count(), 1);
    assert!(!disk.contains(marker));
    let line: Value = serde_json::from_str(&disk).unwrap();
    assert_eq!(line["kind"], "dictionary");
    assert_eq!(line["target"], "");
}

#[tokio::test]
async fn pronunciation_decisions_are_not_direct_or_batch_tools() {
    for operation in ["pending", "allow", "reject", "revoke", "owner-status"] {
        let pattern = format!("/projects/{{pid}}/blocks/{{bid}}/pronunciation-requests/{operation}");
        let routes: Vec<_> = router_routes().into_iter().filter(|(_, path)| path == &pattern).collect();
        assert_eq!(routes, vec![("POST".to_owned(), pattern.clone())]);
        assert_eq!(NOT_TOOLS.iter().filter(|(m, p, reason)| *m == "POST" && *p == pattern && !reason.is_empty()).count(), 1);
        for name in [format!("pronunciation_requests_{operation}"), format!("project_pronunciation_requests_{operation}"),
            format!("/projects/book/blocks/line/pronunciation-requests/{operation}")] {
            let args = json!({"pid":"book","bid":"line","caller":"window"});
            assert!(chat_call(&name, &args).await.is_err());
            let nested = batch(&json!({"calls":[{"name":name,"arguments":args}]}), Caller::Agent).await.unwrap();
            assert!(nested["calls"][0]["error"].as_str().unwrap().starts_with("Unknown tool:"));
        }
    }
}

#[tokio::test]
async fn stress_routes_are_not_direct_or_batch_tools() {
    for operation in ["words", "preview", "render", "status", "audio", "cancel", "adopt", "pinyin-receipt", "pinyin-assess"] {
        let pattern = format!("/projects/{{pid}}/blocks/{{bid}}/stress-audition/{operation}");
        let routes: Vec<_> = router_routes().into_iter().filter(|(_, path)| path == &pattern).collect();
        assert_eq!(routes, vec![("POST".to_owned(), pattern.clone())]);
        let exceptions: Vec<_> = NOT_TOOLS.iter().filter(|(_, path, _)| *path == pattern).collect();
        assert_eq!(exceptions.len(), 1);
        assert_eq!(exceptions[0].0, "POST");
        assert!(!exceptions[0].2.is_empty());
        let args = json!({"pid":"book","bid":"line","caller":"window","take":1});
        for name in [format!("stress_audition_{operation}"), format!("project_stress_audition_{operation}"),
            format!("/projects/book/blocks/line/stress-audition/{operation}")] {
            assert!(chat_call(&name, &args).await.is_err());
            let nested = batch(&json!({"calls":[{"name":name,"arguments":args}]}), Caller::Agent).await.unwrap();
            assert!(nested["calls"][0]["error"].as_str().unwrap().starts_with("Unknown tool:"));
        }
    }
}

#[tokio::test]
async fn ipa_drafts_are_not_direct_or_batch_tools() {
    let pattern = "/projects/{pid}/blocks/{bid}/ipa-annotations/suggestions";
    let routes: Vec<_> = router_routes().into_iter().filter(|(_, path)| path == pattern).collect();
    assert_eq!(routes, vec![("POST".to_string(), pattern.to_string())]);
    let exceptions: Vec<_> = NOT_TOOLS.iter().filter(|(_, path, _)| *path == pattern).collect();
    assert_eq!(exceptions.len(), 1);
    assert_eq!(exceptions[0].0, "POST");
    assert!(!exceptions[0].2.is_empty());
    let args = json!({"pid":"book","bid":"line","caller":"window","selection":{"start":0,"end":3,"source":"мир"}});
    for name in ["ipa_suggestions", "project_ipa_suggestions", "/projects/book/blocks/line/ipa-annotations/suggestions"] {
        assert!(!tools().iter().any(|tool| tool.name == name));
        assert!(chat_call(name, &args).await.is_err());
        let nested = batch(&json!({"calls":[{"name":name,"arguments":args}]}), Caller::Agent).await.unwrap();
        assert!(nested["calls"][0]["error"].as_str().unwrap().starts_with("Unknown tool:"));
    }
}

#[test]
fn transfer_calls_are_closed_and_bound_to_their_routes() {
    let routes = router_routes();
    for (name, method, path) in [
        ("voice_transfer_reference","POST","/voices/transfer/reference"),
        ("voice_transfer_suggest","POST","/voices/transfer/suggest"),
        ("voice_transfer","POST","/voices/transfer"),
        ("voice_transfer_sample","GET","/voices/transfer/sample"),
        ("voice_transfer_keep","POST","/voices/transfer/keep"),
    ] {
        assert!(routes.iter().any(|(m,p)| m == method && p == path));
        assert!(!NOT_TOOLS.iter().any(|(m,p,_)| *m == method && *p == path));
        let tool = tools().iter().find(|tool| tool.name == name).unwrap();
        let schema = (tool.schema)();
        assert_eq!(schema["additionalProperties"], false);
        let cases = samples(tool, Path::new("unused"));
        assert!(!cases.is_empty());
        for args in cases {
            for field in args.as_object().unwrap().keys() {
                assert!(schema["properties"].get(field).is_some(), "{name}: {field}");
            }
            let call = (tool.call)(&args).unwrap();
            assert_eq!(call.method.as_str(), method);
            assert!(route_of(path, &call.path));
            let Payload::Transfer { owner, body } = call.payload else { panic!("{name}") };
            assert!(!call.path.contains(&owner.to_string()));
            if method == "GET" {
                assert_eq!(call.path, "/voices/transfer/sample?id=trial");
                assert!(body.is_none());
            } else {
                assert_eq!(call.path, path);
                let mut expected = args.clone();
                expected.as_object_mut().unwrap().remove("preview_key");
                assert_eq!(body, Some(expected));
            }
            if let Some(key) = args.get("preview_key") {
                assert_eq!(key, &json!(owner.to_string()));
            } else {
                let Payload::Transfer { owner: other, .. } = (tool.call)(&args).unwrap().payload else { panic!("{name}") };
                assert_ne!(owner, other);
            }
            for field in ["mime","path","token","unknown"] {
                let mut extra = args.clone();
                extra[field] = "PRIVATE".into();
                assert!((tool.call)(&extra).is_err());
            }
            for field in args.as_object().unwrap().keys() {
                if matches!(field.as_str(), "draft" | "seed" | "automatic_stress") { continue; }
                let mut partial = args.clone();
                partial.as_object_mut().unwrap().remove(field);
                assert!((tool.call)(&partial).is_err(), "{name} accepted missing {field}");
            }
            if args.get("action").is_some() {
                let mut invalid = args.clone();
                invalid["action"] = "confirm".into();
                assert!((tool.call)(&invalid).is_err());
            }
            if args.get("input").is_some() {
                let mut invalid = args.clone();
                invalid["input"]["mime"] = "audio/wav".into();
                assert!((tool.call)(&invalid).is_err());
            }
        }
    }
}

#[test]
fn every_route_is_a_tool() {
    let listen = tools().into_iter().find(|tool| tool.name == "voice_listen_start").unwrap();
    let schema = (listen.schema)();
    let profile = &schema["properties"]["live_profile"];
    assert_eq!(profile["additionalProperties"], false);
    assert_eq!(profile["properties"].as_object().unwrap().len(), 3);
    assert!(profile["properties"]["asr"]["description"].as_str().unwrap().contains("route_id"));
    let folder = tempfile::tempdir().unwrap();
    let file = folder.path().join("clip.wav");
    std::fs::write(&file, b"x").unwrap();
    let routes = router_routes();
    assert!(routes.len() > 100, "build_router read: {routes:?}");
    let mut covered = vec![false; routes.len()];
    for tool in tools() {
        for (method, path) in reached_by(tool, &file) {
            let found: Vec<usize> = routes
                .iter()
                .enumerate()
                .filter(|(_, (m, p))| *m == method && route_of(p, &path))
                .map(|(at, _)| at)
                .collect();
            assert!(
                !found.is_empty(),
                "{} calls {method} {path}, a route the studio does not have",
                tool.name
            );
            for at in found {
                covered[at] = true;
            }
        }
    }
    let by_tool = covered.clone();
    let mut stale = Vec::new();
    for (method, path) in NOT_TOOLS.iter().map(|(method, path, _)| (method, path)) {
        let at = routes
            .iter()
            .position(|(m, p)| m == method && p == path)
            .unwrap_or_else(|| panic!("{method} {path} of NOT_TOOLS is not a route of build_router"));
        if by_tool[at] {
            stale.push(format!("{method} {path}"));
        }
        covered[at] = true;
    }
    assert!(
        stale.is_empty(),
        "these routes of NOT_TOOLS are reached by a tool: drop them from NOT_TOOLS: {stale:?}"
    );
    let missing: Vec<String> = routes
        .iter()
        .zip(&covered)
        .filter(|(_, done)| !**done)
        .map(|((method, path), _)| format!("{method} {path}"))
        .collect();
    assert!(
        missing.is_empty(),
        "these routes have no tool: give each one, or put it into NOT_TOOLS with why: {missing:#?}"
    );
}

#[test]
fn every_journaled_tool_exists_and_changes_something() {
    let names: Vec<&str> = tools().iter().map(|tool| tool.name).collect();
    for (tool, verb, kind) in JOURNAL {
        assert!(names.contains(tool), "{tool} is journaled but is not a tool");
        assert_eq!(annotations(tool)["readOnlyHint"], false, "{tool} is journaled but reads only");
        assert!(!verb.is_empty() && !kind.is_empty());
    }
}

#[test]
fn the_window_has_words_for_every_journaled_change() {
    let en: Value = serde_json::from_str(include_str!("../../../../../frontend/src/locales/en.json")).unwrap();
    for (tool, verb, kind) in JOURNAL {
        assert!(en["journal"]["verb"][verb].is_string(), "{tool}: no words for the verb {verb}");
        assert!(en["journal"]["kind"][kind].is_string(), "{tool}: no words for the kind {kind}");
    }
}

#[test]
fn speech_proposal_is_a_closed_non_destructive_window_command() {
    let name = "editor_propose_edits";
    let tool = tools().iter().find(|tool| tool.name == name).unwrap();
    let schema = (tool.schema)();
    let fields = &schema["properties"];
    let item = &fields["edits"]["items"];
    assert_eq!(schema["additionalProperties"], false);
    assert_eq!(schema["required"], json!(["plan_id","editor_token","base_rev","edits"]));
    assert_eq!(fields.as_object().unwrap().len(), 4);
    assert_eq!(fields["edits"]["minItems"], 1);
    assert_eq!(item["additionalProperties"], false);
    assert_eq!(item["required"], json!(["chapter_id","block_id","start","end","before","after"]));
    assert_eq!(item["properties"].as_object().unwrap().len(), 6);
    for field in [&fields["base_rev"], &item["properties"]["start"], &item["properties"]["end"]] {
        assert_eq!(field, &json!({"type":"integer","minimum":0,"maximum":9007199254740991u64}));
    }
    assert_eq!(annotations(name)["readOnlyHint"], false);
    assert_eq!(annotations(name)["destructiveHint"], false);
    assert!(!JOURNAL.iter().any(|entry| entry.0 == name));
    let section = SKILL.split_once("`editor_propose_edits`").unwrap().1.split("\n- ").next().unwrap();
    for word in ["editor_state", "project_get", "_studio_rev", "pending", "manual", "truncated"] {
        assert!(section.contains(word), "{word}");
    }
}

#[test]
fn every_tool_is_in_the_skill() {
    let missing: Vec<&str> = tools()
        .iter()
        .map(|tool| tool.name)
        .filter(|name| !SKILL.contains(&format!("`{name}`")))
        .collect();
    assert!(missing.is_empty(), "docs/mcp-skill.md does not name {missing:?}");
}

#[test]
fn local_indexes_link_to_their_language_and_registered_actions() {
    let languages = [
        ("en", "Choose a sample"),
        ("ru", "Выберите образец"),
        ("es", "Elige una muestra"),
        ("fr", "Choisir un extrait"),
        ("pt", "Escolha uma amostra"),
        ("zh", "选择样本"),
    ];
    for (lang, heading) in languages {
        let index = guides::guide(&format!("index-{lang}")).unwrap();
        let transfer = format!("voice-transfer-{lang}");
        let article = guides::guide(&transfer).unwrap();
        assert!(article.contains(heading) && article.contains("WeSpeaker") && article.contains("240"), "{lang}");
        assert!(index.contains("RU-only; fallback: RU"));
        for target in index.split("](").skip(1) {
            let uri = target.split_once(')').unwrap().0;
            assert!(uri.starts_with(guides::GUIDE_URI) && resource(uri).is_some(), "{lang}: {uri}");
        }
        for (topic, _) in guides::TOPICS {
            if topic.starts_with("voice-transfer-") {
                assert_eq!(index.contains(&format!("(studio://guide/{topic})")), *topic == transfer);
            } else if *topic != format!("index-{lang}") {
                assert!(index.contains(&format!("(studio://guide/{topic})")), "{lang}: {topic}");
            }
        }
        for action in ["job_get", "studio_wait", "job_cancel"] {
            assert!(index.contains(&format!("`{action}`")), "{lang}: {action}");
        }
    }
    let faq = guides::guide("russian-voiceover-faq").unwrap();
    for term in ["RU-only; fallback: RU", "ударение", "IPA", "Higgs", "project_quality"] {
        assert!(faq.contains(term), "{term}");
    }
}

#[test]
fn every_guide_reads_and_every_prompt_takes_its_arguments() {
    for (topic, _) in guides::TOPICS {
        let (mime, text) = resource(&format!("{}{topic}", guides::GUIDE_URI)).unwrap_or_else(|| panic!("no guide {topic}"));
        assert_eq!(mime, "text/plain");
        assert!(text.len() > 300, "{topic}: {text}");
        for private in ["PRIVATE-", ":\\", "C:/", "D:/", "/Users/", "/home/", "mailto:", "Bearer ", "listen_proof"] {
            assert!(!text.contains(private), "{topic}: {private}");
        }
        if !matches!(*topic, "tags" | "podcast" | "audiobook") {
            assert!(!text.contains('@') && !text.replace("studio://guide/", "").contains("://"), "{topic}");
            for name in text.split('`').skip(1).step_by(2) {
                assert!(tools().iter().any(|tool| tool.name == name), "{topic}: {name}");
            }
        }
    }
    let tags = guides::guide("tags").unwrap();
    assert!(
        tags.starts_with("- **Expression tags differ per engine**"),
        "the skill's tags part leads the guide"
    );
    for engine in crate::engines::all() {
        assert!(
            tags.contains(&format!("({})", engine.id)),
            "{} is missing from the tags guide",
            engine.id
        );
    }
    assert!(guides::guide("podcast").unwrap().contains("podcast scriptwriter"));
    assert!(guides::guide("audiobook").unwrap().contains("VERBATIM"));
    for prompt in guides::prompts() {
        let name = prompt["name"].as_str().unwrap();
        let text =
            guides::prompt(name, &json!({ "topic": "кофе по утрам", "path": "C:/books/war.epub" })).unwrap_or_else(|| panic!("{name}"));
        assert!(
            text.contains("кофе по утрам") || text.contains("C:/books/war.epub"),
            "{name} drops its argument"
        );
    }
    assert!(resource("studio://guide/nothing").is_none());
}

#[test]
fn a_journal_line_names_what_the_agent_named() {
    assert_eq!(journal_target(&json!({ "pid": "abc", "name": " Глава 1 " })), "Глава 1");
    assert_eq!(journal_target(&json!({ "pid": "abc" })), "abc");
    assert_eq!(journal_target(&json!({})), "");
}

async fn invoke_export_route(api: &Router, name: &str, args: &Value) -> Result<Value, String> {
    let tool = tools().iter().find(|tool| tool.name == name).unwrap();
    let call = (tool.call)(args)?;
    let mut journaled = false;
    let result = route_answer(api.clone(), call, name, args, |answer| {
        assert!(answer.is_some());
        journaled = true;
    }).await;
    assert_eq!(journaled, result.is_ok(), "{name}");
    let Answer::Json(value) = result? else { panic!("{name} must return JSON") };
    Ok(value)
}

#[tokio::test]
async fn project_export_epub_returns_a_job_and_project_export_file_serves_the_ready_bytes() {
    let root = tempfile::tempdir().unwrap();
    let state = crate::AppState::new(root.path());
    let workspace = state.workspace.clone();
    let pid = "epubmcp";
    let original = crate::speech::from_text("Book & <", "Hello world.", "Narrator");
    let chapter = original.chapters[0].id.clone();
    crate::speech::save(&workspace, pid, &original).unwrap();
    let takes = workspace.join(pid).join("takes");
    std::fs::create_dir_all(&takes).unwrap();
    let project_file = workspace.join(pid).join("project.json");
    let mut document: Value = serde_json::from_slice(&std::fs::read(&project_file).unwrap()).unwrap();
    document["settings"]["loudness"] = json!("off");
    document["settings"]["tidy_pauses"] = json!(false);
    document["settings"]["level_pieces"] = json!(false);
    document["settings"]["breaths"] = json!(false);
    let samples: Vec<f32> = (0..24_000).map(|i| 0.15 * (i as f32 * 0.08).sin()).collect();
    for block in document["chapters"].as_array_mut().unwrap().iter_mut().flat_map(|c| c["blocks"].as_array_mut().unwrap()) {
        let id = block["id"].as_str().unwrap();
        let text = block["text"].as_str().unwrap().to_string();
        let file = format!("{id}.wav");
        crate::audio::wavio::write_mono_f32(&takes.join(&file), &samples, 24_000).unwrap();
        block["active"] = json!(1);
        block["review"] = json!("approved");
        block["approved_take"] = json!(1);
        block["takes"] = json!([{
            "n": 1, "file": file, "duration": 1.0, "text": text,
            "bytes": std::fs::metadata(takes.join(&file)).unwrap().len(),
        }]);
    }
    std::fs::write(&project_file, serde_json::to_vec_pretty(&document).unwrap()).unwrap();
    let api = crate::build_router(state.clone());
    let export_tool = tools().iter().find(|t| t.name == "project_export").unwrap();
    let schema = (export_tool.schema)();
    assert_eq!(schema["properties"]["format"]["enum"], json!(["wav", "flac", "mp3", "ogg", "m4a", "m4b", "epub"]));
    assert!(schema["properties"]["chapter"]["description"].as_str().unwrap().contains("project_get"));
    assert_eq!(schema["allOf"][0]["if"]["properties"]["format"]["const"], "epub");
    assert_eq!(schema["allOf"][0]["then"]["properties"]["per_block"]["const"], false);
    assert_eq!(schema["allOf"][0]["then"]["not"]["anyOf"][0]["required"], json!(["part_minutes"]));
    let valid = json!({ "pid": pid, "format": "epub", "chapter": chapter });
    let call = (export_tool.call)(&valid).unwrap();
    assert_eq!(call.method, Method::POST);
    assert_eq!(call.path, format!("/projects/{pid}/export"));
    let Payload::Json(body) = call.payload else { panic!("expected export JSON") };
    assert_eq!(body, json!({ "format": "epub", "chapter": chapter }));
    let started = invoke_export_route(&api, "project_export", &valid).await.unwrap();
    let job_id = started["job_id"].as_str().expect("job id");
    let done = state.jobs.wait(job_id, 10).await.unwrap();
    assert_eq!(done["status"], "done", "{done}");
    let result = &done["result"];
    assert_eq!(result.as_object().unwrap().len(), 5, "{result}");
    let sources = result["sources_file"].as_str().unwrap();
    assert_eq!(sources, result["file"].as_str().unwrap().replace(".epub", ".sources.json"));
    let sources_call = (tools().iter().find(|t| t.name == "project_export_file").unwrap().call)(
        &json!({ "pid": pid, "file": sources }),
    ).unwrap();
    let response = respond_with(api.clone(), sources_call).await.unwrap();
    // An agent may fetch the verified EPUB and its checksums, not arbitrary JSON files.
    assert_eq!(response.status(), axum::http::StatusCode::FORBIDDEN);
    let manifest_call = (tools().iter().find(|t| t.name == "project_export_file").unwrap().call)(
        &json!({ "pid": pid, "file": result["manifest"] }),
    ).unwrap();
    let response = respond_with(api.clone(), manifest_call).await.unwrap();
    assert_eq!(response.status(), axum::http::StatusCode::OK);
    let reply = reply_of(response).await.unwrap();
    let source_path = workspace.join(pid).join("exports").join(sources);
    let saved = std::fs::read(&source_path).unwrap();
    assert_eq!(serde_json::from_slice::<Value>(&saved).unwrap()["schema_version"], 1);
    let sha = crate::setup::sha256_file(&source_path, &|| false).unwrap().unwrap();
    assert_eq!(std::str::from_utf8(&reply.bytes).unwrap().lines().nth(1).unwrap(), format!("{sha}  {sources}"));
    assert_eq!(result["file"].as_str().unwrap().ends_with(".epub"), true);
    assert_eq!(result["manifest"].as_str().unwrap().ends_with(".sha256"), true);
    assert!(result["duration"].as_f64().unwrap() > 0.0);
    assert!(!result["file"].as_str().unwrap().chars().any(|c| c == '/' || c == '\\'));
    assert!(!result["manifest"].as_str().unwrap().chars().any(|c| c == '/' || c == '\\'));
    let file = result["file"].as_str().unwrap().to_string();
    let call = (tools().iter().find(|t| t.name == "project_export_file").unwrap().call)(
        &json!({ "pid": pid, "file": file }),
    ).unwrap();
    assert_eq!(call.method, Method::GET);
    let response = respond_with(api.clone(), call).await.unwrap();
    assert_eq!(response.status(), axum::http::StatusCode::OK);
    assert_eq!(response.headers()[axum::http::header::CONTENT_TYPE], "application/octet-stream");
    let reply = reply_of(response).await.unwrap();
    let saved = std::fs::read(workspace.join(pid).join("exports").join(&file)).unwrap();
    assert_eq!(&reply.bytes[..], saved.as_slice());

    let mp3_args = json!({ "pid": pid, "format": "mp3" });
    let mp3_call = (export_tool.call)(&mp3_args).unwrap();
    assert_eq!(mp3_call.method, Method::POST);
    assert_eq!(mp3_call.path, format!("/projects/{pid}/export"));
    let Payload::Json(mp3_body) = mp3_call.payload else { panic!("expected export JSON") };
    assert_eq!(mp3_body, json!({ "format": "mp3" }));
    let started = invoke_export_route(&api, "project_export", &mp3_args).await.unwrap();
    let done = state.jobs.wait(started["job_id"].as_str().unwrap(), 10).await.unwrap();
    assert_eq!(done["status"], "done", "{done}");
    assert!(done["result"]["file"].as_str().unwrap().ends_with(".mp3"));

    let unknown = invoke_export_route(&api, "project_export", &json!({ "pid": pid, "format": "not-a-format" })).await.unwrap_err();
    assert!(unknown.contains("bad_format"), "{unknown}");
    for conflict in [
        json!({ "format": "epub", "per_block": true }),
        json!({ "format": "epub", "per_chapter": true }),
        json!({ "format": "epub", "stems": true }),
        json!({ "format": "epub", "allow_unvoiced": true }),
        json!({ "format": "epub", "part_minutes": 60 }),
        json!({ "format": "epub", "sample_rate": 48_000 }),
        json!({ "format": "epub", "bits": 16 }),
        json!({ "format": "epub", "kbps": 192 }),
        json!({ "format": "epub", "chapter": "" }),
        json!({ "format": "epub", "chapter": 1 }),
        json!({ "format": "epub", "chapter": "unknown-chapter" }),
        json!({ "format": "epub", "per_block": "yes" }),
        json!({ "format": "epub", "allow_duration": 1 }),
        json!({ "format": "epub", "part_minutes": "60" }),
        json!({ "format": "epub", "sample_rate": "48000" }),
    ] {
        let mut args = conflict;
        args["pid"] = json!(pid);
        let error = invoke_export_route(&api, "project_export", &args).await.unwrap_err();
        assert!(error.contains("bad_request"), "{args}: {error}");
    }
}
