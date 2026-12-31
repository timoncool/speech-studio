use super::*;
use crate::app::component_sessions::{Action, Plan, Request, Sessions};
use crate::components::{packages::Snapshot, Build};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{fs, path::Path, sync::Arc};

fn audio() -> Value {
    let mut source: Value = serde_json::from_str(include_str!(
        "../../../../../distribution/components-src/audio.json"
    )).unwrap();
    for key in ["proofs", "bindings", "extensions"] {
        source.as_object_mut().unwrap().remove(key).unwrap();
    }
    source
}

fn parse(doc: &Value) -> pkg::Catalogue {
    pkg::parse(&serde_json::to_vec(doc).unwrap()).unwrap()
}

#[test]
fn next_preserves_amphionlive_9b_fp8_and_roles() {
    let mut doc = audio();
    let before = parse(&doc);
    let unit = before.units().iter().find(|u| u.unit_id == UNIT).unwrap();
    assert_eq!(unit.family, "audio");
    let [release] = unit.releases.as_slice() else { panic!("expected one reviewed revision") };
    assert!(release.withdrawn && release.builds.is_empty());
    let reason: Value = serde_json::from_str(release.reason.as_ref().unwrap()).unwrap();
    assert_eq!(reason["thinker"], "9f3dcbe79c1cc92c7c68e1ccd0268589b9a24a05");
    assert_eq!(reason["thinker"], release.release_id);
    assert_eq!(reason["perception"], "ea30d66debe3740a08b573244286791d423d6b3e");
    assert_eq!(reason["talker"], "b7f7b77eeeef144090e1f2af59a219a538d3e6e2");
    assert_eq!(reason["frontend_contract"], "v5.1");
    assert_eq!(reason["safetensors_bytes"], 19_156_483_720u64);
    for field in ["files", "total_bytes", "nvidia_terms", "voice_ref", "voice_rights"] {
        assert!(reason.get(field).unwrap().is_null());
    }
    let files = doc["files"].clone();
    let engines = doc["units"].as_array_mut().unwrap();
    if !engines.iter().any(|u| u["releases"][0]["protocol"] == "audiocpp") {
        engines.push(json!({"unit_id":"audiocpp-cuda13","family":"audio","kind":"engine",
            "label":unit.label,"releases":[{"release_id":"old-test","version":"old-test",
            "protocol":"audiocpp","abi":"v1","order":1,"withdrawn":true,"builds":[]}]}));
    }
    let old = parse(&doc);
    let server = doc["units"].as_array_mut().unwrap().iter_mut()
        .find(|u| u["releases"][0]["protocol"] == "audiocpp").unwrap();
    server["releases"][0]["version"] = json!("next-test");
    server["releases"][0]["release_id"] = json!("next-test");
    let after = parse(&doc);
    assert_ne!(old, after);
    assert_eq!(after.units().iter().find(|u| u.unit_id == UNIT).unwrap(), unit);
    assert!(after.units().iter().any(|u| u.unit_id == "audio8"));
    assert_eq!(files, doc["files"]);
    let host = crate::components::families::Registry::new(Build::Cuda13, after.units()).host;
    assert_eq!(after.resolve(&host, &[UNIT.into()]).unwrap_err().code, "withdrawn");
    assert!(!speech_setup::manifest().iter().any(|c| c.id == UNIT));
}

fn digest(bytes: &[u8]) -> String {
    Sha256::digest(bytes).iter().map(|b| format!("{b:02x}")).collect()
}

fn fixture(folder: &Path, large: bool) -> Value {
    let mut files = Vec::new();
    let mut members = Vec::new();
    let mut roles = Vec::new();
    let mut add = |role: &str, name: &str, data: &[u8]| {
        let path = format!("amphionlive/{name}");
        let target = folder.join("models").join(&path);
        fs::create_dir_all(target.parent().unwrap()).unwrap();
        fs::write(target, data).unwrap();
        let bytes = if large && role == "thinker" { 1u64 << 60 } else { data.len() as u64 };
        let id = format!("fixture-{role}");
        files.push(json!({"file_id":id,"role":role,"root":"models","path":path,
            "url":format!("https://example.org/{name}"),"bytes":bytes,"sha256":digest(data),"extract":"none"}));
        roles.push(json!({"role":role,"file_id":id}));
    };
    for (role, path) in [("thinker","thinker/model.safetensors"),
        ("perception","perception/model.safetensors"), ("talker","talker/generator.safetensors"),
        ("frontend","frontend.json"), ("voice","voice.wav")]
    {
        add(role, path, role.as_bytes());
        members.push(json!({"path":path,"bytes":role.len(),"sha256":digest(role.as_bytes())}));
    }
    let descriptor = json!({"schema_version":1,"family":UNIT,"thinker_root":"thinker",
        "perception_root":"perception","talker_root":"talker","frontend_contract":"frontend.json",
        "voice_ref":"voice.wav","revisions":{"thinker":"t","perception":"p","talker":"a"},"files":members});
    add("bundle", "amphionlive.bundle.json", &serde_json::to_vec(&descriptor).unwrap());
    let pins: Vec<pkg::FileEntry> = serde_json::from_value(json!(files)).unwrap();
    let pins: &'static [_] = pins.leak();
    let versions = ["one", "two"];
    let approvals = versions.into_iter().map(|release| Approval {
        release, files: pins, revisions: ["t", "p", "a"], roots: ["thinker", "perception", "talker"],
    }).collect::<Vec<_>>();
    FIXTURES.with(|fixtures| fixtures.set(approvals.leak()));
    let releases = versions.iter().enumerate().map(|(i, id)| json!({
        "release_id":id,"version":id,"order":i+1,"protocol":UNIT,"abi":"v1",
        "builds":[{"variant":"fp8","backend":"cuda13","os":std::env::consts::OS,
            "arch":std::env::consts::ARCH,"roles":roles}]
    })).collect::<Vec<_>>();
    json!({"format":1,"files":files,"units":[{"unit_id":UNIT,"family":"audio","kind":"model",
        "label":{"en":"Test","ru":"Тест","zh":"测试","fr":"Essai","pt":"Teste","es":"Prueba"},
        "releases":releases}]})
}

fn plan(sessions: &Arc<Sessions>, release: &str, action: Action) -> Result<Plan> {
    sessions.prepare(Request { unit_id: UNIT.into(), release_id: release.into(), variant: "fp8".into(),
        digest: sessions.catalogue().digest(), action, offline: true })
}

#[test]
fn rejects_foreign_pins_contract_traversal_and_incomplete_layout() {
    let folder = tempfile::tempdir().unwrap();
    let doc = fixture(folder.path(), false);
    let sessions = Sessions::open(folder.path());
    let snapshot = Snapshot::fixture(parse(&doc));
    assert!(snapshot.resolve(Build::Cpu, &[UNIT.into()], &Default::default(), Default::default()).is_err());
    for (pointer, replacement) in [
        ("/files/0/url", json!("https://foreign.example/model")),
        ("/files/4/sha256", json!(digest(b"other voice"))),
        ("/files/5/sha256", json!(digest(b"other descriptor"))),
        ("/units/0/releases/0/abi", json!("v2")),
        ("/units/0/releases/0/release_id", json!("foreign")),
        ("/units/0/releases/0/builds/0/backend", json!("cpu")),
    ] {
        let mut changed = doc.clone();
        *changed.pointer_mut(pointer).unwrap() = replacement;
        sessions.set_fixture(Snapshot::fixture(parse(&changed)));
        assert!(plan(&sessions, "one", Action::Install).is_err(), "{pointer}");
    }
    let mut missing = doc.clone();
    missing["units"][0]["releases"][0]["builds"][0]["roles"].as_array_mut().unwrap().pop();
    sessions.set_fixture(Snapshot::fixture(parse(&missing)));
    assert!(plan(&sessions, "one", Action::Install).is_err());
    for path in ["../escape", "amphionlive/VOICE.wav"] {
        let mut changed = doc.clone();
        changed["files"][0]["path"] = json!(path);
        assert!(pkg::parse(&serde_json::to_vec(&changed).unwrap()).is_err());
    }
}

#[test]
fn disk_space_before_install() {
    let folder = tempfile::tempdir().unwrap();
    let profile = tempfile::tempdir().unwrap();
    let sessions = Sessions::open(profile.path());
    sessions.set_fixture(Snapshot::fixture(parse(&fixture(folder.path(), true))));
    let install = plan(&sessions, "one", Action::Install).unwrap();
    assert_eq!(install.transfer().unwrap().check_space().unwrap_err().code, "disk_space");
    assert!(install.status().unwrap().selected.is_none());
}

#[test]
fn atomic_retry_reuse_reopen_and_rollback() {
    let folder = tempfile::tempdir().unwrap();
    let profile = tempfile::tempdir().unwrap();
    let sessions = Sessions::open(profile.path());
    let doc = fixture(folder.path(), false);
    sessions.set_fixture(Snapshot::fixture(parse(&doc)));
    let first = plan(&sessions, "one", Action::Update).unwrap();
    assert_eq!(first.transfer().unwrap().pins().len(), 6);
    let voice = folder.path().join("models/amphionlive/voice.wav");
    fs::remove_file(&voice).unwrap();
    assert!(first.import_from_dir(folder.path()).is_err());
    fs::write(&voice, b"wrong").unwrap();
    assert!(first.import_from_dir(folder.path()).is_err());
    assert_eq!(first.local_bytes().unwrap(), 0);
    assert!(sessions.pin().unwrap().acquire(UNIT).is_err());
    fs::write(&voice, b"voice").unwrap();
    let reviewed = approvals();
    let wrong = Approval { release: "one", files: reviewed[0].files, revisions: ["t", "p", "wrong"],
        roots: reviewed[0].roots };
    FIXTURES.with(|fixtures| fixtures.set(vec![wrong].leak()));
    assert!(first.import_from_dir(folder.path()).is_err());
    FIXTURES.with(|fixtures| fixtures.set(reviewed));
    assert_eq!(first.local_bytes().unwrap(), 0);
    assert!(first.status().unwrap().selected.is_none());
    first.import_from_dir(folder.path()).unwrap();
    assert_eq!(first.status().unwrap().selected.as_deref(), Some(first.generation()));
    let second = plan(&sessions, "two", Action::Update).unwrap();
    assert_eq!(second.local_bytes().unwrap(), first.selection().bytes());
    fs::remove_file(&voice).unwrap();
    second.import_from_dir(folder.path()).unwrap();
    assert_ne!(first.generation(), second.generation());
    assert_eq!(second.status().unwrap().selected.as_deref(), Some(second.generation()));
    let sessions = Sessions::open(profile.path());
    sessions.set_fixture(Snapshot::fixture(parse(&doc)));
    let downloads = crate::app::Downloads::open(profile.path());
    let installed_voice = || sessions.pin().unwrap().acquire(UNIT).unwrap()
        .lookup("models/amphionlive/voice.wav").unwrap();
    let shared = installed_voice();
    plan(&sessions, "one", Action::Rollback).unwrap().execute(&downloads).unwrap();
    assert_eq!(shared, installed_voice());
    assert_eq!(fs::read(&shared).unwrap(), b"voice");
    plan(&sessions, "one", Action::Select).unwrap().execute(&downloads).unwrap();
    assert_eq!(sessions.pin().unwrap().acquire(UNIT).unwrap().generation(), first.generation());
    fs::write(&shared, b"wrong").unwrap();
    assert!(sessions.pin().unwrap().acquire(UNIT).is_err());
    assert!(plan(&sessions, "two", Action::Select).unwrap().execute(&downloads).is_err());
    fs::write(&voice, b"voice").unwrap();
    let repair = plan(&sessions, "one", Action::Repair).unwrap();
    assert_eq!(repair.transfer().unwrap().pins().len(), 1);
    repair.import_from_dir(folder.path()).unwrap();
    assert_eq!(sessions.pin().unwrap().acquire(UNIT).unwrap().generation(), first.generation());
}

#[test]
fn descriptor_rejects_revision_root_voice_and_member_substitution() {
    let folder = tempfile::tempdir().unwrap();
    fixture(folder.path(), false);
    let path = folder.path().join(DESCRIPTOR);
    let original: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    verify_descriptor("one", &path).unwrap();
    for (pointer, value) in [
        ("/schema_version", json!(0)),
        ("/revisions/perception", json!("wrong")),
        ("/thinker_root", json!("../thinker")),
        ("/talker_root", json!("perception")),
        ("/voice_ref", json!("frontend.json")),
        ("/frontend_contract", json!("voice.wav")),
        ("/files/0/path", json!("voice.wav")),
        ("/files/0/bytes", json!(123)),
    ] {
        let mut changed = original.clone();
        *changed.pointer_mut(pointer).unwrap() = value;
        fs::write(&path, serde_json::to_vec(&changed).unwrap()).unwrap();
        assert!(verify_descriptor("one", &path).is_err(), "{pointer}");
    }
}

#[test]
fn server_metadata_is_not_running_model_support() {
    let folder = tempfile::tempdir().unwrap();
    let profile = tempfile::tempdir().unwrap();
    let sessions = Sessions::open(profile.path());
    sessions.set_fixture(Snapshot::fixture(parse(&fixture(folder.path(), false))));
    plan(&sessions, "one", Action::Update).unwrap().import_from_dir(folder.path()).unwrap();
    let lease = sessions.pin().unwrap().acquire(UNIT).unwrap();
    let entry = lease.amphion_entry().unwrap();
    assert_eq!(entry.output_rate, Some(48_000));
    assert_eq!(entry.path, lease.lookup(DESCRIPTOR).unwrap());
    let mut config = crate::engines::acpp::config(profile.path(), vec![entry.clone()], Build::Cuda13);
    let old = json!({"data":[{"id":"audio8","params":[]}]});
    let new = json!({"data":[{"id":entry.id,"family":UNIT,"mode":"streaming","task":"s2s","params":[]}]});
    check_running(&entry, &config, &new).unwrap();
    config.exe = profile.path().join("next.exe");
    assert_eq!(check_running(&entry, &config, &old).unwrap_err().to_string(), "model_missing");
    check_running(&entry, &config, &new).unwrap();
    let mut spec = new.clone();
    spec["data"][0]["backend"] = json!("cuda");
    spec["data"][0]["output_rate"] = json!(48_000);
    check_running(&entry, &config, &spec).unwrap();
    for (field, value) in [
        ("output_rate", json!(24_000)),
        ("output_rate", json!("48000")),
        ("backend", json!("cpu")),
        ("family", json!("haru")),
        ("mode", json!("batch")),
        ("task", json!("tts")),
    ] {
        let mut incompatible = spec.clone();
        incompatible["data"][0][field] = value;
        assert_eq!(check_running(&entry, &config, &incompatible).unwrap_err().to_string(),
            "amphion_contract_mismatch", "{field}");
    }
    let mut stale = spec.clone();
    stale["data"][0]["id"] = json!("previous-generation");
    assert_eq!(check_running(&entry, &config, &stale).unwrap_err().to_string(), "model_missing");
    let duplicate = json!({"data":[new["data"][0], spec["data"][0]]});
    assert_eq!(check_running(&entry, &config, &duplicate).unwrap_err().to_string(),
        "amphion_contract_mismatch");
    config.models.push(entry.clone());
    assert!(check_running(&entry, &config, &spec).is_err());
    config.models.pop();
    config.models[0].session_options.insert("seed".into(), json!(0));
    assert!(check_running(&entry, &config, &new).is_err());
    assert_eq!(lease.amphion_entry().unwrap(), entry);
}

#[test]
fn signed_legacy_has_no_package_and_rejects_changed_bytes() {
    use crate::components::{tests::{TEST_JSON, TEST_KEYS, TEST_SIGNATURE}, verify_with_keys};
    let verified = verify_with_keys(TEST_JSON.as_bytes(), TEST_SIGNATURE.as_bytes(), TEST_KEYS).unwrap();
    assert!(verified.packages.is_none());
    let mut changed = TEST_JSON.as_bytes().to_vec();
    changed.push(b' ');
    assert!(verify_with_keys(&changed, TEST_SIGNATURE.as_bytes(), TEST_KEYS).is_err());
}
