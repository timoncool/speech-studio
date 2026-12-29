use dub_core::runtime::{ort_candidates, ORT_LIBRARY};
use speech_text::ort_runtime::{point_ort, set_ort_dylib_env};
use std::env;
use std::path::{Path, PathBuf};
use std::process::Command;

const ORT_PATH: &str = "ORT_DYLIB_PATH";
const CHILD_ROOT: &str = "SPEECH_TEST_ORT_UPGRADE_ROOT";

fn isolated(prepare: impl FnOnce(&Path) -> Option<PathBuf>, check: impl FnOnce(&Path, Option<PathBuf>)) {
    if let Some(root) = env::var_os(CHILD_ROOT) {
        let root = Path::new(&root);
        let inherited = env::var_os(ORT_PATH).map(PathBuf::from);
        set_ort_dylib_env(root);
        check(root, inherited);
        return;
    }

    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("Studio");
    let mut child = Command::new(env::current_exe().unwrap());
    child
        .current_dir(dir.path())
        .arg("--nocapture")
        .arg("--exact")
        .arg(std::thread::current().name().unwrap())
        .env(CHILD_ROOT, &root);
    let inherited = prepare(&root);
    let first_run = inherited.is_none() && ort_candidates(&root.join("models")).iter().all(|path| !path.is_file());
    match inherited {
        Some(path) => child.env(ORT_PATH, path),
        None => child.env_remove(ORT_PATH),
    };
    let output = child.output().unwrap();
    assert!(output.status.success() && String::from_utf8_lossy(&output.stdout).contains("1 passed"), "{output:?}");
    if first_run {
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(stderr.contains(&format!("ONNX Runtime ({ORT_LIBRARY}) not found")), "{stderr}");
    }
}

fn install(path: &Path) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, b"placeholder").unwrap();
}

fn selected() -> PathBuf {
    PathBuf::from(env::var_os(ORT_PATH).unwrap())
}

fn cpu(root: &Path) -> PathBuf {
    ort_candidates(&root.join("models")).pop().unwrap()
}

fn preferred(root: &Path) -> PathBuf {
    let candidates = ort_candidates(&root.join("models"));
    let build = if speech_sys::hw::gpu_report().cuda13_ok { candidates.first() } else { candidates.last() };
    build.unwrap().clone()
}

fn old_cpu(root: &Path) -> PathBuf {
    root.join("models/runtime").join(if cfg!(windows) {
        "onnxruntime-win-x64-1.28.2/lib/onnxruntime.dll"
    } else if cfg!(target_os = "macos") {
        "onnxruntime-osx-arm64-1.28.2/lib/libonnxruntime.1.28.2.dylib"
    } else {
        "onnxruntime-linux-x64-1.28.2/lib/libonnxruntime.so.1.28.2"
    })
}

#[cfg(any(windows, target_os = "linux"))]
#[test]
fn old_gpu_can_disappear_after_startup() {
    isolated(
        |root| {
            let old = root.join("models/runtime").join(if cfg!(windows) {
                "onnxruntime-win-x64-gpu_cuda13-1.28.2/lib/onnxruntime.dll"
            } else {
                "onnxruntime-linux-x64-gpu_cuda13-1.28.2/lib/libonnxruntime.so.1.28.2"
            });
            install(&old);
            install(&ort_candidates(&root.join("models"))[0]);
            Some(old)
        },
        |root, old| {
            let gpu = &ort_candidates(&root.join("models"))[0];
            assert_eq!(selected(), *gpu);
            std::fs::remove_file(old.unwrap()).unwrap();
            std::fs::remove_file(gpu).unwrap();
            install(&cpu(root));
            point_ort(root);
            assert_eq!(selected(), cpu(root));
        },
    );
}

#[test]
fn missing_old_cpu_uses_the_only_current_build() {
    isolated(
        |root| {
            install(&cpu(root));
            Some(old_cpu(root))
        },
        |root, _| assert_eq!(selected(), cpu(root)),
    );
}

#[cfg(windows)]
#[test]
fn windows_case_and_separator_variants_match() {
    isolated(
        |root| {
            install(&cpu(root));
            Some(old_cpu(root).to_str().unwrap().to_uppercase().replace('\\', "/").into())
        },
        |root, _| assert_eq!(selected(), cpu(root)),
    );
}

#[test]
fn both_builds_follow_the_device_choice() {
    isolated(
        |root| {
            for candidate in ort_candidates(&root.join("models")) {
                install(&candidate);
            }
            Some(old_cpu(root))
        },
        |root, _| assert_eq!(selected(), preferred(root)),
    );
}

#[test]
fn unset_without_a_runtime_tracks_the_first_download() {
    isolated(
        |_| None,
        |root, inherited| {
            assert_eq!(inherited, None);
            let pending = preferred(root);
            assert_eq!(selected(), pending);
            assert!(!pending.exists());
            point_ort(root);
            assert_eq!(selected(), pending);

            let candidates = ort_candidates(&root.join("models"));
            let downloaded = match candidates.as_slice() {
                [only] => only,
                [gpu, cpu] if *gpu == pending => cpu,
                [gpu, _] => gpu,
                other => panic!("unexpected runtime candidates: {other:?}"),
            };
            install(downloaded);
            point_ort(root);
            assert_eq!(selected(), *downloaded);
        },
    );
}

#[test]
fn waits_for_this_installation_then_picks_the_downloaded_cpu() {
    isolated(
        |root| Some(old_cpu(root)),
        |root, _| {
            assert_eq!(selected(), preferred(root));
            assert!(!selected().exists());
            install(&cpu(root));
            point_ort(root);
            assert_eq!(selected(), cpu(root));
        },
    );
}

fn preserves_override(path: impl FnOnce(&Path) -> PathBuf) {
    isolated(
        |root| {
            install(&cpu(root));
            Some(path(root))
        },
        |root, inherited| {
            let inherited = inherited.unwrap();
            assert_eq!(selected(), inherited);
            point_ort(root);
            assert_eq!(selected(), inherited);
        },
    );
}

#[test]
fn another_installation_is_external() {
    preserves_override(|root| old_cpu(&root.with_file_name("OtherStudio")));
}

#[test]
fn similar_build_directory_is_external() {
    preserves_override(|root| {
        let old = old_cpu(root);
        let build = old.parent().unwrap().parent().unwrap();
        let mut sibling = build.as_os_str().to_owned();
        sibling.push("-custom");
        PathBuf::from(sibling).join("lib").join(old.file_name().unwrap())
    });
}

#[test]
fn existing_override_is_external() {
    preserves_override(|root| {
        let path = root.join("custom").join(ORT_LIBRARY);
        install(&path);
        path
    });
}

#[test]
fn missing_override_is_external() {
    preserves_override(|root| root.join("custom").join(ORT_LIBRARY));
}

#[test]
fn missing_external_override_survives_the_first_download() {
    isolated(
        |root| Some(root.join("custom").join(ORT_LIBRARY)),
        |root, inherited| {
            let external = inherited.unwrap();
            assert_eq!(selected(), external);
            install(&cpu(root));
            point_ort(root);
            assert_eq!(selected(), external);
        },
    );
}

#[test]
fn unset_selects_the_installed_cpu() {
    isolated(
        |root| {
            install(&cpu(root));
            None
        },
        |root, inherited| {
            assert_eq!(inherited, None);
            assert_eq!(selected(), cpu(root));
        },
    );
}

#[test]
fn override_after_startup_survives_download() {
    isolated(
        |root| Some(old_cpu(root)),
        |root, _| {
            let external = root.join("custom").join(ORT_LIBRARY);
            env::set_var(ORT_PATH, &external);
            install(&cpu(root));
            point_ort(root);
            assert_eq!(selected(), external);
        },
    );
}
