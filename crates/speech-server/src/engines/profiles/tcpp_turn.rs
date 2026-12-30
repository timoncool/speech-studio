use super::slots::{Cancel, Check, Handler, Live, LiveFrame, LiveResult, Registration, Route, Session, Unit};
use super::ProfileSnapshot;
use crate::app::component_sessions::Sessions;
use crate::engines::acpp;
use base64::Engine;
use dub_tcpp::{metadata, turn::TurnSession, Build};
use serde_json::Value;
use std::sync::{atomic::{AtomicBool, Ordering}, mpsc, Arc};
use std::time::{Duration, Instant};

const MODEL: &str = "smart-turn-v3.2";
const REVISION: &str = "c298dfe77553dc2f15a2b2ffee6d256abf96e82a";
const WEIGHTS: &str = "smart-turn-v3.2/smart-turn-v3.2-Q8_0.gguf";
const SHA: &str = "23ff4cde7f41b2466cfe39ef273ef67d84c00fe203a732b808eafceecdb25982";
const WEIGHT_BYTES: usize = 10_658_336;
const RATE: usize = 16_000;
const THRESHOLD: f64 = 0.5;

pub(super) fn register() -> Vec<Registration> {
    vec![Registration {
        route: Route {
            engine: "transcribe.cpp", family: "smart_turn", model: MODEL,
            task: "turn", mode: acpp_server::Mode::Offline,
        },
        unit: Unit::Model { id: MODEL, variant: "q8_0", files: &[("weights", WEIGHTS)] },
        protocol: MODEL,
        abi: "gguf",
        verify,
        handler: Handler::Live(open),
    }]
}

fn verify(row: &Value) -> Check<()> {
    if row["release_id"] != REVISION || row["variant"] != "q8_0" {
        return Err("unsupported_variant");
    }
    if row["backend"] != "cpu" || row["actual_device"] != "cpu"
        || (!row["requested_device"].is_null() && row["requested_device"] != "cpu")
    {
        return Err("target_conflict");
    }
    if let Some(targets) = row.get("targets") {
        let planned = row["plannedTargetId"].as_str().filter(|id| !id.is_empty()).ok_or("target_missing")?;
        let target = targets.as_array().and_then(|rows| rows.iter().find(|t| t["targetId"] == planned))
            .ok_or("target_missing")?;
        if row["runningTargetId"] != planned || target["kind"] != "cpu" || target["backend"] != "cpu"
            || row["revision"].as_str().is_none_or(str::is_empty)
        {
            return Err("target_conflict");
        }
        if !target["requiredBytes"].is_null() {
            let required = target["requiredBytes"].as_u64().ok_or("memory_unknown")?;
            let available = target["availableBytes"].as_u64().ok_or("memory_unknown")?;
            if required > available { return Err("insufficient_ram"); }
        }
    } else if !row["plannedTargetId"].is_null() || !row["runningTargetId"].is_null() {
        return Err("target_missing");
    }
    if row["profile_stage"].as_str().is_some_and(|stage| stage != "live")
        || row["profile_slug"].as_str().is_some_and(|slug| slug != "tcpp_turn")
    {
        return Err("unsupported_stage");
    }
    let files = row["files"].as_array().ok_or("identity_unknown")?;
    if files.len() != 2 || files[0]["sha256"] != SHA || files[0]["bytes"] != WEIGHT_BYTES
        || files[1]["unitId"] != Build::Cpu.dir()
        || files[1]["source_sha"].as_str().is_none_or(|sha|
            sha.len() != 40 || !sha.bytes().all(|b| b.is_ascii_hexdigit()))
    {
        return Err("identity_unknown");
    }
    Ok(())
}

fn open(snapshot: &ProfileSnapshot, cancelled: Cancel<'_>) -> Check<Box<dyn Session<Live>>> {
    if cancelled() { return Err("cancelled"); }
    let detector = Detector {
        generation: snapshot.binding[3].as_str().ok_or("identity_unknown")?.to_owned(),
        source: snapshot.binding[4][1]["source_sha"].as_str().ok_or("identity_unknown")?.to_owned(),
    };
    Ok(Box::new(PauseWorker::start(move |job| {
        detector.run(job)
    })?))
}

struct Detector {
    generation: String,
    source: String,
}

fn evaluate(pcm: &[f32], rate: u32, limit_ms: Option<u32>, threshold: f64, cancelled: Cancel<'_>,
    run: impl FnOnce(&[f32], Option<f64>) -> Result<(Option<f32>, Option<bool>), String>,
) -> Result<bool, String> {
    if cancelled() { return Err("cancelled".into()); }
    if rate as usize != RATE || threshold != THRESHOLD { return Err("unsupported_mode".into()); }
    let duration = limit_ms.unwrap_or(8000).min(8000) as usize;
    let samples = &pcm[pcm.len().saturating_sub(RATE * duration / 1000)..];
    if samples.is_empty() || samples.iter().any(|s| !s.is_finite()) {
        return Err("invalid_frame".into());
    }
    let result = run(samples, Some(threshold));
    if cancelled() { return Err("cancelled".into()); }
    let (score, ended) = result?;
    if score.is_none_or(|p| !(0.0..=1.0).contains(&p)) { return Err("invalid_score".into()); }
    ended.ok_or_else(|| "missing_ended".into())
}

fn server_model<'a>(entries: &'a [acpp_server::ModelEntry], path: &std::path::Path)
    -> Check<Option<&'a acpp_server::ModelEntry>>
{
    let mut models = entries.iter().filter(|entry| entry.id == acpp::SMART_TURN);
    let Some(model) = models.next() else { return Ok(None) };
    if models.next().is_some() { return Err("ambiguous_route"); }
    // The built-in F32 model is not the saved Q8_0 release.
    if model.path != path { return Ok(None); }
    if model.family != "smart_turn" || model.task != "turn" || model.mode != acpp_server::Mode::Offline
        || !model.load_options.is_empty() || !model.session_options.is_empty()
        || !model.default_request_options.is_empty()
    {
        return Err("unsupported_mode");
    }
    Ok(Some(model))
}

impl Detector {
    fn run(&self, job: &Pause) -> Result<bool, String> {
        let cancelled = &|| job.stopped();
        let threshold = THRESHOLD;
        let pcm = &job.pcm;
        let snapshot = Sessions::pin_live(&job.root, &job.models).map_err(|e| e.to_string())?;
        let lease = snapshot.acquire(MODEL).map_err(|e| e.to_string())?;
        if lease.generation() != self.generation { return Err("generation_changed".into()); }
        let path = lease.lookup(&format!("models/{WEIGHTS}")).map_err(|e| e.to_string())?;
        use sha2::{Digest, Sha256};
        use std::io::Read;
        let mut file = std::fs::File::open(&path).map_err(|e| e.to_string())?;
        let mut hash = Sha256::new();
        let mut buffer = [0u8; 64 * 1024];
        let mut bytes = 0usize;
        loop {
            if cancelled() { return Err("cancelled".into()); }
            let count = file.read(&mut buffer).map_err(|e| e.to_string())?;
            if count == 0 { break; }
            bytes += count;
            if bytes > WEIGHT_BYTES { return Err("artifact_mismatch".into()); }
            hash.update(&buffer[..count]);
        }
        let digest = hash.finalize().iter().map(|b| format!("{b:02x}")).collect::<String>();
        if bytes != WEIGHT_BYTES || digest != SHA { return Err("artifact_mismatch".into()); }
        let backend = acpp_server::Backend::Cpu;
        if let Some(server) = acpp_server::SERVERS.running(backend) {
            let config = server.config();
            if let Some(entry) = server_model(&config.models, &path)? {
                if job.held == Some(backend) { return Err("busy".into()); }
                let _guard = acpp::try_one_at_a_time(acpp::backend_key(backend)).ok_or("busy")?;
                let build = acpp_server::asset::Build::Cpu;
                if !server.alive() || config.exe != acpp::program(&job.root, build)?.path || config.device != 0
                    || !acpp_server::SERVERS.running(backend).is_some_and(|s| Arc::ptr_eq(&s, &server))
                {
                    return Err("generation_changed".into());
                }
                let mut row = serde_json::json!({});
                crate::components::capabilities::check_speech(config, entry, &mut row, build, &job.stop)?;
                if !row["request_params"].as_array().is_some_and(|params| params.iter().any(|p| p == "threshold")) {
                    return Err("missing_contract".into());
                }
                lease.confirm(&self.generation, true).map_err(|e| e.to_string())?;
                return evaluate(pcm, RATE as u32, Some(8000), threshold, cancelled, |samples, _| {
                    let audio = crate::audio::wavio::encode_wav(samples, RATE as i32, 1);
                    let encoded = base64::engine::general_purpose::STANDARD.encode(audio);
                    let answer = server.run_task(&entry.id, serde_json::json!({
                        "audio_base64":encoded, "options":{"threshold":threshold.to_string()}
                    }), &job.stop).map_err(|e| acpp::localize(&e))?;
                    let data = answer.get("custom_schema_output")
                        .or_else(|| answer.get("result")?.get("custom_schema_output"))
                        .ok_or("invalid_score")?;
                    let score = data["data"]["probability"].as_f64()
                        .filter(|p| (0.0..=1.0).contains(p)).ok_or("invalid_score")?;
                    Ok((Some(score as f32), Some(score > threshold)))
                });
            }
        }
        let build = Build::Cpu;
        let library = lease.lookup(&format!("models/{}/{}", build.dir(), dub_tcpp::LIBRARY))
            .map_err(|e| e.to_string())?;
        if let Some(name) = dub_tcpp::OWN_GGML {
            lease.lookup(&format!("models/{}/{name}", build.dir())).map_err(|e| e.to_string())?;
        }
        lease.confirm(&self.generation, false).map_err(|e| e.to_string())?;
        if cancelled() { return Err("cancelled".into()); }
        let engine_dir = library.parent().ok_or("artifact_missing")?;
        let release = dub_tcpp::probe_release(engine_dir, build, &self.source)?;
        if !release.turn || !release.device || !release.metadata_only || release.source_sha != self.source
            || release.commit != self.source[..12] || release.build != build
        {
            return Err("unsupported_abi".into());
        }
        let engine = metadata::EngineRef { engine_dir, build, expected_sha: &self.source };
        let model = metadata::probe_model(&engine, &path)?;
        if model.roles & 16 == 0 || model.arch != "smart_turn" || model.variant != MODEL
            || model.streaming || model.sample_rate != Some(RATE as u32)
            || !matches!(model.max_timestamp, Some(metadata::Timing::None))
            || !model.languages.iter().any(|lang| lang == "ru")
        {
            return Err("unsupported_model".into());
        }
        let devices = metadata::devices(&engine)?;
        let mut cpus = devices.iter().filter(|d| d.key.kind.eq_ignore_ascii_case("cpu"));
        let key = &cpus.next().ok_or("target_missing")?.key;
        if cpus.next().is_some() { return Err("target_conflict".into()); }
        if cancelled() { return Err("cancelled".into()); }
        let mut session = TurnSession::open(&engine, &path, Some(key))?;
        if !session.actual_backend().eq_ignore_ascii_case("cpu")
            || session.actual_device().is_none_or(|d| d.key.kind != key.kind
                || d.key.uuid != key.uuid || d.key.id != key.id)
        {
            return Err("target_conflict".into());
        }
        let info = session.info();
        if info.threshold != threshold || info.max_audio_ms.map(u64::from) != model.max_audio_ms {
            return Err("unsupported_mode".into());
        }
        evaluate(pcm, info.sample_rate, info.max_audio_ms, threshold, cancelled, |samples, cutoff| {
            let output = session.run(samples, cutoff)?;
            Ok((output.score, output.ended))
        })
    }
}

struct Pause {
    held: Option<acpp_server::Backend>,
    root: std::path::PathBuf,
    models: std::path::PathBuf,
    pcm: Vec<f32>,
    stop: Arc<AtomicBool>,
    abandoned: Arc<AtomicBool>,
    reply: mpsc::Sender<Result<bool, String>>,
}

impl Pause {
    fn stopped(&self) -> bool {
        self.stop.load(Ordering::Acquire) || self.abandoned.load(Ordering::Acquire)
    }
}

struct PauseWorker {
    sender: mpsc::SyncSender<Pause>,
    busy: Arc<AtomicBool>,
}

impl PauseWorker {
    fn start(score: impl Fn(&Pause) -> Result<bool, String> + Send + 'static) -> Check<Self> {
        let (sender, receiver) = mpsc::sync_channel::<Pause>(1);
        let busy = Arc::new(AtomicBool::new(false));
        let running = busy.clone();
        std::thread::Builder::new().name("smart-turn".into()).spawn(move || {
            while let Ok(job) = receiver.recv() {
                let result = if job.stopped() { Err("cancelled".into()) } else { score(&job) };
                running.store(false, Ordering::Release);
                if job.reply.send(result).is_err() && !job.stopped() {
                    tracing::error!("Smart Turn: result receiver disconnected");
                }
            }
        }).map_err(|_| "worker_unavailable")?;
        Ok(Self { sender, busy })
    }
}

impl Session<Live> for PauseWorker {
    fn process(&mut self, input: LiveFrame, cancelled: Cancel<'_>) -> Check<LiveResult> {
        match input {
            LiveFrame::Flush | LiveFrame::Reset => Ok(LiveResult::Done),
            LiveFrame::Turn { root, models, pcm16k, threshold, stop, held } => {
                let stopped = || cancelled() || stop.load(Ordering::Acquire);
                if stopped() { return Err("cancelled"); }
                if threshold != THRESHOLD { return Err("unsupported_mode"); }
                if self.busy.swap(true, Ordering::AcqRel) { return Err("busy"); }
                let (reply, answer) = mpsc::channel();
                let abandoned = Arc::new(AtomicBool::new(false));
                let job = Pause { root, models, held, pcm: pcm16k, stop: stop.clone(), abandoned: abandoned.clone(), reply };
                if self.sender.try_send(job).is_err() {
                    self.busy.store(false, Ordering::Release);
                    return Err("worker_unavailable");
                }
                // Live currently accepts one final answer per pause. Never wait past its extra silence window.
                let deadline = Instant::now() + Duration::from_millis(800);
                loop {
                    let result = answer.recv_timeout(Duration::from_millis(5));
                    if stopped() || Instant::now() >= deadline {
                        abandoned.store(true, Ordering::Release);
                        return if stopped() { Err("cancelled") } else { Err("turn_timeout") };
                    }
                    match result {
                        Ok(value) => return Ok(LiveResult::Turn(value)),
                        Err(mpsc::RecvTimeoutError::Disconnected) => return Err("worker_unavailable"),
                        Err(mpsc::RecvTimeoutError::Timeout) => continue,
                    }
                }
            }
            _ => Err("unsupported_stage"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engines::profiles::{route_id, LiveProfile};
    use serde_json::json;

    fn route() -> Value {
        let mut row = json!({
            "engine":"transcribe.cpp", "family":"smart_turn", "model":MODEL, "task":"turn",
            "mode":"offline", "release_id":REVISION, "protocol":MODEL, "abi":"gguf",
            "generation":"test", "variant":"q8_0", "planned_backend":"cpu", "backend":"cpu",
            "actual_device":"cpu", "available":true, "running":true, "usable":true, "installed":true,
            "files":[{"sha256":SHA,"bytes":10658336},{"unitId":Build::Cpu.dir(),"source_sha":"a".repeat(40)}]
        });
        row["route_id"] = route_id(&row).into();
        row
    }

    #[test]
    fn eng_routes_smart_turn_requires_the_saved_weights_and_offline_contract() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join(WEIGHTS);
        let mut entries = [acpp_server::ModelEntry {
            id: acpp::SMART_TURN.into(), family: "smart_turn".into(), task: "turn".into(),
            mode: acpp_server::Mode::Offline, path: acpp::smart_turn_gguf(root.path()),
            load_options: Default::default(), session_options: Default::default(),
            default_request_options: Default::default(), busy_timeout_ms: None, output_rate: None,
        }];
        assert!(server_model(&entries, &path).unwrap().is_none());
        entries[0].path = path.clone();
        assert!(server_model(&entries, &path).unwrap().is_some());
        entries[0].mode = acpp_server::Mode::Streaming;
        assert_eq!(server_model(&entries, &path).err(), Some("unsupported_mode"));
        let row = route();
        let saved = route_id(&row);
        let profile: LiveProfile = serde_json::from_value(json!({"turn":saved})).unwrap();
        let (_, snapshot, plan) = profile.handler(&[row], &saved, "turn").unwrap();
        assert!(matches!(plan(&snapshot, &|| true), Err("cancelled")));
    }

    #[test]
    fn live_resolves_only_the_verified_offline_turn() {
        let row = route();
        let profile = LiveProfile::default();
        let id = row["route_id"].as_str().unwrap();
        let rows = [row.clone()];
        let (_, snapshot, plan) = profile.handler(&rows, id, "turn").unwrap();
        assert!(plan(&snapshot, &|| true).is_err());
        let mut detector = plan(&snapshot, &|| false).unwrap();
        assert!(detector.process(LiveFrame::Recognize { pcm16k: vec![0.1], lang: "ru".into() }, &|| false).is_err());
        assert!(matches!(detector.process(LiveFrame::Reset, &|| false), Ok(LiveResult::Done)));
        let dir = tempfile::tempdir().unwrap();
        let frame = |stop| LiveFrame::Turn {
            root: dir.path().into(), models: dir.path().join("models"), pcm16k: vec![0.1],
            threshold: THRESHOLD, held: None, stop: Arc::new(AtomicBool::new(stop)),
        };
        assert!(matches!(detector.process(frame(true), &|| false), Err("cancelled")));
        assert!(matches!(detector.process(frame(false), &|| false), Ok(LiveResult::Turn(Err(_)))));
        for (field, value) in [
            ("release_id", json!("another")), ("profile_stage", json!("asr")),
            ("actual_device", json!("cuda")), ("installed", json!(false)),
            ("abi", json!("legacy")), ("mode", json!("streaming")), ("files", json!([])),
        ] {
            let mut bad = row.clone();
            bad[field] = value;
            assert!(profile.handler(&[bad], id, "turn").is_err(), "{field}");
        }
    }

    #[test]
    fn live_rechecks_the_selected_physical_target_and_memory() {
        let mut row = route();
        let profile = LiveProfile::default();
        let id = route_id(&row);
        let accepts = |row: &Value| profile.handler(std::slice::from_ref(row), &id, "turn").is_ok();
        row["targets"] = json!([
            {"targetId":"first","kind":"cpu","backend":"cpu","state":"ready","requiredBytes":3,"availableBytes":4},
            {"targetId":"second","kind":"cpu","backend":"cpu","state":"ready","requiredBytes":3,"availableBytes":2}
        ]);
        row["revision"] = json!("rev1");
        assert!(!accepts(&row));
        row["requestedTargetId"] = json!("first");
        row["plannedTargetId"] = json!("first");
        row["runningTargetId"] = json!("first");
        assert!(accepts(&row));
        row["requestedTargetId"] = json!("second");
        row["plannedTargetId"] = json!("second");
        assert!(!accepts(&row));
        row["runningTargetId"] = json!("second");
        assert!(!accepts(&row));
        row["targets"][1]["availableBytes"] = json!(4);
        assert!(accepts(&row));
    }

    #[test]
    fn incompatible_audio_and_unconfirmed_threshold_never_reach_run() {
        for (pcm, rate, limit, threshold) in [
            (vec![], 16000, None, 0.5),
            (vec![f32::NAN], 16000, None, 0.5),
            (vec![0.1], 16000, Some(0), 0.5),
            (vec![0.1], 8000, None, 0.5),
            (vec![0.1], 16000, None, 0.3),
        ] {
            assert!(evaluate(&pcm, rate, limit, threshold, &|| false, |_, _| unreachable!()).is_err());
        }
    }

    #[test]
    fn a_cancelled_pause_cannot_feed_the_next_one() {
        let (release, wait) = mpsc::channel();
        let interrupted = Arc::new(AtomicBool::new(false));
        let mut worker = PauseWorker::start(move |job| {
            if job.pcm == [0.1] {
                job.stop.store(true, Ordering::Release);
                wait.recv_timeout(Duration::from_secs(2)).unwrap();
                return Ok(true);
            }
            Ok(false)
        }).unwrap();
        let frame = |stop, sample| LiveFrame::Turn {
            root: Default::default(), models: Default::default(), pcm16k: vec![sample],
            threshold: THRESHOLD, held: None, stop,
        };
        assert!(matches!(worker.process(frame(interrupted, 0.1), &|| false), Err("cancelled")));
        let current = Arc::new(AtomicBool::new(false));
        assert!(matches!(worker.process(frame(current.clone(), 0.2), &|| false), Err("busy")));
        release.send(()).unwrap();
        let deadline = Instant::now() + Duration::from_secs(2);
        while worker.busy.load(Ordering::Acquire) {
            assert!(Instant::now() < deadline);
            std::thread::yield_now();
        }
        assert!(matches!(worker.process(frame(current, 0.2), &|| false), Ok(LiveResult::Turn(Ok(false)))));
    }

    #[test]
    fn only_the_tail_is_scored_once_at_the_confirmed_threshold() {
        for (length, limit, expected) in [(4000, 8000, 4000), (150000, 9000, 128000), (128000, 500, 8000)] {
            let mut pcm = vec![0.1; length];
            pcm[length - expected] = 0.9;
            assert!(evaluate(&pcm, 16000, Some(limit), 0.5, &|| false, |samples, threshold| {
                assert_eq!(samples, &pcm[length - expected..]);
                assert_eq!(threshold, Some(0.5));
                Ok((Some(0.9), Some(true)))
            }).unwrap());
        }
    }

    #[test]
    fn invalid_or_superseded_answers_never_end_a_phrase() {
        for score in [None, Some(f32::NAN), Some(-0.1), Some(1.1)] {
            assert!(evaluate(&[0.2], 16000, None, 0.5, &|| false, |_, _| Ok((score, Some(true)))).is_err());
        }
        assert!(evaluate(&[0.2], 16000, None, 0.5, &|| false, |_, _| Ok((Some(0.9), None))).is_err());
        let stop = AtomicBool::new(false);
        let late = evaluate(&[0.2], 16000, None, 0.5, &|| stop.load(Ordering::Acquire), |_, _| {
            stop.store(true, Ordering::Release);
            Ok((Some(0.8), Some(true)))
        });
        assert_eq!(late.unwrap_err(), "cancelled");
    }
}
