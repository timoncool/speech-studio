//! Only accepted local audio or successful recognition contributes work. A server probe establishes
//! identity, never usage: the same server must also complete a speech request.
use super::{JobCompletion, JobKind, JobStatus};
use crate::jobs::{self, JobCtl};
use acpp_server::Server;
use serde_json::Value;
use std::{cell::RefCell, collections::BTreeSet, sync::{Arc, Mutex, Weak}, time::Duration};
use tokio::sync::watch;

struct Observation {
    server: Weak<Server>,
    device: &'static str,
    models: BTreeSet<String>,
}

static OBSERVED: Mutex<Vec<Observation>> = Mutex::new(Vec::new());

pub(super) fn confirmed(health: &Value, models: &Value, expected: &'static str) -> Option<BTreeSet<String>> {
    if health.get("schema").is_some() || models.get("schema").is_some()
        || health.get("status").is_some_and(|s| s != "ok")
        || health["backend"].as_str()? != expected
    {
        return None;
    }
    let mut ids = BTreeSet::new();
    for row in models["data"].as_array()? {
        if row.get("schema").is_some() || row.get("backend").is_some_and(|b| b != expected)
            || !ids.insert(row["id"].as_str()?.to_string())
        {
            return None;
        }
    }
    Some(ids)
}

pub(crate) fn observe(server: &Arc<Server>, health: &Value, models: &Value) {
    let device = crate::engines::acpp::backend_key(server.config().backend);
    let server = Arc::downgrade(server);
    let mut known = OBSERVED.lock().unwrap_or_else(|p| p.into_inner());
    known.retain(|o| o.server.strong_count() != 0 && !o.server.ptr_eq(&server));
    if let Some(models) = confirmed(health, models, device) {
        known.push(Observation { server, device, models });
    }
}

pub(crate) fn observed(server: &Arc<Server>, model: &str) -> Option<&'static str> {
    let server = Arc::downgrade(server);
    OBSERVED.lock().ok()?.iter().find(|o| o.server.ptr_eq(&server) && o.models.contains(model)).map(|o| o.device)
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Model {
    Higgs, Drama, Supertonic, Audio8, Mat3, Voxcpm, Qwen, QwenStress,
    #[cfg(speech_profile = "index_tail")]
    IndexTts2,
}

impl Model {
    fn key(self) -> &'static str {
        match self {
            Self::Higgs => speech_engines::acpp::HIGGS,
            Self::Drama => speech_engines::catalog::DRAMA_TTS,
            Self::Supertonic => speech_engines::supertonic::ENGINE,
            Self::Audio8 => speech_engines::audio8::ENGINE,
            Self::Mat3 => speech_engines::catalog::MAT3,
            Self::Voxcpm => speech_engines::voxcpm::ENGINE,
            Self::Qwen => speech_engines::qwen::ENGINE,
            Self::QwenStress => speech_engines::qwen::ENGINE_STRESS,
            #[cfg(speech_profile = "index_tail")]
            Self::IndexTts2 => crate::engines::profiles::INDEX_MODEL,
        }
    }
}

#[derive(Default)]
pub(crate) struct Work {
    pub(super) models: BTreeSet<&'static str>,
    devices: BTreeSet<Option<&'static str>>,
    pub(super) last: Option<&'static str>,
    media: f64,
    seconds: f64,
}

impl Work {
    pub(super) fn speed(&self) -> Option<(&'static str, f64, Duration)> {
        if self.devices.len() != 1 || self.last.is_none() || self.models.len() != 1
            || !self.media.is_finite() || self.media <= 0.0 || self.seconds <= 0.0 {
            return None;
        }
        Some((*self.models.first()?, self.media, Duration::try_from_secs_f64(self.seconds).ok()?))
    }

    pub(super) fn report(&self, hub: &studio_hub_client::Hub, kind: JobKind) {
        if let Some(device) = self.last {
            hub.computes_on(device);
        }
        if !self.models.is_empty() {
            let keys = self.models.iter().map(|key| match kind {
                JobKind::Analyze => (*key).to_owned(),
                _ => format!("tts:{key}"),
            }).collect::<Vec<_>>();
            hub.used_models(None, &keys, 1);
        }
        if kind == JobKind::Synth {
            if let (Some(device), Some((model, media, time))) = (self.last, self.speed()) {
                hub.worked_on_backend("synth", Some(model), device, media, time);
            }
        }
    }
}

struct Entry {
    permit: watch::Receiver<bool>,
    synth: Work,
    listening: Work,
}

impl Entry {
    fn new(permit: watch::Receiver<bool>) -> Self {
        Self { permit, synth: Work::default(), listening: Work::default() }
    }

    fn valid(&self) -> bool {
        matches!(self.permit.has_changed(), Ok(false)) && *self.permit.borrow()
    }
}

pub(crate) struct Accounting(Mutex<Option<Entry>>);

impl Default for Accounting {
    fn default() -> Self {
        Self(Mutex::new(super::controller().and_then(|hub| hub.exit_permit())
            .map(Entry::new)))
    }
}

thread_local! {
    static COMPLETED: RefCell<Option<(String, JobKind, JobStatus, Entry)>> = const { RefCell::new(None) };
    static CURRENT: RefCell<Option<Measured>> = const { RefCell::new(None) };
}

impl Accounting {
    pub(crate) fn complete(&self, completion: &JobCompletion, notify: impl FnOnce()) {
        let entry = self.0.lock().unwrap_or_else(|p| p.into_inner()).take();
        let old = COMPLETED.replace(entry.map(|entry| (completion.job_id.clone(), completion.kind, completion.status, entry)));
        notify();
        COMPLETED.replace(old);
    }

    #[cfg(test)]
    pub(super) fn permit(&self, permit: watch::Receiver<bool>) {
        *self.0.lock().unwrap() = Some(Entry::new(permit));
    }

    fn enabled(&self) -> bool {
        self.0.lock().is_ok_and(|guard| guard.as_ref().is_some_and(Entry::valid))
    }
}

#[cfg(test)]
pub(super) fn take(completion: &JobCompletion) -> Option<Work> {
    deliver(completion, |work| work)
}

pub(super) fn deliver<T>(completion: &JobCompletion, receive: impl FnOnce(Work) -> T) -> Option<T> {
    COMPLETED.with(|slot| {
        let mut held = slot.borrow_mut();
        let (id, kind, status, _) = held.as_ref()?;
        if id != &completion.job_id || *kind != completion.kind || *status != completion.status { return None; }
        let (_, _, _, entry) = held.take()?;
        drop(held);
        // Keep revocation and this local write ordered, including an off/on cycle.
        let permit = entry.permit.borrow();
        if !*permit || permit.has_changed() || completion.kind == JobKind::Frame { return None; }
        Some(receive(match (completion.kind, completion.status) {
            (JobKind::Synth, JobStatus::Done) => entry.synth,
            (JobKind::Analyze, JobStatus::Done) if completion.actual_models().is_none() => entry.listening,
            _ => Work::default(),
        }))
    })
}

fn local_device(device: Option<&'static str>) -> Option<&'static str> {
    device.filter(|d| matches!(*d, "cpu" | "cuda" | "vulkan" | "metal"))
}

/// Called after local recognition with the device observed on that same server session.
pub(crate) fn recognized(model: &str, device: Option<&'static str>) {
    use speech_engines::acpp;
    let key = match model {
        "tinyasr" => "asr:tinyasr",
        acpp::PARAKEET => "asr:parakeet-int8",
        acpp::ULTRA => "asr:parakeet-ultra-int8",
        acpp::NEMOTRON => "asr:nemotron-3.5-int8",
        acpp::GIGAAM => "asr:gigaam-v4",
        acpp::GIGAAM_MULTILINGUAL => "asr:gigaam-multilingual-v2",
        acpp::CRISPERWHISPER => "asr:crisperwhisper-turbo",
        acpp::DIAR => "diar:nemotron3",
        _ => return,
    };
    let Some(job) = jobs::current() else { return };
    let Ok(mut held) = job.accounting.0.lock() else { return };
    let Some(entry) = held.as_mut().filter(|entry| entry.valid()) else { return };
    if job.is_cancelled() { return; }
    let work = &mut entry.listening;
    work.models.insert(key);
    let device = local_device(device);
    work.devices.insert(device);
    work.last = device.filter(|_| work.devices.len() == 1);
}

pub(crate) struct Capture(Option<Measured>);

pub(crate) struct Measured {
    job: Arc<JobCtl>,
    model: Option<Model>,
    device: Option<&'static str>,
    reason: Option<&'static str>,
}

impl Capture {
    pub(crate) fn begin(local: bool) -> Self {
        let job = jobs::current().filter(|job| local && job.accounting.enabled());
        Self(CURRENT.replace(job.map(|job| Measured { job, model: None, device: None, reason: None })))
    }

    pub(crate) fn finish(self) -> Option<Measured> {
        CURRENT.take()
    }
}

impl Drop for Capture {
    fn drop(&mut self) {
        CURRENT.replace(self.0.take());
    }
}

pub(crate) fn phrase(model: Model, device: Option<&'static str>) {
    CURRENT.with(|slot| {
        let mut held = slot.borrow_mut();
        let Some(m) = held.as_mut() else { return };
        if !jobs::current().is_some_and(|ctl| Arc::ptr_eq(&ctl, &m.job)) { return; }
        let device = local_device(device);
        if m.model.is_some_and(|old| old != model) || m.reason == Some("mixed_models") {
            m.model = None;
            m.reason = Some("mixed_models");
            return;
        }
        if device.is_none() || (m.model.is_some() && m.device != device) {
            m.reason = Some("device_unconfirmed");
        }
        m.device = device.filter(|_| m.reason.is_none());
        m.model = Some(model);
    });
}

impl Measured {
    pub(crate) fn accept(self, media: f64, seconds: f64) {
        let Some(model) = self.model else { return };
        if self.job.is_cancelled() || !jobs::current().is_some_and(|ctl| Arc::ptr_eq(&ctl, &self.job)) { return; }
        let Ok(mut held) = self.job.accounting.0.lock() else { return };
        let Some(entry) = held.as_mut().filter(|entry| entry.valid()) else { return };
        let work = &mut entry.synth;
        work.models.insert(model.key());
        work.devices.insert(self.device);
        work.last = self.device.or(work.last);
        work.media += media;
        work.seconds += seconds;
    }
}
