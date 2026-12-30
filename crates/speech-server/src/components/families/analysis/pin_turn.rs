use crate::components::packages::Snapshot;
use acpp_server::asset::Build;
use serde_json::Value;
use speech_setup::package_catalogue;

fn document() -> Value {
    let mut doc: Value = serde_json::from_str(include_str!(
        "../../../../../../distribution/components-src/analysis.json"
    )).unwrap();
    doc.as_object_mut().unwrap().remove("proofs");
    doc.as_object_mut().unwrap().remove("bindings");
    doc.as_object_mut().unwrap().remove("extensions");
    doc
}

fn snapshot(doc: &Value) -> Snapshot {
    Snapshot::fixture(package_catalogue::parse(&serde_json::to_vec(doc).unwrap()).unwrap())
}

#[test]
fn snapshot_transport_change_preserves_smart_turn_execution() {
    let old = document();
    let mut new = old.clone();
    let file = new["files"].as_array_mut().unwrap().iter_mut()
        .find(|file| file["file_id"] == "smart-turn-weights").unwrap();
    file["url"] = file["url"].as_str().unwrap()
        .replace("73ce4162f6cce370dd533c6782b772135c1b2a8e", "b0cc520b36ebcf0434a97184224a670677379895").into();
    let previous = snapshot(&old);
    let candidate = snapshot(&new);
    let resolve = |snapshot: &Snapshot| snapshot.resolve(Build::Cpu, &["smart-turn".into()],
        &Default::default(), Default::default()).unwrap();
    let before = resolve(&previous);
    let after = resolve(&candidate);
    assert!(before.same_execution(&after));
    assert_eq!(after.choices().len(), 1);
    assert_eq!(after.choices()[0].variant, "f32");
    assert_eq!(after.files().len(), 1);
    assert_eq!(after.bytes(), 32_014_304);
    assert_ne!(before.files()[0].url, after.files()[0].url);
    assert_eq!(after.files()[0].path, "smart-turn/smart-turn-v3.2-f32.gguf");
}
