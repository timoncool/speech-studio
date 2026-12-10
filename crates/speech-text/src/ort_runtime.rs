//! Выбор и загрузка ONNX Runtime (сборка GPU cuda13 или процессорная), прописывание `ORT_DYLIB_PATH` и
//! построитель сессии с понятной ошибкой. Компаньон грузит RUAccent тем же кодом, что Speech.
//! Общее для всех крейтов, которым нужен ONNX Runtime: ни студия, ни компаньон не выбирают сборки по-своему.

use std::path::Path;
use speech_i18n::t;

/// Прописать ORT_DYLIB_PATH (onnxruntime 1.31.1) в окружение процесса до старта сервера: ort грузит dylib лениво,
/// а по голому имени Windows нашла бы раньше PATH onnxruntime.dll другой версии из System32 (Windows AI).
/// GPU-сборка (cuda13) — где CUDA работает, иначе процессорная (`pick_ort`); иначе — поиск
/// `dub_core::runtime::ensure_ort_dylib` (копия рядом с exe в портативе и др.).
pub fn set_ort_dylib_env(repo_root: &Path) {
    if std::env::var_os("ORT_DYLIB_PATH").is_some() {
        return;
    }
    ORT_PATH_OURS.store(true, std::sync::atomic::Ordering::Relaxed);
    let candidates = dub_core::runtime::ort_candidates(&repo_root.join("models"));
    let cuda = speech_sys::hw::gpu_report().cuda13_ok;
    if let Some(build) = pick_ort(&candidates, cuda) {
        std::env::set_var("ORT_DYLIB_PATH", build);
        return;
    }
    dub_core::runtime::ensure_ort_dylib();
    if std::env::var_os("ORT_DYLIB_PATH").is_some() {
        return;
    }
    // Nothing downloaded yet: point at the build we will fetch (GPU first on CUDA) so ort finds it once the ONNX
    // Runtime component lands. macOS ships a single Apple-silicon build, so there can be only one candidate.
    let pick = if cuda { candidates.first() } else { candidates.last() };
    if let Some(pick) = pick {
        std::env::set_var("ORT_DYLIB_PATH", pick);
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
    /// Without working CUDA the processor build of ONNX Runtime is loaded, with it the GPU build as before; one build
    /// on disk is loaded whatever it is, none is none.
    #[test]
    fn the_processor_build_is_loaded_where_cuda_does_not_work() {
        let dir = tempfile::tempdir().unwrap();
        let candidates = dub_core::runtime::ort_candidates(dir.path());
        assert_eq!(super::pick_ort(&candidates, false), None);
        for c in &candidates {
            std::fs::create_dir_all(c.parent().unwrap()).unwrap();
            std::fs::write(c, b"MZ").unwrap();
        }
        assert_eq!(super::pick_ort(&candidates, true).as_ref(), candidates.first(), "CUDA works: the GPU build");
        assert_eq!(super::pick_ort(&candidates, false).as_ref(), candidates.last(), "no CUDA: the processor build");
        std::fs::remove_file(candidates.last().unwrap()).unwrap();
        // a platform with one build of ONNX Runtime (a Mac) has none left; where there are two, the GPU build is
        let left = (candidates.len() > 1).then(|| candidates.first()).flatten();
        assert_eq!(super::pick_ort(&candidates, false).as_ref(), left, "the only build there");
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
    if !ORT_PATH_OURS.load(std::sync::atomic::Ordering::Relaxed) {
        return;
    }
    if let Some(build) = pick_ort(&dub_core::runtime::ort_candidates(&repo_root.join("models")), speech_sys::hw::gpu_report().cuda13_ok) {
        std::env::set_var("ORT_DYLIB_PATH", build);
    }
}

static ORT_PATH_OURS: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);