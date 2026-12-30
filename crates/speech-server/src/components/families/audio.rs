use super::*;
use crate::app::component_sessions::tinyasr as packs;

#[cfg(all(test, windows, target_arch = "x86_64"))]
mod next_acpp;
mod next_transcribe;
mod release_acpp;
#[cfg(test)]
mod release_transcribe;
mod voice_extras;

#[cfg(test)]
mod tests;

pub(super) fn register(registry: &mut Registry, build: Build) {
    if build == Build::Cpu {
        if let Ok(lib) = packs::library(&registry.host.os, &registry.host.arch) {
            for &(unit, model, _) in packs::PACKS {
                registry.register(Some(unit), Kind::Model, "audio", "tinyasr", "10", "cpu",
                    file("int4", Root::Models, &format!("tinyasr/{model}"), Extract::None, &[]));
            }
            registry.register(Some(packs::ENGINE), Kind::Engine, "audio", "tinyasr", "10", "cpu",
                file("library", Root::Models, &format!("tinyasr/{{release_id}}/{lib}"), Extract::None, &[]));
            registry.register(Some(packs::SILERO), Kind::Data, "audio", "tinyasr", "10", "cpu",
                file("vad", Root::Models, "tinyasr/silero_vad.onnx.gz", Extract::None, &[]));
        }
    }
    let Some(asset) = release_acpp::descriptor(&registry.host, build) else { return };
    if matches!(build, Build::Cuda12 | Build::Cuda13) {
        use crate::components::amphion;
        for approval in amphion::approvals() {
            registry.owners.push(Some(amphion::UNIT));
            registry.host.adapters.push(approval.adapter());
        }
    }
    next_transcribe::register_weights(registry);
    register_models(registry);
    registry.register_profiles("audio");
    if std::env::var_os("SPEECH_STUDIO_AUDIOCPP_SERVER").is_none() {
        release_acpp::register(registry, build, asset);
        voice_extras::register(registry, build);
    }
}

fn register_models(registry: &mut Registry) {
    registry.register(Some("audio8"), Kind::Model, "audio", "audio8", "gguf", "q8_0",
        file("weights", Root::Models, &format!("audio8/{}", speech_engines::audio8::GGUF), Extract::None, &[]));
    for (unit, quant) in [("higgs", "q8_0"), ("higgs-q6_k", "q6_k"), ("higgs-q4_k_m", "q4_k_m")] {
        bundle(registry, unit, "higgs", "gguf", quant, &format!("higgs-{quant}"), &[
            ("weights", &format!("{quant}.gguf")),
            ("config", "config.json"),
            ("chat-template", "chat_template.jinja"),
            ("tokenizer", "tokenizer.json"),
            ("tokenizer-config", "tokenizer_config.json"),
            ("higgs-audio-v2-tokenizer-config", "higgs_audio_v2_tokenizer_config.json"),
        ]);
    }
    bundle(registry, "crisperwhisper-turbo", "crisperwhisper", "safetensors", "turbo",
        speech_engines::acpp::CRISPERWHISPER_DIR, &[
            ("license", "LICENSE.md"),
            ("readme", "README.md"),
            ("added-tokens", "added_tokens.json"),
            ("config", "config.json"),
            ("generation-config", "generation_config.json"),
            ("merges", "merges.txt"),
            ("weights", "model.safetensors"),
            ("normalizer", "normalizer.json"),
            ("preprocessor-config", "preprocessor_config.json"),
            ("special-tokens-map", "special_tokens_map.json"),
            ("tokenizer", "tokenizer.json"),
            ("tokenizer-config", "tokenizer_config.json"),
            ("vocab", "vocab.json"),
        ]);
}

#[cfg(test)]
mod tinyasr {
    use super::*;
    use packs::{Pin, unpack};
    use sha2::{Digest, Sha256};
    use std::io::Write;

    fn pin(bytes: &[u8]) -> Pin {
        let hash: String = Sha256::digest(bytes).iter().map(|b| format!("{b:02x}")).collect();
        Pin(bytes.len(), hash.leak())
    }

    fn gzip(name: &str) -> Vec<u8> {
        encode(name, b"data")
    }

    fn encode(name: &str, data: &[u8]) -> Vec<u8> {
        let mut encoder = flate2::GzBuilder::new().filename(name)
            .write(Vec::new(), flate2::Compression::fast());
        encoder.write_all(data).unwrap();
        encoder.finish().unwrap()
    }

    #[test]
    fn reviewed_inventory_is_not_a_release() {
        let registry = Registry::new(Build::Cpu, &[]);
        let supported = packs::library(&registry.host.os, &registry.host.arch).is_ok();
        assert_eq!(registry.host.adapters.iter().filter(|a| a.protocol == "tinyasr").count(),
            if supported { packs::PACKS.len() + 2 } else { 0 });
        assert_eq!(packs::languages().len(), 73);
        assert_eq!(packs::languages_for("tinyasr-uz"), ["en", "uz"]);
        let mut names = std::collections::BTreeSet::new();
        for &(unit, file, pin) in packs::PACKS {
            assert!(names.insert(file));
            assert_eq!(unit, format!("tinyasr-{}", file.strip_suffix(".tzf.gz").unwrap()));
            assert!(pin.0 > 0 && pin.1.len() == 64 && pin.1.bytes().all(|b| b.is_ascii_hexdigit()));
        }
        assert_eq!(names.len(), 38);
        let initial = packs::PACKS.iter().find(|p| p.0 == "tinyasr-en-ru-uk").unwrap();
        assert_eq!(initial.2.0 + packs::VAD.0, 35_337_796);
        assert!(packs::library("linux", "aarch64").is_err());
    }

    #[test]
    fn offline_retry_after_cancel_or_rejected_pair() {
        use crate::app::component_sessions::{Action, Request, Sessions};
        use crate::components::packages::Snapshot;
        use serde_json::json;
        use std::{env::consts::{ARCH, OS}, fs};

        let profile = tempfile::tempdir().unwrap();
        let folder = tempfile::tempdir().unwrap();
        let root = folder.path().join("models/tinyasr");
        fs::create_dir_all(&root).unwrap();
        let library = packs::library(OS, ARCH).unwrap();
        let mut files = Vec::new();
        let mut units = Vec::new();
        let mut approvals = Vec::new();
        let label = json!({"en":"Test","ru":"Тест","zh":"测试","es":"Prueba","fr":"Test","pt":"Teste"});
        let mut release = |version: &str, order: usize, role: &str, name: &str, bytes: &[u8], needs: Vec<serde_json::Value>| {
            let id = format!("file-{}", files.len());
            files.push(json!({"file_id":id,"role":role,"root":"models","path":format!("tinyasr/{name}"),
                "url":"https://example.org/test","bytes":bytes.len(),"sha256":pin(bytes).1,"extract":"none"}));
            json!({"release_id":version,"version":version,"order":order,"protocol":"tinyasr","abi":"10",
                "builds":[{"os":OS,"arch":ARCH,"backend":"cpu","variant":"cpu","needs":needs,
                    "roles":[{"role":role,"file_id":id}]}]})
        };
        let versions = ["first", "wrong", "second", "missing", "bad-int4", "bad-vad"];
        let mut engines = Vec::new();
        for (i, version) in versions.into_iter().enumerate() {
            let path = format!("{version}/{library}");
            fs::create_dir(root.join(version)).unwrap();
            fs::write(root.join(&path), version).unwrap();
            engines.push(release(version, i + 1, "library", &path, version.as_bytes(), vec![]));
        }
        units.push(json!({"unit_id":packs::ENGINE,"kind":"engine","family":"audio","label":label,"releases":engines}));
        let vad = encode("silero_vad.onnx", b"vad");
        fs::write(root.join("silero_vad.onnx.gz"), &vad).unwrap();
        let silero = release("vad", 1, "vad", "silero_vad.onnx.gz", &vad, vec![]);
        units.push(json!({"unit_id":packs::SILERO,"kind":"data","family":"audio","label":label,"releases":[silero]}));
        let primary = "tinyasr-en-ru-uk";
        for (unit, file) in [(primary, "en-ru-uk.tzf"), ("tinyasr-ja", "ja.tzf")] {
            let model = encode(file, b"asr");
            fs::write(root.join(format!("{file}.gz")), &model).unwrap();
            let mut model_release = release("first", 1, "int4", &format!("{file}.gz"), &model, vec![]);
            let mut releases = Vec::new();
            for (i, version) in versions.into_iter().enumerate() {
                model_release["release_id"] = json!(version);
                model_release["version"] = json!(version);
                model_release["order"] = json!(i + 1);
                model_release["builds"][0]["needs"] = json!([
                    {"unit_id":packs::ENGINE,"release_id":version,"abi":"10"},
                    {"unit_id":packs::SILERO,"release_id":"vad","abi":"10"}]);
                releases.push(model_release.clone());
                approvals.push(packs::Approval {
                    unit, os: OS, arch: ARCH, engine_release: version, library: pin(version.as_bytes()),
                    int4: if version == "bad-int4" { pin(b"ASR") } else { pin(b"asr") },
                    silero: if version == "bad-vad" { pin(b"VAD") } else { pin(b"vad") },
                    fixture: Some((pin(&model), pin(&vad), match version {
                        "wrong" => 9,
                        "missing" => 0,
                        _ => 10,
                    })),
                });
            }
            units.push(json!({"unit_id":unit,"kind":"model","family":"audio","label":label,"releases":releases}));
        }
        packs::TEST_APPROVALS.with(|pins| pins.set(approvals.leak()));
        let sessions = Sessions::open(profile.path());
        let mut doc = json!({"format":1,"files":files,"units":units});
        let snapshot = |value| Snapshot::fixture(serde_json::from_value(value).unwrap());
        sessions.set_fixture(snapshot(doc.clone()));
        let plan = |unit: &str, version: &str, action| sessions.prepare(Request {
            unit_id: unit.into(), release_id: version.into(), variant: "cpu".into(),
            digest: sessions.catalogue().digest(), action, offline: true,
        }).unwrap();
        let first = plan(primary, "first", Action::Update);
        assert_eq!(first.transfer().unwrap().pins().len(), 3);
        first.import_from_dir(folder.path()).unwrap();
        packs::drain_fixture(&sessions).unwrap();
        let selected = || sessions.pin().unwrap().acquire(primary).unwrap().generation().to_owned();
        assert_eq!(selected(), first.generation());
        #[cfg(speech_profile = "tinyasr")]
        {
            use crate::engines::{profiles, tinyasr};
            let job = sessions.pin().unwrap();
            let mut routes = crate::components::capabilities::tinyasr_routes(Some(&job), true);
            tinyasr::with_components(&job, || {
                profiles::describe(&mut routes);
                for (route, stage) in routes.iter().zip(["asr", "live"]) {
                    assert_eq!(route["selectable"], true, "{route}");
                    assert_eq!(route["profile_stage"], stage);
                    assert_eq!(route["running"], false);
                    assert_eq!(route["packages"][0]["selected"], true);
                    assert_eq!(route["packages"][0]["generation"], first.generation());
                    assert_eq!(route["files"].as_array().unwrap().len(), 3);
                    assert_eq!(route["packages"][0]["route_id"], route["route_id"]);
                }
                assert_eq!(routes[1]["live_stage"], "asr");
                routes[0]["files"][0]["bytes"] = json!(1_000_000);
                profiles::describe(&mut routes);
                assert_eq!(routes[0]["selection_reason"], "generation_changed");
                assert_eq!(routes[1]["selectable"], true);
            });
            profiles::describe(&mut routes);
            assert_eq!(routes[1]["selectable"], false);
        }
        for index in [2, versions.len(), versions.len() + 1] {
            let mut changed = doc.clone();
            changed["files"][index]["sha256"] = json!(pin(b"foreign").1);
            sessions.set_fixture(snapshot(changed));
            assert!(sessions.prepare(Request {
                unit_id: primary.into(), release_id: "second".into(), variant: "cpu".into(),
                digest: sessions.catalogue().digest(), action: Action::Update, offline: true,
            }).is_err());
            sessions.set_fixture(snapshot(doc.clone()));
            assert_eq!(selected(), first.generation());
        }
        for version in ["wrong", "missing", "bad-int4", "bad-vad"] {
            let failed = plan(primary, version, Action::Update);
            assert!(failed.import_from_dir(folder.path()).is_err(), "{version}");
            assert_eq!(failed.local_bytes().unwrap(), vad.len() as u64 + fs::metadata(root.join("en-ru-uk.tzf.gz")).unwrap().len());
            assert_eq!(selected(), first.generation());
        }
        let second = plan(primary, "second", Action::Update);
        let transfer = second.transfer().unwrap();
        assert_eq!(transfer.pins().len(), 1);
        let cancelled = speech_setup::fetch_plan(&transfer, &|| true, &|_| (), || Ok((None, ())),
            || panic!("cancelled before publication"), |_| ()).unwrap_err();
        assert_eq!(cancelled.code, speech_setup::CANCELLED);
        assert_eq!(selected(), first.generation());
        fs::write(root.join("second").join(library), b"oversize").unwrap();
        assert!(second.import_from_dir(folder.path()).is_err());
        fs::write(root.join("second").join(library), b"seconD").unwrap();
        assert!(second.import_from_dir(folder.path()).is_err());
        assert_eq!(selected(), first.generation());
        fs::write(root.join("second").join(library), b"second").unwrap();
        doc["files"][2]["url"] = json!("https://example.org/changed");
        sessions.set_fixture(snapshot(doc.clone()));
        assert!(second.import_from_dir(folder.path()).is_err());
        assert_eq!(selected(), first.generation());
        plan(primary, "second", Action::Update).import_from_dir(folder.path()).unwrap();
        if cfg!(windows) {
            sessions.set_fixture(snapshot({
                let mut changed = doc.clone();
                changed["files"][2]["url"] = json!("https://example.org/moved");
                changed
            }));
            assert_eq!(packs::drain_fixture(&sessions).unwrap_err().to_string(), "digest_changed");
            assert_eq!(selected(), first.generation());
            sessions.set_fixture(snapshot(doc));
        }
        packs::drain_fixture(&sessions).unwrap();
        assert_eq!(selected(), second.generation());
        let downloads = crate::app::Downloads::open(profile.path());
        plan(primary, "first", Action::Rollback).execute(&downloads).unwrap();
        packs::drain_fixture(&sessions).unwrap();
        assert_eq!(selected(), first.generation());
        plan(primary, "first", Action::Hold).execute(&downloads).unwrap();
        assert!(plan(primary, "second", Action::Update).execute(&downloads).is_err());
        assert_eq!(selected(), first.generation());
        plan(primary, "first", Action::Unhold).execute(&downloads).unwrap();
        fs::remove_file(root.join("first").join(library)).unwrap();
        fs::remove_file(root.join("silero_vad.onnx.gz")).unwrap();
        let other = plan("tinyasr-ja", "first", Action::Install);
        assert_eq!(other.transfer().unwrap().pins().len(), 1);
        other.import_from_dir(folder.path()).unwrap();
        packs::TEST_APPROVALS.with(|pins| pins.set(&[]));
    }

    #[test]
    fn rejects_wrong_gzip_crc_and_expansion_beyond_approval() {
        let name = "silero_vad.onnx";
        let mut bytes = gzip(name);
        let crc = bytes.len() - 8;
        bytes[crc] ^= 1;
        assert!(unpack(name, &bytes, pin(&bytes), pin(b"data")).is_err());
        let large = encode(name, &[0; 65536]);
        assert!(unpack(name, &large, pin(&large), pin(&[0; 16])).is_err());
    }

    #[test]
    fn exact_single_member_only() {
        let name = "model.tzf";
        let bytes = gzip(name);
        let raw = pin(b"data");
        assert_eq!(unpack(name, &bytes, pin(&bytes), raw).unwrap(), b"data");
        for bad in [gzip("../model.tzf"), gzip("vad.onnx"), bytes.repeat(2), bytes[..bytes.len()-1].to_vec()] {
            assert!(unpack(name, &bad, pin(&bad), raw).is_err());
        }
        for bad in [pin(b"Data"), pin(b"dat"), pin(b"data!")] {
            assert!(unpack(name, &bytes, pin(&bytes), bad).is_err());
        }
        let mut changed = bytes.clone();
        changed[4] ^= 1;
        assert!(unpack(name, &changed, pin(&bytes), raw).is_err());
    }
}

fn bundle(registry: &mut Registry, unit: &'static str, protocol: &str, abi: &str, variant: &str,
    directory: &str, roles: &[(&str, &str)])
{
    registry.owners.push(Some(unit));
    registry.host.adapters.push(Adapter {
        kind: Kind::Model, family: "audio".into(), protocol: protocol.into(), abi: abi.into(),
        variant: variant.into(), training: None,
        files: roles.iter().map(|(role, name)| {
            file(role, Root::Models, &format!("{directory}/{name}"), Extract::None, &[])
        }).collect(),
    });
}
