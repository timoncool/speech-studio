//! Фоновая закачка компонентов («Первый запуск» и менеджер моделей): своим потоком, мимо GPU-очереди джоб,
//! так что 12 ГБ кванта не держат превью-кадры, анализ и рендер, а закачка не стоит за идущим рендером.
//! Состояние видно в GET /setup/status (`active`) без SSE, сохраняется в models/.setup-download.json и
//! переживает перезапуск: оборванная закачка показывается «прервано» и докачивается с места (Range + манифест
//! чанков), пауза — то же самое по кнопке.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::setup::{self, DlError};
use super::engine_setup::repair::Prepared;
use crate::speech::dictionary_download::{self, Consent, Dictionary};

mod queue;
mod subscriptions;
#[cfg(test)]
mod subscription_tests;
mod model_events;
#[cfg(test)]
pub(super) mod model_tests;
pub(super) mod packages;
#[cfg(test)]
mod package_tests;
#[cfg(test)]
mod upgrade_tests;
pub use queue::{DownloadSnapshot, MutationGuard, QueueSnapshot};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DownloadStatus {
    Queued,
    Downloading,
    Completed,
    /// Остановлена кнопкой: скачанное лежит в .part и докачается следующим запуском.
    Paused,
    /// Оборвана закрытием или падением приложения; докачивается так же, как после паузы.
    Interrupted,
    Failed,
    Cancelled,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PartProgress {
    pub id: String,
    pub done: u64,
    pub total: u64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DownloadJob {
    pub id: String,
    #[serde(default = "first_attempt")]
    pub attempt: u64,
    #[serde(default)]
    pub position: Option<u64>,
    /// Компоненты этой закачки (их же шлёт кнопка «Продолжить»).
    pub ids: Vec<String>,
    #[serde(default)]
    pub requirement: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    resume_target: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    transfer_target: Option<String>,
    pub status: DownloadStatus,
    /// Что делается сейчас: waiting (эти компоненты качает кто-то ещё) | verify (SHA-256) | download | extract.
    pub phase: String,
    pub downloaded: u64,
    pub total: u64,
    pub speed_bps: u64,
    /// Сколько секунд сервер просит подождать (429/5xx или исчерпанное окно RateLimit); 0 — не ждём.
    pub waiting_s: u64,
    pub parts: Vec<PartProgress>,
    /// Код ошибки (disk_space, hash_mismatch, size_mismatch, rate_limited, network, http_status, io, extract,
    /// proxy, interrupted) и подробность для журнала.
    pub error_code: Option<String>,
    pub error: Option<String>,
    pub started_at: u64,
    pub updated_at: u64,
}

fn first_attempt() -> u64 { 1 }

#[derive(Clone, Default, Serialize, Deserialize)]
struct PersistentState {
    active: Option<DownloadJob>,
    #[serde(default)]
    queue: QueueSnapshot,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    subscriptions: Vec<subscriptions::Subscription>,
}

const RUNNING: u8 = 0;
const PAUSED: u8 = 1;
const COMMITTING: u8 = 2;
const STOPPING: u8 = 3;

fn seal(pause: &AtomicU8) -> Result<(), DlError> {
    // The last verification checkpoint and pause must have a single winner.
    loop {
        match pause.compare_exchange(RUNNING, COMMITTING, Ordering::SeqCst, Ordering::SeqCst) {
            Ok(_) => return Ok(()),
            Err(STOPPING) => std::thread::sleep(Duration::from_millis(1)),
            Err(_) => return Err(DlError::new(setup::CANCELLED, t!("setup-paused"))),
        }
    }
}

struct Inner {
    repo_root: PathBuf,
    models_root: PathBuf,
    state_path: PathBuf,
    load_error: Mutex<Option<String>>,
    starting: queue::Gate,
    publishing: queue::Gate,
    mutations: Mutex<Vec<Arc<Option<Vec<String>>>>>,
    pending: Mutex<queue::Dispatch>,
    state: Mutex<PersistentState>,
    /// Флаг паузы текущей закачки. У каждой закачки свой: поток прошлой, ещё дочитывающий кусок после паузы,
    /// не оживает от старта следующей.
    pause: Mutex<Arc<AtomicU8>>,
    last_persist: Mutex<Instant>,
}

#[derive(Clone)]
pub struct Downloads {
    inner: Arc<Inner>,
    pub(super) catalog: fn() -> Vec<setup::Component>,
}

fn now_s() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

fn pin_digest(data: &Path, models: &Path, prepared: &Prepared) -> String {
    let pins: Vec<_> = prepared.transfer.pins().iter().map(|pin| {
        (pin.dest_rel, pin.url, pin.size, pin.sha256, format!("{:?}", pin.extract))
    }).collect();
    let target = serde_json::json!([
        data.as_os_str().as_encoded_bytes(),
        models.as_os_str().as_encoded_bytes(),
        prepared.transfer.ids(),
        prepared.resume_target(),
        pins,
    ]);
    blake3::hash(target.to_string().as_bytes()).to_hex().to_string()
}

fn transfer_target(data: &Path, models: &Path, prepared: &Prepared) -> Result<String, DlError> {
    let mut roots = serde_json::json!([
        data.canonicalize()?.as_os_str().as_encoded_bytes(),
        models.canonicalize()?.as_os_str().as_encoded_bytes(),
    ]);
    if prepared.generation.as_deref().is_some_and(|token| token.starts_with("ipa:")) {
        roots = serde_json::json!([roots, setup::MoveWriter::stored_identity(&models.canonicalize()?)?]);
    }
    Ok(format!("{}:{}", pin_digest(data, models, prepared), blake3::hash(roots.to_string().as_bytes()).to_hex()))
}

/// Закачка, оставшаяся «идущей» в файле состояния, оборвалась вместе с прошлым процессом.
fn recover_interrupted(state: &mut PersistentState) -> bool {
    let Some(job) = state.active.as_mut() else { return false };
    if job.status != DownloadStatus::Downloading {
        return false;
    }
    job.status = DownloadStatus::Interrupted;
    job.error_code = Some("interrupted".into());
    job.error = Some(t!("downloads-interrupted"));
    job.speed_bps = 0;
    job.waiting_s = 0;
    true
}

fn persist(path: &Path, state: &PersistentState) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let mut tmp = tempfile::NamedTempFile::new_in(path.parent().ok_or_else(|| std::io::Error::other("Missing state directory"))?)?;
    serde_json::to_writer_pretty(&mut tmp, state).map_err(std::io::Error::other)?;
    tmp.as_file().sync_all()?;
    tmp.persist(path).map_err(|e| e.error)?;
    Ok(())
}

impl Downloads {
    pub fn open(repo_root: &Path) -> Self {
        Self::open_in(repo_root, &super::models_root(repo_root))
    }

    fn open_in(repo_root: &Path, library: &Path) -> Self {
        let dir = if library == repo_root.join("models") {
            library.to_owned()
        } else {
            use sha2::{Digest, Sha256};
            let profile: String = Sha256::digest(repo_root.as_os_str().as_encoded_bytes())
                .iter().map(|byte| format!("{byte:02x}")).collect();
            library.join(".speech-profiles").join(profile)
        };
        let state_path = dir.join(".setup-download.json");
        let loaded = (|| {
            // A move can temporarily detach the library; absence then does not mean a fresh queue.
            let _permit = crate::model_storage::writer(repo_root).map_err(|e| e.detail)?;
            if repo_root.try_exists().map_err(|e| e.to_string())? && library.try_exists().map_err(|e| e.to_string())? {
                setup::recover_installation(repo_root, library).map_err(|e| e.to_string())?;
            }
            match std::fs::read_to_string(&state_path) {
            Ok(text) => serde_json::from_str::<Value>(&text)
                .map_err(|e| e.to_string())
                .and_then(|value| {
                    let valid = value.as_object().is_some_and(|object| {
                        object.contains_key("active") && object.keys().all(|key| matches!(key.as_str(), "active" | "queue" | "subscriptions"))
                    });
                    if !valid {
                        return Err("unknown download state format".to_owned());
                    }
                    let state = serde_json::from_str::<PersistentState>(&text).map_err(|e| e.to_string())?;
                    state.validate()?;
                    Ok(state)
                }),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(PersistentState::default()),
            Err(e) => Err(e.to_string()),
            }
        })();
        let (mut state, mut load_error) = match loaded {
            Ok(state) => (state, None),
            Err(error) => {
                tracing::error!("{}: {error}", state_path.display());
                (PersistentState::default(), Some(error))
            }
        };
        let interrupted = recover_interrupted(&mut state);
        let migrate = state.queue.items.is_empty() && state.active.is_some();
        let waiting = state.interrupt_waiters();
        if interrupted || migrate || waiting || !state.subscriptions.is_empty() {
            state.subscriptions.clear();
            state.queue.record(state.active.as_ref());
            let saved = crate::model_storage::writer(repo_root)
                .and_then(|_permit| persist(&state_path, &state).map_err(DlError::from));
            if let Err(e) = saved {
                tracing::warn!("{}: {e}", state_path.display());
                load_error = Some(e.to_string());
            }
        }
        Downloads {
            catalog: setup::manifest,
            inner: Arc::new(Inner {
                repo_root: repo_root.to_path_buf(),
                models_root: library.to_owned(),
                state_path,
                load_error: Mutex::new(load_error),
                state: Mutex::new(state),
                pause: Mutex::new(Arc::new(AtomicU8::new(RUNNING))),
                starting: queue::Gate::default(),
                publishing: queue::Gate::default(),
                mutations: Mutex::default(),
                pending: Mutex::default(),
                last_persist: Mutex::new(Instant::now()),
            }),
        }
    }

    pub fn active(&self) -> Option<DownloadJob> {
        lock(&self.inner.state).active.clone()
    }

    pub fn snapshot(&self) -> Result<DownloadSnapshot, DlError> {
        self.readable()?;
        let state = lock(&self.inner.state);
        Ok(DownloadSnapshot { active: state.active.clone(), queue: state.queue.clone() })
    }

    /// Принять заявку в общую очередь установки.
    pub fn start(&self, ids: Vec<String>) -> Result<DownloadJob, DlError> {
        if ids.iter().any(|id| serde_json::from_value::<Dictionary>(Value::String(id.clone())).is_ok()) {
            return Err(DlError::new("window_required", "dictionary_consent_required"));
        }
        self.start_with(ids, None, |run| {
            std::thread::Builder::new().name("setup-download".into()).spawn(run).map(|_| ())
        })
    }

    pub fn start_requirement(&self, key: String, target: Option<String>) -> Result<DownloadJob, DlError> {
        self.start_checked(Vec::new(), Some(key), target, |run| {
            std::thread::Builder::new().name("setup-download".into()).spawn(run).map(|_| ())
        })
    }

    fn start_with(
        &self,
        ids: Vec<String>,
        requirement: Option<String>,
        spawn: impl FnOnce(Box<dyn FnOnce() + Send>) -> std::io::Result<()>,
    ) -> Result<DownloadJob, DlError> {
        self.start_checked(ids, requirement, None, spawn)
    }

    fn start_checked(
        &self,
        ids: Vec<String>,
        requirement: Option<String>,
        confirmed: Option<String>,
        spawn: impl FnOnce(Box<dyn FnOnce() + Send>) -> std::io::Result<()>,
    ) -> Result<DownloadJob, DlError> {
        self.enqueue(ids, requirement, confirmed, None, None, spawn)
    }

    pub(super) fn enqueue_generation(&self, plan: &super::component_sessions::Plan) -> Result<DownloadJob, DlError> {
        self.enqueue_generation_for(plan, None)
    }

    pub(crate) fn enqueue_generation_for(&self, plan: &super::component_sessions::Plan, window: Option<uuid::Uuid>) -> Result<DownloadJob, DlError> {
        self.enqueue_for(Vec::new(), None, None, None, Some(plan.token()?), window, |run| {
            std::thread::Builder::new().name("setup-download".into()).spawn(run).map(|_| ())
        })
    }

    pub(crate) fn confirm_dictionary(&self, consent: Consent) -> Result<DownloadJob, DlError> {
        self.confirm_dictionary_with(consent, |run| {
            std::thread::Builder::new().name("setup-download".into()).spawn(run).map(|_| ())
        })
    }

    pub(super) fn confirm_dictionary_with(
        &self, consent: Consent, spawn: impl FnOnce(Box<dyn FnOnce() + Send>) -> std::io::Result<()>,
    ) -> Result<DownloadJob, DlError> {
        self.enqueue(Vec::new(), None, None, None, Some(consent.token()?), spawn)
    }

    fn dictionary_plan(&self, token: &str) -> Result<Prepared, DlError> {
        let data = &self.inner.repo_root;
        let models = &self.inner.models_root;
        let plan = Consent::parse(token)?.id.plan(data, models, (self.catalog)())?;
        if models != &super::models_root(data) {
            return Err(DlError::new("requirement_changed", "dictionary_root_changed"));
        }
        if plan.ids() == ["ruaccent"] {
            // Package generations live outside the flat tree read by local stress hints.
            let snapshot = crate::model_storage::sessions(data).pin()
                .map_err(|e| DlError::new("busy", e.to_string()))?;
            match snapshot.acquire("ruaccent") {
                Err(e) if e.to_string() == "not_selected" => {}
                Err(e) => return Err(DlError::new("generation_changed", e.to_string())),
                Ok(_) => return Err(DlError::new("generation_changed", "dictionary_root_changed")),
            }
        }
        Ok(Prepared::generation(data, models, plan, token.to_owned()))
    }

    fn run(&self, job: &DownloadJob, prepared: &Prepared, pause: Arc<AtomicU8>, reserved: bool) -> (Result<Value, DlError>, bool) {
        let stop = || pause.load(Ordering::SeqCst) == PAUSED;
        let mut delivery = model_events::Delivery::default();
        // a panic in the download must end the job as failed: a thread gone silently leaves it «downloading» for good
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let dictionary = prepared.generation.as_deref().filter(|s| s.starts_with("ipa:"));
            let generation = prepared.generation.as_ref().filter(|_| dictionary.is_none()).map(|token|
                super::component_sessions::Plan::resume(&self.inner.repo_root, token)).transpose()?;
            let current = if let Some(token) = dictionary {
                self.dictionary_plan(token)?
            } else if let Some(plan) = &generation {
                Prepared::generation(&self.inner.repo_root, &self.inner.models_root, plan.transfer()?, plan.token()?)
            } else {
                self.prepare(&job.ids, job.requirement.as_ref())?
            };
            let target = transfer_target(&self.inner.repo_root, &self.inner.models_root, &current)?;
            if job.transfer_target.as_deref() != Some(target.as_str()) {
                return Err(DlError::new("requirement_changed", "Download target changed"));
            }
            if !reserved {
                prepared.transfer.reserve()?;
                if transfer_target(&self.inner.repo_root, &self.inner.models_root, prepared)? != target {
                    return Err(DlError::new("requirement_changed", "Download root changed"));
                }
            }
            self.check_queue_space(prepared)?;
            prepared.check_admission()?;
            if stop() {
                return Err(DlError::new(setup::CANCELLED, t!("setup-paused")));
            }
            if dictionary.is_none() {
                delivery = model_events::Delivery::new(&prepared.transfer, generation.as_ref(),
                    &self.inner.repo_root, &self.inner.models_root);
            }
            let on_progress = |ev: Value| {
                delivery.observe(&ev);
                self.progress(&job.id, job.attempt, &ev);
            };
            if let Some(token) = dictionary {
                let data = &self.inner.repo_root;
                let models = &self.inner.models_root;
                let validate = || {
                    if transfer_target(data, models, &self.dictionary_plan(token)?)? != target {
                        return Err(DlError::new("requirement_changed", "dictionary_target_changed"));
                    }
                    Ok(())
                };
                dictionary_download::install(data, models, &prepared.transfer, &stop, &on_progress, validate, || seal(&pause))?;
                Ok(Value::Null)
            } else if let Some(plan) = generation {
                setup::fetch_plan(&prepared.transfer, &stop, &on_progress, || {
                    prepared.check_admission()?;
                    Ok((None, ()))
                },
                    || seal(&pause), |_| ())?;
                prepared.check_admission()?;
                plan.complete()?;
                Ok(Value::Null)
            } else {
                prepared.run_with(&stop, &on_progress, || seal(&pause))
            }
        }))
        .unwrap_or_else(|_| {
            Err(setup::DlError::new("panic", t!("downloads-panicked", error = "setup".to_string())))
        });
        let model = delivery.counts(result.is_ok(), result.as_ref().err().and_then(DlError::failed_download));
        (result, model)
    }

    fn finish(&self, state: &mut PersistentState, id: &str, attempt: u64, res: Result<Value, DlError>, model: bool) {
        if let Some(job) = state.active.as_mut().filter(|j| j.running(id, attempt)) {
            job.speed_bps = 0;
            job.waiting_s = 0;
            job.updated_at = now_s();
            match res {
                Ok(_) => {
                    job.status = DownloadStatus::Completed;
                    job.phase.clear();
                    job.downloaded = job.total;
                    for p in job.parts.iter_mut() {
                        p.done = p.total;
                    }
                }
                Err(e) if e.code == setup::CANCELLED => {
                    job.status = if job.phase == "cancelling" { DownloadStatus::Cancelled } else { DownloadStatus::Paused };
                    if job.dictionary() { job.phase.clear(); }
                }
                Err(e) => {
                    tracing::warn!("download {:?}: {} ({})", job.ids, e.detail, e.code);
                    if model && !job.dictionary() { crate::app::hub::setup_failed(e.code, &job.ids, &e.detail); }
                    job.status = DownloadStatus::Failed;
                    job.error_code = Some(e.code.to_string());
                    job.error = Some(e.detail);
                }
            }
            if model && job.status == DownloadStatus::Completed && !job.dictionary() {
                crate::app::hub::setup_ready();
            }
            state.clear_subscriptions(id, attempt);
            state.queue.record(state.active.as_ref());
        }
    }

    #[cfg(test)]
    fn apply_progress(&self, id: &str, ev: &Value) {
        self.progress(id, 1, ev);
    }

    fn progress(&self, id: &str, attempt: u64, ev: &Value) {
        let _publish = self.inner.publishing.enter();
        let mut state = lock(&self.inner.state).clone();
        let Some(job) = state.active.as_mut().filter(|j| j.running(id, attempt)) else { return };
        if matches!(job.phase.as_str(), "pausing" | "cancelling") { return; }
        let num = |k: &str| ev.get(k).and_then(Value::as_u64);
        if let Some(phase) = ev.get("phase").and_then(Value::as_str) {
            job.phase = phase.to_string();
        }
        // Verification emits counters local to each pin, including healthy files.
        if job.phase == "download" || (job.requirement.is_none() && job.phase != "verify") {
            if let Some(v) = num("downloaded") {
                job.downloaded = v;
            }
            if let Some(v) = num("total") {
                job.total = v;
            }
        }
        if let Some(v) = num("speed_bps") {
            job.speed_bps = v;
        }
        if let Some(v) = num("waiting_s") {
            job.waiting_s = v;
        }
        if let Some(parts) = ev.get("parts").and_then(Value::as_array) {
            job.parts = parts
                .iter()
                .map(|p| PartProgress {
                    id: p.get("component").and_then(Value::as_str).unwrap_or_default().to_string(),
                    done: p.get("done").and_then(Value::as_u64).unwrap_or(0),
                    total: p.get("total").and_then(Value::as_u64).unwrap_or(0),
                })
                .collect();
        }
        job.updated_at = now_s();
        // Диск — не на каждый тик: после перезапуска достаточно снимка раз в пару секунд.
        state.queue.record(state.active.as_ref());
        let due = lock(&self.inner.last_persist).elapsed() > Duration::from_secs(2);
        if due {
            if let Err(e) = self.publish(state) {
                tracing::warn!("Download progress: {e}");
            }
        } else {
            *lock(&self.inner.state) = state;
        }
    }

    /// Поставить закачку на паузу: статус «пауза» сразу, воркеры останавливаются на ближайшем чтении, скачанное
    /// остаётся. Поток, дочитывающий кусок, держит компоненты занятыми — следующий старт их подождёт.
    pub fn pause(&self) -> bool {
        let Some(job) = self.active().filter(|j| j.status == DownloadStatus::Downloading) else { return false };
        match self.control(&job.id, job.attempt, "pause") {
            Ok(_) => true,
            Err(e) => {
                tracing::warn!("Download pause: {e}");
                false
            }
        }
    }

    /// Забыть остановленную закачку удалённых компонентов, чтобы «Продолжить» не вернуло удалённые гигабайты.
    pub fn forget_covering(&self, removed: &[String]) {
        let _publish = self.inner.publishing.enter();
        let mut state = lock(&self.inner.state).clone();
        let stale = |j: &DownloadJob| !j.live() && j.ids.iter().any(|id| removed.contains(id));
        if state.active.as_ref().is_some_and(stale) {
            state.active = None;
        }
        let count = state.queue.items.len();
        state.queue.items.retain(|j| !stale(j));
        if count != state.queue.items.len() {
            state.queue.record(None);
            self.publish_terminal(state);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    pub(super) fn job(status: DownloadStatus) -> DownloadJob {
        DownloadJob {
            id: "x".into(),
            attempt: 1,
            position: None,
            ids: vec!["gemma-q8_0".into()],
            requirement: None,
            resume_target: None,
            transfer_target: None,
            status,
            phase: "download".into(),
            downloaded: 5,
            total: 10,
            speed_bps: 7,
            waiting_s: 3,
            parts: vec![],
            error_code: None,
            error: None,
            started_at: 0,
            updated_at: 0,
        }
    }

    #[test]
    fn a_download_running_at_exit_comes_back_as_interrupted() {
        let mut st = PersistentState { active: Some(job(DownloadStatus::Downloading)), ..Default::default() };
        assert!(recover_interrupted(&mut st));
        let j = st.active.unwrap();
        assert_eq!(j.status, DownloadStatus::Interrupted);
        assert_eq!(j.error_code.as_deref(), Some("interrupted"));
        assert_eq!((j.speed_bps, j.waiting_s, j.downloaded), (0, 0, 5), "скачанное не обнуляется");

        let mut done = PersistentState { active: Some(job(DownloadStatus::Completed)), ..Default::default() };
        assert!(!recover_interrupted(&mut done));
    }

    #[test]
    fn state_survives_a_restart_and_removal_forgets_it() {
        let root = std::env::temp_dir().join(format!("dub-dl-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(root.join("models")).unwrap();
        persist(&root.join("models/.setup-download.json"), &PersistentState { active: Some(job(DownloadStatus::Downloading)), ..Default::default() }).unwrap();
        let d = Downloads::open(&root);
        assert_eq!(d.active().unwrap().status, DownloadStatus::Interrupted);
        assert!(!d.pause(), "пауза без идущей закачки ничего не делает");
        d.forget_covering(&["langid".into()]);
        assert!(d.active().is_some(), "чужие компоненты не забываются");
        d.forget_covering(&["gemma-q8_0".into()]);
        assert!(d.active().is_none());
        assert!(Downloads::open(&root).active().is_none(), "забытое не возвращается после перезапуска");
        std::fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn unreadable_or_foreign_state_is_not_overwritten() {
        for contents in ["{broken", r#"{"future":true}"#] {
            let root = tempfile::tempdir().unwrap();
            let models = root.path().join("models");
            std::fs::create_dir_all(&models).unwrap();
            let path = models.join(".setup-download.json");
            std::fs::write(&path, contents).unwrap();

            let downloads = Downloads::open(root.path());
            let error = downloads.start(vec!["langid".into()]).unwrap_err();
            assert_eq!(error.code, "io");
            assert_eq!(std::fs::read_to_string(path).unwrap(), contents);
        }
    }

    #[test]
    fn legacy_active_is_migrated_into_the_queue_snapshot() {
        let root = tempfile::tempdir().unwrap();
        let models = root.path().join("models");
        std::fs::create_dir_all(&models).unwrap();
        let mut legacy = serde_json::to_value(job(DownloadStatus::Downloading)).unwrap();
        legacy.as_object_mut().unwrap().remove("attempt");
        legacy.as_object_mut().unwrap().remove("position");
        std::fs::write(models.join(".setup-download.json"),
            serde_json::to_vec(&serde_json::json!({"active": legacy})).unwrap()).unwrap();

        let downloads = Downloads::open(root.path());
        let snapshot = downloads.snapshot().unwrap();
        let active = snapshot.active.unwrap();
        assert_eq!((active.status, active.attempt, active.position), (DownloadStatus::Interrupted, 1, None));
        assert_eq!(snapshot.queue.items.len(), 1);
        assert_eq!(snapshot.queue.items[0].id, active.id);
        assert_eq!(snapshot.queue.items[0].status, active.status);
        assert!(snapshot.queue.revision > 0);
        let reopened = Downloads::open(root.path()).snapshot().unwrap();
        assert_eq!(reopened.queue.revision, snapshot.queue.revision);
        assert_eq!(reopened.queue.items[0].status, DownloadStatus::Interrupted);
    }

    #[test]
    fn changed_transfer_target_is_refused_on_resume() {
        let root = tempfile::tempdir().unwrap();
        let downloads = Downloads::open(root.path());
        let mut held = None;
        let ids = vec!["langid".to_owned()];
        downloads.start_with(ids.clone(), None, |run| {
            held = Some(run);
            Ok(())
        }).unwrap();
        assert!(downloads.pause());
        held.unwrap()();
        lock(&downloads.inner.state).active.as_mut().unwrap().transfer_target = Some("old target".into());
        let error = downloads.start_with(ids, None, |_| panic!("changed target started")).unwrap_err();
        assert_eq!(error.code, "requirement_changed");
    }

    #[test]
    fn changed_transfer_target_is_refused_before_writer_runs() {
        let root = tempfile::tempdir().unwrap();
        let downloads = Downloads::open(root.path());
        let mut held = None;
        downloads.start_with(vec!["langid".into()], None, |run| {
            held = Some(run);
            Ok(())
        }).unwrap();
        lock(&downloads.inner.state).active.as_mut().unwrap().transfer_target = Some("old target".into());
        held.unwrap()();
        let job = downloads.active().unwrap();
        assert_eq!(job.status, DownloadStatus::Failed);
        assert_eq!(job.error_code.as_deref(), Some("requirement_changed"));
    }

    #[test]
    fn pause_is_immediate_and_a_late_result_of_an_old_job_is_ignored() {
        let root = std::env::temp_dir().join(format!("dub-dl-{}", uuid::Uuid::new_v4().simple()));
        let d = Downloads::open(&root);
        let flag = Arc::new(AtomicU8::new(RUNNING));
        *lock(&d.inner.pause) = flag.clone();
        lock(&d.inner.state).active = Some(job(DownloadStatus::Downloading));
        assert!(d.pause());
        assert_eq!(flag.load(Ordering::SeqCst), PAUSED, "воркеры получают стоп");
        assert_eq!(seal(&flag).unwrap_err().code, setup::CANCELLED);
        let j = d.active().unwrap();
        assert_eq!((j.status, j.speed_bps), (DownloadStatus::Paused, 0), "статус «пауза» сразу");
        d.apply_progress("x", &serde_json::json!({ "downloaded": 9 }));
        assert_eq!(d.active().unwrap().downloaded, 5, "прогресс остановленной закачки не пишется");
        lock(&d.inner.state).active.as_mut().unwrap().id = "next".into();
        lock(&d.inner.state).active.as_mut().unwrap().status = DownloadStatus::Downloading;
        d.apply_progress("x", &serde_json::json!({ "downloaded": 9 }));
        assert_eq!(d.active().unwrap().downloaded, 5, "прогресс старой закачки не попадает в новую");
        std::fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn normal_install_keeps_aggregate_when_checking_last_part() {
        let root = tempfile::tempdir().unwrap();
        let d = Downloads::open(root.path());
        let mut current = job(DownloadStatus::Downloading);
        current.requirement = None;
        lock(&d.inner.state).active = Some(current);
        d.apply_progress("x", &serde_json::json!({"phase":"download","downloaded":873899222,"total":873899222}));
        d.apply_progress("x", &serde_json::json!({"phase":"verify","downloaded":26530309,"total":26530309}));
        let j = d.active().unwrap();
        assert_eq!((j.downloaded, j.total), (873899222, 873899222));
        assert_eq!(j.phase, "verify");
    }

    #[test]
    fn repair_counters_ignore_verification_of_installed_pins() {
        let root = tempfile::tempdir().unwrap();
        let d = Downloads::open(root.path());
        let mut current = job(DownloadStatus::Downloading);
        current.requirement = Some("qwen-base:Q8_0".into());
        lock(&d.inner.state).active = Some(current);
        d.apply_progress("x", &serde_json::json!({"phase":"download","downloaded":291,"total":291}));
        d.apply_progress("x", &serde_json::json!({"phase":"verify","downloaded":2000,"total":2000}));
        let j = d.active().unwrap();
        assert_eq!((j.downloaded, j.total), (291, 291));
        assert_eq!(j.phase, "verify");
    }

    #[test]
    fn pause_cannot_win_after_final_verification() {
        let root = tempfile::tempdir().unwrap();
        let d = Downloads::open(root.path());
        lock(&d.inner.state).active = Some(job(DownloadStatus::Downloading));
        let flag = lock(&d.inner.pause).clone();
        seal(&flag).unwrap();
        assert!(!d.pause());
        assert_eq!(d.active().unwrap().status, DownloadStatus::Downloading);
    }

    fn codec_catalog() -> Vec<setup::Component> {
        use crate::app::engine_setup::repair_tests::tiny;
        use acpp_server::asset::Build;
        let build = if cfg!(target_os = "macos") { Build::Metal } else { Build::Cpu };
        vec![
            tiny(crate::engines::acpp::component(build), "models/server.bin"),
            tiny("qwen3-tts-engine", "models/qwen3-tts/qwen-tokenizer-12hz-Q8_0.gguf"),
            tiny("qwen3-tts-q8_0", "models/qwen3-tts/qwen-talker-1.7b-base-Q8_0.gguf"),
            tiny("qwen3-tts", "models/qwen3-tts/qwen-talker-1.7b-base-Q4_K_M.gguf"),
        ]
    }

    #[test]
    fn queued_pin_change_fails_without_touching_parts_and_retry_keeps_history() {
        let root = tempfile::tempdir().unwrap();
        let models = root.path().join("models");
        std::fs::create_dir_all(models.join("qwen3-tts")).unwrap();
        std::fs::write(models.join("active.json"), br#"{"tts_backend":"cpu","local_backend":"cpu"}"#).unwrap();
        let part = models.join("qwen3-tts/qwen-tokenizer-12hz-Q8_0.gguf.part");
        std::fs::write(&part, b"ab").unwrap();
        let mut d = Downloads::open(root.path());
        d.catalog = || {
            let mut all = codec_catalog();
            let mut file = all[2].files[0].clone();
            file.url = "changed";
            all[2].files = vec![file].leak();
            all
        };
        let mut held = None;
        let first = d.start_with(vec!["langid".into()], None, |run| {
            held = Some(run);
            Ok(())
        }).unwrap();
        d.catalog = codec_catalog;
        let key = "qwen-base:Q8_0".to_string();
        let queued = d.start_with(vec![], Some(key.clone()), |_| panic!("parallel writer")).unwrap();
        d.control(&first.id, 1, "cancel").unwrap();
        held.unwrap()();
        let failed = d.active().unwrap();
        assert_eq!(failed.status, DownloadStatus::Failed);
        assert_eq!(failed.error_code.as_deref(), Some("requirement_changed"));
        assert_eq!(std::fs::read(&part).unwrap(), b"ab");
        let mut retry = None;
        let next = d.start_with(vec![], Some(key), |run| {
            retry = Some(run);
            Ok(())
        }).unwrap();
        assert_eq!(next.id, queued.id);
        assert_eq!(next.attempt, 2);
        d.progress(&next.id, 1, &serde_json::json!({"phase":"download", "downloaded":99}));
        let mut state = lock(&d.inner.state).clone();
        d.finish(&mut state, &next.id, 1, Ok(Value::Null), true);
        assert_eq!(state.active.unwrap(), next);
        assert_eq!(state.queue.items[1], failed);
        assert_eq!(d.control(&next.id, 1, "retry").unwrap_err().code, "busy");
        assert!(d.pause());
        retry.unwrap()();
    }

    #[test]
    fn panicking_writer_releases_its_transaction_before_the_next_attempt() {
        thread_local! {
            static FAIL: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
        }
        let root = tempfile::tempdir().unwrap();
        let models = root.path().join("models");
        std::fs::create_dir_all(&models).unwrap();
        std::fs::write(models.join("active.json"), br#"{"tts_backend":"cpu","local_backend":"cpu"}"#).unwrap();
        let mut d = Downloads::open(root.path());
        d.catalog = || {
            if FAIL.with(|flag| flag.get()) {
                panic!("controlled planner failure");
            }
            codec_catalog()
        };
        let mut held = None;
        d.start_with(vec![], Some("qwen-base:Q8_0".into()), |run| {
            held = Some(run);
            Ok(())
        }).unwrap();
        let second = d.start_with(vec![], Some("qwen-base:Q4_K_M".into()), |_| panic!("parallel writer")).unwrap();
        FAIL.with(|flag| flag.set(true));
        held.unwrap()();
        FAIL.with(|flag| flag.set(false));
        let state = d.snapshot().unwrap();
        assert_eq!(state.active.unwrap().id, second.id);
        assert_eq!(state.queue.items.len(), 2);
        for item in state.queue.items {
            assert_eq!(item.status, DownloadStatus::Failed);
            assert_eq!(item.error_code.as_deref(), Some("panic"));
        }
        drop(setup::try_claim_storage(root.path(), &models).unwrap());
    }

    #[test]
    fn oversized_pinned_repair_is_refused_before_spawn() {
        let root = tempfile::tempdir().unwrap();
        let models = root.path().join("models");
        std::fs::create_dir_all(&models).unwrap();
        std::fs::write(models.join("active.json"), br#"{"tts_backend":"cpu","local_backend":"cpu"}"#).unwrap();
        let mut d = Downloads::open(root.path());
        d.catalog = || {
            let mut all = codec_catalog();
            let mut file = all[2].files[0].clone();
            file.size = 1 << 62;
            all[2].size = file.size;
            all[2].files = vec![file].leak();
            all
        };
        let error = d.start_with(vec![], Some("qwen-base:Q8_0".into()), |_| panic!("no space")).unwrap_err();
        assert_eq!(error.code, "disk_space");
        assert!(d.snapshot().unwrap().queue.items.is_empty());
    }

    #[test]
    fn fifo_drains_before_shared_codec_and_resumed_attempt() {
        use std::sync::mpsc;
        use std::fs;
        thread_local! {
            static BLOCK: std::cell::RefCell<Option<(mpsc::Sender<()>, mpsc::Receiver<()>)>> = const { std::cell::RefCell::new(None) };
        }
        fn catalog() -> Vec<setup::Component> {
            if let Some((started, release)) = BLOCK.with(|slot| slot.take()) {
                started.send(()).unwrap();
                release.recv_timeout(Duration::from_secs(15)).unwrap();
            }
            codec_catalog()
        }
        let root = tempfile::tempdir().unwrap();
        let models = root.path().join("models");
        fs::create_dir_all(models.join("qwen3-tts")).unwrap();
        fs::write(models.join("active.json"), br#"{"tts_backend":"cpu","local_backend":"cpu"}"#).unwrap();
        fs::write(models.join("server.bin"), b"abc").unwrap();
        for c in catalog().iter().skip(1) {
            fs::write(root.path().join(format!("{}.part", c.files[0].dest_rel)), b"abc").unwrap();
        }
        let mut d = Downloads::open(root.path());
        d.catalog = catalog;
        let (started, entered) = mpsc::channel();
        let (release, wait) = mpsc::channel();
        let mut worker = None;
        let a = d.start_with(vec![], Some("qwen-base:Q8_0".into()), |run| {
            worker = Some(std::thread::spawn(move || {
                BLOCK.with(|slot| slot.replace(Some((started, wait))));
                run();
            }));
            Ok(())
        }).unwrap();
        entered.recv_timeout(Duration::from_secs(10)).unwrap();
        let add_b = || d.start_with(vec!["langid".into()], None, |_| panic!("parallel B")).unwrap();
        let b = std::thread::scope(|scope| {
            let one = scope.spawn(add_b);
            let two = scope.spawn(add_b);
            let b = one.join().unwrap();
            assert_eq!(b, two.join().unwrap());
            b
        });
        let c = d.start_with(vec![], Some("qwen-base:Q4_K_M".into()), |_| panic!("parallel C")).unwrap();
        assert_eq!(c.position, Some(2));
        assert_eq!(add_b(), b);
        assert_eq!(d.control(&b.id, 1, "pause").unwrap_err().code, "busy");
        assert_eq!(d.control(&b.id, 1, "cancel").unwrap().status, DownloadStatus::Cancelled);
        assert_eq!(d.control(&a.id, 1, "pause").unwrap().status, DownloadStatus::Paused);
        assert!(d.begin_mutation(None).is_err());
        assert!(crate::model_storage::reserve(root.path()).is_err());
        assert_eq!(d.snapshot().unwrap().queue.items[2].position, Some(1));
        let retry = d.control(&a.id, 1, "resume").unwrap();
        assert_eq!((retry.attempt, retry.position), (2, Some(2)));
        assert_eq!(d.control(&a.id, 1, "cancel").unwrap_err().code, "busy");
        assert_eq!(d.active().unwrap().status, DownloadStatus::Paused);
        assert!(!models.join("qwen3-tts/qwen-tokenizer-12hz-Q8_0.gguf").exists());
        release.send(()).unwrap();
        worker.unwrap().join().unwrap();
        let snapshot = d.snapshot().unwrap();
        let items = &snapshot.queue.items;
        assert_eq!(items.len(), 4);
        assert_eq!(items[0].status, DownloadStatus::Paused);
        assert_eq!(items[1].status, DownloadStatus::Cancelled);
        assert_eq!(items[2].status, DownloadStatus::Completed, "{:?}", items[2].error);
        assert_eq!(items[3].status, DownloadStatus::Completed, "{:?}", items[3].error);
        assert_eq!(snapshot.active.as_ref(), Some(&items[3]));
        assert_eq!(fs::read(models.join("server.bin")).unwrap(), b"abc");
        assert_eq!(fs::read(models.join("qwen3-tts/qwen-tokenizer-12hz-Q8_0.gguf")).unwrap(), b"abc");
        assert!(d.begin_mutation(None).is_ok());
        assert_eq!(Downloads::open(root.path()).snapshot().unwrap().queue.items, *items);
    }

    #[test]
    fn failed_spawn_retries_at_tail_and_cancellation_is_attempt_specific() {
        let root = tempfile::tempdir().unwrap();
        let d = Downloads::open(root.path());
        let error = d.start_with(vec!["langid".into()], None, |_| Err(std::io::Error::other("no thread"))).unwrap_err();
        assert_eq!(error.code, "io");
        let failed = d.active().unwrap();
        assert_eq!(failed.status, DownloadStatus::Failed);
        assert_eq!(d.control(&failed.id, 1, "resume").unwrap_err().code, "busy");
        let mut held = None;
        let other = d.start_with(vec!["wespeaker".into()], None, |run| {
            held = Some(run);
            Ok(())
        }).unwrap();
        let retry = d.control(&failed.id, 1, "retry").unwrap();
        assert_eq!(retry.id, failed.id);
        assert_eq!((retry.attempt, retry.position), (2, Some(1)));
        assert_eq!(d.control(&failed.id, 1, "cancel").unwrap_err().code, "busy");
        let cancelled = d.control(&failed.id, 2, "cancel").unwrap();
        assert_eq!(cancelled.status, DownloadStatus::Cancelled);
        assert_eq!(d.active().unwrap(), other);
        assert!(d.pause());
        held.unwrap()();
        let snapshot = Downloads::open(root.path()).snapshot().unwrap();
        assert_eq!(snapshot.queue.items[0], failed);
        assert_eq!(snapshot.queue.items[2], cancelled);
    }

    #[test]
    fn mutation_and_persistence_failures_never_acknowledge_a_transition() {
        let root = tempfile::tempdir().unwrap();
        let d = Downloads::open(root.path());
        let scope = d.begin_mutation(Some(&["langid".into()])).unwrap();
        assert!(d.begin_mutation(None).is_err());
        assert_eq!(d.start(vec!["langid".into()]).unwrap_err().code, "busy");
        drop(scope);
        let mut held = None;
        let a = d.start_with(vec!["langid".into()], None, |run| {
            held = Some(run);
            Ok(())
        }).unwrap();
        let state = &d.inner.state_path;
        let backup = state.with_extension("backup");
        std::fs::rename(state, &backup).unwrap();
        std::fs::create_dir(state).unwrap();
        let revision = d.snapshot().unwrap().queue.revision;
        assert_eq!(d.control(&a.id, 1, "cancel").unwrap_err().code, "io");
        assert_eq!(d.start_with(vec!["wespeaker".into()], None, |_| panic!()).unwrap_err().code, "io");
        assert_eq!(d.snapshot().unwrap().queue.revision, revision);
        assert_eq!(d.active().unwrap(), a);
        std::fs::remove_dir(state).unwrap();
        std::fs::rename(backup, state).unwrap();
        assert_eq!(d.control(&a.id, 1, "cancel").unwrap().status, DownloadStatus::Cancelled);
        held.unwrap()();
        assert_eq!(d.control(&a.id, 1, "retry").unwrap_err().code, "busy");
        assert_eq!(d.control("unknown", 1, "cancel").unwrap_err().code, "invalid_request");
        assert_eq!(d.control(&a.id, 1, "remove").unwrap_err().code, "invalid_request");
    }

    #[test]
    fn fifo_deduplicates_and_recovers_waiters_without_starting_them() {
        let root = tempfile::tempdir().unwrap();
        let d = Downloads::open(root.path());
        let mut held = None;
        let first = d.start_with(vec!["langid".into()], None, |run| {
            held = Some(run);
            Ok(())
        }).unwrap();
        let enqueue = || d.start_with(vec!["wespeaker".into()], None, |_| panic!("second writer")).unwrap();
        let second = enqueue();
        assert_eq!(second.position, Some(1));
        let before = d.snapshot().unwrap();
        assert_eq!(enqueue().id, second.id);
        assert_eq!(d.snapshot().unwrap().queue.revision, before.queue.revision);
        assert_eq!(before.active.unwrap().id, first.id);
        drop(held);
        drop(d);
        let restored = Downloads::open(root.path()).snapshot().unwrap();
        assert_eq!(restored.queue.items.len(), 2);
        assert!(restored.queue.items.iter().all(|j| j.status == DownloadStatus::Interrupted && j.position.is_none()));
    }

    #[test]
    fn paused_writer() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let d = Downloads::open(root);
        let mut held = None;
        let ids = vec!["langid".to_owned()];
        let first = d.start_with(ids.clone(), None, |run| {
            held = Some(run);
            Ok(())
        }).unwrap();
        assert!(setup::try_claim_storage(root, &root.join("models")).is_err());
        assert!(d.pause());
        assert!(crate::model_storage::reserve(root).is_err());
        drop(setup::try_claim_storage(root, &root.join("models")).unwrap());
        let mut next = None;
        let current = d.start_with(ids.clone(), None, |run| {
            next = Some(run);
            Ok(())
        }).unwrap();
        d.apply_progress(&first.id, &serde_json::json!({"downloaded": 8}));
        held.unwrap()();
        assert_eq!(d.active().unwrap().id, current.id);
        assert_eq!(d.active().unwrap().downloaded, 0);
        assert!(d.pause());
        assert!(crate::model_storage::reserve(root).is_err());
        next.unwrap()();
        let permit = crate::model_storage::reserve(root).unwrap();
        assert_eq!(d.start(ids.clone()).unwrap_err().code, "busy");
        drop(permit);
        assert_eq!(d.start_with(ids, None, |_| Err(std::io::Error::other("no thread"))).unwrap_err().code, "io");
        assert_eq!(Downloads::open(root).active().unwrap().status, DownloadStatus::Failed);
        drop(crate::model_storage::reserve(root).unwrap());
    }

    #[test]
    fn paused_mode_restores_its_key_without_widening_the_request() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        std::fs::create_dir(root.join("models")).unwrap();
        let settings = r#"{"local_backend":"cpu","tts_backend":"cpu","qwen_tts_quant":"Q8_0"}"#;
        std::fs::write(root.join("models/active.json"), settings).unwrap();
        let d = Downloads::open(root);
        let key = "qwen-base:Q8_0";
        let mut held = None;
        let stale = d.start_checked(vec![], Some(key.into()), Some("obsolete".into()), |_| panic!("stale confirmation"));
        assert_eq!(stale.unwrap_err().code, "requirement_changed");
        let job = d.start_with(vec![], Some(key.into()), |run| { held = Some(run); Ok(()) }).unwrap();
        assert_eq!(job.requirement.as_deref(), Some(key));
        assert!(!job.ids.iter().any(|id| id == "qwen3-tts" || id == "qwen3-tts-ru-stress"));
        let revision = d.snapshot().unwrap().queue.revision;
        let duplicate = d.start_requirement(key.into(), None).unwrap();
        assert_eq!(duplicate, job);
        assert_eq!(d.snapshot().unwrap().queue.revision, revision);
        assert_eq!(d.begin_mutation(Some(&job.ids)).err().unwrap().code, "busy");
        assert!(d.pause());
        held.unwrap()();
        let reopened = Downloads::open(root).active().unwrap();
        assert_eq!(reopened.requirement.as_deref(), Some(key));
        assert_eq!(reopened.status, DownloadStatus::Paused);
        assert_eq!(std::fs::read_to_string(root.join("models/active.json")).unwrap(), settings);
        assert!(reopened.resume_target.is_some());
        let resumed = Downloads::open(root);
        #[cfg(not(target_os = "macos"))]
        {
            std::fs::write(root.join("models/active.json"), settings.replace("cpu", "vulkan")).unwrap();
            let retry = resumed.start_checked(vec![], Some(key.into()), None, |_| panic!("different backend"));
            assert!(matches!(retry.unwrap_err().code, "requirement_changed" | "requirement_blocked"));
            assert_eq!(resumed.active().unwrap().id, reopened.id);
        }
        std::fs::write(root.join("models/active.json"), settings.replace("Q8_0", "Q4_K_M")).unwrap();
        let retry = resumed.start_checked(vec![], Some(key.into()), None, |_| panic!("obsolete target"));
        assert_eq!(retry.unwrap_err().code, "requirement_changed");
        assert_eq!(resumed.active().unwrap().id, reopened.id);
        std::fs::write(root.join("models/active.json"), settings).unwrap();
        let mut work = None;
        let retry = resumed.start_checked(vec![], Some(key.into()), None, |run| { work = Some(run); Ok(()) }).unwrap();
        assert_eq!(retry.resume_target, reopened.resume_target);
        assert!(resumed.pause());
        work.unwrap()();
        let mut legacy = serde_json::to_value(reopened).unwrap();
        legacy.as_object_mut().unwrap().remove("requirement");
        assert!(serde_json::from_value::<DownloadJob>(legacy).unwrap().requirement.is_none());
    }

    #[test]
    fn shared_override() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("first");
        let other = tmp.path().join("second");
        let models = tmp.path().join("library");
        let d = Downloads::open_in(&root, &models);
        assert!(!models.exists());
        assert!(d.inner.state_path.starts_with(&models));
        persist(&d.inner.state_path, &PersistentState { active: Some(job(DownloadStatus::Downloading)), ..Default::default() }).unwrap();
        assert!(Downloads::open_in(&other, &models).active().is_none());
        let reopened = Downloads::open_in(&root, &models);
        assert_eq!(reopened.active().unwrap().status, DownloadStatus::Interrupted);
        assert_eq!(Downloads::open_in(&root, &models).active().unwrap().downloaded, 5);
        assert!(!root.exists());
        assert!(!models.join("models").exists());
    }

    #[test]
    fn unknown_ids_are_refused_before_anything_starts() {
        let root = std::env::temp_dir().join(format!("dub-dl-{}", uuid::Uuid::new_v4().simple()));
        let d = Downloads::open(&root);
        assert!(d.start(vec!["vcruntime".into(), "nope".into()]).is_err());
        assert_eq!(d.start(vec!["langid".into(), "nope".into()]).unwrap_err().code, "unknown_component");
        assert!(d.active().is_none());
        std::fs::remove_dir_all(&root).ok();
    }
}
