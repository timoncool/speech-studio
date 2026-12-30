use crate::components::packages::Snapshot;
use crate::engines::models::{gemma_paths, GEMMA};
use acpp_server::asset::Build;
use serde_json::{json, Value};
use std::fs;

fn catalogue() -> Value {
    let mut doc: Value = serde_json::from_str(include_str!(
        "../../../../../../distribution/components-src/analysis.json"
    )).unwrap();
    doc.as_object_mut().unwrap().remove("proofs");
    doc.as_object_mut().unwrap().remove("bindings");
    doc.as_object_mut().unwrap().remove("extensions");
    doc
}

#[test]
fn every_published_analysis_model_resolves_with_the_local_host() {
    let doc = catalogue();
    let snapshot = Snapshot::fixture(serde_json::from_value(doc).unwrap());
    let ids: Vec<_> = snapshot.units().unwrap().iter()
        .filter(|unit| unit.kind == speech_setup::package_catalogue::Kind::Model)
        .map(|unit| unit.unit_id.clone()).collect();
    let selection = snapshot.resolve(Build::Cpu, &ids, &Default::default(), Default::default()).unwrap();
    assert_eq!(selection.files().len(), 17);
    assert_eq!(selection.choices().len(), 15);
}

#[test]
fn wake_word_generation_stages_both_weights_and_vocabulary() {
    let tmp = tempfile::tempdir().unwrap();
    let snapshot = Snapshot::fixture(serde_json::from_value(catalogue()).unwrap());
    let selection = snapshot.resolve(Build::Cpu, &["wake-word".into()], &Default::default(), Default::default()).unwrap();
    let key = "e".repeat(64);
    let plan = selection.staged_transfer(tmp.path(), &tmp.path().join("models"), &key).unwrap();
    assert_eq!(plan.pins().len(), 2);
    for name in ["vocab.json", "model.int8.onnx"] {
        let dest = format!("models/.speech-incoming/{key}/models/wake-word/{name}");
        assert!(plan.pins().iter().any(|pin| pin.dest_rel == dest));
    }
    assert_eq!(plan.bytes(), selection.bytes());
}

#[test]
fn gate_rejects_foreign_protocol_abi_backend_role_and_marker() {
    for (field, value) in [
        ("/units/3/releases/0/protocol", "fbank"),
        ("/units/3/releases/0/abi", "fbank"),
        ("/units/3/releases/0/builds/0/backend", "cuda13"),
        ("/units/3/releases/0/builds/0/roles/0/role", "vocab"),
        ("/files/3/marker", "other.onnx"),
    ] {
        let mut doc = catalogue();
        *doc.pointer_mut(field).unwrap() = json!(value);
        if let Ok(doc) = serde_json::from_value(doc) {
            assert!(Snapshot::fixture(doc).resolve(Build::Cpu, &["voice-gate".into()],
                &Default::default(), Default::default()).is_err(), "{field}");
        }
    }
}

#[test]
fn text_uses_only_the_requested_weights_and_vision_uses_their_projector() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    for model in GEMMA {
        let weights = root.join(model.weights);
        fs::create_dir_all(weights.parent().unwrap()).unwrap();
        fs::write(weights.with_file_name("aaa.gguf"), b"other").unwrap();
        let selection = json!({"mt":model.quant});
        let consume = |vision| {
            let (gguf, projector) = gemma_paths(root, &selection, None, vision).unwrap();
            assert_eq!(gguf, weights);
            assert_eq!(projector, root.join(model.mmproj));
            if vision { fs::read(projector)?; }
            fs::read(gguf)
        };
        assert!(consume(false).is_err());
        fs::write(&weights, b"A").unwrap();
        assert_eq!(consume(false).unwrap(), b"A");
        assert!(consume(true).is_err());
        fs::write(root.join(model.mmproj), b"P").unwrap();
        for bytes in [b"B", b"A"] {
            fs::write(&weights, bytes).unwrap();
            assert_eq!(consume(true).unwrap(), bytes);
            assert_eq!(fs::read(root.join(model.mmproj)).unwrap(), b"P");
        }
    }
    assert!(gemma_paths(root, &json!({"mt":"../other"}), None, false).is_err());
}

#[test]
fn voice_print_tracks_bytes_and_schema_not_location() {
    let dir = tempfile::tempdir().unwrap();
    for name in ["a", "b"] {
        let root = dir.path().join(name);
        let path = crate::voice_gate::model_path(&root);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, b"A").unwrap();
        let hash = speech_setup::sha256_file(&path, &|| false).unwrap().unwrap();
        let owner = path.with_file_name("owner.json");
        let print = json!({"model":format!("waveform-16k-192:{hash}"), "speech_secs":2.0,
            "print":vec![0.1; crate::voice_gate::EMB_DIM]}).to_string();
        fs::write(&owner, &print).unwrap();
        assert!(crate::voice_gate::enrolled(&root));
        fs::write(&path, b"B").unwrap();
        assert!(crate::voice_gate::stale(&root));
        assert_eq!(fs::read_to_string(&owner).unwrap(), print);
        fs::write(&path, b"A").unwrap();
        assert!(crate::voice_gate::enrolled(&root));
        fs::write(&owner, print.replace("waveform", "fbank")).unwrap();
        assert!(crate::voice_gate::stale(&root));
    }
}
