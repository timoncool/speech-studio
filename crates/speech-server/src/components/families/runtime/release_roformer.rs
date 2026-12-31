use super::*;
use dub_sep::asset::Build as Engine;
use crate::engines::separation_target::Bundle;
use std::path::Path;

impl Bundle {
    pub(crate) fn manifest(build: Engine) -> anyhow::Result<Vec<speech_setup::Component>> {
        let manifest = crate::setup::manifest();
        #[cfg(windows)]
        if build == Engine::Cuda12 {
            use speech_setup::{Component, Delivery, Marker};
            // The default manifest omits CUDA 12 when the first card runs CUDA 13.
            let mut all = manifest;
            for pin in speech_setup::windows_downloads().into_iter()
                .filter(|p| p.id == build.component() || Some(p.id) == build.runtime_component())
            {
                all.retain(|c| c.id != pin.id);
                let markers: &'static [Marker] = if pin.id == build.component() {
                    &[Marker { rel: "tools/bsroformer-cuda12/bs_roformer-cli.exe", expect: 0 }]
                } else {
                    &[
                        Marker { rel: "models/cuda12-runtime/cudart64_12.dll", expect: 0 },
                        Marker { rel: "models/cuda12-runtime/cublas64_12.dll", expect: 0 },
                        Marker { rel: "models/cuda12-runtime/cublasLt64_12.dll", expect: 0 },
                        Marker { rel: "models/cuda12-runtime/cufft64_11.dll", expect: 0 },
                    ]
                };
                all.push(Component { id: pin.id, name: pin.id.into(), purpose: pin.id.into(),
                    requirement: pin.requirement, delivery: Delivery::Download, files: pin.files,
                    size: pin.files.iter().map(|f| f.size).sum(), markers, external_url: None });
            }
            return Ok(all);
        }
        anyhow::ensure!(build.engine().is_some(), "backend_unavailable");
        Ok(manifest)
    }

    pub(crate) fn installed(root: &Path, models: &Path, build: Engine, unit: Option<&str>)
        -> anyhow::Result<Self>
    {
        Self::legacy_subset(root, models, build, unit, None, build.runtime_component())
    }

    pub(crate) fn legacy_subset(root: &Path, models: &Path, build: Engine, unit: Option<&str>,
        program: Option<std::path::PathBuf>, runtime: Option<&str>) -> anyhow::Result<Self>
    {
        use anyhow::{ensure, Context};
        let asset = build.engine().context("backend_unavailable")?;
        let legacy_cli = program.is_none();
        let cli = program.unwrap_or_else(|| dub_sep::engine_cli_of(root, build.name()));
        #[cfg(target_os = "macos")]
        if std::fs::metadata(&cli)?.len() == 258_304
            && speech_setup::sha256_file(&cli, &crate::jobs::cancelled)?.context("cancelled")?
                == "378c1519bf1e5c44922a9100edb7d8572e293c52e691748c2f0fdba49fd9ee5b"
        {
            // A previously selected generation may have moved between hosts.
            // Don't impose these install names on a different CLI build.
            ensure!(speech_sys::macos::features().any(|f| f == "macos-15"), "missing_feature: macos-15");
            for &(source, alias) in speech_setup::BSR_MACOS_DYLIBS {
                ensure!(cli.with_file_name(source).is_file() && cli.with_file_name(alias).is_file(), "missing_runtime: {alias}");
            }
        }
        if legacy_cli {
            ensure!(cli == root.join(asset.archive).with_file_name(dub_sep::ENGINE_CLI_FILE), "unverified_cli");
        }
        let ids: Vec<_> = legacy_cli.then_some(build.component()).into_iter().chain(runtime)
            .chain(unit).map(str::to_owned).collect();
        let mut bundle = Self { cli, files: Vec::new(), managed: Vec::new(), runtime_dirs: Vec::new() };
        if ids.is_empty() { return Ok(bundle); }
        let transfer = speech_setup::TransferPlan::full(root, models, Self::manifest(build)?, &ids)?;
        // Speech ships a newer Windows release than dub-sep's download catalogue.
        ensure!(!legacy_cli || transfer.pins().iter().any(|pin| pin.dest_rel == asset.archive), "pin_mismatch");
        for pin in transfer.pins() {
            if pin.extract != speech_setup::Extract::None {
                let path = speech_setup::MoveWriter::generation_source(root, models, &format!("{}.json", pin.dest_rel))?;
                let receipt: serde_json::Value = serde_json::from_slice(&std::fs::read(path)?)?;
                ensure!(receipt["digests"].as_object().is_some_and(|d| !d.is_empty()), "missing_member_digests");
            }
            bundle.files.extend(transfer.identities(pin.dest_rel)?);
        }
        ensure!(!legacy_cli || bundle.files.iter().any(|(rel, _)| root.join(rel) == bundle.cli), "unverified_cli");
        ensure!(transfer.intact(&crate::jobs::cancelled)?, "invalid_installation");
        if runtime.is_some() {
            let directory = Self::runtime_directory(build, |member| {
                ensure!(bundle.files.iter().any(|(rel, _)| rel == member), "missing_runtime");
                Ok(speech_setup::MoveWriter::generation_source(root, models, member)?)
            })?;
            bundle.runtime_dirs.push(directory);
        }
        Ok(bundle)
    }
}

// Reserve engine IDs even on hosts without a matching archive adapter.
pub(super) fn reserved_engine(id: &str) -> bool {
    Engine::ALL.into_iter().any(|engine| engine.component() == id)
}

pub(super) fn register(registry: &mut Registry) {
    for (quant, unit, path) in crate::engines::models::SEP_WEIGHTS {
        registry.register(Some(unit), Kind::Model, "runtime", "bsroformer", "gguf",
            &quant.to_ascii_lowercase(), file("weights", Root::Models, path, Extract::None, &[]));
    }

    if registry.host.macos_shared_cpu() && registry.host.features.contains("macos-15") {
        let mut rule = file("archive", Root::Tools, "bsroformer-cpu/_engine.tar.xz", Extract::Flat,
            &[("bs_roformer-cli", "program")]);
        for &(source, alias) in speech_setup::BSR_MACOS_DYLIBS {
            rule.members.insert(source.into(), source.into());
            rule.members.insert(alias.into(), alias.into());
        }
        registry.register(Some(Engine::Cpu.component()), Kind::Engine, "runtime", "bsroformer-cli",
            "cli-v1", "bundle-cpu", rule);
    }
    if registry.host.arch != "x86_64" {
        return;
    }
    let Some(engine) = Engine::ALL.into_iter().find(|engine| engine.name() == registry.host.backend)
        else { return };
    let (archive, program, libraries, gpu): (_, _, &[&str], _) = match registry.host.os.as_str() {
        "windows" => ("_engine.zip", "bs_roformer-cli.exe", &[
            "ggml-base.dll", "ggml-cpu-alderlake.dll", "ggml-cpu-cannonlake.dll",
            "ggml-cpu-cascadelake.dll", "ggml-cpu-haswell.dll", "ggml-cpu-icelake.dll",
            "ggml-cpu-sandybridge.dll", "ggml-cpu-skylakex.dll", "ggml-cpu-sse42.dll",
            "ggml-cpu-x64.dll", "ggml.dll",
        ], match engine {
            Engine::Cpu => None,
            Engine::Vulkan => Some("ggml-vulkan.dll"),
            Engine::Cuda12 | Engine::Cuda13 => Some("ggml-cuda.dll"),
        }),
        "linux" => ("_engine.tar.gz", "bs_roformer-cli", &[
            "libggml-base.so.0", "libggml-cpu-alderlake.so", "libggml-cpu-cannonlake.so",
            "libggml-cpu-cascadelake.so", "libggml-cpu-cooperlake.so", "libggml-cpu-haswell.so",
            "libggml-cpu-icelake.so", "libggml-cpu-ivybridge.so", "libggml-cpu-piledriver.so",
            "libggml-cpu-sandybridge.so", "libggml-cpu-sapphirerapids.so", "libggml-cpu-skylakex.so",
            "libggml-cpu-sse42.so", "libggml-cpu-x64.so", "libggml-cpu-zen4.so",
            "libggml.so.0", "libgomp.so.1",
        ], match engine {
            Engine::Cpu => None,
            Engine::Vulkan => Some("libggml-vulkan.so"),
            Engine::Cuda12 | Engine::Cuda13 => Some("libggml-cuda.so"),
        }),
        _ => return,
    };
    let folder = if engine == Engine::Cuda13 {
        "bsroformer".to_owned()
    } else {
        format!("bsroformer-{}", engine.name())
    };
    let mut rule = file("archive", Root::Tools, &format!("{folder}/{archive}"), Extract::Flat,
        &[(program, "program")]);
    for name in libraries.iter().copied().chain(gpu) {
        rule.members.insert(name.into(), name.to_ascii_lowercase());
    }
    registry.register(Some(engine.component()), Kind::Engine, "runtime", "bsroformer-cli", "cli-v1",
        &format!("bundle-{}", engine.name()), rule);
}

#[cfg(test)]
mod engine_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::components::packages::Snapshot;
    use crate::engines::models;
    use serde_json::{json, Value};
    use speech_setup::package_catalogue as pkg;

    pub(super) fn packages() -> Value {
        let source: Value = serde_json::from_str(include_str!(concat!(
            env!("CARGO_MANIFEST_DIR"), "/../../distribution/components-src/runtime.json"
        ))).unwrap();
        json!({"format":1, "files":source["files"], "units":source["units"]})
    }

    #[test]
    fn platform_pins_are_not_executable_member_proofs() {
        #[cfg(windows)]
        let downloads = speech_setup::windows_downloads();
        for (os, engine, bytes, sha256) in [
            ("windows", Engine::Cuda13, 119_910_622_u64,
                "151d8d38a2159107c17c9b528261a0be89d5f85a73110594056e938697b64d1b"),
            ("windows", Engine::Cuda12, 173_175_311_u64,
                "a7df43938ce9aebe6106768214076b4194af40d0ca9dfa98ea70252903ebecc2"),
            ("windows", Engine::Vulkan, 25_702_070_u64,
                "12ca40c094e1feb69b4c9de512c694681ed7bed55260c6d86bd1e6755ae58755"),
            ("windows", Engine::Cpu, 3_047_972_u64,
                "d2fa6bbfd7174edb23114f1774aa9039c59207e8163f2af1adb1a0e573e1c2cf"),
            ("linux", Engine::Cuda13, 123_464_218_u64,
                "807f59113f17eb706bc7289155bdf507d05ae01650a5c2ccd9685f5574e9cd04"),
            ("linux", Engine::Cuda12, 177_134_761_u64,
                "82540c02b5a9730137b0059ffda8c0c79b589a649af554dff1f88867a6c7444d"),
            ("linux", Engine::Vulkan, 28_805_838_u64,
                "d0b6acc7b4b05c453bbfe99ea8154251fde4d96b2edd957fdab6e596f7a64927"),
            ("linux", Engine::Cpu, 5_849_988_u64,
                "65eb3cf26dfed0a23f01906a9f179ae7ab503f2bdac4f411e49ec902a5addafd"),
            ("macos", Engine::Cpu, 636_996_u64,
                "d0fc45181d31dcceea99c3828378f4a7376e52e7fdbc43e29a07e806785b4c9a"),
        ] {
            let backend = engine.name();
            let (tag, filename, extension, cli) = match os {
                "windows" => ("studio-0.1.2", format!("BSRoformer-windows-{backend}-x64.zip"),
                    "zip", "bs_roformer-cli.exe"),
                "linux" => ("studio-0.1.1", format!("BSRoformer-linux-{backend}-x64.tar.gz"),
                    "tar.gz", "bs_roformer-cli"),
                "macos" => ("v0.1.0", "BSRoformer-macos-arm64.tar.xz".into(),
                    "tar.xz", "bs_roformer-cli"),
                _ => unreachable!(),
            };
            let owner = if os == "macos" { "chenmozhijin" } else { "timoncool" };
            let url = format!("https://github.com/{owner}/BSRoformer.cpp/releases/download/{tag}/{filename}");
            let folder = if engine == Engine::Cuda13 { "bsroformer".into() } else { format!("bsroformer-{backend}") };
            if os == std::env::consts::OS {
                #[cfg(windows)]
                let actual = {
                    let download = downloads.iter().find(|d| d.id == engine.component()).unwrap();
                    assert_eq!(download.files.len(), 1);
                    let pin = &download.files[0];
                    (pin.url, pin.size, pin.sha256, pin.dest_rel)
                };
                #[cfg(not(windows))]
                let actual = {
                    let pin = engine.engine().unwrap();
                    (pin.url, pin.size, pin.sha256, pin.archive)
                };
                let archive = format!("tools/{folder}/_engine.{extension}");
                assert_eq!(actual, (url.as_str(), bytes, sha256, archive.as_str()));
                assert_eq!(dub_sep::ENGINE_CLI_FILE, cli);
            }

            let mut doc = packages();
            let generation = format!("{folder}/{tag}");
            doc["files"].as_array_mut().unwrap().push(json!({
                "file_id":engine.component(), "role":"engine", "root":"tools",
                "path":format!("{generation}/_engine.{extension}"), "url":url,
                "bytes":bytes, "sha256":sha256, "extract":"flat", "marker":null, "contents":[]
            }));
            assert_eq!(pkg::parse(&serde_json::to_vec(&doc).unwrap()).unwrap_err().code, "missing_contents");
        }
    }

    #[test]
    fn selected_weights_and_cli_are_independent_unicode_paths() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("Проект с пробелами");
        let models = root.join("models");
        std::fs::create_dir_all(models.join("bsroformer")).unwrap();
        let selection = json!({"sep_backend":"cpu","local_backend":"gpu","sep":"Q5_0"});
        let active = models.join("active.json");
        let before = serde_json::to_vec(&selection).unwrap();
        std::fs::write(&active, &before).unwrap();
        assert_eq!(models::sep_components(&models).unwrap(), [Engine::Cpu.component()]);
        let cli = models::sep_cli(&root, &models).unwrap();
        assert_eq!(cli, root.join("tools/bsroformer-cpu").join(dub_sep::ENGINE_CLI_FILE));
        let weights = models.join(SEP_WEIGHTS[1].2);
        std::fs::write(&weights, b"abc").unwrap();
        let selected = models::resolve_sep(&models, &selection);
        if let Some(external) = std::env::var_os("SPEECH_STUDIO_BSROFORMER_MODEL") {
            assert_eq!(selected, std::path::PathBuf::from(external));
        } else {
            assert_eq!(selected, weights);
        }
        assert!(!cli.exists());
        let input = root.join("Запись голоса.wav");
        let output = root.join("Две дорожки");
        let args = [weights.as_os_str(), input.as_os_str(), output.as_os_str()];
        let mut command = std::process::Command::new(&cli);
        command.args(args);
        assert_eq!(command.get_program(), cli.as_os_str());
        assert!(command.get_args().eq(args));

        std::fs::create_dir_all(cli.parent().unwrap()).unwrap();
        std::fs::write(&cli, b"fixture").unwrap();
        std::fs::remove_file(&weights).unwrap();
        assert!(cli.is_file());
        assert!(!models::sep_weights(&models, &selection, |_, _| Ok(None)).unwrap().exists());
        assert_eq!(std::fs::read(active).unwrap(), before);
    }

    #[test]
    fn exact_quant_and_host_requirements_fail_closed() {
        let ids = ["roformer".into()];
        for (field, value, reason) in [
            ("backend", json!("unknown"), "backend_unavailable"),
            ("arch", json!("aarch64"), "arch_unavailable"),
            ("variant", json!("q5_0"), "variant_unavailable"),
            ("requirements", json!({"features":["avx2"]}), "missing_feature"),
            ("requirements", json!({"min_driver":[999]}), "driver_required"),
        ] {
            let mut doc = packages();
            let build = &mut doc["units"][0]["releases"][0]["builds"][0];
            build["os"] = json!(std::env::consts::OS);
            build["arch"] = json!("x86_64");
            build["backend"] = json!("cpu");
            build[field] = value;
            let catalogue = pkg::parse(&serde_json::to_vec(&doc).unwrap()).unwrap();
            let mut registry = Registry::new(Build::Cpu, catalogue.units());
            registry.host.arch = "x86_64".into();
            registry.host.features.clear();
            let error = catalogue.resolve_scoped(&registry.host, &ids, &Default::default(),
                |index, unit| registry.accepts(index, unit)).unwrap_err();
            assert_eq!(error.code, reason);
        }
        let mut doc = packages();
        doc["units"][0]["releases"][0]["abi"] = json!("foreign");
        let snapshot = Snapshot::fixture(pkg::parse(&serde_json::to_vec(&doc).unwrap()).unwrap());
        let error = snapshot.resolve(Build::Cpu, &ids, &Default::default(), Default::default()).err().unwrap();
        assert!(error.to_string().starts_with("unsupported_abi"));
    }

    #[test]
    fn offline_update_checks_sha_and_rollback_preserves_selection() {
        use crate::app::component_sessions::{Action, Request, Sessions};
        use std::fs;

        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let models = root.join("models");
        fs::create_dir_all(models.join("bsroformer")).unwrap();
        let active = models.join("active.json");
        let settings = br#"{"sep_backend":"cpu","sep":"Q8_0"}"#;
        fs::write(&active, settings).unwrap();
        let mut doc = packages();
        doc["files"][0]["bytes"] = json!(3);
        doc["files"][0]["sha256"] = json!("ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad");
        let releases = doc["units"][0]["releases"].as_array_mut().unwrap();
        releases[0]["release_id"] = json!("test-a");
        let mut second = releases[0].clone();
        second["release_id"] = json!("test-b");
        second["version"] = json!("fixture-b");
        second["order"] = json!(2);
        releases.push(second);
        let sessions = Sessions::open(root);
        sessions.set_fixture(Snapshot::fixture(pkg::parse(&serde_json::to_vec(&doc).unwrap()).unwrap()));
        let downloads = crate::app::Downloads::open(root);
        let prepare = |release: &str, action| sessions.prepare(Request {
            unit_id: "roformer".into(), release_id: release.into(), variant: "q8_0".into(),
            digest: sessions.catalogue().digest(), action, offline: true,
        }).unwrap();
        let source = models.join(SEP_WEIGHTS[0].2);
        fs::write(&source, b"abc").unwrap();
        let first = prepare("test-a", Action::Update);
        first.execute(&downloads).unwrap();
        let current = || {
            let snapshot = sessions.pin().unwrap();
            let lease = snapshot.acquire("roformer").unwrap();
            let member = lease.lookup(&format!("models/{}", SEP_WEIGHTS[0].2)).unwrap();
            assert_ne!(member, source);
            assert!(member.starts_with(root));
            assert_eq!(fs::read(member).unwrap(), b"abc");
            lease.generation().to_owned()
        };
        assert_eq!(current(), first.generation());
        fs::write(&source, b"bad").unwrap();
        let update = prepare("test-b", Action::Update);
        assert_eq!(update.selection().bytes(), 3);
        let donor = sessions.pin().unwrap().acquire("roformer").unwrap()
            .lookup(&format!("models/{}", SEP_WEIGHTS[0].2)).unwrap();
        fs::write(&donor, b"bad").unwrap();
        assert_eq!(update.transfer().unwrap().bytes(), update.selection().bytes());
        assert_eq!(update.execute(&downloads).err().unwrap().to_string(), "offline_missing");
        fs::write(&donor, b"abc").unwrap();
        assert_eq!(current(), first.generation());
        assert_eq!(update.local_bytes().unwrap(), update.selection().bytes());
        assert!(update.execute(&downloads).unwrap().is_none());
        assert_eq!(fs::read(&source).unwrap(), b"bad");
        assert_eq!(current(), update.generation());
        assert_ne!(first.generation(), update.generation());
        prepare("test-a", Action::Rollback).execute(&downloads).unwrap();
        assert_eq!(current(), first.generation());
        assert_eq!(fs::read(active).unwrap().as_slice(), settings);
    }

    #[test]
    fn generic_model_cannot_claim_an_engine_or_replace_a_working_quant() {
        for engine in Engine::ALL {
            let id = engine.component();
            let mut doc = packages();
            // Replace the actual engine in the fixture, rather than introducing a duplicate ID.
            doc["units"].as_array_mut().unwrap().retain(|unit| unit["unit_id"] != id);
            // Orphaned files lose their OS scope. Without their former builds,
            // the macOS and Linux CLIs would collide before the impostor is tested.
            let referenced: std::collections::BTreeSet<_> = doc["units"].as_array().unwrap().iter()
                .flat_map(|unit| unit["releases"].as_array().unwrap())
                .flat_map(|release| release["builds"].as_array().unwrap())
                .flat_map(|build| build["roles"].as_array().unwrap())
                .map(|role| role["file_id"].as_str().unwrap().to_owned()).collect();
            doc["files"].as_array_mut().unwrap().retain(|file|
                referenced.contains(file["file_id"].as_str().unwrap()));
            let mut impostor = doc["units"][0].clone();
            impostor["unit_id"] = json!(id);
            impostor["family"] = json!("analysis");
            let release = &mut impostor["releases"][0];
            release["release_id"] = json!("v1");
            release["protocol"] = json!("parakeet-tdt-v3");
            release["builds"][0]["roles"][0]["file_id"] = json!("impostor");
            let mut pin = doc["files"][0].clone();
            pin["file_id"] = json!("impostor");
            pin["path"] = json!(format!("asr/{id}/v1/model.gguf"));
            pin["marker"] = pin["path"].clone();
            doc["files"].as_array_mut().unwrap().push(pin);
            doc["units"].as_array_mut().unwrap().push(impostor);
            let releases = doc["units"][0]["releases"].as_array_mut().unwrap();
            let mut upgrade = releases[0].clone();
            upgrade["release_id"] = json!("v2");
            upgrade["version"] = json!("test-upgrade");
            upgrade["order"] = json!(2);
            upgrade["builds"][0]["needs"] = json!([{"unit_id":id,"release_id":"v1","abi":"gguf"}]);
            releases.push(upgrade);

            let catalogue = pkg::parse(&serde_json::to_vec(&doc).unwrap()).unwrap();
            let registry = Registry::new(Build::Cpu, catalogue.units());
            assert!(catalogue.resolve(&registry.host, &[id.into()]).is_ok());
            let snapshot = Snapshot::fixture(catalogue);
            let error = snapshot.resolve(Build::Cpu, &[id.into()], &Default::default(), Default::default())
                .err().unwrap();
            assert!(error.to_string().starts_with("unsupported_family"));
            let plan = snapshot.resolve(Build::Cpu, &["roformer".into()], &Default::default(),
                Default::default()).unwrap();
            assert_eq!(plan.choices().len(), 1);
            assert_eq!(plan.choices()[0].skipped[0].1.code, "unsupported_family");
            assert_eq!(plan.choices()[0].release_id, "df802a6773d25ba6ef785ff619daa3e510503168");
            assert_eq!(plan.bytes(), 251_707_744);
        }
    }
}
