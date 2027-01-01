use super::*;

#[test]
fn split_discovery_distinguishes_session_keys_from_request_options() {
    let entry = ModelEntry::nemotron_3_diar("diar", Path::new("nemotron.gguf"));
    let mut evidence = observed(&entry, json!([
        {"name":"speaker_threshold"},{"name":"nemotron_3_diar.weight_context_mb"},{"name":"latency_profile"}
    ]));
    evidence.models["data"][0]["session_params"] = json!([
        {"name":"latency_profile"},{"name":"pre_encode_block_frames"},{"name":"graph_arena_mb"},
        {"name":"speaker_threshold"},{"name":"unsupported"}
    ]);
    let (session, request) = parameters(&entry, &evidence).unwrap();
    assert_eq!(session, ["nemotron_3_diar.latency_profile", "nemotron_3_diar.pre_encode_block_frames",
        "nemotron_3_diar.graph_arena_mb"]);
    assert_eq!(request, ["speaker_threshold"]);
    evidence.models["data"][0]["session_params"] = json!([{"name":"latency_profile"},{"name":"latency_profile"}]);
    assert_eq!(parameters(&entry, &evidence), Err("unknown_schema"));
    evidence.models["data"][0]["session_params"] = json!("unknown");
    assert_eq!(parameters(&entry, &evidence), Err("unknown_schema"));
}

#[test]
fn inventory_matches_the_source_snapshot_not_the_host() {
    let root = tempfile::tempdir().unwrap();
    let library = root.path().join("models");
    std::fs::create_dir_all(&library).unwrap();
    let caps = collect(root.path(), &library, &json!({}));
    for (key, source) in [("audio_cpp_families", AUDIO), ("transcribe_cpp_variants", TRANSCRIBE)] {
        let ids = caps["inventory"][key].as_array().unwrap();
        assert!(!source.is_empty());
        assert_eq!(caps["inventory"][key], json!(source));
        assert_eq!(ids.iter().map(|id| id.as_str().unwrap()).collect::<std::collections::BTreeSet<_>>().len(), source.len());
    }
    assert!(AUDIO.contains(&"qwen_audio_jev"));
    for family in ["silero_vad", "voxlingua107", "tinyasr", "mat_tts_v3",  "sava"] {
        assert!(AUDIO.contains(&family), "{family}");
    }
    assert!(TRANSCRIBE.contains(&"Nemotron-3-Diarization"));
    let routes = caps["routes"].as_array().unwrap();
    assert!(!caps["routes"].to_string().contains("qwen_audio_jev"));
    for id in [acpp::ULTRA, acpp::live_id(acpp::ULTRA).unwrap()] {
        let found: Vec<_> = routes.iter().filter(|r| r["model"] == id).collect();
        assert_eq!(found.len(), 1, "{id}");
        assert_eq!(found[0]["engine"], "audio.cpp");
        assert_eq!(found[0]["family"], "parakeet_tdt");
    }
    for row in routes {
        assert!(!row["usable"].as_bool().unwrap());
        let reason = row["reason"].as_str().unwrap();
        if reason == "not_installed" {
            use crate::app::component_sessions::tinyasr;
            assert_eq!(row["engine"], "tinyasr");
            assert_eq!(row["family"], "tinyasr");
            assert_eq!(row["task"], "asr");
            let model = row["model"].as_str().unwrap();
            assert!(tinyasr::PACKS.iter().any(|pack| pack.0 == model), "{model}");
            let signed = crate::components::built_in();
            let units = signed.catalogue.packages.as_ref().unwrap().units();
            assert!(units.iter().any(|unit| unit.unit_id == model && unit.releases.iter().any(|release|
                !release.withdrawn && release.protocol == "tinyasr" && release.abi == "gguf"
                    && release.builds.iter().any(|build| build.variant == "q4_0"))), "{model}");
            assert_eq!(row["installed"], false);
            assert_eq!(row["running"], false);
            assert!(row["generation"].is_null());
        } else {
            assert!(["artifact_missing", "missing_release", "missing_contract", "package_not_selected", "abi_unknown", "unsupported_mode"].contains(&reason), "{reason}");
        }
        match row["engine"].as_str().unwrap() {
            "llama.cpp" => assert_eq!(row["family"], "gemma4-12b"),
            "audio.cpp" if reason == "artifact_missing" => assert!(AUDIO.contains(&row["family"].as_str().unwrap())),
            "audio.cpp" => {},
            other => assert_eq!(other, "tinyasr"),
        }
        if reason == "artifact_missing" {
            for key in ["backend", "abi", "protocol", "release_id"] {
                assert!(row.get(key).unwrap().is_null());
            }
        }
    }
    assert!(routes.iter().any(|r| r["model"] == "audio8" && r["needs_voice"] == true));
}

#[cfg(speech_profile = "tinyasr")]
#[test]
fn signed_catalogue_offers_tinyasr_without_a_local_installation() {
    use crate::app::component_sessions::tinyasr::{FILE_MODEL, FIRST_REVISION};
    let signed = crate::components::built_in();
    let units = signed.catalogue.packages.as_ref().unwrap().units();
    let unit = units.iter().find(|unit| unit.unit_id == FILE_MODEL).unwrap();
    assert!(unit.releases.iter().any(|release| !release.withdrawn
        && release.release_id == FIRST_REVISION && release.protocol == "tinyasr"));
    for row in tinyasr_routes(None, false) {
        assert_eq!(row["model"], FILE_MODEL);
        assert_eq!(row["reason"], "not_installed");
        assert_eq!(row["installed"], false);
        assert_eq!(row["running"], false);
        assert_eq!(row["usable"], false);
    }
}

fn observed(entry: &ModelEntry, params: Value) -> Observation {
    Observation {
        config: ServerConfig {
            exe: "private.exe".into(), data_dir: "private".into(), backend: Build::Cpu.backend(),
            device: 0, threads: 1, log: false, models: vec![entry.clone()],
        },
        health: json!({"backend":"cpu","status":"ok"}),
        models: json!({"data":[{"id":entry.id,"params":params}]}),
    }
}

fn reported(entry: &ModelEntry, observation: Check<&Observation>) -> Value {
    let mut row = route("audio.cpp", &entry.family, &entry.id, &entry.task, entry.mode, false);
    let result = inspect(&mut row, entry, Build::Cpu, observation);
    row["usable"] = result.is_ok().into();
    row["reason"] = json!(result.err());
    response(vec![row])["routes"][0].take()
}

#[test]
fn eng_remove_only_the_loaded_native_head_attests_ultra() {
    for (id, mode) in [(acpp::ULTRA, Mode::Offline), (acpp::live_id(acpp::ULTRA).unwrap(), Mode::Streaming)] {
        let entry = ModelEntry::parakeet_ultra(id, Path::new("private"), mode);
        let mut proof = observed(&entry, json!([]));
        proof.models["data"][0] = json!({"id":id,"params":[],"task":"asr","family":"parakeet_tdt",
            "mode":mode,"native_vad":true,"loaded":true});
        let verified = reported(&entry, Ok(&proof));
        assert_eq!(verified["native_vad"], true);
        assert_eq!(verified["usable"], true);
        for key in ["loaded", "native_vad", "family", "task", "mode"] {
            let saved = proof.models["data"][0][key].take();
            let rejected = reported(&entry, Ok(&proof));
            assert_eq!(rejected["usable"], false);
            assert!(rejected.get("native_vad").is_none());
            proof.models["data"][0][key] = saved;
        }
    }
}

#[test]
fn registered_audio8_only_exposes_allowed_names_by_scope() {
    let entry = ModelEntry::audio8_tts(acpp::AUDIO8, Path::new("private"));
    let mut current = observed(&entry, json!([
        {"name":"incremental_streaming"}, {"name":"stream_chunk_frames"},
        {"name":"private"}, {"name":"text_conditioning_mode"}
    ]));
    let row = reported(&entry, Ok(&current));
    assert_eq!(row["session_params"], json!(["incremental_streaming"]));
    assert_eq!(row["request_params"], json!(["stream_chunk_frames"]));
    assert_eq!(row["usable"], true);
    assert!(!row.to_string().contains("private"));
    current.config.models[0].default_request_options.insert("seed".into(), json!(3));
    assert_eq!(reported(&entry, Ok(&current)), row);
    current.config.models[0].session_options.insert("incremental_streaming".into(), json!(true));
    assert_eq!(reported(&entry, Ok(&current))["reason"], "generation_changed");
}

#[test]
fn qwen_request_does_not_become_a_session_setting() {
    let root = tempfile::tempdir().unwrap();
    let dir = qwen::dir(root.path());
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join(qwen::CODEC), []).unwrap();
    std::fs::write(qwen::talker(root.path(), "Q8_0", true).unwrap(), []).unwrap();
    let entry = qwen::server_model(root.path(), "Q8_0", false).unwrap();
    let current = observed(&entry, json!([
        {"name":"text_conditioning_mode"}, {"name":"qwen3_tts.perf_mode"}, {"name":"qwen3_tts.lora"}
    ]));
    let row = reported(&entry, Ok(&current));
    assert_eq!(row["session_params"], json!(["qwen3_tts.perf_mode"]));
    assert_eq!(row["request_params"], json!(["text_conditioning_mode"]));
}

#[test]
fn old_or_partial_server_is_not_live_proof() {
    let entry = ModelEntry::gigaam_asr_live(acpp::live_id(acpp::GIGAAM).unwrap(), Path::new("private"), None, 320);
    let mut current = observed(&entry, json!([]));
    assert_eq!(reported(&entry, Ok(&current))["reason"], "unsupported_mode");
    current.health["backend"] = json!("metal");
    assert_eq!(reported(&entry, Ok(&current))["reason"], "backend_conflict");
    current.health = json!({});
    assert_eq!(reported(&entry, Ok(&current))["reason"], "unknown_schema");
    current.health = json!({"backend":"cpu"});
    for (body, reason) in [
        (json!({"data":[]}), "model_missing"),
        (json!({"data":[{"id":entry.id}]}), "unknown_schema"),
        (json!({"schema":99,"data":[{"id":entry.id,"params":[]}]}), "unknown_schema"),
        (json!({"data":[{"id":entry.id,"params":[{}]}]}), "unknown_schema"),
    ] {
        current.models = body;
        let row = reported(&entry, Ok(&current));
        assert_eq!(row["reason"], reason);
        assert_eq!(row["usable"], false);
    }
    for reason in ["busy", "timeout", "not_running", "probe_failed", "incompatible_abi"] {
        let row = reported(&entry, Err(reason));
        assert_eq!(row["reason"], reason);
        assert_eq!(row["running"], false);
        assert_eq!(row["usable"], false);
    }
}
