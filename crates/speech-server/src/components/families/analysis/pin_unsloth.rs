use crate::components::packages::Selection;
use crate::engines::models::GEMMA;
use anyhow::{ensure, Result};
use speech_setup::package_catalogue::{Extract, Root};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

impl Selection {
    /// Before transfer, duplicate destinations reference the first incoming object.
    /// Publication must verify the staged source again before copying it.
    pub(crate) fn unsloth_sources(
        &self, data: &Path, models: &Path, key: &str, selected: &BTreeMap<String, String>,
    ) -> Result<BTreeMap<String, PathBuf>> {
        let mut sources = BTreeMap::new();
        let mut objects = BTreeMap::new();
        let projectors = GEMMA.iter().filter(|model| matches!(model.quant, "q5_0" | "q6_k" | "q8_0"));
        for (choice, build) in self.choices().iter().zip(self.builds()) {
            let Some(model) = projectors.clone().find(|model| model.projector == choice.unit_id) else {
                continue;
            };
            let [role] = build.roles.as_slice() else { anyhow::bail!("layout_denied") };
            let file = self.files().iter().find(|file| file.file_id == role.file_id)
                .ok_or_else(|| anyhow::anyhow!("missing_pin"))?;
            ensure!(choice.protocol == "gemma4-12b-mmproj" && choice.abi == model.abi
                && choice.variant == model.quant && file.role == "mmproj" && file.root == Root::Models
                && file.extract == Extract::None && file.path == model.mmproj, "layout_denied");
            let destination = file.root.destination(&file.path);
            let identity = (file.bytes, &file.sha256);
            if let Some(path) = objects.get(&identity) {
                sources.insert(destination, PathBuf::clone(path));
                continue;
            }
            let mut found = None;
            for peer in projectors.clone() {
                let relative = Root::Models.destination(peer.mmproj);
                let path = match selected.get(peer.projector) {
                    Some(generation) => {
                        ensure!(generation.len() == 64 && generation.bytes().all(|b| b.is_ascii_hexdigit()),
                            "invalid_generation");
                        speech_setup::MoveWriter::generation_source(data, &data.join("models"),
                            &format!("models/.speech-generations/{generation}/{relative}"))?
                    }
                    None => speech_setup::MoveWriter::generation_source(data, models, &relative)?,
                };
                if path.try_exists()? && path.metadata()?.len() == file.bytes
                    && speech_setup::sha256_file(&path, &|| false)?.as_ref() == Some(&file.sha256)
                {
                    found = Some(path);
                    break;
                }
            }
            if let Some(path) = found {
                sources.insert(destination, path.clone());
                objects.insert(identity, path);
            } else {
                ensure!(key.len() == 64 && key.bytes().all(|b| b.is_ascii_hexdigit()), "invalid_generation");
                let incoming = Self::incoming(data, models, key);
                let path = speech_setup::MoveWriter::generation_source(data, models,
                    &format!("{incoming}{destination}"))?;
                objects.insert(identity, path);
            }
        }
        Ok(sources)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::components::{families::Registry, packages::Snapshot};
    use acpp_server::asset::Build;
    use serde_json::{json, Value};
    use speech_setup::package_catalogue as pkg;

    const OLD: &str = "d997c805aafe035a8024f961c6e1afd6b30d79a5";
    const NEXT: &str = "fc034cfff751157913579611efad8462ac1be606";

    fn source() -> Value {
        let doc: Value = serde_json::from_str(include_str!(
            "../../../../../../distribution/components-src/analysis.json"
        )).unwrap();
        json!({"format":doc["format"], "files":doc["files"], "units":doc["units"]})
    }

    fn parse(doc: &Value) -> pkg::Catalogue {
        pkg::parse(&serde_json::to_vec(doc).unwrap()).unwrap()
    }

    // Tiny/synthetic transport fixtures are deliberately not public proofs. Exercise
    // transfer planning directly *after* confirming that production refused the pin.
    fn transport_fixture(doc: &Value, ids: &[String]) -> Selection {
        let catalogue = parse(doc);
        let registry = Registry::new(Build::Cpu, catalogue.units());
        let plan = catalogue.resolve_scoped(&registry.host, ids, &BTreeMap::new(),
            |i, unit| registry.accepts(i, unit)).unwrap();
        Selection::from_plan(plan, [0; 32])
    }

    #[test]
    fn explicit_candidate_requires_compatible_abi_and_only_replaces_selected_weights() {
        let previous = Snapshot::fixture(parse(&source()));
        for (quant, bytes, hash) in [
            ("q5_0", 8413576000_u64, "32c554c7d1338a23837ae39b3db482213a4a642f96df3b2619f516a2375d16cd"),
            ("q6_k", 9786022720, "6f394336500bb5409bd68c31aa9d75097b5e6104f6cf30c82a09a7b64df41faf"),
            ("q8_0", 12669647680, "f20e7ff1be28c283eeeb18fc895733791c56a5851d5cd3fe9691b7f7d12afa72"),
        ] {
            let model = GEMMA.iter().find(|model| model.quant == quant).unwrap();
            let ids = [model.unit.to_owned(), model.projector.to_owned()];
            let resolve = |snapshot: &Snapshot, revision: &str| snapshot.resolve(Build::Cpu, &ids,
                &BTreeMap::from([(model.unit.to_owned(), revision.to_owned())]), BTreeMap::new());
            let before = resolve(&previous, OLD).unwrap();
            assert_eq!(resolve(&previous, NEXT).err().unwrap().to_string(), "missing_release");
            let mut doc = source();
            let file = doc["files"].as_array_mut().unwrap().iter_mut()
                .find(|file| file["path"] == model.weights).unwrap();
            assert_eq!(file["bytes"], bytes - 1440);
            file["bytes"] = json!(bytes);
            file["sha256"] = json!(hash);
            file["url"] = json!(file["url"].as_str().unwrap().replace(OLD, NEXT));
            let index = doc["units"].as_array().unwrap().iter()
                .position(|unit| unit["unit_id"] == model.unit).unwrap();
            let release = &mut doc["units"][index]["releases"][0];
            release["release_id"] = json!(NEXT);
            release["version"] = json!(&NEXT[..12]);
            release["order"] = json!(2);
            release["abi"] = json!("unverified-template");
            let denied = Snapshot::fixture(parse(&doc));
            assert!(resolve(&denied, NEXT).err().unwrap().to_string().starts_with("unsupported_abi"));
            assert!(before.same_execution(&resolve(&previous, OLD).unwrap()));

            // Only a synthetic compatible snapshot may exercise the positive path.
            doc["units"][index]["releases"][0]["abi"] = json!(model.abi);
            let candidate = Snapshot::fixture(parse(&doc));
            assert_eq!(resolve(&candidate, NEXT).err().unwrap().to_string(), "pin_unverified");
            let after = transport_fixture(&doc, &ids);
            assert_eq!(after.choices().len(), 2);
            assert_eq!(after.choices()[1].release_id, NEXT);
            assert_eq!(after.choices()[1].variant, quant);
            assert_eq!(after.files().len(), 2);
            assert_eq!(after.files().iter().find(|f| f.role == "mmproj"),
                before.files().iter().find(|f| f.role == "mmproj"));
            let dir = tempfile::tempdir().unwrap();
            let data = dir.path();
            let models = data.join("models");
            std::fs::create_dir(&models).unwrap();
            let key = uuid::Uuid::new_v4().simple().to_string().repeat(2);
            let transfer = after.staged_transfer(data, &models, &key).unwrap();
            assert_eq!(transfer.bytes(), bytes + 175115840);
            let local = models.join(model.mmproj);
            std::fs::create_dir_all(local.parent().unwrap()).unwrap();
            std::fs::write(&local, b"abc").unwrap();
            let projector = doc["files"].as_array_mut().unwrap().iter_mut()
                .find(|file| file["path"] == model.mmproj).unwrap();
            projector["bytes"] = json!(3);
            projector["sha256"] = json!(speech_setup::sha256_file(&local, &|| false).unwrap().unwrap());
            let fixture = Snapshot::fixture(parse(&doc));
            assert_eq!(resolve(&fixture, NEXT).err().unwrap().to_string(), "pin_mismatch");
            let vision = transport_fixture(&doc, &ids);
            let key = "a".repeat(64);
            let reused = vision.unsloth_sources(data, &models, &key, &BTreeMap::new()).unwrap();
            assert_eq!(reused[&format!("models/{}", model.mmproj)], local);
            let weights = vision.staged_missing(data, &models, &key, &reused).unwrap();
            assert_eq!(weights.bytes(), bytes);
            assert_eq!(weights.pins().len(), 1);
            assert_eq!(weights.pins()[0].sha256, hash);
            assert_eq!(weights.pins()[0].dest_rel, format!("models/.speech-incoming/{key}/models/{}", model.weights));
            assert!(before.same_execution(&resolve(&previous, OLD).unwrap()));
        }
    }

    #[test]
    fn one_object_restores_three_paths_only_after_size_and_digest_match() {
        let dir = tempfile::tempdir().unwrap();
        let data = dir.path();
        let models = data.join("models");
        let mut doc = source();
        let ids: Vec<String> = GEMMA[1..].iter().map(|model| model.projector.into()).collect();
        for file in doc["files"].as_array_mut().unwrap() {
            if GEMMA[1..].iter().any(|model| file["path"] == model.mmproj) {
                file["bytes"] = json!(3);
                file["sha256"] = json!("ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad");
            }
        }
        let snapshot = Snapshot::fixture(parse(&doc));
        assert_eq!(snapshot.resolve(Build::Cpu, &ids, &BTreeMap::new(), BTreeMap::new())
            .err().unwrap().to_string(), "pin_mismatch");
        let plan = transport_fixture(&doc, &ids);
        let key = "e".repeat(64);
        let path = models.join(GEMMA[2].mmproj);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(models.join("mmproj-F16.gguf"), b"abc").unwrap();
        let sources = || plan.unsloth_sources(data, &models, &key, &BTreeMap::new()).unwrap();
        assert_eq!(plan.staged_transfer(data, &models, &key).unwrap().bytes(), 9);
        for contents in [None, Some("ab"), Some("abd")] {
            if let Some(contents) = contents {
                std::fs::write(&path, contents).unwrap();
            }
            let reused = sources();
            assert_eq!(reused.len(), 2);
            let transfer = plan.staged_missing(data, &models, &key, &reused).unwrap();
            assert_eq!(transfer.pins().len(), 1);
            assert_eq!(transfer.bytes(), 3);
            assert!(reused.values().all(|source| source == &data.join(transfer.pins()[0].dest_rel)));
        }
        std::fs::write(&path, b"abc").unwrap();
        let reused = sources();
        assert_eq!(reused.len(), 3);
        for model in &GEMMA[1..] {
            assert_eq!(reused[&format!("models/{}", model.mmproj)], path);
        }
        assert_eq!(std::fs::read(path).unwrap(), b"abc");
    }

    #[test]
    fn vision_pins_the_matching_projector_but_text_does_not() {
        let catalogue = parse(&source());
        let registry = Registry::new(Build::Cpu, catalogue.units());
        for model in &GEMMA[1..] {
            let ids = [model.unit.to_owned(), model.projector.to_owned()];
            let text = catalogue.resolve(&registry.host, &ids[..1]).unwrap();
            assert_eq!(text.files.len(), 1);
            assert_eq!(text.files[0].path, model.weights);
            assert!(text.units[0].build.needs.is_empty());
            let vision = catalogue.resolve(&registry.host, &ids).unwrap();
            assert_eq!(vision.units.len(), 2);
            assert_eq!(vision.units[0].unit_id, model.projector);
            assert!(vision.units[0].pinned);
            assert_eq!(vision.units[1].build.needs[0].release_id, OLD);
            assert_eq!(vision.units[1].build.variant, model.quant);
            let projector = vision.files.iter().find(|file| file.role == "mmproj").unwrap();
            assert_eq!(projector.path, model.mmproj);
            assert_eq!(projector.bytes, 175115840);
            assert_eq!(projector.sha256, "91f086971e56d7a7d8d39e271873fccdb49541bd259d6e02c401a4f1cb7a219e");
        }
    }
}
