use super::*;
use axum::{body::Body, http::Request};
use crate::app::capabilities_api::TEST_ROUTES;
use crate::components::capabilities::{route, targets::target_id};
use std::fs;
use tower::ServiceExt;

#[tokio::test]
async fn invalid_device_selections_neither_echo_input_nor_write_for_window_or_agent() {
    let root = tempfile::tempdir().unwrap();
    let state = AppState::new(root.path());
    assert_eq!(state.models_root, root.path().join("models"));
    fs::create_dir_all(&state.models_root).unwrap();
    let path = state.models_root.join("active.json");
    let previous = br#"{"asr_backend":"cpu"}"#;
    fs::write(&path, previous).unwrap();
    let app = crate::build_router(state);
    let private = "GPU-11111111-1111-1111-1111-111111111111";
    let target = format!("t1-{}", "a".repeat(64));
    for body in [
        json!({"id":"parakeet","targetId":target}),
        json!({"id":"C:/private/model"}),
        json!({"key":"asr_backend","value":private}),
        json!({"key":"gpu_index","value":"CUDA_VISIBLE_DEVICES=1"}),
        json!({"key":"gpu_index","value":"1"}),
        json!({"key":"device_selection","value":private}),
        json!({"route_id":"a","release_id":"one","targetId":private}),
        json!({"route_id":"a","release_id":"one","targetId":target}),
        json!({"route_id":"a","release_id":"one","targetId":target,"revision":"old"}),
        json!({"route_id":"a","release_id":"one","targetId":target,"requiredBytes":-1}),
        json!({"route_id":"a","release_id":"one","files":["C:/private/model"]}),
        json!({"mode":"plan","route_id":"a","release_id":"one","targetId":target,"downloadBytes":-1}),
        json!({"mode":"plan","route_id":"a","release_id":"one","targetId":target,"files":[]}),
        json!({"mode":"plan","route_id":"a","release_id":"one","targetId":private}),
    ] {
        for agent in [false, true] {
            let mut request = Request::post("/engine/select")
                .header("host", "127.0.0.1:8797")
                .header("content-type", "application/json");
            if agent {
                request = request.header("x-speech-agent", "1");
            }
            let response = app.clone().oneshot(request.body(Body::from(body.to_string())).unwrap()).await.unwrap();
            assert_eq!(response.status(), StatusCode::BAD_REQUEST, "{body}");
            let bytes = axum::body::to_bytes(response.into_body(), 4096).await.unwrap();
            let message = std::str::from_utf8(&bytes).unwrap();
            for secret in [private, "C:/private", "CUDA_VISIBLE_DEVICES"] {
                assert!(!message.contains(secret));
            }
            assert_eq!(fs::read(&path).unwrap(), previous);
        }
    }
}

async fn call(app: &axum::Router, path: &str, body: Option<&Value>, expected: StatusCode) -> Value {
    let request = match body {
        Some(body) => Request::post(path).header("content-type", "application/json")
            .header("x-speech-agent", "1").header("host", "127.0.0.1:8797")
            .body(Body::from(body.to_string())),
        None => Request::get(path).header("host", "127.0.0.1:8797").body(Body::empty()),
    };
    let response = app.clone().oneshot(request.unwrap()).await.unwrap();
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), usize::MAX).await.unwrap();
    assert_eq!(status, expected, "{path}: {}", String::from_utf8_lossy(&bytes));
    serde_json::from_slice(&bytes).unwrap()
}

fn audio_route(backend: &str, requested: &str, physical: &str) -> Value {
    let mut row = route("audio.cpp", "audio8_tts", crate::engines::acpp::AUDIO8, "tts",
        acpp_server::Mode::Streaming, false);
    row["requested_backend"] = json!(backend);
    row["planned_backend"] = json!(if backend == "gpu" { "cuda" } else { "cpu" });
    row["route_id"] = json!(profiles::route_id(&row));
    row["installed"] = json!(true);
    row["available"] = json!(true);
    row["reason"] = json!("not_running");
    row["requestedTargetId"] = json!(requested);
    row["plannedTargetId"] = json!(physical);
    row["revision"] = json!("first");
    row["targets"] = json!([
        {"targetId":physical,"kind":"cpu","backend":"cpu","state":"ready"},
        {"targetId":target_id("auto", ()),"kind":"auto","backend":"cpu","state":"ready"}
    ]);
    row
}

#[tokio::test]
async fn legacy_0_6_0_slots_and_components_keep_independent_stages() {
    let root = tempfile::tempdir().unwrap();
    let state = AppState::new(root.path());
    fs::create_dir_all(&state.models_root).unwrap();
    let path = state.models_root.join("active.json");
    fs::write(&path, br#"{"local_backend":"cpu","tts_backend":"auto","gpu_index":"auto"}"#).unwrap();
    let app = crate::build_router(state);
    for selection in [json!({"key":"asr_backend","value":"cpu"}), json!({"id":"parakeet"})] {
        let result = call(&app, "/engine/select", Some(&selection), StatusCode::OK).await;
        assert_eq!(result["asr_backend"], "cpu");
        assert_eq!(result["tts_backend"], "auto");
        assert!(result.get("device_selection").is_none());
    }
    let saved: Value = serde_json::from_slice(&fs::read(path).unwrap()).unwrap();
    assert_eq!(saved["device_selection"]["tts_backend"]["target"], target_id("auto", ()));
    assert_eq!(saved["device_selection"]["asr_backend"]["target"], target_id("cpu", ()));
}

#[tokio::test]
async fn legacy_profile_plan_confirm_reread_and_rollback() {
    crate::engines::hw::with_cpu_inventory(legacy_profile_plan_confirm_reread_and_rollback_on_cpu()).await;
}

async fn legacy_profile_plan_confirm_reread_and_rollback_on_cpu() {
    for (backend, live) in [("auto", false), ("cpu", false), ("auto", true), ("cpu", true)] {
        let root = tempfile::tempdir().unwrap();
        let state = AppState::new(root.path());
        let models = &state.models_root;
        fs::create_dir_all(models.join("audio8")).unwrap();
        let active = models.join("active.json");
        let legacy = json!({"tts_backend":backend,"asr_backend":"cpu","gpu_index":"auto"}).to_string();
        fs::write(&active, &legacy).unwrap();
        let sessions = crate::model_storage::sessions(root.path());
        let catalogue = profiles::packages::fixture();
        sessions.set_fixture(catalogue.clone());
        let app = crate::build_router(state.clone());
        let cpu = target_id("cpu", ());
        let target = target_id(backend, ());
        let mut row = audio_route(backend, &target, &cpu);
        if live {
            row["running"] = json!(true);
            row["usable"] = json!(true);
            row["backend"] = json!("cpu");
            row["reason"] = Value::Null;
            row["session_params"] = json!(["incremental_streaming"]);
            row["request_params"] = json!(["seed"]);
        }
        let route = row["route_id"].as_str().unwrap();
        let mut prepare = json!({"mode":"plan","route_id":route,"release_id":"one","targetId":target});
        if live {
            prepare["session"] = json!({"incremental_streaming":false});
            prepare["request"] = json!({"seed":42});
        }
        TEST_ROUTES.scope(json!({"schema":1,"routes":[row]}), async {
            for path in ["/engine/capabilities", "/setup/status?summary=1"] {
                let read = call(&app, path, None, StatusCode::OK).await;
                let package = &read["engine_capabilities"]["routes"][0]["packages"][0];
                assert_eq!(package["downloadBytes"], 3);
                assert_eq!(package["missingRoles"], json!(["weights"]));
                assert!(!package.to_string().contains("example.invalid"));
                if path.starts_with("/setup") {
                    assert_eq!(read["packages"][0]["releaseId"], "one");
                }
            }
            let missing = call(&app, "/engine/select", Some(&prepare), StatusCode::OK).await;
            assert_eq!(missing["reason"], "not_installed");
            assert!(missing["planId"].is_null());
            assert!(sessions.requested_devices().unwrap().is_empty());
            assert!(state.downloads.snapshot().unwrap().queue.items.is_empty());
            fs::write(models.join("audio8").join(speech_engines::audio8::GGUF), b"abc").unwrap();
            let package = sessions.prepare(component_sessions::Request {
                unit_id:"audio8".into(), release_id:"one".into(), variant:"q8_0".into(),
                action:component_sessions::Action::Update, offline:true, digest:catalogue.digest(),
            }).unwrap();
            assert!(package.execute(&state.downloads).unwrap().is_none());
            let confirm = |plan: &Value| {
                let mut body = prepare.clone();
                body.as_object_mut().unwrap().remove("mode");
                body["planId"] = plan["planId"].clone();
                body["revision"] = plan["revision"].clone();
                body
            };
            let index = models.join(".speech-generations/index.json");
            let pristine = fs::read(&index).unwrap();
            let first = call(&app, "/engine/select", Some(&prepare), StatusCode::OK).await;
            let second = call(&app, "/engine/select", Some(&prepare), StatusCode::OK).await;
            assert_eq!(pristine, fs::read(&index).unwrap());
            assert!(sessions.requested_devices().unwrap().is_empty());
            assert_eq!(first["revision"], row["revision"]);
            assert_ne!(first["planId"], second["planId"]);
            assert_eq!(second["downloadBytes"], 0);
            let before = fs::read(&index).unwrap();
            let busy = state.downloads.begin_mutation(None).unwrap();
            let conflict = call(&app, "/engine/select", Some(&confirm(&second)), StatusCode::CONFLICT).await;
            assert_eq!(conflict["code"], "busy");
            drop(busy);
            let mut changed = row.clone();
            changed["targets"][0]["requiredBytes"] = json!(-1);
            let conflict = TEST_ROUTES.scope(json!({"schema":1,"routes":[changed]}),
                call(&app, "/engine/select", Some(&confirm(&second)), StatusCode::CONFLICT)).await;
            assert_eq!(conflict["code"], "invalid_size");
            assert_eq!(before, fs::read(&index).unwrap());
            let mut stale = confirm(&second);
            stale["revision"] = json!("old");
            let mut swapped = confirm(&second);
            swapped["targetId"] = json!(if backend == "auto" { cpu.clone() } else { target_id("auto", ()) });
            let mut different_release = confirm(&second);
            different_release["release_id"] = json!("two");
            let mut different_params = confirm(&second);
            different_params["request"]["seed"] = json!(43);
            for invalid in [confirm(&first), stale, swapped, different_release, different_params] {
                let refused = call(&app, "/engine/select", Some(&invalid), StatusCode::CONFLICT).await;
                assert!(refused["code"].is_string());
                assert_eq!(before, fs::read(&index).unwrap());
                assert!(!package.profile_selected(route).unwrap());
            }
            let confirmation = confirm(&second);
            let receipt = call(&app, "/engine/select", Some(&confirmation), StatusCode::OK).await;
            assert_eq!(receipt["selected"], true);
            assert_eq!(receipt["requestedTargetId"], target);
            assert_eq!(receipt["plannedTargetId"], cpu);
            assert_eq!(receipt["pendingTargetId"], target);
            assert!(receipt["runningTargetId"].is_null());
            assert!(package.profile_selected(route).unwrap());
            let committed = fs::read(&index).unwrap();
            // Reopen before any inference. The selected profile is actionable,
            // but an old process or a UI preview must not come back to life.
            let reopened = component_sessions::Sessions::open(root.path());
            reopened.set_fixture(catalogue.clone());
            let after_restart = reopened.pin().unwrap();
            let saved_plan = after_restart.audio_assignment(route).unwrap().unwrap();
            assert_eq!(saved_plan.candidate.target_id, cpu);
            assert_ne!(saved_plan.plan_id().to_string(), receipt["planId"]);
            assert!(reopened.device_status(route).unwrap().running.is_empty());
            let after_restart_lease = after_restart.start_device(route, |id|
                devices::Resources::read(&hw::local_inventory(), id, None)).unwrap();
            drop(after_restart_lease);
            drop(after_restart);
            drop(reopened);
            assert_eq!(committed, fs::read(&index).unwrap());
            for path in ["/setup/status?summary=1", "/engine/capabilities"] {
                let read = call(&app, path, None, StatusCode::OK).await;
                let actual = &read["engine_capabilities"]["routes"][0];
                assert_eq!(actual["confirmedTargetId"], cpu);
                assert_eq!(actual["selectedReleaseId"], "one");
                assert_eq!(actual["session"], prepare["session"]);
                assert_eq!(actual["request"], prepare["request"]);
            }
            call(&app, "/engine/select", Some(&confirmation), StatusCode::OK).await;
            assert_eq!(committed, fs::read(&index).unwrap());
            let job = sessions.pin().unwrap();
            let lease = job.start_device(route, |id| devices::Resources::read(&hw::local_inventory(), id, None)).unwrap();
            lease.confirm(&cpu, package.generation()).unwrap();
            let read = call(&app, "/engine/capabilities", None, StatusCode::OK).await;
            let running = &read["engine_capabilities"]["routes"][0];
            assert_eq!(running["runningTargetId"], cpu);
            assert_eq!(running["runningReleaseId"], "one");
            assert!(running["pendingTargetId"].is_null());
            // First observed execution records the last working target.
            let committed = fs::read(&index).unwrap();
            let mut alternative = prepare.clone();
            alternative["targetId"] = json!(if backend == "auto" { cpu.clone() } else { target_id("auto", ()) });
            let unavailable = call(&app, "/engine/select", Some(&alternative), StatusCode::OK).await;
            assert_eq!(unavailable["reason"], "busy");
            assert_eq!(committed, fs::read(&index).unwrap());
            let busy = call(&app, "/engine/select", Some(&prepare), StatusCode::OK).await;
            assert_eq!(busy["reason"], "busy");
            assert!(busy["planId"].is_null());
            drop(lease);
            drop(job);
            let pending = call(&app, "/engine/select", Some(&alternative), StatusCode::OK).await;
            assert!(pending["planId"].is_string(), "{pending}");
            assert_eq!(committed, fs::read(&index).unwrap());
            assert_eq!(sessions.device_status(route).unwrap().requested.request.requested_target_id, target);
            let repl = sessions.pin().unwrap();
            let current = repl.start_device(route, |id| devices::Resources::read(&hw::local_inventory(), id, None)).unwrap();
            assert_eq!(current.assignment().plan_id().to_string(), receipt["planId"]);
            drop(current);
            drop(repl);
            let revision = sessions.request_device(devices::Request {
                route_id:route.into(), unit:"audio8".into(), requested_target_id:target_id("cuda", 1), automatic:false,
            }).unwrap();
            sessions.rollback_device(route, revision).unwrap();
            let restored = call(&app, "/engine/capabilities", None, StatusCode::OK).await;
            assert_eq!(restored["engine_capabilities"]["routes"][0]["requestedTargetId"], target);
            call(&app, "/engine/select", Some(&confirmation), StatusCode::CONFLICT).await;
            assert_eq!(fs::read_to_string(&active).unwrap(), legacy);
            assert!(state.downloads.snapshot().unwrap().queue.items.is_empty());
        }).await;
    }
}

#[tokio::test]
async fn matching_card_requires_the_same_compatible_build_and_unambiguous_target() {
    let first = target_id("cuda", 1);
    let second = target_id("cuda", 2);
    let auto = target_id("auto", ());
    let mut row = audio_route("gpu", &first, &first);
    row["targets"] = json!([
        {"targetId":first,"kind":"cuda","backend":"cuda","build":"cuda13","slot":0,"state":"ready"},
        {"targetId":second,"kind":"cuda","backend":"cuda","build":"cuda13","slot":1,"state":"ready"},
        {"targetId":auto,"kind":"auto","backend":"cuda","state":"ready"}
    ]);
    assert_eq!(resolve_card(&row, &second).unwrap().1["targetId"], second);
    row["plannedTargetId"] = json!(second);
    assert_eq!(resolve_card(&row, &auto).unwrap().1["targetId"], first);
    row["targets"][1]["build"] = json!("cuda12");
    assert_eq!(resolve_card(&row, &first).unwrap_err(), "target_conflict");
    row["targets"][1]["targetId"] = json!(first);
    assert_eq!(resolve_card(&row, &first).unwrap_err(), "target_conflict");
}

#[tokio::test]
async fn second_card_and_missing_card_never_select_the_first() {
    let root = tempfile::tempdir().unwrap();
    let state = AppState::new(root.path());
    fs::create_dir_all(&state.models_root).unwrap();
    let sessions = crate::model_storage::sessions(root.path());
    sessions.set_fixture(profiles::packages::fixture());
    let app = crate::build_router(state);
    let first = target_id("cuda", 1);
    let second = target_id("cuda", 2);
    let mut row = audio_route("gpu", &first, &first);
    row["targets"] = json!([
        {"targetId":first,"kind":"cuda","backend":"cuda","build":"cuda13","state":"ready"},
        {"targetId":second,"kind":"cuda","backend":"cuda","build":"cuda13","state":"blocked",
            "reason":"device_selection_unsupported"}
    ]);
    for reason in ["device_selection_unsupported", "target_missing"] {
        let body = json!({"mode":"plan","route_id":row["route_id"],"release_id":"one","targetId":second});
        let refused = TEST_ROUTES.scope(json!({"schema":1,"routes":[row]}),
            call(&app, "/engine/select", Some(&body), StatusCode::CONFLICT)).await;
        assert_eq!(refused, json!({"code":reason,"detail":reason}));
        assert!(sessions.requested_devices().unwrap().is_empty());
        row["targets"].as_array_mut().unwrap().pop();
    }
}
