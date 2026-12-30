use super::*;

// Shared GGUF weights confer no engine ABI or device capabilities.
pub(super) fn register_weights(registry: &mut Registry) {
    for (id, quant) in [
        ("parakeet-ultra", "q8_0"),
        ("nemotron", "q8_0"),
        ("gigaam-v4", "q6_k"),
        ("gigaam-multilingual", "q4_k_m"),
    ] {
        let model = dub_tcpp::model(id).expect("pinned transcribe.cpp model");
        registry.register(Some(model.component), Kind::Model, "audio", model.id, "gguf", quant,
            file("weights", Root::Models, &format!("{}/{}", model.dir, model.file), Extract::None, &[]));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::components::capabilities;
    use crate::engines::{acpp, models, tcpp_asr};
    use dub_tcpp::{metadata, Build as Transcribe};
    use serde_json::{json, Value};
    use speech_setup::package_catalogue as pkg;

    const REVIEW: &str = "studio-engine-274d105e";
    const IDENTITY: &str = "739b7c9c9c8d18ab208f29a9bc7bb637b612b77a";

    fn source() -> Value {
        let mut doc: Value = serde_json::from_str(include_str!(
            "../../../../../../distribution/components-src/audio.json"
        )).unwrap();
        let fields = doc.as_object_mut().unwrap();
        fields.remove("bindings").unwrap();
        fields.remove("proofs").unwrap();
        doc
    }

    #[test]
    fn a_higher_order_candidate_cannot_reuse_the_metal_adapter() {
        let mut registry = Registry {
            host: Host {
                os: "macos".into(), arch: "aarch64".into(), backend: "metal".into(),
                variants: Default::default(), features: Default::default(),
                driver: None, libc: None, adapters: Vec::new(),
            },
            owners: Vec::new(),
        };
        super::super::register(&mut registry, Build::Metal);
        let ids = [Transcribe::Cpu.dir().to_owned()];
        let pins = [(ids[0].clone(), REVIEW.to_owned())].into_iter().collect();
        let previous = [(ids[0].clone(), "engine-0.1.4".to_owned())].into_iter().collect();
        let mut doc = source();
        let unit = doc["units"].as_array_mut().unwrap().iter_mut()
            .find(|unit| unit["unit_id"] == ids[0]).unwrap();
        let builds = unit["releases"][0]["builds"].clone();
        let candidate = &mut unit["releases"][1];
        assert_eq!(candidate["release_id"], REVIEW);
        candidate["order"] = json!(2);
        candidate["withdrawn"] = json!(false);
        candidate["builds"] = builds;
        let catalogue = pkg::parse(&serde_json::to_vec(&doc).unwrap()).unwrap();
        let host = &registry.host;
        let error = catalogue.resolve_scoped(host, &ids, &pins, |i, unit| registry.accepts(i, unit)).unwrap_err();
        assert_eq!(error.code, "unsupported_abi");
        let active = catalogue.resolve(host, &ids).unwrap();
        assert_eq!(active.units[0].skipped[0].cause.code, "unsupported_abi");
        assert!(active.same_execution(&catalogue.resolve_exact(host, &ids, &previous).unwrap()));
        assert_eq!(active.bytes, 9_012_648);
        assert_eq!(active.files[0].path, "transcribe-engine-cpu/libtranscribe_engine.dylib");
        assert_eq!(active.units[0].release_id, "engine-0.1.4");
    }

    #[test]
    fn shared_weights_do_not_move_gigaam_live_or_ultra() {
        use acpp_server::Mode;
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let library = root.join("models");
        let catalogue = pkg::parse(&serde_json::to_vec(&source()).unwrap()).unwrap();
        let backend = if cfg!(target_os = "macos") { Build::Metal } else { Build::Cpu };
        let registry = Registry::new(backend, catalogue.units());
        let routes = capabilities::audio_specs();
        for (engine, variant, id, quant) in [
            ("gigaam", "v4", acpp::GIGAAM, "q6_k"),
            ("gigaam", "multilingual", acpp::GIGAAM_MULTILINGUAL, "q4_k_m"),
            ("parakeet", "ultra-int8", "parakeet-ultra", "q8_0"),
        ] {
            let model = tcpp_asr::model(id).unwrap();
            let ids = [model.component.to_owned()];
            let plan = catalogue.resolve_scoped(&registry.host, &ids, &Default::default(),
                |i, unit| registry.accepts(i, unit)).unwrap();
            let [unit] = plan.units.as_slice() else { panic!("unexpected dependency") };
            assert_eq!((unit.protocol, unit.abi), (id, "gguf"));
            assert_eq!(unit.build.variant, quant);
            assert!(unit.build.needs.is_empty());
            assert_eq!(unit.build.roles.len(), 1);
            let [file] = plan.files.as_slice() else { panic!("expected one GGUF") };
            assert_eq!(file.path, format!("{}/{}", model.dir, model.file));
            assert_eq!(file.sha256, model.download.sha256);
            assert_eq!(plan.bytes, model.download.size);
            let selection = json!({"asr_engine":engine, "asr":variant, "asr_backend":"cpu"});
            let choice = models::resolve_asr_choice(root, &library, &selection);
            if id == "parakeet-ultra" {
                assert!(matches!(choice, models::AsrChoice::Ggml { model, build: Transcribe::Cpu, .. } if model.id == id));
                assert!(!routes.iter().any(|row| row.0 == id));
            } else {
                assert!(matches!(choice, models::AsrChoice::Server { model, .. } if model.id == id));
                assert!(routes.contains(&(id, "gigaam_asr", "asr", Mode::Offline)));
                assert!(routes.contains(&(acpp::live_id(id).unwrap(), "gigaam_asr", "asr", Mode::Streaming)));
            }
        }
    }

    #[test]
    fn rejected_update_keeps_the_job_and_next_job_on_the_same_gigaam() {
        use crate::app::component_sessions::{Action, Request, Sessions};
        use crate::components::packages::Snapshot;
        use sha2::{Digest, Sha256};
        use std::fs;

        let model = tcpp_asr::model(acpp::GIGAAM).unwrap();
        let weights = b"GGUFdata";
        let mut doc = source();
        let file = doc["files"].as_array_mut().unwrap().iter_mut()
            .find(|file| file["file_id"] == "asr-gguf-gigaam-v4-weights").unwrap();
        file["bytes"] = json!(weights.len());
        file["sha256"] = json!(Sha256::digest(weights).iter().map(|b| format!("{b:02x}")).collect::<String>());
        let root = tempfile::tempdir().unwrap();
        let import = tempfile::tempdir().unwrap();
        let sessions = Sessions::open(root.path());
        sessions.set_fixture(Snapshot::fixture(pkg::parse(&serde_json::to_vec(&doc).unwrap()).unwrap()));
        let catalogue = sessions.catalogue();
        let backend = if cfg!(target_os = "macos") { Build::Metal } else { Build::Cpu };
        let choice = catalogue.resolve(backend, &[model.component.into()], &Default::default(), Default::default()).unwrap();
        let plan = sessions.prepare(Request {
            unit_id: model.component.into(), release_id: choice.choices()[0].release_id.clone(),
            variant: "q6_k".into(), digest: catalogue.digest(), action: Action::Update, offline: true,
        }).unwrap();
        let path = dub_tcpp::model_path(&import.path().join("models"), model);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, b"GGUFData").unwrap();
        assert_eq!(plan.import_from_dir(import.path()).unwrap_err().to_string(), "offline_import_failed");
        fs::write(path, weights).unwrap();
        plan.import_from_dir(import.path()).unwrap();
        let running = sessions.pin().unwrap();
        let (unit, member) = tcpp_asr::recognition_member(model.id).unwrap();
        let before = running.acquire(unit).unwrap().lookup(&member).unwrap();
        let error = sessions.prepare(Request {
            unit_id: Transcribe::Cpu.dir().into(), release_id: REVIEW.into(), variant: "cpu".into(),
            digest: catalogue.digest(), action: Action::Update, offline: true,
        }).err().unwrap();
        assert_eq!(error.downcast_ref::<pkg::Error>().unwrap().code, "withdrawn");
        for snapshot in [running, sessions.pin().unwrap()] {
            let lease = snapshot.acquire(unit).unwrap();
            assert_eq!(lease.generation(), plan.generation());
            assert_eq!(lease.lookup(&member).unwrap(), before);
            assert_eq!(fs::read(&before).unwrap(), weights);
        }
    }

    #[test]
    fn measured_identity_is_not_a_release_descriptor() {
        let catalogue = pkg::parse(&serde_json::to_vec(&source()).unwrap()).unwrap();
        let unit = catalogue.units().iter().find(|u| u.unit_id == Transcribe::Cpu.dir()).unwrap();
        let review = unit.releases.iter().find(|r| r.release_id == REVIEW).unwrap();
        assert!(review.withdrawn && review.builds.is_empty());
        let reason: Value = serde_json::from_str(review.reason.as_deref().unwrap()).unwrap();
        assert_eq!(reason["code"], "missing_release");
        for key in ["descriptor", "abi", "source_sha", "exports", "header_version", "struct_sizes",
            "field_offsets", "members", "capabilities", "device_matrix"] {
            assert_eq!(reason.get(key), Some(&Value::Null), "{key}");
        }
        let measured = &reason["local_measurement"];
        assert_eq!(measured["source_sha"], IDENTITY);
        assert_eq!(measured["commit"], &IDENTITY[..12]);
        let routes = capabilities::audio_specs();
        for role in ["asr", "diar", "turn"] {
            for name in measured["added"][role].as_array().unwrap() {
                let variant = name.as_str().unwrap();
                assert!(tcpp_asr::model(variant).is_none(), "{variant}");
                assert!(!routes.iter().any(|route| route.0 == variant), "{variant}");
                assert!(!catalogue.units().iter().any(|unit| unit.unit_id == variant), "{variant}");
            }
        }
        let temp = tempfile::tempdir().unwrap();
        for build in Transcribe::ALL {
            let dir = dub_tcpp::engine_dir(temp.path(), build);
            let engine = metadata::EngineRef { engine_dir: &dir, build, expected_sha: IDENTITY };
            for error in [
                dub_tcpp::probe_release(&dir, build, IDENTITY).err().unwrap(),
                metadata::devices(&engine).err().unwrap(),
                metadata::probe_model(&engine, &temp.path().join("absent.gguf")).err().unwrap(),
            ] {
                assert!(error.contains("unverified_release"), "{error}");
            }
        }
    }
}
