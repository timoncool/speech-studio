use super::*;
use crate::components::packages::Snapshot;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use speech_setup::package_catalogue as pkg;
use std::io::{Cursor, Write};

const UNIT: &str = "audiocpp-cpu";

fn digest(data: &[u8]) -> String {
    Sha256::digest(data).iter().map(|b| format!("{b:02x}")).collect()
}

fn document() -> Value {
    let mut files = Vec::new();
    let mut releases = Vec::new();
    for (id, order, folder) in [
        ("legacy", 1, "audiocpp-cpu"),
        ("isolated", 2, "audiocpp-cpu/isolated"),
    ] {
        let program = "audiocpp_server.exe";
        let data = id.as_bytes();
        let mut writer = zip::ZipWriter::new(Cursor::new(Vec::new()));
        writer.start_file(program, zip::write::SimpleFileOptions::default()).unwrap();
        writer.write_all(data).unwrap();
        let archive = writer.finish().unwrap().into_inner();
        files.push(json!({
            "file_id":id, "role":"server", "root":"tools", "extract":"flat",
            "url":format!("https://example.invalid/{id}.zip"),
            "path":format!("{folder}/_server.zip"), "marker":format!("{folder}/{program}"),
            "bytes":archive.len(), "sha256":digest(&archive),
            "contents":[{"path":program, "role":"program", "bytes":data.len(), "sha256":digest(data)}]
        }));
        releases.push(json!({
            "release_id":id, "version":id, "order":order, "protocol":"audiocpp", "abi":"v1",
            "builds":[{"variant":"server", "os":"windows", "arch":"x86_64", "backend":"cpu",
                "roles":[{"role":"server", "file_id":id}], "needs":[]}]
        }));
    }
    json!({"format":1, "files":files, "units":[{
        "unit_id":UNIT, "kind":"engine", "family":"audio", "releases":releases,
        "label":{"en":"Audio","ru":"Аудио","zh":"音频","fr":"Audio","es":"Audio","pt":"Áudio"}
    }]})
}

#[test]
fn eng_asset_no_mat_grant_from_local_git_health_or_legacy_archive() {
    use acpp_server::{asset, Mode, ModelEntry};
    use std::path::Path;
    let entry = |git| ModelEntry::mat_tts_v3("mat", Path::new("package"), git);
    for git in ["9ffd5b1", "9ffd5b13", "9ffd5b1323ebfbccccf2d6382edb49c4cc5e1f5a", "31cb1a4a"] {
        assert!(entry(git).is_err());
    }
    let old = asset::legacy::SERVER_WIN_CPU;
    let model = entry("e0165cab").unwrap();
    let observed = asset::MatServer {
        url: old.url, archive: (old.size, old.sha256),
        os: "windows", arch: "x86_64", build: Build::Cpu, abi: "v1",
        program: (0, ""), ort: &[], version: "dev", git: "e0165cab",
        family: "mat_tts_v3", task: "tts", mode: Mode::Streaming,
        request_params: &["seed", "gender", "emotion", "style", "prev_text", "ref_mode"],
    };
    let health = json!({"status":"ok","git":"e0165cab","version":"dev"});
    assert!(observed.verify_speech(&model, &health).is_err());
    assert!(!crate::components::capabilities::audio_specs().iter().any(|spec| spec.1 == model.family));
}

#[test]
fn eng_asset_truncated_zip_does_not_match_catalogue() {
    let mut doc = document();
    let mut writer = zip::ZipWriter::new(Cursor::new(Vec::new()));
    writer.start_file("audiocpp_server.exe", zip::write::SimpleFileOptions::default()).unwrap();
    writer.write_all(b"legacy").unwrap();
    let mut archive = writer.finish().unwrap().into_inner();
    doc["files"][0]["sha256"] = json!(digest(&archive));
    let file: pkg::FileEntry = serde_json::from_value(doc["files"][0].clone()).unwrap();
    assert_eq!(archive.len() as u64, file.bytes);
    archive.truncate(archive.len() / 2);
    let mut measured = file.clone();
    measured.bytes = archive.len() as u64;
    measured.sha256 = digest(&archive);
    assert!(!file.same_execution(&measured));
}

#[test]
fn eng_asset_legacy_platform_abi_and_dependency_fallback() {
    legacy_server_rejects_unverified_platform_member_and_abi();
    unavailable_server_dependency_does_not_add_a_transfer_to_audio8();
}

#[test]
fn isolated_generation_cannot_borrow_the_legacy_adapter() {
    let doc = document();
    let catalogue = pkg::parse(&serde_json::to_vec(&doc).unwrap()).unwrap();
    let registry = Registry::new(Build::Cpu, catalogue.units());
    let ids = [UNIT.to_owned()];
    let snapshot = Snapshot::fixture(catalogue);
    let select = |pins| snapshot.resolve(Build::Cpu, &ids, &pins, [(UNIT.into(), "server".into())].into());
    let isolated = [(UNIT.into(), "isolated".into())].into();
    if std::env::var_os("SPEECH_STUDIO_AUDIOCPP_SERVER").is_some() {
        assert!(!registry.host.adapters.iter().any(|a| a.protocol == "audiocpp"));
        assert!(select(Default::default()).is_err());
        return;
    }
    let current = select(Default::default()).unwrap();
    assert_eq!(current.choices()[0].release_id, "legacy");
    assert_eq!(current.choices()[0].skipped[0].1.code, "layout_denied");
    assert_eq!(current.files().len(), 1);
    let file = &current.files()[0];
    assert_eq!(file.path, "audiocpp-cpu/_server.zip");
    assert_eq!(file.marker_bytes(), Some(b"legacy".len() as u64));
    assert_eq!(file.contents[0].sha256, digest(b"legacy"));
    assert_ne!(file.sha256, file.contents[0].sha256);
    assert_eq!(current.bytes(), doc["files"][0]["bytes"].as_u64().unwrap());
    let error = select(isolated).err().unwrap();
    assert_eq!(error.downcast_ref::<pkg::Error>().unwrap().code, "layout_denied");
    let pinned = select([(UNIT.into(), "legacy".into())].into()).unwrap();
    assert!(pinned.choices()[0].pinned);
    assert_eq!(pinned.files(), current.files());
}

#[test]
fn unavailable_server_dependency_does_not_add_a_transfer_to_audio8() {
    let source: Value = serde_json::from_str(include_str!(
        "../../../../../../distribution/components-src/audio.json"
    )).unwrap();
    let weights = source["files"].as_array().unwrap().iter().find(|f| f["file_id"] == "audio8-weights").unwrap();
    let mut audio = source["units"].as_array().unwrap().iter().find(|u| u["unit_id"] == "audio8").unwrap().clone();
    let mut dependent = audio["releases"][0].clone();
    let previous = dependent["release_id"].as_str().unwrap().to_owned();
    dependent["release_id"] = json!("requires-isolated");
    dependent["version"] = json!("requires-isolated");
    dependent["order"] = json!(2);
    dependent["builds"][0]["needs"] = json!([{"unit_id":UNIT, "release_id":"isolated", "abi":"v1"}]);
    audio["releases"].as_array_mut().unwrap().push(dependent);
    let mut doc = document();
    doc["files"].as_array_mut().unwrap().push(weights.clone());
    doc["units"].as_array_mut().unwrap().push(audio);
    let catalogue = pkg::parse(&serde_json::to_vec(&doc).unwrap()).unwrap();
    let registry = Registry::new(Build::Cpu, catalogue.units());
    let plan = catalogue.resolve_scoped(&registry.host, &["audio8".into()], &Default::default(),
        |index, unit| registry.accepts(index, unit)).unwrap();
    assert_eq!(plan.units.len(), 1);
    assert_eq!(plan.units[0].release_id, previous);
    assert_eq!(plan.units[0].skipped[0].cause.unit_id.as_deref(), Some(UNIT));
    assert_eq!(plan.units[0].skipped[0].cause.release_id.as_deref(), Some("isolated"));
    assert_eq!(plan.files.len(), 1);
    assert_eq!(plan.files[0].file_id, "audio8-weights");
    assert_eq!(plan.bytes, weights["bytes"].as_u64().unwrap());
}

#[test]
fn studio_container_pin_is_not_an_executable_pin() {
    let mut doc = document();
    let archive = &mut doc["files"][1];
    archive["url"] = json!("https://github.com/timoncool/audio.cpp/releases/download/server-31cb1a4a/audiocpp-server-win-cpu-x64.zip");
    archive["bytes"] = json!(20_170_525);
    archive["sha256"] = json!("8d9cc7e562f7a80d0fdaaf17c6e556f369ac066b9cf56377d77ece6b2a3cc44d");
    archive["contents"] = json!([]);
    assert_eq!(pkg::parse(&serde_json::to_vec(&doc).unwrap()).unwrap_err().code, "missing_contents");
}

#[test]
fn legacy_catalogue_does_not_grant_unobserved_model_capabilities() {
    use crate::components::capabilities;
    use crate::engines::acpp;
    let specs = capabilities::audio_specs();
    for unverified in ["neutts_mini", "voxtream3", "zonos3_small"] {
        assert!(!specs.iter().any(|&(id, family, _, _)| id == unverified || family == unverified));
    }
    let root = tempfile::tempdir().unwrap();
    let path = speech_engines::voxcpm::gguf(root.path());
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, b"GGUFmodel").unwrap();
    let models = speech_engines::acpp::server_models(root.path(), None, None);
    let entry = models.iter().find(|entry| entry.id == acpp::VOXCPM2).unwrap();
    assert!(entry.load_options.is_empty());
    assert!(entry.session_options.is_empty());
    assert!(entry.default_request_options.is_empty());
    let route = capabilities::route("audio.cpp", &entry.family, &entry.id, &entry.task, entry.mode, true);
    assert_eq!(route["usable"], false);
    assert_eq!(route["session_params"], json!([]));
    assert_eq!(route["request_params"], json!([]));
}

#[test]
fn legacy_server_rejects_unverified_platform_member_and_abi() {
    let mut registry = Registry::new(Build::Cpu, &[]);
    registry.host.adapters.clear();
    registry.owners.clear();
    let asset = release_acpp::descriptor(&registry.host, Build::Cpu).unwrap();
    release_acpp::register(&mut registry, Build::Cpu, asset);
    for (pointer, value, cause) in [
        ("/units/0/releases/0/builds/0/arch", "aarch64", "arch_unavailable"),
        ("/files/0/contents/0/path", "other/audiocpp_server.exe", "layout_denied"),
        ("/units/0/releases/0/abi", "unknown", "unsupported_abi"),
        ("/units/0/releases/0/protocol", "unknown", "unsupported_protocol"),
    ] {
        let mut doc = document();
        *doc.pointer_mut(pointer).unwrap() = json!(value);
        let catalogue = pkg::parse(&serde_json::to_vec(&doc).unwrap()).unwrap();
        let err = catalogue.resolve_exact(&registry.host, &[UNIT.into()],
            &[(UNIT.into(), "legacy".into())].into()).unwrap_err();
        assert_eq!(err.code, cause);
        assert_eq!(err.release_id.as_deref(), Some("legacy"));
    }
}
