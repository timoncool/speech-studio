//! Recognition while the microphone records: the recorder's sound (`record::tap`) is cut into utterances where the
//! speaker pauses (Silero VAD), and each is recognised as it ends by the recogniser a file of that language would get,
//! loaded once for the whole recording. The phrases become the recording's first transcript when it stops; full
//! recognition (speakers, exact words) runs as for any recording.

use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{channel, Receiver, RecvTimeoutError};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};
use std::time::Duration;

use serde_json::{json, Value};

use crate::app::Localize;
use crate::app::component_sessions::{JobSnapshot, Sessions};
use crate::audio::wavio::to_16k;
use crate::engines::{acpp, asr::LiveStop};
use crate::engines::asr::{HelperPlan, ServerPlan};

#[cfg(test)]
mod device_tests;

#[cfg(test)]
mod move_tests;
#[cfg(test)]
mod profile_tests;
#[cfg(test)]
mod slot_tests;
#[cfg(test)]
mod word_tests;
#[cfg(test)]
mod tiny_choice_tests;

use crate::engines::profiles::slots::{self, LiveFrame, LiveResult};
use crate::engines::{models::AsrChoice, profiles::{LiveInput, LiveProfile}};
use crate::speech::floor_settings::{Guard, Turn};

struct StageSession {
    cancelled: Arc<AtomicBool>,
    session: Mutex<Box<dyn slots::Session<slots::Live>>>,
}

impl StageSession {
    fn process(&self, frame: LiveFrame, stop: &LiveStop) -> Result<LiveResult, String> {
        let draining = matches!(&frame, LiveFrame::Flush | LiveFrame::OpenAsr { .. });
        self.process_frame(frame, stop, draining)
    }

    fn process_frame(&self, frame: LiveFrame, stop: &LiveStop, draining: bool) -> Result<LiveResult, String> {
        let invalidated = || self.cancelled.load(Ordering::Acquire) || stop.switched();
        let cancelled = || invalidated() || (!draining && stop.stopped.load(Ordering::Acquire));
        if invalidated() { return Err(crate::jobs::CANCELLED.into()); }
        let mut session = self.session.try_lock().map_err(|_| "busy")?;
        let result = session.process(frame, &cancelled);
        if invalidated()
            || (cancelled() && result.as_ref().err().copied() == Some("cancelled")) {
            return Err(crate::jobs::CANCELLED.into());
        }
        result.map_err(String::from)
    }

    fn clean(&self, pcm: &[f32], rate: u32, stop: &LiveStop) -> Result<Vec<f32>, String> {
        if rate == 0 || pcm.len() > rate as usize || !pcm.iter().all(|x| x.is_finite()) {
            return Err("invalid_frame".into());
        }
        match self.process(LiveFrame::Clean { pcm: pcm.to_vec(), rate }, stop)? {
            LiveResult::Clean(out) if out.iter().all(|x| x.is_finite()) => Ok(out),
            _ => Err("invalid_frame".into()),
        }
    }

    fn finish(&self, stop: &LiveStop) -> Result<(), String> {
        match self.process(LiveFrame::Flush, stop)? {
            LiveResult::Done => Ok(()),
            _ => Err("invalid_frame".into()),
        }
    }

    fn finish_cleanup(&self, rate: u32, stop: &LiveStop, delay: &mut slots::CleanupDelay,
        pending: &mut Vec<f32>, guarded: &mut Vec<f32>) -> Result<(), String>
    {
        let tail = match self.process(LiveFrame::Flush, stop)? {
            LiveResult::Done => Vec::new(),
            LiveResult::Clean(tail) => tail,
            _ => return Err("invalid_frame".into()),
        };
        Ok(delay.finish(&self.cancelled, rate, tail, pending, guarded)?)
    }
}

impl Drop for StageSession {
    fn drop(&mut self) {
        self.cancelled.store(true, Ordering::Release);
        let session = self.session.get_mut().unwrap_or_else(|p| p.into_inner());
        if !matches!(session.process(LiveFrame::Reset, &|| true), Ok(LiveResult::Done)) {
            tracing::error!("live stage reset failed");
        }
    }
}

#[derive(Clone, Default)]
struct Binding {
    devices: Option<Arc<LiveDevices>>,
    choice: Option<AsrChoice>,
    cleanup: Option<Arc<StageSession>>,
    cleanup_route: Option<Value>,
    recognizer: Option<Arc<StageSession>>,
    streamed_asr: Option<Arc<StageSession>>,
    unified_settings: Option<crate::engines::profiles::UnifiedSettings>,
    giga_settings: Option<crate::engines::profiles::GigaSettings>,
    detector: Option<Arc<StageSession>>,
    settings: std::collections::BTreeMap<String, crate::engines::profiles::ProfileSelection>,
    label: String,
    model: String,
    engine: &'static str,
    input: LiveInput,
    turn: Option<Turn>,
    asr_route: Option<Value>,
    turn_route: Option<Value>,
    backend: String,
    turn_plan: Option<Value>,
}

#[cfg(test)]
impl From<&str> for Binding {
    fn from(label: &str) -> Self {
        Self { label: label.into(), ..Self::default() }
    }
}

impl Binding {
    fn cancel_replaced(&self, next: &Binding) {
        for (old, new) in [(&self.cleanup, &next.cleanup), (&self.recognizer, &next.recognizer),
            (&self.streamed_asr, &next.streamed_asr),
            (&self.detector, &next.detector)] {
            if let Some(old) = old {
                if !new.as_ref().is_some_and(|new| Arc::ptr_eq(new, old)) {
                    old.cancelled.store(true, Ordering::Release);
                }
            }
        }
    }

    fn recognize(&mut self, choice: &AsrChoice, backend: &str) {
        self.choice = Some(choice.clone());
        let (engine, model) = match choice {
            AsrChoice::Server { model, .. } => ("audio.cpp", acpp::live_id(model.id).unwrap_or(model.id)),
            AsrChoice::CrisperWhisper { .. } => ("audio.cpp", acpp::CRISPERWHISPER),
            AsrChoice::TinyAsr(choice) => ("tinyasr", choice.unit()),
        };
        self.label = choice.label();
        self.model = model.into();
        self.engine = engine;
        self.backend = backend.into();
        self.asr_route = None;
        self.recognizer = None;
    }
}

// The recorder tap survives a recogniser switch. Only joined workers hand over
// the uncommitted samples, including audio queued during server cancellation.
struct Audio {
    from: Receiver<Vec<f32>>,
    awaiting_cleanup: std::collections::VecDeque<Vec<f32>>,
    delay: slots::CleanupDelay,
    guarded: Vec<f32>,
    pending: Vec<f32>,
    intake: Intake,
    offset: f64,
    drafted: Option<f64>,
}

impl Audio {
    fn new(from: Receiver<Vec<f32>>, zero: std::time::Instant) -> Self {
        Self { from, awaiting_cleanup: Default::default(), delay: Default::default(), pending: Vec::new(), guarded: Vec::new(),
            intake: Intake::new(zero, 0.0), offset: 0.0, drafted: None }
    }
}

struct Worker {
    in_phrase: bool,
    pending: bool,
    device_error: Option<String>,
    turn_stop: Arc<AtomicBool>,
    guard: Guard,
    binding: Binding,
    generation: u64,
    active_turn: Turn,
    reason: Option<&'static str>,
    audio: Arc<Mutex<Audio>>,
    switching: bool,
    handle: Option<std::thread::JoinHandle<()>>,
    snapshot: JobSnapshot,
}

static JOINED: std::sync::Condvar = std::sync::Condvar::new();

use crate::speech::duplex::Native;

static NATIVE: Mutex<Option<NativeOwner>> = Mutex::new(None);

struct NativeOwner {
    session: Arc<Native>,
    attached: bool,
}

impl NativeOwner {
    fn detach(&mut self) {
        if self.attached {
            crate::voices::record::tap(None);
            self.attached = false;
        }
    }
}

struct NativeTap(Arc<Native>);

impl Drop for NativeTap {
    fn drop(&mut self) {
        let mut owner = NATIVE.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(mut current) = owner.take_if(|current| Arc::ptr_eq(&current.session, &self.0)) {
            current.detach();
        }
    }
}

impl Native {
    pub(crate) fn detach(&self) {
        let mut owner = NATIVE.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(current) = owner.as_mut().filter(|current| std::ptr::eq(current.session.as_ref(), self)) {
            current.detach();
        }
    }

    pub(crate) fn run(self: &Arc<Self>, pid: &str, root: &Path, models: &Path,
        build: acpp_server::asset::Build, release: &str) -> crate::engines::duplex::Outcome<()> {
        let reserve = || -> Result<NativeTap, String> {
            let slot = live().lock().map_err(|_| "live_poisoned")?;
            let mut owner = NATIVE.lock().map_err(|_| "live_poisoned")?;
            if slot.is_some() || owner.is_some() { return Err("busy".into()); }
            if super::recording().as_deref() != Some(pid)
                || !matches!(crate::voices::record::in_use(), Some((false, _))) {
                return Err("mic_off".into());
            }
            self.reserve(models)?;
            *owner = Some(NativeOwner { session: self.clone(), attached: false });
            Ok(NativeTap(self.clone()))
        };
        let _tap = match reserve() {
            Ok(tap) => tap,
            Err(detail) => return crate::engines::duplex::Outcome {
                result: None, reason_code: Some(match detail.as_str() {
                    "busy" => "busy", "mic_off" => "mic_off",
                    "owner_gate_unavailable" => "owner_gate_unavailable",
                    "text_guard_unavailable" => "text_guard_unavailable",
                    "invalid_guard" => "invalid_guard",
                    _ => "unavailable",
                }), detail: Some(detail),
            },
        };
        let result = crate::engines::duplex::run(root, models, build, Some(release), &self.stop,
            |upload, reader| {
                let (to, from) = channel();
                let rate = {
                    let mut owner = NATIVE.lock().map_err(|_| "live_poisoned")?;
                    let current = owner.as_mut().filter(|n| Arc::ptr_eq(&n.session, self))
                        .ok_or(crate::jobs::CANCELLED)?;
                    if super::recording().as_deref() != Some(pid) || self.stop.load(Ordering::Acquire) {
                        return Err(crate::jobs::CANCELLED.into());
                    }
                    crate::voices::record::tap(Some(to));
                    current.attached = true;
                    crate::voices::record::rate()
                };
                self.drive(pid, models, from, rate, upload, reader)
            });
        if result.result.is_none() { self.cancel(); }
        result
    }
}

struct Change(Arc<LiveStop>);

impl Change {
    fn reserve(stop: &Arc<LiveStop>, generation: u64) -> Result<Self, String> {
        let mut slot = live().lock().unwrap_or_else(|p| p.into_inner());
        let l = slot.as_mut().filter(|l| Arc::ptr_eq(stop, &l.stop)).ok_or("generation_changed")?;
        let worker = l.worker.as_mut().filter(|w| w.generation == generation).ok_or("generation_changed")?;
        if worker.pending { return Err("busy".into()); }
        worker.pending = true;
        let change = Self(stop.clone());
        loop {
            let available = slot.as_ref().filter(|l| Arc::ptr_eq(stop, &l.stop) && l.error.is_none())
                .and_then(|l| l.worker.as_ref()).filter(|w| w.generation == generation);
            if stop.stopped.load(Ordering::Acquire) || available.is_none() {
                drop(slot);
                return Err("generation_changed".into());
            }
            if !available.unwrap().in_phrase { return Ok(change); }
            slot = JOINED.wait(slot).unwrap_or_else(|p| p.into_inner());
        }
    }
}

impl Drop for Change {
    fn drop(&mut self) {
        with(|l| {
            if Arc::ptr_eq(&self.0, &l.stop) {
                if let Some(w) = &mut l.worker { w.pending = false; }
            }
        });
        JOINED.notify_all();
    }
}

fn boundary(stop: &Arc<LiveStop>) -> Option<Binding> {
    let mut slot = live().lock().unwrap_or_else(|p| p.into_inner());
    loop {
        let l = slot.as_mut().filter(|l| Arc::ptr_eq(stop, &l.stop))?;
        let worker = l.worker.as_mut()?;
        worker.in_phrase = false;
        JOINED.notify_all();
        if !worker.pending || stop.stopped.load(Ordering::Acquire) {
            worker.in_phrase = true;
            return Some(worker.binding.clone());
        }
        slot = JOINED.wait(slot).unwrap_or_else(|p| p.into_inner());
    }
}

/// A pause this long after speech ends the utterance.
const PAUSE_SECS: f64 = 0.7;
/// An utterance without a pause is cut at this length.
const LONGEST_SECS: f64 = 20.0;
/// Speech starts and ends this much wider than the detector heard it.
const EDGE_SECS: f64 = 0.15;
/// While a phrase goes on, what it says so far is recognised again this often.
const INTERIM_SECS: f64 = 1.5;
/// A pause this long after speech gives what the phrase says so far as a draft, before the pause that ends it.
const DRAFT_SECS: f64 = 0.3;
/// Under Auto, the language of the first speech is heard once it is this long (16 kHz samples), unless the phrase
/// ends sooner.
const HEAR_LANGUAGE_SAMPLES: usize = 2 * 16_000;

/// A phrase heard live: where it starts and ends in the recording, seconds, and what was said.
pub type Heard = (f64, f64, String);

/// A word of a phrase heard live: what it says, where it starts and ends in the recording, seconds.
pub type HeardWord = (String, f64, f64);

struct Live {
    lines: Vec<Heard>,
    /// The phrase being said: where it started, what it says so far, and the speech segments the streaming model
    /// closed (recording seconds), until a pause ends it.
    partial: Option<(f64, String, Vec<(f64, f64)>)>,
    /// What the phrase says so far once its speech paused for `DRAFT_SECS`, where it started, and how many drafts the
    /// conversation gave: an answer may be prepared on it before the phrase ends.
    draft: Option<(f64, String)>,
    drafts: u64,
    error: Option<String>,
    /// The person turned the microphone off for a while: what it hears is taken as silence, the session goes on.
    muted: bool,
    /// The places in `lines` of what the person typed: their own words, never the studio's voice heard back.
    typed: std::collections::HashSet<usize>,
    /// The places in `lines` the voice gate judged NOT the owner's voice (only when a gated conversation is armed).
    foreign: std::collections::HashSet<usize>,
    /// The places in `lines` heard while the studio's own phrase sounded and saying that phrase: its voice heard back.
    echo: std::collections::HashSet<usize>,
    /// The words of the lines whose recogniser timed them (text, start, end in the recording); a line without an entry
    /// has no word timings.
    words: std::collections::HashMap<usize, Vec<HeardWord>>,
    /// Seconds of the microphone the half-duplex took for the studio's own sound and held back.
    duplex_secs: f64,
    /// Why Smart Turn did not answer, the first time this conversation (each time goes to the log).
    turn_error: Option<String>,
    /// The moment the recording's second 0 was.
    zero: std::time::Instant,
    /// The recogniser that hears now, as the window names it, and the language asked of it.
    engine: String,
    lang: String,
    stop: Arc<LiveStop>,
    worker: Option<Worker>,
}

fn live() -> &'static Mutex<Option<Live>> {
    static L: OnceLock<Mutex<Option<Live>>> = OnceLock::new();
    L.get_or_init(|| Mutex::new(None))
}

fn with<R>(f: impl FnOnce(&mut Live) -> R) -> Option<R> {
    live().lock().unwrap_or_else(|p| p.into_inner()).as_mut().map(f)
}

fn publish_partial(stop: &Arc<LiveStop>, start: f64, text: String, segments: Vec<(f64, f64)>, draft: bool) {
    with(|l| {
        if !Arc::ptr_eq(stop, &l.stop) || stop.stopped.load(Ordering::Acquire) { return; }
        if draft {
            l.drafts += 1;
            l.draft = Some((start, text.clone()));
        }
        l.partial = Some((start, text, segments.into_iter().map(|(s, z)| (start + s, start + z)).collect()));
    });
}

/// Starts recognising the recording that has just started, in `lang`.
pub fn start(repo_root: &Path, models_root: &Path, lang: &str, engine: &str) -> Result<(), String> {
    start_with(repo_root, models_root, lang, || {
        if with(|_| ()).is_some() { return Err("busy".into()); }
        let choice = crate::app::recognition::choice_of(repo_root, models_root, lang, &t!("listen-live-name"), engine)?;
        if !crate::engines::vad::installed(models_root) {
            return Err(t!("listen-live-no-vad"));
        }
        let mut binding = Binding::default();
        binding.recognize(&choice, crate::engines::models::stage_backend(models_root, "asr_backend"));
        binding.activate(repo_root, models_root, lang, &LiveStop::default())?;
        Ok((binding, move |stop| run(repo_root, models_root, lang, stop)))
    })
}

type Started = Result<std::thread::JoinHandle<()>, String>;

fn start_with<F>(root: &Path, models: &Path, lang: &str, prepare: impl FnOnce() -> Result<(Binding, F), String>) -> Result<(), String>
where F: FnOnce(Arc<LiveStop>) -> Started {
    let snapshot = Sessions::pin_live(root, models).map_err(|e| e.to_string())?;
    let (binding, spawn) = prepare()?;
    let mut slot = live().lock().unwrap_or_else(|p| p.into_inner());
    if slot.is_some() || NATIVE.lock().map_err(|_| "live_poisoned")?.is_some() {
        return Err("busy".into());
    }
    let stop = Arc::new(LiveStop::default());
    let handle = spawn(stop.clone())?;
    let zero = std::time::Instant::now();
    let (to, from) = channel();
    let audio = Arc::new(Mutex::new(Audio::new(from, zero)));
    crate::voices::record::tap(Some(to));
    *slot = Some(Live {
        lines: Vec::new(),
        partial: None,
        draft: None,
        drafts: 0,
        error: None,
        muted: false,
        typed: Default::default(),
        foreign: Default::default(),
        echo: Default::default(),
        words: Default::default(), duplex_secs: 0.0, turn_error: None,
        zero,
        engine: binding.label.clone(),
        lang: lang.to_string(),
        stop,
        worker: Some(Worker { handle: Some(handle), snapshot, audio, binding, switching: false,
            in_phrase: false, pending: false, device_error: None,
            turn_stop: Arc::new(AtomicBool::new(false)),
            guard: crate::speech::floor_settings::guard(models),
            generation: next_generation(), active_turn: crate::speech::floor_settings::turn(models), reason: None }),
    });
    Ok(())
}

/// The recogniser of the running conversation is changed while the microphone goes on recording: the next phrase is
/// heard by `engine`, what was heard stays. Answers the new recogniser's name.
pub fn switch(repo_root: &Path, models_root: &Path, engine: &str) -> Result<String, String> {
    configure(repo_root, models_root, None, None, Some(engine), LiveProfile::default(), &[])
}

fn stage(row: &Value) -> Value {
    let mut stage = json!({"route_id":row["route_id"], "generation":row["generation"], "model":row["model"],
        "engine":row["engine"], "backend":row["planned_backend"], "reason":row["reason"]});
    if row["engine"] == "tinyasr" {
        for key in ["release_id", "requested_backend", "requested_device", "actual_device",
            "requestedTargetId", "plannedTargetId", "runningTargetId", "revision"] {
            stage[key] = row[key].clone();
        }
    }
    stage
}

pub(crate) fn validate_profile(root: &Path, models: &Path, lang: &str, profile: &LiveProfile,
    routes: &[Value]) -> Result<Option<AsrChoice>, String> {
    for task in profile.settings.keys() {
        let selected = match task.as_str() {
            "live" => profile.cleanup.as_deref(),
            "turn" => profile.turn.as_deref(),
            "asr" => profile.asr.as_deref(),
            _ => return Err("unsupported_stage".into()),
        };
        if matches!(selected, None | Some("default" | "timer")) { return Err("route_changed".into()); }
    }
    if let Some(id) = profile.cleanup.as_deref().filter(|id| *id != "default") {
        profile.handler(routes, id, "live")?;
    }
    if let Some(id) = profile.turn.as_deref().filter(|id| !matches!(*id, "default" | "timer")) {
        let (row, _, _) = profile.handler(routes, id, "turn")?;
        if row["engine"] == "audio.cpp" && row["model"] == acpp::SMART_TURN {
            let build = acpp::build_for(crate::engines::models::server_choice(models, "tts_backend"))?;
            if row["planned_backend"] != acpp::backend_key(build.backend()) {
                return Err("backend_conflict".into());
            }
            if !acpp::smart_turn_gguf(models).is_file() { return Err("artifact_missing".into()); }
        }
    }
    let Some(id) = profile.asr.as_deref() else { return Ok(None) };
    if let Some(row) = routes.iter().find(|row| row["route_id"] == id && row["engine"] == "tinyasr") {
        if !row["languages"].as_array().is_some_and(|languages| languages.iter().any(|l| l == lang)) {
            return Err("unsupported_language".into());
        }
    }
    let (row, snapshot, _) = if routes.iter().any(|r| r["route_id"] == id && r["engine"] == "tinyasr"
        && r["available"] == true) {
        let pinned = match with(|l| l.worker.as_ref().map(|w| w.snapshot.clone())).flatten() {
            Some(job) => job,
            None => Sessions::pin_live(root, models).map_err(|e| e.to_string())?,
        };
        if !pinned.belongs_to(root, models) { return Err("generation_changed".into()); }
        crate::engines::tinyasr::with_components(&pinned, || profile.handler(routes, id, "asr"))?
    } else {
        profile.handler(routes, id, "asr")?
    };
    if row["engine"] != "audio.cpp" || row["family"] != "gigaam_asr"
        || (row["profile_stage"] == "live" && row["profile_slug"] != "delta_giga_asr") {
        if lang != "auto" && row["languages"].as_array().is_some_and(|langs| !langs.iter().any(|l| l == lang)) {
            return Err("unsupported_language".into());
        }
        return Ok(None);
    }
    let model = acpp::SERVER_ASR.iter().find(|base| acpp::live_id(base).is_some_and(|m| row["model"] == m))
        .and_then(|base| crate::engines::recognition::model(base)).ok_or("unsupported_model")?;
    let device = crate::engines::models::server_choice(models, "asr_backend");
    if row["planned_backend"] != acpp::backend_key(acpp::build_for(device)?.backend()) {
        return Err("backend_conflict".into());
    }
    let choice = AsrChoice::Server { repo_root: root.into(), models_root: models.into(), choice: device,
            langid_choice: crate::engines::models::server_choice(models, "langid_backend"), model };
    if row["profile_slug"] == "delta_giga_asr" {
        crate::engines::asr::giga_language(model.id, lang)?;
        let settings = crate::engines::profiles::GigaSettings::new(&snapshot, &|| false)?;
        let job = match with(|l| l.worker.as_ref().map(|w| w.snapshot.clone())).flatten() {
            Some(job) => job,
            None => Sessions::pin_live(root, models).map_err(|e| e.to_string())?,
        };
        if !job.belongs_to(root, models) { return Err("generation_changed".into()); }
        acpp::giga_entry(&job, &settings)?;
    } else if !choice.knows(if lang == "auto" { "" } else { lang }) {
        return Err("unsupported_language".into());
    }
    Ok(Some(choice))
}

pub(crate) fn configure(root: &Path, models: &Path, pid: Option<&str>, expected: Option<u64>, engine: Option<&str>,
    profile: LiveProfile, routes: &[Value]) -> Result<String, String> {
    let (previous, generation, lang, mut binding, _barrier) = with(|l| {
        let worker = l.worker.as_ref()?;
        worker.handle.as_ref()?;
        if l.error.is_some() || !worker.snapshot.belongs_to(root, models) || l.stop.stopped.load(Ordering::Acquire)
            || pid.is_some_and(|p| super::recording().as_deref() != Some(p)) { return None; }
        Some((l.stop.clone(), worker.generation, l.lang.clone(), worker.binding.clone(), worker.snapshot.clone()))
    }).flatten().ok_or_else(|| t!("listen-live-not-running"))?;
    if expected.is_some_and(|v| v != generation) { return Err("generation_changed".into()); }
    let _change = Change::reserve(&previous, generation)?;
    if engine.is_some() && binding.asr_route.as_ref().is_some_and(|r| r["engine"] != "tinyasr")
        && binding.backend != crate::engines::models::stage_backend(models, "asr_backend") {
        return Err("backend_conflict".into());
    }
    let previous_giga = binding.giga_settings.clone();
    let previous_unified = binding.unified_settings.clone();
    let choice = validate_profile(root, models, &lang, &profile, routes)?;
    let open = |id: &str, task: &str| -> Result<_, String> {
        crate::engines::tinyasr::with_components(&_barrier, || {
            let (row, snapshot, plan) = profile.handler(routes, id, task)?;
            let cancelled = || previous.stopped.load(Ordering::Acquire)
                || !with(|l| l.worker.as_ref().is_some_and(|w| w.generation == generation)).unwrap_or(false);
            if cancelled() { return Err("generation_changed".into()); }
            let session = plan(&snapshot, &cancelled)?;
            let stage_session = StageSession { cancelled: Arc::new(AtomicBool::new(false)), session: Mutex::new(session) };
            Ok((stage(row), Some(Arc::new(stage_session)), snapshot))
        })
    };
    for (task, changed) in [("live", profile.cleanup.is_some()), ("turn", profile.turn.is_some()),
        ("asr", profile.asr.is_some() || engine.is_some())] {
        if changed { binding.settings.remove(task); }
    }
    binding.settings.extend(profile.settings.clone());
    if let Some(id) = profile.cleanup.as_deref() {
        if id == "default" {
            binding.cleanup = None;
            binding.cleanup_route = None;
        } else {
            let (route, session, _) = open(id, "live")?;
            binding.cleanup = session;
            binding.cleanup_route = Some(route);
        }
    }
    if let Some(input) = profile.input { binding.input = input; }
    if let Some(turn) = profile.turn.as_deref() {
        binding.detector = None;
        binding.turn_route = None;
        binding.turn_plan = None;
        binding.turn = match turn {
            "default" => None,
            "timer" => Some(Turn::Timer),
            id => {
                let (route, session, _) = open(id, "turn")?;
                if route["engine"] == "audio.cpp" && route["model"] == acpp::SMART_TURN
                    && !routes.iter().any(|row| row["route_id"] == id && row["profile_slug"] == "tcpp_turn") {
                    binding.turn_plan = Some(crate::engines::models::stage_binding(models, "tts_backend")
                        .map_err(|_| "invalid_selection")?);
                }
                binding.detector = session;
                binding.turn_route = Some(route);
                Some(Turn::SmartTurn)
            }
        };
    }
    let (route, recognizer) = match profile.asr.as_deref() {
        Some(id) => {
            let (route, session, snapshot) = open(id, "asr")?;
            binding.giga_settings = if routes.iter().any(|row|
                row["route_id"] == id && row["profile_slug"] == "delta_giga_asr") {
                Some(crate::engines::profiles::GigaSettings::new(&snapshot, &|| previous.switched())?)
            } else { None };
            binding.unified_settings = if routes.iter().any(|row|
                row["route_id"] == id && row["profile_slug"] == "tcpp_unified") {
                Some(crate::engines::profiles::UnifiedSettings::new(&snapshot, &|| previous.switched())?)
            } else { None };
            if choice.is_some() || binding.unified_settings.is_some() {
                binding.streamed_asr = session;
                (Some(route), None)
            } else {
                binding.streamed_asr = None;
                (Some(route), session)
            }
        }
        None => {
            if engine.is_some() { binding.streamed_asr = None; binding.giga_settings = None; binding.unified_settings = None; }
            (None, None)
        }
    };
    if engine.is_none() && route.as_ref().is_none_or(|r| recognizer.is_none() && binding.recognizer.is_none()
        && binding.giga_settings == previous_giga && binding.unified_settings == previous_unified
        && r["model"] == binding.model && r["engine"] == binding.engine
        && binding.asr_route.as_ref().is_none_or(|old| old == r)) {
        if route.is_some() { binding.asr_route = route; }
        if binding.devices.is_some() && (profile.turn.is_some() || profile.asr.is_some()) {
            binding.activate(root, models, &lang, &previous)?;
        }
        return with(|l| {
            if !Arc::ptr_eq(&previous, &l.stop) || previous.stopped.load(Ordering::Acquire) { return None; }
            let worker = l.worker.as_mut()?;
            if worker.generation != generation || l.error.is_some() { return None; }
            worker.binding.cancel_replaced(&binding);
            if profile.turn.is_some() {
                worker.turn_stop.store(true, Ordering::Release);
                worker.turn_stop = Arc::new(AtomicBool::new(false));
                worker.active_turn = binding.turn.unwrap_or_else(|| crate::speech::floor_settings::turn(models));
                worker.reason = None;
                l.turn_error = None;
            }
            let retired = std::mem::replace(&mut worker.binding, binding);
            worker.device_error = None;
            worker.generation = next_generation();
            Some((l.engine.clone(), retired))
        }).flatten().map(|(label, _)| label).ok_or_else(|| t!("listen-live-not-running"));
    }
    switch_with(root, models, |lang| {
        if !with(|l| Arc::ptr_eq(&previous, &l.stop) && l.worker.as_ref().is_some_and(|w| w.generation == generation)).unwrap_or(false) {
            return Err(t!("listen-live-not-running"));
        }
        let backend = crate::engines::models::stage_backend(models, "asr_backend");
        let choice = if binding.unified_settings.is_some() {
            binding.recognizer = None;
            binding.model = crate::engines::profiles::analysis::UNIFIED.into();
            binding.label = binding.model.clone();
            binding.engine = "audio.cpp";
            binding.backend = backend.into();
            None
        } else if let Some(session) = recognizer {
            let row = route.as_ref().ok_or("route_missing")?;
            binding.model = row["model"].as_str().ok_or("unsupported_model")?.into();
            binding.label = binding.model.clone();
            if row["engine"] == "tinyasr" {
                binding.engine = "tinyasr";
                binding.backend = row["planned_backend"].as_str().ok_or("backend_conflict")?.into();
            } else {
                binding.backend = backend.into();
            }
            binding.recognizer = Some(session);
            None
        } else {
            let choice = match choice {
                Some(choice) => choice,
                None => crate::app::recognition::choice_of(root, models, &lang, &t!("listen-live-name"), engine.ok_or("bad_engine")?)?,
            };
            binding.recognize(&choice, backend);
            Some(choice)
        };
        binding.asr_route = route;
        binding.choice = choice;
        binding.activate(root, models, &lang, &previous)?;
        Ok((binding, move |stop| run(root, models, &lang, stop)))
    })
}

fn next_generation() -> u64 {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    NEXT.fetch_add(1, Ordering::Relaxed)
}

fn switch_with<F>(root: &Path, models: &Path, prepare: impl FnOnce(String) -> Result<(Binding, F), String>) -> Result<String, String>
where F: FnOnce(Arc<LiveStop>) -> Started {
    let (previous, lang, generation, _snapshot) = with(|l| {
        let worker = l.worker.as_ref()?;
        worker.handle.as_ref()?;
        worker.snapshot.belongs_to(root, models).then(|| (l.stop.clone(), l.lang.clone(), worker.generation, worker.snapshot.clone()))
    }).flatten().ok_or_else(|| t!("listen-live-not-running"))?;
    let (binding, spawn) = prepare(lang)?;
    let stop = Arc::new(LiveStop::default());
    let mut spawn = Some(spawn);
    let (handle, ready) = with(|l| {
        if !Arc::ptr_eq(&previous, &l.stop) || previous.stopped.load(Ordering::Acquire) { return None; }
        let worker = l.worker.as_mut()?;
        if worker.generation != generation || l.error.is_some() { return None; }
        worker.handle.as_ref()?;
        // A prepared runtime can start parked before the old owner releases the tap.
        let ready = if binding.devices.is_some() {
            match spawn.take().unwrap()(stop.clone()) {
                Ok(handle) => Some(handle),
                Err(error) => return Some(Err(error)),
            }
        } else { None };
        let handle = worker.handle.take()?;
        worker.binding.cancel_replaced(&binding);
        worker.switching = true;
        worker.turn_stop.store(true, Ordering::Release);
        l.partial = None;
        l.draft = None;
        previous.stopped.store(true, Ordering::Release);
        JOINED.notify_all();
        Some(Ok((handle, ready)))
    }).flatten().ok_or_else(|| t!("listen-live-not-running"))??;
    let joined = handle.join();
    let mut slot = live().lock().unwrap_or_else(|p| p.into_inner());
    let l = slot.as_mut().filter(|l| Arc::ptr_eq(&previous, &l.stop)).ok_or_else(|| t!("listen-live-not-running"))?;
    JOINED.notify_all();
    if !previous.switched() {
        if joined.is_err() { l.error = Some(t!("listen-live-broke")); }
        l.worker = None;
        return Err(t!("listen-live-not-running"));
    }
    let restarted = joined.and_then(|_| std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| match ready {
        Some(handle) => Ok(handle),
        None => spawn.unwrap()(stop.clone()),
    })));
    let handle = match restarted.map_err(|_| t!("listen-live-broke")).and_then(|result| result) {
        Ok(handle) => handle,
        Err(error) => {
            crate::voices::record::tap(None);
            l.worker = None;
            return Err(error);
        }
    };
    l.stop = stop;
    l.partial = None;
    l.draft = None;
    l.error = None;
    l.engine = binding.label.clone();
    let worker = l.worker.as_mut().unwrap();
    worker.handle = Some(handle);
    worker.turn_stop = Arc::new(AtomicBool::new(false));
    worker.switching = false;
    worker.pending = false;
    worker.in_phrase = false;
    worker.device_error = None;
    if worker.binding.turn != binding.turn || worker.binding.turn_route != binding.turn_route {
        worker.active_turn = binding.turn.unwrap_or_else(|| crate::speech::floor_settings::turn(models));
        worker.reason = None;
        l.turn_error = None;
    }
    let retired = std::mem::replace(&mut worker.binding, binding);
    worker.generation = next_generation();
    let label = l.engine.clone();
    drop(slot);
    drop(retired);
    Ok(label)
}

/// The recogniser hearing the running conversation, and its language; None with no conversation.
pub fn engine() -> Option<(String, String)> {
    with(|l| (l.engine.clone(), l.lang.clone()))
}

/// Recognises what the recorder hears from now on, its phrases placed `at` seconds into the recording.
fn run(repo_root: &Path, models_root: &Path, lang: &str, stop: Arc<LiveStop>) -> Started {
    let repo_root = repo_root.to_path_buf();
    let models_root = models_root.to_path_buf();
    let lang = if lang == "auto" { String::new() } else { lang.to_string() };
    let worker = std::thread::Builder::new().spawn(move || {
        let audio = {
            let slot = live().lock().unwrap_or_else(|p| p.into_inner());
            let slot = JOINED.wait_while(slot, |slot| slot.as_ref().is_some_and(|l|
                !Arc::ptr_eq(&stop, &l.stop) && l.worker.as_ref().is_some_and(|w| w.switching)
            )).unwrap_or_else(|p| p.into_inner());
            let Some(l) = slot.as_ref().filter(|l| Arc::ptr_eq(&stop, &l.stop)) else { return };
            let Some(worker) = &l.worker else { return };
            worker.audio.clone()
        };
        let mut audio = audio.lock().unwrap_or_else(|p| p.into_inner());
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            loop {
                let devices = with(|l| l.worker.as_ref()?.binding.devices.clone()).flatten().ok_or("missing_contract")?;
                listen(&devices, &repo_root, &models_root, &lang, &mut audio, &stop, &crate::voices::record::rate, LiveDevices::speech)?;
                if stop.stopped.load(Ordering::Acquire) { return Ok(()); }
                if with(|l| l.worker.as_ref()?.binding.devices.as_ref().map(|d| Arc::ptr_eq(d, &devices))) != Some(Some(false)) {
                    return Err("disconnected".to_string());
                }
            }
        })).unwrap_or_else(|_| Err(t!("listen-live-broke")));
        if let Err(e) = result {
            if e == crate::jobs::CANCELLED && stop.stopped.load(Ordering::Acquire) { return; }
            tracing::error!("[ERROR] live recognition: {e}");
            let retired = with(|l| {
                if !Arc::ptr_eq(&l.stop, &stop) || stop.switched() { return None; }
                crate::voices::record::tap(None);
                l.error = Some(e);
                if l.worker.as_ref().is_some_and(|w| w.binding.engine == "tinyasr") {
                    l.partial = None;
                    l.draft = None;
                }
                l.worker.take()
            });
            JOINED.notify_all();
            drop(retired);
        }
    }).map_err(|e| e.to_string())?;
    Ok(worker)
}

use crate::app::component_sessions::devices::PhysicalLease;

struct LiveDevices {
    snapshot: JobSnapshot,
    key: Value,
    choice: Option<AsrChoice>,
    vad: HelperPlan,
    file: Option<ServerPlan>,
    stream: Option<ServerPlan>,
    tiny: Option<Arc<StageSession>>,
    turn: Option<ServerPlan>,
    mode: Turn,
    _physical: Option<PhysicalLease>,
}

impl LiveDevices {
    fn speech(&self, audio: &[f32], stop: &LiveStop) -> Result<Vec<(f64, f64)>, String> {
        let probs = self.vad.live_probabilities(audio, Some(stop))?;
        Ok(crate::engines::vad::speech(&probs, audio.len(), &crate::engines::vad::VadConfig::default()))
    }
}

fn same_pack_generation(selected: &str, current: &str) -> Result<(), String> {
    if selected != current { return Err("selection_changed".into()); }
    Ok(())
}

fn legacy_asr_reservation(backend: &str, server_choice: bool, unified: bool, target: Option<&str>) -> bool {
    backend != "cpu" && (server_choice || unified) && target.is_none()
}

impl Binding {
    fn activate(&mut self, root: &Path, models: &Path, lang: &str, stop: &LiveStop) -> Result<(), String> {
        let snapshot = Sessions::pin_live(root, models).map_err(|e| e.to_string())?;
        let key = snapshot.live_devices().map_err(|e| e.to_string())?;
        let mode = self.turn.unwrap_or_else(|| crate::speech::floor_settings::turn(models));
        let old = self.devices.as_deref();
        if old.is_some() && crate::speech::stream::Phrase::holds_devices(root, models) {
            return Err("busy".into());
        }
        let selection = crate::engines::models::try_load_selection(models).map_err(|_| "invalid_selection")?;
        let auto = self.giga_settings.is_none() && self.unified_settings.is_none() && matches!(lang, "" | "auto");
        let choice = self.choice.as_ref().map(|c| c.live_choice(&selection, &snapshot, auto)).transpose()?;
        let vad = HelperPlan::pinned(models, "vad", &dub_asr::recognition::VAD, snapshot.clone())?;
        let open = |id, backend: &str, previous: Option<&ServerPlan>, task: &str| -> Result<ServerPlan, String> {
            let build = acpp::build_for(backend)?;
            let plan = ServerPlan::new(root, models, build, id, snapshot.clone())?;
            if let Some(profile) = self.settings.get(task) { plan.check_profile(profile)?; }
            let route = if task == "turn" { &self.turn_route } else { &self.asr_route };
            if route.as_ref().is_some_and(|row| row["backend"] != acpp::backend_key(build.backend())) {
                return Err("backend_conflict".into());
            }
            let giga = if task == "asr" { self.giga_settings.as_ref() } else { None };
            let unified = if task == "asr" { self.unified_settings.as_ref() } else { None };
            plan.with_giga(giga)?.with_unified(unified)?.activate_live(stop, previous)
        };
        let mut file = None;
        let mut stream = None;
        let mut tiny = None;
        match &choice {
            None if self.unified_settings.is_some() => {
                let backend = crate::engines::models::backend(&selection, "asr_backend");
                stream = Some(open(crate::engines::profiles::analysis::UNIFIED_LIVE,
                    backend, old.and_then(|d| d.stream.as_ref()), "asr")?);
            }
            Some(AsrChoice::Server { choice, model, .. }) => {
                if let Some(id) = acpp::live_id(model.id) {
                    stream = Some(open(id, choice, old.and_then(|d| d.stream.as_ref()), "asr")?);
                }
                if stream.is_none() || auto {
                    file = Some(open(model.id, choice, old.and_then(|d| d.file.as_ref()), "asr")?);
                    if let (Some(stream), Some(file)) = (&stream, &file) {
                        if stream.key() != file.key() { return Err("backend_conflict".into()); }
                    }
                }
            }
            Some(AsrChoice::CrisperWhisper { choice, .. }) => {
                file = Some(open(acpp::CRISPERWHISPER, choice, old.and_then(|d| d.file.as_ref()), "asr")?);
            }
            Some(AsrChoice::TinyAsr(selected)) => {
                let current = snapshot.acquire(selected.unit()).map_err(|e| e.to_string())?;
                same_pack_generation(selected.generation(), current.generation())?;
                #[cfg(speech_profile = "tinyasr")]
                {
                    let cancelled = || stop.stopped.load(Ordering::Acquire) || stop.switched();
                    let session = crate::engines::profiles::choice_live(selected.clone(), &cancelled)?;
                    tiny = Some(Arc::new(StageSession { cancelled: Arc::new(AtomicBool::new(false)), session: Mutex::new(session) }));
                }
                #[cfg(not(speech_profile = "tinyasr"))]
                { let _ = selected; return Err("unsupported_model".into()); }
            }
            _ => {}
        }
        let turn = if mode == Turn::SmartTurn && (self.detector.is_none() || self.turn_plan.is_some())
            && acpp::smart_turn_gguf(models).is_file() {
            let backend = crate::engines::models::backend(&selection, "tts_backend");
            Some(open(acpp::SMART_TURN, backend, old.and_then(|d| d.turn.as_ref()), "turn")?)
        } else { None };
        let backend = crate::engines::models::stage_backend(models, "asr_backend");
        let server_choice = choice.as_ref().is_some_and(|c| !matches!(c, AsrChoice::TinyAsr(_)));
        let legacy = vad.uses_legacy_gpu()
            || (auto && server_choice && crate::engines::models::server_choice(models,"langid_backend") != "cpu")
            || legacy_asr_reservation(backend, server_choice, self.unified_settings.is_some(),
                stream.as_ref().or(file.as_ref()).and_then(ServerPlan::target));
        let physical = legacy.then(PhysicalLease::live).transpose().map_err(|e| e.to_string())?;
        if stop.stopped.load(Ordering::Acquire) { return Err(crate::jobs::CANCELLED.into()); }
        if snapshot.live_devices().map_err(|e| e.to_string())? != key { return Err("selection_changed".into()); }
        if old.is_some() && crate::speech::stream::Phrase::holds_devices(root, models) {
            return Err("busy".into());
        }
        if let Some(choice) = &choice {
            self.backend = backend.into();
            self.label = choice.label();
        }
        self.devices = Some(Arc::new(LiveDevices { snapshot, key, choice, vad, file, stream, tiny, turn, mode, _physical: physical }));
        Ok(())
    }
}

fn refresh(root: &Path, models: &Path, lang: &str, stop: &Arc<LiveStop>, mut binding: Binding)
    -> Result<bool, String> {
    let Some(current) = binding.devices.as_ref() else { return Err("missing_contract".into()) };
    let mode = binding.turn.unwrap_or_else(|| crate::speech::floor_settings::turn(models));
    let snapshot = Sessions::pin_live(root, models).map_err(|e| e.to_string())?;
    if snapshot.live_devices().map_err(|e| e.to_string())? == current.key && mode == current.mode {
        return Ok(false);
    }
    binding.activate(root, models, lang, stop)?;
    let retired = with(|l| {
        let worker = l.worker.as_mut()?;
        if worker.pending || !Arc::ptr_eq(&l.stop, stop) || stop.stopped.load(Ordering::Acquire) { return None; }
        l.engine = binding.label.clone();
        worker.active_turn = mode;
        worker.reason = None;
        l.turn_error = None;
        worker.generation = next_generation();
        Some(std::mem::replace(&mut worker.binding, binding))
    }).flatten();
    Ok(retired.is_some())
}

/// A piece of the microphone as recognition takes it: silence while the person has it muted.
fn heard_as(mut chunk: Vec<f32>) -> Vec<f32> {
    if with(|l| l.muted).unwrap_or(false) {
        chunk.fill(0.0);
    }
    chunk
}

/// While the studio speaks, the microphone is heard only when it is louder than the studio's own sound coming back
/// could be: this far under the sound sent to the window before the echo is measured, and at most this far once it is.
pub const DUPLEX_DB: f32 = -18.0;
/// The studio's sound comes back from the room this long after it was played.
pub const DUPLEX_TAIL: Duration = Duration::from_millis(200);
/// Once the person is heard over the studio, the microphone stays open this long, so their quieter sounds between
/// louder ones are not cut out of the phrase.
pub const DUPLEX_HOLD: Duration = Duration::from_millis(400);

/// The half-duplex of a conversation: whether the microphone is heard while the studio speaks. It measures how loud
/// the studio's voice comes back against the sound sent (`echo_db`) from the pieces it holds back, so the window's
/// volume, the room and the microphone's gain are in it.
#[derive(Default)]
pub struct Duplex {
    open_until: Option<std::time::Instant>,
    echo_db: Option<f32>,
}

impl Duplex {
    /// Whether a piece of the microphone as loud as `mic` (RMS) is the person, the studio's sound being `playback`
    /// (RMS, None: silent) then. The person is heard `ECHO_MARGIN_DB` over the echo measured, never needing more than
    /// `DUPLEX_DB`, which is also where it starts before it has heard the room.
    pub fn passes(&mut self, mic: f32, playback: Option<f32>, now: std::time::Instant) -> bool {
        let Some(p) = playback.filter(|p| *p > 0.0) else {
            return true;
        };
        let ratio = 20.0 * (mic.max(1e-9) / p).log10();
        let threshold = self.echo_db.map_or(DUPLEX_DB, |e| (e + ECHO_MARGIN_DB).min(DUPLEX_DB));
        if ratio >= threshold {
            self.open_until = Some(now + DUPLEX_HOLD);
            return true;
        }
        let open = self.open_until.is_some_and(|u| now < u);
        if !open && mic > 0.0 {
            self.echo_db = Some(self.echo_db.map_or(ratio, |e| e + ECHO_LEARN * (ratio - e)));
        }
        open
    }
}

/// The person is heard this much over the studio's voice coming back, which spreads around its measured level.
pub const ECHO_MARGIN_DB: f32 = 12.0;
/// How fast the measured echo follows each piece held back.
const ECHO_LEARN: f32 = 0.1;

/// A piece of the microphone the half-duplex took for the studio's own sound: heard as silence, and counted.
fn held_back(mut chunk: Vec<f32>, sr: u32) -> Vec<f32> {
    let secs = chunk.len() as f64 / sr.max(1) as f64;
    with(|l| l.duplex_secs += secs);
    chunk.fill(0.0);
    chunk
}

/// The microphone's pieces as the half-duplex hears them, on the recording's clock, and where in the recording
/// (seconds) it held pieces back.
struct Intake {
    duplex: Duplex,
    held: Vec<(f64, f64)>,
    zero: std::time::Instant,
    at: f64,
    taken: usize,
}

impl Intake {
    /// The microphone from its sample taken at `zero`, `at` seconds into the recording.
    fn new(zero: std::time::Instant, at: f64) -> Self {
        Intake { duplex: Duplex::default(), held: Vec::new(), zero, at, taken: 0 }
    }

    /// `chunk` as heard: the studio's own sound coming back held back when `guarded`. The piece is placed on the
    /// recording's clock by the samples taken before it, not by when the loop gets to it: the pieces pile up while the
    /// loop recognises a phrase.
    fn take(&mut self, chunk: Vec<f32>, sr: u32, guarded: bool) -> Vec<f32> {
        let sr = sr.max(1);
        let from = self.taken as f64 / sr as f64;
        self.taken += chunk.len();
        let to = self.taken as f64 / sr as f64;
        // a muted microphone is silence already: nothing of the studio's is held back in it
        if !guarded || chunk.iter().all(|s| *s == 0.0) {
            return chunk;
        }
        let (began, ended) = (self.zero + Duration::from_secs_f64(from), self.zero + Duration::from_secs_f64(to));
        let playback = crate::speech::playback_level(began, ended, DUPLEX_TAIL);
        if self.duplex.passes(crate::speech::rms(&chunk), playback, ended) {
            return chunk;
        }
        let (a, z) = (self.at + from, self.at + to);
        match self.held.last_mut() {
            Some(last) if (last.1 - a).abs() < 1e-9 => last.1 = z,
            _ => self.held.push((a, z)),
        }
        held_back(chunk, sr)
    }

    /// The samples of 16 kHz `audio` starting `start` seconds into the recording that were heard, not held back.
    fn heard_part(&self, audio: &[f32], start: f64) -> Vec<f32> {
        let end = start + audio.len() as f64 / 16_000.0;
        let spans: Vec<(usize, usize)> = self
            .held
            .iter()
            .filter(|(a, z)| *z > start && *a < end)
            .map(|(a, z)| ((((a - start) * 16_000.0).round().max(0.0)) as usize, (((z - start) * 16_000.0).round() as usize).min(audio.len())))
            .collect();
        audio.iter().enumerate().filter(|(i, _)| !spans.iter().any(|(a, z)| i >= a && i < z)).map(|(_, s)| *s).collect()
    }

    /// Forgets what was held back before `secs` of the recording: those samples are recognised already.
    fn forget_before(&mut self, secs: f64) {
        self.held.retain(|(_, z)| *z > secs);
    }
}

/// After the pause that ends a phrase, Smart Turn may still hear it unfinished; it is then given this much more silence
/// before it is ended anyway.
const TURN_EXTRA_SECS: f64 = 0.8;
/// The seconds before a phrase's end Smart Turn hears.
const TURN_HEARS_SECS: f64 = 8.0;
/// Smart Turn's probability over which a phrase is finished.
#[cfg(test)]
const TURN_THRESHOLD: f64 = 0.5;

/// Whether a phrase that paused is ended, by Smart Turn when it is chosen: asked once for each end of speech, the
/// answer kept until the person speaks again.
#[derive(Default)]
struct TurnEnd {
    asked: Option<(f64, bool)>,
}

impl TurnEnd {
    /// The phrase whose speech ends at `last` (seconds of the audio held, `secs` long) paused for at least the pause that
    /// ends a phrase: whether it ends now. `ask` hears it (finished or not); its failure ends the phrase by the pause and
    /// is answered in `failed`.
    fn ends(&mut self, secs: f64, last: f64, ask: impl FnOnce() -> Result<bool, String>, stop: &AtomicBool, failed: &mut Option<String>) -> bool {
        if secs - last >= PAUSE_SECS + TURN_EXTRA_SECS {
            return true;
        }
        if let Some(finished) = self.asked.filter(|(at, _)| (*at - last).abs() < 1e-6).map(|(_, finished)| finished) {
            return finished;
        }
        let finished = match ask() {
            Ok(finished) => finished,
            Err(e) => {
                if e != crate::jobs::CANCELLED && !stop.load(Ordering::Relaxed) {
                    *failed = Some(e);
                }
                true
            }
        };
        self.asked = Some((last, finished));
        finished
    }
}

/// Whether the running session's microphone is muted; None with no session.
pub fn muted() -> Option<bool> {
    with(|l| l.muted).or_else(|| NATIVE.lock().unwrap_or_else(|p| p.into_inner()).as_ref().map(|n| n.session.muted()))
}

/// Mutes or unmutes the microphone of the running session.
pub fn mute(muted: bool) -> Result<(), String> {
    with(|l| l.muted = muted).or_else(|| {
        NATIVE.lock().unwrap_or_else(|p| p.into_inner()).as_ref().map(|n| n.session.mute(muted))
    }).ok_or_else(|| t!("listen-live-not-running"))
}

/// A line the person typed instead of saying it, put after what was heard last.
pub fn type_line(text: &str) -> Result<(), String> {
    with(|l| {
        let at = l.lines.last().map(|line| line.1).unwrap_or(0.0);
        l.typed.insert(l.lines.len());
        l.lines.push((at, at, text.to_string()));
    })
    .ok_or_else(|| t!("listen-live-not-running"))
}

/// What live recognition has heard so far, and why it stopped when it did; the lines without their word timings,
/// which the conversation's turns are polled for many times a second.
pub fn state() -> Value {
    state_of(false)
}

/// `state` with each line's word timings.
pub fn state_with_words() -> Value {
    state_of(true)
}

pub(crate) fn active_profile() -> Value {
    with(|l| profile_state(l)).flatten().unwrap_or(Value::Null)
}

fn profile_state(l: &Live) -> Option<Value> {
    let worker = l.worker.as_ref()?;
    let b = &worker.binding;
    let asr_target = b.devices.as_ref().and_then(|d| d.stream.as_ref().or(d.file.as_ref())).and_then(ServerPlan::target);
    let turn_target = b.devices.as_ref().and_then(|d| d.turn.as_ref()).and_then(ServerPlan::target);
    let asr = b.asr_route.clone().unwrap_or_else(|| json!({"engine": b.engine, "model": b.model,
        "route_id": null, "generation": null, "reason": "builtin", "backend": b.backend}));
    let input_id = if b.input == LiveInput::HalfDuplex || worker.guard != Guard::Text { "half_duplex" } else { "text" };
    Some(json!({"generation":worker.generation, "lang":l.lang, "input":b.input, "input_id":input_id, "asr":asr,
        "pending":worker.pending || worker.device_error.is_some(), "device_error":worker.device_error,
        "asr_target":asr_target, "turn_target":turn_target,
        "tts":null, "tts_reason":"missing_contract",
        "cleanup":b.cleanup_route, "settings":b.settings,
        "turn_selection": b.turn.map(|turn| turn.as_str()),
        "label":b.label, "turn":worker.active_turn.as_str(), "turn_route":b.turn_route, "reason":worker.reason}))
}

fn state_of(words: bool) -> Value {
    match live().lock().unwrap_or_else(|p| p.into_inner()).as_ref() {
        Some(l) => json!({
            "running": l.error.is_none() && (!l.stop.stopped.load(Ordering::Relaxed)
                || (l.stop.switched() && l.worker.as_ref().is_some_and(|w| w.switching))),
            "live_profile": profile_state(l),
            "lines": l.lines.iter().enumerate().map(|(n, (a, z, text))| {
                let mut line = json!({ "start": a, "end": z, "text": text, "typed": l.typed.contains(&n), "owner": !l.foreign.contains(&n), "echo": l.echo.contains(&n), "words_source": if l.typed.contains(&n) { "typed" } else if l.words.contains_key(&n) { "asr" } else { "none" } });
                if words {
                    line["words"] = json!(l.words.get(&n).map(|ws| ws.iter().map(|(w, a, z)| json!({ "text": w, "start": a, "end": z })).collect::<Vec<_>>()));
                }
                line
            }).collect::<Vec<_>>(),
            "partial": l.partial.as_ref().map(|(a, text, segs)| json!({ "start": a, "text": text, "segments": segs.iter().map(|(s, z)| json!({ "start": s, "end": z })).collect::<Vec<_>>() })),
            "draft": l.draft.as_ref().map(|(a, text)| json!({ "start": a, "text": text, "n": l.drafts })),
            "error": l.error,
            "muted": l.muted,
            "duplex_secs": (l.duplex_secs * 10.0).round() / 10.0,
            "turn_error": l.turn_error,
        }),
        None => json!({ "running": false, "lines": [], "partial": null, "draft": null, "error": null, "muted": false }),
    }
}

/// The moment `secs` of the running recording was heard; None with no conversation.
pub fn heard_at(secs: f64) -> Option<std::time::Instant> {
    with(|l| l.zero + Duration::from_secs_f64(secs.max(0.0)))
}

/// The second of the running recording `at` was (before its start: below 0); None with no conversation.
pub fn recording_secs(at: std::time::Instant) -> Option<f64> {
    with(|l| match at.checked_duration_since(l.zero) {
        Some(after) => after.as_secs_f64(),
        None => -l.zero.duration_since(at).as_secs_f64(),
    })
}

/// Serialises the tests that put a conversation of their own into the one live slot.
#[cfg(test)]
pub static TEST_SLOT: Mutex<()> = Mutex::new(());

/// A conversation that heard `lines` (start, end, text, typed, the owner's voice), its second 0 being `zero`, for tests.
#[cfg(test)]
pub fn conversation_for_test(zero: std::time::Instant, lines: &[(f64, f64, &str, bool, bool)]) {
    let mut l = Live { lines: Vec::new(), partial: None, draft: None, drafts: 0, error: None, muted: false, typed: Default::default(), foreign: Default::default(), echo: Default::default(), words: Default::default(), duplex_secs: 0.0, turn_error: None, zero, engine: String::new(), lang: "ru".into(), stop: Arc::new(LiveStop::default()), worker: None };
    for (n, (a, z, text, typed, owner)) in lines.iter().enumerate() {
        if *typed {
            l.typed.insert(n);
        } else if crate::speech::is_echo(text, zero + Duration::from_secs_f64(*a), zero + Duration::from_secs_f64(*z)) {
            l.echo.insert(n);
        }
        if !*owner {
            l.foreign.insert(n);
        }
        l.lines.push((*a, *z, text.to_string()));
    }
    *live().lock().unwrap_or_else(|p| p.into_inner()) = Some(l);
}

/// The word timings of the running conversation's line `n` (from 0), for tests.
#[cfg(test)]
pub fn words_for_test(n: usize, words: &[(&str, f64, f64)]) {
    with(|l| l.words.insert(n, words.iter().map(|(w, a, z)| (w.to_string(), *a, *z)).collect()));
}

#[cfg(test)]
pub fn end_for_test() {
    *live().lock().unwrap_or_else(|p| p.into_inner()) = None;
}

pub fn finish() -> Result<Vec<Heard>, String> {
    let mut slot = live().lock().unwrap_or_else(|p| p.into_inner());
    let native = NATIVE.lock().unwrap_or_else(|p| p.into_inner()).take();
    if let Some(mut native) = native {
        native.detach();
        native.session.cancel();
        return Ok(Vec::new());
    }
    let Some(l) = slot.as_mut() else { return Ok(Vec::new()) };
    if l.stop.stopped.load(Ordering::Acquire) && !l.stop.switched() {
        return Ok(Vec::new());
    }
    let stop = l.stop.clone();
    stop.finish();
    JOINED.notify_all();
    if let Some(worker) = &l.worker { worker.turn_stop.store(true, Ordering::Release); }
    crate::voices::record::tap(None);
    // A switch may already own the join. It hands the transcript back instead of restarting.
    let handle = l.worker.as_mut().and_then(|worker| worker.handle.take());
    let joined = if let Some(handle) = handle {
        drop(slot);
        let joined = handle.join().is_ok();
        slot = live().lock().unwrap_or_else(|p| p.into_inner());
        joined
    } else {
        slot = JOINED.wait_while(slot, |slot| slot.as_ref().is_some_and(|l|
            Arc::ptr_eq(&stop, &l.stop) && l.worker.is_some()
        )).unwrap_or_else(|p| p.into_inner());
        true
    };
    if !slot.as_ref().is_some_and(|l| Arc::ptr_eq(&stop, &l.stop)) {
        return Ok(Vec::new());
    }
    let l = slot.take().unwrap();
    drop(slot);
    match (joined, l.error) {
        (false, _) => Err(t!("listen-live-broke")),
        (true, Some(e)) => Err(e),
        (true, None) => Ok(l.lines),
    }
}

/// One server request per phrase, from the first sample through the final flush.
enum PhraseStream {
    Profile(Arc<StageSession>, String, Arc<LiveStop>),
    TinyAsr(Arc<StageSession>, String, Arc<LiveStop>),
    Server(ServerStream<ServerRequests>),
}

fn open_live_request<T>(
    key: &str, stop: &LiveStop, open: impl FnOnce(&MutexGuard<'_, ()>) -> Result<T, String>,
) -> Result<(T, MutexGuard<'static, ()>), String> {
    let guard = crate::engines::asr::recognition_gate(key, Some(stop))?;
    Ok((open(&guard)?, guard))
}

type StreamText = (String, Vec<(f64, f64)>);

trait LiveRequests {
    type Server;
    type Request;

    fn key(&self) -> &str;
    fn resolve(&self, held: &MutexGuard<'_, ()>, stop: &LiveStop) -> Result<Arc<Self::Server>, String>;
    fn open(&self, server: &Arc<Self::Server>) -> Result<Self::Request, String>;
    fn feed(&self, live: &mut Self::Request, pcm: &[f32]) -> Result<StreamText, String>;
    fn finish(&self, live: Self::Request) -> Result<acpp_server::Transcript, String>;
    fn defer_unload(&self, server: Arc<Self::Server>);
}

struct ServerRequests {
    plan: ServerPlan,
    model: &'static str,
    lang: String,
}

impl LiveRequests for ServerRequests {
    type Server = acpp_server::Server;
    type Request = acpp_server::LiveAsr;

    fn key(&self) -> &str {
        self.plan.key()
    }

    fn resolve(&self, held: &MutexGuard<'_, ()>, stop: &LiveStop) -> Result<Arc<Self::Server>, String> {
        self.plan.resolve_stream(held, stop)
    }

    fn open(&self, server: &Arc<Self::Server>) -> Result<Self::Request, String> {
        if let Some((session, stop, job, settings)) = with(|l| {
            let worker = l.worker.as_ref()?;
            Some((worker.binding.streamed_asr.clone()?, l.stop.clone(), worker.binding.devices.as_ref()?.snapshot.clone(),
                worker.binding.giga_settings.clone()))
        }).flatten() {
            if let Some(settings) = settings {
                let expected = acpp::giga_entry(&job, &settings)?;
                if !server.config().models.contains(&expected) { return Err("generation_changed".into()); }
            }
            return match session.process(LiveFrame::OpenAsr {
                server: server.clone(), model: self.model, lang: self.lang.clone(), job,
            }, &stop)? {
                LiveResult::Opened(request) => request,
                _ => Err("invalid_frame".into()),
            };
        }
        server.live_asr(self.model, &self.lang, None).map_err(|e| acpp::localize(&e))
    }

    fn feed(&self, live: &mut Self::Request, pcm: &[f32]) -> Result<StreamText, String> {
        live.feed(pcm).map(|h| (h.text, h.segments)).map_err(|e| acpp::localize(&e))
    }

    fn finish(&self, live: Self::Request) -> Result<acpp_server::Transcript, String> {
        live.finish_details().map_err(|e| acpp::localize(&e))
    }

    fn defer_unload(&self, server: Arc<Self::Server>) {
        // The plan owns the unload, including when the next turn reuses it.
        drop(server);
    }
}

struct ServerStream<R: LiveRequests> {
    requests: R,
    // The request drops before its gate, including on a feed error.
    active: Option<(R::Request, MutexGuard<'static, ()>)>,
    last: Option<Arc<R::Server>>,
}

impl<R: LiveRequests> ServerStream<R> {
    fn new(requests: R, auto: bool, stop: &LiveStop) -> Result<Self, String> {
        // Auto opens at the first feed, possibly during the single nonblocking flush on finish.
        if !auto {
            let held = crate::engines::asr::recognition_gate(requests.key(), Some(stop))?;
            requests.resolve(&held, stop)?;
        }
        Ok(Self { requests, active: None, last: None })
    }

    fn feed(&mut self, pcm: &[f32], stop: &LiveStop) -> Result<StreamText, String> {
        let mut active = match self.active.take() {
            Some(active) => active,
            None => open_live_request(self.requests.key(), stop, |held| {
                let server = self.requests.resolve(held, stop)?;
                if stop.switched() {
                    return Err(crate::jobs::CANCELLED.to_string());
                }
                self.last = Some(server.clone());
                self.requests.open(&server)
            })?,
        };
        let heard = self.requests.feed(&mut active.0, pcm)?;
        self.active = Some(active);
        Ok(heard)
    }

    fn finish(&mut self) -> Result<acpp_server::Transcript, String> {
        match self.active.take() {
            Some((live, _held)) => self.requests.finish(live),
            None => Ok(Default::default()),
        }
    }
}

impl<R: LiveRequests> Drop for ServerStream<R> {
    fn drop(&mut self) {
        drop(self.active.take());
        if let Some(server) = self.last.take() {
            self.requests.defer_unload(server);
        }
    }
}

fn server_phrase(result: acpp_server::Transcript, offset: f64, start: usize, cut: usize, sent: usize)
    -> Result<(Heard, Vec<HeardWord>), String>
{
    timed_phrase(result.text, result.words.into_iter().map(|w| (w.text, w.start, w.end)), offset, start, cut, sent)
}

fn timed_phrase(text: String, timed: impl IntoIterator<Item = HeardWord>, offset: f64, start: usize, cut: usize, sent: usize)
    -> Result<(Heard, Vec<HeardWord>), String>
{
    if !offset.is_finite() || offset < 0.0 || start >= cut || cut > sent {
        return Err("invalid_timestamps".into());
    }
    let at = offset + start as f64 / 16_000.0;
    let duration = (cut - start) as f64 / 16_000.0;
    let request = (sent - start) as f64 / 16_000.0;
    let mut words = Vec::new();
    let mut previous_start = 0.0;
    let mut cut_words = false;
    for (word, a, z) in timed {
        if !a.is_finite() || !z.is_finite() || a < previous_start ||
            z <= a || z > request || word.trim().is_empty() {
            return Err("invalid_timestamps".into());
        }
        previous_start = a;
        // A late VAD cut can return already streamed samples to the next phrase.
        if z <= duration {
            words.push((word, at + a, at + z));
        } else {
            cut_words = true;
        }
    }
    let text = if cut_words {
        dub_asr::join_text(words.iter().map(|word| word.0.as_str()))
    } else {
        text
    };
    Ok(((at, at + duration, text), words))
}

fn publish_line(stop: &Arc<LiveStop>, line: Heard, words: Vec<HeardWord>, owner: Option<bool>) -> bool {
    with(|l| {
        if !Arc::ptr_eq(stop, &l.stop) || stop.switched() { return false; }
        let n = l.lines.len();
        let (from, to) = (l.zero + Duration::from_secs_f64(line.0.max(0.0)), l.zero + Duration::from_secs_f64(line.1.max(0.0)));
        if crate::speech::is_echo(&line.2, from, to) {
            l.echo.insert(n);
        }
        if !words.is_empty() {
            l.words.insert(n, words);
        }
        l.lines.push(line);
        if owner == Some(false) {
            l.foreign.insert(n);
        }
        true
    }) == Some(true)
}

impl PhraseStream {
    fn held_backend(&self) -> Option<acpp_server::Backend> {
        match self {
            PhraseStream::Server(stream) if stream.active.is_some() => stream.last.as_ref().map(|s| s.config().backend),
            _ => None,
        }
    }

    /// Gives the phrase's next samples (16 kHz); answers what it says so far and the speech segments closed so far
    /// (seconds from the start of the phrase).
    fn feed(&mut self, pcm: &[f32], stop: &LiveStop) -> Result<StreamText, String> {
        let drain = matches!(self, PhraseStream::TinyAsr(..));
        match self {
            PhraseStream::Profile(session, lang, _) | PhraseStream::TinyAsr(session, lang, _) => {
                let mut text = (String::new(), Vec::new());
                for frame in pcm.chunks(16_000) {
                    if !frame.iter().all(|x| x.is_finite()) { return Err("invalid_frame".into()); }
                    match session.process_frame(LiveFrame::Recognize { pcm16k: frame.to_vec(), lang: lang.clone() }, stop, drain)? {
                        LiveResult::Text(part, spans) if spans.iter().all(|&(a, z)| a >= 0.0 && a <= z && z.is_finite()) =>
                            text = (part, spans),
                        _ => return Err("invalid_frame".into()),
                    }
                }
                Ok(text)
            }
            PhraseStream::Server(stream) => stream.feed(pcm, stop),
        }
    }

    fn finish(&mut self) -> Result<String, String> {
        Ok(self.finish_details()?.text)
    }

    fn finish_details(&mut self) -> Result<acpp_server::Transcript, String> {
        match self {
            PhraseStream::Profile(session, _, stop) | PhraseStream::TinyAsr(session, _, stop) => match session.process(LiveFrame::Flush, stop)? {
                LiveResult::Text(text, _) => Ok(acpp_server::Transcript { text, ..Default::default() }),
                LiveResult::TimedText(text, _) => Ok(acpp_server::Transcript { text, ..Default::default() }),
                _ => Err("invalid_frame".into()),
            },
            PhraseStream::Server(stream) => stream.finish(),
        }
    }
}

fn tiny_stream(session: Option<&Arc<StageSession>>, language: &str, stop: &Arc<LiveStop>) -> Result<PhraseStream, String> {
    let session = session.cloned().ok_or("missing_contract")?;
    if language.is_empty() || language == "auto" { return Err("unsupported_language".into()); }
    Ok(PhraseStream::TinyAsr(session, language.to_owned(), stop.clone()))
}

fn listen(
    devices: &Arc<LiveDevices>,
    repo_root: &Path,
    models_root: &Path, lang: &str, buffer: &mut Audio, stop: &Arc<LiveStop>, rate: &dyn Fn() -> u32,
    speech: impl Fn(&LiveDevices, &[f32], &LiveStop) -> Result<Vec<(f64, f64)>, String>) -> Result<(), String> {
    let choice = devices.choice.as_ref();
    let label = match choice {
        Some(choice) => choice.label(),
        None => with(|l| l.engine.clone()).ok_or("unavailable")?,
    };
    let lang = if lang == "auto" { "" } else { lang };
    let streaming = match choice {
        Some(AsrChoice::Server { models_root, langid_choice, model, .. }) =>
            acpp::live_id(model.id).map(|id| (models_root, *langid_choice, *model, id)),
        _ => None,
    };
    let open_stream = |told: &str| -> Result<PhraseStream, String> {
        let (_, _, model, id) = streaming.ok_or("unsupported_model")?;
        let plan = devices.stream.clone().ok_or("missing_contract")?;
        if plan.id != id { return Err("selection_changed".into()); }
        let requests = ServerRequests {
            plan,
            model: id,
            lang: match model.id {
                acpp::NEMOTRON | acpp::GIGAAM_MULTILINGUAL => told.to_string(),
                _ => String::new(),
            },
        };
        ServerStream::new(requests, lang.is_empty(), stop).map(PhraseStream::Server)
    };
    // under Auto the stream opens once the language of the first speech is heard (Nemotron told none loses its first
    // word); until then nothing is shown of the phrase
    let giga_profile = devices.stream.as_ref().is_some_and(ServerPlan::has_giga_profile);
    let mut first_words_ms = None;
    let mut finished = false;
    let mut stream = match &streaming {
        _ if matches!(choice, Some(AsrChoice::TinyAsr(_))) => {
            let Some(AsrChoice::TinyAsr(selected)) = choice else { return Err("missing_contract".into()) };
            Some(tiny_stream(devices.tiny.as_ref(), selected.language(), stop)?)
        }
        _ if choice.is_none() && devices.stream.as_ref().is_some_and(|p|
            p.id == crate::engines::profiles::analysis::UNIFIED_LIVE) => {
            let plan = devices.stream.clone().ok_or("missing_contract")?;
            let requests = ServerRequests { model: plan.id, plan, lang: lang.to_owned() };
            Some(PhraseStream::Server(ServerStream::new(requests, lang.is_empty(), stop)?))
        }
        _ if choice.is_none() => {
            let (session, tiny) = with(|l| {
                let binding = &l.worker.as_ref()?.binding;
                Some((binding.recognizer.clone()?, binding.asr_route.as_ref().is_some_and(|r| r["engine"] == "tinyasr")))
            }).flatten().ok_or("missing_contract")?;
            Some(if tiny { PhraseStream::TinyAsr(session, lang.into(), stop.clone()) }
                else { PhraseStream::Profile(session, lang.into(), stop.clone()) })
        }
        Some((_, _, model, _)) if giga_profile || !lang.is_empty() || !dub_asr::recognition::told_the_language(model) => Some(open_stream(lang)?),
        _ => None,
    };
    let tiny = matches!(stream, Some(PhraseStream::TinyAsr(..)));
    // samples of `audio` the stream already has
    let mut streamed = 0usize;
    let mut server_start = None;
    let mut asr = choice.filter(|c| !matches!(c, AsrChoice::TinyAsr(_)) && !giga_profile && (devices.stream.is_none() || lang.is_empty())).map(|choice|
        crate::engines::asr::build_engine_live(choice, stop.clone(), devices.snapshot.clone(),
            devices.file.clone(), lang.is_empty())).transpose()?;
    let Audio { from, pending, guarded, awaiting_cleanup, delay, intake, offset: position, drafted } = buffer;
    let mut offset = *position;
    let mut ended = false;
    let mut interim_at = 0.0f64;
    // A file recogniser needs a WAV; a streaming model never does, and its folder is made only
    // when Auto hears the language of the first speech too late for the stream
    let work = std::cell::RefCell::new(None::<tempfile::TempDir>);
    let mut hear = |piece: &[f32]| -> Result<(String, Vec<HeardWord>), String> {
        if work.borrow().is_none() {
            *work.borrow_mut() = Some(tempfile::Builder::new().prefix("live-").tempdir().map_err(|e| e.to_string())?);
        }
        let wav = work.borrow().as_ref().unwrap().path().join("utterance.wav");
        let spec = hound::WavSpec { channels: 1, sample_rate: 16_000, bits_per_sample: 16, sample_format: hound::SampleFormat::Int };
        let mut w = hound::WavWriter::create(&wav, spec).map_err(|e| e.to_string())?;
        for s in piece {
            w.write_sample((s.clamp(-1.0, 1.0) * i16::MAX as f32) as i16).map_err(|e| e.to_string())?;
        }
        w.finalize().map_err(|e| e.to_string())?;
        let heard = asr.as_mut().ok_or("missing_contract")?.transcribe(&wav, if lang.is_empty() { "auto" } else { lang }).map_err(|e| match e {
            dub_asr::AsrError::Parakeet(reason) if reason == crate::jobs::CANCELLED => reason,
            other => other.localize(),
        })?;
        // Parakeet times words in 80 ms frames: the last one may end up to a frame past the audio it was given
        let long = piece.len() as f64 / 16_000.0;
        let words: Vec<HeardWord> = heard.iter().flat_map(|s| s.words.iter()).map(|w| (w.word.trim().to_string(), w.start.min(long), w.end.min(long))).filter(|w| !w.0.is_empty()).collect();
        Ok((dub_asr::join_text(heard.iter().map(|s| s.text.as_str())), words))
    };
    let intake = std::cell::RefCell::new(intake);
    // the guard is read again now and then, so a change in the settings reaches a conversation under way
    let mut guard: Option<(std::time::Instant, crate::speech::floor_settings::Guard)> = None;
    let mut take = |chunk: Vec<f32>| -> Vec<f32> {
        let now = std::time::Instant::now();
        let mode = match guard {
            Some((at, g)) if now.duration_since(at) < Duration::from_secs(1) => g,
            before => {
                let g = crate::speech::floor_settings::guard(models_root);
                // the owner's-voice half of the guard follows a change of it as the half-duplex does
                if before.is_some_and(|(_, was)| was != g) && crate::voice_gate::live() {
                    crate::voice_gate::arm_live(models_root, g == crate::speech::floor_settings::Guard::Gate);
                }
                guard = Some((now, g));
                with(|l| {
                    if let Some(worker) = l.worker.as_mut() { worker.guard = g; }
                });
                g
            }
        };
        let force = with(|l| l.worker.as_ref().is_some_and(|w| w.binding.input == LiveInput::HalfDuplex)).unwrap_or(false);
        intake.borrow_mut().take(heard_as(chunk), rate(), force || mode != Guard::Text)
    };
    // The previous worker already applied mute and duplex and advanced the intake clock.
    let append = |chunk: Vec<f32>, delay: &mut slots::CleanupDelay, pending: &mut Vec<f32>, guarded: &mut Vec<f32>,
                  queue: &mut std::collections::VecDeque<Vec<f32>>| -> Result<(), String> {
        let sr = rate().max(1);
        for (index, frame) in chunk.chunks(sr as usize).enumerate() {
            loop {
                if stop.switched() {
                    queue.push_front(chunk[index * sr as usize..].to_vec());
                    return Err(crate::jobs::CANCELLED.into());
                }
                let Some(cleanup) = with(|l| l.worker.as_ref()?.binding.cleanup.clone()).flatten() else {
                    if !guarded.is_empty() { guarded.extend_from_slice(frame); }
                    pending.extend_from_slice(frame);
                    break;
                };
                let result = cleanup.clean(frame, sr, stop);
                if stop.switched() || cleanup.cancelled.load(Ordering::Acquire) { continue; }
                delay.append(&cleanup.cancelled, sr, frame, result?, pending, guarded)?;
                break;
            }
        }
        Ok(())
    };
    let mut turn_end = TurnEnd::default();
    let mut turn_epoch = None::<Arc<AtomicBool>>;
    let turn_mode = devices.mode;
    let mut idle = true;
    let mut next_refresh = std::time::Instant::now();
    let mut speech_started = false;
    while !ended {
        if idle && !stop.stopped.load(Ordering::Acquire) {
            if let Some(binding) = boundary(stop) {
                if stop.switched() || binding.devices.as_ref().is_none_or(|d| !Arc::ptr_eq(d, devices)) {
                    return Ok(());
                }
                if !stop.stopped.load(Ordering::Acquire) && std::time::Instant::now() >= next_refresh {
                    next_refresh = std::time::Instant::now() + Duration::from_secs(1);
                    let result = refresh(repo_root, models_root, lang, stop, binding);
                    let changed = matches!(result, Ok(true));
                    with(|l| {
                        if let Some(worker) = &mut l.worker { worker.device_error = result.err(); }
                    });
                    if changed { return Ok(()); }
                }
            }
        }
        if stop.switched() { return Ok(()); }
        let buffered = pending.len();
        delay.reclaim(awaiting_cleanup);
        while let Some(chunk) = awaiting_cleanup.pop_front() {
            append(chunk, delay, pending, guarded, awaiting_cleanup)?;
        }
        match from.recv_timeout(Duration::from_millis(300)) {
            Ok(chunk) => append(take(chunk), delay, pending, guarded, awaiting_cleanup)?,
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) if tiny && !stop.stopped.load(Ordering::Acquire) =>
                return Err("disconnected".into()),
            Err(RecvTimeoutError::Disconnected) => ended = true,
        }
        while !stop.switched() && (stop.stopped.load(Ordering::Acquire) || pending.len() < rate().max(1) as usize * 21) {
            let Ok(chunk) = from.try_recv() else { break };
            append(take(chunk), delay, pending, guarded, awaiting_cleanup)?;
        }
        ended |= stop.stopped.load(Ordering::Acquire);
        if stop.switched() {
            return Ok(());
        }
        let sr = rate().max(1);
        if ended {
            if let Some(cleanup) = with(|l| l.worker.as_ref()?.binding.cleanup.clone()).flatten() {
                cleanup.finish_cleanup(sr, stop, delay, pending, guarded)?;
            }
        }
        let audio = to_16k(pending, sr);
        let secs = audio.len() as f64 / 16_000.0;
        if secs < 1.0 && !ended {
            if pending.len() > buffered { idle = false; }
            continue;
        }
        let spans = speech(devices, &audio, stop)?;
        let Some(&(first, _)) = spans.first() else {
            idle = !speech_started;
            // silence: keep only its last half second, where speech may be starting
            if secs > 5.0 {
                if let Some(PhraseStream::Server(server)) = stream.as_mut() {
                    server.finish()?;
                    server_start = None;
                    streamed = 0;
                }
                let keep = (0.5 * sr as f64) as usize;
                let drop = pending.len().saturating_sub(keep);
                pending.drain(..drop);
                if !guarded.is_empty() { guarded.drain(..drop); }
                offset += drop as f64 / sr as f64;
                *position = offset;
                intake.borrow_mut().forget_before(offset);
                streamed = streamed.saturating_sub(drop * 16_000 / sr as usize);
            }
            continue;
        };
        idle = false;
        speech_started = true;
        let last = spans.last().map(|s| s.1).unwrap_or(first);
        let paused = secs - last >= PAUSE_SECS;
        let (active_turn, detector, signal, turn_plan) = with(|l| {
            let worker = l.worker.as_mut()?;
            let selected = worker.binding.turn.unwrap_or(turn_mode);
            let missing = selected == Turn::SmartTurn && (worker.binding.detector.is_none() || worker.binding.turn_plan.is_some())
                && devices.turn.is_none();
            worker.active_turn = if missing { Turn::Timer } else { selected };
            if missing { worker.reason = Some("artifact_missing"); }
            else if worker.reason == Some("artifact_missing") { worker.reason = None; }
            Some((worker.active_turn, worker.binding.detector.clone(), worker.turn_stop.clone(), worker.binding.turn_plan.clone()))
        }).flatten().unwrap_or_else(|| (turn_mode, None, Arc::new(AtomicBool::new(false)), None));
        if !turn_epoch.as_ref().is_some_and(|old| Arc::ptr_eq(old, &signal)) {
            turn_end = TurnEnd::default();
            turn_epoch = Some(signal.clone());
        }
        let turn_said = paused
            && !ended
            && active_turn == Turn::SmartTurn;
        let ends = !turn_said || {
            let mut failed = None;
            let hear = || -> Result<bool, String> {
                let z = ((last + EDGE_SECS).min(secs) * 16_000.0) as usize;
                let piece = &audio[z.saturating_sub((TURN_HEARS_SECS * 16_000.0) as usize)..z.min(audio.len())];
                // Re-read at a pause, never for every input frame. A settings change applies to
                // the next decision even while the microphone remains open.
                let threshold = crate::speech::floor_settings::turn_threshold(models_root);
                let live_backend = stream.as_ref().and_then(PhraseStream::held_backend);
                if detector.is_none() || turn_plan.is_some() {
                    let held = live_backend.and_then(|_| devices.stream.as_ref().map(ServerPlan::key));
                    return acpp::live_turn(devices.turn.as_ref().ok_or("artifact_missing")?,
                        piece, threshold, &signal, held);
                }
                if let Some(detector) = &detector {
                    return match detector.process(LiveFrame::Turn {
                        pcm16k: piece.to_vec(), root: repo_root.into(), models: models_root.into(),
                        threshold, held: live_backend, stop: signal.clone(),
                    }, stop)? {
                        LiveResult::Turn(result) => result,
                        _ => Err("invalid_frame".into()),
                    };
                }
                Err("missing_contract".into())
            };
            let ends = turn_end.ends(secs, last, hear, &signal, &mut failed);
            if signal.load(Ordering::Acquire) { continue; }
            if let Some(e) = failed {
                tracing::error!("[ERROR] live: Smart Turn did not answer, the phrase is ended by the pause: {e}");
                with(|l| {
                    if signal.load(Ordering::Acquire) { return; }
                    l.turn_error.get_or_insert_with(|| t!("live-turn-failed", error = e));
                    if let Some(worker) = l.worker.as_mut() {
                        worker.reason = Some("turn_failed");
                        worker.active_turn = Turn::Timer;
                    }
                });
            }
            ends
        };
        if !ended && stop.stopped.load(Ordering::Acquire) {
            continue;
        }
        let cut = if ended || (paused && ends) {
            Some((last + EDGE_SECS).min(secs))
        } else if last - first >= LONGEST_SECS {
            // the stream has heard up to the end already: a cut before it would leave those words to the next phrase too
            Some(if stream.is_some() { secs } else { last })
        } else {
            None
        };
        let mut a = (first - EDGE_SECS).max(0.0);
        let mut from_a = (a * 16_000.0) as usize;
        if let (Some((root, selected_language_device, model, _)), true) = (&streaming, stream.is_none()) {
            if crate::engines::models::server_choice(root, "langid_backend") != *selected_language_device {
                return Err("selection_changed".into());
            }
            let speech = &audio[from_a.min(audio.len())..];
            if speech.len() >= HEAR_LANGUAGE_SAMPLES || cut.is_some() {
                let detector = HelperPlan::pinned(root, "langid", &acpp_server::recognition::LANGID, devices.snapshot.clone())?;
                match dub_asr::recognition::hear(model, speech, |head, codes| detector.detect_with_stop(head,codes,Some(stop)))? {
                    Some(told) => stream = Some(open_stream(&told)?),
                    None if speech.len() >= HEAR_LANGUAGE_SAMPLES => stream = Some(open_stream("")?),
                    None => {}
                }
            } else {
                continue;
            }
        }
        // VAD can revise the onset, but request sample zero is fixed by the first feed.
        if tiny || matches!(stream, Some(PhraseStream::Server(_))) {
            from_a = *server_start.get_or_insert(from_a.max(streamed));
            a = from_a as f64 / 16_000.0;
        }
        let Some(z) = cut else {
            // the phrase goes on: show what it says so far, and once its speech paused for a moment give it as a draft
            let draft = secs - last >= DRAFT_SECS && *drafted != Some(last);
            let show = |text, segments| publish_partial(stop, offset + a, text, segments, draft);
            if let Some(s) = stream.as_mut() {
                if tiny && streamed >= audio.len() { continue; }
                let (so_far, segments) = s.feed(&audio[streamed.max(from_a).min(audio.len())..], stop)?;
                streamed = audio.len();
                if tiny && !so_far.is_empty() && first_words_ms.is_none() {
                    first_words_ms = heard_at(offset + first).map(|at| at.elapsed().as_millis() as u64);
                }
                if !tiny || !crate::voice_gate::is_armed() {
                    show(so_far, segments);
                }
            } else if draft || (secs - interim_at >= INTERIM_SECS && last - first >= INTERIM_SECS) {
                interim_at = secs;
                let (so_far, _) = hear(&audio[from_a..])?;
                show(so_far, Vec::new());
            }
            if draft {
                *drafted = Some(last);
            }
            continue;
        };
        let to_z = ((z * 16_000.0) as usize).min(audio.len());
        let recognising = std::time::Instant::now();
        let mut full_context_ms = None;
        let rounded_line = |text| (((offset + a) * 100.0).round() / 100.0, ((offset + z) * 100.0).round() / 100.0, text);
        let (line, words) = match stream.as_mut() {
            Some(s) => {
                s.feed(&audio[streamed.max(from_a).min(to_z)..to_z], stop)?;
                let sent = streamed.max(to_z);
                // Sealing clears the model window. Only the samples up to the VAD
                // boundary are drained below; feed the entire retained tail next time.
                streamed = 0;
                if tiny {
                    let PhraseStream::TinyAsr(session, lang, _) = s else { return Err("missing_contract".into()) };
                    let start = server_start.take().ok_or("missing_contract")?;
                    let frame = if ended {
                        finished = true;
                        LiveFrame::Flush
                    } else {
                        LiveFrame::Recognize { pcm16k: Vec::new(), lang: lang.clone() }
                    };
                    let check_started = std::time::Instant::now();
                    let answer = session.process_frame(frame, stop, true)?;
                    if !ended { full_context_ms = Some(check_started.elapsed().as_millis() as u64); }
                    match answer {
                        LiveResult::TimedText(text, words) => timed_phrase(text,
                            words.into_iter().map(|w| (w.word, w.start, w.end)), offset, start, to_z, sent)?,
                        LiveResult::Text(text, _) if text.is_empty() => (rounded_line(text), Vec::new()),
                        _ => return Err("invalid_frame".into()),
                    }
                } else if let Some(start) = server_start.take() {
                    server_phrase(s.finish_details()?, offset, start, to_z, sent)?
                } else {
                    finished = ended;
                    (rounded_line(s.finish()?), Vec::new())
                }
            }
            None => {
                let (text, words) = hear(&audio[from_a..to_z])?;
                let at = offset + a;
                let words = words.into_iter().map(|(w, s, e)|
                    (w, ((at + s) * 1000.0).round() / 1000.0, ((at + e) * 1000.0).round() / 1000.0)).collect();
                (rounded_line(text), words)
            }
        };
        let text = &line.2;
        with(|l| {
            l.partial = None;
            l.draft = None;
        });
        interim_at = 0.0;
        *drafted = None;
        turn_end = TurnEnd::default();
        let recognise_ms = recognising.elapsed().as_millis() as u64;
        // from the end of the person's speech to the text: the pause that ends a phrase, then recognising it
        let after_speech_ms = ((secs - last).max(0.0) * 1000.0) as u64 + recognise_ms;
        let mut metrics = json!({
            "engine": label, "lang": if lang.is_empty() { "auto" } else { lang }, "speech_secs": ((z - a) * 100.0).round() / 100.0,
            "recognise_ms": recognise_ms, "after_speech_ms": after_speech_ms, "words": text.split_whitespace().count(),
        });
        if tiny {
            if first_words_ms.is_none() && !text.is_empty() {
                first_words_ms = heard_at(offset + first).map(|at| at.elapsed().as_millis() as u64);
            }
            metrics["first_words_ms"] = json!(first_words_ms.take());
            metrics["full_context_ms"] = json!(full_context_ms);
            if full_context_ms.is_none() { metrics["full_context_reason"] = "streaming_only".into(); }
        }
        crate::app::note("asr", metrics);
        if !text.is_empty() {
            // under an armed voice gate, judge whether this phrase reaches the agent (owner's voice and, if a wake
            // word is set, that it has woken the conversation), from the phrase's own 16 kHz audio
            if stop.switched() { return Ok(()); }
            let unprocessed;
            let original = if guarded.is_empty() { &audio } else {
                unprocessed = to_16k(guarded, sr);
                &unprocessed
            };
            let owner = crate::voice_gate::gate_line(models_root, &intake.borrow().heard_part(&original[from_a.min(to_z)..to_z], offset + from_a.min(to_z) as f64 / 16_000.0));
            if !publish_line(stop, line, words, owner) { return Ok(()); }
        }
        let used = ((z * sr as f64) as usize).min(pending.len());
        pending.drain(..used);
        if !guarded.is_empty() { guarded.drain(..used); }
        offset += used as f64 / sr as f64;
        *position = offset;
        intake.borrow_mut().forget_before(offset);
        idle = true;
        speech_started = false;
        next_refresh = std::time::Instant::now();
    }
    if tiny && !finished {
        stream.as_mut().ok_or("missing_contract")?.finish()?;
    }
    if let Some((detector, giga)) = with(|l| {
        let binding = &l.worker.as_ref()?.binding;
        Some((binding.detector.clone(), binding.streamed_asr.clone()))
    }).flatten() {
        for session in [detector, giga].into_iter().flatten() { session.finish(stop)?; }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// LIVE_WAV: a recording to feed as the microphone; SPEECH_STUDIO_ROOT: a studio root with its recognition model and
    /// Silero VAD; LIVE_LANG: the language to hear in (`ru` when not set, `auto` for Auto); LIVE_EXPECT: text a line
    /// must hold (`1945` when not set).
    #[test]
    #[ignore]
    fn a_recording_fed_as_the_microphone_is_heard_phrase_by_phrase() {
        let root = std::path::PathBuf::from(std::env::var("SPEECH_STUDIO_ROOT").expect("SPEECH_STUDIO_ROOT"));
        let models = root.join("models");
        // a test process has no job object of the studio: the engine servers it starts outlive it unless stopped here
        struct StopServers;
        impl Drop for StopServers {
            fn drop(&mut self) {
                acpp_server::SERVERS.stop_all();
            }
        }
        let _servers = StopServers;
        crate::set_ort_dylib_env(&root);
        let (x, sr) = crate::audio::wavio::read_mono_f32(Path::new(&std::env::var("LIVE_WAV").expect("LIVE_WAV"))).unwrap();
        let lang = std::env::var("LIVE_LANG").unwrap_or_else(|_| "ru".into());
        let choice = crate::app::recognition::choice(&root, &models, &lang, "test").unwrap();
        let streams = matches!(&choice, AsrChoice::Server { model, .. } if acpp::live_id(model.id).is_some());
        *live().lock().unwrap() = Some(Live { lines: Vec::new(), partial: None, draft: None, drafts: 0, error: None, muted: false, typed: Default::default(), foreign: Default::default(), echo: Default::default(), words: Default::default(), duplex_secs: 0.0, turn_error: None, zero: std::time::Instant::now(), engine: String::new(), lang: lang.clone(), stop: Arc::new(LiveStop::default()), worker: None });
        let (to, from) = channel::<Vec<f32>>();
        // LIVE_SPEED: how many times faster than it was recorded the recording is fed (1 when not set)
        let speed: f64 = std::env::var("LIVE_SPEED").ok().and_then(|s| s.parse().ok()).unwrap_or(1.0);
        let feeder = std::thread::spawn(move || {
            for chunk in x.chunks((sr / 10) as usize) {
                to.send(chunk.to_vec()).unwrap();
                std::thread::sleep(Duration::from_secs_f64(0.1 / speed.max(0.1)));
            }
        });
        let partials = std::thread::spawn(|| {
            let mut seen = Vec::new();
            for _ in 0..120 {
                if let Some(p) = live().lock().unwrap().as_ref().and_then(|l| l.partial.clone()) {
                    if seen.last() != Some(&p.1) {
                        seen.push(p.1);
                    }
                }
                std::thread::sleep(Duration::from_millis(100));
            }
            seen
        });
        let stop = with(|l| l.stop.clone()).unwrap();
        let mut buffer = Audio::new(from, heard_at(0.0).unwrap());
        let mut binding = Binding::default();
        binding.recognize(&choice, crate::engines::models::stage_backend(&models, "asr_backend"));
        binding.activate(&root, &models, &lang, &stop).unwrap();
        listen(binding.devices.as_ref().unwrap(), &root, &models, &lang, &mut buffer, &stop, &move || sr, LiveDevices::speech).unwrap();
        feeder.join().unwrap();
        let seen = partials.join().unwrap();
        for p in &seen {
            eprintln!("… {p}");
        }
        assert!(!seen.is_empty(), "no text while the phrase went on");
        let heard = live().lock().unwrap().take().unwrap();
        let lines = heard.lines;
        eprintln!("{} lines heard; Smart Turn: {}", lines.len(), heard.turn_error.as_deref().unwrap_or("no failure"));
        for (n, l) in lines.iter().enumerate() {
            let words = heard.words.get(&n).map(|ws| ws.iter().map(|(w, a, z)| format!("{w}[{a:.2}-{z:.2}]")).collect::<Vec<_>>().join(" "));
            eprintln!("{:.2}-{:.2} {} | words: {}", l.0, l.1, l.2, words.as_deref().unwrap_or("none"));
        }
        if !streams {
            assert!((0..lines.len()).all(|n| heard.words.get(&n).is_some_and(|ws| ws.iter().all(|w| w.1 >= lines[n].0 - 0.01 && w.2 <= lines[n].1 + 0.01))), "every line of a recogniser that times its words carries them, inside the line");
        }
        let expect = std::env::var("LIVE_EXPECT").unwrap_or_else(|_| "1945".into());
        assert!(!lines.is_empty() && lines.iter().any(|l| l.2.contains(&expect)), "{lines:?}");
        assert!(lines.windows(2).all(|w| w[0].1 <= w[1].0 + 0.01));
    }

    #[test]
    fn resampling_to_16k_keeps_the_length_in_time() {
        let x: Vec<f32> = (0..48_000).map(|i| (i as f32 * 0.01).sin()).collect();
        let y = to_16k(&x, 48_000);
        assert_eq!(y.len(), 16_000);
        assert!((y[100] - x[300]).abs() < 1e-3);
        assert_eq!(to_16k(&x[..10], 16_000).len(), 10);
    }

    /// While the studio speaks its sound coming back is held back, the person
    /// speaking over it is heard at once, quieter sounds of theirs right after too; with headphones (no sound coming
    /// back) a quiet voice is heard at the same setting.
    #[test]
    fn the_half_duplex_holds_back_the_studio_and_lets_the_person_through() {
        let t0 = std::time::Instant::now();
        let at = |ms: u64| t0 + Duration::from_millis(ms);
        let mut d = Duplex::default();
        let studio = Some(0.1);
        assert!(!d.passes(0.008, studio, at(0)), "the studio heard back through the speakers");
        assert!(!d.passes(0.012, studio, at(100)), "still under its sound by 18 dB");
        assert!(d.passes(0.05, studio, at(200)), "the person speaking over it");
        assert!(d.passes(0.004, studio, at(450)), "their quieter sound right after is theirs");
        assert!(!d.passes(0.004, studio, at(700)), "once they stopped, the studio's sound is held back again");
        assert!(d.passes(0.004, None, at(800)), "the studio is silent: the microphone is heard");
        let mut headphones = Duplex::default();
        assert!(headphones.passes(0.02, studio, at(0)), "a quiet voice over headphones: nothing of the studio's comes back");
    }

    /// The microphone's pieces pile up while the loop recognises a phrase; a piece recorded while the studio spoke is
    /// held back when the loop gets to it later, and one recorded in silence passes though the studio speaks then: a
    /// piece is placed by the recording's clock, not by when it is taken.
    #[test]
    fn a_piece_taken_late_is_judged_by_when_it_was_recorded() {
        let _slot = crate::speech::FLOOR_SLOT.blocking_lock();
        crate::speech::unduck_for_test();
        let zero = std::time::Instant::now() - Duration::from_secs(20);
        crate::speech::level_for_test(zero + Duration::from_secs(1), zero + Duration::from_secs(2), 0.1);
        let mut intake = Intake::new(zero, 0.0);
        let echo = vec![0.008f32; 1_600];
        let heard: Vec<bool> = (0..20).map(|_| intake.take(echo.clone(), 16_000, true).iter().any(|s| *s != 0.0)).collect();
        assert!(heard[..9].iter().all(|h| *h), "recorded in silence: {heard:?}");
        assert!(heard[11..19].iter().all(|h| !*h), "recorded while the studio spoke: {heard:?}");
    }

    /// The studio's voice comes back from the room at its own level, far under the sound sent; once the half-duplex has heard it, a person speaking
    /// 30 dB under the sound sent is heard over it, though under the −18 dB it starts from — the window's volume and
    /// the microphone's gain are in what it measured.
    #[test]
    fn a_quiet_person_is_heard_over_the_echo_the_half_duplex_measured() {
        let t0 = std::time::Instant::now();
        let at = |ms: u64| t0 + Duration::from_millis(ms);
        let studio = Some(0.1f32);
        let level = |db: f32| 0.1 * 10f32.powf(db / 20.0);
        let mut d = Duplex::default();
        for k in 0..30 {
            assert!(!d.passes(level(-48.0 + (k % 5) as f32), studio, at(k * 100)), "the studio's voice coming back");
        }
        assert!(d.passes(level(-30.0), studio, at(3_000)), "a quiet person over it");
        assert!(!d.passes(level(-45.0), studio, at(3_500)), "its echo is still held back after the hold");
        let mut fresh = Duplex::default();
        assert!(!fresh.passes(level(-20.0), studio, at(0)), "before it has heard the room it starts from −18 dB");
    }

    /// A muted microphone is silence already: nothing of it is counted as the studio's sound held back.
    #[test]
    fn a_muted_microphone_is_not_counted_as_echo_held_back() {
        let _slot = crate::speech::FLOOR_SLOT.blocking_lock();
        crate::speech::unduck_for_test();
        let zero = std::time::Instant::now() - Duration::from_secs(25);
        crate::speech::level_for_test(zero, zero + Duration::from_secs(1), 0.1);
        let mut intake = Intake::new(zero, 0.0);
        for _ in 0..10 {
            intake.take(vec![0.0; 1_600], 16_000, true);
        }
        assert!(intake.held.is_empty(), "{:?}", intake.held);
    }

    /// With Smart Turn a paused phrase it hears unfinished waits for more speech or a longer silence; one it hears
    /// finished ends at the pause; it is asked once per end of speech; its failure ends the phrase by the pause and is told.
    #[test]
    fn smart_turn_holds_an_unfinished_phrase_and_lets_a_finished_one_end() {
        let mut turn = TurnEnd::default();
        let stop = AtomicBool::new(false);
        let mut failed = None;
        let asked = std::cell::Cell::new(0);
        let unfinished = || { asked.set(asked.get() + 1); Ok(false) };
        assert!(!turn.ends(5.8, 5.0, unfinished, &stop, &mut failed), "heard unfinished: the phrase waits");
        assert!(!turn.ends(6.3, 5.0, || { asked.set(asked.get() + 1); Ok(false) }, &stop, &mut failed), "the answer is kept for this end of speech");
        assert_eq!(asked.get(), 1);
        assert!(turn.ends(5.0 + PAUSE_SECS + TURN_EXTRA_SECS, 5.0, || unreachable!(), &stop, &mut failed), "a long enough silence ends it anyway");
        assert!(turn.ends(9.8, 9.0, || Ok(true), &stop, &mut failed), "heard finished: ends at the pause");
        assert!(turn.ends(12.8, 12.0, || Err("the server is gone".into()), &stop, &mut failed), "a failure ends it by the pause");
        assert_eq!(failed.as_deref(), Some("the server is gone"));
    }

    #[test]
    fn a_short_phrase_can_open_on_finish_but_never_restarts_a_cancelled_wait() {
        use crate::engines::acpp::{one_at_a_time, try_one_at_a_time};

        const KEY: &str = "test-live-stream-flush";
        let finish = LiveStop::default();
        let (ready, waiting) = channel();
        let (send, result) = channel();
        std::thread::scope(|scope| {
            let held = one_at_a_time(KEY);
            scope.spawn(|| {
                ready.send(()).unwrap();
                let open = || open_live_request(KEY, &finish, |_| Ok(())).map(|_| ());
                send.send(open()).unwrap();
                send.send(open()).unwrap();
            });
            let deadline = Duration::from_secs(5);
            waiting.recv_timeout(deadline).unwrap();
            let before_finish = result.recv_timeout(Duration::from_millis(150));
            finish.finish();
            let interrupted = result.recv_timeout(deadline);
            let busy_flush = result.recv_timeout(deadline);
            drop(held);
            assert_eq!(before_finish, Err(RecvTimeoutError::Timeout));
            assert_eq!(interrupted.unwrap().unwrap_err(), crate::jobs::CANCELLED);
            assert_eq!(busy_flush.unwrap().unwrap_err(), crate::jobs::CANCELLED);
        });

        let switch = LiveStop::default();
        switch.stopped.store(true, Ordering::Release);
        let mut calls = 0;
        let mut open = |_: &MutexGuard<'_, ()>| {
            calls += 1;
            Ok("short phrase")
        };
        assert_eq!(open_live_request(KEY, &switch, &mut open).unwrap_err(), crate::jobs::CANCELLED);
        let (text, guard) = open_live_request(KEY, &finish, &mut open).unwrap();
        assert_eq!(text, "short phrase");
        assert_eq!(calls, 1);
        assert!(try_one_at_a_time(KEY).is_none());
        drop(guard);
        assert!(try_one_at_a_time(KEY).is_some());
    }

    struct TestRequests {
        key: &'static str,
        running: Arc<u32>,
        resolutions: std::cell::Cell<usize>,
        opens: std::cell::Cell<usize>,
        switch: Option<Arc<LiveStop>>,
        fail: Option<&'static str>,
        unloaded: std::sync::mpsc::Sender<Arc<u32>>,
    }

    fn test_requests(key: &'static str) -> (TestRequests, Receiver<Arc<u32>>) {
        let (unloaded, received) = channel();
        let requests = TestRequests {
            key,
            running: Arc::new(1),
            resolutions: std::cell::Cell::new(0),
            opens: std::cell::Cell::new(0),
            switch: None,
            fail: None,
            unloaded,
        };
        (requests, received)
    }

    impl LiveRequests for TestRequests {
        type Server = u32;
        type Request = String;

        fn key(&self) -> &'static str {
            self.key
        }

        fn resolve(&self, _held: &MutexGuard<'_, ()>, _stop: &LiveStop) -> Result<Arc<u32>, String> {
            assert!(acpp::try_one_at_a_time(self.key).is_none());
            self.resolutions.set(self.resolutions.get() + 1);
            if let Some(stop) = &self.switch {
                stop.stopped.store(true, Ordering::Release);
            }
            Ok(self.running.clone())
        }

        fn open(&self, server: &Arc<u32>) -> Result<String, String> {
            assert!(acpp::try_one_at_a_time(self.key).is_none());
            assert!(Arc::ptr_eq(server, &self.running));
            self.opens.set(self.opens.get() + 1);
            if self.fail == Some("open") {
                return Err("open failed".into());
            }
            Ok(server.to_string())
        }

        fn feed(&self, live: &mut String, _: &[f32]) -> Result<StreamText, String> {
            assert!(acpp::try_one_at_a_time(self.key).is_none());
            if self.fail == Some("feed") {
                return Err("connection closed".into());
            }
            live.push('.');
            Ok((live.clone(), Vec::new()))
        }

        fn finish(&self, live: String) -> Result<acpp_server::Transcript, String> {
            assert!(acpp::try_one_at_a_time(self.key).is_none());
            if self.fail == Some("finish") {
                return Err("finish failed".into());
            }
            Ok(acpp_server::Transcript { text: live, ..Default::default() })
        }

        fn defer_unload(&self, server: Arc<u32>) {
            self.unloaded.send(server).unwrap();
        }
    }

    #[test]
    fn pinned_stream_reopens_only_between_phrases_and_rejects_changed_inputs() {
        use crate::engines::asr::LiveInstance;
        use acpp_server::{asset::Build, ServerConfig};

        struct Process {
            config: ServerConfig,
            alive: AtomicBool,
            unloaded: std::sync::mpsc::Sender<usize>,
            pid: usize,
        }

        struct Requests {
            plan: ServerPlan,
            live: LiveInstance<Process>,
            running: Arc<Process>,
            cancel: bool,
            resolutions: std::cell::Cell<usize>,
        }

        impl LiveRequests for Requests {
            type Server = Process;
            type Request = String;

            fn key(&self) -> &str { self.plan.key() }

            fn resolve(&self, held: &MutexGuard<'_, ()>, stop: &LiveStop) -> Result<Arc<Process>, String> {
                self.live.resolve(&self.plan, held, stop, |gate| {
                    assert!(std::ptr::eq(held, gate));
                    assert!(acpp::try_one_at_a_time(self.key()).is_none());
                    self.resolutions.set(self.resolutions.get() + 1);
                    if self.cancel { stop.stopped.store(true, Ordering::Release); }
                    Ok(self.running.clone())
                }, |process| &process.config, |process| process.alive.load(Ordering::Acquire))
            }

            fn open(&self, server: &Arc<Process>) -> Result<String, String> {
                assert!(!self.cancel);
                assert!(Arc::ptr_eq(server, &self.running));
                Ok(server.pid.to_string())
            }

            fn feed(&self, live: &mut String, _: &[f32]) -> Result<StreamText, String> {
                assert!(acpp::try_one_at_a_time(self.key()).is_none());
                live.push('.');
                Ok((live.clone(), Vec::new()))
            }

            fn finish(&self, live: String) -> Result<acpp_server::Transcript, String> {
                assert!(acpp::try_one_at_a_time(self.key()).is_none());
                Ok(acpp_server::Transcript { text: live, ..Default::default() })
            }

            fn defer_unload(&self, server: Arc<Process>) { drop(server); }
        }

        let stop = Arc::new(LiveStop::default());
        let cancel = stop.clone();
        let (done, completed) = channel();
        let listener = std::thread::spawn(move || {
            let temp = tempfile::tempdir().unwrap();
            let root = temp.path();
            let models = root.join("models");
            std::fs::create_dir(&models).unwrap();
            let key = "test-live-pinned-reconnect";
            let selection = json!({"asr_backend":"gpu", "device_selection":{
                "asr_backend":{"backend":"gpu","indexed":true,"target":key}}});
            std::fs::write(models.join("active.json"), selection.to_string()).unwrap();
            let id = acpp::live_id(acpp::GIGAAM_MULTILINGUAL).unwrap();
            let snapshot = Sessions::pin_live(root, &models).unwrap();
            let plan = ServerPlan::new(root, &models, Build::Cuda13, id, snapshot).unwrap();
            assert_eq!(plan.key(), key);
            let weights = models.join("fixture");
            std::fs::write(&weights, b"one").unwrap();
            let entry = acpp::giga_live(id, &weights, None, 320).unwrap();
            let mut config = acpp::config(root, vec![entry], plan.build);
            let tools = root.join(plan.build.folder());
            std::fs::create_dir(&tools).unwrap();
            config.exe = tools.join("program");
            std::fs::write(&config.exe, b"program").unwrap();
            let (unloaded, received) = channel();
            let process = |pid, config| Arc::new(Process {
                pid, config, alive: AtomicBool::new(true), unloaded: unloaded.clone(),
            });
            let running = process(1, config.clone());
            let live = LiveInstance::new(&plan, running.clone(), |server| &server.config,
                |server, _| server.unloaded.send(server.pid).unwrap()).unwrap();
            let requests = Requests { plan, live, running, cancel: false, resolutions: 0.into() };
            let mut stream = ServerStream::new(requests, false, &stop).unwrap();
            assert_eq!(stream.feed(&[], &stop).unwrap().0, "1.");
            assert_eq!(stream.feed(&[], &stop).unwrap().0, "1..");
            assert_eq!(stream.finish().unwrap().text, "1..");
            assert_eq!(stream.requests.resolutions.get(), 2);
            assert!(acpp::try_one_at_a_time(key).is_some());
            stream.requests.running.alive.store(false, Ordering::Release);
            config.data_dir.push("replacement");
            stream.requests.running = process(2, config.clone());
            assert_eq!(stream.feed(&[], &stop).unwrap().0, "2.");
            assert_eq!(stream.finish().unwrap().text, "2.");
            assert_eq!(stream.feed(&[], &stop).unwrap().0, "2.");
            assert_eq!(stream.finish().unwrap().text, "2.");
            assert!(received.try_recv().is_err());

            let mut moved = selection.clone();
            moved["device_selection"]["asr_backend"]["target"] = "test-other-card".into();
            std::fs::write(models.join("active.json"), moved.to_string()).unwrap();
            let before = stream.requests.resolutions.get();
            assert_eq!(stream.feed(&[], &stop).unwrap_err(), "selection_changed");
            assert_eq!(stream.requests.resolutions.get(), before);
            std::fs::write(models.join("active.json"), selection.to_string()).unwrap();
            stream.requests.running.alive.store(false, Ordering::Release);
            assert_eq!(stream.feed(&[], &stop).unwrap_err(), "generation_changed");
            let mut other = config.clone();
            other.device += 1;
            stream.requests.running = process(3, other);
            assert_eq!(stream.feed(&[], &stop).unwrap_err(), "generation_changed");
            assert_eq!(received.try_recv().unwrap(), 3);
            stream.requests.running = process(4, config);
            stream.requests.cancel = true;
            assert_eq!(stream.feed(&[], &stop).unwrap_err(), crate::jobs::CANCELLED);
            assert_eq!(received.try_recv().unwrap(), 4);
            assert_eq!(stream.last.as_ref().unwrap().pid, 2);
            let resolutions = stream.requests.resolutions.get();
            std::fs::write(weights, b"changed").unwrap();
            assert_eq!(stream.feed(&[], &LiveStop::default()).unwrap_err(), "generation_changed");
            assert_eq!(stream.requests.resolutions.get(), resolutions);
            drop(stream);
            assert_eq!(received.try_recv().unwrap(), 2);
            assert!(received.try_recv().is_err());
            assert!(acpp::try_one_at_a_time(key).is_some());
            done.send(()).unwrap();
        });
        let result = completed.recv_timeout(Duration::from_secs(5));
        if result.is_err() { cancel.finish(); }
        listener.join().unwrap();
        result.expect("pinned stream waited for its own gate");
    }

    #[test]
    fn a_stream_resolves_once_per_phrase_and_unloads_only_the_last_server() {
        const KEY: &str = "test-live-reconnect";
        let (done, result) = channel();
        let stop = Arc::new(LiveStop::default());
        let cancel = stop.clone();
        let listener = std::thread::spawn(move || {
            let (requests, unloaded) = test_requests(KEY);
            let mut stream = ServerStream::new(requests, false, &stop).unwrap();
            assert_eq!(stream.requests.resolutions.get(), 1);
            assert!(acpp::try_one_at_a_time(KEY).is_some());
            stream.requests.running = Arc::new(2);
            assert_eq!(stream.feed(&[], &stop).unwrap().0, "2.");
            assert!(acpp::try_one_at_a_time(KEY).is_none());
            assert_eq!(stream.feed(&[], &stop).unwrap().0, "2..");
            assert_eq!(stream.finish().unwrap().text, "2..");
            assert!(acpp::try_one_at_a_time(KEY).is_some());
            assert_eq!(stream.requests.resolutions.get(), 2);
            assert_eq!(stream.requests.opens.get(), 1);

            let replacement = Arc::new(3);
            stream.requests.running = replacement.clone();
            assert_eq!(stream.feed(&[], &stop).unwrap().0, "3.");
            assert_eq!(stream.requests.resolutions.get(), 3);
            assert_eq!(stream.requests.opens.get(), 2);
            assert!(acpp::try_one_at_a_time(KEY).is_none());
            drop(stream);
            assert!(acpp::try_one_at_a_time(KEY).is_some());
            assert!(Arc::ptr_eq(&unloaded.try_recv().unwrap(), &replacement));
            assert!(unloaded.try_recv().is_err());
            done.send(()).unwrap();
        });
        let completed = result.recv_timeout(Duration::from_secs(5));
        if completed.is_err() {
            cancel.finish();
        }
        listener.join().unwrap();
        completed.expect("stream waited for its own gate");
    }

    #[test]
    fn stop_interrupts_manual_live_validation_and_allows_a_new_listener() {
        const KEY: &str = "test-live-validation-stop";
        let stop = LiveStop::default();
        let (ready, waiting) = channel();
        let (send, result) = channel();
        let deadline = Duration::from_secs(5);
        std::thread::scope(|scope| {
            let held = acpp::one_at_a_time(KEY);
            scope.spawn(|| {
                let (requests, unloaded) = test_requests(KEY);
                ready.send(()).unwrap();
                let checked = ServerStream::new(requests, false, &stop).map(drop);
                assert!(unloaded.try_recv().is_err());
                send.send(checked).unwrap();
            });
            waiting.recv_timeout(deadline).unwrap();
            let before_stop = result.recv_timeout(Duration::from_millis(150));
            stop.finish();
            let interrupted = result.recv_timeout(deadline);
            drop(held);
            assert_eq!(before_stop, Err(RecvTimeoutError::Timeout));
            assert_eq!(interrupted.unwrap().unwrap_err(), crate::jobs::CANCELLED);
        });
        let restart = LiveStop::default();
        let (requests, unloaded) = test_requests(KEY);
        let mut stream = ServerStream::new(requests, false, &restart).unwrap();
        stream.feed(&[], &restart).unwrap();
        assert_eq!(stream.finish().unwrap().text, "1.");
        drop(stream);
        assert_eq!(*unloaded.try_recv().unwrap(), 1);
    }

    #[test]
    fn auto_resolves_only_at_first_feed_even_on_finish() {
        const KEY: &str = "test-live-auto-flush";
        let stop = LiveStop::default();
        stop.finish();
        let (send, result) = channel();
        std::thread::scope(|scope| {
            let held = acpp::one_at_a_time(KEY);
            scope.spawn(|| {
                let (requests, unloaded) = test_requests(KEY);
                let mut stream = ServerStream::new(requests, true, &stop).unwrap();
                let busy = stream.feed(&[], &stop);
                assert_eq!(stream.requests.resolutions.get(), 0);
                drop(stream);
                assert!(unloaded.try_recv().is_err());
                send.send(busy).unwrap();
            });
            let busy = result.recv_timeout(Duration::from_secs(5));
            drop(held);
            assert_eq!(busy.unwrap().unwrap_err(), crate::jobs::CANCELLED);
        });

        let (requests, unloaded) = test_requests(KEY);
        let mut stream = ServerStream::new(requests, true, &stop).unwrap();
        assert_eq!(stream.requests.resolutions.get(), 0);
        stream.feed(&[], &stop).unwrap();
        assert_eq!(stream.finish().unwrap().text, "1.");
        assert_eq!(stream.requests.resolutions.get(), 1);
        assert_eq!(stream.requests.opens.get(), 1);
        assert!(acpp::try_one_at_a_time(KEY).is_some());
        drop(stream);
        assert_eq!(*unloaded.try_recv().unwrap(), 1);
    }

    #[test]
    fn a_switch_during_live_resolution_keeps_the_previous_unload_target() {
        const KEY: &str = "test-live-switch-during-resolve";
        let stop = Arc::new(LiveStop::default());
        let (requests, unloaded) = test_requests(KEY);
        let previous = requests.running.clone();
        let mut stream = ServerStream::new(requests, true, &stop).unwrap();
        stream.feed(&[], &stop).unwrap();
        stream.finish().unwrap();
        stream.requests.running = Arc::new(2);
        stream.requests.switch = Some(stop.clone());
        assert_eq!(stream.feed(&[], &stop).unwrap_err(), crate::jobs::CANCELLED);
        assert_eq!(stream.requests.opens.get(), 1);
        assert!(acpp::try_one_at_a_time(KEY).is_some());
        drop(stream);
        assert!(Arc::ptr_eq(&unloaded.try_recv().unwrap(), &previous));
    }

    #[test]
    fn eng_stream_microphone_eof_disconnect_and_reopen_do_not_repeat_a_phrase() {
        let stop = LiveStop::default();
        let (requests, unloaded) = test_requests("eng-stream-microphone");
        let mut stream = ServerStream::new(requests, true, &stop).unwrap();
        let frame = [0.25; 320];
        assert_eq!(stream.feed(&frame, &stop).unwrap().0, "1.");
        assert_eq!(stream.feed(&frame, &stop).unwrap().0, "1..");
        assert_eq!(stream.finish().unwrap().text, "1..");
        assert_eq!(stream.finish().unwrap().text, "");
        stream.requests.fail = Some("feed");
        assert_eq!(stream.feed(&frame, &stop).unwrap_err(), "connection closed");
        assert_eq!(stream.finish().unwrap().text, "");
        stream.requests.fail = None;
        stream.requests.running = Arc::new(2);
        assert_eq!(stream.feed(&frame, &stop).unwrap().0, "2.");
        assert_eq!(stream.finish().unwrap().text, "2.");
        assert_eq!(stream.requests.opens.get(), 3);
        drop(stream);
        assert_eq!(*unloaded.try_recv().unwrap(), 2);
    }

    #[test]
    fn live_errors_release_the_gate_without_replaying_audio() {
        const KEY: &str = "test-live-request-errors";
        let stop = LiveStop::default();
        let (requests, unloaded) = test_requests(KEY);
        drop(ServerStream::new(requests, false, &stop).unwrap());
        assert!(unloaded.try_recv().is_err());
        for (step, error) in [("open", "open failed"), ("feed", "connection closed"), ("finish", "finish failed")] {
            let (requests, unloaded) = test_requests(KEY);
            let mut stream = ServerStream::new(requests, true, &stop).unwrap();
            if step == "feed" {
                stream.feed(&[], &stop).unwrap();
            }
            stream.requests.fail = Some(step);
            let result = stream.feed(&[], &stop).and_then(|_| stream.finish());
            assert_eq!(result.unwrap_err(), error);
            assert!(acpp::try_one_at_a_time(KEY).is_some());
            assert_eq!(stream.requests.resolutions.get(), 1);
            assert_eq!(stream.requests.opens.get(), 1);
            drop(stream);
            assert_eq!(*unloaded.try_recv().unwrap(), 1);
        }
    }

    #[test]
    fn a_live_gate_ends_the_turn_by_pause_without_calling_its_own_server() {
        use crate::engines::acpp::{backend_key, one_at_a_time_or_cancel, smart_turn_request};
        use acpp_server::asset::Build;

        for (live, smart) in [(Build::Cpu, Build::Cpu), (Build::Cuda12, Build::Cuda13)] {
            let stop = Arc::new(AtomicBool::new(false));
            let cancel = stop.clone();
            let (done, result) = channel();
            let listener = std::thread::spawn(move || {
                let key = backend_key(live.backend());
                let guard = one_at_a_time_or_cancel(key, &stop).unwrap();
                let mut turn = TurnEnd::default();
                let mut failed = None;
                let ask = || {
                    smart_turn_request(smart.backend(), Some(live.backend()), &stop, TURN_THRESHOLD, || panic!("called the occupied server"))
                        .map(|(finished, _)| finished)
                };
                assert!(turn.ends(1.8, 1.0, ask, &stop, &mut failed));
                assert_eq!(failed.unwrap(), format!("Live ASR ↔ Smart Turn · audio.cpp/{key}"));
                assert!(!stop.load(Ordering::Relaxed));
                if key == "cpu" {
                    let other = smart_turn_request(Build::Cuda13.backend(), Some(live.backend()), &stop, TURN_THRESHOLD, || Ok(TURN_THRESHOLD));
                    assert_eq!(other, Ok((false, TURN_THRESHOLD)));
                }
                drop(guard);

                let mut next = TurnEnd::default();
                let mut failed = None;
                let ask = || smart_turn_request(smart.backend(), None, &stop, TURN_THRESHOLD, || Ok(0.8)).map(|(finished, _)| finished);
                assert!(next.ends(1.8, 1.0, ask, &stop, &mut failed));
                assert_eq!(failed, None);
                done.send(()).unwrap();
            });
            let completed = result.recv_timeout(Duration::from_secs(5));
            if completed.is_err() {
                cancel.store(true, Ordering::SeqCst);
            }
            listener.join().unwrap();
            completed.expect("the listener waited for its own gate");
        }
    }

    #[test]
    fn a_cancelled_turn_or_an_error_after_stop_is_not_a_model_failure() {
        let stop = AtomicBool::new(false);
        let mut turn = TurnEnd::default();
        let mut failed = None;
        assert!(turn.ends(1.8, 1.0, || Err(crate::jobs::CANCELLED.into()), &stop, &mut failed));
        assert_eq!(failed, None);
        let interrupted = || {
            stop.store(true, Ordering::SeqCst);
            Err("connection closed".into())
        };
        assert!(turn.ends(2.8, 2.0, interrupted, &stop, &mut failed));
        assert_eq!(failed, None);
    }

    /// The owner's voice gate hears the phrase's speech only: the pieces the half-duplex held back (silence put in
    /// their place) are left out, as silence was left out of the owner's print.
    #[test]
    fn the_voice_gate_gets_the_phrase_without_what_was_held_back() {
        let _slot = crate::speech::FLOOR_SLOT.blocking_lock();
        crate::speech::unduck_for_test();
        let zero = std::time::Instant::now() - Duration::from_secs(40);
        crate::speech::level_for_test(zero + Duration::from_secs(31), zero + Duration::from_secs(32), 0.1);
        let mut intake = Intake::new(zero + Duration::from_secs(30), 30.0);
        let mut audio: Vec<f32> = Vec::new();
        for k in 0..30 {
            audio.extend(intake.take(vec![if k < 8 || k >= 25 { 0.3 } else { 0.008 }; 1_600], 16_000, true));
        }
        let silenced = audio.iter().filter(|s| **s == 0.0).count();
        assert!(silenced >= 16_000, "the studio's second was held back: {silenced} samples");
        let heard = intake.heard_part(&audio, 30.0);
        assert_eq!(heard.len(), audio.len() - silenced, "every held back sample is left out, nothing else");
        assert!(heard.iter().all(|s| *s != 0.0));
    }

    /// The half-duplex measured on Live conversations as they were recorded (no model runs): 100 ms frames of the
    /// person's speech and of the studio's voice coming back, each against the level of the studio's sound sent to the
    /// window (its take's speech); what share of the person's frames a rule holds back and what share of the echo it
    /// lets through, the window at full volume and at 0.3. GATE_ROOT: a studio root; GATE_LIVE: the Listening projects
    /// of the recordings, comma separated; GATE_SAID: the say sessions' projects.
    #[test]
    #[ignore = "needs a studio root with recorded Live conversations"]
    fn the_half_duplex_measured_on_recorded_conversations() {
        let root = std::path::PathBuf::from(std::env::var("GATE_ROOT").expect("GATE_ROOT"));
        let workspace = root.join("workspace");
        let db = |x: f32| 20.0 * x.max(1e-9).log10();
        let speech_frames = |x: &[f32]| -> Vec<f32> {
            let rms: Vec<f32> = x.chunks(1_600).map(crate::speech::rms).collect();
            let loudest = rms.iter().copied().fold(0.0f32, f32::max);
            rms.into_iter().filter(|r| *r >= loudest * 0.05).collect()
        };
        let tmp = tempfile::tempdir().unwrap();
        let mut said: Vec<(Vec<String>, f32)> = Vec::new();
        for pid in std::env::var("GATE_SAID").unwrap_or_default().split(',').filter(|p| !p.is_empty()) {
            let p: Value = serde_json::from_slice(&std::fs::read(workspace.join(pid).join("project.json")).unwrap()).unwrap();
            for b in p["chapters"].as_array().unwrap().iter().flat_map(|c| c["blocks"].as_array().unwrap()) {
                let Some(f) = b["takes"].as_array().and_then(|t| t.iter().find(|t| t["n"] == b["active"])).and_then(|t| t["file"].as_str()) else { continue };
                let k = tmp.path().join(format!("{f}.wav"));
                crate::audio::media::to_16k_mono(&workspace.join(pid).join("takes").join(f), &k).unwrap();
                let frames = speech_frames(&crate::audio::wavio::read_mono_f32(&k).unwrap().0);
                let level = (frames.iter().map(|r| r * r).sum::<f32>() / frames.len().max(1) as f32).sqrt();
                said.push((crate::audio::qc::normalize(b["text"].as_str().unwrap_or_default()), level));
            }
        }
        let typical = {
            let mut l: Vec<f32> = said.iter().map(|s| s.1).filter(|l| *l > 0.0).collect();
            l.sort_by(f32::total_cmp);
            l[l.len() / 2]
        };
        let (mut person, mut echo): (Vec<f32>, Vec<f32>) = (Vec::new(), Vec::new());
        for pid in std::env::var("GATE_LIVE").expect("GATE_LIVE").split(',').filter(|p| !p.is_empty()) {
            let dir = workspace.join(pid);
            let p: Value = serde_json::from_slice(&std::fs::read(dir.join("project.json")).unwrap()).unwrap();
            let (x, sr) = crate::audio::wavio::read_mono_f32(&dir.join("source.wav")).unwrap();
            let x16 = to_16k(&x, sr);
            for l in p["lines"].as_array().unwrap() {
                let (a, z) = (l["start"].as_f64().unwrap(), l["end"].as_f64().unwrap());
                let piece = &x16[((a * 16_000.0) as usize).min(x16.len())..((z * 16_000.0) as usize).min(x16.len())];
                let words = crate::audio::qc::normalize(l["text"].as_str().unwrap_or_default());
                let studio = (!words.is_empty()).then(|| said.iter().find(|s| words.iter().filter(|w| s.0.contains(w)).count() * 3 >= words.len() * 2)).flatten();
                for f in speech_frames(piece) {
                    match studio {
                        Some(s) => echo.push(db(f) - db(s.1)),
                        None => person.push(db(f) - db(typical)),
                    }
                }
            }
        }
        let share = |xs: &[f32], f: &dyn Fn(f32) -> bool| 100.0 * xs.iter().filter(|x| f(**x)).count() as f64 / xs.len().max(1) as f64;
        let median = |xs: &[f32]| {
            let mut v = xs.to_vec();
            v.sort_by(f32::total_cmp);
            v.get(v.len() / 2).copied().unwrap_or(f32::NAN)
        };
        eprintln!("{} frames of the person's, {} of the studio's voice coming back; the studio's sound sent at {:.1} dBFS", person.len(), echo.len(), db(typical));
        eprintln!("person against the sound sent: median {:.1} dB; echo: median {:.1} dB", median(&person), median(&echo));
        let quantiles = |xs: &[f32]| {
            let mut v = xs.to_vec();
            v.sort_by(f32::total_cmp);
            [5, 10, 25, 50, 75, 90, 95].map(|q| format!("p{q} {:.1}", v.get(v.len() * q / 100).copied().unwrap_or(f32::NAN))).join(", ")
        };
        eprintln!("person: {}", quantiles(&person));
        eprintln!("echo: {}", quantiles(&echo));
        for volume in [1.0f32, 0.3] {
            let v = db(volume);
            let echo_v: Vec<f32> = echo.iter().map(|e| e + v).collect();
            eprintln!("window volume {volume}: fixed {DUPLEX_DB} dB — person held back {:.1} %, echo let through {:.1} %", share(&person, &|p| p < DUPLEX_DB), share(&echo_v, &|e| e >= DUPLEX_DB));
            let coupling = median(&echo_v);
            for margin in [6.0f32, 8.0, 10.0, 12.0] {
                let t = coupling + margin;
                eprintln!("  measured echo {coupling:.1} dB + {margin} dB = {t:.1} dB — person held back {:.1} %, echo let through {:.1} %", share(&person, &|p| p < t), share(&echo_v, &|e| e >= t));
            }
        }
    }
}
