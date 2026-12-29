use super::{build_router, init_proxy_route, models_root, prepare_service};
use crate::app::{self, hub, service};
use crate::listening::watching as listen_watch;
use crate::{setup, AppState};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, TryRecvError};
use std::time::{Duration, Instant};

/// Поднять axum-сервер БЛОКИРУЮЩЕ на собственном tokio-рантайме. Для встраивания в десктоп-оболочку ОДНИМ
/// процессом (вместо запуска speech-server.exe отдельным subprocess) — вызывать из фонового std::thread.
/// Слушатель уже занят вызывающим (service::claim_port).
pub fn serve_blocking(repo_root: impl AsRef<Path>, listener: TcpListener) -> anyhow::Result<()> {
    serve_blocking_notifying(repo_root.as_ref(), listener, || Ok(()))
}

fn serve_blocking_notifying(root: &Path, listener: TcpListener, prepared: impl FnOnce() -> anyhow::Result<()>) -> anyhow::Result<()> {
    tokio::runtime::Runtime::new()?.block_on(serve_embedded(root, listener, None, prepared))
}

async fn serve_embedded(
    root: &Path,
    listener: TcpListener,
    web_root: Option<PathBuf>,
    prepared: impl FnOnce() -> anyhow::Result<()>,
) -> anyhow::Result<()> {
    let state = prepare_embedded(root, web_root, prepare_service, |state, path| state.web_root = Some(path), prepared)?;
    serve(state, listener).await
}

pub(super) fn prepare_embedded<T>(
    root: &Path,
    web_root: Option<PathBuf>,
    prepare: impl FnOnce(&Path) -> anyhow::Result<T>,
    set_web_root: impl FnOnce(&mut T, PathBuf),
    prepared: impl FnOnce() -> anyhow::Result<()>,
) -> anyhow::Result<T> {
    let mut state = prepare(root)?;
    if let Some(path) = web_root {
        set_web_root(&mut state, path);
    }
    prepared()?;
    Ok(state)
}

type EmbeddedServer = std::pin::Pin<Box<dyn std::future::Future<Output = anyhow::Result<()>> + Send>>;

pub fn start_embedded(
    root: &Path,
    web_root: Option<PathBuf>,
    block_on: impl FnOnce(EmbeddedServer) -> anyhow::Result<()> + Send + 'static,
) -> Result<u16, String> {
    let port = service::listen_port()?;
    let claim = service::claim_port(port, Duration::from_secs(20));
    let Some(listener) = embedded_listener(claim, port, web_root.is_some(), || init_proxy_route(root))? else {
        return Ok(port);
    };
    let root = root.to_owned();
    let (tx, rx) = mpsc::channel();
    std::thread::Builder::new()
        .name("speech-server".into())
        .spawn(move || {
            let ready = tx.clone();
            let prepared = move || {
                ready.send(Startup::Prepared).map_err(|_| anyhow::anyhow!("Окно перестало ожидать запуск сервера"))
            };
            let result = if web_root.is_some() {
                block_on(Box::pin(async move { serve_embedded(&root, listener, web_root, prepared).await }))
            } else {
                serve_blocking_notifying(&root, listener, prepared)
            }.map_err(|e| format!("{e:#}"));
            if let Err(e) = &result {
                eprintln!("[ERROR] встроенный speech-server остановился: {e}");
            }
            let _ = tx.send(Startup::Stopped(result));
        })
        .map_err(|e| format!("Не удалось запустить поток сервера Speech Studio: {e}"))?;
    wait_for_own_service(port, || rx.recv(), || rx.try_recv(), Instant::now, || {
        service::wait_until_serving(port, Duration::from_millis(500))
    })?;
    Ok(port)
}

pub(super) fn embedded_listener(
    claim: Result<service::Claim, service::PortBusy>,
    port: u16,
    standalone: bool,
    proxy: impl FnOnce(),
) -> Result<Option<TcpListener>, String> {
    match claim.map_err(|busy| busy.to_string())? {
        service::Claim::Bound(listener) => Ok(Some(listener)),
        service::Claim::AlreadyRunning(running) => {
            if standalone {
                return Err(format!(
                    "127.0.0.1:{port}: уже запущена Speech Studio {} ({}). Закройте её или задайте другой SPEECH_STUDIO_PORT.",
                    running.version, running.service_executable
                ));
            }
            proxy();
            eprintln!(
                "на 127.0.0.1:{port} уже работает Speech Studio {} ({}): окно откроется на неё",
                running.version, running.service_executable
            );
            Ok(None)
        }
    }
}

pub(super) enum Startup {
    Prepared,
    Stopped(Result<(), String>),
}

pub(super) fn wait_for_own_service(
    port: u16,
    receive: impl FnOnce() -> Result<Startup, mpsc::RecvError>,
    poll: impl Fn() -> Result<Startup, TryRecvError>,
    now: impl Fn() -> Instant,
    health: impl Fn() -> bool,
) -> Result<(), String> {
    let stopped = |result| match result {
        Err(e) => format!("Встроенный сервер Speech Studio не запустился: {e}"),
        Ok(()) => "Встроенный сервер Speech Studio остановился сразу после запуска.".to_string(),
    };
    let disconnected = "Поток встроенного сервера Speech Studio аварийно завершился при запуске.";
    match receive().map_err(|_| disconnected)? {
        Startup::Prepared => {}
        Startup::Stopped(result) => return Err(stopped(result)),
    }
    let deadline = now() + Duration::from_secs(30);
    loop {
        match poll() {
            Ok(Startup::Stopped(result)) => return Err(stopped(result)),
            Ok(Startup::Prepared) => return Err("Повторное подтверждение подготовки сервера.".into()),
            Err(TryRecvError::Disconnected) => return Err(disconnected.into()),
            Err(TryRecvError::Empty) => {}
        }
        if now() >= deadline {
            return Err(format!("Встроенный сервер Speech Studio не ответил на 127.0.0.1:{port} за 30 с."));
        }
        if health() {
            return Ok(());
        }
    }
}

impl AppState {
    pub(super) fn recover_archive_imports(&self) {
        if let Err(error) = crate::speech::archive_import::recover_imports(&self.workspace, &self.voices_dir) {
            tracing::error!("archive import recovery: {error}");
        }
    }

    pub(crate) fn archive_published(workspace: &Path, pid: &str, added: bool) {
        if let Err(error) = app::project_revision_at(&workspace.join(pid)) {
            tracing::error!("committed archive revision: {error}");
        }
        let super::context::SaveOrigin { actor, job, .. } = super::context::save_origin();
        super::context::record_save(1);
        app::publish(serde_json::json!({"changed":"project", "pid":pid, "rev":1, "by":actor, "job":job}));
        if added {
            app::publish(serde_json::json!({"changed":"voices"}));
        }
    }
}

/// Обслуживать API и SPA на занятом слушателе до остановки рантайма.
pub async fn serve(state: AppState, listener: std::net::TcpListener) -> anyhow::Result<()> {
    state.recover_archive_imports();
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
    let retention = crate::speech::live_retention(state.workspace.clone(), state.jobs.clone());
    tokio::select! {
        result = async { axum::serve(listener, build_router(state)).await } => result?,
        () = retention => anyhow::bail!("Live retention stopped"),
    }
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
