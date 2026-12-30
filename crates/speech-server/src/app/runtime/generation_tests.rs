use super::generation::{loader_change, resolve};
use super::{prepare_with, Path, PathBuf};
use speech_sys::hw::CudaBuild::Cuda13;
use std::fs;

fn put(path: &Path) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, b"fixture").unwrap();
}

fn ort(root: &Path, gpu: bool) -> PathBuf {
    let paths = dub_core::runtime::ort_candidates(&root.join("models"));
    let library = if gpu { paths.first() } else { paths.last() }.unwrap();
    put(library);
    for provider in ["shared", "cuda", "tensorrt"] {
        if !gpu && provider != "shared" { continue; }
        if cfg!(windows) {
            put(&library.with_file_name(format!("onnxruntime_providers_{provider}.dll")));
        } else if cfg!(target_os = "linux") {
            put(&library.with_file_name(format!("libonnxruntime_providers_{provider}.so")));
        }
    }
    library.clone()
}

#[test]
fn loader_restarts_once_and_rejects_a_changed_generation_on_reentry() {
    let root = Path::new("профиль");
    let dirs = [root.join("A"), root.join("B")];
    let previous = std::env::join_paths([root.join("models/higgs-engine"), dirs[1].clone()]).unwrap();
    let joined = loader_change(root, &dirs, Some(Cuda13), Some(&previous), false).unwrap().unwrap();
    assert!(std::env::split_paths(&joined).collect::<Vec<_>>().starts_with(&dirs));
    assert!(loader_change(root, &dirs, Some(Cuda13), Some(&joined), true).unwrap().is_none());
    assert!(loader_change(root, &dirs[1..], Some(Cuda13), Some(&joined), true).is_err());
}

#[test]
fn external_ort_including_missing_path_is_not_a_catalogue_selection() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("внешний").join(dub_core::runtime::ORT_LIBRARY);
    for _ in 0..2 {
        let plan = resolve(tmp.path(), Some(&path), Some(Path::new("other")), None, false, |_, _| panic!()).unwrap();
        assert!(plan.ort.is_none() && plan.units.is_empty());
        let explicit = resolve(tmp.path(), None, Some(&path), None, false, |_, _| panic!()).unwrap();
        assert_eq!(explicit.ort.as_ref(), Some(&path));
        assert!(explicit.units.is_empty());
        put(&path);
    }
}

#[cfg(any(all(target_arch = "x86_64", any(windows, target_os = "linux")),
          all(target_os = "macos", target_arch = "aarch64")))]
#[test]
fn only_local_retired_binding_can_be_replaced_after_recovery() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("профиль");
    let old = dub_core::runtime::ort_candidates(Path::new("models")).pop().unwrap();
    let relative = old.to_str().unwrap().replace("1.31.1", "1.28.2");
    let selected = root.join("B");
    let lookup = |unit: &str, member: &str| {
        assert_eq!(unit, "onnxruntime");
        Ok(Some(selected.join(member)))
    };
    assert!(resolve(&root, Some(&tmp.path().join(&relative)), None, None, false, |_, _| panic!())
        .unwrap().ort.is_none());
    #[cfg(windows)]
    let native = {
        use std::os::windows::ffi::OsStringExt;
        std::ffi::OsString::from_wide(&[0xd800])
    };
    #[cfg(unix)]
    let native = {
        use std::os::unix::ffi::OsStringExt;
        std::ffi::OsString::from_vec(vec![0xff])
    };
    let other = root.join(native);
    let path = other.join(&relative);
    assert!(resolve(&other, Some(&path), None, None, false, |_, _| panic!()).unwrap().ort.is_none());
    let local = root.join(relative);
    assert!(resolve(&root, Some(&local), None, None, false, lookup).is_err());
    let weights = tmp.path().join("веса");
    prepare_with(&root, Some(weights.clone().into_os_string()), |data, models| {
        assert_eq!(data, root);
        assert_eq!(models, weights);
        ort(&selected, false);
        Ok(())
    }, |_| {}, |_| {}, |_| {}, |data| {
        let plan = resolve(data, Some(&local), None, None, false, lookup).unwrap();
        assert_eq!(plan.ort, Some(selected.join(&old)));
        assert_eq!(plan.units, ["onnxruntime"]);
    }, |_| {}).unwrap();
}

#[cfg(all(target_arch = "x86_64", any(windows, target_os = "linux")))]
mod cuda {
    use super::*;
    use super::super::generation::{CUDA12, CUDA13, CUDNN};
    use speech_sys::hw::CudaBuild::Cuda12;

    fn libs(root: &Path, names: &[&str]) {
        let dir = if names == CUDA12 { "models/cuda12-runtime" } else { "models/higgs-engine" };
        for name in names { put(&root.join(dir).join(name)); }
    }

    #[test]
    #[cfg(target_os = "linux")]
    fn six_cuda13_libraries_without_curand_are_incomplete() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        ort(&root.join("onnxruntime-gpu"), true);
        libs(root, CUDNN);
        assert_eq!(CUDA13.len(), 7);
        for selected in [false, true] {
            let base = if selected { root.join("cuda-runtime") } else { root.to_owned() };
            libs(&base, CUDA13);
            let curand = base.join("models/higgs-engine/libcurand.so.10");
            fs::remove_file(&curand).unwrap();
            let start = || resolve(root, None, None, Some(Cuda13), true, |unit, file| {
                Ok(match unit {
                    "onnxruntime-gpu" => Some(root.join(unit).join(file)),
                    "cuda-runtime" if selected => Some(base.join(file)),
                    _ => None,
                })
            });
            assert!(start().unwrap_err().to_string().contains("libcurand.so.10"));
            put(&curand);
            assert!(start().unwrap().units.contains(&"onnxruntime-gpu"));
        }
    }

    #[test]
    fn compatible_gpu_requires_distinct_complete_generations_and_provider_pair() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let library = ort(&root.join("onnxruntime-gpu"), true);
        libs(&root.join("cuda-runtime"), CUDA13);
        libs(&root.join("cudnn"), CUDNN);
        let start = || resolve(root, None, None, Some(Cuda13), true, |unit, file| {
            assert_ne!(unit, "onnxruntime");
            Ok(Some(root.join(unit).join(file)))
        });
        let plan = start().unwrap();
        assert_eq!(plan.ort.as_ref(), Some(&library));
        assert_eq!(plan.units, ["onnxruntime-gpu", "cuda-runtime", "cudnn"]);
        assert_eq!(plan.dirs, [root.join("cuda-runtime/models/higgs-engine"), root.join("cudnn/models/higgs-engine")]);
        libs(root, CUDNN);
        let missing = plan.dirs[1].join(CUDNN[1]);
        fs::remove_file(&missing).unwrap();
        assert!(start().is_err());
        put(&missing);
        let provider = if cfg!(windows) { "onnxruntime_providers_cuda.dll" } else { "libonnxruntime_providers_cuda.so" };
        fs::remove_file(library.with_file_name(provider)).unwrap();
        assert!(start().is_err());
    }

    #[test]
    fn cuda12_never_satisfies_gpu_ort_and_failed_upgrade_preserves_cpu() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let cpu = ort(&root.join("A"), false);
        ort(&root.join("B"), true);
        libs(root, CUDA12);
        libs(root, CUDNN);
        let lookup = |unit: &str, file: &str| Ok(match unit {
            "onnxruntime" => Some(root.join("A").join(file)),
            "onnxruntime-gpu" => Some(root.join("B").join(file)),
            "cuda12-runtime" => Some(root.join(file)),
            _ => None,
        });
        for (build, ok) in [(None, false), (Some(Cuda13), false), (Some(Cuda12), true)] {
            let plan = resolve(root, None, None, build, ok, lookup).unwrap();
            assert_eq!(plan.ort.as_ref(), Some(&cpu));
            if build == Some(Cuda12) {
                assert_eq!(plan.units, ["onnxruntime", "cuda12-runtime"]);
            } else {
                assert_eq!(plan.units, ["onnxruntime"]);
            }
        }
        assert!(resolve(root, None, None, Some(Cuda13), true, lookup).is_err());
        assert_eq!(fs::read(cpu).unwrap(), b"fixture");
        libs(root, CUDA13);
        let plan = resolve(root, None, None, Some(Cuda13), true, lookup).unwrap();
        assert_eq!(plan.units, ["onnxruntime-gpu"]);
        assert!(plan.dirs.is_empty());
    }
}
