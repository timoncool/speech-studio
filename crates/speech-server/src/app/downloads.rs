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

mod queue;
pub use queue::{DownloadSnapshot, QueueSnapshot};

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

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PartProgress {
    pub id: String,
    pub done: u64,
    pub total: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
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
}

const RUNNING: u8 = 0;
const PAUSED: u8 = 1;
const COMMITTING: u8 = 2;

fn seal(pause: &AtomicU8) -> Result<(), DlError> {
    // The last verification checkpoint and pause must have a single winner.
    pause.compare_exchange(RUNNING, COMMITTING, Ordering::SeqCst, Ordering::SeqCst)
        .map(|_| ()).map_err(|_| DlError::new(setup::CANCELLED, t!("setup-paused")))
}

struct Inner {
    repo_root: PathBuf,
    models_root: PathBuf,
    state_path: PathBuf,
    load_error: Option<String>,
    starting: Mutex<()>,
    pending: Mutex<Option<Prepared>>,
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

fn transfer_target(data: &Path, models: &Path, prepared: &Prepared) -> String {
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
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, serde_json::to_vec_pretty(state).map_err(std::io::Error::other)?)?;
    std::fs::rename(&tmp, path)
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
        let loaded = match std::fs::read_to_string(&state_path) {
            Ok(text) => serde_json::from_str::<Value>(&text)
                .map_err(|e| e.to_string())
                .and_then(|value| {
                    let valid = value.as_object().is_some_and(|object| {
                        object.contains_key("active") && object.keys().all(|key| key == "active" || key == "queue")
                    });
                    if !valid {
                        return Err("unknown download state format".to_owned());
                    }
                    serde_json::from_value::<PersistentState>(value).map_err(|e| e.to_string())
                }),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(PersistentState::default()),
            Err(e) => Err(e.to_string()),
        };
        let (mut state, load_error) = match loaded {
            Ok(state) => (state, None),
            Err(error) => {
                tracing::error!("{}: {error}", state_path.display());
                (PersistentState::default(), Some(error))
            }
        };
        let interrupted = recover_interrupted(&mut state);
        let migrate = state.queue.items.is_empty() && state.active.is_some();
        if interrupted || migrate {
            state.queue.record(state.active.as_ref());
            let saved = crate::model_storage::writer(repo_root)
                .and_then(|_permit| persist(&state_path, &state).map_err(DlError::from));
            if let Err(e) = saved {
                tracing::warn!("{}: {e}", state_path.display());
            }
        }
        Downloads {
            catalog: setup::manifest,
            inner: Arc::new(Inner {
                repo_root: repo_root.to_path_buf(),
                models_root: library.to_owned(),
                state_path,
                load_error,
                state: Mutex::new(state),
                pause: Mutex::new(Arc::new(AtomicU8::new(RUNNING))),
                starting: Mutex::new(()),
                pending: Mutex::new(None),
                last_persist: Mutex::new(Instant::now()),
            }),
        }
    }

    pub fn active(&self) -> Option<DownloadJob> {
        lock(&self.inner.state).active.clone()
    }

    pub fn snapshot(&self) -> Result<DownloadSnapshot, DlError> {
        if let Some(error) = &self.inner.load_error {
            return Err(DlError::new("io", format!("Download state: {error}")));
        }
        let state = lock(&self.inner.state);
        Ok(DownloadSnapshot { active: state.active.clone(), queue: state.queue.clone() })
    }

    fn save(&self, state: &mut PersistentState) {
        state.queue.record(state.active.as_ref());
        if let Err(e) = persist(&self.inner.state_path, state) {
            tracing::warn!("{}: {e}", self.inner.state_path.display());
        }
        *lock(&self.inner.last_persist) = Instant::now();
    }

    /// Запустить закачку компонентов своим потоком. Вторая, пока идёт первая, — отказ «busy»; нехватка места
    /// на томе моделей — отказ «disk_space» до первого байта.
    pub fn start(&self, ids: Vec<String>) -> Result<DownloadJob, DlError> {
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
        if let Some(error) = &self.inner.load_error {
            return Err(DlError::new("io", format!("Download state: {error}")));
        }
        let permit = Arc::new(crate::model_storage::writer(&self.inner.repo_root)?);
        // Hashing installed pins can take seconds. Serialize admission without
        // blocking status reads or pause requests on the state mutex.
        let _starting = match self.inner.starting.try_lock() {
            Ok(guard) => guard,
            Err(std::sync::TryLockError::Poisoned(e)) => e.into_inner(),
            Err(std::sync::TryLockError::WouldBlock) => return Err(DlError::new("busy", t!("downloads-busy"))),
        };
        let active = self.active();
        if active.as_ref().is_some_and(|j| j.status == DownloadStatus::Downloading) {
            return Err(DlError::new("busy", t!("downloads-busy")));
        }
        let changed = || DlError::new("requirement_changed", "Repair target changed");
        let expected = match (confirmed, active.clone()) {
            (Some(target), _) => Some(target),
            (None, Some(job)) if requirement.is_some() && job.requirement == requirement && job.status != DownloadStatus::Completed =>
                Some(job.resume_target.ok_or_else(changed)?),
            _ => None,
        };
        let data = &self.inner.repo_root;
        let models = &self.inner.models_root;
        let prepared = match &requirement {
            Some(key) => Prepared::from_modes(data, models, (self.catalog)(), std::slice::from_ref(key))?,
            None => Prepared::full(data, models, &ids, true)?,
        };
        let resume_target = prepared.resume_target();
        if expected.is_some() && expected != resume_target {
            return Err(changed());
        }
        let transfer_target = transfer_target(data, models, &prepared);
        if let Some(previous) = active.as_ref().filter(|job| {
            matches!(job.status, DownloadStatus::Paused | DownloadStatus::Interrupted | DownloadStatus::Failed)
                && job.requirement == requirement && job.ids == prepared.transfer.ids()
        }) {
            if previous.transfer_target.as_ref().is_some_and(|target| target != &transfer_target) {
                return Err(DlError::new("requirement_changed", "Download target changed"));
            }
        }
        prepared.transfer.reserve()?;
        prepared.transfer.check_space()?;
        prepared.check_admission()?;
        let mut state = lock(&self.inner.state);
        let pause = Arc::new(AtomicU8::new(RUNNING));
        *lock(&self.inner.pause) = pause.clone();
        let now = now_s();
        let job = DownloadJob {
            id: uuid::Uuid::new_v4().simple().to_string(),
            attempt: 1,
            position: None,
            ids: prepared.transfer.ids().to_vec(),
            requirement,
            resume_target,
            transfer_target: Some(transfer_target),
            status: DownloadStatus::Downloading,
            phase: String::new(),
            downloaded: 0,
            total: 0,
            speed_bps: 0,
            waiting_s: 0,
            parts: Vec::new(),
            error_code: None,
            error: None,
            started_at: now,
            updated_at: now,
        };
        let mut next = state.clone();
        next.active = Some(job.clone());
        next.queue.record(next.active.as_ref());
        persist(&self.inner.state_path, &next)?;
        *lock(&self.inner.pending) = Some(prepared);
        *state = next;
        drop(state);
        let me = self.clone();
        let id = job.id.clone();
        let running = Arc::clone(&permit);
        spawn(Box::new(move || {
            let _permit = running;
            let prepared = {
                let state = lock(&me.inner.state);
                if !state.active.as_ref().is_some_and(|j| j.id == id && j.status == DownloadStatus::Downloading) {
                    return;
                }
                lock(&me.inner.pending).take()
            };
            if let Some(prepared) = prepared {
                me.run(&id, prepared, pause);
            }
        }))
            .map_err(|e| {
                let mut state = lock(&self.inner.state);
                if let Some(j) = state.active.as_mut().filter(|j| j.id == job.id) {
                    lock(&self.inner.pending).take();
                    j.status = DownloadStatus::Failed;
                    j.error_code = Some("io".into());
                    j.error = Some(t!("downloads-thread-failed", error = e.to_string()));
                    self.save(&mut state);
                }
                DlError::new("io", t!("downloads-thread-failed", error = e.to_string()))
            })?;
        Ok(job)
    }

    fn run(&self, id: &str, prepared: Prepared, pause: Arc<AtomicU8>) {
        let stop = || pause.load(Ordering::SeqCst) == PAUSED;
        let on_progress = |ev: Value| self.apply_progress(id, &ev);
        // a panic in the download must end the job as failed: a thread gone silently leaves it «downloading» for good
        let res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let job = self.active().filter(|job| job.id == id)
                .ok_or_else(|| DlError::new("requirement_changed", "Download is no longer active"))?;
            let current = match &job.requirement {
                Some(key) => Prepared::from_modes(
                    &self.inner.repo_root, &self.inner.models_root, (self.catalog)(), std::slice::from_ref(key),
                )?,
                None => Prepared::full(&self.inner.repo_root, &self.inner.models_root, &job.ids, true)?,
            };
            let target = transfer_target(&self.inner.repo_root, &self.inner.models_root, &current);
            if job.transfer_target.as_deref() != Some(target.as_str()) {
                return Err(DlError::new("requirement_changed", "Download target changed"));
            }
            prepared.run_with(&stop, &on_progress, || seal(&pause))
        }))
        .unwrap_or_else(|_| {
            Err(setup::DlError::new("panic", t!("downloads-panicked", error = "setup".to_string())))
        });
        let mut state = lock(&self.inner.state);
        // Закачку уже сменила следующая — итог этой никому не нужен.
        if let Some(job) = state.active.as_mut().filter(|j| j.id == id) {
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
                Err(e) if e.code == setup::CANCELLED || job.status == DownloadStatus::Paused => {
                    job.status = DownloadStatus::Paused;
                }
                Err(e) => {
                    tracing::warn!("download {:?}: {} ({})", job.ids, e.detail, e.code);
                    crate::app::hub::setup_failed(e.code, &job.ids, &e.detail);
                    job.status = DownloadStatus::Failed;
                    job.error_code = Some(e.code.to_string());
                    job.error = Some(e.detail);
                }
            }
            if job.status == DownloadStatus::Completed {
                crate::app::hub::setup_ready();
            }
            self.save(&mut state);
        }
    }

    fn apply_progress(&self, id: &str, ev: &Value) {
        let mut state = lock(&self.inner.state);
        let Some(job) = state.active.as_mut().filter(|j| j.id == id && j.status == DownloadStatus::Downloading) else { return };
        let num = |k: &str| ev.get(k).and_then(Value::as_u64);
        if let Some(phase) = ev.get("phase").and_then(Value::as_str) {
            job.phase = phase.to_string();
        }
        // Verification emits counters local to each pin, including healthy files.
        if job.requirement.is_none() || job.phase == "download" {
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
        if lock(&self.inner.last_persist).elapsed() > Duration::from_secs(2) {
            self.save(&mut state);
        } else {
            let active = state.active.clone();
            state.queue.record(active.as_ref());
        }
    }

    /// Поставить закачку на паузу: статус «пауза» сразу, воркеры останавливаются на ближайшем чтении, скачанное
    /// остаётся. Поток, дочитывающий кусок, держит компоненты занятыми — следующий старт их подождёт.
    pub fn pause(&self) -> bool {
        let mut state = lock(&self.inner.state);
        let Some(job) = state.active.as_mut().filter(|j| j.status == DownloadStatus::Downloading) else { return false };
        if lock(&self.inner.pause).compare_exchange(RUNNING, PAUSED, Ordering::SeqCst, Ordering::SeqCst).is_err() {
            return false;
        }
        lock(&self.inner.pending).take();
        job.status = DownloadStatus::Paused;
        job.speed_bps = 0;
        job.waiting_s = 0;
        job.updated_at = now_s();
        self.save(&mut state);
        true
    }

    /// Забыть остановленную закачку удалённых компонентов, чтобы «Продолжить» не вернуло удалённые гигабайты.
    pub fn forget_covering(&self, removed: &[String]) {
        let mut state = lock(&self.inner.state);
        let stale = state.active.as_ref().is_some_and(|j| {
            j.status != DownloadStatus::Downloading && j.ids.iter().any(|id| removed.contains(id))
        });
        if stale {
            state.active = None;
            state.queue.items.retain(|job| !job.ids.iter().any(|id| removed.contains(id)));
            self.save(&mut state);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn job(status: DownloadStatus) -> DownloadJob {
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
        assert_eq!(d.start_requirement(key.into(), None).unwrap_err().code, "busy");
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
