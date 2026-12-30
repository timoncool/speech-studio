use super::*;
use anyhow::{ensure, Context};
use dub_asr::{DIAR_MODEL_DIR, DIAR_MODEL_FILE};
use speech_setup::package_catalogue as pkg;

const SOURCE: &str = include_str!("../../../../../../distribution/components-src/analysis.json");
const RELEASE: &str = "4d2a8bc71f5c896ec40faa59732e6716295edaf2";

pub(super) fn register(registry: &mut Registry) {
    registry.register(Some("sortformer"), Kind::Model, "analysis", "nemotron-diar-v3", "onnx", "streaming",
        file("license", Root::Models, &format!("{DIAR_MODEL_DIR}/LICENSE"), Extract::None, &[]));
    registry.host.adapters.last_mut().unwrap().files.push(
        file("weights", Root::Models, &format!("{DIAR_MODEL_DIR}/{DIAR_MODEL_FILE}"), Extract::None, &[]));
}

impl Registry {
    pub(in crate::components) fn check_diar(&self, plan: &pkg::Plan<'_>) -> anyhow::Result<()> {
        let Some(unit) = plan.units.iter().find(|unit| unit.unit_id == "sortformer") else {
            return Ok(());
        };
        ensure!(unit.release_id == RELEASE, "pin_unverified");
        ensure!(unit.build.needs.is_empty(), "diar_unexpected_dependency");
        // The scoped resolver checks layout but both generations use the same filenames.
        static SOURCE_PINS: std::sync::OnceLock<Result<serde_json::Value, serde_json::Error>> = std::sync::OnceLock::new();
        let source = SOURCE_PINS.get_or_init(|| serde_json::from_str(SOURCE)).as_ref()
            .map_err(|e| anyhow::anyhow!("invalid Sortformer proofs: {e}"))?;
        let proofs = source["proofs"].as_array().context("missing_proof")?;
        for (role, id) in [("license", "sortformer-license"), ("weights", "sortformer-weights")] {
            ensure!(unit.build.roles.iter().any(|r| r.role == role && r.file_id == id), "layout_denied");
            let file = plan.files.iter().find(|f| f.file_id == id).context("missing_pin")?;
            let proof = proofs.iter().find(|p| p["file_id"] == id).context("missing_proof")?;
            ensure!(proof["bytes"] == file.bytes && proof["sha256"] == file.sha256
                && proof["marker"].as_str() == file.marker.as_deref(), "pin_mismatch");
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::components::packages::{Selection, Snapshot};
    use serde_json::{json, Value};

    fn document() -> Value {
        let mut doc: Value = serde_json::from_str(SOURCE).unwrap();
        doc.as_object_mut().unwrap().remove("proofs");
        doc.as_object_mut().unwrap().remove("bindings");
        doc.as_object_mut().unwrap().remove("extensions");
        doc["units"].as_array_mut().unwrap().retain(|unit| unit["unit_id"] == "sortformer");
        doc["files"].as_array_mut().unwrap().retain(|file| file["file_id"].as_str().unwrap().starts_with("sortformer-"));
        doc
    }

    fn parse(doc: &Value) -> pkg::Catalogue {
        pkg::parse(&serde_json::to_vec(doc).unwrap()).unwrap()
    }

    fn resolve(snapshot: &Snapshot) -> Selection {
        snapshot.resolve(Build::Cpu, &["sortformer".into()], &Default::default(), Default::default()).unwrap()
    }

    #[test]
    fn layout_alone_accepts_equal_length_substitution_but_pin_does_not() {
        for role in ["license", "weights"] {
            let mut doc = document();
            let file = doc["files"].as_array_mut().unwrap().iter_mut().find(|f| f["role"] == role).unwrap();
            file["sha256"] = json!("a".repeat(64));
            let catalogue = parse(&doc);
            let registry = Registry::new(Build::Cpu, catalogue.units());
            let plan = catalogue.resolve(&registry.host, &["sortformer".into()]).unwrap();
            assert_eq!(plan.bytes, 400_509_316);
            assert_eq!(registry.check_diar(&plan).unwrap_err().to_string(), "pin_mismatch");
        }
    }

    #[test]
    fn candidate_is_not_a_replacement_for_the_running_snapshot() {
        let mut doc = document();
        let active = Snapshot::fixture(parse(&doc));
        let before = resolve(&active);
        assert_eq!(before.choices().len(), 1);
        assert_eq!(before.choices()[0].release_id, RELEASE);
        assert_eq!(before.choices()[0].variant, "streaming");
        assert_eq!(before.bytes(), 400_509_316);
        assert_eq!(before.files().len(), 2);
        assert_eq!(before.files()[0].path, "nemotron-diar/LICENSE");
        assert_eq!(before.files()[1].path, "nemotron-diar/nemotron3_diar_v3.onnx");

        let weights = doc["files"].as_array_mut().unwrap().iter_mut().find(|f| f["role"] == "weights").unwrap();
        weights["mirrors"] = json!(["https://example.org/diar.onnx"]);
        let mirrored = parse(&doc);
        let registry = Registry::new(Build::Cpu, mirrored.units());
        let ids = ["sortformer".into()];
        let original = mirrored.resolve(&registry.host, &ids).unwrap();
        registry.check_diar(&original).unwrap();
        assert!(before.same_execution(&resolve(&Snapshot::fixture(parse(&doc)))));

        let candidate = "6dc29320cd91b7f89552bd27cf2042faebc65f70";
        doc["units"][0]["releases"][0]["release_id"] = json!(candidate);
        let weights = doc["files"].as_array_mut().unwrap().iter_mut().find(|f| f["role"] == "weights").unwrap();
        weights["url"] = json!(weights["url"].as_str().unwrap().replace(RELEASE, candidate));
        weights["bytes"] = json!(402_167_515);
        weights["sha256"] = json!("c32d6056f1ca52bdd50a74e1e7c66d91e5147bc29f19ffa4c39cbe5452397d15");
        let next = parse(&doc);
        let plan = next.resolve(&registry.host, &ids).unwrap();
        assert_eq!(plan.bytes, 402_170_175);
        assert_eq!(registry.check_diar(&plan).unwrap_err().to_string(), "pin_unverified");
        assert!(!original.same_execution(&plan));
        let restored = parse(&document());
        let rollback = restored.resolve(&registry.host, &ids).unwrap();
        registry.check_diar(&rollback).unwrap();
        assert!(original.same_execution(&rollback));
        assert!(before.same_execution(&resolve(&active)));
    }

    #[test]
    fn scoped_host_rejects_other_protocol_grid_role_and_model() {
        for (pointer, value, code) in [
            ("/units/0/releases/0/protocol", "parakeet-tdt-v3", "unsupported_protocol"),
            ("/units/0/releases/0/abi", "onnx-40ms", "unsupported_abi"),
            ("/files/1/path", "nemotron-diar/other.onnx", "layout_denied"),
            ("/files/1/role", "vocab", "layout_denied"),
        ] {
            let mut doc = document();
            *doc.pointer_mut(pointer).unwrap() = json!(value);
            if pointer.ends_with("/path") {
                doc["files"][1]["marker"] = json!(value);
            }
            if pointer.ends_with("/role") {
                doc["units"][0]["releases"][0]["builds"][0]["roles"][1]["role"] = json!(value);
            }
            let snapshot = Snapshot::fixture(parse(&doc));
            let err = snapshot.resolve(Build::Cpu, &["sortformer".into()], &Default::default(), Default::default())
                .err().expect("incompatible diarization");
            assert_eq!(err.downcast_ref::<pkg::Error>().unwrap().code, code);
        }
    }
}
