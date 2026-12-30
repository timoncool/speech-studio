use super::*;
use std::fs;

fn generation(root: &Path, key: &str, build: Build) -> PathBuf {
    let folder = dir(&root.join(key).join("models"));
    fs::create_dir_all(&folder).unwrap();
    fs::write(folder.join(LIBRARY), key).unwrap();
    if let Some(name) = module(build) {
        fs::write(folder.join(name), key).unwrap();
    }
    folder
}

#[test]
fn cpu_and_metal_use_only_the_pinned_engine() {
    let tmp = tempfile::tempdir().unwrap();
    for build in [Build::Cpu, Build::Metal] {
        let folder = generation(tmp.path(), "engine", build);
        let path = select(tmp.path(), build, |unit| {
            assert_eq!(unit, ENGINE);
            members(unit, build, true, |member| {
                assert_eq!(member, format!("models/{DIR}/{LIBRARY}"));
                Ok(folder.join(LIBRARY))
            }).map(Some)
        }).unwrap();
        assert_eq!(path, folder.join(LIBRARY));
    }
}

#[test]
fn selected_bundle_drives_both_native_roles_and_cannot_replace_a_resident_generation() {
    use super::super::{Engine, Talker};

    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let mut loaded: Option<Resident> = None;
    for (build, variant, prefix) in [
        (Build::Cuda12, "cuda12", "cuda12/"),
        (Build::Cuda13, "cuda13", "cuda13/"),
        (Build::Vulkan, "vulkan", ""),
        (Build::Cuda12, "cuda12", "cuda12/"),
    ] {
        let folder = dir(&root.join(variant).join("models"));
        if !folder.exists() {
            generation(root, variant, build);
        }
        for role in [Talker::CustomVoice, Talker::VoiceDesign] {
            let path = Engine::load_with(root, build, "Q4_K_M", role, false,
                |_, _, _, _| panic!("native role sent to server"),
                |root, build, _, _, _| select(root, build, |unit| {
                    if unit == ENGINE || unit == "qwen3-tts-cuda" { return Ok(None); }
                    assert_eq!(unit, format!("qwen3-tts-{variant}"));
                    members(unit, build, true, |member| {
                        if member == format!("models/{DIR}/{LIBRARY}") {
                            return Ok(folder.join(LIBRARY));
                        }
                        let name = module(build).unwrap();
                        assert_eq!(member, format!("models/{DIR}/{prefix}{name}"));
                        Ok(folder.join(name))
                    }).map(Some)
                }),
            ).unwrap();
            assert_eq!(path, folder.join(LIBRARY));
            let candidate = Selection { path, build, leases: Vec::new() }.inspect().unwrap();
            if let Some(prior) = &loaded {
                assert_eq!(candidate.check(prior).is_ok(), build == Build::Cuda12);
            } else {
                loaded = Some(candidate);
            }
        }
    }
}

#[test]
fn missing_split_or_unverified_gpu_cannot_use_a_legacy_neighbor() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let build = Build::Cuda12;
    let name = module(build).unwrap();
    let legacy = dir(root);
    fs::create_dir_all(&legacy).unwrap();
    fs::write(legacy.join(LIBRARY), "legacy").unwrap();
    fs::write(legacy.join(name), "legacy").unwrap();
    let folder = generation(root, "managed", Build::Cpu);
    let library = folder.join(LIBRARY);
    assert_eq!(select(root, build, |_| Ok(None)).unwrap(), legacy.join(LIBRARY));
    assert_eq!(select(root, build, |_| Err("pin_mismatch".into())).unwrap_err(), "pin_mismatch");
    assert!(select(root, build, |unit| Ok((unit == ENGINE).then(|| Members {
        library: Some(library.clone()), backend: None,
    }))).is_err());
    let foreign = root.join("transcribe-ggml");
    fs::create_dir_all(&foreign).unwrap();
    fs::write(foreign.join(name), "legacy").unwrap();
    for backend in [foreign.join(name), folder.join(name)] {
        assert!(select(root, build, |unit| Ok((unit == "qwen3-tts-cuda12").then(|| Members {
            library: Some(library.clone()), backend: Some(backend.clone()),
        }))).is_err());
    }
    fs::write(folder.join(name), "different").unwrap();
    let projected = || select(root, build, |unit| Ok((unit == "qwen3-tts-cuda").then(|| Members {
        library: None, backend: Some(folder.join(name)),
    })));
    assert!(projected().is_err());
    fs::write(folder.join(name), "legacy").unwrap();
    assert_eq!(projected().unwrap(), legacy.join(LIBRARY));
}

#[test]
fn cuda_versions_cannot_share_even_an_unchanged_legacy_filename() {
    let tmp = tempfile::tempdir().unwrap();
    let folder = generation(tmp.path(), "shared", Build::Cuda12);
    let inspect = |build| Selection { path: folder.join(LIBRARY), build, leases: Vec::new() }
        .inspect().unwrap();
    let mut resident = inspect(Build::Cpu);
    let cuda = inspect(Build::Cuda12);
    cuda.check(&resident).unwrap();
    resident.remember(cuda);
    assert!(inspect(Build::Cuda13).check(&resident).unwrap_err().contains("restart required"));
    inspect(Build::Cuda12).check(&resident).unwrap();
}
