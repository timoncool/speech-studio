use super::*;
use acpp_server::asset::{self, Asset};

pub(super) fn descriptor(host: &Host, build: Build) -> Option<Asset> {
    use asset::legacy::*;
    match (host.os.as_str(), host.arch.as_str(), host.backend.as_str(), build) {
        ("windows", "x86_64", "cpu", Build::Cpu) => Some(SERVER_WIN_CPU),
        ("windows", "x86_64", "cuda12", Build::Cuda12) => Some(SERVER_WIN_CUDA12),
        ("windows", "x86_64", "cuda13", Build::Cuda13) => Some(SERVER_WIN_CUDA13),
        ("windows", "x86_64", "vulkan", Build::Vulkan) => Some(SERVER_WIN_VULKAN),
        ("linux", "x86_64", "cpu", Build::Cpu) => Some(SERVER_LINUX_CPU),
        ("linux", "x86_64", "cuda12", Build::Cuda12) => Some(SERVER_LINUX_CUDA12),
        ("linux", "x86_64", "cuda13", Build::Cuda13) => Some(SERVER_LINUX_CUDA13),
        ("linux", "x86_64", "vulkan", Build::Vulkan) => Some(SERVER_LINUX_VULKAN),
        ("macos", "aarch64", "metal", Build::Metal) => Some(SERVER_MACOS),
        _ => None,
    }
}

pub(super) fn register(registry: &mut Registry, build: Build, asset: Asset) {
    let id = match build {
        Build::Cuda13 => "audiocpp-cuda13",
        Build::Cuda12 => "audiocpp-cuda12",
        Build::Cpu => "audiocpp-cpu",
        Build::Vulkan => "audiocpp-vulkan",
        Build::Metal => "audiocpp-metal",
    };
    let (archive, program) = if asset.file.ends_with(".zip") {
        ("_server.zip", "audiocpp_server.exe")
    } else {
        ("_server.tar.gz", "audiocpp_server")
    };
    registry.register(Some(id), Kind::Engine, "audio", "audiocpp", "v1", "server",
        file("server", Root::Tools, &format!("{}/{archive}", build.folder()), Extract::Flat, &[(program, "program")]));
}

#[cfg(test)]
mod tests {
    use super::*;
    use super::super::tests::catalogue;
    use crate::components::{capabilities, packages::Snapshot};
    use crate::engines::acpp;
    use serde_json::{json, Value};
    use speech_setup::package_catalogue as pkg;
    use std::{fs, sync::Arc};

    const REVIEW: &str = "server-9ffd5b13";

    struct Archive {
        os: &'static str,
        backend: &'static str,
        build: Build,
        file: &'static str,
        bytes: u64,
        sha256: &'static str,
        members: &'static [(&'static str, u64, &'static str)],
    }

    fn profile(os: &str, arch: &str, backend: &str) -> Registry {
        Registry {
            host: Host {
                os: os.into(), arch: arch.into(), backend: backend.into(),
                variants: Default::default(), features: Default::default(),
                driver: None, libc: None, adapters: Vec::new(),
            },
            owners: Vec::new(),
        }
    }

    #[test]
    fn only_dub_targets_have_a_server() {
        let mut unsupported = profile("linux", "aarch64", "cpu");
        super::super::register(&mut unsupported, Build::Cpu);
        assert!(!unsupported.host.adapters.iter().any(|a| a.protocol == "audiocpp"));
        for os in ["windows", "linux", "macos"] {
            for arch in ["x86_64", "aarch64"] {
                for row in ARCHIVES {
                    let registry = profile(os, arch, row.backend);
                    let asset = descriptor(&registry.host, row.build);
                    assert_eq!(asset.is_some(), matches!((os, arch, row.build),
                        ("macos", "aarch64", Build::Metal)
                        | ("windows" | "linux", "x86_64", Build::Cpu | Build::Vulkan | Build::Cuda12 | Build::Cuda13)));
                    if (os, arch) == (std::env::consts::OS, std::env::consts::ARCH) {
                        let current = row.build.server();
                        assert_eq!(asset.is_some(), current.is_some());
                        if let (Some(legacy), Some(current)) = (asset, current) {
                            if row.build == Build::Metal {
                                assert_eq!(legacy, current);
                            } else {
                                assert_ne!(legacy.sha256, current.sha256);
                                let source = catalogue();
                                let published = source["files"].as_array().unwrap().iter()
                                    .find(|file| file["url"] == current.url).unwrap();
                                assert_eq!(published["bytes"], current.size);
                                assert_eq!(published["sha256"], current.sha256);
                            }
                        }
                    }
                }
            }
        }
        assert!(descriptor(&profile("linux", "x86_64", "cuda12").host, Build::Cuda13).is_none());
    }

    #[test]
    fn eng_remove_server_markers_require_the_unpacked_program_not_the_archive() {
        let manifest = crate::setup::manifest();
        for build in [Build::Cpu, Build::Vulkan, Build::Cuda12, Build::Cuda13, Build::Metal] {
            let Some(asset) = build.server() else { continue };
            if matches!(build, Build::Cuda12 | Build::Cuda13) && build != speech_setup::build::build()
                && speech_setup::build::build_for("gpu") != Ok(build)
            {
                continue;
            }
            let component = manifest.iter().find(|component|
                component.files.iter().any(|file| file.url == asset.url)).unwrap();
            let archive = component.files.iter().find(|file| file.url == asset.url).unwrap();
            assert_eq!((archive.size, archive.sha256), (asset.size, asset.sha256));
            let program = if cfg!(windows) { "audiocpp_server.exe" } else { "audiocpp_server" };
            let expected = format!("tools/{}/{program}", build.folder());
            assert!(component.markers.iter().any(|marker| marker.rel == expected));
            assert!(!component.markers.iter().any(|marker| marker.rel == archive.dest_rel));
            let root = tempfile::tempdir().unwrap();
            let path = root.path().join(archive.dest_rel);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, b"not an unpacked server").unwrap();
            assert!(!crate::setup::component_status(root.path(), component).installed);
        }
    }

    #[test]
    fn eng_remove_reviewed_archives_cannot_claim_the_server_contract() {
        let source = catalogue();
        let audio = source["units"].as_array().unwrap().iter().find(|u| u["unit_id"] == "audio8").unwrap();
        let weights = source["files"].as_array().unwrap().iter().find(|f| f["file_id"] == "audio8-weights").unwrap();
        let mut targets = std::collections::BTreeSet::new();
        for row in ARCHIVES {
            let mac = row.os == "macos";
            let arch = if mac { "aarch64" } else { "x86_64" };
            assert!(targets.insert((row.os, arch, row.backend)));
            let mut registry = profile(row.os, arch, row.backend);
            let old = descriptor(&registry.host, row.build).unwrap();
            assert_eq!(old.file, row.file);
            let previous = if mac { "server-6d6cb6a5" } else { "server-b257ecbf" };
            assert!(old.url.contains(&format!("/{previous}/")));
            assert_ne!(old.sha256, row.sha256);
            register(&mut registry, row.build, old);
            let id = format!("audiocpp-{}", row.backend);
            assert_eq!(registry.owners, [Some(id.as_str())]);
            assert_eq!(speech_setup::build::component_for(row.build, row.build), "higgs-engine");
            let windows = row.os == "windows";
            let archive = if windows { "_server.zip" } else { "_server.tar.gz" };
            let program = if windows { "audiocpp_server.exe" } else { "audiocpp_server" };
            let folder = row.build.folder();
            let contents: Vec<_> = row.members.iter().map(|&(name, bytes, sha256)| {
                // Project only the tar root prefix for layout comparison, never for extraction.
                let path = if windows { name } else { name.strip_prefix("./").unwrap() };
                assert!(!path.contains('/'));
                let role = if path == program { "program".into() } else { path.to_ascii_lowercase() };
                json!({"path":path,"bytes":bytes,"sha256":sha256,"role":role})
            }).collect();
            let mut doc = json!({
                "format":1,
                "files":[{"file_id":"archive","root":"tools","role":"server","extract":"flat",
                    "url":old.url.replace(previous, REVIEW),"bytes":row.bytes,"sha256":row.sha256,
                    "path":format!("{folder}/{archive}"),"marker":format!("{folder}/{program}"),"contents":contents}],
                "units":[{"unit_id":id,"family":"audio","kind":"engine",
                    "label":{"en":"Audio","ru":"Audio","zh":"Audio","es":"Audio","fr":"Audio","pt":"Audio"},
                    "releases":[{"release_id":REVIEW,"version":REVIEW,"order":1,"protocol":"audiocpp","abi":"v1",
                        "builds":[{"os":row.os,"arch":arch,"backend":row.backend,"variant":"server",
                            "roles":[{"role":"server","file_id":"archive"}],"needs":[]}]}]}]
            });
            let catalogue = pkg::parse(&serde_json::to_vec(&doc).unwrap()).unwrap();
            let error = catalogue.resolve(&registry.host, &[id.clone()]).unwrap_err();
            assert_eq!(error.code, "layout_denied", "{}", row.file);
            assert_eq!(error.release_id.as_deref(), Some(REVIEW));
            let mut impersonator = doc.clone();
            impersonator["files"][0]["contents"].as_array_mut().unwrap()
                .retain(|entry| entry["role"] == "program");
            let retired = match row.build {
                Build::Cpu | Build::Metal => "transcribe-engine-cpu",
                Build::Cuda12 => "transcribe-engine-cuda12",
                Build::Cuda13 => "transcribe-engine",
                Build::Vulkan => "transcribe-engine-vulkan",
            };
            impersonator["units"][0]["unit_id"] = json!(retired);
            let masked = pkg::parse(&serde_json::to_vec(&impersonator).unwrap()).unwrap();
            let ids = [retired.to_owned()];
            let error_masked = masked.resolve_scoped(&registry.host, &ids, &Default::default(),
                |i, unit| registry.accepts(i, unit)).unwrap_err();
            assert_eq!(error_masked.code, "unsupported_family");
            assert!(Snapshot::fixture(masked).resolve(row.build, &ids,
                &Default::default(), Default::default()).is_err());
            impersonator["units"][0]["unit_id"] = json!(id);
            impersonator["files"][0]["path"] = json!(format!("qwen3-tts/{archive}"));
            impersonator["files"][0]["marker"] = json!(format!("qwen3-tts/{program}"));
            let misplaced = pkg::parse(&serde_json::to_vec(&impersonator).unwrap()).unwrap();
            assert_eq!(misplaced.resolve(&registry.host, std::slice::from_ref(&id)).unwrap_err().code, "layout_denied");
            for (field, value, code) in [
                ("abi", "0.1.4", "unsupported_abi"),
                ("protocol", "transcribe", "unsupported_protocol"),
                ("protocol", "qwen", "unsupported_protocol"),
            ] {
                let mut changed = doc.clone();
                changed["units"][0]["releases"][0][field] = json!(value);
                let rejected = pkg::parse(&serde_json::to_vec(&changed).unwrap()).unwrap();
                assert_eq!(rejected.resolve_scoped(&registry.host, std::slice::from_ref(&id),
                    &Default::default(), |i, unit| registry.accepts(i, unit)).unwrap_err().code, code);
            }
            let snapshot = Snapshot::fixture(catalogue);
            assert!(snapshot.resolve(row.build, std::slice::from_ref(&id), &Default::default(), Default::default()).is_err());

            super::super::register_models(&mut registry);
            let mut consumer = audio.clone();
            let mut dependent = consumer["releases"][0].clone();
            dependent["release_id"] = json!("requires-review");
            dependent["version"] = json!("requires-review");
            dependent["order"] = json!(2);
            dependent["builds"][0]["needs"] = json!([{"unit_id":id,"release_id":REVIEW,"abi":"v1"}]);
            consumer["releases"].as_array_mut().unwrap().push(dependent);
            doc["units"].as_array_mut().unwrap().push(consumer);
            doc["files"].as_array_mut().unwrap().push(weights.clone());
            let combined = pkg::parse(&serde_json::to_vec(&doc).unwrap()).unwrap();
            let plan = combined.resolve_scoped(&registry.host, &["audio8".into()], &Default::default(),
                |index, unit| registry.accepts(index, unit)).unwrap();
            assert_eq!(plan.units.len(), 1);
            assert_eq!(plan.units[0].release_id, audio["releases"][0]["release_id"].as_str().unwrap());
            assert_eq!(plan.units[0].skipped[0].cause, error);
            assert_eq!(plan.bytes, weights["bytes"].as_u64().unwrap());
            assert_eq!(plan.files[0].path, weights["path"].as_str().unwrap());

            let file: pkg::FileEntry = serde_json::from_value(doc["files"][0].clone()).unwrap();
            let marker = file.contents.iter().find(|m| m.role == "program").unwrap();
            assert_eq!(file.marker_bytes(), Some(marker.bytes));
            assert_ne!(marker.bytes, file.bytes);
            assert_ne!(marker.sha256, file.sha256);
            let mut altered = file.clone();
            altered.sha256 = old.sha256.into();
            assert!(!file.same_execution(&altered));
            let mut oversized = file.clone();
            oversized.contents.iter_mut().find(|m| m.role == "program").unwrap().bytes += 1;
            assert_eq!(oversized.marker_bytes(), Some(marker.bytes + 1));
            assert!(!file.same_execution(&oversized));
            if !mac {
                let private = if windows { "ggml.dll" } else { "libggml.so.0" };
                let mut missing = file.clone();
                let index = missing.contents.iter().position(|m| m.path == private).unwrap();
                let mut other = missing.contents.remove(index);
                assert!(!file.same_execution(&missing));
                other.path = format!("qwen3-tts/{private}");
                for position in [0, missing.contents.len()] {
                    let mut foreign = missing.clone();
                    foreign.contents.insert(position, other.clone());
                    assert!(!file.same_execution(&foreign));
                }
            }
            let runtime = match row.os {
                "windows" => "vcruntime140.dll",
                "linux" => "libgomp.so.1",
                "macos" => "audiocpp_server",
                _ => unreachable!(),
            };
            let mut altered = file.clone();
            altered.contents.iter_mut().find(|m| m.path == runtime).unwrap().sha256 = "0".repeat(64);
            assert!(!file.same_execution(&altered));
            altered.contents.retain(|m| m.path != runtime);
            assert!(!file.same_execution(&altered));
        }
        assert_eq!(targets.len(), 9);
    }

    #[test]
    fn metal_binary_exceeds_the_app_minimum() {
        let config: Value = serde_json::from_str(include_str!(
            "../../../../../../desktop/src-tauri/tauri.macos-release.conf.json"
        )).unwrap();
        let minimum = config["bundle"]["macOS"]["minimumSystemVersion"].as_str().unwrap();
        let mut version: Vec<u32> = minimum.split('.').map(|v| v.parse().unwrap()).collect();
        version.resize(3, 0);
        assert_eq!(version, [13, 0, 0]);
        let metal = ARCHIVES.iter().find(|a| a.build == Build::Metal).unwrap();
        let binary = metal.members.iter().find(|m| m.0 == "./audiocpp_server").unwrap();
        // LC_BUILD_VERSION of this arm64 member, not the deployment target of the app.
        assert_eq!(binary.2, "ad47e3bf7443323930880981b22a735a95b9a90ba193427d6b774f53df2134c2");
        assert!([13, 3, 0] > [version[0], version[1], version[2]]);
    }

    #[test]
    fn gigaam_live_pairs_are_not_new_capability_grants() {
        use acpp_server::Mode::{Offline, Streaming};
        let specs = capabilities::audio_specs();
        assert!(specs.contains(&(acpp::ULTRA, "parakeet_tdt", "asr", Offline)));
        assert!(specs.contains(&(acpp::live_id(acpp::ULTRA).unwrap(), "parakeet_tdt", "asr", Streaming)));
        assert!(acpp_server::recognition::model("parakeet-ultra").is_some());
        let dir = tempfile::tempdir().unwrap();
        let mut config = acpp::config(dir.path(), Vec::new(), Build::Cpu);
        for (id, live) in [(acpp::GIGAAM, "gigaam-v4-live"), (acpp::GIGAAM_MULTILINGUAL, "gigaam-multilingual-live")] {
            let path = acpp_server::recognition::model_path(dir.path(), acpp_server::recognition::model(id).unwrap());
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(&path, b"GGUF").unwrap();
            acpp::bind_model(&mut config, live, &path).unwrap();
            for (model, mode) in [(id, Offline), (live, Streaming)] {
                let entry = config.models.iter().find(|m| m.id == model).unwrap();
                assert_eq!(entry.path, path);
                assert_eq!(entry.mode, mode);
                assert!(specs.contains(&(model, "gigaam_asr", "asr", mode)));
                if model == live {
                    assert_eq!(entry.session_options["gigaam_asr.future_context_ms"], "320");
                    assert!(!entry.session_options.contains_key("gigaam_asr.vad_model_path"));
                }
                let route = capabilities::route("audio.cpp", &entry.family, model, "asr", mode, true);
                assert_eq!(route["usable"], false);
                assert_eq!(route["running"], false);
            }
        }
        let mut running = config.clone();
        running.exe = dir.path().join(".speech-generations/old/audiocpp_server");
        let running = Arc::new(running);
        config.exe = dir.path().join(".speech-generations/new/audiocpp_server");
        let denied = acpp::shared_or_start(config, acpp::GIGAAM, Some(running.clone()),
            |s| s, |_| true, |_| panic!("replaced a live process"));
        assert_eq!(denied.unwrap_err(), "audio: restart_required");
        let kept = acpp::shared_or_start((*running).clone(), acpp::GIGAAM, Some(running.clone()),
            |s| s, |_| true, |_| panic!("restarted the selected generation")).unwrap();
        assert!(Arc::ptr_eq(&running, &kept));
    }

    #[test]
    #[cfg(all(target_arch = "x86_64", any(windows, target_os = "linux")))]
    fn offline_audio_generation_checks_hash_cancel_and_rollback() {
        use crate::app::component_sessions::{Action, Request, Sessions};
        use sha2::{Digest, Sha256};

        let source = catalogue();
        let mut unit = source["units"].as_array().unwrap().iter().find(|u| u["unit_id"] == "audio8").unwrap().clone();
        let mut file = source["files"].as_array().unwrap().iter().find(|f| f["file_id"] == "audio8-weights").unwrap().clone();
        let weights = b"GGUFtest";
        file["bytes"] = json!(weights.len());
        file["sha256"] = json!(Sha256::digest(weights).iter().map(|b| format!("{b:02x}")).collect::<String>());
        let mut next = unit["releases"][0].clone();
        let first_id = next["release_id"].as_str().unwrap().to_owned();
        next["release_id"] = json!("second");
        next["version"] = json!("second");
        next["order"] = json!(2);
        unit["releases"].as_array_mut().unwrap().push(next);
        let doc = json!({"format":1,"units":[unit],"files":[file]});
        let catalogue = pkg::parse(&serde_json::to_vec(&doc).unwrap()).unwrap();
        let registry = Registry::new(Build::Cpu, catalogue.units());
        let plan = catalogue.resolve(&registry.host, &["audio8".into()]).unwrap();
        assert_eq!(plan.units[0].release_id, "second");
        assert_eq!(plan.bytes, weights.len() as u64);
        let profile = tempfile::tempdir().unwrap();
        let import = tempfile::tempdir().unwrap();
        let path = import.path().join(plan.files[0].root.destination(&plan.files[0].path));
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        let sessions = Sessions::open(profile.path());
        sessions.set_fixture(Snapshot::fixture(catalogue));
        let prepare = |id: &str, action| sessions.prepare(Request {
            unit_id: "audio8".into(), release_id: id.into(), variant: "q8_0".into(),
            digest: sessions.catalogue().digest(), action, offline: true,
        }).unwrap();
        let selected = || sessions.pin().unwrap().acquire("audio8").unwrap().generation().to_owned();
        let first = prepare(&first_id, Action::Update);
        let transfer = first.transfer().unwrap();
        let error = speech_setup::fetch_plan(&transfer, &|| true, &|_| (), || Ok((None, ())),
            || panic!("published after cancellation"), |_| ()).unwrap_err();
        assert_eq!(error.code, speech_setup::CANCELLED);
        assert!(!first.status().unwrap().verified);
        fs::write(&path, weights).unwrap();
        first.import_from_dir(import.path()).unwrap();
        assert_eq!(selected(), first.generation());
        let second = prepare("second", Action::Update);
        assert_eq!(second.local_bytes().unwrap(), second.selection().bytes());
        for invalid in [b"GGUF".as_slice(), b"GGUFTest".as_slice()] {
            fs::write(&path, invalid).unwrap();
            assert_eq!(second.import_from_dir(import.path()).unwrap_err().to_string(), "offline_import_failed");
            assert_eq!(selected(), first.generation());
        }
        fs::write(&path, weights).unwrap();
        second.import_from_dir(import.path()).unwrap();
        assert_eq!(selected(), second.generation());
        let downloads = crate::app::Downloads::open(profile.path());
        prepare(&first_id, Action::Rollback).execute(&downloads).unwrap();
        assert_eq!(selected(), first.generation());
    }

    // Offline review evidence from acpp9.json for studio 9ffd5b1323ebfbccccf2d6382edb49c4cc5e1f5a.
    // These are not trusted adapters, installable releases or wire protocol declarations.
    const ARCHIVES: &[Archive] = &[
        Archive {
            os: "linux", backend: "cpu", build: Build::Cpu,
            file: "audiocpp-server-linux-cpu-x64.tar.gz", bytes: 39819946,
            sha256: "cc6bf3724196830ff592294e8e20a2bca01e554865d4690b883de7d82795aeaa",
            members: &[
                ("./libggml-cpu-x64.so", 1117776, "208866ce7313a523cecb3abc9bce2ad33b73c597aadd0fcec3822f72e810972d"),
                ("./libggml-cpu-cannonlake.so", 1556024, "a85b617bd837daac80d0f40b30a1e5ff59771ada6f58b2a6ac247513bc1fa8ab"),
                ("./libggml-cpu-icelake.so", 1551928, "24efca8d04140a968e88301d45e9fbbc3628170da6525c7882a93e07a0288e45"),
                ("./libggml-cpu-ivybridge.so", 1343040, "cf8e689ef2678d722d532a2579f1ca087e524379ff6903878a9d6cb2adc30e30"),
                ("./libggml-cpu-haswell.so", 1396280, "6e8489a55b1759d6c25be6f42c0abc023a934b38392bd84fa76efda4eb621423"),
                ("./libggml-base.so.0.12.0", 983520, "1e8bd5109110278ed7708569b8a8c7ceb6880590c936cff8966154e4da441505"),
                ("./libggml.so", 60896, "bca242a8003926cd5fc0c79aefb4cb96b57c2debc8d35f53203ff9f498409d4b"),
                ("./libggml-base.so.0", 983520, "1e8bd5109110278ed7708569b8a8c7ceb6880590c936cff8966154e4da441505"),
                ("./libggml-cpu-skylakex.so", 1556024, "f0723fee3e7bd97ffefc6e51200543a7e979f1be60e414dc9303a34e81e849f2"),
                ("./libggml-cpu-sapphirerapids.so", 1815240, "c8c2b35fca0704bce3b2b89f1d102140f97bb20b5e6e85fe80fa8df1141ea652"),
                ("./libggml-cpu-alderlake.so", 1396280, "a5dbedea2bab7593462e196b5085034b9ef496d6f6aca114be6473a94bb82ccd"),
                ("./audiocpp_server", 76394936, "e483bd84a872a2c76aba647a798d9cfc726233425123f6542898075f959109e3"),
                ("./libgomp.so.1", 298776, "544381767564b4b770c51855c0b1cb39ad46e3ff41f8c2e92978c42e3a7b4fa6"),
                ("./libggml-cpu-piledriver.so", 1338936, "b3fe4c339c27404868b5b078418f208d5e8e5d45097a954272bfa875f3f670b9"),
                ("./libggml-cpu-cascadelake.so", 1551928, "278a1c360e622eb76a13b5d4cf8221d7e3bddab88db1818abec19a5242bf1dda"),
                ("./libggml-cpu-sse42.so", 1125952, "aa78cb1e4bf8c5896acf63e989582fdf5c89ef7ed21989a947c2007108e35f95"),
                ("./libggml-cpu-sandybridge.so", 1334848, "248782081f6e477bec1e206bbed3dda5838e77f1206c2e2fb49562ac2c11dfc0"),
                ("./libggml.so.0.12.0", 60896, "bca242a8003926cd5fc0c79aefb4cb96b57c2debc8d35f53203ff9f498409d4b"),
                ("./libggml-base.so", 983520, "1e8bd5109110278ed7708569b8a8c7ceb6880590c936cff8966154e4da441505"),
                ("./libggml.so.0", 60896, "bca242a8003926cd5fc0c79aefb4cb96b57c2debc8d35f53203ff9f498409d4b"),
                ("./libggml-cpu-cooperlake.so", 1551928, "ecd2054a7a31193e5df59759b9f5553495e491abe72e054c78918687c2b21fe5"),
                ("./libggml-cpu-zen4.so", 1551928, "9e4d3941e7284cac963f73cf9188892b398e3132171d4af68232970df597c391"),
            ],
        },
        Archive {
            os: "linux", backend: "cuda12", build: Build::Cuda12,
            file: "audiocpp-server-linux-cuda12-x64.tar.gz", bytes: 207551084,
            sha256: "b6731a693f0f8f889504e332095c7e6ad4f49bd89adc7c1ab8db3409b84f1515",
            members: &[
                ("./libggml-cpu-x64.so", 1117776, "df80249c55f037e6e2d82bcf9bac32730ab3044ab01a0e10e506bf0a6c5fa37e"),
                ("./libggml-cpu-cannonlake.so", 1556024, "f51e680f8e9f9db29dbfd0181ab033b9f1d4212b3830c6c529fdccdef8ec85a1"),
                ("./libggml-cpu-icelake.so", 1551928, "4b5ddae3d4d7db6e7d5af0f8eb249db6e0626b2c63f560d1194f221620cd72f0"),
                ("./libggml-cpu-ivybridge.so", 1343040, "d1acffd4bb0689e2bf38ab4557fef035420dbdfc5acdabc2f9cc1bcb5d26de3e"),
                ("./libggml-cpu-haswell.so", 1396280, "b0ddaec484cfa46c4cb0c37721670b036c3c70af54fdb9f826f87c3be6a2fa80"),
                ("./libggml-base.so.0.12.0", 983520, "1165059730c839e95f53ec16b1a2d25a6e7800d0317e6fc865c310160b4767eb"),
                ("./libggml.so", 60896, "19568533ddb3e6b167a90314058443780f9528e75e3956003d5414b63b0b4624"),
                ("./libggml-base.so.0", 983520, "1165059730c839e95f53ec16b1a2d25a6e7800d0317e6fc865c310160b4767eb"),
                ("./libggml-cpu-skylakex.so", 1556024, "7f87d01ddd41e0edcd91ad9d3f2f96345157b4bdbd86a2e649b0fac248569e99"),
                ("./libggml-cpu-sapphirerapids.so", 1815240, "1b8634dc019d1d94e9a4d01dc42da1c87cda82dae91e8f64398b9292a36560fa"),
                ("./libggml-cpu-alderlake.so", 1396280, "ddce6a9b3e59baa26e3e13944e0fb00f1ffe130a6d9268a1a2d1dc01c1df360e"),
                ("./audiocpp_server", 77489240, "1a0f8d51a25901fb4484f60dfcd4eb8480ca64ec380c761a80582e35e342bb87"),
                ("./libgomp.so.1", 298776, "92da9020425dac4bac9737cc8f5f74d9df382e349a4514415e897e5f6740da9c"),
                ("./libggml-cpu-piledriver.so", 1338936, "d320361ba0d0993651756f89b5cf3907bac4452f8f3b8f93c890ed1e388dfa8d"),
                ("./libggml-cpu-cascadelake.so", 1551928, "3bfdd42c87b0d21ebaa3886c7f19cb877144c4284cd1d9e0b9ccd40ff535e9a2"),
                ("./libggml-cuda.so", 188189288, "ad706f210eec70d025c41e4cffef66db0723a07e855e9f5318f68e4a7786be1c"),
                ("./libggml-cpu-sse42.so", 1125952, "12a204138e9fb0bb6ab9ac11b11e5f6e73dda07e7e454dea458dcfcbdbbbcda1"),
                ("./libggml-cpu-sandybridge.so", 1334848, "683ed1f43765510a4c8ece5ead220d714a2f929a0b12f6e12341576ac6faf878"),
                ("./libggml.so.0.12.0", 60896, "19568533ddb3e6b167a90314058443780f9528e75e3956003d5414b63b0b4624"),
                ("./libggml-base.so", 983520, "1165059730c839e95f53ec16b1a2d25a6e7800d0317e6fc865c310160b4767eb"),
                ("./libggml.so.0", 60896, "19568533ddb3e6b167a90314058443780f9528e75e3956003d5414b63b0b4624"),
                ("./libggml-cpu-cooperlake.so", 1551928, "fced431312700c187c9f2cf6e6a4197894770a992be9c2cc07618ed4ecde2427"),
                ("./libggml-cpu-zen4.so", 1551928, "4ec6941dd25c8c45535bd660f0467849a55c1fb7da8826c81e9f8b3bbc18327b"),
            ],
        },
        Archive {
            os: "linux", backend: "cuda13", build: Build::Cuda13,
            file: "audiocpp-server-linux-cuda13-x64.tar.gz", bytes: 159885283,
            sha256: "a0e5732e0d3cd3e3a1f6eb5b2b8319bfd5eaaf0b038c62526ef219182aa215d2",
            members: &[
                ("./libggml-cpu-x64.so", 1117776, "100e4202e57b31a0dda1e49c8a493e40b9f982924f2c2feaa73632b2abfb3385"),
                ("./libggml-cpu-cannonlake.so", 1556024, "04265bb0c931094232ad5507620fd66ab772966052005724b1861dc68098ec6a"),
                ("./libggml-cpu-icelake.so", 1551928, "4346ac55ecd8f370b320042e127f10c717c7f9d536bbdd3aa76fec8fe0d0e414"),
                ("./libggml-cpu-ivybridge.so", 1343040, "bb2b00836612e4651ada8db9f4c0d0a1f0fed0c96e1b6945ec54cbf2ed630e59"),
                ("./libggml-cpu-haswell.so", 1396280, "8d81ded795c217562c92024abe45d4a8c4022d18477b5a778430ff96467845e4"),
                ("./libggml-base.so.0.12.0", 983520, "e71aa52c1014e2231de126809ef4e83df137518b0ebc5fa079ca95f5ca6f359c"),
                ("./libggml.so", 60896, "c3cd9c3c15bca50d673db39332757f19432a699dbad31d0a20dcd29e94954b02"),
                ("./libggml-base.so.0", 983520, "e71aa52c1014e2231de126809ef4e83df137518b0ebc5fa079ca95f5ca6f359c"),
                ("./libggml-cpu-skylakex.so", 1556024, "56db701f8e2328b0f27b888832f7b5655de55f37914ab865b2990a3e8cde86e8"),
                ("./libggml-cpu-sapphirerapids.so", 1815240, "327c5f49a3e8a5da5607ba1a0df135f4b5a53d2984de31f0b863ec5563024cb8"),
                ("./libggml-cpu-alderlake.so", 1396280, "4780a332d20256fa43770c1265fbdb60ea893588c8974a494d0a0eec00786503"),
                ("./audiocpp_server", 77157480, "0e60508614966e0ea76fa7e698b4d5d8afe2922ab84ed31a676a4ca73a10a2da"),
                ("./libgomp.so.1", 298776, "d46f9225c1883039e8a6853e6d96ca1af11d034ce186a090952e4a7c8a7c2fdc"),
                ("./libggml-cpu-piledriver.so", 1338936, "317dc3fcd1139be7ef33b11ff55e187646430ad9c697b3638340a52e917c08f6"),
                ("./libggml-cpu-cascadelake.so", 1551928, "c705d64b0b94b2f423f42837014840e2cacc89ef1265f4873eeb7908636b37ad"),
                ("./libggml-cuda.so", 144142056, "b1ed2437b3586990eb8e267963f42bec288623774e9acd185522e3a46523db08"),
                ("./libggml-cpu-sse42.so", 1125952, "8293fbf23876c1526a29afbb94593a705166e9dfe55664b0edec76e8eddd5e8f"),
                ("./libggml-cpu-sandybridge.so", 1334848, "9ce36a7ce2bd5628d3d4174a1dbfb91b0337f9f96d2fbec170fd41d7938a3ea1"),
                ("./libggml.so.0.12.0", 60896, "c3cd9c3c15bca50d673db39332757f19432a699dbad31d0a20dcd29e94954b02"),
                ("./libggml-base.so", 983520, "e71aa52c1014e2231de126809ef4e83df137518b0ebc5fa079ca95f5ca6f359c"),
                ("./libggml.so.0", 60896, "c3cd9c3c15bca50d673db39332757f19432a699dbad31d0a20dcd29e94954b02"),
                ("./libggml-cpu-cooperlake.so", 1551928, "df09b1f002fe6b8aa978c6e02d550740296abc30665db17ccce9ce6be59bf8d6"),
                ("./libggml-cpu-zen4.so", 1551928, "bacad407dce876bbbbcc76e9506d08a547d4f920dd1f7d15ea67d594d5fb8ba9"),
            ],
        },
        Archive {
            os: "linux", backend: "vulkan", build: Build::Vulkan,
            file: "audiocpp-server-linux-vulkan-x64.tar.gz", bytes: 57401574,
            sha256: "ee717130751862cbae5bec063833daf016e1760b4d88cfd465cf331ab5f562b5",
            members: &[
                ("./libggml-cpu-x64.so", 1117776, "208866ce7313a523cecb3abc9bce2ad33b73c597aadd0fcec3822f72e810972d"),
                ("./libggml-cpu-cannonlake.so", 1556024, "a85b617bd837daac80d0f40b30a1e5ff59771ada6f58b2a6ac247513bc1fa8ab"),
                ("./libggml-cpu-icelake.so", 1551928, "24efca8d04140a968e88301d45e9fbbc3628170da6525c7882a93e07a0288e45"),
                ("./libggml-cpu-ivybridge.so", 1343040, "cf8e689ef2678d722d532a2579f1ca087e524379ff6903878a9d6cb2adc30e30"),
                ("./libggml-cpu-haswell.so", 1396280, "6e8489a55b1759d6c25be6f42c0abc023a934b38392bd84fa76efda4eb621423"),
                ("./libggml-base.so.0.12.0", 983520, "1e8bd5109110278ed7708569b8a8c7ceb6880590c936cff8966154e4da441505"),
                ("./libggml.so", 60896, "bca242a8003926cd5fc0c79aefb4cb96b57c2debc8d35f53203ff9f498409d4b"),
                ("./libggml-base.so.0", 983520, "1e8bd5109110278ed7708569b8a8c7ceb6880590c936cff8966154e4da441505"),
                ("./libggml-cpu-skylakex.so", 1556024, "f0723fee3e7bd97ffefc6e51200543a7e979f1be60e414dc9303a34e81e849f2"),
                ("./libggml-cpu-sapphirerapids.so", 1815240, "c8c2b35fca0704bce3b2b89f1d102140f97bb20b5e6e85fe80fa8df1141ea652"),
                ("./libggml-vulkan.so", 58715128, "8bb12f89a82355b6476e54c59b08ceb421f6b85a82e5861bcd1a855a8df1d0d0"),
                ("./libggml-cpu-alderlake.so", 1396280, "a5dbedea2bab7593462e196b5085034b9ef496d6f6aca114be6473a94bb82ccd"),
                ("./audiocpp_server", 76394936, "8a0b85b967f6900f5e107a41b644464f8ddd0897425baa181658ccefe7942ca6"),
                ("./libgomp.so.1", 298776, "544381767564b4b770c51855c0b1cb39ad46e3ff41f8c2e92978c42e3a7b4fa6"),
                ("./libggml-cpu-piledriver.so", 1338936, "b3fe4c339c27404868b5b078418f208d5e8e5d45097a954272bfa875f3f670b9"),
                ("./libggml-cpu-cascadelake.so", 1551928, "278a1c360e622eb76a13b5d4cf8221d7e3bddab88db1818abec19a5242bf1dda"),
                ("./libggml-cpu-sse42.so", 1125952, "aa78cb1e4bf8c5896acf63e989582fdf5c89ef7ed21989a947c2007108e35f95"),
                ("./libggml-cpu-sandybridge.so", 1334848, "248782081f6e477bec1e206bbed3dda5838e77f1206c2e2fb49562ac2c11dfc0"),
                ("./libggml.so.0.12.0", 60896, "bca242a8003926cd5fc0c79aefb4cb96b57c2debc8d35f53203ff9f498409d4b"),
                ("./libggml-base.so", 983520, "1e8bd5109110278ed7708569b8a8c7ceb6880590c936cff8966154e4da441505"),
                ("./libggml.so.0", 60896, "bca242a8003926cd5fc0c79aefb4cb96b57c2debc8d35f53203ff9f498409d4b"),
                ("./libggml-cpu-cooperlake.so", 1551928, "ecd2054a7a31193e5df59759b9f5553495e491abe72e054c78918687c2b21fe5"),
                ("./libggml-cpu-zen4.so", 1551928, "9e4d3941e7284cac963f73cf9188892b398e3132171d4af68232970df597c391"),
            ],
        },
        Archive {
            os: "macos", backend: "metal", build: Build::Metal,
            file: "audiocpp-server-macos-arm64-metal.tar.gz", bytes: 23212724,
            sha256: "4b47f58225504dc505a36ecf6ef5762d51167b1ee29e3fbece6d244f141efc3c",
            members: &[
                ("./LICENSE", 10277, "b9523d48ad1651a1ad4d14764212cf224eea3dc350061e6cf701afd586610af7"),
                ("./audiocpp_server", 57729744, "ad47e3bf7443323930880981b22a735a95b9a90ba193427d6b774f53df2134c2"),
            ],
        },
        Archive {
            os: "windows", backend: "cpu", build: Build::Cpu,
            file: "audiocpp-server-win-cpu-x64.zip", bytes: 24966297,
            sha256: "92715061f44645bb99047fa3ab3074ebac42168db9724b33bbcfbffb4f98c29c",
            members: &[
                ("audiocpp_server.exe", 46838784, "5de38dace1fd0d2207f6f689a770ba75d1d870e7e2cc31799a37e205c8610bd7"),
                ("ggml-base.dll", 732160, "1cbb7b2d38df4bda008312707b25243dcfa0fadcf4905df5b38adda9c1439eea"),
                ("ggml-cpu-alderlake.dll", 1034240, "17b8ee1924388c9344b24b98a31c07ca5bed704c44b416e519f56b4dd6a4f92b"),
                ("ggml-cpu-cannonlake.dll", 1149952, "960f1fff32cf14f7d388f55c3b42b533f8351be9cf9bbd41503f8eb4e1568d85"),
                ("ggml-cpu-cascadelake.dll", 1146368, "14cf6e3795cbf54cb84bab6bdeda7de3a7899fed3e1a8da2e667e0389ce711ea"),
                ("ggml-cpu-haswell.dll", 1036288, "e45815b15ab8b62d8dd1613f7ff5dbcf05e01bcf4c4d6a070068a8177788b897"),
                ("ggml-cpu-icelake.dll", 1146368, "675dcaefef2301f4b47fa838b9cc88d80c01902c977913cbc0e98d73edec9730"),
                ("ggml-cpu-sandybridge.dll", 1000960, "ef7507fdd6ed88ba2425bd974242c920358cc93120e22991023f60d5b790b4ba"),
                ("ggml-cpu-skylakex.dll", 1149952, "b6599cce2b1757cda85a10d27d34ffd03bfc14f90e7d13581582325b99baf620"),
                ("ggml-cpu-sse42.dll", 862720, "54ef2093ecb8afd2ce5ce429c0cc5118568637b806e2720c839c45259e0206df"),
                ("ggml-cpu-x64.dll", 868352, "c77e03ea52a4ee9a1707459567a8059ec61a1cade34b39cfc7de98f076b3b73d"),
                ("ggml.dll", 68608, "c7aee88d1dcb1951a6bbf48f13ca16089d4fd778f6fdca727c30da76f179845b"),
                ("msvcp140_1.dll", 35696, "1c6522f4d005539109aa040f063659704bfda94a224142f50942573cfbcf7ec9"),
                ("msvcp140_codecvt_ids.dll", 31080, "695dbb4921cc1536429d238488cbee73581357a2fa05bb5c87b0f6ae48efcaca"),
                ("msvcp140.dll", 652136, "59d325227321d52b9a523ea401ce6787a5d59f78229a0ff3a6f124e5d3445685"),
                ("vcomp140.dll", 213864, "294397f642d824a97de354aa625f993a97f34d729eca1bde56d5a897ae574888"),
                ("vcruntime140_1.dll", 50544, "a14b4a42a2c6df04d6d53a8340816023d953406f7f3d94996c7cab30c414ff63"),
                ("vcruntime140.dll", 176488, "eb1ee979bf02324712346e5bdbfc59c785388bc50d18cc2688aae4b0734915a0"),
            ],
        },
        Archive {
            os: "windows", backend: "cuda12", build: Build::Cuda12,
            file: "audiocpp-server-win-cuda12-x64.zip", bytes: 191717901,
            sha256: "d13dfe1ef8f374dcd7b342055f5e107b85f0a6f0f4f6377dccf4cad06c970241",
            members: &[
                ("audiocpp_server.exe", 47622656, "c24fd9f1ff2ecb42342aec21755f2f8dab42d59f24fc541dd81422a90b82b8d4"),
                ("ggml-base.dll", 697344, "a6ad8f1e5a01521a8583b0ac2aa01e3d850011e28b868d47c7b4909fa52e09fb"),
                ("ggml-cpu-alderlake.dll", 980480, "76ec17f30aecb0e914f078fd3fc327f62a42c37033c90be406b15ac20fbdbdf3"),
                ("ggml-cpu-cannonlake.dll", 1083904, "771e5d0e8a0848b8e8e7da8737837b52d277da367ac8d6d00914f46a8020aaa7"),
                ("ggml-cpu-cascadelake.dll", 1082880, "5905ff075aea444e93c59b347b607b9c28f6f55638c692faf3d1e41359f361c8"),
                ("ggml-cpu-haswell.dll", 982016, "1b727a4e7943e5c62475867527ae27edfe050312a77965e812e99def6a8c6854"),
                ("ggml-cpu-icelake.dll", 1082880, "616926d8a9d73778f6f300a47c42c94885b3499d921ca6359116e57a66cbe953"),
                ("ggml-cpu-sandybridge.dll", 923136, "4f06be961213595825ce39d642d2ed068c692df6d284a9b299de6809bcd75089"),
                ("ggml-cpu-skylakex.dll", 1083904, "fbd5f322c2892fd65e2a90337561de606af99eb9d7174ca89171933abb374ec6"),
                ("ggml-cpu-sse42.dll", 842752, "40a2bf7a2d249eb1a22b873e266430e691c0b122d00a1025189a96caaa512284"),
                ("ggml-cpu-x64.dll", 844800, "8654965209aca5c8c37ec66b53be9a7309968911751db2806a6ebfe1dbdfad19"),
                ("ggml-cuda.dll", 179741696, "b3be35cff90b108af117d471d6c3b70880b5ef7976e8644c04a4bb35b50d8114"),
                ("ggml.dll", 66560, "54935ac6f66fe9981a9e4a01e54b3f72e4cb536d4129cf3d24075c7d528170a5"),
                ("msvcp140_1.dll", 35696, "1c6522f4d005539109aa040f063659704bfda94a224142f50942573cfbcf7ec9"),
                ("msvcp140_codecvt_ids.dll", 31080, "695dbb4921cc1536429d238488cbee73581357a2fa05bb5c87b0f6ae48efcaca"),
                ("msvcp140.dll", 652136, "59d325227321d52b9a523ea401ce6787a5d59f78229a0ff3a6f124e5d3445685"),
                ("vcomp140.dll", 213864, "294397f642d824a97de354aa625f993a97f34d729eca1bde56d5a897ae574888"),
                ("vcruntime140_1.dll", 50544, "a14b4a42a2c6df04d6d53a8340816023d953406f7f3d94996c7cab30c414ff63"),
                ("vcruntime140.dll", 176488, "eb1ee979bf02324712346e5bdbfc59c785388bc50d18cc2688aae4b0734915a0"),
            ],
        },
        Archive {
            os: "windows", backend: "cuda13", build: Build::Cuda13,
            file: "audiocpp-server-win-cuda13-x64.zip", bytes: 144000434,
            sha256: "cd60679e8d7124325f4731697ce79589cf3b6c7fae9cfb025f3fe551708814d2",
            members: &[
                ("audiocpp_server.exe", 47531520, "dbfc682a15e630929a9a1efec90fd2654eb83c6743a8dd76188d73bef39fdd47"),
                ("ggml-base.dll", 732160, "b2363e91f5c8f0456f7d8c6e3944f298e6971405f763941358130b51c1707afd"),
                ("ggml-cpu-alderlake.dll", 1034240, "30fe2260e319b9eea354671c89b0fcbf11069c6991895adb50e69b59746b78bc"),
                ("ggml-cpu-cannonlake.dll", 1149952, "c6f3dc63a23ad6aad2270c493337e96675521ffd0c9ee93c0a35788d0ef692e7"),
                ("ggml-cpu-cascadelake.dll", 1146368, "7a9ce9e8d981a20e74be68794107106b58eeea890e61a6ca1c30ec5a6ab65a95"),
                ("ggml-cpu-haswell.dll", 1036288, "9547baad8c7dcedd093be1e8d6abed549048e383a72cc234492bbb306495f7e6"),
                ("ggml-cpu-icelake.dll", 1146368, "9b7e74fe14658b80a521134c2d9c1d4f919cfa048034d5f2e93b482eb36f52ea"),
                ("ggml-cpu-sandybridge.dll", 1000960, "70b59310fd6af919bc7673c2e8e545f04eb0ef54d8e1965882d45eed5ff0207b"),
                ("ggml-cpu-skylakex.dll", 1149952, "1e8accdd9b091a5dd98db9b330f816b6d1bc54080711b06bd9875ba8bdf6e3dc"),
                ("ggml-cpu-sse42.dll", 862720, "a241a568a555b53550a36b71451d6174953bfb9f8b9a9ce1600dba485e767cf4"),
                ("ggml-cpu-x64.dll", 868352, "82690a8ce12e6166b0250cab5e7fab2c7392c9d38a62506f3a9a3e299b1d9af2"),
                ("ggml-cuda.dll", 131558400, "95f3327e94c3e39cc9b609459f1c36e2ca39fd0bf5f7406ca1508bb31ca85adb"),
                ("ggml.dll", 68608, "d4808c24f1ad566e3928e07d7536ff669d60ad8f4d4a65b4bf3631988a086ae7"),
                ("msvcp140_1.dll", 35696, "1c6522f4d005539109aa040f063659704bfda94a224142f50942573cfbcf7ec9"),
                ("msvcp140_codecvt_ids.dll", 31080, "695dbb4921cc1536429d238488cbee73581357a2fa05bb5c87b0f6ae48efcaca"),
                ("msvcp140.dll", 652136, "59d325227321d52b9a523ea401ce6787a5d59f78229a0ff3a6f124e5d3445685"),
                ("vcomp140.dll", 213864, "294397f642d824a97de354aa625f993a97f34d729eca1bde56d5a897ae574888"),
                ("vcruntime140_1.dll", 50544, "a14b4a42a2c6df04d6d53a8340816023d953406f7f3d94996c7cab30c414ff63"),
                ("vcruntime140.dll", 176488, "eb1ee979bf02324712346e5bdbfc59c785388bc50d18cc2688aae4b0734915a0"),
            ],
        },
        Archive {
            os: "windows", backend: "vulkan", build: Build::Vulkan,
            file: "audiocpp-server-win-vulkan-x64.zip", bytes: 42250919,
            sha256: "907d052df5372803c884f2f6332996b06d5937caca7db5d021b80113d02afd33",
            members: &[
                ("audiocpp_server.exe", 46838784, "8b3beb5ab6b2e562cb5d34e0791c05cb9e77ae06dd0d9d8a141287ec208e0043"),
                ("ggml-base.dll", 732160, "f1d76e90f331dc0a6b4a232d93a65fafd94ff3b273b1be1f3553c0e4acb0baf0"),
                ("ggml-cpu-alderlake.dll", 1034240, "a4fd71efebcc28375e4bb488b244ad713a833429e1b7d503e2bb96606cb48a49"),
                ("ggml-cpu-cannonlake.dll", 1149952, "ceb5f544407aaf754bf0e5ad6bba68598cf1e6426e9a44939b1b785be5619812"),
                ("ggml-cpu-cascadelake.dll", 1146368, "c03100389af5f25f31e08b7e2d8b66c8fd0db503423a273ee8f6e1177f790ee2"),
                ("ggml-cpu-haswell.dll", 1036288, "9e392ff42e8bd7a84e3098e34b58e2a4eab360e4dab562307840be8f1217812a"),
                ("ggml-cpu-icelake.dll", 1146368, "fe905ca0ae3dcabdfbf2aea0c3cc6689be40494f9197a166d848e733ffad7127"),
                ("ggml-cpu-sandybridge.dll", 1000960, "b062ba0cefbc2012e671aaf8b1837f4f7ffb489210b6970d3a78a34b70107bf8"),
                ("ggml-cpu-skylakex.dll", 1149952, "486fb96cb1e9dfe3868dd34513dd73429ee64e54448f650f9d63d74c96736b70"),
                ("ggml-cpu-sse42.dll", 862720, "c6b48b0a728ac604f15a96e269c4544421b1e9d06c31a63c3cd0b9a4b504fdac"),
                ("ggml-cpu-x64.dll", 868352, "0b96a0bbfb1126d212150b08d36e107cf777a97d6aaccd9675b398fffe4b8566"),
                ("ggml-vulkan.dll", 57737728, "4d7f629cb9344f6bdbc356e8c080cce3b117a0b07cbd7d325b97e492c5330526"),
                ("ggml.dll", 68608, "efec4216c8da35ebbef898effdf945b83c5dc649e7388bd37a43f2a236d5a4e5"),
                ("msvcp140_1.dll", 35696, "1c6522f4d005539109aa040f063659704bfda94a224142f50942573cfbcf7ec9"),
                ("msvcp140_codecvt_ids.dll", 31080, "695dbb4921cc1536429d238488cbee73581357a2fa05bb5c87b0f6ae48efcaca"),
                ("msvcp140.dll", 652136, "59d325227321d52b9a523ea401ce6787a5d59f78229a0ff3a6f124e5d3445685"),
                ("vcomp140.dll", 213864, "294397f642d824a97de354aa625f993a97f34d729eca1bde56d5a897ae574888"),
                ("vcruntime140_1.dll", 50544, "a14b4a42a2c6df04d6d53a8340816023d953406f7f3d94996c7cab30c414ff63"),
                ("vcruntime140.dll", 176488, "eb1ee979bf02324712346e5bdbfc59c785388bc50d18cc2688aae4b0734915a0"),
            ],
        },
    ];
}
