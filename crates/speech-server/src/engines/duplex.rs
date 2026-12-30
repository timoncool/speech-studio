//! Synchronous session owner. Only the bounded upload may be shared with another thread.
use super::acpp;
use crate::app::component_sessions::{Action, Request};
use crate::components::amphion;
use acpp_server::{
    asset::Build, AcppError, Backend, ControlAck, DuplexCommand, DuplexEvent, DuplexFilePin,
    DuplexModel, DuplexPackage, DuplexReply, DuplexSession, LiveSpeech, LiveSpeechEvent,
    LiveSpeechRequest, ModelEntry, ReplyEvent, ServerConfig,
};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::io::Read;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

fn checked(stop: &AtomicBool) -> Result<(), String> {
    if stop.load(Ordering::SeqCst) {
        return Err(crate::jobs::CANCELLED.into());
    }
    crate::jobs::check_cancelled()
}

fn failure(error: AcppError) -> String {
    if acpp::out_of_memory(&error.to_string())
        || matches!(&error, AcppError::Server { kind, .. } if kind == "oom" || kind == "out_of_memory")
    {
        return format!("out_of_memory: {error}");
    }
    match error {
        AcppError::Busy => "busy".into(),
        AcppError::Protocol(message) => format!("missing_contract: {message}"),
        AcppError::Cancelled => crate::jobs::CANCELLED.into(),
        other => format!("unavailable: {other}"),
    }
}

fn model(entry: &ModelEntry, files: &[speech_setup::package_catalogue::FileEntry], stop: &AtomicBool)
    -> Result<DuplexModel, String>
{
    let root = entry.path.parent().ok_or("amphion_layout")?;
    let mut pins = Vec::new();
    let mut voice = None;
    for file in files {
        let path = file.path.strip_prefix("amphionlive/").ok_or("amphion_layout")?;
        if file.role == "voice" && voice.replace(path).is_some() {
            return Err("amphion_layout".into());
        }
        pins.push(DuplexFilePin { path: path.into(), bytes: file.bytes, sha256: file.sha256.clone() });
    }
    let package = DuplexPackage {
        root, files: &pins,
        sha256: &|file| {
            let mut hash = Sha256::new();
            let mut buffer = [0; 65536];
            loop {
                checked(stop).map_err(std::io::Error::other)?;
                let read = file.read(&mut buffer)?;
                if read == 0 { return Ok(hash.finalize().into()); }
                hash.update(&buffer[..read]);
            }
        },
    };
    let result = DuplexModel::amphionlive_9b_fp8(&entry.id, &package, voice.ok_or("amphion_layout")?);
    checked(stop)?;
    result.map_err(failure)
}

fn check_spec(config: &ServerConfig, entry: &ModelEntry, health: &Value, models: &Value) -> Result<(), String> {
    if health.get("schema").is_some() || health["backend"] != "cuda"
        || health.get("status").is_some_and(|status| status != "ok")
    {
        return Err("unavailable: cuda health".into());
    }
    amphion::check_running(entry, config, models).map_err(|e| format!("missing_contract: {e}"))
}

fn probe(config: &ServerConfig, entry: &ModelEntry, stop: &AtomicBool) -> Result<(), String> {
    let data: Value = serde_json::from_reader(std::fs::File::open(config.config_path())
        .map_err(|e| e.to_string())?.take(1024 * 1024)).map_err(|e| e.to_string())?;
    if data["host"] != "127.0.0.1" || data["backend"] != "cuda" || data["device"] != config.device
        || data["models"] != serde_json::json!(config.models)
    {
        return Err("generation_changed".into());
    }
    let port = data["port"].as_u64().and_then(|p| u16::try_from(p).ok()).filter(|p| *p != 0)
        .ok_or("unavailable: port")?;
    let read = |endpoint: &str| -> Result<Value, String> {
        let bytes = acpp::request_local(&format!("http://127.0.0.1:{port}/{endpoint}"), None,
            Duration::from_secs(2), stop)?;
        if bytes.len() > 1024 * 1024 { return Err("missing_contract: oversized spec".into()); }
        serde_json::from_slice(&bytes).map_err(|e| format!("missing_contract: {e}"))
    };
    check_spec(config, entry, &read("health")?, &read("v1/models?include_spec=true&include_params=true")?)
}

#[derive(Debug, serde::Serialize)]
pub(crate) struct Outcome<T> {
    pub result: Option<T>,
    pub reason_code: Option<&'static str>,
    pub detail: Option<String>,
}

pub(crate) fn run<T>(
    root: &Path, library: &Path, build: Build, release: Option<&str>, stop: &AtomicBool,
    consume: impl FnOnce(&Upload<'_>, &mut Reader<'_>) -> Result<T, String>,
) -> Outcome<T> {
    match execute(root, library, build, release, stop, consume) {
        Ok(result) => Outcome { result: Some(result), reason_code: None, detail: None },
        Err(detail) => {
            let code = if detail.starts_with("missing_release") {
                "missing_release"
            } else if detail.starts_with("missing_contract") {
                "missing_contract"
            } else if detail == crate::jobs::CANCELLED {
                "cancelled"
            } else if detail.starts_with("out_of_memory") || acpp::out_of_memory(&detail) {
                "out_of_memory"
            } else if detail == "busy" {
                "busy"
            } else {
                "unavailable"
            };
            Outcome { result: None, reason_code: Some(code), detail: Some(detail) }
        }
    }
}

/// No selection is changed. A release identifies the independent installer pins for the leased generation.
fn execute<T>(
    root: &Path, library: &Path, build: Build, release: Option<&str>, stop: &AtomicBool,
    consume: impl FnOnce(&Upload<'_>, &mut Reader<'_>) -> Result<T, String>,
) -> Result<T, String> {
    checked(stop)?;
    let release = release.filter(|s| !s.is_empty()).ok_or("missing_release")?;
    if build.backend() != Backend::Cuda { return Err("backend_conflict".into()); }
    let snapshot = acpp::audio_snapshot(root)?;
    if !snapshot.belongs_to(root, library) { return Err("generation_changed".into()); }
    let lease = acpp::selected(&snapshot, amphion::UNIT)?.ok_or("missing_release")?;
    let sessions = crate::model_storage::sessions(root);
    let plan = sessions.prepare(Request {
        unit_id: amphion::UNIT.into(), release_id: release.into(), variant: "fp8".into(),
        digest: sessions.catalogue().digest(), action: Action::Select, offline: true,
    }).map_err(|e| format!("missing_release: {e}"))?;
    if plan.generation() != lease.generation() { return Err("generation_changed".into()); }
    let [variant] = plan.selection().builds() else { return Err("missing_contract".into()) };
    if !matches!((build, variant.backend.as_str()), (Build::Cuda12, "cuda12") | (Build::Cuda13, "cuda13")) {
        return Err("backend_conflict".into());
    }
    checked(stop)?;
    let entry = lease.amphion_entry().map_err(|e| e.to_string())?;
    let model = model(&entry, plan.selection().files(), stop)?;
    let entry = model.entry();
    acpp::with_duplex_server(root, library, build, &snapshot, entry, stop, |server| {
        let config = acpp::instance_config(server)?;
        probe(&config, entry, stop)?;
        if !server.alive() || acpp::instance_config(server)? != config {
            return Err("generation_changed".into());
        }
        lease.confirm(&entry.id, false).map_err(|e| e.to_string())?;
        let request = LiveSpeechRequest {
            model: entry.id.clone(), sample_rate: model.profile().input_rate(), return_text: true,
            input: None, language: None, voice: None,
        };
        drive(stop, || server.live_speech_duplex(&request, &model), consume)
    })
}

trait Client: Sync {
    fn feed(&self, pcm: &[i16]) -> Result<bool, AcppError>;
    fn finish(&self) -> Result<(), AcppError>;
    fn next(&self, timeout: Duration) -> Result<Option<LiveSpeechEvent>, AcppError>;
    fn control(&self, reply: &DuplexReply, command: DuplexCommand) -> Result<ControlAck, AcppError>;
    fn cancel(&self);
}

impl Client for LiveSpeech {
    fn feed(&self, pcm: &[i16]) -> Result<bool, AcppError> { LiveSpeech::feed(self, pcm) }
    fn finish(&self) -> Result<(), AcppError> { self.finish_input() }
    fn next(&self, timeout: Duration) -> Result<Option<LiveSpeechEvent>, AcppError> { self.next_event(timeout) }
    fn control(&self, reply: &DuplexReply, command: DuplexCommand) -> Result<ControlAck, AcppError> {
        LiveSpeech::control(self, reply, command)
    }
    fn cancel(&self) { LiveSpeech::cancel(self); }
}

pub(crate) struct Upload<'a> {
    client: &'a dyn Client,
    stop: &'a AtomicBool,
    finished: AtomicBool,
}

impl Upload<'_> {
    /// Mono 16 kHz. False retains the entire slice at the producer for retry after draining events.
    pub(crate) fn feed(&self, pcm: &[i16]) -> Result<bool, String> {
        checked(self.stop)?;
        if self.finished.load(Ordering::Acquire) { return Err("input_finished".into()); }
        if pcm.len() > 32768 { return Err("input_too_large".into()); }
        self.client.feed(pcm).map_err(failure)
    }

    pub(crate) fn finish_input(&self) -> Result<(), String> {
        checked(self.stop)?;
        self.client.finish().map_err(failure)?;
        self.finished.store(true, Ordering::Release);
        Ok(())
    }

    pub(crate) fn cancel(&self) {
        self.stop.store(true, Ordering::SeqCst);
    }
}

pub(crate) struct Reader<'a> {
    upload: &'a Upload<'a>,
    session: Option<DuplexSession>,
    target: Option<DuplexReply>,
    audio_done: bool,
    done: bool,
}

impl Reader<'_> {
    /// A timeout isn't EOF. Reply timestamps, 48 kHz audio and response text stay in their native DTOs.
    pub(crate) fn next_event(&mut self, timeout: Duration) -> Result<Option<LiveSpeechEvent>, String> {
        if self.done { return Err("session_closed".into()); }
        let start = Instant::now();
        loop {
            checked(self.upload.stop)?;
            let wait = timeout.saturating_sub(start.elapsed()).min(Duration::from_millis(25));
            let event = self.upload.client.next(wait).map_err(failure)?;
            checked(self.upload.stop)?;
            match &event {
                None if start.elapsed() < timeout => continue,
                None => return Ok(None),
                Some(LiveSpeechEvent::Duplex(DuplexEvent::SessionStarted(session))) if self.session.is_none() => {
                    self.session = Some(session.clone());
                }
                Some(LiveSpeechEvent::Duplex(DuplexEvent::Reply { reply, sample_rate: 48000, event, .. }))
                    if self.session.as_ref() == Some(&reply.session) && !self.audio_done =>
                {
                    if matches!(event, ReplyEvent::ReplyStarted) {
                        self.target = Some(reply.clone());
                    } else if self.target.as_ref() != Some(reply) {
                        return Err("stale_reply".into());
                    }
                }
                Some(LiveSpeechEvent::TextDone(_)) if self.target.is_some() && !self.audio_done => {}
                Some(LiveSpeechEvent::AudioDone { .. }) if self.target.is_some() && !self.audio_done => {
                    self.audio_done = true;
                }
                Some(LiveSpeechEvent::Done) if self.audio_done => self.done = true,
                _ => return Err("missing_contract: studio.duplex.v1".into()),
            }
            return Ok(event);
        }
    }

    pub(crate) fn control(&self, reply: &DuplexReply, command: DuplexCommand) -> Result<ControlAck, String> {
        checked(self.upload.stop)?;
        if self.target.as_ref() != Some(reply) { return Err("stale_reply".into()); }
        if self.audio_done || self.upload.finished.load(Ordering::Acquire) { return Err("session_closed".into()); }
        self.upload.client.control(reply, command).map_err(failure)
    }
}

fn drive<T, C: Client>(
    stop: &AtomicBool, open: impl FnOnce() -> Result<C, AcppError>,
    consume: impl FnOnce(&Upload<'_>, &mut Reader<'_>) -> Result<T, String>,
) -> Result<T, String> {
    checked(stop)?;
    let client = open().map_err(failure)?;
    let upload = Upload { client: &client, stop, finished: AtomicBool::new(false) };
    // CONTROL can be blocked waiting for an acknowledgement even when neither PCM direction is polled.
    std::thread::scope(|scope| {
        let (exit, wait) = std::sync::mpsc::channel::<bool>();
        let transport = &client;
        scope.spawn(move || {
            loop {
                match wait.recv_timeout(Duration::from_millis(20)) {
                    Ok(true) => return,
                    Err(std::sync::mpsc::RecvTimeoutError::Timeout) if !stop.load(Ordering::SeqCst) => continue,
                    _ => break,
                }
            }
            transport.cancel();
        });
        let mut reader = Reader { upload: &upload, session: None, target: None, audio_done: false, done: false };
        let result = checked(stop).and_then(|()| consume(&upload, &mut reader));
        // A disconnected monitor has already cancelled the transport.
        let _ = exit.send(reader.done);
        checked(stop)?;
        let result = result?;
        if !reader.done || !upload.finished.load(Ordering::Acquire) { return Err("incomplete_session".into()); }
        Ok(result)
    })
}

#[cfg(test)]
mod tests;
