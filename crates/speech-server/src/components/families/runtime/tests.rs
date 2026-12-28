use super::*;
use crate::components::packages::Snapshot;
use crate::engines::models::sep_weights;
use serde_json::{json, Value};
use speech_setup::package_catalogue::parse;

fn packages() -> Value {
    let source: Value = serde_json::from_str(include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"), "/../../distribution/components-src/runtime.json"
    ))).unwrap();
    json!({"format":1,"files":source["files"],"units":source["units"]})
}

#[test]
fn published_weights_resolve_independently_on_each_backend() {
    let snapshot = Snapshot::fixture(parse(&serde_json::to_vec(&packages()).unwrap()).unwrap());
    for backend in [Build::Cpu, Build::Cuda12, Build::Cuda13, Build::Vulkan, Build::Metal] {
        for (quant, unit, path) in SEP_WEIGHTS {
            let plan = snapshot.resolve(backend, &[unit.into()], &Default::default(), Default::default()).unwrap();
            assert_eq!(plan.choices().len(), 1);
            assert_eq!(plan.choices()[0].variant, quant.to_ascii_lowercase());
            assert_eq!(plan.files().len(), 1);
            assert_eq!(plan.files()[0].path, path);
            assert_eq!(plan.files()[0].marker.as_deref(), Some(path));
        }
    }
}

#[test]
fn incompatible_weight_declarations_are_rejected_before_use() {
    for (pointer, value) in [
        ("/units/0/releases/0/abi", "other"),
        ("/units/0/releases/0/builds/0/backend", "cuda13"),
        ("/units/0/releases/0/builds/0/variant", "q5_0"),
        ("/files/0/marker", "other.gguf"),
        ("/files/0/path", "other.gguf"),
    ] {
        let mut doc = packages();
        *doc.pointer_mut(pointer).unwrap() = json!(value);
        if let Ok(catalogue) = parse(&serde_json::to_vec(&doc).unwrap()) {
            let snapshot = Snapshot::fixture(catalogue);
            assert!(snapshot.resolve(Build::Cpu, &["roformer".into()], &Default::default(),
                Default::default()).is_err(), "{pointer}");
        }
    }
}

#[test]
fn pinned_weights_override_only_the_requested_quant_and_fail_closed() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("Библиотека");
    std::fs::create_dir_all(root.join("bsroformer")).unwrap();
    let legacy = root.join(SEP_WEIGHTS[0].2);
    std::fs::write(&legacy, b"old").unwrap();
    let selection = json!({"sep":"Q5_0"});
    assert_eq!(sep_weights(&root, &selection, |_, _| Ok(None)).unwrap(), legacy);
    let managed = root.join("поколение").join(SEP_WEIGHTS[1].2);
    std::fs::create_dir_all(managed.parent().unwrap()).unwrap();
    std::fs::write(&managed, b"new").unwrap();
    let selected = sep_weights(&root, &selection, |unit, path| {
        assert_eq!(unit, "roformer-q5");
        assert_eq!(path, SEP_WEIGHTS[1].2);
        Ok(Some(managed.clone()))
    }).unwrap();
    assert_eq!(std::fs::read(selected).unwrap(), b"new");
    for cause in ["pin_mismatch", "job cancelled"] {
        let error = sep_weights(&root, &selection, |_, _| anyhow::bail!("{cause}")).unwrap_err();
        assert_eq!(error.to_string(), cause);
    }
    assert_eq!(std::fs::read(legacy).unwrap(), b"old");
}
