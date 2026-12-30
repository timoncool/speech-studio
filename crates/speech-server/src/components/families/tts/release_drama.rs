use super::*;
use crate::components::packages::Selection;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use anyhow::{ensure, Result};
use speech_setup::package_catalogue as pkg;

const REVISION: &str = "1fce9bd21d46a0311294aebfad19f994df90902f";
const ENGINE: &str = "engine-0.1.3";
const ABI: &str = "c-load-ex-u32x3";
const FEATURE: &str = "drama-cuda133";

// CUDA 13 capability alone does not attest the runtime imported by either binary.
const CUDA_RUNTIME: Option<&str> = None;

#[cfg(windows)]
impl Snapshot {
    fn drama_windows_selection(&self) -> Result<Selection> {
        let selection = self.resolve(Build::Cuda13, &["drama-engine".into()],
            &Default::default(), Default::default())?;
        let pin = speech_setup::manifest().into_iter().find(|c| c.id == "drama3")
            .and_then(|c| c.files.iter().find(|f| f.dest_rel == "models/drama-engine/drama_engine.dll"))
            .ok_or_else(|| anyhow::anyhow!("missing_pin"))?;
        selection.check_windows_image(pin)?;
        Ok(selection)
    }

    pub(crate) fn qualify_drama(&self, runtime: &mut speech_setup::DramaRuntime) {
        let selection = match self.drama_windows_selection() {
            Ok(selection) => selection,
            Err(error) => {
                tracing::debug!(%error, "Drama runtime unavailable in applied catalogue");
                return;
            }
        };
        runtime.expected_version = Some("0.1.3");
        let Some(pin) = runtime.verified_pin() else { return };
        if selection.check_windows_image(pin).is_err() || runtime.current_version != runtime.expected_version {
            runtime.reason = Some("drama_pin_mismatch");
            return;
        }
        runtime.state = speech_setup::DramaState::Confirmed;
        runtime.reason = None;
    }
}

#[cfg(windows)]
impl Selection {
    fn check_windows_image(&self, pin: &speech_setup::FileSpec) -> Result<()> {
        let [choice] = self.choices() else { anyhow::bail!("drama_dependency") };
        let [build] = self.builds() else { anyhow::bail!("drama_platform") };
        let [file] = self.files() else { anyhow::bail!("drama_layout") };
        ensure!(choice.unit_id == "drama-engine" && choice.kind == Kind::Engine
            && choice.family == "tts" && choice.protocol == "drama-rs" && choice.abi == ABI
            && choice.release_id == ENGINE && choice.version == "0.1.3", "drama_release");
        ensure!(build.os == "windows" && build.arch == "x86_64" && build.backend == "cuda13"
            && build.variant == "cuda133" && build.needs.is_empty(), "drama_platform");
        ensure!(file.role == "library" && file.path == "drama-engine/drama_engine.dll"
            && file.root.destination(&file.path) == pin.dest_rel && file.bytes == pin.size
            && file.sha256 == pin.sha256 && file.url == pin.url, "drama_pin_mismatch");
        Ok(())
    }
}

pub(super) fn register(registry: &mut Registry) {
    if registry.host.backend != "cuda13" || registry.host.arch != "x86_64" {
        return;
    }
    let library = match registry.host.os.as_str() {
        "windows" => "drama-engine/drama_engine.dll",
        "linux" => "drama-engine/libdrama_engine.so",
        _ => return,
    };
    registry.register(Some("drama-engine"), Kind::Engine, "tts", "drama-rs", ABI, "cuda133",
        file("library", Root::Models, library, Extract::None, &[]));

    let mut files: Vec<_> = [
        ("gitattributes", ".gitattributes"), ("license", "LICENSE"), ("notice", "NOTICE"),
        ("readme", "README.md"), ("codec", "codec.safetensors"), ("drama", "drama.json"),
        ("globals", "globals.safetensors"), ("tokenizer", "tokenizer.json"), ("tower", "tower.safetensors"),
    ].into_iter().map(|(role, name)| {
        file(role, Root::Models, &format!("drama3/{name}"), Extract::None, &[])
    }).collect();
    for layer in 0..40 {
        let role = format!("layer{layer:02}");
        files.push(file(&role, Root::Models, &format!("drama3/{role}.safetensors"), Extract::None, &[]));
    }
    registry.owners.push(Some("drama3"));
    registry.host.adapters.push(Adapter {
        kind: Kind::Model, family: "tts".into(), protocol: "drama-q4".into(),
        abi: "safetensors-40".into(), variant: "q4".into(), training: None, files,
    });
}

impl Registry {
    pub(in crate::components) fn require_drama_runtime(&self, ids: &[String]) -> Result<()> {
        if ids.iter().any(|id| matches!(id.as_str(), "drama3" | "drama-engine")) {
            ensure!(matches!(self.host.os.as_str(), "windows" | "linux")
                && self.host.arch == "x86_64" && self.host.backend == "cuda13", "drama_platform");
            ensure!(CUDA_RUNTIME.is_some() && self.host.features.contains(FEATURE), "drama_runtime_unverified");
        }
        Ok(())
    }

    pub(in crate::components) fn check_drama(&self, plan: &pkg::Plan<'_>) -> Result<()> {
        if !plan.units.iter().any(|unit| matches!(unit.unit_id, "drama3" | "drama-engine")) {
            return Ok(());
        }
        let pins = speech_setup::manifest().into_iter().find(|c| c.id == "drama3")
            .ok_or_else(|| anyhow::anyhow!("drama_platform"))?;
        for unit in &plan.units {
            match unit.unit_id {
                "drama3" => {
                    ensure!(unit.release_id == REVISION && unit.version == &REVISION[..12], "drama_revision");
                    let [need] = unit.build.needs.as_slice() else { anyhow::bail!("drama_dependency") };
                    ensure!(need.unit_id == "drama-engine" && need.release_id == ENGINE
                        && need.abi == ABI && !need.optional, "drama_dependency");
                }
                "drama-engine" => {
                    ensure!(unit.release_id == ENGINE && unit.version == "0.1.3", "drama_release");
                    ensure!(unit.build.needs.is_empty(), "drama_foreign_runtime");
                }
                _ => continue,
            }
            ensure!(unit.build.os == self.host.os && unit.build.arch == "x86_64"
                && unit.build.backend == "cuda13", "drama_platform");
            ensure!(self.host.features.contains(FEATURE), "drama_runtime_unverified");
            for role in &unit.build.roles {
                let file = plan.files.iter().find(|f| f.file_id == role.file_id)
                    .ok_or_else(|| anyhow::anyhow!("missing_pin"))?;
                ensure!(pins.files.iter().any(|p| p.dest_rel == file.root.destination(&file.path)
                    && p.size == file.bytes && p.sha256 == file.sha256 && p.url == file.url),
                    "drama_pin_mismatch");
            }
        }
        Ok(())
    }
}

impl Selection {
    pub(crate) fn drama_sources(&self, data: &Path, models: &Path, generation: Option<&str>)
        -> Result<BTreeMap<String, PathBuf>>
    {
        let mut reused = BTreeMap::new();
        for file in self.files() {
            let relative = file.root.destination(&file.path);
            let path = match generation {
                Some(key) => {
                    ensure!(key.len() == 64 && key.bytes().all(|b| b.is_ascii_hexdigit()), "invalid_generation");
                    speech_setup::MoveWriter::generation_source(data, &data.join("models"),
                        &format!("models/.speech-generations/{key}/{relative}"))?
                }
                None => speech_setup::MoveWriter::generation_source(data, models, &relative)?,
            };
            if path.try_exists()? && path.metadata()?.len() == file.bytes
                && speech_setup::sha256_file(&path, &|| false)?.as_ref() == Some(&file.sha256)
            {
                reused.insert(relative, path);
            }
        }
        Ok(reused)
    }
}


#[cfg(test)]
mod tests {
    use super::*;
    use crate::components::packages::Snapshot;
    use serde_json::{json, Value};

    fn source() -> Value {
        let source: Value = serde_json::from_str(include_str!(
            "../../../../../../distribution/components-src/tts.json"
        )).unwrap();
        json!({"format": 1, "files": source["files"], "units": source["units"]})
    }

    #[test]
    fn unconfirmed_runtime_cannot_be_selected() {
        let doc = pkg::parse(&serde_json::to_vec(&source()).unwrap()).unwrap();
        let snapshot = Snapshot::fixture(doc);
        let error = snapshot.resolve(Build::Cuda13, &["drama3".into()],
            &Default::default(), Default::default()).err().unwrap();
        let reason = if cfg!(all(target_arch = "x86_64", any(windows, target_os = "linux"))) {
            "drama_runtime_unverified"
        } else {
            "drama_platform"
        };
        assert_eq!(error.to_string(), reason);
        #[cfg(windows)]
        assert_eq!(snapshot.drama_windows_selection().err().unwrap().to_string(), reason);
    }

    fn host(os: &str, backend: &str) -> Registry {
        let mut registry = Registry {
            host: Host {
                os: os.into(), arch: "x86_64".into(), backend: backend.into(),
                features: [FEATURE.to_string()].into(), variants: Default::default(),
                driver: None, libc: None, adapters: Vec::new(),
            },
            owners: Vec::new(),
        };
        register(&mut registry);
        registry
    }

    #[test]
    #[cfg(windows)]
    fn same_version_and_length_do_not_authorize_another_image() {
        let component = speech_setup::manifest().into_iter().find(|c| c.id == "drama3").unwrap();
        let pin = component.files.iter().find(|f| f.dest_rel == "models/drama-engine/drama_engine.dll").unwrap();
        let resolve = |source: Value| {
            let doc = pkg::parse(&serde_json::to_vec(&source).unwrap()).unwrap();
            let plan = doc.resolve(&host("windows", "cuda13").host, &["drama-engine".into()]).unwrap();
            Selection::from_plan(plan, [0; 32])
        };
        let selection = resolve(source());
        selection.check_windows_image(pin).unwrap();
        let mut changed = source();
        let file = changed["files"].as_array_mut().unwrap().iter_mut()
            .find(|f| f["file_id"] == "drama-engine-windows").unwrap();
        file["sha256"] = json!("f".repeat(64));
        assert_eq!(resolve(changed).check_windows_image(pin).unwrap_err().to_string(), "drama_pin_mismatch");
        let mut other = pin.clone();
        other.dest_rel = "models/drama3/drama_engine.dll";
        assert_eq!(selection.check_windows_image(&other).unwrap_err().to_string(), "drama_pin_mismatch");
    }

    #[test]
    fn one_native_library_per_target_and_all_49_objects() {
        let doc = pkg::parse(&serde_json::to_vec(&source()).unwrap()).unwrap();
        let ids = ["drama3".to_owned()];
        for (os, library, bytes, sha) in [
            ("windows", "drama_engine.dll", 32_075_264, "677133f63605d72e3eceb148eb1fd3eee72f0aae02b65750da59bf60d041793f"),
            ("linux", "libdrama_engine.so", 32_642_032, "b9beb23321fd63025facb2fa1d90087d3dd03069475aa60ad60c3fb3c97892b4"),
        ] {
            let registry = host(os, "cuda13");
            let runtime = doc.resolve(&registry.host, &["drama-engine".into()]).unwrap();
            assert_eq!(runtime.files.len(), 1);
            assert_eq!(runtime.files[0].role, "library");
            assert_eq!(runtime.bytes, bytes);
            let plan = doc.resolve(&registry.host, &ids).unwrap();
            assert_eq!(plan.units.len(), 2);
            assert_eq!(plan.units[0].version, "0.1.3");
            assert!(plan.units[0].pinned);
            assert_eq!(plan.units[1].release_id, REVISION);
            assert_eq!(plan.files.len(), 50);
            assert_eq!(plan.bytes, 22_938_419_178 + bytes);
            let engine = plan.files.iter().find(|f| f.role == "library").unwrap();
            assert_eq!(engine.path, format!("drama-engine/{library}"));
            assert_eq!(engine.sha256, sha);
            assert_eq!(engine.bytes, bytes);
            if os == std::env::consts::OS {
                registry.check_drama(&plan).unwrap();
                let selection = Selection::from_plan(plan, [0; 32]);
                let tmp = tempfile::tempdir().unwrap();
                let transfer = selection.staged_transfer(tmp.path(), &tmp.path().join("models"), &"a".repeat(64)).unwrap();
                assert_eq!(transfer.pins().len(), 50);
                assert_eq!(transfer.bytes(), selection.bytes());
                assert!(transfer.pins().iter().all(|p| p.dest_rel.starts_with("models/.speech-incoming/")));
            }
        }
        for (os, backend) in [("macos", "cuda13"), ("linux", "cpu"), ("windows", "vulkan"), ("linux", "cuda12")] {
            assert!(doc.resolve(&host(os, backend).host, &ids).is_err());
        }
    }

    #[cfg(any(windows, target_os = "linux"))]
    #[test]
    fn wrong_abi_dependency_or_same_size_pin_is_rejected() {
        let registry = host(std::env::consts::OS, "cuda13");
        let resolve = |source: Value| -> Result<()> {
            let doc = pkg::parse(&serde_json::to_vec(&source)?)?;
            let plan = doc.resolve_scoped(&registry.host, &["drama3".into()], &Default::default(),
                |index, unit| registry.accepts(index, unit))?;
            registry.check_drama(&plan)
        };
        for role in ["license", "drama", "layer17"] {
            let mut doc = source();
            let file = doc["files"].as_array_mut().unwrap().iter_mut()
                .find(|f| f["file_id"] == format!("drama3-{role}")).unwrap();
            file["sha256"] = json!("f".repeat(64));
            assert_eq!(resolve(doc).unwrap_err().to_string(), "drama_pin_mismatch");
        }
        let mut doc = source();
        let units = doc["units"].as_array_mut().unwrap();
        let engine = units.iter_mut().find(|u| u["unit_id"] == "drama-engine").unwrap();
        engine["releases"][0]["abi"] = json!("cli");
        assert!(resolve(doc).unwrap_err().to_string().contains("dependency_abi"));
        let mut doc = source();
        let engine = doc["units"].as_array_mut().unwrap().iter_mut().find(|u| u["unit_id"] == "drama-engine").unwrap();
        for build in engine["releases"][0]["builds"].as_array_mut().unwrap() {
            build["needs"] = json!([{"unit_id":"cuda-runtime","release_id":"unknown","abi":"foreign"}]);
        }
        assert_eq!(resolve(doc).unwrap_err().to_string(), "unknown_dependency");
        resolve(source()).unwrap();
    }

    #[test]
    fn only_missing_or_corrupt_objects_are_staged() {
        use std::fs;
        use sha2::{Digest, Sha256};

        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let models = root.join("models");
        let key = "b".repeat(64);
        let mut doc = source();
        for file in doc["files"].as_array_mut().unwrap() {
            if !file["file_id"].as_str().unwrap().starts_with("drama") { continue; }
            let value = file["file_id"].as_str().unwrap().to_owned();
            file["bytes"] = json!(value.len());
            file["sha256"] = json!(Sha256::digest(value.as_bytes()).iter()
                .map(|b| format!("{b:02x}")).collect::<String>());
        }
        let catalogue = pkg::parse(&serde_json::to_vec(&doc).unwrap()).unwrap();
        let plan = catalogue.resolve(&host("windows", "cuda13").host, &["drama3".into()]).unwrap();
        let selection = Selection::from_plan(plan, [1; 32]);
        let missing = |role: &str| {
            let reused = selection.drama_sources(root, &models, None).unwrap();
            let transfer = selection.staged_missing(root, &models, &key, &reused).unwrap();
            let expected = selection.files().iter().find(|file| file.role == role).unwrap();
            assert_eq!(transfer.bytes(), expected.bytes);
            assert_eq!(transfer.pins().len(), 1);
            assert_eq!(transfer.pins()[0].sha256, expected.sha256);
        };
        for file in selection.files().iter().filter(|file| file.role != "library") {
            let path = models.join(&file.path);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, &file.file_id).unwrap();
        }
        missing("library");
        fs::create_dir(models.join("drama-engine")).unwrap();
        fs::write(models.join("drama-engine/drama_engine.dll"), "drama-engine-windows").unwrap();
        let layer = models.join("drama3/layer17.safetensors");
        fs::remove_file(&layer).unwrap();
        missing("layer17");
        fs::write(&layer, "drama3-layer18").unwrap();
        missing("layer17");
        fs::write(&layer, "drama3-layer17").unwrap();
        assert_eq!(selection.drama_sources(root, &models, None).unwrap().len(), 50);
    }
}
