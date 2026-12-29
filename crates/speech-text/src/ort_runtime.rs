//! Выбор и загрузка ONNX Runtime (сборка GPU cuda13 или процессорная), прописывание `ORT_DYLIB_PATH` и
//! построитель сессии с понятной ошибкой. Компаньон грузит RUAccent тем же кодом, что Speech.
//! Общее для всех крейтов, которым нужен ONNX Runtime: ни студия, ни компаньон не выбирают сборки по-своему.

use std::ffi::OsString;
use std::path::Path;
use std::sync::Mutex;
use speech_i18n::t;

// Only the exact paths from this installation can be retired, even if cleanup already removed the library.
fn retired_ort(repo_root: &Path, path: &Path) -> bool {
    let (builds, library): (&[&str], &str) = if cfg!(windows) {
        (&["onnxruntime-win-x64-1.28.2", "onnxruntime-win-x64-gpu_cuda13-1.28.2"], "onnxruntime.dll")
    } else if cfg!(target_os = "linux") {
        (&["onnxruntime-linux-x64-1.28.2", "onnxruntime-linux-x64-gpu_cuda13-1.28.2"], "libonnxruntime.so.1.28.2")
    } else if cfg!(target_os = "macos") {
        (&["onnxruntime-osx-arm64-1.28.2"], "libonnxruntime.1.28.2.dylib")
    } else {
        return false;
    };
    let runtime = repo_root.join("models").join("runtime");
    builds.iter().any(|build| {
        let expected = runtime.join(build).join("lib").join(library);
        #[cfg(windows)]
        if let (Some(actual), Some(expected)) = (path.to_str(), expected.to_str()) {
            return Path::new(&actual.to_lowercase()) == Path::new(&expected.to_lowercase());
        }
        path == expected
    })
}

// A later override must not be overwritten by the download callback.
static ORT_PATH_OURS: Mutex<Option<OsString>> = Mutex::new(None);

fn set_managed_path(ours: &mut Option<OsString>, build: std::path::PathBuf) {
    std::env::set_var("ORT_DYLIB_PATH", &build);
    *ours = Some(build.into_os_string());
}

/// Прописать ORT_DYLIB_PATH (onnxruntime 1.31.1) в окружение процесса до старта сервера: ort грузит dylib лениво,
/// а по голому имени Windows нашла бы раньше PATH onnxruntime.dll другой версии из System32 (Windows AI).
/// GPU-сборка (cuda13) — где CUDA работает, иначе процессорная (`pick_ort`); иначе — поиск
/// `dub_core::runtime::ensure_ort_dylib` (копия рядом с exe в портативе и др.).
pub fn set_ort_dylib_env(repo_root: &Path) {
    let mut ours = ORT_PATH_OURS.lock().expect("ORT path lock poisoned");
    let inherited = std::env::var_os("ORT_DYLIB_PATH");
    if inherited.as_ref().is_some_and(|path| !retired_ort(repo_root, Path::new(path))) {
        if inherited != *ours {
            *ours = None;
        }
        return;
    }
    let candidates = dub_core::runtime::ort_candidates(&repo_root.join("models"));
    let cuda = speech_sys::hw::gpu_report().cuda13_ok;
    if let Some(build) = pick_ort(&candidates, cuda) {
        set_managed_path(&mut ours, build);
        return;
    }
    if inherited.is_none() {
        dub_core::runtime::ensure_ort_dylib();
        *ours = std::env::var_os("ORT_DYLIB_PATH");
        if ours.is_some() {
            return;
        }
    }
    // Nothing downloaded yet: point at the build we will fetch (GPU first on CUDA) so ort finds it once the ONNX
    // Runtime component lands. macOS ships a single Apple-silicon build, so there can be only one candidate.
    let pick = if cuda { candidates.first() } else { candidates.last() };
    if let Some(pick) = pick {
        set_managed_path(&mut ours, pick.clone());
    }
    eprintln!(
        "[ERROR] ONNX Runtime ({}) not found in {}: recognition and diarization will not start until the ONNX Runtime component is downloaded",
        dub_core::runtime::ORT_LIBRARY,
        repo_root.join("models").join("runtime").display()
    );
}

/// The ONNX Runtime build the process loads from `candidates` (the GPU build first, as `ort_candidates` gives them)
/// that are on disk: the GPU build only where CUDA works (`cuda`), the processor build otherwise — the small models
/// (stresses, the voice gate, denoising) need no card, and a GPU build on a machine without working CUDA is where it
/// fails to load; the GPU build when it is the only one there.
fn pick_ort(candidates: &[std::path::PathBuf], cuda: bool) -> Option<std::path::PathBuf> {
    let present: Vec<&std::path::PathBuf> = candidates.iter().filter(|c| c.is_file()).collect();
    let preferred = if cuda { present.first() } else { present.last() };
    preferred.map(|c| (*c).clone())
}

/// A session builder in the process's one ONNX Runtime environment (`dub_core::runtime::ort_env`, telemetry off); a
/// runtime that is not downloaded or cannot be loaded is told with its file and what to do.
pub fn ort_session() -> Result<ort::session::builder::SessionBuilder, String> {
    let env = dub_core::runtime::ort_env().map_err(|e| ort_failure(&e))?;
    ort::session::Session::builder(&env).map_err(|e| ort_failure(&e.to_string()))
}

fn ort_failure(error: &str) -> String {
    if !error.contains("failed to load from") {
        return t!("onnx-runtime", error = error.to_string());
    }
    let file = std::env::var("ORT_DYLIB_PATH").unwrap_or_default();
    t!("onnx-runtime-load", file = file, error = error.to_string())
}

#[cfg(test)]
mod tests {
    use super::pick_ort;

    #[test]
    fn no_candidates_means_no_runtime() {
        for cuda in [false, true] {
            assert_eq!(pick_ort(&[], cuda), None);
        }
    }

    #[test]
    fn a_single_candidate_is_selected_only_once_installed() {
        let dir = tempfile::tempdir().unwrap();
        let library = dir.path().join(dub_core::runtime::ORT_LIBRARY);
        let candidates = std::slice::from_ref(&library);
        for cuda in [false, true] {
            assert_eq!(pick_ort(candidates, cuda), None);
        }
        std::fs::write(&library, b"placeholder").unwrap();
        for cuda in [false, true] {
            assert_eq!(pick_ort(candidates, cuda).as_ref(), Some(&library));
        }
    }

    #[test]
    fn device_preference_only_breaks_a_tie_between_installed_builds() {
        let dir = tempfile::tempdir().unwrap();
        let candidates = [dir.path().join("gpu"), dir.path().join("cpu")];
        let [gpu, cpu] = &candidates;
        for cuda in [false, true] {
            assert_eq!(pick_ort(&candidates, cuda), None);
        }

        std::fs::write(gpu, b"placeholder").unwrap();
        for cuda in [false, true] {
            assert_eq!(pick_ort(&candidates, cuda).as_ref(), Some(gpu));
        }

        std::fs::write(cpu, b"placeholder").unwrap();
        assert_eq!(pick_ort(&candidates, true).as_ref(), Some(gpu));
        assert_eq!(pick_ort(&candidates, false).as_ref(), Some(cpu));

        std::fs::remove_file(gpu).unwrap();
        for cuda in [false, true] {
            assert_eq!(pick_ort(&candidates, cuda).as_ref(), Some(cpu));
        }
    }

    /// A runtime that does not load is named by its file with what to do; another error of it is told as it is.
    #[test]
    fn a_runtime_that_does_not_load_is_named_with_what_to_do() {
        let told = super::ort_failure("ONNX Runtime C:\\s\\onnxruntime.dll: failed to load from `C:\\s\\onnxruntime.dll`: LoadLibraryExW failed (source 1114)");
        assert!(told.contains("Visual C++") && told.contains("1114"), "{told}");
        assert!(!super::ort_failure("model is broken").contains("Visual C++"));
    }

    /// The error ort itself gives for a file that does not load, as dub_core::runtime::ort_env passes it on, is told
    /// with what to do.
    #[test]
    fn the_load_error_of_ort_is_told_with_what_to_do() {
        let dir = tempfile::tempdir().unwrap();
        let fake = dir.path().join(dub_core::runtime::ORT_LIBRARY);
        std::fs::write(&fake, b"not a library").unwrap();
        let error = match ort::init_from(&fake) {
            Ok(_) => panic!("a file that is no library loaded"),
            Err(e) => format!("ONNX Runtime {}: {e}", fake.display()),
        };
        assert!(super::ort_failure(&error).contains("Visual C++"), "{error}");
    }
}

/// ONNX Runtime just downloaded: the path on the build `pick_ort` takes, while the process has not loaded one yet (ort
/// loads it at the first session; a build loaded before is replaced only by a restart).
pub fn point_ort(repo_root: &Path) {
    let mut ours = ORT_PATH_OURS.lock().expect("ORT path lock poisoned");
    if ours.is_none() || *ours != std::env::var_os("ORT_DYLIB_PATH") {
        *ours = None;
        return;
    }
    if let Some(build) = pick_ort(&dub_core::runtime::ort_candidates(&repo_root.join("models")), speech_sys::hw::gpu_report().cuda13_ok) {
        set_managed_path(&mut ours, build);
    }
}
