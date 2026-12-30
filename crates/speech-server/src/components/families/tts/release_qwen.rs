use super::*;
use crate::engines::qwen_tts;
use crate::components::packages::Selection;
use anyhow::{ensure, Result};

const CODEC_ID: &str = "qwen3-tts-codec";
const REVISION: &str = "b7ee2e8c7459c3bea99da23e3d178125a7d1713c";

pub(super) fn native_supported(host: &Host, build: Build) -> bool {
    match (host.os.as_str(), host.arch.as_str()) {
        ("windows" | "linux", "x86_64") => matches!(build,
            Build::Cpu | Build::Vulkan | Build::Cuda12 | Build::Cuda13),
        ("macos", "aarch64") => matches!(build, Build::Metal | Build::Cpu),
        _ => false,
    }
}

pub(super) fn register_module(registry: &mut Registry, build: Build) {
    if !native_supported(&registry.host, build) {
        return;
    }
    let key = match build {
        Build::Cuda12 => "qwen3-tts-cuda12",
        Build::Cuda13 => "qwen3-tts-cuda13",
        _ => return,
    };
    let component = qwen_tts::module_component(build).expect("CUDA requires a Qwen module");
    for owner in [component, key] {
        registry.register(Some(owner), Kind::Engine, "tts", "qwen3-tts", "ggml", "cuda",
            file("module", Root::Models, CUDA.strip_prefix("models/").unwrap(), Extract::None, &[]));
    }
}

impl Snapshot {
    // The codec belongs to the CPU (Metal on Mac) inventory slot, not the device module.
    pub(crate) fn qwen_weights(&self, unit: &str) -> Result<Selection> {
        ensure!(MODELS.iter().any(|&(id, protocol, _, _, _)|
            id == unit && matches!(protocol, "qwentts" | "audiocpp-qwen")), "qwen_talker");
        let slot = if cfg!(target_os = "macos") { Build::Metal } else { Build::Cpu };
        let releases = std::collections::BTreeMap::from([(unit.to_owned(), REVISION.to_owned())]);
        let selection = self.resolve(slot, &[unit.into()], &releases, Default::default())?;
        let [codec, talker] = selection.choices() else { anyhow::bail!("qwen_dependencies") };
        let [codec_build, talker_build] = selection.builds() else { anyhow::bail!("qwen_builds") };
        let [need] = talker_build.needs.as_slice() else { anyhow::bail!("qwen_codec_required") };
        ensure!(codec.unit_id == CODEC_ID && codec.release_id == REVISION
            && talker.unit_id == unit && talker.release_id == REVISION
            && codec_build.needs.is_empty() && need.unit_id == CODEC_ID
            && need.release_id == REVISION && need.abi == codec.abi && !need.optional,
            "qwen_dependencies");
        let codec_file = selection.files().iter().find(|file| file.role == "codec")
            .ok_or_else(|| anyhow::anyhow!("qwen_codec_required"))?;
        ensure!(codec_file.marker_bytes() == Some(291_150_624)
            && codec_file.sha256 == "1883beeed99348fc35e23dd225e9082f93f6f8c109330a33d935baa8acdbfd94",
            "qwen_codec_pin");
        Ok(selection)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{json, Value};
    use speech_setup::package_catalogue;

    fn source() -> Value {
        let mut doc: Value = serde_json::from_str(include_str!(
            "../../../../../../distribution/components-src/tts.json"
        )).unwrap();
        doc.as_object_mut().unwrap().remove("bindings");
        doc.as_object_mut().unwrap().remove("extensions");
        doc.as_object_mut().unwrap().remove("proofs");
        doc
    }

    fn snapshot(doc: &Value) -> Snapshot {
        Snapshot::fixture(package_catalogue::parse(&serde_json::to_vec(doc).unwrap()).unwrap())
    }

    #[test]
    fn one_codec_across_quantizations_and_native_and_server_talkers() {
        let catalogue = snapshot(&source());
        let tmp = tempfile::tempdir().unwrap();
        let models = tmp.path().join("models");
        let codec = format!("models/{}/{}", qwen_tts::DIR, qwen_tts::CODEC);
        let reused = std::collections::BTreeMap::from([(codec.clone(), tmp.path().join(&codec))]);
        for &(quant, custom, base) in qwen_tts::QUANTS {
            let suffix = if quant == "Q8_0" { "-q8_0" } else { "" };
            let design = qwen_tts::design_talker(&models, quant);
            for (prefix, name, protocol, abi) in [
                ("qwen3-tts", base, "audiocpp-qwen", "gguf"),
                ("qwen3-tts-customvoice", custom, "qwentts", "7"),
                ("qwen3-tts-design", design.file_name().unwrap().to_str().unwrap(), "qwentts", "7"),
            ] {
                let selection = catalogue.qwen_weights(&format!("{prefix}{suffix}")).unwrap();
                let talker = &selection.choices()[1];
                assert_eq!((talker.protocol.as_str(), talker.abi.as_str()), (protocol, abi));
                assert_eq!(talker.variant, quant.to_ascii_lowercase());
                let weights = selection.files().iter().find(|f| f.role != "codec").unwrap();
                assert_eq!(weights.path, format!("{}/{name}", qwen_tts::DIR));
                assert_eq!(selection.bytes(), weights.bytes + 291_150_624);
                let plan = selection.staged_missing(tmp.path(), &models, &"b".repeat(64), &reused).unwrap();
                assert_eq!(plan.pins().len(), 1);
                assert_eq!(plan.bytes(), weights.bytes);
            }
        }
        assert!(catalogue.qwen_weights(qwen_tts::ENGINE_STRESS).is_err());
        assert!(catalogue.qwen_weights("qwen3-tts-engine").is_err());
    }

    #[test]
    fn changed_codec_missing_need_or_wrong_abi_cannot_replace_a_snapshot() {
        let original = source();
        let active = snapshot(&original);
        let id = "qwen3-tts-design";
        let before = active.qwen_weights(id).unwrap();
        for reason in ["qwen_codec_pin", "qwen_dependencies", "unsupported_abi"] {
            let mut doc = original.clone();
            let unit = doc["units"].as_array_mut().unwrap().iter_mut()
                .find(|u| u["unit_id"] == id).unwrap();
            let release = &mut unit["releases"][0];
            match reason {
                "qwen_codec_pin" => {
                    let codec = doc["files"].as_array_mut().unwrap().iter_mut()
                        .find(|f| f["role"] == "codec" && f["path"].as_str().unwrap().starts_with("qwen3-tts/")).unwrap();
                    codec["sha256"] = json!("a".repeat(64));
                }
                "qwen_dependencies" => release["builds"][0]["needs"] = json!([]),
                _ => release["abi"] = json!("8"),
            }
            let error = snapshot(&doc).qwen_weights(id).err().unwrap();
            assert!(error.to_string().contains(reason), "{error}");
            assert_eq!(active.qwen_weights(id).unwrap().files(), before.files());
        }
    }

    #[test]
    #[cfg(all(target_arch = "x86_64", any(windows, target_os = "linux")))]
    fn cuda_modules_stage_separately_and_reject_foreign_layouts() {
        let tmp = tempfile::tempdir().unwrap();
        let models = tmp.path().join("models");
        let mut paths = Vec::new();
        for (build, backend, key) in [
            (Build::Cuda12, "cuda12", "c"), (Build::Cuda13, "cuda13", "d"),
            (Build::Cuda12, "cuda12", "c"),
        ] {
            let id = format!("qwen3-tts-{backend}");
            let path = CUDA.strip_prefix("models/").unwrap();
            let mut doc = json!({
                "format":1,
                "files":[{"file_id":"module","role":"module","root":"models","path":path,
                    "marker":path,"url":format!("https://example.org/{backend}"),
                    "bytes":17,"sha256":key.repeat(64),"extract":"none"}],
                "units":[{"unit_id":id,"kind":"engine","family":"tts",
                    "label":{"en":"Qwen","ru":"Qwen","zh":"Qwen","fr":"Qwen","es":"Qwen","pt":"Qwen"},
                    "releases":[{"release_id":"engine-0.2.2","version":"0.2.2","order":1,
                        "protocol":"qwen3-tts","abi":"ggml",
                        "builds":[{"variant":"cuda","os":std::env::consts::OS,"arch":"x86_64",
                            "backend":backend,"roles":[{"role":"module","file_id":"module"}]}]}]}]
            });
            let resolve = |doc: &Value, device| snapshot(doc).resolve(device,
                std::slice::from_ref(&id), &Default::default(), Default::default());
            for other in [Build::Cpu, Build::Vulkan, Build::Cuda12, Build::Cuda13] {
                if build != other {
                    assert!(resolve(&doc, other).is_err());
                }
            }
            let selected = resolve(&doc, build).unwrap();
            let generation = key.repeat(64);
            let transfer = selected.staged_transfer(tmp.path(), &models, &generation).unwrap();
            let [pin] = transfer.pins() else { panic!("expected only the device module") };
            assert_eq!(pin.sha256, generation);
            assert_eq!(pin.dest_rel, format!("{}{CUDA}", Selection::incoming(tmp.path(), &models, &generation)));
            paths.push(pin.dest_rel);
            let mut changed = doc.clone();
            changed["files"][0]["sha256"] = json!("e".repeat(64));
            let replacement = resolve(&changed, build).unwrap();
            let error = replacement.staged_transfer(tmp.path(), &models, &generation).err().unwrap();
            assert_eq!(error.to_string(), "generation_changed");
            assert_eq!(selected.staged_transfer(tmp.path(), &models, &generation).unwrap().pins()[0].sha256, generation);
            let foreign = format!("transcribe-ggml/{}", path.rsplit('/').next().unwrap());
            doc["files"][0]["path"] = json!(foreign);
            doc["files"][0]["marker"] = json!(foreign);
            assert!(resolve(&doc, build).err().unwrap().to_string().contains("layout_denied"));
        }
        assert_ne!(paths[0], paths[1]);
        assert_eq!(paths[0], paths[2]);
    }

    #[test]
    fn base_and_ru_share_weights_but_only_ru_requires_the_adapter() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let dir = qwen_tts::dir(root);
        std::fs::create_dir_all(&dir).unwrap();
        let (quant, custom, base) = qwen_tts::QUANTS[0];
        for name in [custom, base, qwen_tts::CODEC] {
            std::fs::File::create(dir.join(name)).unwrap();
        }
        std::fs::File::create(qwen_tts::design_talker(root, quant)).unwrap();
        assert!(!qwen_tts::installed(root, quant, false, false));
        assert!(!qwen_tts::design_installed(root, quant));
        let plain = qwen_tts::server_model(root, quant, false).unwrap();
        assert!(qwen_tts::server_model(root, quant, true).is_none());
        std::fs::File::create(dir.join(qwen_tts::STRESS_LORA)).unwrap();
        let ru = qwen_tts::server_model(root, quant, true).unwrap();
        assert_eq!(plain.path, ru.path);
        assert_eq!(ru.id, qwen_tts::ENGINE_STRESS);
        assert!(!plain.session_options.contains_key("qwen3_tts.lora"));
        assert!(ru.session_options.contains_key("qwen3_tts.lora"));
    }

    #[test]
    fn portable_native_weights_do_not_authorize_an_unsupported_device() {
        let mut doc = source();
        let unit = doc["units"].as_array_mut().unwrap().iter_mut()
            .find(|u| u["unit_id"] == "qwen3-tts-customvoice").unwrap();
        unit["releases"][0]["builds"][0]["needs"] = json!([]);
        let unsupported = if cfg!(target_os = "macos") { Build::Cuda13 } else { Build::Metal };
        assert!(snapshot(&doc).resolve(unsupported, &["qwen3-tts-customvoice".into()],
            &Default::default(), Default::default()).is_err());
    }
}
