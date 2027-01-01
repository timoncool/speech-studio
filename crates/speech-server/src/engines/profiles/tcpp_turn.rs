use super::slots::{Cancel, Check, Handler, Live, LiveFrame, LiveResult, Registration, Route, Session, Unit};
use super::ProfileSnapshot;
use crate::app::component_sessions::Sessions;
use crate::engines::{acpp, asr::{LiveStop, ServerPlan}};
use base64::Engine;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::io::Read;
use std::sync::{atomic::{AtomicBool, Ordering}, mpsc, Arc};
use std::time::{Duration, Instant};

const MODEL: &str = acpp::SMART_TURN;
const PROTOCOL: &str = "smart-turn-v3.2";
#[cfg(test)]
const REVISION: &str = "73ce4162f6cce370dd533c6782b772135c1b2a8e";
const WEIGHTS: &str = "models/smart-turn/smart-turn-v3.2-f32.gguf";
const SHA: &str = "dbd3fde8c39271b201c950d43f027318a3ec650292e40cecc37a29f82abc1e88";
const WEIGHT_BYTES: usize = 32_014_304;
const RATE: usize = 16_000;

pub(super) fn register() -> Vec<Registration> {
    vec![Registration {
        route: Route {
            engine: "audio.cpp", family: "smart_turn", model: MODEL,
            task: "turn", mode: acpp_server::Mode::Offline,
        },
        unit: Unit::Builtin(MODEL),
        protocol: PROTOCOL,
        abi: "gguf",
        verify,
        handler: Handler::Live(open),
    }]
}

fn threshold_supported(row: &Value) -> bool {
    row["request_params"].as_array().is_some_and(|params| params.iter().any(|p| p == "threshold"))
}

fn verify(row: &Value) -> Check<()> {
    if row["release_id"].as_str().is_none_or(str::is_empty) || row.get("variant").is_some_and(|v| v != "f32") {
        return Err("unsupported_variant");
    }
    if !threshold_supported(row) { return Err("missing_contract"); }
    if row["profile_stage"].as_str().is_some_and(|stage| stage != "live")
        || row["profile_slug"].as_str().is_some_and(|slug| slug != "tcpp_turn")
    {
        return Err("unsupported_stage");
    }
    let backend = row["backend"].as_str().ok_or("target_missing")?;
    if !matches!(backend, "cpu" | "cuda" | "metal" | "vulkan")
        || row["actual_device"].as_u64().is_none_or(|id| id > u32::MAX as u64)
        || (!row["requested_device"].is_null() && row["requested_device"] != row["actual_device"])
        || (backend == "cpu" && row["actual_device"] != 0)
    {
        return Err("target_conflict");
    }
    if let Some(targets) = row.get("targets") {
        let planned = row["plannedTargetId"].as_str().filter(|id| !id.is_empty()).ok_or("target_missing")?;
        let target = targets.as_array().and_then(|rows| rows.iter().find(|t| t["targetId"] == planned))
            .ok_or("target_missing")?;
        if row["runningTargetId"] != planned || target["backend"] != backend
            || target["kind"] != backend
            || row["revision"].as_str().is_none_or(str::is_empty)
        {
            return Err("target_conflict");
        }
        if !target["requiredBytes"].is_null() {
            let required = target["requiredBytes"].as_u64().ok_or("memory_unknown")?;
            let available = target["availableBytes"].as_u64().ok_or("memory_unknown")?;
            if required > available {
                return Err(if backend == "cpu" { "insufficient_ram" } else { "insufficient_vram" });
            }
        }
    } else if !row["plannedTargetId"].is_null() || !row["runningTargetId"].is_null() {
        return Err("target_missing");
    }
    let mut selected = row["packages"].as_array().ok_or("packages_absent")?.iter()
        .filter(|pkg| pkg["selected"] == true);
    let pkg = selected.next().ok_or("package_not_selected")?;
    if selected.next().is_some() || pkg["installed"] != true || pkg["restartRequired"] == true
        || row["restartRequired"] == true || !row["packageReason"].is_null()
        || pkg["unitId"] != MODEL || pkg["variant"] != "f32"
        || ["generation", "files", "release_id", "protocol", "abi", "route_id", "revision"].iter()
            .any(|key| pkg[*key] != row[*key])
        || pkg["targetId"] != row["plannedTargetId"]
        || (!row["runningReleaseId"].is_null() && row["runningReleaseId"] != row["release_id"])
        || row["files"] != json!([{"role":"weights","fileId":"smart-turn-weights","bytes":WEIGHT_BYTES,"missing":false}])
    {
        return Err("generation_changed");
    }
    Ok(())
}

fn open(snapshot: &ProfileSnapshot, cancelled: Cancel<'_>) -> Check<Box<dyn Session<Live>>> {
    if cancelled() { return Err("cancelled"); }
    let profile = snapshot.clone();
    Ok(Box::new(PauseWorker::start(move |job| run(&profile, job))?))
}

fn evaluate(pcm: &[f32], rate: u32, limit_ms: Option<u32>, threshold: f64, cancelled: Cancel<'_>,
    request: impl FnOnce(&[f32], f64) -> Result<Value, String>,
) -> Result<bool, String> {
    if cancelled() { return Err("cancelled".into()); }
    if rate as usize != RATE || !(0.0..=1.0).contains(&threshold) { return Err("unsupported_mode".into()); }
    let duration = limit_ms.unwrap_or(8000).min(8000) as usize;
    let samples = &pcm[pcm.len().saturating_sub(RATE * duration / 1000)..];
    if samples.is_empty() || samples.iter().any(|s| !s.is_finite()) {
        return Err("invalid_frame".into());
    }
    let result = request(samples, threshold);
    if cancelled() { return Err("cancelled".into()); }
    let answer = result?;
    acpp::turn_score(&answer, threshold).map(|(_, complete)| complete)
}

fn server_model<'a>(entries: &'a [acpp_server::ModelEntry], path: &std::path::Path)
    -> Check<&'a acpp_server::ModelEntry>
{
    let mut models = entries.iter().filter(|entry| entry.id == MODEL);
    let model = models.next().ok_or("route_missing")?;
    if models.next().is_some() { return Err("ambiguous_route"); }
    if model.path != path { return Err("generation_changed"); }
    if model.family != "smart_turn" || model.task != "turn" || model.mode != acpp_server::Mode::Offline
        || !model.load_options.is_empty() || !model.session_options.is_empty()
        || !model.default_request_options.is_empty()
    {
        return Err("unsupported_mode");
    }
    Ok(model)
}

fn run(profile: &ProfileSnapshot, job: &Pause) -> Result<bool, String> {
    let build = acpp::build_for(crate::engines::models::server_choice(&job.models, "tts_backend"))
        .map_err(|_| "backend_unavailable")?;
    let backend = build.backend();
    let address = json!({"engine":"audio.cpp","family":"smart_turn","task":"turn","mode":"offline",
        "model":MODEL,"planned_backend":acpp::backend_key(backend)});
    if super::route_id(&address) != profile.selection.route_id { return Err("backend_conflict".into()); }
    let generation = profile.binding[3].as_str().ok_or("identity_unknown")?;
    let snapshot = Sessions::pin_live(&job.root, &job.models).map_err(|_| "snapshot_unavailable")?;
    let lease = snapshot.acquire(MODEL).map_err(|_| "generation_changed")?;
    if lease.generation() != generation { return Err("generation_changed".into()); }
    let path = lease.lookup(WEIGHTS).map_err(|_| "artifact_missing")?;
    let mut file = std::fs::File::open(&path).map_err(|_| "artifact_missing")?;
    let mut hash = Sha256::new();
    let mut buffer = [0u8; 64 * 1024];
    let mut bytes = 0usize;
    loop {
        if job.stopped() { return Err("cancelled".into()); }
        let count = file.read(&mut buffer).map_err(|_| "artifact_unreadable")?;
        if count == 0 { break; }
        bytes += count;
        if bytes > WEIGHT_BYTES { return Err("artifact_mismatch".into()); }
        hash.update(&buffer[..count]);
    }
    if bytes != WEIGHT_BYTES || hash.finalize().iter().map(|b| format!("{b:02x}")).collect::<String>() != SHA {
        return Err("artifact_mismatch".into());
    }
    let pinned = snapshot.clone();
    let plan = ServerPlan::new(&job.root, &job.models, build, MODEL, snapshot)
        .map_err(|_| "selection_changed")?;
    plan.check_profile(&profile.selection).map_err(|_| "target_conflict")?;
    let target = profile.binding[7][3].as_str();
    if plan.target() != target && !(plan.target().is_none() && backend == acpp_server::Backend::Cpu
        && target == Some(crate::components::capabilities::targets::target_id("cpu", ()).as_str()))
    {
        return Err("target_conflict".into());
    }
    if job.held.map(acpp::backend_key) == Some(plan.key()) { return Err("busy".into()); }
    let guard = acpp::try_one_at_a_time(plan.key()).ok_or("busy")?;
    if job.stopped() { return Err("cancelled".into()); }
    let server = plan.open(&guard, Some(&job.cancel)).map_err(|_| "server_unavailable")?;
    let config = server.config();
    if config.backend != backend || profile.actual_device != config.device {
        return Err("target_conflict".into());
    }
    let entry = server_model(&config.models, &path)?;
    let mut row = json!({});
    let instance = acpp::instance_config(&server).map_err(|_| "generation_changed")?;
    crate::components::capabilities::check_speech(&instance, entry, &mut row, build, &job.cancel.stopped)
        .map_err(|_| "probe_failed")?;
    if row["actual_device"] != profile.actual_device || row["backend"] != address["planned_backend"] {
        return Err("target_conflict".into());
    }
    if !threshold_supported(&row) { return Err("missing_contract".into()); }
    lease.confirm(generation, true).map_err(|_| "generation_changed")?;
    let result = evaluate(&job.pcm, RATE as u32, Some(8000), job.threshold, &|| job.stopped(), |samples, threshold| {
        let audio = crate::audio::wavio::encode_wav(samples, RATE as i32, 1);
        let encoded = base64::engine::general_purpose::STANDARD.encode(audio);
        if job.stopped() { return Err("cancelled".into()); }
        server.run_task(MODEL, json!({
            "audio_base64":encoded, "options":{"threshold":threshold.to_string()}
        }), &job.cancel.stopped).map_err(|_| "turn_request_failed".to_owned())
    })?;
    if !server.alive() { return Err("generation_changed".into()); }
    plan.dispatch(|_| Ok(())).map_err(|_| "selection_changed")?;
    drop(guard);
    let current = Sessions::pin_live(&job.root, &job.models).map_err(|_| "snapshot_unavailable")?;
    if current.acquire(MODEL).map_err(|_| "generation_changed")?.generation() != generation
        || !current.same_live_plan(&pinned, MODEL, acpp::backend_key(backend)).map_err(|_| "selection_changed")?
    {
        return Err("generation_changed".into());
    }
    Ok(result)
}

struct Pause {
    held: Option<acpp_server::Backend>,
    root: std::path::PathBuf,
    models: std::path::PathBuf,
    pcm: Vec<f32>,
    threshold: f64,
    stop: Arc<AtomicBool>,
    cancel: Arc<LiveStop>,
    reply: mpsc::Sender<Result<bool, String>>,
}

impl Pause {
    fn stopped(&self) -> bool {
        self.stop.load(Ordering::Acquire) || self.cancel.stopped.load(Ordering::Acquire)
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
                if !(0.0..=1.0).contains(&threshold) { return Err("unsupported_mode"); }
                if self.busy.swap(true, Ordering::AcqRel) { return Err("busy"); }
                let (reply, answer) = mpsc::channel();
                let cancel = Arc::new(LiveStop::default());
                let job = Pause {
                    root, models, held, pcm: pcm16k, threshold, stop: stop.clone(), cancel: cancel.clone(), reply,
                };
                if self.sender.try_send(job).is_err() {
                    self.busy.store(false, Ordering::Release);
                    return Err("worker_unavailable");
                }
                // Live currently accepts one final answer per pause. Never wait past its extra silence window.
                let deadline = Instant::now() + Duration::from_millis(800);
                loop {
                    let result = answer.recv_timeout(Duration::from_millis(5));
                    let interrupted = stopped();
                    if interrupted || Instant::now() >= deadline {
                        cancel.stopped.store(true, Ordering::Release);
                        return if interrupted { Err("cancelled") } else { Err("turn_timeout") };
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

    fn route() -> Value {
        let mut row = json!({
            "engine":"audio.cpp", "family":"smart_turn", "model":MODEL, "task":"turn",
            "mode":"offline", "release_id":REVISION, "protocol":PROTOCOL, "abi":"gguf",
            "generation":"test", "planned_backend":"cpu", "backend":"cpu", "request_params":["threshold"],
            "actual_device":0, "available":true, "running":true, "usable":true, "installed":true,
            "files":[{"role":"weights","fileId":"smart-turn-weights","bytes":WEIGHT_BYTES,"missing":false}]
        });
        row["route_id"] = route_id(&row).into();
        row["packages"] = json!([{
            "unitId":MODEL,"installed":true,"selected":true,"variant":"f32","generation":"test",
            "release_id":REVISION,"protocol":PROTOCOL,"abi":"gguf","files":row["files"],"route_id":row["route_id"]
        }]);
        row
    }

    #[test]
    fn eng_routes_smart_turn_requires_the_saved_weights_and_offline_contract() {
        let root = tempfile::tempdir().unwrap();
        let path = acpp::smart_turn_gguf(root.path());
        let mut entries = [acpp_server::ModelEntry {
            id: MODEL.into(), family: "smart_turn".into(), task: "turn".into(),
            mode: acpp_server::Mode::Offline, path: root.path().join("smart-turn-v3.2-Q8_0.gguf"),
            load_options: Default::default(), session_options: Default::default(),
            default_request_options: Default::default(), busy_timeout_ms: None, output_rate: None,
        }];
        assert_eq!(server_model(&entries, &path).err(), Some("generation_changed"));
        entries[0].path = path.clone();
        assert!(server_model(&entries, &path).is_ok());
        entries[0].family = "sava".into();
        assert_eq!(server_model(&entries, &path).err(), Some("unsupported_mode"));
        entries[0].family = "smart_turn".into();
        entries[0].mode = acpp_server::Mode::Streaming;
        assert_eq!(server_model(&entries, &path).err(), Some("unsupported_mode"));
        let row = route();
        let saved = route_id(&row);
        let profile: LiveProfile = serde_json::from_value(json!({"turn":saved})).unwrap();
        let (_, snapshot, plan) = profile.handler(&[row], &saved, "turn").unwrap();
        assert!(matches!(plan(&snapshot, &|| true), Err("cancelled")));
    }

    #[test]
    fn eng_routes_smart_turn_live_resolves_only_the_verified_offline_turn() {
        let row = route();
        let profile = LiveProfile::default();
        let id = row["route_id"].as_str().unwrap();
        let mut rows = [row.clone()];
        crate::engines::profiles::describe(&mut rows);
        assert_eq!(rows[0]["profile_slug"], "tcpp_turn");
        assert_eq!(rows[0]["live_stage"], "turn");
        let (_, snapshot, plan) = profile.handler(&rows, id, "turn").unwrap();
        assert!(plan(&snapshot, &|| true).is_err());
        let mut detector = plan(&snapshot, &|| false).unwrap();
        assert!(detector.process(LiveFrame::Recognize { pcm16k: vec![0.1], lang: "ru".into() }, &|| false).is_err());
        assert!(matches!(detector.process(LiveFrame::Reset, &|| false), Ok(LiveResult::Done)));
        let dir = tempfile::tempdir().unwrap();
        let frame = |stop| LiveFrame::Turn {
            root: dir.path().into(), models: dir.path().join("models"), pcm16k: vec![0.1],
            threshold: 0.72, held: None, stop: Arc::new(AtomicBool::new(stop)),
        };
        assert!(matches!(detector.process(frame(true), &|| false), Err("cancelled")));
        assert!(matches!(detector.process(frame(false), &|| false), Ok(LiveResult::Turn(Err(_)))));
        for (field, value) in [
            ("release_id", json!("another")), ("profile_stage", json!("asr")),
            ("actual_device", json!(1)), ("installed", json!(false)), ("generation", json!("other")),
            ("abi", json!("legacy")), ("mode", json!("streaming")), ("files", json!([])),
            ("request_params", json!([])), ("packages", json!([])), ("variant", json!("q8_0")),
        ] {
            let mut bad = row.clone();
            bad[field] = value;
            assert!(profile.handler(&[bad], id, "turn").is_err(), "{field}");
        }
    }

    #[test]
    fn eng_routes_smart_turn_rechecks_the_selected_physical_target_and_memory() {
        let mut row = route();
        let profile = LiveProfile::default();
        let id = route_id(&row);
        let accepts = |row: &Value| profile.handler(std::slice::from_ref(row), &id, "turn").is_ok();
        row["targets"] = json!([
            {"targetId":"first","kind":"cpu","backend":"cpu","state":"ready","requiredBytes":3,"availableBytes":4},
            {"targetId":"second","kind":"cpu","backend":"cpu","state":"ready","requiredBytes":3,"availableBytes":2}
        ]);
        row["revision"] = json!("rev1");
        row["packages"][0]["revision"] = json!("rev1");
        assert!(!accepts(&row));
        row["requestedTargetId"] = json!("first");
        row["plannedTargetId"] = json!("first");
        row["runningTargetId"] = json!("first");
        row["packages"][0]["targetId"] = json!("first");
        assert!(accepts(&row));
        row["requestedTargetId"] = json!("second");
        row["plannedTargetId"] = json!("second");
        row["packages"][0]["targetId"] = json!("second");
        assert!(!accepts(&row));
        row["runningTargetId"] = json!("second");
        assert!(!accepts(&row));
        row["targets"][1]["availableBytes"] = json!(4);
        assert!(accepts(&row));
    }

    #[test]
    fn eng_routes_smart_turn_incompatible_audio_and_threshold_never_reach_run() {
        for (pcm, rate, limit, threshold) in [
            (vec![], 16000, None, 0.5),
            (vec![f32::NAN], 16000, None, 0.5),
            (vec![0.1], 16000, Some(0), 0.5),
            (vec![0.1], 8000, None, 0.5),
            (vec![0.1], 16000, None, -0.1),
            (vec![0.1], 16000, None, 1.1),
            (vec![0.1], 16000, None, f64::NAN),
        ] {
            assert!(evaluate(&pcm, rate, limit, threshold, &|| false, |_, _| unreachable!()).is_err());
        }
    }

    fn frame(stop: Arc<AtomicBool>, sample: f32) -> LiveFrame {
        LiveFrame::Turn {
            root: Default::default(), models: Default::default(), pcm16k: vec![sample],
            threshold: 0.73, held: None, stop,
        }
    }

    #[test]
    fn eng_routes_smart_turn_a_cancelled_pause_cannot_feed_the_next_one() {
        let (release, wait) = mpsc::channel();
        let interrupted = Arc::new(AtomicBool::new(false));
        let mut worker = PauseWorker::start(move |job| {
            assert_eq!(job.threshold, 0.73);
            if job.pcm == [0.1] {
                job.stop.store(true, Ordering::Release);
                wait.recv_timeout(Duration::from_secs(2)).unwrap();
                assert!(job.cancel.stopped.load(Ordering::Acquire));
                return Ok(true);
            }
            Ok(false)
        }).unwrap();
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
    fn eng_routes_smart_turn_timeout_aborts_only_this_request() {
        let mut worker = PauseWorker::start(|job| {
            if job.pcm == [0.1] {
                let deadline = Instant::now() + Duration::from_secs(3);
                while !job.cancel.stopped.load(Ordering::Acquire) {
                    assert!(Instant::now() < deadline);
                    std::thread::sleep(Duration::from_millis(2));
                }
                return Ok(true);
            }
            Err("busy".into())
        }).unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        assert!(matches!(worker.process(frame(stop.clone(), 0.1), &|| false), Err("turn_timeout")));
        assert!(!stop.load(Ordering::Acquire));
        let deadline = Instant::now() + Duration::from_secs(2);
        while worker.busy.load(Ordering::Acquire) {
            assert!(Instant::now() < deadline);
            std::thread::yield_now();
        }
        assert!(matches!(worker.process(frame(stop, 0.2), &|| false), Ok(LiveResult::Turn(Err(e))) if e == "busy"));
    }

    #[test]
    fn eng_routes_smart_turn_only_the_tail_is_scored_once_at_the_confirmed_threshold() {
        for (length, limit, expected) in [(4000, 8000, 4000), (150000, 9000, 128000), (128000, 500, 8000)] {
            let mut pcm = vec![0.1; length];
            pcm[length - expected] = 0.9;
            assert!(evaluate(&pcm, 16000, Some(limit), 0.73, &|| false, |samples, threshold| {
                assert_eq!(samples, &pcm[length - expected..]);
                assert_eq!(threshold, 0.73);
                Ok(json!({"result":{"custom_schema_output":{"schema":"smart_turn.v1",
                    "data":{"probability":0.9,"complete":true}}}}))
            }).unwrap());
        }
        for threshold in [0.0, 0.73, 1.0] {
            assert!(!evaluate(&[0.1], 16000, None, threshold, &|| false, |_, _| {
                Ok(json!({"custom_schema_output":{"schema":"smart_turn.v1","data":{"probability":threshold,"complete":false}}}))
            }).unwrap());
        }
    }

    #[test]
    fn eng_routes_smart_turn_invalid_or_superseded_answers_never_end_a_phrase() {
        assert!(evaluate(&[0.2], 16000, None, 0.5, &|| false, |_, _| {
            Ok(json!({"custom_schema_output":{"schema":"sava","data":{"probability":0.9,"complete":true}}}))
        }).is_err());
        assert!(evaluate(&[0.2], 16000, None, 0.5, &|| false, |_, _| {
            Ok(json!({"custom_schema_output":{"data":{"probability":0.9,"complete":true}}}))
        }).is_err());
        for data in [
            json!({}), json!({"complete":true}), json!({"probability":0.9}),
            json!({"probability":f64::NAN,"complete":true}), json!({"probability":-0.1,"complete":false}),
            json!({"probability":1.1,"complete":true}), json!({"probability":0.5,"complete":true}),
            json!({"probability":0.9,"complete":false}), json!({"probability":"0.9","complete":true}),
        ] {
            assert!(evaluate(&[0.2], 16000, None, 0.5, &|| false, |_, _| {
                Ok(json!({"custom_schema_output":{"schema":"smart_turn.v1","data":data}}))
            }).is_err());
        }
        let stop = AtomicBool::new(false);
        let late = evaluate(&[0.2], 16000, None, 0.5, &|| stop.load(Ordering::Acquire), |_, _| {
            stop.store(true, Ordering::Release);
            Ok(json!({"custom_schema_output":{"schema":"smart_turn.v1","data":{"probability":0.8,"complete":true}}}))
        });
        assert_eq!(late.unwrap_err(), "cancelled");
    }
}
