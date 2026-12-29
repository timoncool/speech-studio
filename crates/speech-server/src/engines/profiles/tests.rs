use super::*;
use crate::engines::acpp;
use acpp_server::{ModelEntry, Mode};
use std::path::Path;

fn audio8(backend: &str) -> Value {
    let entry = ModelEntry::audio8_tts(acpp::AUDIO8, Path::new("private"));
    let mut row = json!({
        "engine":"audio.cpp", "family":entry.family, "model":entry.id, "mode":entry.mode, "task":entry.task,
        "planned_backend":backend, "backend":backend, "installed":true, "available":true,
        "running":true, "usable":true, "selected":false, "actual_device":0,
        "session_params":["incremental_streaming"], "request_params":["stream_chunk_frames","seed"],
    });
    describe(std::slice::from_mut(&mut row));
    row
}

fn select(row: &Value) -> ProfileSelection {
    serde_json::from_value(json!({"route_id":row["route_id"]})).unwrap()
}

#[test]
fn selection_round_trips_without_probe_data() {
    let row = audio8("cpu");
    assert_eq!(row["identity_reason"], "identity_unknown");
    let body = json!({"route_id":row["route_id"],"targetId":"card-a",
        "session":{"incremental_streaming":false},"request":{"seed":u64::MAX}});
    let choice: ProfileSelection = serde_json::from_value(body.clone()).unwrap();
    assert_eq!(serde_json::to_value(choice).unwrap(), body);
    let legacy = select(&row);
    assert_eq!(serde_json::to_value(legacy).unwrap(),
        json!({"route_id":row["route_id"],"session":{},"request":{}}));
}

#[test]
fn recomputed_address_cannot_register_an_executor() {
    for (key, value) in [("model", json!("other")), ("mode", json!(Mode::Offline)),
        ("task", json!("asr")), ("family", json!("gigaam_asr"))] {
        let mut row = audio8("cpu");
        row[key] = value;
        describe(std::slice::from_mut(&mut row));
        assert_eq!(row["selection_reason"], "unsupported_mode");
        assert_eq!(row["profile_params"], json!({"session":{},"request":{}}));
    }
    assert_eq!(audio8("unknown")["selectable"], false);
}

#[test]
fn automatic_policy_pins_the_planned_card_until_reselection() {
    let mut row = audio8("cuda");
    row["targets"] = json!([
        {"targetId":"auto","kind":"auto","backend":"cuda","state":"ready"},
        {"targetId":"a","kind":"cuda","backend":"cuda","state":"ready"},
        {"targetId":"b","kind":"cuda","backend":"cuda","state":"ready"}
    ]);
    row["requestedTargetId"] = json!("auto");
    row["plannedTargetId"] = json!("a");
    row["revision"] = json!("first");
    describe(std::slice::from_mut(&mut row));
    assert_eq!(row["selectable"], true);
    let mut choice = select(&row);
    choice.target_id = Some("auto".into());
    let saved = resolve(&[row.clone()], &choice, None).unwrap();
    for (key, value, reason) in [
        ("revision", json!("next"), "generation_changed"),
        ("plannedTargetId", json!("b"), "generation_changed"),
        ("runningTargetId", json!("b"), "target_conflict"),
        ("plannedTargetId", Value::Null, "target_missing"),
    ] {
        let mut pending = row.clone();
        pending[key] = value;
        assert_eq!(resolve(&[pending], &choice, Some(&saved)), Err(reason));
    }
    let mut blocked = row.clone();
    blocked["targets"][1]["state"] = json!("blocked");
    describe(std::slice::from_mut(&mut blocked));
    assert_eq!(blocked["selection_reason"], "target_conflict");
    assert_eq!(resolve(&[row], &choice, Some(&saved)), Ok(saved));
}

#[test]
fn address_is_exact_and_unique() {
    let cpu = audio8("cpu");
    let gpu = audio8("cuda");
    let choice = select(&cpu);
    assert_ne!(cpu["route_id"], gpu["route_id"]);
    assert_eq!(resolve(&[gpu.clone()], &choice, None), Err("route_missing"));
    assert!(resolve(&[gpu, cpu.clone()], &choice, None).is_ok());
    assert_eq!(resolve(&[cpu.clone(), cpu.clone()], &choice, None), Err("ambiguous_route"));
    for key in ["task", "engine", "family", "mode", "model", "planned_backend"] {
        let mut changed = cpu.clone();
        changed[key] = json!("other");
        assert_eq!(resolve(&[changed], &choice, None), Err("route_changed"));
    }
    let mut changed = cpu.clone();
    changed["backend"] = json!("cuda");
    assert_eq!(resolve(&[changed], &choice, None), Err("backend_conflict"));
    assert!(!cpu.to_string().contains("private"));
}

#[test]
fn cold_selection_needs_final_probe() {
    let live = audio8("cpu");
    let choice = select(&live);
    let mut cold = live.clone();
    cold["backend"] = Value::Null;
    cold["actual_device"] = Value::Null;
    cold["running"] = false.into();
    cold["usable"] = false.into();
    cold["reason"] = "not_running".into();
    describe(std::slice::from_mut(&mut cold));
    assert_eq!(cold["selectable"], true);
    assert_eq!(cold["profile_params"]["request"], json!({}));
    let saved = resolve(&[cold.clone()], &choice, None).unwrap();
    assert_eq!(resolve(&[cold.clone()], &choice, Some(&saved)), Err("not_running"));
    cold["reason"] = Value::Null;
    assert_eq!(resolve(&[cold.clone()], &choice, Some(&saved)), Err("probe_required"));
    cold["schema"] = json!(99);
    assert_eq!(resolve(&[cold], &choice, None), Err("unknown_schema"));
    assert!(resolve(&[live], &choice, Some(&saved)).is_ok());
}

#[test]
fn installation_and_device_are_pinned_separately_from_address() {
    let mut row = audio8("cpu");
    row["files"] = json!([{"role":"codec","identity":"first"}]);
    let choice = select(&row);
    let saved = resolve(&[row.clone()], &choice, None).unwrap();
    for key in ["release_id","protocol","abi","generation","actual_device","requested_backend","files"] {
        let mut changed = row.clone();
        changed[key] = json!("replacement");
        assert_eq!(resolve(&[changed], &choice, Some(&saved)), Err("generation_changed"));
    }
    row["files"][0]["role"] = json!("model");
    assert_eq!(resolve(&[row], &choice, Some(&saved)), Err("generation_changed"));
}

#[test]
fn audio8_scopes_and_values_are_closed() {
    let mut row = audio8("cpu");
    let mut choice: ProfileSelection = serde_json::from_value(json!({
        "route_id":row["route_id"], "session":{"incremental_streaming":true},
        "request":{"stream_chunk_frames":8,"seed":42}
    })).unwrap();
    let saved = resolve(&[row.clone()], &choice, None).unwrap();
    for (session, name, value, reason) in [
        (true,"seed",Parameter::Integer(1),"unknown_session_parameter"),
        (false,"incremental_streaming",Parameter::Flag(true),"unknown_request_parameter"),
        (true,"incremental_streaming",Parameter::Integer(1),"invalid_parameter"),
        (false,"stream_chunk_frames",Parameter::Integer(9),"invalid_parameter"),
        (false,"seed",Parameter::Flag(false),"invalid_parameter"),
    ] {
        let mut invalid = choice.clone();
        let fields = if session { &mut invalid.session } else { &mut invalid.request };
        fields.insert(name.into(), value);
        assert_eq!(resolve(&[row.clone()], &invalid, None), Err(reason));
    }
    for invalid in [json!({"path":"private"}), json!({"request":{"seed":-1}}),
        json!({"request":{"seed":1.5}}), json!({"session":{"override":{}}})] {
        let mut body = invalid;
        body["route_id"] = row["route_id"].clone();
        assert!(serde_json::from_value::<ProfileSelection>(body).is_err());
    }
    row["request_params"] = json!([]);
    assert_eq!(resolve(&[row.clone()], &choice, Some(&saved)), Err("unknown_request_parameter"));
    choice.resource = Some("private".into());
    assert_eq!(resolve(&[row], &choice, None), Err("resource_unverified"));
}

#[test]
fn gigaam_context_only_for_live_mode() {
    let mut row = audio8("cpu");
    row["model"] = json!(acpp::live_id(acpp::GIGAAM).unwrap());
    row["family"] = json!("gigaam_asr");
    row["task"] = json!("asr");
    row["session_params"] = json!(["gigaam_asr.future_context_ms"]);
    row["request_params"] = json!(["return_timestamps"]);
    describe(std::slice::from_mut(&mut row));
    let mut choice = select(&row);
    choice.session.insert("gigaam_asr.future_context_ms".into(), Parameter::Integer(320));
    assert!(resolve(&[row.clone()], &choice, None).is_ok());
    row["model"] = json!(acpp::GIGAAM);
    row["mode"] = json!(Mode::Offline);
    describe(std::slice::from_mut(&mut row));
    choice.route_id = select(&row).route_id;
    assert_eq!(resolve(&[row], &choice, None), Err("unknown_session_parameter"));
}

#[test]
fn target_change_cannot_replace_prior_selection() {
    let mut row = audio8("cuda");
    let mut choice = select(&row);
    choice.target_id = Some("card-b".into());
    assert_eq!(resolve(&[row.clone()], &choice, None), Err("target_missing"));
    row["targets"] = json!([
        {"targetId":"card-a","backend":"cuda","state":"ready"},
        {"targetId":"card-b","backend":"cuda","state":"ready"}
    ]);
    let saved = resolve(&[row.clone()], &choice, None).unwrap();
    let mut pending = row.clone();
    pending["targets"][1]["targetId"] = json!("card-c");
    assert_eq!(resolve(&[pending], &choice, Some(&saved)), Err("target_missing"));
    let mut other = choice.clone();
    other.target_id = Some("card-a".into());
    assert_eq!(resolve(&[row.clone()], &other, Some(&saved)), Err("generation_changed"));
    assert_eq!(resolve(&[row], &choice, Some(&saved)), Ok(saved));
}
