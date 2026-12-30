use super::*;

// Historical profile keys only. Metal shared the CPU slot; none may own an adapter.
pub(super) const CPU: &str = "transcribe-engine-cpu";
pub(super) const RETIRED: [&str; 4] = [CPU, "transcribe-engine", "transcribe-engine-cuda12", "transcribe-engine-vulkan"];

pub(super) fn historical_source() -> serde_json::Value {
    let mut doc = super::tests::catalogue();
    let mut engine = serde_json::json!({
        "unit_id": "transcribe-engine-cpu",
        "kind": "engine",
        "family": "audio",
        "label": {
            "en": "Recognition engine: transcribe.cpp (Metal)",
            "ru": "Движок распознавания: transcribe.cpp (Metal)",
            "zh": "识别引擎：transcribe.cpp (Metal)",
            "es": "Motor de reconocimiento: transcribe.cpp (Metal)",
            "fr": "Moteur de reconnaissance : transcribe.cpp (Metal)",
            "pt": "Motor de reconhecimento: transcribe.cpp (Metal)"
        },
        "releases": [
            {
                "release_id": "engine-0.1.4",
                "version": "0.1.4",
                "order": 1,
                "protocol": "transcribe",
                "abi": "0.1.4",
                "builds": [
                    {
                        "variant": "metal",
                        "os": "macos",
                        "arch": "aarch64",
                        "backend": "metal",
                        "roles": [
                            {
                                "role": "library",
                                "file_id": "transcribe-macos-arm64"
                            }
                        ],
                        "needs": []
                    }
                ]
            },
            {
                "release_id": "studio-engine-274d105e",
                "version": "0.4.2-pre",
                "order": 0,
                "protocol": "transcribe",
                "abi": "missing_release",
                "withdrawn": true,
                "builds": []
            }
        ]
    });
    engine["releases"][1]["reason"] = serde_json::Value::String(r#"{"code":"missing_release","descriptor":null,"source_sha":null,"abi":null,"capabilities":null,"members":null,"mel_padding":null,"exports":null,"header_version":null,"struct_sizes":null,"field_offsets":null,"device_matrix":null,"local_measurement":{"source_sha":"739b7c9c9c8d18ab208f29a9bc7bb637b612b77a","commit":"739b7c9c9c8d","studio_base":"490110a7","packaging_delta":"274d105e","linux_cpu":{"library":"libtranscribe.so","soname":"libtranscribe.so.0.6","private":["libtranscribe-ggml.so.1","libtranscribe-ggml-base.so.1"]},"inventory":{"previous":77,"total":85,"asr":79,"diar":2,"turn":2,"vad":1,"langid":1},"added":{"asr":["cohere-transcribe-2.0","cohere-transcribe-2.0-nano","gigaam-multilingual-v2-e2e-rnnt","gigaam-v4-e2e-rnnt","nemotron-labs-unified-asr-0.6b"],"diar":["Nemotron-3-Diarization"],"turn":["sava","smart-turn-v3.2"]},"limits":{"gigaam":{"offline_only":true,"word_timing":null},"cohere_2_and_nano":{"ru":false,"live":false},"parakeet_vocabulary":{"modes":["offline","batch"],"decoders":["tdt","rnnt"]},"smart-turn-v3.2":{"max_audio_ms":8000},"sava":{"frame_ms":40,"speech_turn_offset_frames":3},"nemotron-labs-unified-asr-0.6b":{"context":"70-13-13","latency_ms":null}}},"review":[{"file":"libtranscribe_engine-macos-arm64.dylib","bytes":9012760,"sha256":"7c3da6f37ae5be17300dfc52e34876a72df2dabd010d10b2aa48b7b562085f0a"},{"file":"transcribe-linux-cpu-x64.tar.gz","bytes":8356817,"sha256":"2a493452171a04d2419c7580b5244380a97c0bb9a21d8dbb86302d042efe368b"},{"file":"transcribe-linux-cuda12-x64.tar.gz","bytes":164159458,"sha256":"d1484e50a0e21e2abbb950dc16377a2c4b04365467aa9af8b0961b7ba3def85c","excluded":true},{"file":"transcribe-linux-cuda13-x64.tar.gz","bytes":136303535,"sha256":"c4d128f0f73cd5e196220e06f62ba5332b71e9859f3bc156a11216d3e3e2de1f"},{"file":"transcribe-linux-vulkan-x64.tar.gz","bytes":22793568,"sha256":"97592306ab4abe462c40db367e80f54a7d380f22e9caeb24b718f7752a429db8"},{"file":"transcribe-windows-cpu-x64.zip","bytes":4765011,"sha256":"58c69cf9635d95738777bc4b7425bc8f2f4b66c0ba0792573e2b5835eb19b40b"},{"file":"transcribe-windows-cuda12-x64.zip","bytes":159219909,"sha256":"a9e03c16ede9e20c95c15a5b081d4c9bd9aff8af5dbc90686ee4a1608f5cbc64","excluded":true},{"file":"transcribe-windows-cuda13-x64.zip","bytes":131228794,"sha256":"5d6d588b3e7fdbfeef5a3ef1d21e5753b39a1b340d0dedd6b4d3a90276e02b66"},{"file":"transcribe-windows-vulkan-x64.zip","bytes":18899630,"sha256":"4607227b5665a4ec70f0927c467439dcb12164946551e929dec9942d3ceb71d8"}]}"#.into());
    doc["units"].as_array_mut().unwrap().push(engine);
    doc["files"].as_array_mut().unwrap().push(serde_json::json!({
        "file_id": "transcribe-macos-arm64",
        "url": "https://github.com/timoncool/transcribe.cpp/releases/download/engine-0.1.4/libtranscribe_engine-macos-arm64.dylib",
        "bytes": 9012648,
        "sha256": "2a5204cd63156a58ac476610acdb0333bddf929dc9b941da422e8ba703a2e17c",
        "marker": "transcribe-engine-cpu/libtranscribe_engine.dylib",
        "contents": [],
        "role": "library",
        "root": "models",
        "path": "transcribe-engine-cpu/libtranscribe_engine.dylib",
        "mirrors": [],
        "extract": "none"
    }));
    doc
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::component_sessions::{Action, Request, Sessions};
    use crate::components::packages::Snapshot;
    use crate::engines::{acpp, recognition};
    use serde_json::{json, Value};
    use speech_setup::package_catalogue as pkg;
    use std::fs;

    const REVIEW: &str = "studio-engine-274d105e";
    const LEGACY: &str = "engine-0.1.4";

    use super::super::release_transcribe::historical_source as source;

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
        assert!(!registry.host.adapters.iter().any(|adapter| adapter.protocol == "transcribe"));
        assert!(!registry.owners.iter().flatten().any(|owner| RETIRED.contains(owner)));
        registry.host
    }

    #[test]
    fn eng_remove_review_and_original_metal_release_are_not_installable() {
        let doc = pkg::parse(&serde_json::to_vec(&source()).unwrap()).unwrap();
        let ids = [CPU.to_owned()];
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
                    assert!(doc.resolve(&host, &ids).is_err());
                    let previous = [(ids[0].clone(), LEGACY.to_owned())].into_iter().collect();
                    assert!(doc.resolve_exact(&host, &ids, &previous).is_err());
                }
            }
        }
    }

    #[test]
    fn eng_remove_metal_rejects_original_wrong_abi_protocol_and_qwen_layout() {
        let host = host("macos", "aarch64", "metal", Build::Metal);
        let ids = [CPU.to_owned()];
        let pins = [(ids[0].clone(), LEGACY.to_owned())].into_iter().collect();
        for (field, value) in [
            ("abi", "0.1.4"),
            ("abi", "0.4.2"),
            ("protocol", "qwen"),
            ("path", "qwen3-tts/libqwen.dylib"),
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
            assert_eq!(doc.resolve_exact(&host, &ids, &pins).unwrap_err().code, "unsupported_protocol");
        }
    }

    #[test]
    fn eng_remove_neither_tag_nor_container_digest_grants_a_release() {
        let doc = source();
        let unit = doc["units"].as_array().unwrap().iter().find(|u| u["unit_id"] == CPU).unwrap();
        let review = unit["releases"].as_array().unwrap().iter().find(|r| r["release_id"] == REVIEW).unwrap();
        let reason: Value = serde_json::from_str(review["reason"].as_str().unwrap()).unwrap();
        let rows = reason["review"].as_array().unwrap();
        assert_eq!(rows.len(), 9);
        let original: pkg::FileEntry = serde_json::from_value(doc["files"].as_array().unwrap().last().unwrap().clone()).unwrap();
        assert_eq!(original.marker_bytes(), Some(9_012_648));
        assert_eq!(original.sha256, "2a5204cd63156a58ac476610acdb0333bddf929dc9b941da422e8ba703a2e17c");
        assert_eq!(original.path, "transcribe-engine-cpu/libtranscribe_engine.dylib");
        for (id, backend, build) in [
            (CPU, "cpu", Build::Cpu), (RETIRED[1], "cuda13", Build::Cuda13),
            (RETIRED[2], "cuda12", Build::Cuda12), (RETIRED[3], "vulkan", Build::Vulkan),
        ] {
            for name in [format!("transcribe-linux-{backend}-x64.tar.gz"), format!("transcribe-windows-{backend}-x64.zip")]
                .into_iter().chain((build == Build::Cpu).then(|| "libtranscribe_engine-macos-arm64.dylib".to_owned()))
            {
                let row = rows.iter().find(|r| r["file"] == name).unwrap();
                let sha = row["sha256"].as_str().unwrap();
                assert_eq!(sha.len(), 64);
                assert!(!doc["files"].as_array().unwrap().iter().any(|f| f["sha256"] == sha));
                assert_eq!(row["excluded"] == true, build == Build::Cuda12);
                let (os, arch, target, build) = if name.ends_with(".dylib") {
                    ("macos", "aarch64", "metal", Build::Metal)
                } else if name.ends_with(".zip") {
                    ("windows", "x86_64", backend, build)
                } else {
                    ("linux", "x86_64", backend, build)
                };
                let host = host(os, arch, target, build);
                let asset = super::super::release_acpp::descriptor(&host, build).unwrap();
                assert_ne!(asset.sha256, sha);
                assert_ne!(asset.size, row["bytes"].as_u64().unwrap());
                let mut candidate = unit.clone();
                candidate["unit_id"] = json!(id);
                let release = &mut candidate["releases"][0];
                release["builds"][0]["os"] = json!(os);
                release["builds"][0]["arch"] = json!(arch);
                release["builds"][0]["backend"] = json!(target);
                release["builds"][0]["variant"] = json!(target);
                let mut file = doc["files"].as_array().unwrap().last().unwrap().clone();
                let library = match os {
                    "windows" => "transcribe.dll",
                    "linux" => "libtranscribe.so",
                    "macos" => "libtranscribe_engine.dylib",
                    _ => unreachable!(),
                };
                file["path"] = json!(format!("{id}/{library}"));
                file["marker"] = file["path"].clone();
                file["sha256"] = json!(sha);
                file["bytes"] = row["bytes"].clone();
                file["url"] = json!(format!("https://github.com/timoncool/transcribe.cpp/releases/download/{REVIEW}/{name}"));
                assert_ne!(file["url"], asset.url);
                let mut forged = json!({"format":1,"units":[candidate],"files":[file]});
                for identity in ["274d105e", "0000000000000000000000000000000000000000",
                    reason["local_measurement"]["source_sha"].as_str().unwrap(), sha] {
                    forged["units"][0]["releases"][0]["version"] = json!(identity);
                    forged["units"][0]["releases"][0]["reason"] = json!(json!({
                        "source_sha": identity, "header_version": "0.1.4", "abi": "0.1.4",
                        "members": [library], "device_matrix": [target]
                    }).to_string());
                    let catalogue = pkg::parse(&serde_json::to_vec(&forged).unwrap()).unwrap();
                    let pins = [(id.to_owned(), LEGACY.to_owned())].into_iter().collect();
                    assert_eq!(catalogue.resolve_exact(&host, &[id.into()], &pins).unwrap_err().code, "unsupported_protocol");
                }
            }
        }
    }

    #[test]
    fn eng_remove_refused_engine_never_displaces_pinned_ultra() {
        use sha2::{Digest, Sha256};

        let mut doc = source();
        let model = recognition::model("parakeet-ultra").unwrap();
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
        let build = if cfg!(target_os = "macos") { Build::Metal } else { Build::Cpu };
        let refuse = || {
            for (release, code) in [(LEGACY, "unsupported_family"), (REVIEW, "withdrawn")] {
                let error = sessions.prepare(Request {
                    unit_id: CPU.into(), release_id: release.into(), variant: "metal".into(),
                    digest: catalogue.digest(), action: Action::Update, offline: true,
                }).err().unwrap();
                assert_eq!(error.downcast_ref::<pkg::Error>().unwrap().code, code);
            }
            assert!(acpp::selected(&sessions.pin().unwrap(), CPU).unwrap().is_none());
        };
        refuse();
        let choice = catalogue.resolve(build, &[model.component.into()], &Default::default(), Default::default()).unwrap();
        let plan = sessions.prepare(Request {
            unit_id: model.component.into(), release_id: choice.choices()[0].release_id.clone(),
            variant: "q8_0".into(), digest: catalogue.digest(), action: Action::Update, offline: true,
        }).unwrap();
        let path = acpp_server::recognition::model_path(&import.path().join("models"), model);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, b"GGUFTest").unwrap();
        assert_eq!(plan.import_from_dir(import.path()).unwrap_err().to_string(), "offline_import_failed");
        fs::write(path, weights).unwrap();
        plan.import_from_dir(import.path()).unwrap();
        let snapshot = sessions.pin().unwrap();
        let (unit, member) = recognition::recognition_member(model.id).unwrap();
        let before = snapshot.acquire(unit).unwrap().lookup(&member).unwrap();
        let mut config = acpp::config(root.path(), Vec::new(), build);
        acpp::bind_model(&mut config, model.id, &before).unwrap();
        let running = std::sync::Arc::new(config);
        refuse();
        for job in [snapshot, sessions.pin().unwrap()] {
            let lease = acpp::selected(&job, unit).unwrap().unwrap();
            assert_eq!(lease.generation(), plan.generation());
            let path = lease.lookup(&member).unwrap();
            assert_eq!(path, before);
            assert_eq!(fs::read(&path).unwrap(), weights);
            let mut next = acpp::config(root.path(), Vec::new(), build);
            acpp::bind_model(&mut next, model.id, &path).unwrap();
            let kept = acpp::shared_or_start(next, model.id, Some(running.clone()),
                |s| s, |_| true, |_| panic!("restarted the selected generation")).unwrap();
            assert!(std::sync::Arc::ptr_eq(&running, &kept));
        }
    }
}
