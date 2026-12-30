use super::{file, Registry};
use anyhow::{ensure, Context, Result};
use crate::engines::models::GEMMA;
use speech_setup::package_catalogue as pkg;

const SOURCE: &str = include_str!("../../../../../../distribution/components-src/analysis.json");
const RELEASE: &str = "2b318d6ebebf093f50ca4376e858325f10703358";
const UNSLOTH_RELEASE: &str = "d997c805aafe035a8024f961c6e1afd6b30d79a5";

#[derive(serde::Deserialize)]
struct Proof<'a> {
    file_id: &'a str,
    marker: Option<&'a str>,
    bytes: u64,
    sha256: &'a str,
}

#[derive(serde::Deserialize)]
struct Source<'a> {
    #[serde(borrow)]
    proofs: Vec<Proof<'a>>,
}

static PINS: std::sync::OnceLock<Result<Source<'static>, serde_json::Error>> = std::sync::OnceLock::new();

pub(super) fn register(registry: &mut Registry) {
    for model in GEMMA {
        registry.register(Some(model.unit), pkg::Kind::Model, "analysis", "gemma4-12b", model.abi, model.quant,
            file("weights", pkg::Root::Models, model.weights, pkg::Extract::None, &[]));
        registry.register(Some(model.projector), pkg::Kind::Model, "analysis", "gemma4-12b-mmproj", model.abi, model.quant,
            file("mmproj", pkg::Root::Models, model.mmproj, pkg::Extract::None, &[]));
    }
}

impl Registry {
    pub(in crate::components) fn check_gemma(&self, plan: &pkg::Plan<'_>) -> Result<()> {
        for unit in &plan.units {
            let Some(model) = GEMMA.iter().find(|m| unit.unit_id == m.unit || unit.unit_id == m.projector)
                else { continue };
            let (release, optional) = match model.quant {
                "q4_0" => (RELEASE, false),
                "q5_0" | "q6_k" | "q8_0" => (UNSLOTH_RELEASE, true),
                _ => anyhow::bail!("pin_unverified"),
            };
            let (protocol, role, path) = if unit.unit_id == model.unit {
                // Resolution removes unrequested optional edges from text-only plans.
                let paired = plan.units.iter().any(|other| other.unit_id == model.projector);
                if paired || !optional {
                    ensure!(paired && matches!(unit.build.needs.as_slice(), [need]
                        if need.unit_id == model.projector && need.release_id == release
                            && need.abi == model.abi && need.optional == optional), "gemma_pair_required");
                } else {
                    ensure!(unit.build.needs.is_empty(), "gemma_pair_required");
                }
                ("gemma4-12b", "weights", model.weights)
            } else {
                ensure!(unit.build.needs.is_empty(), "gemma_unexpected_dependency");
                ("gemma4-12b-mmproj", "mmproj", model.mmproj)
            };
            ensure!(unit.kind == pkg::Kind::Model && unit.family == "analysis" && unit.protocol == protocol
                && unit.release_id == release && unit.abi == model.abi
                && unit.build.variant == model.quant, "pin_unverified");
            let [binding] = unit.build.roles.as_slice() else { anyhow::bail!("layout_denied") };
            let file = plan.files.iter().find(|f| f.file_id == binding.file_id).context("missing_pin")?;
            ensure!(binding.role == role && file.role == role && file.root == pkg::Root::Models && file.path == path
                && file.extract == pkg::Extract::None, "layout_denied");

            let source = PINS.get_or_init(|| serde_json::from_str(SOURCE)).as_ref()
                .map_err(|error| anyhow::anyhow!("invalid Gemma proofs: {error}"))?;
            let proof = source.proofs.iter().find(|proof| proof.marker == Some(path)
                && proof.file_id == file.file_id).context("missing_proof")?;
            ensure!(proof.bytes == file.bytes && proof.sha256 == file.sha256, "pin_mismatch");
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::components::packages::Snapshot;
    use acpp_server::asset::Build;
    use serde_json::{json, Value};

    fn document() -> Value {
        let mut source: Value = serde_json::from_str(SOURCE).unwrap();
        json!({"format":source["format"], "files":source["files"].take(), "units":source["units"].take()})
    }

    fn parse(doc: &Value) -> pkg::Catalogue {
        pkg::parse(&serde_json::to_vec(doc).unwrap()).unwrap()
    }

    #[test]
    fn gemma_alone_pins_both_files() {
        let catalogue = parse(&document());
        let model = &GEMMA[0];
        let ids = [model.unit.to_owned()];
        let registry = Registry::new(Build::Cpu, catalogue.units());
        let plan = catalogue.resolve(&registry.host, &ids).unwrap();
        registry.check_gemma(&plan).unwrap();
        assert_eq!(plan.files.len(), 2);
        assert_eq!(plan.bytes, 7_150_992_992);
        assert_eq!(plan.units[0].unit_id, model.projector);
        assert!(plan.units[0].pinned);
        assert_eq!(plan.units[1].unit_id, model.unit);
        assert!(plan.units.iter().all(|u| u.release_id == RELEASE && u.build.variant == "q4_0"));
        for path in [model.weights, model.mmproj] {
            assert!(plan.files.iter().any(|f| f.root == pkg::Root::Models && f.path == path));
        }
        let snapshot = Snapshot::fixture(catalogue);
        let selected = snapshot.resolve(Build::Cpu, &ids, &Default::default(), Default::default()).unwrap();
        assert_eq!(selected.bytes(), 7_150_992_992);
        assert_eq!(selected.files().len(), 2);
    }

    fn check(doc: &Value) -> Result<()> {
        check_units(doc, &["gemma".into()])
    }

    fn check_units(doc: &Value, ids: &[String]) -> Result<()> {
        let catalogue = parse(doc);
        let registry = Registry::new(Build::Cpu, catalogue.units());
        let plan = catalogue.resolve_scoped(&registry.host, ids, &Default::default(),
            |index, unit| registry.accepts(index, unit))?;
        registry.check_gemma(&plan)
    }

    #[test]
    fn approved_pairs_allow_text_standalone_projectors_and_mirrors() {
        let mut doc = document();
        for model in GEMMA {
            let ids = [model.unit.to_owned(), model.projector.to_owned()];
            check_units(&doc, &ids[..1]).unwrap();
            check_units(&doc, &ids[1..]).unwrap();
            for file in doc["files"].as_array_mut().unwrap() {
                if file["path"] == model.weights || file["path"] == model.mmproj {
                    file["url"] = json!(file["url"].as_str().unwrap().replace("huggingface.co", "hf-mirror.com"));
                }
            }
            check_units(&doc, &ids).unwrap();
        }
    }

    #[test]
    fn unsloth_requires_its_own_edge_even_with_identical_projector_bytes() {
        for model in &GEMMA[1..] {
            let peer = GEMMA[1..].iter().find(|peer| peer.quant != model.quant).unwrap();
            let ids = [model.unit.to_owned(), model.projector.to_owned(), peer.projector.to_owned()];
            let mut doc = document();
            check_units(&doc, &ids).unwrap();
            let index = doc["units"].as_array().unwrap().iter()
                .position(|unit| unit["unit_id"] == model.unit).unwrap();
            doc["units"][index]["releases"][0]["builds"][0]["needs"][0]["unit_id"] = json!(peer.projector);
            assert_eq!(check_units(&doc, &ids).unwrap_err().to_string(), "gemma_pair_required");
            doc["units"][index]["releases"][0]["builds"][0]["needs"] = json!([]);
            assert_eq!(check_units(&doc, &ids[..2]).unwrap_err().to_string(), "gemma_pair_required");
        }
    }

    #[test]
    fn unsloth_rejects_partial_replacements_and_unverified_revisions() {
        for model in &GEMMA[1..] {
            let ids = [model.unit.to_owned(), model.projector.to_owned()];
            for (id, path) in [(model.unit, model.weights), (model.projector, model.mmproj)] {
                for field in ["bytes", "sha256"] {
                    let mut doc = document();
                    let file = doc["files"].as_array_mut().unwrap().iter_mut()
                        .find(|file| file["path"] == path).unwrap();
                    file[field] = if field == "bytes" {
                        json!(file["bytes"].as_u64().unwrap() - 1)
                    } else {
                        json!("a".repeat(64))
                    };
                    if path == model.mmproj && field == "bytes" {
                        // The same object is shared by the three Unsloth quants. Two
                        // sizes for the same SHA are rejected before host validation.
                        assert_eq!(pkg::parse(&serde_json::to_vec(&doc).unwrap()).unwrap_err().code,
                            "pin_conflict");
                        // Isolate this pair to exercise the independent host check too.
                        doc["files"].as_array_mut().unwrap().retain(|f|
                            f["path"] == model.mmproj || f["path"] == model.weights);
                        doc["units"].as_array_mut().unwrap().retain(|u|
                            u["unit_id"] == model.projector || u["unit_id"] == model.unit);
                    }
                    assert_eq!(check_units(&doc, &ids).unwrap_err().to_string(), "pin_mismatch");
                    if id == model.projector {
                        check_units(&doc, &ids[..1]).unwrap();
                    }
                }
                let mut doc = document();
                let unit = doc["units"].as_array_mut().unwrap().iter_mut()
                    .find(|unit| unit["unit_id"] == id).unwrap();
                unit["releases"][0]["release_id"] = json!("fc034cfff751157913579611efad8462ac1be606");
                assert_eq!(check_units(&doc, &[id.to_owned()]).unwrap_err().to_string(), "pin_unverified");
            }
        }
    }

    #[test]
    fn missing_edge_or_wrong_projector_revision_is_not_a_pair() {
        let mut doc = document();
        let unit = doc["units"].as_array_mut().unwrap().iter_mut()
            .find(|unit| unit["unit_id"] == "gemma").unwrap();
        let needs = &mut unit["releases"][0]["builds"][0]["needs"];
        needs[0]["release_id"] = json!("29d097773436b69ff9feafd636ab4cf873786537");
        assert!(check(&doc).unwrap_err().to_string().starts_with("missing_release"));
        let unit = doc["units"].as_array_mut().unwrap().iter_mut()
            .find(|unit| unit["unit_id"] == "gemma").unwrap();
        unit["releases"][0]["builds"][0]["needs"] = json!([]);
        assert_eq!(check(&doc).unwrap_err().to_string(), "gemma_pair_required");
    }

    #[test]
    fn candidate_and_partial_replacements_are_not_approved_by_layout() {
        let original = document();
        let candidates = [
            ("gemma-weights", 6_975_879_296u64, "93567e57a8fe10b23569b9d9ec38cd005deedf71e29477c421a4b83f418a538b"),
            ("gemma-mmproj-mmproj", 175_115_616, "cb018338a7538a9814d994bfe54644c71eb7ed54e31eae2f721e45fd3c260da7"),
        ];
        for changed in [1, 2, 3] {
            let mut doc = original.clone();
            for (index, (id, bytes, sha)) in candidates.iter().enumerate() {
                if changed & (1 << index) == 0 { continue; }
                let file = doc["files"].as_array_mut().unwrap().iter_mut()
                    .find(|file| file["file_id"] == *id).unwrap();
                file["bytes"] = json!(bytes);
                file["sha256"] = json!(sha);
                file["url"] = json!(file["url"].as_str().unwrap().replace("12b-it-qat-q4_0-gguf", "12B-it-qat-q4_0-gguf")
                    .replace(RELEASE, "29d097773436b69ff9feafd636ab4cf873786537"));
            }
            if changed == 3 {
                let catalogue = parse(&doc);
                let registry = Registry::new(Build::Cpu, catalogue.units());
                let plan = catalogue.resolve(&registry.host, &["gemma".into()]).unwrap();
                assert_eq!(plan.bytes, 7_150_994_912);
            }
            assert_eq!(check(&doc).unwrap_err().to_string(), "pin_mismatch");
        }
        check(&original).unwrap();
    }

    #[test]
    fn rejected_update_preserves_the_pinned_plan_and_manual_files() {
        let mut doc = document();
        let unit = doc["units"].as_array_mut().unwrap().iter_mut()
            .find(|unit| unit["unit_id"] == "gemma").unwrap();
        let mut candidate = unit["releases"][0].clone();
        let revision = "29d097773436b69ff9feafd636ab4cf873786537";
        candidate["release_id"] = json!(revision);
        candidate["version"] = json!("29d097773436");
        candidate["order"] = json!(unit["releases"][0]["order"].as_u64().unwrap() + 1);
        candidate["abi"] = json!("unverified");
        unit["releases"].as_array_mut().unwrap().push(candidate);
        let snapshot = Snapshot::fixture(parse(&doc));
        let resolve = |release: &str| snapshot.resolve(Build::Cpu, &["gemma".into()],
            &std::collections::BTreeMap::from([("gemma".into(), release.into())]),
            std::collections::BTreeMap::from([("gemma".into(), "q4_0".into())]));
        let pinned = resolve(RELEASE).unwrap();
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        std::fs::create_dir(root.join("mt")).unwrap();
        std::fs::write(root.join("mt/aaa.gguf"), b"other").unwrap();
        let selection = json!({"mt":"q4_0"});
        let manual = (root.join(GEMMA[0].weights), root.join(GEMMA[0].mmproj));
        std::fs::write(&manual.0, b"manual").unwrap();
        std::fs::write(&manual.1, b"projector").unwrap();
        assert!(resolve(revision).err().unwrap().to_string().starts_with("unsupported_abi"));
        assert!(pinned.same_execution(&resolve(RELEASE).unwrap()));
        assert_eq!(crate::engines::models::gemma_paths(root, &selection, None, true).unwrap(), manual);
        assert_eq!(std::fs::read(manual.0).unwrap(), b"manual");
        assert_eq!(std::fs::read(manual.1).unwrap(), b"projector");
    }

    #[test]
    fn unsloth_projector_with_google_filename_is_rejected() {
        let mut doc = document();
        let files = doc["files"].as_array_mut().unwrap();
        let other = files.iter().find(|f| f["file_id"] == "gemma-q5_0-mmproj-mmproj").unwrap().clone();
        let projector = files.iter_mut().find(|f| f["file_id"] == "gemma-mmproj-mmproj").unwrap();
        for field in ["bytes", "sha256", "url"] {
            projector[field] = other[field].clone();
        }
        assert_eq!(check(&doc).unwrap_err().to_string(), "pin_mismatch");
    }

    #[test]
    fn unverified_release_cannot_reuse_the_old_abi() {
        let mut doc = document();
        let unit = doc["units"].as_array_mut().unwrap().iter_mut()
            .find(|unit| unit["unit_id"] == "gemma").unwrap();
        unit["releases"][0]["release_id"] = json!("29d097773436b69ff9feafd636ab4cf873786537");
        assert_eq!(check(&doc).unwrap_err().to_string(), "pin_unverified");
    }

    #[test]
    fn same_length_does_not_authenticate_either_file() {
        for id in ["gemma-weights", "gemma-mmproj-mmproj"] {
            let mut doc = document();
            let file = doc["files"].as_array_mut().unwrap().iter_mut()
                .find(|file| file["file_id"] == id).unwrap();
            file["sha256"] = json!("a".repeat(64));
            assert_eq!(check(&doc).unwrap_err().to_string(), "pin_mismatch");
        }
    }
}
