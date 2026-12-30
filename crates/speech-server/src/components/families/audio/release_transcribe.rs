use super::*;
use dub_tcpp::Build as Transcribe;

pub(super) fn register(registry: &mut Registry, build: Build) {
    // The existing Metal catalogue entry uses Dub's single CPU slot on macOS.
    if (registry.host.os.as_str(), registry.host.arch.as_str(), registry.host.backend.as_str(), build)
        == ("macos", "aarch64", "metal", Build::Metal)
    {
        registry.register(Some(Transcribe::Cpu.dir()), Kind::Engine, "audio", "transcribe", "0.1.4", "metal",
            file("library", Root::Models, "transcribe-engine-cpu/libtranscribe_engine.dylib", Extract::None, &[]));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::component_sessions::{Action, Request, Sessions};
    use crate::components::packages::Snapshot;
    use crate::engines::{qwen_tts, tcpp_asr};
    use serde_json::{json, Value};
    use speech_setup::package_catalogue as pkg;
    use std::fs;

    const REVIEW: &str = "studio-engine-274d105e";
    const LEGACY: &str = "engine-0.1.4";

    fn source() -> Value {
        let mut doc: Value = serde_json::from_str(include_str!(
            "../../../../../../distribution/components-src/audio.json"
        )).unwrap();
        let fields = doc.as_object_mut().unwrap();
        fields.remove("bindings").unwrap();
        fields.remove("proofs").unwrap();
        doc
    }

    fn host(os: &str, arch: &str, backend: &str, build: Build) -> Host {
        let mut registry = Registry {
            host: Host {
                os: os.into(), arch: arch.into(), backend: backend.into(),
                variants: Default::default(), features: Default::default(),
                driver: None, libc: None, adapters: Vec::new(),
            },
            owners: Vec::new(),
        };
        super::super::register(&mut registry, build);
        registry.host
    }

    #[test]
    fn review_has_no_descriptor_or_installable_build() {
        let doc = pkg::parse(&serde_json::to_vec(&source()).unwrap()).unwrap();
        let ids = [Transcribe::Cpu.dir().to_owned()];
        let unit = doc.units().iter().find(|unit| unit.unit_id == ids[0]).unwrap();
        let review = unit.releases.iter().find(|r| r.release_id == REVIEW).unwrap();
        assert!(review.withdrawn && review.builds.is_empty());
        let reason: Value = serde_json::from_str(review.reason.as_deref().unwrap()).unwrap();
        assert_eq!(reason["code"], "missing_release");
        for field in ["descriptor", "source_sha", "abi", "capabilities", "members", "mel_padding"] {
            assert_eq!(reason.get(field), Some(&Value::Null));
        }
        let pins = [(ids[0].clone(), REVIEW.to_owned())].into_iter().collect();
        for os in ["windows", "linux", "macos"] {
            for arch in ["x86_64", "aarch64"] {
                for (backend, build) in [
                    ("cpu", Build::Cpu), ("cuda12", Build::Cuda12), ("cuda13", Build::Cuda13),
                    ("vulkan", Build::Vulkan), ("metal", Build::Metal),
                ] {
                    let host = host(os, arch, backend, build);
                    assert_eq!(doc.resolve_exact(&host, &ids, &pins).unwrap_err().code, "withdrawn");
                    let plan = doc.resolve(&host, &ids);
                    if (os, arch, build) != ("macos", "aarch64", Build::Metal) {
                        assert!(plan.is_err());
                        continue;
                    }
                    let plan = plan.unwrap();
                    assert_eq!(plan.units.len(), 1);
                    assert_eq!(plan.units[0].release_id, LEGACY);
                    assert!(plan.units[0].build.needs.is_empty());
                    assert_eq!(plan.units[0].build.roles.len(), 1);
                    let [library] = plan.files.as_slice() else { panic!("expected one dylib") };
                    assert_eq!(library.marker_bytes(), Some(plan.bytes));
                    assert_eq!(plan.bytes, 9_012_648);
                    assert_eq!(library.sha256, "2a5204cd63156a58ac476610acdb0333bddf929dc9b941da422e8ba703a2e17c");
                    assert_eq!(library.path, "transcribe-engine-cpu/libtranscribe_engine.dylib");
                    let previous = [(ids[0].clone(), LEGACY.to_owned())].into_iter().collect();
                    assert!(plan.same_execution(&doc.resolve_exact(&host, &ids, &previous).unwrap()));
                }
            }
        }
    }

    #[test]
    fn legacy_binding_rejects_wrong_abi_protocol_and_qwen_layout() {
        let host = host("macos", "aarch64", "metal", Build::Metal);
        let ids = [Transcribe::Cpu.dir().to_owned()];
        let pins = [(ids[0].clone(), LEGACY.to_owned())].into_iter().collect();
        for (field, value, code) in [
            ("abi", "0.4.2", "unsupported_abi"),
            ("protocol", "qwen", "unsupported_protocol"),
            ("path", "qwen3-tts/libqwen.dylib", "layout_denied"),
        ] {
            let mut doc = source();
            if field == "path" {
                let file = doc["files"].as_array_mut().unwrap().iter_mut()
                    .find(|f| f["file_id"] == "transcribe-macos-arm64").unwrap();
                file["path"] = json!(value);
                file["marker"] = json!(value);
            } else {
                let unit = doc["units"].as_array_mut().unwrap().iter_mut()
                    .find(|u| u["unit_id"] == ids[0]).unwrap();
                unit["releases"][0][field] = json!(value);
            }
            let doc = pkg::parse(&serde_json::to_vec(&doc).unwrap()).unwrap();
            assert_eq!(doc.resolve_exact(&host, &ids, &pins).unwrap_err().code, code);
        }
    }

    #[test]
    fn shipped_markers_require_the_unpacked_engine_and_private_ggml() {
        let manifest = crate::setup::manifest();
        for build in Transcribe::ALL {
            let component = manifest.iter().find(|component| component.id == build.dir());
            if build == Transcribe::Cuda12 || (cfg!(target_os = "macos") && build != Transcribe::Cpu) {
                assert!(component.is_none(), "{build:?}");
                continue;
            }
            let component = component.unwrap();
            let dir = dub_tcpp::engine_dir(std::path::Path::new("models"), build);
            let marker = |name: &str| component.markers.iter()
                .find(|marker| std::path::Path::new(marker.rel) == dir.join(name));
            assert_eq!(marker(dub_tcpp::LIBRARY).unwrap().expect, build.library_size());
            if let Some(archive) = dub_tcpp::ARCHIVE {
                assert!(marker(archive).is_none());
                assert!(marker(dub_tcpp::OWN_GGML.unwrap()).is_some());
                assert_ne!(build.download().size, build.library_size());
            } else {
                assert_eq!(build.download().size, build.library_size());
            }
        }
    }

    #[test]
    fn neither_tag_nor_container_digest_is_a_dub_source_revision() {
        let root = tempfile::tempdir().unwrap();
        let doc = source();
        let unit = doc["units"].as_array().unwrap().iter().find(|u| u["unit_id"] == Transcribe::Cpu.dir()).unwrap();
        let review = unit["releases"].as_array().unwrap().iter().find(|r| r["release_id"] == REVIEW).unwrap();
        let reason: Value = serde_json::from_str(review["reason"].as_str().unwrap()).unwrap();
        let rows = reason["review"].as_array().unwrap();
        assert_eq!(rows.len(), 9);
        for build in Transcribe::ALL {
            let dir = dub_tcpp::engine_dir(root.path(), build);
            let error = dub_tcpp::probe_release(&dir, build, "274d105e").unwrap_err();
            assert!(error.contains("invalid full source SHA"));
            let unverified = "0".repeat(40);
            assert!(dub_tcpp::probe_release(&dir, build, &unverified).unwrap_err().contains("unverified_release"));
            let backend = match build {
                Transcribe::Cpu => "cpu",
                Transcribe::Cuda => "cuda13",
                Transcribe::Cuda12 => "cuda12",
                Transcribe::Vulkan => "vulkan",
            };
            for name in [format!("transcribe-linux-{backend}-x64.tar.gz"), format!("transcribe-windows-{backend}-x64.zip")]
                .into_iter().chain((build == Transcribe::Cpu).then(|| "libtranscribe_engine-macos-arm64.dylib".to_owned()))
            {
                let row = rows.iter().find(|r| r["file"] == name).unwrap();
                let sha = row["sha256"].as_str().unwrap();
                assert_eq!(sha.len(), 64);
                assert_ne!(row["bytes"].as_u64().unwrap(), build.download().size);
                assert!(dub_tcpp::probe_release(&dir, build, sha).unwrap_err().contains("invalid full source SHA"));
                assert_ne!(build.download().sha256, sha);
                assert_ne!(build.download().url, format!("https://github.com/timoncool/transcribe.cpp/releases/download/{REVIEW}/{name}"));
                assert!(!doc["files"].as_array().unwrap().iter().any(|f| f["sha256"] == sha));
                assert_eq!(row["excluded"] == true, build == Transcribe::Cuda12);
            }
        }
    }

    #[test]
    fn refused_engine_does_not_replace_pinned_ultra() {
        use sha2::{Digest, Sha256};

        let mut doc = source();
        let model = dub_tcpp::model("parakeet-ultra").unwrap();
        let weights = b"GGUFtest";
        let file = doc["files"].as_array_mut().unwrap().iter_mut()
            .find(|f| f["file_id"] == "parakeet-ultra-weights").unwrap();
        file["bytes"] = json!(weights.len());
        file["sha256"] = json!(Sha256::digest(weights).iter().map(|b| format!("{b:02x}")).collect::<String>());
        let doc = pkg::parse(&serde_json::to_vec(&doc).unwrap()).unwrap();
        let root = tempfile::tempdir().unwrap();
        let import = tempfile::tempdir().unwrap();
        let sessions = Sessions::open(root.path());
        sessions.set_fixture(Snapshot::fixture(doc));
        let catalogue = sessions.catalogue();
        let choice = catalogue.resolve(Build::Cpu, &[model.component.into()], &Default::default(), Default::default()).unwrap();
        let plan = sessions.prepare(Request {
            unit_id: model.component.into(), release_id: choice.choices()[0].release_id.clone(),
            variant: "q8_0".into(), digest: catalogue.digest(), action: Action::Update, offline: true,
        }).unwrap();
        let path = dub_tcpp::model_path(&import.path().join("models"), model);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, b"GGUFTest").unwrap();
        assert_eq!(plan.import_from_dir(import.path()).unwrap_err().to_string(), "offline_import_failed");
        fs::write(path, weights).unwrap();
        plan.import_from_dir(import.path()).unwrap();
        let snapshot = sessions.pin().unwrap();
        let models = root.path().join("models");
        let before = tcpp_asr::inputs(&snapshot, &models, Transcribe::Cpu, Some(model)).unwrap();
        assert_eq!(fs::read(&before.1).unwrap(), weights);
        let rejected = sessions.prepare(Request {
            unit_id: Transcribe::Cpu.dir().into(), release_id: REVIEW.into(), variant: "cpu".into(),
            digest: catalogue.digest(), action: Action::Update, offline: true,
        });
        let error = rejected.err().unwrap();
        assert_eq!(error.downcast_ref::<pkg::Error>().unwrap().code, "withdrawn");
        let active = sessions.pin().unwrap();
        assert_eq!(active.acquire(model.component).unwrap().generation(), plan.generation());
        assert_eq!(tcpp_asr::inputs(&active, &models, Transcribe::Cpu, Some(model)).unwrap(), before);
    }

    #[test]
    fn stable_engine_requires_its_own_ggml_in_either_order() {
        let model = dub_tcpp::model("parakeet-ultra").unwrap();
        for qwen_first in [false, true] {
            let root = tempfile::tempdir().unwrap();
            let models = root.path().join("models");
            let snapshot = Sessions::open(root.path()).pin().unwrap();
            let qwen = qwen_tts::dir(&models);
            let foreign = if cfg!(windows) { "ggml.dll" } else { "libggml.so.0" };
            let prepare_qwen = || {
                fs::create_dir_all(&qwen).unwrap();
                fs::write(qwen.join(qwen_tts::LIBRARY), b"qwen").unwrap();
                fs::write(qwen.join(foreign), b"foreign").unwrap();
            };
            if qwen_first {
                prepare_qwen();
            }
            let build = Transcribe::Cpu;
            let (engine, weights) = tcpp_asr::inputs(&snapshot, &models, build, Some(model)).unwrap();
            assert!(engine.is_absolute() && qwen.is_absolute());
            assert_ne!(engine, qwen);
            fs::create_dir_all(&engine).unwrap();
            fs::create_dir_all(weights.parent().unwrap()).unwrap();
            fs::File::create(weights).unwrap().set_len(model.download.size).unwrap();
            let library = fs::File::create(engine.join(dub_tcpp::LIBRARY)).unwrap();
            library.set_len(build.library_size()).unwrap();
            if !qwen_first {
                prepare_qwen();
            }
            if let Some(own) = dub_tcpp::OWN_GGML {
                assert_ne!(own, foreign);
                fs::write(engine.join(foreign), b"user").unwrap();
                fs::write(qwen.join(own), b"wrong directory").unwrap();
                assert!(!tcpp_asr::installed(&models, build, model));
                fs::write(engine.join(own), b"local").unwrap();
                assert_eq!(fs::read(engine.join(foreign)).unwrap(), b"user");
            } else {
                assert!(cfg!(target_os = "macos"));
                let component = crate::setup::manifest().into_iter().find(|c| c.id == build.dir()).unwrap();
                assert!(!crate::setup::component_status(root.path(), &component).installed);
            }
            assert!(tcpp_asr::installed(&models, build, model));
            library.set_len(build.library_size() + 1).unwrap();
            assert!(!tcpp_asr::installed(&models, build, model));
            library.set_len(build.library_size()).unwrap();
            assert!(tcpp_asr::installed(&models, build, model));
            assert_eq!(fs::read(qwen.join(foreign)).unwrap(), b"foreign");
        }
    }
}
