use crate::engines::models;
use anyhow::Context;
pub use speech_text::ort_runtime::set_ort_dylib_env;
pub(crate) use speech_text::ort_runtime::{ort_session, point_ort};
use std::path::Path;
use std::path::PathBuf;

/// Корень моделей: env SPEECH_STUDIO_MODELS_ROOT, иначе <repo_root>/models.
pub(crate) fn models_root(repo_root: &Path) -> PathBuf {
    library_path(repo_root, models_override())
}

fn models_override() -> Option<std::ffi::OsString> {
    std::env::var_os("SPEECH_STUDIO_MODELS_ROOT")
}

fn library_path(repo_root: &Path, setting: Option<std::ffi::OsString>) -> PathBuf {
    setting.map(PathBuf::from).unwrap_or_else(|| repo_root.join("models"))
}

pub fn prepare_service(repo_root: &Path) -> anyhow::Result<crate::AppState> {
    prepare_with(
        repo_root,
        models_override(),
        |root, models| {
            crate::setup::recover_installation(root, models)?;
            crate::components::load_downloaded(root);
            let sessions = crate::model_storage::sessions(root);
            sessions.drain(true).map_err(std::io::Error::other)?;
            crate::audio::media::set_service_root(root)?;
            if std::env::var_os("ORT_DYLIB_PATH").is_none() {
                let snapshot = sessions.pin().map_err(std::io::Error::other)?;
                match snapshot.acquire("onnxruntime") {
                    Ok(lease) => {
                        let relative = ort_member()?;
                        let path = lease.lookup(&relative).map_err(std::io::Error::other)?;
                        if !path.is_file() {
                            return Err(std::io::Error::other("missing ORT library"));
                        }
                        // ORT loads lazily and cannot be unloaded between jobs.
                        lease.confirm(lease.generation(), false).map_err(std::io::Error::other)?;
                        std::env::set_var("ORT_DYLIB_PATH", path);
                    }
                    Err(error) if error.to_string() == "not_selected" => {}
                    Err(error) => return Err(std::io::Error::other(error)),
                }
            }
            Ok(())
        },
        apply_gpu_choice,
        augment_path_for_tools,
        init_proxy_route,
        set_ort_dylib_env,
        |root| crate::AppState::new(root),
    )
}

// The signed runtime adapter exposes only the CPU member, independently of the model's target.
fn ort_member() -> std::io::Result<String> {
    if !matches!((std::env::consts::OS, std::env::consts::ARCH),
        ("windows" | "linux", "x86_64") | ("macos", "aarch64")) {
        return Err(std::io::Error::other("unsupported ORT platform"));
    }
    let cpu = dub_core::runtime::ort_candidates(Path::new("models"))
        .pop().ok_or_else(|| std::io::Error::other("unsupported ORT platform"))?;
    Ok(cpu.to_str().context("invalid ORT path").map_err(std::io::Error::other)?.replace('\\', "/"))
}

fn prepare_with<T>(
    repo_root: &Path,
    setting: Option<std::ffi::OsString>,
    recover: impl FnOnce(&Path, &Path) -> std::io::Result<()>,
    gpu: impl FnOnce(&Path),
    tools: impl FnOnce(&Path),
    proxy: impl FnOnce(&Path),
    ort: impl FnOnce(&Path),
    state: impl FnOnce(&Path) -> T,
) -> anyhow::Result<T> {
    anyhow::ensure!(
        setting.as_ref().is_none_or(|path| path.to_str().is_some()),
        "Восстановление установки: SPEECH_STUDIO_MODELS_ROOT не является путём Unicode"
    );
    let models = library_path(repo_root, setting);
    recover(repo_root, &models).with_context(|| {
        format!("Не удалось восстановить установку (данные: {}, модели: {})", repo_root.display(), models.display())
    })?;
    gpu(repo_root);
    tools(repo_root);
    proxy(repo_root);
    ort(repo_root);
    Ok(state(repo_root))
}

#[cfg(test)]
mod recovery_tests;

/// Linux: CUDA-библиотеки «Первого запуска» (models/higgs-engine) нужны и самому процессу — CUDA-провайдер
/// onnxruntime связан с cuBLAS и cuRAND без RUNPATH, — а загрузчик читает LD_LIBRARY_PATH только при старте.
/// Если каталога в нём нет, процесс заменяет себя собой же с этим каталогом (exec). Вызывать первым делом при
/// старте, до того как что-то загружено.
pub fn ensure_library_path(repo_root: &Path) {
    #[cfg(target_os = "linux")]
    {
        use std::os::unix::process::CommandExt;

        let dir = repo_root.join("models/higgs-engine");
        let current = std::env::var_os("LD_LIBRARY_PATH");
        if current.as_ref().is_some_and(|v| std::env::split_paths(v).any(|p| p == dir)) {
            return;
        }
        let mut paths = vec![dir];
        if let Some(v) = &current {
            paths.extend(std::env::split_paths(v));
        }
        let restarted: Result<(), String> = std::env::join_paths(paths).map_err(|e| e.to_string()).and_then(|joined| {
            let exe = std::env::current_exe().map_err(|e| e.to_string())?;
            Err(std::process::Command::new(exe)
                .args(std::env::args_os().skip(1))
                .env("LD_LIBRARY_PATH", joined)
                .exec()
                .to_string())
        });
        if let Err(e) = restarted {
            eprintln!("[ERROR] the restart with LD_LIBRARY_PATH failed ({e}): onnxruntime will not find the CUDA libraries, recognition runs on the CPU");
        }
    }
    #[cfg(not(target_os = "linux"))]
    let _ = repo_root;
}

/// Прописать в PATH процесса каталоги скачанных бинарей (ffmpeg, llama, движок Higgs с CUDA/VC-DLL),
/// чтобы `Command::new("ffmpeg")` и подобные находили их без перезапуска после автозакачки. Вызывается
/// один раз при старте сервера (main.rs / Tauri-shell). Идемпотентно: не дублирует уже присутствующие.
pub fn augment_path_for_tools(repo_root: &Path) {
    let mut dirs = vec![
        repo_root.join("tools").join("ffmpeg"),
        crate::setup::llama_dir(repo_root, crate::setup::llama_build()),
        repo_root.join("models").join("higgs-engine"),
    ];
    if crate::engines::hw::gpu_report().cuda_build == Some(crate::engines::hw::CudaBuild::Cuda12) {
        dirs.push(repo_root.join("models").join("cuda12-runtime"));
    }
    let sep = if cfg!(windows) { ";" } else { ":" };
    let cur = std::env::var("PATH").unwrap_or_default();
    let mut prefix = String::new();
    for d in dirs {
        let s = d.to_string_lossy().to_string();
        if !s.is_empty() && !cur.split(sep).any(|p| p == s) && !prefix.split(sep).any(|p| p == s) {
            if !prefix.is_empty() {
                prefix.push_str(sep);
            }
            prefix.push_str(&s);
        }
    }
    if !prefix.is_empty() {
        std::env::set_var("PATH", format!("{prefix}{sep}{cur}"));
    }
}

#[cfg(test)]
mod device_tests;

/// A numeric mask, even in PCI order, is not proof that the studio owns it.
pub fn apply_gpu_choice(repo_root: &Path) {
    let launch = models::LAUNCH.get_or_init(|| models::Launch {
        root: repo_root.into(),
        library: models_root(repo_root),
        mask: std::env::var_os("CUDA_VISIBLE_DEVICES"),
        order: std::env::var_os("CUDA_DEVICE_ORDER"),
    });
    if launch.root != repo_root || !launch.unchanged() {
        tracing::error!("device migration: visibility_changed");
        return;
    }
    if let Err(error) = migrate_startup(launch, || {
        crate::components::capabilities::targets::visible_cards(&crate::engines::hw::refresh_local_inventory())
    }) {
        tracing::error!("device migration: {error}");
    }
}

fn migrate_startup(launch: &models::Launch,
    probe: impl FnOnce() -> Vec<crate::components::capabilities::targets::VisibleCard>,
) -> std::io::Result<()> {
    let selection = models::try_load_selection(&launch.library)?;
    if !models::BACKENDS.iter().any(|key| selection.get(*key).is_some()) && selection.get("gpu_index").is_none() {
        return Ok(());
    }
    let mut cards = probe();
    if launch.mask.as_ref().is_some_and(|mask| mask.is_empty() || mask == "-1") {
        cards.retain(|c| c.backend != "gpu");
    }
    models::migrate_library(&launch.library, &cards)
}

/// Маршрут прокси из models/active.json для всех HTTP-клиентов приложения (dub_llm::net): вызывать на старте.
/// Сохранение формы прокси перестраивает его сразу, без рестарта.
pub fn init_proxy_route(repo_root: &Path) {
    models::apply_proxy_route(&models_root(repo_root));
}

pub(super) const UI_LANG_FILE: &str = "ui-lang.txt";

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn override_and_space() {
        let tmp = tempfile::tempdir().unwrap();
        let data = tmp.path().join("data");
        let dir = tmp.path().join("библиотека").join("new");
        assert_eq!(library_path(&data, None), data.join("models"));
        let root = library_path(&data, Some(dir.clone().into_os_string()));
        assert_eq!(root, dir);
        assert!(crate::model_storage::space(&root).is_some());
        assert!(!root.exists());
        std::fs::write(dir.parent().unwrap(), b"blocked").unwrap();
        assert!(crate::model_storage::space(&root).is_none());
        assert!(!data.exists());
        let models = library_path(&data, Some(tmp.path().as_os_str().into()));
        std::fs::write(models.join("active.json"), br#"{"hf_mirror":"mirror"}"#).unwrap();
        assert_eq!(super::super::bootstrap::hf_mirror_saved(&models), "mirror");
    }
}
