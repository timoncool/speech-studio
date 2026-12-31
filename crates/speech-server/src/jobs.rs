//! Очередь джоб: ОДИН воркер обрабатывает GPU-задачи строго последовательно (GPU не трогается
//! конкурентно — как в backend/app.py). Прогресс стримится по SSE; последнее общее событие хранится на джобе
//! и отдаётся первым позднему подписчику. Завершённые джобы остаются в истории (TTL + ограниченный
//! хвост), поэтому результат не теряется, если его первым прочитал кто-то другой.
//!
//! События: {"type":"queued","position":n}, {"type":"running"}, {"type":"progress",...},
//! {"type":"done","result":...}, {"type":"error","error":"..."}, {"type":"cancelled"}.
//!
//! Отмена выполняемой джобы кооперативная: тело проверяет флаг (`check_cancelled`) между стадиями и
//! сегментами, а дочерние процессы джобы (учтённые через `dub_core::proc`) убиваются сразу.

pub(crate) mod store;
pub(crate) mod limiter;

use serde_json::{json, Value};
use std::cell::RefCell;
use std::collections::{HashMap, HashSet, VecDeque};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};
use tokio::sync::{broadcast, oneshot, Mutex};

use crate::jobs::store as job_store;
use crate::app::component_sessions::{Sessions, JobSnapshot};

/// Функция джобы: получает колбэк прогресса (msg + произвольные поля), возвращает JSON-результат.
pub type JobFn = Box<dyn FnOnce(ProgressFn) -> Result<Value, String> + Send + 'static>;

/// Колбэк прогресса, передаваемый в тело джобы. Кладёт {"type":"progress", ...} в SSE-канал.
pub type ProgressFn = Arc<dyn Fn(Value) + Send + Sync + 'static>;

/// Сколько завершённая джоба живёт в истории.
const HISTORY_TTL: Duration = Duration::from_secs(600);
/// Сколько завершённых джоб держим максимум (старшие вытесняются раньше TTL).
const HISTORY_TAIL: usize = 50;
/// Не чаще раза в интервал переписывать стадию в job.json.
const STAGE_WRITE_EVERY: Duration = Duration::from_secs(1);
/// Верхняя граница ожидания `wait` одним запросом: HTTP-клиенты агентов сдаются около минуты.
pub const WAIT_LONGEST_SECS: u64 = 55;

/// Текст ошибки, которым тело джобы выходит по отмене.
pub const CANCELLED: &str = "job cancelled";
pub const ENGINE_STUCK: &str = "ENGINE_STUCK";

/// Короткий (12 симв.) идентификатор джобы из UUIDv4.
pub(crate) fn new_job_id() -> String {
    let mut id = uuid::Uuid::new_v4().simple().to_string();
    id.truncate(12);
    id
}

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum JobKind {
    Analyze,
    Retranslate,
    Remix,
    DubAudio,
    Render,
    ExportLang,
    Download,
    VoicesPack,
    Frame,
    Align,
    Separate,
    DetectText,
    Shorten,
    /// «Собрать глоссарий из текста» (кандидаты в итоге джобы).
    Glossary,
    VoiceTranscript,
    VoiceClean,
    /// Голос по описанию: кандидаты VoiceDesign.
    VoiceDesign,
    VoiceTransfer,
    VoxcpmTrain,
    VoxcpmCompare,
    Synth,
    Export,
    /// Сценарий подкаста режиссёром-LLM.
    Write,
    /// Разметка главы по персонажам режиссёром-LLM.
    Cast,
    Enrich,
    /// Music of a book or play made in a music studio of this computer.
    Music,
}

impl JobKind {
    const ALL: [JobKind; 26] = [
        JobKind::VoxcpmCompare,
        JobKind::VoxcpmTrain,
        JobKind::Analyze,
        JobKind::Retranslate,
        JobKind::Remix,
        JobKind::DubAudio,
        JobKind::Render,
        JobKind::ExportLang,
        JobKind::Download,
        JobKind::VoicesPack,
        JobKind::Frame,
        JobKind::Align,
        JobKind::Separate,
        JobKind::DetectText,
        JobKind::Shorten,
        JobKind::Glossary,
        JobKind::VoiceTranscript,
        JobKind::VoiceClean,
        JobKind::VoiceDesign,
        JobKind::VoiceTransfer,
        JobKind::Synth,
        JobKind::Export,
        JobKind::Write,
        JobKind::Cast,
        JobKind::Enrich,
        JobKind::Music,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            JobKind::Analyze => "analyze",
            JobKind::Retranslate => "retranslate",
            JobKind::Remix => "remix",
            JobKind::DubAudio => "dub_audio",
            JobKind::Render => "render",
            JobKind::ExportLang => "export_lang",
            JobKind::Download => "download",
            JobKind::VoicesPack => "voices_pack",
            JobKind::Frame => "frame",
            JobKind::Align => "align",
            JobKind::Separate => "separate",
            JobKind::DetectText => "detect_text",
            JobKind::Shorten => "shorten",
            JobKind::Glossary => "glossary",
            JobKind::VoiceTranscript => "voice_transcript",
            JobKind::VoiceClean => "voice_clean",
            JobKind::VoiceDesign => "voice_design",
            JobKind::VoiceTransfer => "voice_transfer",
            JobKind::VoxcpmTrain => "voxcpm_train",
            JobKind::VoxcpmCompare => "voxcpm_compare",
            JobKind::Synth => "synth",
            JobKind::Export => "export",
            JobKind::Write => "write",
            JobKind::Cast => "cast",
            JobKind::Music => "music",
            JobKind::Enrich => "enrich",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|k| k.as_str() == s)
    }

    /// Класс защиты от дублей: две незавершённые джобы одного класса над одним проектом не ставятся.
    /// text — переписывают проект (перевод/ремикс/анализ), audio — пишут озвучку и выход; сепарация и
    /// чтение вшитого текста проект не меняют и дублируют только сами себя.
    fn class(self) -> Option<&'static str> {
        match self {
            JobKind::VoxcpmTrain | JobKind::VoxcpmCompare => None,
            JobKind::Analyze | JobKind::Retranslate | JobKind::Remix | JobKind::Align | JobKind::Shorten | JobKind::Glossary | JobKind::Cast | JobKind::Enrich => Some("text"),
            JobKind::DubAudio | JobKind::Render | JobKind::ExportLang => Some("audio"),
            JobKind::Separate => Some("separate"),
            JobKind::DetectText => Some("detect_text"),
            JobKind::VoiceTranscript | JobKind::VoiceClean | JobKind::VoiceDesign | JobKind::VoiceTransfer => Some("voice"),
            JobKind::Synth | JobKind::Export => Some("speech"),
            JobKind::Download | JobKind::VoicesPack | JobKind::Frame | JobKind::Write | JobKind::Music => None,
        }
    }
}

/// Что ставим: вид, проект и (для персистентных) каталог проекта + аргументы для повтора.
pub struct JobMeta {
    training: Option<(String, String, TrainingObserver)>,
    audition: Option<uuid::Uuid>,
    probe: bool,
    pub kind: JobKind,
    pub pid: Option<String>,
    pub store: Option<(PathBuf, Value)>,
}

impl JobMeta {
    pub fn new(kind: JobKind, pid: Option<&str>) -> Self {
        JobMeta { training: None, audition: None, probe: false, kind, pid: pid.map(str::to_string), store: None }
    }

    pub(crate) fn training(id: String, run: String, observer: TrainingObserver) -> Self {
        Self { training: Some((id, run, observer)), ..Self::new(JobKind::VoxcpmTrain, None) }
    }

    pub fn probe(pid: Option<&str>) -> Self {
        Self { probe: true, ..Self::new(JobKind::Synth, pid) }
    }

    pub(crate) fn audition(pid: &str, token: uuid::Uuid) -> Self {
        Self { audition: Some(token), ..Self::probe(Some(pid)) }
    }

    /// Джоба проекта с записью workspace/<pid>/job.json (переживает рестарт, её можно продолжить).
    pub fn persistent(kind: JobKind, pid: &str, dir: PathBuf, args: Value) -> Self {
        JobMeta { store: Some((dir, args)), ..Self::new(kind, Some(pid)) }
    }
}

#[derive(Debug)]
pub enum EnqueueError {
    /// Такая же джоба по этому проекту уже стоит или идёт.
    Conflict { job_id: String, kind: JobKind },
    /// job.json не записался — джобу, которую нельзя сохранить, не запускаем.
    Store(String),
}

#[derive(Debug, PartialEq, Eq)]
pub enum CancelError {
    NotFound,
    Finished,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum JobStatus {
    Queued,
    Running,
    Done,
    Error,
    Cancelled,
}

impl JobStatus {
    fn as_str(self) -> &'static str {
        match self {
            JobStatus::Queued => "queued",
            JobStatus::Running => "running",
            JobStatus::Done => "done",
            JobStatus::Error => "error",
            JobStatus::Cancelled => "cancelled",
        }
    }

    fn terminal(self) -> bool {
        matches!(self, JobStatus::Done | JobStatus::Error | JobStatus::Cancelled)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct JobCompletion {
    pub job_id: String,
    pub kind: JobKind,
    pub status: JobStatus,
    pub error: Option<String>,
    pub pid: Option<String>,
}

thread_local! {
    static COMPLETION_MODELS: RefCell<Option<(String, Vec<String>)>> = const { RefCell::new(None) };
}

impl JobCompletion {
    pub(crate) fn actual_models(&self) -> Option<Vec<String>> {
        if !matches!(self.kind, JobKind::VoiceTranscript | JobKind::Analyze) || self.status != JobStatus::Done {
            return None;
        }
        COMPLETION_MODELS.with(|slot| {
            let binding = slot.borrow();
            let (id, models) = binding.as_ref()?;
            (id == &self.job_id).then(|| models.clone())
        })
    }
}

fn voice_models(result: &Value) -> Option<Vec<String>> {
    // Only absence of the ASR field denotes an older result. Never report an arbitrary result string.
    let id = result.get("asr")?.get("id").and_then(Value::as_str);
    let key = match id {
        Some("parakeet-v3") => "asr:parakeet-int8",
        Some("parakeet-ultra") => "asr:parakeet-ultra-int8",
        Some("nemotron") => "asr:nemotron-3.5-int8",
        Some("gigaam-v4") => "asr:gigaam-v4",
        Some("gigaam-multilingual") => "asr:gigaam-multilingual-v2",
        Some("whisper" | "crisperwhisper" | "crisperwhisper-turbo") => "asr:crisperwhisper-turbo",
        _ => return Some(Vec::new()),
    };
    Some(vec![key.to_owned()])
}

type CompletionObserver = Arc<dyn Fn(&JobCompletion) + Send + Sync>;
type TrainingObserver = Box<dyn Fn(Option<JobStatus>) + Send + Sync>;
type ActivityObserver = Arc<dyn Fn(bool) + Send + Sync>;
static ACTIVITY: OnceLock<ActivityObserver> = OnceLock::new();

pub(crate) fn observe_activity(observer: impl Fn(bool) + Send + Sync + 'static) {
    assert!(ACTIVITY.set(Arc::new(observer)).is_ok());
}

// One matched pair for a whole FIFO run, even if the worker exits or the running job is removed.
struct Busy(ActivityObserver);

impl Busy {
    fn begin(observer: ActivityObserver) -> Self {
        let busy = Self(observer);
        busy.notify(true);
        busy
    }

    fn notify(&self, running: bool) {
        if std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| (self.0)(running))).is_err() {
            tracing::error!(running, "job activity observer panicked");
        }
    }
}

impl Drop for Busy {
    fn drop(&mut self) {
        self.notify(false);
    }
}

fn notify_completion(observer: Option<&CompletionObserver>, completion: &JobCompletion, models: Option<Vec<String>>) {
    let Some(observer) = observer else { return };
    let previous = COMPLETION_MODELS.replace(models.map(|keys| (completion.job_id.clone(), keys)));
    // The job is already committed; an observer must not abort result delivery.
    let observed = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| observer(completion)));
    COMPLETION_MODELS.replace(previous);
    if let Err(panic) = observed {
        let cause = panic.downcast_ref::<String>().map(String::as_str)
            .or_else(|| panic.downcast_ref::<&str>().copied())
            .unwrap_or("non-string panic");
        tracing::error!(job_id = %completion.job_id, "job completion observer panicked: {cause}");
    }
}

/// Управление джобой, общее для воркера, HTTP-ручек и тела джобы: флаг отмены, дочерние процессы,
/// последнее событие, SSE-канал и запись стадии в job.json.
pub struct JobCtl {
    pub(crate) analysis_id: Option<String>,
    run_id: Option<String>,
    training: std::sync::Mutex<Option<TrainingObserver>>,
    pub(crate) accounting: crate::app::hub::device::Accounting,
    pub(crate) components: std::sync::Mutex<Option<JobSnapshot>>,
    sessions: Option<Arc<Sessions>>,
    pub(crate) probe: bool,
    cancel: AtomicBool,
    children: std::sync::Mutex<HashSet<u32>>,
    publication: std::sync::Mutex<Publication>,
    tx: broadcast::Sender<Value>,
    /// Каталог проекта и id джобы для job.json (обновляется, только пока запись принадлежит этой джобе).
    store: Option<(PathBuf, String)>,
    stage_write: std::sync::Mutex<StageWrite>,
}

#[derive(Default)]
struct Publication {
    preview_committed: bool,
    last: Option<Value>,
    stage: String,
    finished: bool,
}

#[derive(Default)]
struct StageWrite {
    written: String,
    at: Option<Instant>,
}

impl JobCtl {
    fn new(store: Option<(PathBuf, String)>, probe: bool) -> Self {
        let (tx, _rx) = broadcast::channel(256);
        JobCtl {
            analysis_id: None,
            run_id: None,
            training: Default::default(),
            accounting: Default::default(),
            components: Default::default(),
            sessions: None,
            probe,
            cancel: AtomicBool::new(false),
            children: std::sync::Mutex::new(HashSet::new()),
            publication: std::sync::Mutex::new(Publication::default()),
            tx,
            store,
            stage_write: std::sync::Mutex::new(StageWrite::default()),
        }
    }

    pub fn is_cancelled(&self) -> bool {
        self.cancel.load(Ordering::SeqCst)
    }

    pub(crate) fn cancellation(&self) -> &AtomicBool { &self.cancel }

    pub(crate) fn probe_stop(&self) -> Option<&AtomicBool> {
        self.probe.then_some(&self.cancel)
    }

    /// Взвести отмену и убить дочерние процессы джобы.
    fn request_cancel(&self) -> Result<(), CancelError> {
        let publication = self.publication.lock().unwrap_or_else(|p| p.into_inner());
        if publication.preview_committed {
            return Err(CancelError::Finished);
        }
        self.cancel.store(true, Ordering::SeqCst);
        drop(publication);
        if let Some(observer) = self.training.lock().unwrap().as_ref() {
            observer(None);
        }
        let pids: Vec<u32> = self.children.lock().unwrap_or_else(|p| p.into_inner()).iter().copied().collect();
        for pid in pids {
            kill_pid(pid);
        }
        Ok(())
    }

    // The queue normally honours a successful return even after cancellation.
    // Linearize the preview's visibility with the last cancellable instant.
    pub(crate) fn commit_preview(&self, publish: impl FnOnce()) -> Result<(), String> {
        let mut publication = self.publication.lock().unwrap_or_else(|p| p.into_inner());
        if self.is_cancelled() {
            return Err(CANCELLED.into());
        }
        publish();
        publication.preview_committed = true;
        Ok(())
    }

    /// Событие, которое становится «последним» (его первым получит поздний подписчик).
    fn publish_last(&self, ev: Value) {
        let mut publication = self.publication.lock().unwrap_or_else(|p| p.into_inner());
        publication.last = Some(ev.clone());
        let _ = self.tx.send(ev);
    }

    fn progress(&self, ev: Value) {
        let mut obj = match ev {
            Value::Object(m) => m,
            other => {
                let mut m = serde_json::Map::new();
                m.insert("msg".into(), other);
                m
            }
        };
        obj.insert("type".into(), json!("progress"));
        let stage = obj.get("stage").and_then(Value::as_str).map(str::to_owned);
        let message = {
            let mut publication = self.publication.lock().unwrap_or_else(|p| p.into_inner());
            if publication.finished || (self.probe && self.is_cancelled()) {
                return;
            }
            // Завершение дубля нужно только живым подписчикам, это не стадия задания.
            if stage.as_deref() == Some("speech_block_done") {
                let _ = self.tx.send(Value::Object(obj));
                return;
            }
            if let Some(stage) = &stage {
                publication.stage.clone_from(stage);
            }
            let before = publication.last.as_ref().and_then(|v| v.get("msg")).and_then(Value::as_str);
            let message = obj.get("msg").and_then(Value::as_str)
                .filter(|&msg| !msg.is_empty() && Some(msg) != before)
                .map(str::to_owned);
            let ev = Value::Object(obj);
            publication.last = Some(ev.clone());
            let _ = self.tx.send(ev);
            message
        };
        if let Some(msg) = message {
            tracing::info!("[{}] {msg}", stage.as_deref().unwrap_or("job"));
        }
        if stage.is_some() {
            self.note_stage();
        }
    }

    fn note_stage(&self) {
        let Some((dir, id)) = &self.store else { return };
        let mut sw = self.stage_write.lock().unwrap_or_else(|p| p.into_inner());
        if sw.at.is_some_and(|t| t.elapsed() < STAGE_WRITE_EVERY) {
            return;
        }
        // Читаем актуальную стадию после захвата права записи: колбэки могут прийти из разных потоков.
        let stage = {
            let publication = self.publication.lock().unwrap_or_else(|p| p.into_inner());
            if publication.finished || publication.stage == sw.written {
                return;
            }
            publication.stage.clone()
        };
        match job_store::update_owned(dir, id, |r| r.stage = stage.clone()) {
            Ok(()) => {
                sw.written = stage;
                sw.at = Some(Instant::now());
            }
            Err(e) => eprintln!("[jobs] job.json stage: {e}"),
        }
    }

    fn store_running(&self) {
        if let Some((dir, id)) = &self.store {
            if let Err(e) = job_store::update_owned(dir, id, |r| r.state = job_store::STATE_RUNNING.into()) {
                eprintln!("[jobs] job.json running: {e}");
            }
        }
    }

    /// Терминал: job.json (состояние + последняя стадия + ошибка) и событие подписчикам.
    fn finish(&self, status: JobStatus, error: Option<&str>, ev: Value) {
        if let Some(observer) = self.training.lock().unwrap().take() {
            observer(Some(status));
        }
        let stage = {
            let mut publication = self.publication.lock().unwrap_or_else(|p| p.into_inner());
            publication.finished = true;
            std::mem::take(&mut publication.stage)
        };
        if let Some((dir, id)) = &self.store {
            // Дождаться уже начатой записи, не удерживая замок публикации.
            drop(self.stage_write.lock().unwrap_or_else(|p| p.into_inner()));
            let state = match status {
                JobStatus::Done => job_store::STATE_DONE,
                JobStatus::Cancelled => job_store::STATE_CANCELLED,
                _ => job_store::STATE_FAILED,
            };
            let err = error.map(job_store::JobError::from_message);
            if let Err(e) = job_store::update_owned(dir, id, |r| {
                r.state = state.into();
                if !stage.is_empty() {
                    r.stage = stage.clone();
                }
                r.error = err.clone();
            }) {
                eprintln!("[jobs] job.json terminal: {e}");
            }
        }
        let _ = self.tx.send(ev);
    }
}

/// Убить процесс по pid (TerminateProcess на Windows). Pid берётся из учёта, пока хэндл процесса у
/// владельца открыт, поэтому переиспользован другим процессом быть не может. Не через sysinfo: на Windows он
/// зовёт taskkill.exe, а тот висит там, где завис WMI, и отмена ждёт конца процесса.
#[cfg(windows)]
pub(crate) fn kill_pid(pid: u32) -> bool {
    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::System::Threading::{OpenProcess, TerminateProcess, PROCESS_TERMINATE};
    // SAFETY: the handle is checked before use and closed after it.
    unsafe {
        let handle = OpenProcess(PROCESS_TERMINATE, 0, pid);
        if handle.is_null() {
            return false;
        }
        let killed = TerminateProcess(handle, 1) != 0;
        CloseHandle(handle);
        killed
    }
}

#[cfg(not(windows))]
pub(crate) fn kill_pid(pid: u32) -> bool {
    let p = sysinfo::Pid::from_u32(pid);
    let mut sys = sysinfo::System::new().expect("sysinfo has Linux and macOS");
    sys.refresh_processes(sysinfo::ProcessesToUpdate::Some(&[p]), true);
    sys.process(p).map(|pr| pr.kill()).unwrap_or(false)
}

thread_local! {
    static CURRENT: RefCell<Option<Arc<JobCtl>>> = const { RefCell::new(None) };
}

/// Привязка потока к джобе; при drop восстанавливает прежнюю.
pub struct Entered(Option<Arc<JobCtl>>);

impl Drop for Entered {
    fn drop(&mut self) {
        let prev = self.0.take();
        CURRENT.with(|c| *c.borrow_mut() = prev);
    }
}

/// Привязать текущий поток к джобе: её отмену видит `check_cancelled`, а запущенные из потока
/// процессы попадают в учёт джобы. Для потоков, порождённых телом джобы, звать явно.
pub fn enter(ctl: Arc<JobCtl>) -> Entered {
    let prev = CURRENT.with(|c| c.borrow_mut().replace(ctl));
    Entered(prev)
}

/// Джоба, к которой привязан текущий поток.
pub fn current() -> Option<Arc<JobCtl>> {
    CURRENT.with(|c| c.borrow().clone())
}

pub fn cancelled() -> bool {
    current().is_some_and(|c| c.is_cancelled())
}

/// Точка кооперативной отмены: Err(CANCELLED), если джобу этого потока отменили.
pub fn check_cancelled() -> Result<(), String> {
    if cancelled() {
        Err(CANCELLED.to_string())
    } else {
        Ok(())
    }
}

fn child_hook(pid: u32, alive: bool) {
    let Some(ctl) = current() else { return };
    let mut set = ctl.children.lock().unwrap_or_else(|p| p.into_inner());
    if alive {
        set.insert(pid);
        if ctl.is_cancelled() {
            kill_pid(pid);
        }
    } else {
        set.remove(&pid);
    }
}

pub(crate) fn carry_current() -> Box<dyn FnOnce() -> Box<dyn std::any::Any> + Send> {
    let ctl = current();
    let components = current_components();
    Box::new(move || {
        let previous = CARRIED.replace(components);
        Box::new((Entered(CURRENT.replace(ctl)), Carried(previous)))
    })
}

thread_local! {
    static CARRIED: RefCell<Option<JobSnapshot>> = const { RefCell::new(None) };
}

struct Carried(Option<JobSnapshot>);

impl Drop for Carried {
    fn drop(&mut self) {
        CARRIED.replace(self.0.take());
    }
}

pub(crate) fn current_components() -> Option<JobSnapshot> {
    let ctl = current()?;
    let snapshot = ctl.components.lock().unwrap().clone();
    snapshot.or_else(|| CARRIED.with(|slot| slot.borrow().clone()))
}

struct VoiceSelection {
    actor: String,
    name: String,
    plan: Arc<std::sync::OnceLock<Arc<crate::voices::SelectionPlan>>>,
}

struct Job {
    audition: Option<uuid::Uuid>,
    voice_selection: Option<VoiceSelection>,
    kind: JobKind,
    pid: Option<String>,
    created_at: u64,
    started_at: Option<u64>,
    finished_at: Option<u64>,
    finished: Option<Instant>,
    status: JobStatus,
    result: Option<Value>,
    error: Option<String>,
    ctl: Arc<JobCtl>,
    result_sender: Option<oneshot::Sender<Result<Value, String>>>, // разбудить ожидающего preview/original
}

#[derive(Default)]
struct Inner {
    retiring: Arc<std::sync::Mutex<HashSet<String>>>,
    jobs: HashMap<String, Job>,
    queue: VecDeque<String>,
    running: Option<String>,
}

pub(crate) struct Retirement {
    ids: Arc<std::sync::Mutex<HashSet<String>>>,
    pid: String,
    pub(crate) committed: bool,
}

impl Drop for Retirement {
    fn drop(&mut self) {
        if !self.committed {
            self.ids.lock().unwrap().remove(&self.pid);
        }
    }
}

impl Inner {
    /// Позиция в очереди = сколько джоб впереди (включая выполняемую).
    fn position(&self, id: &str) -> Option<usize> {
        let ahead = self.queue.iter().position(|x| x == id)?;
        Some(ahead + usize::from(self.running.is_some()))
    }

    fn announce_positions(&self) {
        for id in &self.queue {
            if let (Some(j), Some(pos)) = (self.jobs.get(id), self.position(id)) {
                if j.kind != JobKind::Frame {
                    j.ctl.publish_last(json!({ "type": "queued", "position": pos }));
                }
            }
        }
    }

    fn conflict(&self, pid: &str, class: &str) -> Option<(String, JobKind)> {
        self.jobs
            .iter()
            .find(|(_, j)| {
                !j.status.terminal() && j.pid.as_deref() == Some(pid) && j.kind.class() == Some(class)
            })
            .map(|(id, j)| (id.clone(), j.kind))
    }

    fn prune(&mut self) {
        self.jobs
            .retain(|_, j| !j.status.terminal() || j.finished.is_none_or(|t| t.elapsed() < HISTORY_TTL));
        let mut done: Vec<(u64, String)> = self
            .jobs
            .iter()
            .filter(|(_, j)| j.status.terminal())
            .map(|(id, j)| (j.finished_at.unwrap_or(0), id.clone()))
            .collect();
        if done.len() > HISTORY_TAIL {
            done.sort();
            for (_, id) in done.iter().take(done.len() - HISTORY_TAIL) {
                self.jobs.remove(id);
            }
        }
    }

    fn snapshot(&self, id: &str) -> Option<Value> {
        let j = self.jobs.get(id)?;
        let last = j.ctl.publication.lock().unwrap_or_else(|p| p.into_inner()).last.clone();
        let field = |k: &str| {
            last.as_ref()
                .filter(|v| v.get("type").and_then(Value::as_str) == Some("progress"))
                .and_then(|v| v.get(k).cloned())
                .unwrap_or(Value::Null)
        };
        let mut v = json!({
            "id": id,
            "kind": j.kind.as_str(),
            "pid": j.pid,
            "status": j.status.as_str(),
            "stage": field("stage"),
            "msg": field("msg"),
            "pct": field("pct"),
            "created_at": j.created_at,
            "started_at": j.started_at,
            "finished_at": j.finished_at,
        });
        if j.status == JobStatus::Queued {
            v["position"] = json!(self.position(id));
        }
        if let Some(r) = &j.result {
            v["result"] = r.clone();
        }
        if let Some(e) = &j.error {
            v["error"] = json!(e);
        }
        Some(v)
    }

    fn terminal_event(&self, id: &str) -> Option<Value> {
        let j = self.jobs.get(id)?;
        match j.status {
            JobStatus::Done => Some(json!({ "type": "done", "result": j.result })),
            JobStatus::Error => Some(error_event(j.kind, j.error.as_deref().unwrap_or_default())),
            JobStatus::Cancelled => Some(json!({ "type": "cancelled" })),
            _ => None,
        }
    }
}

fn error_event(kind: JobKind, error: &str) -> Value {
    let mut event = json!({ "type": "error", "error": error });
    if error == "voice_source_changed" {
        event["kind"] = json!(kind.as_str());
    }
    event
}

/// Подписка на события джобы: первое событие (терминал, если уже завершена, иначе последнее
/// известное) + канал дальнейших событий.
pub struct Subscription {
    pub first: Option<Value>,
    pub terminal: bool,
    pub rx: broadcast::Receiver<Value>,
}

#[derive(Clone)]
pub struct JobQueue {
    sessions: Option<Arc<Sessions>>,
    inner: Arc<Mutex<Inner>>,
    submit_tx: tokio::sync::mpsc::UnboundedSender<(String, JobFn)>,
}

impl JobQueue {
    pub(crate) async fn reserve_retirement(&self, pid: &str) -> Option<Retirement> {
        let inner = self.inner.lock().await;
        let matches = |id: &str| id.eq_ignore_ascii_case(pid);
        if inner.jobs.values().any(|job| !job.status.terminal() && job.pid.as_deref().is_some_and(matches))
            || inner.running.as_ref().is_some_and(|id| !inner.jobs.contains_key(id))
        {
            return None;
        }
        let pid = pid.to_ascii_lowercase();
        let ids = inner.retiring.clone();
        if !ids.lock().unwrap().insert(pid.clone()) {
            return None;
        }
        Some(Retirement { ids, pid, committed: false })
    }

    /// Создать очередь и запустить единственный воркер.
    pub fn new() -> Self {
        Self::start(None, || None)
    }

    /// Observes work that ran, after its terminal event and before result delivery.
    /// Queued cancellations do not run and do not notify this observer.
    /// Runs synchronously outside the queue lock; the worker continues when it returns.
    pub(crate) fn with_completion_observer(observer: impl Fn(&JobCompletion) + Send + Sync + 'static) -> Self {
        Self::start(Some(Arc::new(observer)), || ACTIVITY.get().cloned())
    }

    pub(crate) fn start(
        observer: Option<CompletionObserver>,
        activity: impl Fn() -> Option<ActivityObserver> + Send + 'static,
    ) -> Self {
        dub_core::proc::set_hook(child_hook);
        dub_core::proc::set_carry(carry_current);
        let inner: Arc<Mutex<Inner>> = Arc::new(Mutex::new(Inner::default()));
        let (submit_tx, mut submit_rx) = tokio::sync::mpsc::unbounded_channel::<(String, JobFn)>();

        let worker_inner = inner.clone();
        tokio::spawn(async move {
            let mut busy = None;
            while let Some((job_id, fn_)) = submit_rx.recv().await {
                let (ctl, kind) = {
                    let mut g = worker_inner.lock().await;
                    g.queue.retain(|x| x != &job_id);
                    let picked = match g.jobs.get_mut(&job_id) {
                        Some(j) if j.status == JobStatus::Queued => {
                            j.status = JobStatus::Running;
                            j.started_at = Some(now_ms());
                            j.ctl.publish_last(json!({ "type": "running" }));
                            Some((j.ctl.clone(), j.kind))
                        }
                        _ => None, // отменена в очереди или удалена
                    };
                    let Some(picked) = picked else {
                        if g.queue.is_empty() {
                            drop(g);
                            busy = None;
                        }
                        continue;
                    };
                    g.running = Some(job_id.clone());
                    g.announce_positions();
                    picked
                };
                if busy.is_none() {
                    busy = activity().map(Busy::begin);
                }
                ctl.store_running();

                let ctl_p = ctl.clone();
                let progress: ProgressFn = Arc::new(move |ev: Value| ctl_p.progress(ev));
                let ctl_b = ctl.clone();
                // Тело джобы синхронное и тяжёлое -> в блокирующий пул, поток привязан к джобе.
                let mut res = tokio::task::spawn_blocking(move || {
                    if ctl_b.probe && ctl_b.is_cancelled() {
                        return Err(CANCELLED.into());
                    }
                    if let Some(sessions) = &ctl_b.sessions {
                        let snapshot = sessions.pin().map_err(|e| e.to_string())?;
                        *ctl_b.components.lock().unwrap() = Some(snapshot);
                    }
                    let _entered = enter(ctl_b);
                    fn_(progress)
                })
                .await
                .unwrap_or_else(|e| Err(format!("job panicked: {e}")));
                if matches!(kind, JobKind::VoxcpmTrain | JobKind::VoxcpmCompare) && res.is_err() && !ctl.publication.lock().unwrap().preview_committed {
                    res = Err("training_worker_failed".into());
                }
                let snapshot = ctl.components.lock().unwrap().take();
                drop(snapshot);
                let cancelled;
                let (completion, sender) = {
                    let mut g = worker_inner.lock().await;
                    cancelled = ctl.is_cancelled() && match &res {
                        Err(error) => !error.starts_with(ENGINE_STUCK),
                        Ok(_) => ctl.probe,
                    };
                    g.running = None;
                    if let Some(j) = g.jobs.get_mut(&job_id) {
                        j.finished_at = Some(now_ms());
                        j.finished = Some(Instant::now());
                        let (status, err, ev) = if cancelled {
                            (JobStatus::Cancelled, None, json!({ "type": "cancelled" }))
                        } else {
                            match &res {
                                Ok(v) => {
                                    if kind != JobKind::Frame {
                                        j.result = Some(v.clone());
                                    }
                                    let ev = if kind == JobKind::Frame {
                                        json!({ "type": "done" })
                                    } else {
                                        json!({ "type": "done", "result": v })
                                    };
                                    (JobStatus::Done, None, ev)
                                }
                                Err(e) => {
                                    tracing::warn!("[ERROR] job {job_id} ({kind:?}) failed: {e}");
                                    j.error = Some(e.clone());
                                    (JobStatus::Error, Some(e.clone()), error_event(kind, e))
                                }
                            }
                        };
                        j.status = status;
                        ctl.finish(status, err.as_deref(), ev);
                        let voice_selection = j.voice_selection.is_some();
                        let completion = JobCompletion {
                            job_id: job_id.clone(),
                            kind,
                            status,
                            error: err,
                            pid: j.pid.clone(),
                        };
                        (Some((completion, voice_selection)), j.result_sender.take())
                    } else {
                        (None, None)
                    }
                };
                if let Some((completion, voice_selection)) = &completion {
                    let models = match (kind, completion.status, &res) {
                        (JobKind::VoiceTranscript, JobStatus::Done, Ok(result)) => voice_models(result),
                        // A reference search without an ASR receipt reused saved timings.
                        (JobKind::Analyze, JobStatus::Done, Ok(result)) if *voice_selection => {
                            Some(voice_models(result).unwrap_or_default())
                        }
                        _ => None,
                    };
                    ctl.accounting.complete(completion, || {
                        notify_completion(observer.as_ref(), completion, models);
                    });
                }
                let drop_frame = if let Some(sender) = sender {
                    let delivered = if cancelled {
                        sender.send(Err(CANCELLED.to_string()))
                    } else {
                        sender.send(res)
                    };
                    kind == JobKind::Frame && delivered.is_err()
                } else {
                    false
                };
                let mut g = worker_inner.lock().await;
                if drop_frame {
                    g.jobs.remove(&job_id); // ожидающий кадра ушёл по таймауту — хранить нечего
                }
                g.announce_positions();
                g.prune();
                if g.queue.is_empty() {
                    drop(g);
                    busy = None;
                }
            }
        });

        JobQueue { inner, submit_tx, sessions: None }
    }

    pub(crate) fn with_sessions(mut self, sessions: Arc<Sessions>) -> Self {
        self.sessions = Some(sessions);
        self
    }

    async fn insert(
        &self,
        meta: JobMeta,
        result_sender: Option<oneshot::Sender<Result<Value, String>>>,
        voice_selection: Option<VoiceSelection>,
    ) -> Result<String, EnqueueError> {
        let mut g = self.inner.lock().await;
        g.prune();
        if meta.pid.as_ref().is_some_and(|pid| g.retiring.lock().unwrap().contains(&pid.to_ascii_lowercase())) {
            return Err(EnqueueError::Store("say_archive_busy".into()));
        }
        if let (Some(pid), Some(class)) = (meta.pid.as_deref(), meta.kind.class()) {
            if let Some((job_id, kind)) = g.conflict(pid, class) {
                return Err(EnqueueError::Conflict { job_id, kind });
            }
        }
        let (job_id, run_id, training) = match meta.training {
            Some((id, run, observer)) => (id, Some(run), Some(observer)),
            None => (new_job_id(), None, None),
        };
        if g.jobs.contains_key(&job_id) {
            return Err(EnqueueError::Store("job_id_collision".into()));
        }
        let store_dir = match meta.store {
            Some((dir, args)) => {
                job_store::write_queued(&dir, meta.kind.as_str(), &args, &job_id)
                    .map_err(EnqueueError::Store)?;
                Some((dir, job_id.clone()))
            }
            None => None,
        };
        let mut ctl = JobCtl::new(store_dir, meta.probe);
        if matches!(meta.kind, JobKind::Analyze) {
            ctl.analysis_id = Some(job_id.clone());
        }
        ctl.training = std::sync::Mutex::new(training);
        ctl.run_id = run_id;
        ctl.sessions = self.sessions.clone();
        let ctl = Arc::new(ctl);
        g.jobs.insert(
            job_id.clone(),
            Job {
                audition: meta.audition,
                voice_selection,
                kind: meta.kind,
                pid: meta.pid,
                created_at: now_ms(),
                started_at: None,
                finished_at: None,
                finished: None,
                status: JobStatus::Queued,
                result: None,
                error: None,
                ctl: ctl.clone(),
                result_sender,
            },
        );
        g.queue.push_back(job_id.clone());
        if meta.kind != JobKind::Frame {
            if let Some(pos) = g.position(&job_id) {
                ctl.publish_last(json!({ "type": "queued", "position": pos }));
            }
        }
        Ok(job_id)
    }

    /// Поставить джобу в очередь; вернуть job_id. Персистентная джоба сначала пишет job.json. Её сохранения
    /// проекта — автора запроса, который её поставил (app::context::carry_job).
    pub async fn enqueue(&self, meta: JobMeta, fn_: JobFn) -> Result<String, EnqueueError> {
        let training = meta.training.is_some();
        let job_id = self.insert(meta, None, None).await?;
        if self.submit_tx.send((job_id.clone(), Box::new(crate::app::carry_job(fn_)))).is_err() && training {
            let mut inner = self.inner.lock().await;
            inner.jobs.remove(&job_id);
            inner.queue.retain(|id| id != &job_id);
            return Err(EnqueueError::Store("queue_closed".into()));
        }
        Ok(job_id)
    }

    /// Поставить джобу и получить oneshot-приёмник результата (для синхронного ожидания preview/original).
    pub async fn enqueue_awaitable(
        &self,
        meta: JobMeta,
        fn_: JobFn,
    ) -> Result<(String, oneshot::Receiver<Result<Value, String>>), EnqueueError> {
        let (res_tx, res_rx) = oneshot::channel();
        let probe = meta.probe;
        let audition = meta.audition;
        let job_id = self.insert(meta, Some(res_tx), None).await?;
        let res_rx = if probe {
            let queue = self.clone();
            let id = job_id.clone();
            let (mut reply, receiver) = oneshot::channel();
            tokio::spawn(async move {
                tokio::select! {
                    biased;
                    _ = reply.closed() => {
                        // Completion can win the queue lock before we observe the disconnect.
                        if let Err(reason) = queue.cancel_owned(&id, None, audition).await {
                            tracing::debug!(job_id = %id, ?reason, "disconnected probe no longer active");
                        }
                    }
                    result = res_rx => {
                        match result {
                            Ok(answer) => { let _ = reply.send(answer); }
                            Err(error) => tracing::error!(job_id = %id, %error, "probe result channel closed"),
                        }
                    }
                }
            });
            receiver
        } else {
            res_rx
        };
        if self.submit_tx.send((job_id.clone(), Box::new(crate::app::carry_job(fn_)))).is_err() {
            let mut inner = self.inner.lock().await;
            inner.jobs.remove(&job_id);
            inner.queue.retain(|id| id != &job_id);
            inner.announce_positions();
            return Err(EnqueueError::Store("queue_closed".into()));
        }
        Ok((job_id, res_rx))
    }

    pub(crate) async fn enqueue_voice_selection(
        &self, name: String,
        work: impl FnOnce(ProgressFn) -> Result<(Value, crate::voices::SelectionPlan), String> + Send + 'static,
    ) -> Result<String, EnqueueError> {
        let plan = Arc::new(std::sync::OnceLock::new());
        let origin = VoiceSelection { actor: crate::app::current_actor(), name, plan: plan.clone() };
        let id = self.insert(JobMeta::new(JobKind::Analyze, None), None, Some(origin)).await?;
        let job: JobFn = Box::new(move |progress| {
            let (result, saved) = work(progress)?;
            check_cancelled()?;
            plan.set(Arc::new(saved)).map_err(|_| "duplicate voice selection".to_string())?;
            Ok(result)
        });
        let _ = self.submit_tx.send((id.clone(), Box::new(crate::app::carry_job(job))));
        Ok(id)
    }

    pub(crate) async fn voice_selection(&self, id: &str, name: &str) -> Option<Arc<crate::voices::SelectionPlan>> {
        let actor = crate::app::current_actor();
        // Agent/API requests share their actor across unrelated clients.
        if !actor.starts_with("window:") {
            return None;
        }
        let mut inner = self.inner.lock().await;
        inner.prune();
        let job = inner.jobs.get(id)?;
        let origin = job.voice_selection.as_ref()?;
        if job.kind != JobKind::Analyze || job.status != JobStatus::Done || job.ctl.is_cancelled()
            || origin.actor != actor || origin.name != name {
            return None;
        }
        origin.plan.get().cloned()
    }

    #[cfg(test)]
    pub(crate) async fn expire_voice_selection(&self, id: &str) {
        let mut inner = self.inner.lock().await;
        let job = inner.jobs.get_mut(id).unwrap();
        assert!(job.voice_selection.is_some() && job.status.terminal());
        job.finished = Some(Instant::now() - HISTORY_TTL);
    }

    /// Подписаться на события джобы. None — джобы нет (или уже вытеснена из истории).
    pub async fn subscribe(&self, job_id: &str) -> Option<Subscription> {
        let g = self.inner.lock().await;
        let j = g.jobs.get(job_id)?;
        if let Some(ev) = g.terminal_event(job_id) {
            return Some(Subscription { first: Some(ev), terminal: true, rx: j.ctl.tx.subscribe() });
        }
        let publication = j.ctl.publication.lock().unwrap_or_else(|p| p.into_inner());
        let rx = j.ctl.tx.subscribe();
        Some(Subscription { first: publication.last.clone(), terminal: false, rx })
    }

    pub async fn snapshot(&self, job_id: &str) -> Option<Value> {
        let mut g = self.inner.lock().await;
        g.prune();
        g.snapshot(job_id)
    }

    /// Ждать терминала не дольше `secs` и вернуть снапшот (long-poll).
    pub async fn wait(&self, job_id: &str, secs: u64) -> Option<Value> {
        let sub = self.subscribe(job_id).await?;
        if !sub.terminal {
            let mut rx = sub.rx;
            let deadline = tokio::time::Instant::now() + Duration::from_secs(secs.min(WAIT_LONGEST_SECS));
            loop {
                match tokio::time::timeout_at(deadline, rx.recv()).await {
                    Ok(Ok(ev)) if is_terminal_event(&ev) => break,
                    Ok(Ok(_)) | Ok(Err(broadcast::error::RecvError::Lagged(_))) => continue,
                    Ok(Err(_)) | Err(_) => break,
                }
            }
        }
        self.snapshot(job_id).await
    }

    /// Активные и недавние джобы (без кадр-джоб), новые сверху. `pid` — только этого проекта.
    pub async fn list(&self, pid: Option<&str>) -> Vec<Value> {
        let mut g = self.inner.lock().await;
        g.prune();
        let mut ids: Vec<(u64, String)> = g
            .jobs
            .iter()
            .filter(|(_, j)| j.kind != JobKind::Frame)
            .filter(|(_, j)| pid.is_none() || j.pid.as_deref() == pid)
            .map(|(id, j)| (j.created_at, id.clone()))
            .collect();
        ids.sort_by(|a, b| b.cmp(a));
        ids.iter().filter_map(|(_, id)| g.snapshot(id)).collect()
    }

    /// Незавершённая джоба проекта (кроме кадр-джоб): id и вид.
    pub async fn active_for(&self, pid: &str) -> Option<(String, JobKind)> {
        let g = self.inner.lock().await;
        g.jobs
            .iter()
            .find(|(_, j)| !j.status.terminal() && j.kind != JobKind::Frame && j.pid.as_deref() == Some(pid))
            .map(|(id, j)| (id.clone(), j.kind))
    }

    /// Отменить: в очереди — сразу cancelled; выполняется — кооперативная отмена + kill дочерних
    /// процессов (терминал cancelled придёт от воркера).
    pub async fn cancel(&self, job_id: &str) -> Result<Value, CancelError> {
        self.cancel_owned(job_id, None, None).await
    }

    pub(crate) async fn cancel_audition(&self, job_id: &str, token: uuid::Uuid) -> Result<Value, CancelError> {
        self.cancel_owned(job_id, None, Some(token)).await
    }

    pub(crate) async fn cancel_training(&self, job_id: &str, run_id: &str) -> Result<Value, CancelError> {
        self.cancel_owned(job_id, Some(run_id), None).await
    }

    async fn cancel_owned(&self, job_id: &str, run_id: Option<&str>, audition: Option<uuid::Uuid>) -> Result<Value, CancelError> {
        let mut g = self.inner.lock().await;
        let j = g.jobs.get_mut(job_id).ok_or(CancelError::NotFound)?;
        if j.audition != audition || (run_id.is_some() && j.ctl.run_id.as_deref() != run_id) {
            return Err(CancelError::NotFound);
        }
        match j.status {
            JobStatus::Queued => {
                j.status = JobStatus::Cancelled;
                j.finished_at = Some(now_ms());
                j.finished = Some(Instant::now());
                j.ctl.finish(JobStatus::Cancelled, None, json!({ "type": "cancelled" }));
                if let Some(sender) = j.result_sender.take() {
                    let _ = sender.send(Err(CANCELLED.to_string()));
                }
            }
            JobStatus::Running => {
                j.ctl.request_cancel()?;
                return Ok(json!({ "id": job_id, "status": "cancelling" }));
            }
            _ => return Err(CancelError::Finished),
        }
        if j.kind == JobKind::Frame {
            g.jobs.remove(job_id);
        }
        g.queue.retain(|x| x != job_id);
        g.announce_positions();
        Ok(json!({ "id": job_id, "status": "cancelled" }))
    }

    pub async fn remove(&self, job_id: &str) {
        self.inner.lock().await.jobs.remove(job_id);
    }
}

impl Default for JobQueue {
    fn default() -> Self {
        Self::new()
    }
}

/// Терминальное ли событие SSE (после него поток закрывается).
pub fn is_terminal_event(ev: &Value) -> bool {
    matches!(ev.get("type").and_then(Value::as_str), Some("done" | "error" | "cancelled"))
}

#[cfg(test)]
mod completion_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;

    #[tokio::test]
    async fn actual_voice_models_are_scoped_to_the_confirmed_job() {
        let (send, mut received) = tokio::sync::mpsc::unbounded_channel();
        let queue = JobQueue::with_completion_observer(move |completion| {
            let mut other = completion.clone();
            other.job_id.push('x');
            send.send((completion.clone(), completion.actual_models(), other.actual_models())).unwrap();
        });
        for (kind, answer, expected) in [
            (JobKind::VoiceTranscript, Ok(json!({"asr":{"id":"parakeet-v3"}, "transcript":"private"})), Some(vec!["asr:parakeet-int8"])),
            (JobKind::VoiceTranscript, Ok(json!({"asr":{"id":"parakeet-ultra"}})), Some(vec!["asr:parakeet-ultra-int8"])),
            (JobKind::VoiceTranscript, Ok(json!({"asr":{"id":"gigaam-v4"}})), Some(vec!["asr:gigaam-v4"])),
            (JobKind::VoiceTranscript, Ok(json!({"asr":{"id":"gigaam-multilingual"}})), Some(vec!["asr:gigaam-multilingual-v2"])),
            (JobKind::VoiceTranscript, Ok(json!({"asr":{"id":"whisper"}})), Some(vec!["asr:crisperwhisper-turbo"])),
            (JobKind::VoiceTranscript, Ok(json!({"asr":{"id":"crisperwhisper-turbo"}})), Some(vec!["asr:crisperwhisper-turbo"])),
            (JobKind::VoiceTranscript, Ok(json!({"asr":{"id":"private/path"}})), Some(vec![])),
            (JobKind::VoiceTranscript, Ok(json!({"asr":{"id":""}})), Some(vec![])),
            (JobKind::VoiceTranscript, Ok(json!({"asr":null})), Some(vec![])),
            (JobKind::VoiceTranscript, Ok(json!({"transcript":"legacy"})), None),
            (JobKind::VoiceTranscript, Err("failed".to_string()), None),
            (JobKind::Analyze, Ok(json!({"asr":{"id":"nemotron"}})), None),
        ] {
            let result = answer.clone();
            let (id, delivered) = queue.enqueue_awaitable(JobMeta::new(kind, None), Box::new(move |_| result)).await.unwrap();
            assert_eq!(delivered.await.unwrap(), answer);
            let (completion, actual, wrong_id) = received.try_recv().unwrap();
            assert_eq!(completion.job_id, id);
            assert_eq!(actual, expected.map(|keys| keys.into_iter().map(String::from).collect()));
            assert_eq!(wrong_id, None);
            assert_eq!(completion.actual_models(), None);
        }
    }

    #[test]
    fn source_conflicts_identify_the_operation_without_changing_unrelated_errors() {
        for kind in [JobKind::Analyze, JobKind::VoiceTranscript, JobKind::VoiceClean] {
            assert_eq!(error_event(kind, "voice_source_changed"),
                json!({"type":"error","error":"voice_source_changed","kind":kind.as_str()}));
            assert_eq!(error_event(kind, "other"), json!({"type":"error","error":"other"}));
        }
    }

    #[test]
    fn recognition_models_are_scoped_to_the_matching_completion_callback() {
        let completion = JobCompletion {
            job_id: "reference".into(),
            kind: JobKind::Analyze,
            status: JobStatus::Done,
            error: None,
            pid: None,
        };
        let other = JobCompletion { job_id: "project".into(), ..completion.clone() };
        let (send, received) = mpsc::channel();
        let observer: CompletionObserver = Arc::new(move |event| {
            send.send((event.clone(), event.actual_models(), other.actual_models())).unwrap();
        });
        for models in [Some(vec!["asr:crisperwhisper-turbo".to_owned()]), Some(Vec::new()), None] {
            notify_completion(Some(&observer), &completion, models.clone());
            assert_eq!(received.try_recv().unwrap(), (completion.clone(), models, None));
            assert_eq!(completion.actual_models(), None);
        }
    }

    /// Джоба, которая ждёт сигнала (или отмены) — держит воркер занятым.
    fn gated(rx: mpsc::Receiver<()>) -> JobFn {
        Box::new(move |p: ProgressFn| {
            p(json!({ "stage": "tts", "msg": "сегмент 1" }));
            loop {
                if rx.recv_timeout(Duration::from_millis(20)).is_ok() {
                    return Ok(json!({ "ok": true }));
                }
                check_cancelled()?;
            }
        })
    }

    async fn until_status(q: &JobQueue, id: &str, status: &str) -> Value {
        for _ in 0..500 {
            let s = q.snapshot(id).await.expect("snapshot");
            if s["status"] == status {
                return s;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!("job {id} не дошла до {status}");
    }

    #[tokio::test]
    async fn duplicate_class_on_same_pid_conflicts() {
        let q = JobQueue::new();
        let (tx, rx) = mpsc::channel();
        let a = q.enqueue(JobMeta::new(JobKind::Render, Some("p1")), gated(rx)).await.unwrap();
        let dup = q.enqueue(JobMeta::new(JobKind::DubAudio, Some("p1")), Box::new(|_| Ok(json!(1)))).await;
        match dup {
            Err(EnqueueError::Conflict { job_id, kind }) => {
                assert_eq!(job_id, a);
                assert_eq!(kind, JobKind::Render);
            }
            other => panic!("ожидался конфликт, получено {other:?}"),
        }
        // Другой класс и другой проект — ставятся.
        assert!(q.enqueue(JobMeta::new(JobKind::Remix, Some("p1")), Box::new(|_| Ok(json!(1)))).await.is_ok());
        assert!(q.enqueue(JobMeta::new(JobKind::Render, Some("p2")), Box::new(|_| Ok(json!(1)))).await.is_ok());
        tx.send(()).unwrap();
        until_status(&q, &a, "done").await;
    }

    #[tokio::test]
    async fn cancel_queued_job_never_runs() {
        let q = JobQueue::new();
        let (tx, rx) = mpsc::channel();
        let first = q.enqueue(JobMeta::new(JobKind::Render, Some("p1")), gated(rx)).await.unwrap();
        until_status(&q, &first, "running").await;
        let ran = Arc::new(AtomicBool::new(false));
        let ran2 = ran.clone();
        let second = q
            .enqueue(
                JobMeta::new(JobKind::Render, Some("p2")),
                Box::new(move |_| {
                    ran2.store(true, Ordering::SeqCst);
                    Ok(json!(1))
                }),
            )
            .await
            .unwrap();
        let snap = q.snapshot(&second).await.unwrap();
        assert_eq!(snap["status"], "queued");
        assert_eq!(snap["position"], 1);
        assert_eq!(q.cancel(&second).await.unwrap()["status"], "cancelled");
        tx.send(()).unwrap();
        until_status(&q, &first, "done").await;
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert!(!ran.load(Ordering::SeqCst));
        assert_eq!(q.snapshot(&second).await.unwrap()["status"], "cancelled");
        assert_eq!(q.cancel(&second).await, Err(CancelError::Finished));
    }

    #[tokio::test]
    async fn published_probe_refuses_late_cancel_and_retains_no_private_audio() {
        let queue = JobQueue::new();
        let (sent, published) = oneshot::channel();
        let (release, wait) = mpsc::channel();
        let token = uuid::Uuid::new_v4();
        let (id, result) = queue.enqueue_awaitable(JobMeta::audition("book", token), Box::new(move |_| {
            current().unwrap().commit_preview(|| sent.send(()).unwrap())?;
            wait.recv_timeout(Duration::from_secs(5)).unwrap();
            Ok(Value::Null)
        })).await.unwrap();
        published.await.unwrap();
        assert_eq!(queue.cancel(&id).await, Err(CancelError::NotFound));
        assert_eq!(queue.cancel_audition(&id, uuid::Uuid::new_v4()).await, Err(CancelError::NotFound));
        assert_eq!(queue.cancel_audition(&id, token).await, Err(CancelError::Finished));
        assert!(matches!(queue.enqueue(JobMeta::probe(Some("book")), Box::new(|_| panic!())).await,
            Err(EnqueueError::Conflict { .. })));
        release.send(()).unwrap();
        assert_eq!(result.await.unwrap().unwrap(), Value::Null);
        assert_eq!(queue.snapshot(&id).await.unwrap()["status"], "done");
    }

    #[tokio::test]
    async fn losing_a_probe_waiter_cancels_only_its_job() {
        let queue = JobQueue::new();
        let (_hold, gate) = mpsc::channel();
        let (active, first) = queue.enqueue_awaitable(JobMeta::probe(None), gated(gate)).await.unwrap();
        until_status(&queue, &active, "running").await;
        let (queued, second) = queue.enqueue_awaitable(JobMeta::probe(None),
            Box::new(|_| panic!("abandoned probe started"))).await.unwrap();
        drop(second);
        until_status(&queue, &queued, "cancelled").await;
        assert_eq!(queue.snapshot(&active).await.unwrap()["status"], "running");
        drop(first);
        until_status(&queue, &active, "cancelled").await;
    }

    #[tokio::test]
    async fn cancelled_probes_neither_start_from_the_queue_nor_publish_a_late_success() {
        let queue = JobQueue::new();
        let (job, started, release) = controlled_job(false);
        let (active, result) = queue.enqueue_awaitable(JobMeta::probe(Some("active")), job).await.unwrap();
        let progress = started.await.unwrap();
        let (queued, pending) = queue.enqueue_awaitable(JobMeta::probe(Some("pending")),
            Box::new(|_| panic!("cancelled probe started"))).await.unwrap();
        assert_eq!(queue.cancel(&queued).await.unwrap()["status"], "cancelled");
        assert_eq!(pending.await.unwrap().unwrap_err(), CANCELLED);
        let mut events = queue.subscribe(&active).await.unwrap();
        assert_eq!(queue.cancel(&active).await.unwrap()["status"], "cancelling");
        progress(json!({"stage":"speech_block_done"}));
        release.send(()).unwrap();
        assert_eq!(result.await.unwrap().unwrap_err(), CANCELLED);
        assert_eq!(events.rx.try_recv().unwrap(), json!({"type":"cancelled"}));
        assert!(queue.snapshot(&active).await.unwrap().get("result").is_none());
        let (_, next) = queue.enqueue_awaitable(JobMeta::new(JobKind::Synth, Some("pending")),
            Box::new(|_| Ok(json!(current().unwrap().probe)))).await.unwrap();
        assert_eq!(next.await.unwrap().unwrap(), json!(false));
    }

    #[test]
    fn cancelled_ru2_job_stops_before_package_lookup() {
        let root = tempfile::tempdir().unwrap();
        let models = root.path().join("models");
        std::fs::create_dir_all(&models).unwrap();
        crate::engines::models::set_selection(&models, "ruaccent_version", "v2").unwrap();
        let ctl = Arc::new(JobCtl::new(None, false));
        ctl.request_cancel().unwrap();
        let _entered = enter(ctl);
        assert_eq!(crate::engines::stress::shared(&models).err().unwrap(), CANCELLED);
    }

    #[tokio::test]
    async fn cancel_running_job_is_cooperative() {
        let q = JobQueue::new();
        let (_tx, rx) = mpsc::channel();
        let id = q.enqueue(JobMeta::new(JobKind::Render, Some("p1")), gated(rx)).await.unwrap();
        until_status(&q, &id, "running").await;
        assert_eq!(q.cancel(&id).await.unwrap()["status"], "cancelling");
        until_status(&q, &id, "cancelled").await;
    }

    #[tokio::test]
    async fn cancel_kills_tracked_child_process() {
        let q = JobQueue::new();
        let id = q
            .enqueue(
                JobMeta::new(JobKind::Render, Some("p1")),
                Box::new(|p: ProgressFn| {
                    p(json!({ "stage": "separate" }));
                    let mut cmd = if cfg!(windows) {
                        let mut c = std::process::Command::new("ping");
                        c.args(["-n", "60", "127.0.0.1"]);
                        c
                    } else {
                        let mut c = std::process::Command::new("sleep");
                        c.arg("60");
                        c
                    };
                    let _ = dub_core::proc::output(&mut cmd);
                    check_cancelled()?;
                    Ok(json!("процесс не убит"))
                }),
            )
            .await
            .unwrap();
        for _ in 0..500 {
            let s = q.snapshot(&id).await.unwrap();
            if s["stage"] == "separate" {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        tokio::time::sleep(Duration::from_millis(300)).await; // процесс успел стартовать и попасть в учёт
        let t0 = Instant::now();
        q.cancel(&id).await.unwrap();
        until_status(&q, &id, "cancelled").await;
        assert!(t0.elapsed() < Duration::from_secs(5), "отмена ждала завершения процесса");
    }

    #[tokio::test]
    async fn late_subscriber_gets_last_progress_then_terminal_from_history() {
        let q = JobQueue::new();
        let (tx, rx) = mpsc::channel();
        let id = q.enqueue(JobMeta::new(JobKind::Render, Some("p1")), gated(rx)).await.unwrap();
        let mut first = None;
        for _ in 0..500 {
            let sub = q.subscribe(&id).await.unwrap();
            if sub.first.as_ref().and_then(|v| v.get("type")).and_then(Value::as_str) == Some("progress") {
                first = sub.first;
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        let first = first.expect("поздний подписчик не получил прогресс");
        assert_eq!(first["stage"], "tts");
        tx.send(()).unwrap();
        until_status(&q, &id, "done").await;
        // Два подписчика подряд после терминала — оба видят результат (история, а не удаление).
        for _ in 0..2 {
            let sub = q.subscribe(&id).await.unwrap();
            assert!(sub.terminal);
            assert_eq!(sub.first.unwrap()["result"]["ok"], true);
        }
        let listed = q.list(Some("p1")).await;
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0]["kind"], "render");
    }

    #[tokio::test]
    async fn wait_returns_on_terminal_or_deadline() {
        let q = JobQueue::new();
        let (tx, rx) = mpsc::channel();
        let id = q.enqueue(JobMeta::new(JobKind::Remix, Some("p1")), gated(rx)).await.unwrap();
        let snap = q.wait(&id, 0).await.unwrap();
        assert_ne!(snap["status"], "done");
        tx.send(()).unwrap();
        let snap = q.wait(&id, 5).await.unwrap();
        assert_eq!(snap["status"], "done");
    }

    fn controlled_job(cooperate: bool) -> (JobFn, oneshot::Receiver<ProgressFn>, mpsc::Sender<()>) {
        let (started, progress) = oneshot::channel();
        let (release, gate) = mpsc::channel();
        let job: JobFn = Box::new(move |report| {
            assert!(started.send(report.clone()).is_ok(), "progress receiver dropped");
            gate.recv_timeout(Duration::from_secs(5)).expect("job not released");
            if cooperate {
                check_cancelled()?;
            }
            Ok(json!({"done": 2}))
        });
        (job, progress, release)
    }

    #[tokio::test]
    async fn takes_are_live_only_and_qc_replaces_synth_progress() {
        let root = tempfile::tempdir().unwrap();
        let q = JobQueue::new();
        let (job, started, release) = controlled_job(true);
        let meta = JobMeta::persistent(JobKind::Synth, "p1", root.path().into(), json!({}));
        let (id, result) = q.enqueue_awaitable(meta, job).await.unwrap();
        let progress = started.await.unwrap();
        let mut live = q.subscribe(&id).await.unwrap();
        let started_at = q.snapshot(&id).await.unwrap()["started_at"].as_u64().unwrap();
        let synth = json!({"type":"progress", "stage":"speech_synth", "msg":"block 4", "pct":37});
        progress(synth.clone());
        assert_eq!(live.rx.try_recv().unwrap(), synth);
        for ignored in [json!({}), json!({"stress":true})] {
            let take = json!({"type":"progress", "stage":"speech_block_done", "block":"b4", "ignored":ignored});
            progress(take.clone());
            assert_eq!(live.rx.try_recv().unwrap(), take);
        }
        let other = q.enqueue(JobMeta::new(JobKind::Synth, Some("p2")), Box::new(|_| Ok(json!(1)))).await.unwrap();
        assert_eq!(q.subscribe(&other).await.unwrap().first.unwrap(), json!({"type":"queued","position":1}));
        let mut late = q.subscribe(&id).await.unwrap();
        assert!(!late.terminal);
        assert_eq!(late.first.unwrap(), synth);
        for snap in [q.snapshot(&id).await.unwrap(), q.list(Some("p1")).await.remove(0), q.wait(&id, 0).await.unwrap()] {
            assert_eq!(snap["id"], id);
            assert_eq!(snap["status"], "running");
            assert_eq!(snap["started_at"], started_at);
            for key in ["stage", "msg", "pct"] {
                assert_eq!(snap[key], synth[key]);
            }
        }
        assert_eq!(job_store::read(root.path()).unwrap().unwrap().stage, "speech_synth");
        for qc in [
            json!({"type":"progress", "stage":"speech_qc", "msg":"checking"}),
            json!({"type":"progress", "stage":"speech_qc", "msg":"check 1", "pct":0}),
        ] {
            progress(qc.clone());
            assert_eq!(live.rx.try_recv().unwrap(), qc);
            assert_eq!(late.rx.try_recv().unwrap(), qc);
            assert_eq!(q.subscribe(&id).await.unwrap().first.unwrap(), qc);
            let snap = q.snapshot(&id).await.unwrap();
            assert_eq!(snap["started_at"], started_at);
            assert_eq!(snap["stage"], "speech_qc");
            assert_eq!(snap["msg"], qc["msg"]);
            assert_eq!(snap.get("pct").unwrap(), &qc["pct"]);
        }
        release.send(()).unwrap();
        let done = json!({"type":"done","result":result.await.unwrap().unwrap()});
        assert_eq!(live.rx.try_recv().unwrap(), done);
        assert_eq!(late.rx.try_recv().unwrap(), done);
        let history = q.subscribe(&id).await.unwrap();
        assert!(history.terminal);
        assert_eq!(history.first.unwrap(), done);
        assert_eq!(job_store::read(root.path()).unwrap().unwrap().stage, "speech_qc");
    }

    #[tokio::test]
    async fn running_replays_before_general_progress_and_stages_need_no_percentage() {
        let q = JobQueue::new();
        let root = tempfile::tempdir().unwrap();
        let (job, started, release) = controlled_job(true);
        let meta = JobMeta::persistent(JobKind::Synth, "p1", root.path().into(), json!({}));
        let (id, result) = q.enqueue_awaitable(meta, job).await.unwrap();
        let mut live = q.subscribe(&id).await.unwrap();
        assert_eq!(live.first.unwrap(), json!({"type":"queued","position":0}));
        let progress = started.await.unwrap();
        let running = json!({"type":"running"});
        assert_eq!(live.rx.try_recv().unwrap(), running);
        let mut late = q.subscribe(&id).await.unwrap();
        assert_eq!(late.first.unwrap(), running);
        let take = json!({"type":"progress","stage":"speech_block_done","block":"b1","ignored":{}});
        progress(take.clone());
        assert_eq!(live.rx.try_recv().unwrap(), take);
        assert_eq!(late.rx.try_recv().unwrap(), take);
        assert_eq!(q.subscribe(&id).await.unwrap().first.unwrap(), running);
        let snap = q.snapshot(&id).await.unwrap();
        for key in ["stage", "msg", "pct"] {
            assert_eq!(snap.get(key), Some(&Value::Null));
        }
        assert!(job_store::read(root.path()).unwrap().unwrap().stage.is_empty());
        release.send(()).unwrap();
        result.await.unwrap().unwrap();
        progress(json!({"stage":"speech_synth","pct":10}));
        assert!(job_store::read(root.path()).unwrap().unwrap().stage.is_empty());

        let (job, started, release) = controlled_job(true);
        let (id, result) = q.enqueue_awaitable(JobMeta::new(JobKind::Render, Some("p2")), job).await.unwrap();
        let progress = started.await.unwrap();
        progress(json!({"stage":"tts","pct":88}));
        let mix = json!({"type":"progress","stage":"mix","msg":"mixing"});
        progress(mix.clone());
        assert_eq!(q.subscribe(&id).await.unwrap().first.unwrap(), mix);
        let snap = q.snapshot(&id).await.unwrap();
        assert_eq!(snap["stage"], "mix");
        assert_eq!(snap["msg"], "mixing");
        assert_eq!(snap.get("pct"), Some(&Value::Null));
        release.send(()).unwrap();
        result.await.unwrap().unwrap();
    }

    #[tokio::test]
    async fn retained_progress_cannot_follow_either_running_cancellation_outcome() {
        for cooperate in [true, false] {
            let root = tempfile::tempdir().unwrap();
            let (observed, mut completions) = tokio::sync::mpsc::unbounded_channel();
            let q = JobQueue::with_completion_observer(move |completion| {
                observed.send(completion.clone()).unwrap();
            });
            let (job, started, release) = controlled_job(cooperate);
            let meta = JobMeta::persistent(JobKind::Synth, "p1", root.path().into(), json!({}));
            let (id, result) = q.enqueue_awaitable(meta, job).await.unwrap();
            let progress = started.await.unwrap();
            progress(json!({"stage":"speech_synth","msg":"block 2","pct":42}));
            let before = q.snapshot(&id).await.unwrap();
            let take = json!({"type":"progress","stage":"speech_block_done","block":"b2","ignored":{}});
            progress(take.clone());
            let mut live = q.subscribe(&id).await.unwrap();
            assert_eq!(q.cancel(&id).await.unwrap()["status"], "cancelling");
            release.send(()).unwrap();
            let (status, state, terminal) = if cooperate {
                assert_eq!(result.await.unwrap().unwrap_err(), CANCELLED);
                (JobStatus::Cancelled, job_store::STATE_CANCELLED, json!({"type":"cancelled"}))
            } else {
                assert_eq!(result.await.unwrap().unwrap(), json!({"done":2}));
                (JobStatus::Done, job_store::STATE_DONE, json!({"type":"done","result":{"done":2}}))
            };
            assert_eq!(live.rx.try_recv().unwrap(), terminal);
            let record = job_store::read(root.path()).unwrap().unwrap();
            assert_eq!(record.state, state);
            assert_eq!(record.stage, "speech_synth");
            let finished = q.snapshot(&id).await.unwrap();
            assert_eq!(finished["status"], status.as_str());
            for key in ["stage", "msg", "pct", "started_at"] {
                assert_eq!(finished[key], before[key]);
            }
            progress(take);
            progress(json!({"stage":"speech_qc","msg":"late","pct":99}));
            assert_eq!(live.rx.try_recv(), Err(broadcast::error::TryRecvError::Empty));
            let mut history = q.subscribe(&id).await.unwrap();
            assert!(history.terminal);
            assert_eq!(history.first.unwrap(), terminal);
            assert_eq!(history.rx.try_recv(), Err(broadcast::error::TryRecvError::Empty));
            assert_eq!(q.snapshot(&id).await.unwrap(), finished);
            let after = job_store::read(root.path()).unwrap().unwrap();
            assert_eq!(after.state, state);
            assert_eq!(after.stage, record.stage);
            let completion = completions.try_recv().unwrap();
            assert_eq!(completion.job_id, id);
            assert_eq!(completion.status, status);
            assert!(completions.try_recv().is_err());
        }
    }
}
