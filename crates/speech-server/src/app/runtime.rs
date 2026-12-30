use crate::engines::models;
use anyhow::Context;
pub use speech_text::ort_runtime::set_ort_dylib_env;
pub(crate) use speech_text::ort_runtime::{ort_session, point_ort};
use std::path::Path;
use std::path::PathBuf;

mod generation;
#[cfg(test)]
mod generation_tests;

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
            let snapshot = sessions.pin().map_err(std::io::Error::other)?;
            generation::activate(&snapshot).map_err(std::io::Error::other)
        },
        apply_gpu_choice,
        augment_path_for_tools,
        init_proxy_route,
        |root| {
            if std::env::var_os("ORT_DYLIB_PATH").is_none_or(|path| path.to_str().is_some()) {
                set_ort_dylib_env(root);
            }
        },
        |root| crate::AppState::new(root),
    )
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

/// Прописать в PATH процесса каталоги скачанных бинарей (ffmpeg, llama, движок Higgs с CUDA/VC-DLL),
/// чтобы `Command::new("ffmpeg")` и подобные находили их без перезапуска после автозакачки. Вызывается
/// один раз при старте сервера (main.rs / Tauri-shell). Идемпотентно: не дублирует уже присутствующие.
pub fn augment_path_for_tools(repo_root: &Path) {
    let mut dirs = generation::DIRECTORIES.get().cloned().unwrap_or_default();
    dirs.extend([
        repo_root.join("tools").join("ffmpeg"),
        crate::setup::llama_dir(repo_root, crate::setup::llama_build()),
        repo_root.join("models").join("higgs-engine"),
    ]);
    if crate::engines::hw::gpu_report().cuda_build == Some(crate::engines::hw::CudaBuild::Cuda12) {
        dirs.push(repo_root.join("models").join("cuda12-runtime"));
    }
    match generation::prepend(&dirs, std::env::var_os("PATH").as_deref()) {
        Ok(Some(path)) => std::env::set_var("PATH", path),
        Ok(None) => {}
        Err(error) => tracing::error!("tool PATH: {error}"),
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
