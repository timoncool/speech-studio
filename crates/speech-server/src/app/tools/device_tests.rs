use super::*;
use crate::app::capabilities_api::TEST_ROUTES;
use crate::app::component_sessions::{self, devices};
use crate::components::capabilities::{route, targets::target_id};
use crate::engines::{hw, profiles};
use std::fs;

fn tool(name: &str) -> &'static Tool {
    tools().iter().find(|tool| tool.name == name).unwrap()
}

async fn mcp(name: &str, args: Value) -> Value {
    let Answer::Json(answer) = run_for_agent(tool(name), &args).await.unwrap() else {
        panic!("expected JSON for {name}");
    };
    answer
}

async fn call(app: &axum::Router, path: &str, body: Option<&Value>, expected: StatusCode) -> Value {
    let request = match body {
        Some(body) => Request::post(path).header("content-type", "application/json")
            .header("host", "127.0.0.1:8797")
            .body(Body::from(body.to_string())),
        None => Request::get(path).header("host", "127.0.0.1:8797").body(Body::empty()),
    };
    let response = app.clone().oneshot(request.unwrap()).await.unwrap();
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), usize::MAX).await.unwrap();
    assert_eq!(status, expected, "{path}: {}", String::from_utf8_lossy(&bytes));
    serde_json::from_slice(&bytes).unwrap()
}


#[test]
fn selection_shapes_are_disjoint_and_forwarded_verbatim() {
    let select = tool("models_select");
    let schema = (select.schema)();
    assert_eq!(schema["additionalProperties"], false);
    assert_eq!(schema["oneOf"].as_array().unwrap().len(), 4);
    let target = target_id("cpu", ());
    let token = uuid::Uuid::new_v4().to_string();
    let base = json!({"route_id":"r","release_id":"one"});
    let plan = json!({"mode":"plan","route_id":"r","release_id":"one","targetId":target});
    let confirmation = json!({"route_id":"r","release_id":"one","targetId":target,"revision":"rev","planId":token});
    for args in [json!({"id":"parakeet"}), base, plan, confirmation.clone()] {
        let call = (select.call)(&args).unwrap();
        assert_eq!(call.method, Method::POST);
        assert_eq!(call.path, "/engine/select");
        let Payload::Json(body) = call.payload else { panic!("expected JSON") };
        assert_eq!(body, args);
    }
    for field in ["planId", "revision", "targetId"] {
        let mut partial = confirmation.clone();
        partial.as_object_mut().unwrap().remove(field);
        assert!((select.call)(&partial).is_err());
    }
    for extra in [json!({"mode":"plan"}), json!({"id":"parakeet"}), json!({"planId":"bad"}),
        json!({"targetId":"GPU-private"}), json!({"files":[]}), json!({"revision":null})] {
        let mut bad = confirmation.clone();
        bad.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
        assert!(matches!((select.call)(&bad), Err(error) if error == "invalid selection"));
    }
}

#[tokio::test]
async fn http_and_mcp_share_plans_state_and_rollback() {
    crate::engines::hw::with_cpu_inventory(http_and_mcp_share_plans_state_and_rollback_on_cpu()).await;
}

async fn http_and_mcp_share_plans_state_and_rollback_on_cpu() {
    let root = tempfile::tempdir().unwrap();
    let state = crate::AppState::new(root.path());
    let models = &state.models_root;
    assert_eq!(models, &root.path().join("models"));
    fs::create_dir_all(models.join("audio8")).unwrap();
    fs::write(models.join("active.json"), br#"{"tts_backend":"auto","asr_backend":"cpu"}"#).unwrap();
    let sessions = crate::model_storage::sessions(root.path());
    let catalogue = profiles::packages::fixture();
    sessions.set_fixture(catalogue.clone());
    let app = crate::build_router(state.clone());
    let cpu = target_id("cpu", ());
    let auto = target_id("auto", ());
    let mut row = route("audio.cpp", "audio8_tts", crate::engines::acpp::AUDIO8, "tts",
        acpp_server::Mode::Streaming, false);
    row["requested_backend"] = json!("auto");
    row["planned_backend"] = json!("cpu");
    let route = profiles::route_id(&row);
    row["route_id"] = json!(route);
    row["installed"] = json!(true);
    row["available"] = json!(true);
    row["reason"] = json!("not_running");
    row["requestedTargetId"] = json!(auto);
    row["plannedTargetId"] = json!(cpu);
    row["revision"] = json!("first");
    row["targets"] = json!([
        {"targetId":cpu,"kind":"cpu","backend":"cpu","state":"ready",
            "uuid":"GPU-private","pci":"0000:04:00.0","path":"C:/private","token":"sk-private"},
        {"targetId":auto,"kind":"auto","backend":"cpu","state":"ready"}
    ]);
    let prepare = |id: &str| json!({"mode":"plan","route_id":route,"release_id":"one","targetId":id});
    let confirm = |plan: &Value| json!({"route_id":route,"release_id":"one","targetId":plan["targetId"],
        "planId":plan["planId"],"revision":plan["revision"]});
    let select = "/engine/select";
    let caps = "/engine/capabilities";
    TEST_ROUTES.scope(json!({"schema":1,"routes":[row]}), TEST_API.scope(app.clone(), async {
        let missing = call(&app, select, Some(&prepare(&auto)), StatusCode::OK).await;
        let blocked = mcp("models_select", prepare(&auto)).await;
        assert_eq!(blocked["reason"], "not_installed");
        assert_eq!(blocked["reason"], missing["reason"]);
        assert!(blocked["planId"].is_null());
        assert_eq!(blocked["missingRoles"], json!(["weights"]));
        assert!(sessions.requested_devices().unwrap().is_empty());
        let preview = prepare(&auto);
        let request = (tool("models_select").call)(&preview).unwrap();
        route_answer(app.clone(), request, "models_select", &preview, |_| panic!("preview journalled")).await.unwrap();

        fs::write(models.join("audio8").join(speech_engines::audio8::GGUF), b"abc").unwrap();
        let package = sessions.prepare(component_sessions::Request {
            unit_id:"audio8".into(), release_id:"one".into(), variant:"q8_0".into(),
            action:component_sessions::Action::Update, offline:true, digest:catalogue.digest(),
        }).unwrap();
        assert!(package.execute(&state.downloads).unwrap().is_none());
        let first = call(&app, select, Some(&prepare(&auto)), StatusCode::OK).await;
        let receipt = mcp("models_select", confirm(&first)).await;
        assert_eq!(receipt["selected"], true);
        assert_eq!(receipt["requestedTargetId"], auto);
        assert_eq!(receipt["plannedTargetId"], cpu);
        let read = call(&app, caps, None, StatusCode::OK).await;
        let actual = &read["engine_capabilities"]["routes"][0];
        assert_eq!(actual["confirmedTargetId"], cpu);
        assert_eq!(actual["mode"], json!(acpp_server::Mode::Streaming));
        for name in ["settings_get", "models_status"] {
            let answer = mcp(name, json!({})).await;
            let seen = &answer["engine_capabilities"]["routes"][0];
            for key in ["route_id","mode","requestedTargetId","plannedTargetId","runningTargetId",
                "pendingTargetId","confirmedTargetId","restartRequired","selectedReleaseId"] {
                assert_eq!(seen[key], actual[key], "{name}: {key}");
            }
            assert_eq!(seen["packages"][0]["release_id"], "one");
            assert_eq!(seen["packages"][0]["targetId"], cpu);
            assert_eq!(seen["targets"][1]["kind"], "auto");
            for secret in ["GPU-private", "sk-private", "C:/private", "0000:04"] {
                assert!(!answer.to_string().contains(secret));
            }
        }

        let job = sessions.pin().unwrap();
        let lease = job.start_device(&route, |id| devices::Resources::read(&hw::local_inventory(), id, None)).unwrap();
        lease.confirm(&cpu, package.generation()).unwrap();
        let running = mcp("settings_get", json!({})).await;
        assert_eq!(running["engine_capabilities"]["routes"][0]["runningTargetId"], cpu);
        drop(lease);
        drop(job);

        let revision = sessions.request_device(devices::Request {
            route_id:route.clone(), unit:"audio8".into(), requested_target_id:cpu.clone(), automatic:false,
        }).unwrap();
        let batch = mcp("studio_batch", json!({"keep_going":true,"calls":[
            {"name":"models_select","arguments":prepare(&cpu)},
            {"name":"settings_get"},
            {"name":"models_select","arguments":prepare("GPU-private")},
            {"name":"models_select","arguments":prepare(&target_id("cuda", 99))}
        ]})).await;
        for secret in ["private","0000:04","example.invalid"] {
            assert!(!batch.to_string().contains(secret));
        }
        let calls = &batch["calls"];
        let plan = &calls[0]["result"];
        assert_eq!(plan["mode"], "plan");
        assert!(plan["planId"].is_string());
        assert_eq!(plan["previousTargetId"], auto);
        assert_eq!(calls[1]["result"]["engine_capabilities"]["routes"][0]["requestedTargetId"], cpu);
        assert_eq!(calls[2]["error"], "invalid selection");
        let unknown = call(&app, select, Some(&prepare(&target_id("cuda", 99))), StatusCode::CONFLICT).await;
        assert_eq!(unknown["code"], "target_missing");
        assert_eq!(serde_json::from_str::<Value>(calls[3]["error"].as_str().unwrap()).unwrap()["code"], unknown["code"]);
        let confirmation = confirm(plan);
        let receipt = call(&app, select, Some(&confirmation), StatusCode::OK).await;
        assert_eq!(receipt["requestedTargetId"], cpu);
        assert_eq!(receipt["selected"], true);
        let after = mcp("models_status", json!({})).await;
        let current = &after["engine_capabilities"]["routes"][0];
        assert_eq!(current["confirmedTargetId"], cpu);
        assert_eq!(current["requestedTargetId"], cpu);
        assert_eq!(current["previousTargetId"], auto);
        let stale = confirm(&mcp("models_select", prepare(&cpu)).await);
        sessions.rollback_device(&route, revision).unwrap();
        let reopened = component_sessions::Sessions::open(root.path());
        assert_eq!(reopened.requested_devices().unwrap()[&route].requested_target_id, auto);
        let router = crate::build_router(crate::AppState::new(root.path()));
        let index = models.join(".speech-generations/index.json");
        let before = fs::read(&index).unwrap();
        let conflict = call(&router, select, Some(&stale), StatusCode::CONFLICT).await;
        TEST_API.scope(router.clone(), async {
            let Err(error) = run_for_agent(tool("models_select"), &stale).await else { panic!("stale plan accepted") };
            assert_eq!(serde_json::from_str::<Value>(&error).unwrap()["code"], conflict["code"]);
            let restored = mcp("settings_get", json!({})).await;
            let http = call(&router, caps, None, StatusCode::OK).await;
            for value in [&restored, &http] {
                let route = &value["engine_capabilities"]["routes"][0];
                assert_eq!(route["requestedTargetId"], auto);
                assert_eq!(route["mode"], actual["mode"]);
            }
        }).await;
        assert_eq!(before, fs::read(index).unwrap());
        let legacy = mcp("models_select", json!({"id":"parakeet"})).await;
        assert_eq!(legacy["asr_backend"], "cpu");
        assert!(state.downloads.snapshot().unwrap().queue.items.is_empty());
    })).await;
}
