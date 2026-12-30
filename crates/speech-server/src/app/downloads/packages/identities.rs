use super::*;
use sha2::{Digest, Sha256};

#[test]
fn shared_slot_keeps_provider_identity_through_switch_and_rollback() {
    let root = tempfile::tempdir().unwrap();
    let input = tempfile::tempdir().unwrap();
    let sessions = model_storage::sessions(root.path());
    let mut units = Vec::new();
    let mut files = Vec::new();
    let variant = "portable-q8_0";
    for id in ["alpha-voice", "beta-voice"] {
        let path = format!("modules/{id}/initial/audio8/{}", speech_engines::audio8::GGUF);
        let source = input.path().join("models").join(&path);
        std::fs::create_dir_all(source.parent().unwrap()).unwrap();
        std::fs::write(source, id).unwrap();
        files.push(json!({
            "file_id":id, "root":"models", "role":"weights", "extract":"none", "path":path,
            "url":format!("https://example.net/{id}"), "bytes":id.len(),
            "sha256":Sha256::digest(id.as_bytes()).iter().map(|b| format!("{b:02x}")).collect::<String>()
        }));
        units.push(json!({
            "unit_id":id, "kind":"model", "family":"audio",
            "label":{"en":id,"ru":id,"zh":id,"es":id,"pt":id,"fr":id},
            "releases":[{"release_id":"initial", "version":"initial", "order":1,
                "protocol":"audio8", "abi":"gguf", "builds":[{
                    "variant":variant, "backend":"cpu", "os":std::env::consts::OS,
                    "arch":std::env::consts::ARCH, "roles":[{"role":"weights","file_id":id}]
                }]}]
        }));
    }
    let doc = json!({"format":1, "units":units, "files":files});
    let catalogue = speech_setup::package_catalogue::parse(&serde_json::to_vec(&doc).unwrap()).unwrap();
    sessions.set_fixture(Snapshot::fixture(catalogue));
    let prepare = |id: &str, action| {
        sessions.prepare(Request {
            unit_id:id.into(), release_id:"initial".into(), variant:variant.into(),
            digest:sessions.catalogue().digest(), action, offline:true,
        }).unwrap()
    };
    prepare("alpha-voice", Action::Update).import_from_dir(input.path()).unwrap();
    let pinned = sessions.pin().unwrap();
    prepare("beta-voice", Action::Update).import_from_dir(input.path()).unwrap();
    let old = pinned.acquire("audio8").unwrap();
    let current = sessions.pin().unwrap().acquire("audio8").unwrap();
    let list = rows(root.path()).unwrap();
    assert_eq!(list.len(), 2);
    let alpha = json!({"unitId":"alpha-voice","releaseId":"initial","variant":variant});
    let beta = json!({"unitId":"beta-voice","releaseId":"initial","variant":variant});
    for row in &list {
        assert_eq!(row["selected"], beta);
        assert_eq!(row["previous"], alpha);
        let running = row["running"].as_array().unwrap();
        assert_eq!(running.len(), 2);
        assert!(running.contains(&alpha) && running.contains(&beta));
    }
    assert_eq!(list[0]["selectedReleaseId"], Value::Null);
    assert_eq!(list[0]["actions"], json!(["select","rollback"]));
    assert_eq!(list[1]["previousReleaseId"], Value::Null);
    assert_eq!(list[1]["actions"], json!(["hold"]));
    drop((old, current, pinned));
    prepare("alpha-voice", Action::Rollback).execute(&crate::app::Downloads::open(root.path())).unwrap();
    for row in rows(root.path()).unwrap() {
        assert_eq!(row["selected"], alpha);
        assert_eq!(row["previous"], beta);
        assert_eq!(row["running"], json!([]));
    }
}
