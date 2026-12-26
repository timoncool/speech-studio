use super::{augment_path_for_tools, build_router, init_proxy_route, models_root};
use crate::app::{self, hub, service};
use crate::listening::watching as listen_watch;
use crate::{setup, AppState};
use std::path::Path;

/// Поднять axum-сервер БЛОКИРУЮЩЕ на собственном tokio-рантайме. Для встраивания в десктоп-оболочку ОДНИМ
/// процессом (вместо запуска speech-server.exe отдельным subprocess) — вызывать из фонового std::thread.
/// Слушатель уже занят вызывающим (service::claim_port); augment PATH под инструменты делается здесь же.
pub fn serve_blocking(repo_root: impl AsRef<Path>, listener: std::net::TcpListener) -> anyhow::Result<()> {
    let root = repo_root.as_ref().to_path_buf();
    let rt = tokio::runtime::Runtime::new()?;
    rt.block_on(async move {
        augment_path_for_tools(&root);
        apply_hf_mirror(&root);
        init_proxy_route(&root);
        serve(AppState::new(&root), listener).await
    })
}

/// Обслуживать API и SPA на занятом слушателе до остановки рантайма.
pub async fn serve(state: AppState, listener: std::net::TcpListener) -> anyhow::Result<()> {
    listener.set_nonblocking(true)?;
    service::record_port(listener.local_addr()?.port());
    apply_hf_mirror(&state.repo_root);
    let listener = tokio::net::TcpListener::from_std(listener)?;
    hub::start(&state.repo_root, &state.workspace);
    listen_watch::resume(app::listening::watch_dependencies(&state));
    // models another program already has are linked in at start; only what is missing everywhere is downloaded
    let root = state.repo_root.clone();
    tokio::task::spawn_blocking(move || {
        let _permit = match crate::model_storage::writer(&root) {
            Ok(permit) => permit,
            Err(e) => {
                tracing::warn!("startup import: {e}");
                return;
            }
        };
        for (id, app) in setup::import_from_neighbors(&root, &hub::neighbors(), false) {
            tracing::info!("model {id} taken from {app}, not downloaded");
        }
    });
    axum::serve(listener, build_router(state)).await?;
    Ok(())
}

/// The saved `hf_mirror` setting ("official" | "mirror", default "official") from active.json.
pub(crate) fn hf_mirror_saved(models_root: &Path) -> String {
    crate::engines::models::load_selection(models_root)
        .get("hf_mirror")
        .and_then(serde_json::Value::as_str)
        .filter(|v| matches!(*v, "official" | "mirror"))
        .map(str::to_string)
        .unwrap_or_else(|| "official".to_string())
}

/// The download source for huggingface.co, from the environment first (`HF_ENDPOINT`, like the huggingface CLIs):
/// a set variable always means the mirror. Otherwise the saved `hf_mirror` setting decides (`mirror` or `official`).
fn apply_hf_mirror(repo_root: &Path) {
    let mirror = match std::env::var_os("HF_ENDPOINT") {
        Some(_) => true,
        None => hf_mirror_saved(&models_root(repo_root)) == "mirror",
    };
    setup::set_hf_mirror(mirror);
    tracing::info!("hf downloads: {}", if mirror { "hf-mirror.com" } else { "huggingface.co" });
}
