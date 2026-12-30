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

pub(crate) const HARU: &str = "haru_4b_q8_0";
pub(crate) const HARU_RELEASE: &str = "579922bb7e8135b6343edf9c66fc33747d59e7da";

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

pub(crate) fn haru_build(library: &Path) -> Result<Build, &'static str> {
    let binding = super::models::stage_binding(library, super::models::audio_stage("s2s"))
        .map_err(|_| "invalid_selection")?;
    if binding[0] == "cpu" { return Ok(Build::Cpu); }
    acpp::voice_stage_target(library).map_err(|_| "device_changed")?.ok_or("device_missing")?;
    acpp::build_for(binding[0].as_str().ok_or("device_missing")?).map_err(|_| "backend_conflict")
}

fn model(entry: &ModelEntry, files: &[speech_setup::package_catalogue::FileEntry], stop: &AtomicBool)
    -> Result<DuplexModel, String>
{
    pinned_model(&entry.id, &entry.path, false, files, stop)
}

fn pinned_model(id: &str, path: &Path, haru: bool, files: &[speech_setup::package_catalogue::FileEntry], stop: &AtomicBool)
    -> Result<DuplexModel, String>
{
    let root = path.parent().ok_or("invalid_layout")?;
    let prefix = if haru { "Haru-4B-GGUF/" } else { "amphionlive/" };
    let mut pins = Vec::new();
    let mut voice = None;
    for file in files {
        let path = file.path.strip_prefix(prefix).ok_or("invalid_layout")?;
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
    let result = if haru {
        if pins.len() != 1 { return Err("haru_layout".into()); }
        DuplexModel::haru_4b_q8_0(id, &package, None)
    } else {
        DuplexModel::amphionlive_9b_fp8(id, &package, voice.ok_or("amphion_layout")?)
    };
    checked(stop)?;
    result.map_err(failure)
}

fn speech_request(model: &DuplexModel) -> LiveSpeechRequest {
    LiveSpeechRequest {
        model: model.entry().id.clone(), sample_rate: model.profile().input_rate(), return_text: true,
        input: None, language: None, voice: None,
    }
}

fn check_spec(config: &ServerConfig, entry: &ModelEntry, health: &Value, models: &Value) -> Result<(), String> {
    if entry.family == "haru" {
        let backend = acpp::backend_key(config.backend);
        if health["backend"] != backend || health.get("schema").is_some()
            || health.get("status").is_some_and(|s| s != "ok") {
            return Err("health_failed".into());
        }
        let mut rows = models["data"].as_array().ok_or("missing_contract")?.iter().filter(|r| r["id"] == entry.id);
        let row = rows.next().ok_or("model_missing")?;
        if rows.next().is_some() || row["family"] != "haru" || row["task"] != "s2s"
            || row["mode"] != "streaming" || row.get("backend").is_some_and(|b| b != backend)
            || row.get("output_rate").is_some_and(|r| r != 24000)
            || row.get("session_options").is_some_and(|v| v["haru.weight_type"] != "native")
            || config.models.iter().filter(|m| m.id == entry.id).ne(std::iter::once(entry)) {
            return Err("missing_contract: haru".into());
        }
        return Ok(());
    }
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
    if data["host"] != "127.0.0.1" || data["backend"] != acpp::backend_key(config.backend) || data["device"] != config.device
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
            let code = if let Some(reason) = ["device_missing", "device_changed", "generation_changed", "health_failed",
                "external_server", "missing_contract", "backend_conflict", "model_missing", "selection_changed", "duplex_timeout", "upload_timeout",
                "playback_backpressure", "playback_timeout", "unsupported_operation", "capture_disconnected", "capture_changed", "invalid_preset", "target_conflict", "consumer_unavailable"]
                .into_iter().find(|reason| detail == *reason) {
                reason
            } else if detail.starts_with("missing_release") {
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
    let haru = release == HARU_RELEASE;
    let (unit, variant) = if haru { ("haru", "q8_0") } else { (amphion::UNIT, "fp8") };
    if !haru && build.backend() != Backend::Cuda { return Err("backend_conflict".into()); }
    let snapshot = acpp::audio_snapshot(root)?;
    if !snapshot.belongs_to(root, library) { return Err("generation_changed".into()); }
    let lease = acpp::selected(&snapshot, unit)?.ok_or("missing_release")?;
    let sessions = crate::model_storage::sessions(root);
    let plan = sessions.prepare(Request {
        unit_id: unit.into(), release_id: release.into(), variant: variant.into(),
        digest: sessions.catalogue().digest(), action: Action::Select, offline: true,
    }).map_err(|e| format!("missing_release: {e}"))?;
    if plan.generation() != lease.generation() { return Err("generation_changed".into()); }
    let [variant] = plan.selection().builds() else { return Err("missing_contract".into()) };
    if !haru && !matches!((build, variant.backend.as_str()), (Build::Cuda12, "cuda12") | (Build::Cuda13, "cuda13")) {
        return Err("backend_conflict".into());
    }
    checked(stop)?;
    let binding = || snapshot.audio_stage_binding(super::models::audio_stage("s2s")).map_err(|e| e.to_string());
    let mut device = None;
    let files = plan.selection().files();
    let model = if haru {
        if std::env::var_os("SPEECH_STUDIO_AUDIOCPP_SERVER").is_some() {
            return Err("external_server".into());
        }
        if variant.backend != "any" { return Err("backend_conflict".into()); }
        let saved = binding()?;
        let target = match saved[0].as_str() {
            Some("cpu") if build == Build::Cpu => "cpu",
            Some("gpu" | "vulkan") => saved[1]["target"].as_str().ok_or("device_missing")?,
            Some("auto") if saved[1]["indexed"] == true => saved[1]["target"].as_str().ok_or("device_missing")?,
            _ => return Err("device_missing".into()),
        };
        device = Some((target.to_owned(), saved));
        let [file] = files else { return Err("haru_layout".into()) };
        if file.role != "weights" || file.path != "Haru-4B-GGUF/Haru-4B-Q8_0.gguf" {
            return Err("haru_layout".into());
        }
        let path = lease.lookup(&format!("models/{}", file.path)).map_err(|e| e.to_string())?;
        pinned_model(lease.generation(), &path, true, files, stop)?
    } else {
        let entry = lease.amphion_entry().map_err(|e| e.to_string())?;
        model(&entry, files, stop)?
    };
    let entry = model.entry();
    acpp::with_duplex_server(root, library, build, &snapshot, entry, stop, |server| {
        let config = acpp::instance_config(server)?;
        probe(&config, entry, stop)?;
        if !server.alive() || acpp::instance_config(server)? != config {
            return Err("generation_changed".into());
        }
        if let Some((target, saved)) = &device {
            if binding()? != *saved || config.backend != build.backend() { return Err("device_changed".into()); }
            use super::profiles::{self, slots};
            let backend = acpp::backend_key(config.backend);
            let mut row = serde_json::json!({
                "engine":"audio.cpp","family":entry.family,"model":HARU,"task":"duplex","mode":entry.mode,
                "planned_backend":backend,"backend":backend,"available":true,"installed":true,
                "running":true,"usable":true,"release_id":release,"generation":lease.generation(),
                "protocol":entry.family,"abi":"gguf","files":[files[0].role],"variant":"q8_0",
                "actual_device":target,"session_options":entry.session_options,"output_rate":entry.output_rate
            });
            row["route_id"] = profiles::route_id(&row).into();
            let selection = serde_json::from_value(serde_json::json!({"route_id":row["route_id"]}))
                .map_err(|_| "invalid_selection")?;
            let routes = [row];
            slots::resolve::<slots::Duplex>("haru", &routes, &selection, None)
                .map_err(str::to_owned)?.ok_or("consumer_unavailable")?;
        }
        lease.confirm(&entry.id, false).map_err(|e| e.to_string())?;
        let request = speech_request(&model);
        drive(stop, || server.live_speech_duplex(&request, &model), |upload, reader| {
            if haru { reader.negotiate_haru()?; }
            consume(upload, reader)
        })
    })
}

pub(crate) trait Client: Sync {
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
    /// Native mono PCM. False retains the entire slice at the producer for retry after draining events.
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
    pub(crate) haru: bool,
    pending: Option<LiveSpeechEvent>,
    audio_done: bool,
    done: bool,
}

impl Reader<'_> {
    // The capture tap attaches inside consume, only after the CONTROL handshake succeeds.
    pub(crate) fn negotiate_haru(&mut self) -> Result<(), String> {
        self.haru = true;
        let event = self.next_event(Duration::from_secs(10))?.ok_or("duplex_timeout")?;
        if !matches!(event, LiveSpeechEvent::Duplex(DuplexEvent::SessionStarted(_))) {
            return Err("missing_contract".into());
        }
        self.pending = Some(event);
        Ok(())
    }

    /// A timeout isn't EOF. Reply timestamps, audio and response text stay in their native DTOs.
    pub(crate) fn next_event(&mut self, timeout: Duration) -> Result<Option<LiveSpeechEvent>, String> {
        if self.done { return Err("session_closed".into()); }
        checked(self.upload.stop)?;
        if let Some(event) = self.pending.take() { return Ok(Some(event)); }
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
                Some(LiveSpeechEvent::Duplex(DuplexEvent::Reply { reply, sample_rate, event, .. }))
                    if *sample_rate == (if self.haru { 24000 } else { 48000 }) && self.session.as_ref() == Some(&reply.session) && !self.audio_done =>
                {
                    if self.haru && matches!(event, ReplyEvent::ToolCall { .. } | ReplyEvent::Yield { .. }) {
                        return Err("unsupported_operation".into());
                    }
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
        if self.haru && matches!(command, DuplexCommand::ToolResult { .. }) { return Err("unsupported_operation".into()); }
        if self.target.as_ref() != Some(reply) { return Err("stale_reply".into()); }
        if self.audio_done || self.upload.finished.load(Ordering::Acquire) { return Err("session_closed".into()); }
        self.upload.client.control(reply, command).map_err(failure)
    }
}

pub(crate) fn drive<T, C: Client>(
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
        let mut reader = Reader { upload: &upload, haru: false, pending: None, session: None, target: None, audio_done: false, done: false };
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
mod tests {
    include!("duplex/tests.rs");

    #[test]
    fn haru_pin_health_and_preset() {
        use speech_setup::package_catalogue::{Extract, FileEntry, Root};
        let root = tempfile::tempdir().unwrap();
        let name = "Haru-4B-Q8_0.gguf";
        let path = root.path().join(name);
        let data = b"GGUFfixture";
        std::fs::write(&path, data).unwrap();
        let files = [FileEntry {
            file_id: "haru-4b-q8_0".into(), role: "weights".into(), root: Root::Models,
            path: format!("Haru-4B-GGUF/{name}"), bytes: data.len() as u64,
            sha256: Sha256::digest(data).iter().map(|b| format!("{b:02x}")).collect(),
            url: String::new(), mirrors: vec![], extract: Extract::None, contents: vec![], marker: None,
        }];
        let stop = AtomicBool::new(false);
        let haru = pinned_model("generation", &path, true, &files, &stop).unwrap();
        let entry = haru.entry();
        assert_eq!(entry.session_options["haru.weight_type"], "native");
        assert_eq!(haru.profile().input_hop(), Some(3200));
        let request = speech_request(&haru);
        assert_eq!(request.model, entry.id);
        assert_eq!(request.sample_rate, 24000);
        assert_eq!(entry.output_rate, Some(24000));
        assert!(request.voice.is_none() && request.input.is_none());
        let config = acpp::config(root.path(), vec![entry.clone()], Build::Cpu);
        let health = json!({"backend":"cpu","status":"ok"});
        let mut spec = json!({"data":[{"id":entry.id,"family":"haru","task":"s2s","mode":"streaming"}]});
        check_spec(&config, entry, &health, &spec).unwrap();
        assert!(check_spec(&config, entry, &json!({"backend":"cuda"}), &spec).is_err());
        spec["data"][0]["task"] = json!("tts");
        assert!(check_spec(&config, entry, &health, &spec).is_err());
        let pins = [DuplexFilePin { path: name.into(), bytes: files[0].bytes, sha256: files[0].sha256.clone() }];
        let package = DuplexPackage { root: root.path(), files: &pins, sha256: &|file| {
            let mut data = Vec::new();
            file.read_to_end(&mut data)?;
            Ok(Sha256::digest(data).into())
        }};
        assert!(DuplexModel::haru_4b_q8_0("generation", &package, Some(("bad", "../voice.wav"))).is_err());
        std::fs::write(&path, b"GGUFchanged").unwrap();
        assert!(pinned_model("generation", &path, true, &files, &stop).is_err());
    }
}
