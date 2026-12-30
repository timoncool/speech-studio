use super::*;
use crate::engines::separation_target::Bundle;
use dub_sep::asset::Build;
use serde_json::{json, Value};
use std::fs;

fn catalogue() -> Value {
    let source: Value = serde_json::from_str(include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"), "/../../distribution/components-src/runtime.json"
    ))).unwrap();
    json!({"format":1, "files":source["files"], "units":source["units"]})
}

#[test]
fn verified_cpu_generation_wins_over_intact_legacy_and_never_falls_back() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("Проект с пробелами");
    let models = root.join("models");
    fs::create_dir_all(&models).unwrap();
    let sessions = Sessions::open(&root);
    let mut doc = catalogue();
    let build = Build::Cpu;
    let asset = build.engine().unwrap();
    let folder = asset.archive.rsplit_once('/').unwrap().0;
    let cli = format!("{folder}/{}", dub_sep::ENGINE_CLI_FILE);
    let library = format!("{folder}/{}", if cfg!(windows) { "ggml-base.dll" } else { "libggml-base.so.0" });
    let digest = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
    let weights = doc["files"].as_array_mut().unwrap().iter_mut()
        .find(|file| file["file_id"] == "roformer-q5-fv6").unwrap();
    weights["bytes"] = json!(3);
    weights["sha256"] = json!(digest);
    let weight_path = format!("models/{}", weights["path"].as_str().unwrap());
    fs::create_dir_all(models.join("bsroformer")).unwrap();
    fs::write(root.join(&weight_path), b"abc").unwrap();
    let archive = doc["files"].as_array_mut().unwrap().iter_mut()
        .find(|file| file["file_id"] == format!("{}-{}", build.component(), std::env::consts::OS)).unwrap();
    let members = archive["contents"].as_array_mut().unwrap();
    fs::create_dir_all(root.join(folder)).unwrap();
    let mut files = Vec::new();
    let mut digests = serde_json::Map::new();
    for member in members {
        member["bytes"] = json!(3);
        member["sha256"] = json!(digest);
        let name = format!("{folder}/{}", member["path"].as_str().unwrap());
        fs::write(root.join(&name), b"abc").unwrap();
        files.push(json!({"path":name,"size":3}));
        digests.insert(name, json!(digest));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(root.join(&cli), fs::Permissions::from_mode(0o755)).unwrap();
    }
    let manifest = Bundle::manifest(build).unwrap();
    let pin = &manifest.iter().find(|c| c.id == build.component()).unwrap().files[0];
    let record = json!({"archive":asset.archive,"url":pin.url,"sha256":pin.sha256,
        "files":files,"digests":digests});
    fs::write(root.join(format!("{}.json", asset.archive)), record.to_string()).unwrap();
    sessions.set_fixture(Snapshot::fixture(speech_setup::package_catalogue::parse(
        &serde_json::to_vec(&doc).unwrap()).unwrap()));
    let capture = |snapshot: &JobSnapshot| Bundle::capture(snapshot, &root, &models, build, None);
    let legacy = capture(&sessions.pin().unwrap()).unwrap();
    assert_eq!(legacy.cli, root.join(&cli));
    let plan = sessions.prepare(Request {
        unit_id: build.component().into(), variant: "bundle-cpu".into(),
        release_id: if cfg!(windows) { "studio-0.1.2" } else { "studio-0.1.1" }.into(),
        digest: sessions.catalogue().digest(), action: Action::Update, offline: true,
    }).unwrap();
    plan.import_from_dir(&root).unwrap();
    #[cfg(windows)]
    {
        assert!(plan.status().unwrap().restart_required);
        assert_eq!(capture(&sessions.pin().unwrap()).unwrap().cli, legacy.cli);
    }
    sessions.drain(true).unwrap();
    let quant = sessions.prepare(Request {
        unit_id: "roformer-q5".into(), variant: "q5_0".into(),
        release_id: "df802a6773d25ba6ef785ff619daa3e510503168".into(),
        digest: sessions.catalogue().digest(), action: Action::Update, offline: true,
    }).unwrap();
    quant.import_from_dir(&root).unwrap();
    fs::remove_file(root.join(&weight_path)).unwrap();
    let snapshot = sessions.pin().unwrap();
    let model = crate::engines::models::resolve_sep_in(&models, &json!({"sep":"Q5_0"}), Some(&snapshot), None).unwrap();
    assert_eq!(model, root.join(BASE).join(quant.generation()).join(&weight_path));
    assert_ne!(quant.generation(), plan.generation());
    let bundle = capture(&snapshot).unwrap();
    let base = root.join(BASE).join(plan.generation());
    assert_eq!(bundle.cli, base.join(&cli));
    assert!(bundle.runtime_dirs.is_empty());
    assert_eq!(plan.status().unwrap().in_use, vec![plan.generation()]);
    fs::remove_file(&legacy.cli).unwrap();
    assert!(legacy.check(&root, &models).is_err());
    assert_eq!(capture(&snapshot).unwrap().cli, bundle.cli);
    assert!(Bundle::capture(&snapshot, &root, &models, build, Some("roformer")).is_err());
    fs::write(&legacy.cli, b"abc").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&legacy.cli, fs::Permissions::from_mode(0o755)).unwrap();
    }
    assert!(Bundle::installed(&root, &models, build, None).is_ok());
    bundle.check(&root, &models).unwrap();
    fs::rename(base.join(&library), base.join("old")).unwrap();
    fs::write(base.join(&library), b"bad").unwrap();
    assert_eq!(bundle.check(&root, &models).unwrap_err().to_string(), "generation_changed");
    assert!(capture(&snapshot).is_err());
    assert!(capture(&sessions.pin().unwrap()).is_err());
    drop(snapshot);
    assert!(sessions.removal(&[build.component().into()]).is_err());
    drop(bundle);
    assert!(sessions.removal(&[build.component().into()]).is_ok());
}

#[test]
fn cuda_directories_require_the_complete_matching_generation() {
    let temp = tempfile::tempdir().unwrap();
    let doc = catalogue();
    for (build, folder, wrong) in [
        (Build::Cuda12, "cuda12-runtime", Build::Cuda13),
        (Build::Cuda13, "higgs-engine", Build::Cuda12),
    ] {
        let base = temp.path().join("Поколение А").join(build.name());
        let other = temp.path().join("Поколение Б").join(build.name());
        let directory = format!("models/{folder}");
        let prefix = format!("{}-{}-", build.runtime_component().unwrap(), std::env::consts::OS);
        for root in [&base, &other] {
            fs::create_dir_all(root.join(&directory)).unwrap();
            for pin in doc["files"].as_array().unwrap().iter()
                .filter(|pin| pin["file_id"].as_str().unwrap().starts_with(&prefix))
            {
                let archive = root.join("models").join(pin["path"].as_str().unwrap());
                for member in pin["contents"].as_array().unwrap() {
                    fs::write(archive.with_file_name(member["path"].as_str().unwrap()), b"fixture").unwrap();
                }
            }
        }
        let resolve = |engine| Bundle::runtime_directory(engine, |member| Ok(base.join(member)));
        assert_eq!(resolve(build).unwrap(), base.join(&directory));
        assert!(resolve(wrong).is_err());
        assert!(resolve(Build::Cpu).is_err());
        assert!(resolve(Build::Vulkan).is_err());
        let mixed = Bundle::runtime_directory(build, |member| {
            Ok(if member.contains("cufft") { other.join(member) } else { base.join(member) })
        });
        assert_eq!(mixed.unwrap_err().to_string(), "split_runtime");
    }
}
