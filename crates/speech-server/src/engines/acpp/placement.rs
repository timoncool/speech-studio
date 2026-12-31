use super::*;
use crate::app::component_sessions::devices::{DeviceLease, PhysicalLease, Resources};
use crate::components::capabilities;
use crate::engines::{hw, models as settings, profiles};
use acpp_server::{DeviceIntent, DeviceKey};
use hw::{Availability, LocalDevice, MemoryGroup};
use serde_json::json;
use std::num::NonZeroU64;
use std::sync::atomic::AtomicU64;

// During a proposal we must probe the physical lane that will receive
// the binding. A backend-only child cannot attest a per-device launch.
// This temporary address is scoped to one synchronous probe, never a job.
struct ProbeLane {
    route: String,
    target: String,
    inventory: Arc<hw::LocalInventory>,
}

tokio::task_local! {
    static PROBE: ProbeLane;
}

pub(crate) fn probe_target(route: &str) -> Option<String> {
    PROBE.try_with(|p| (p.route == route).then(|| p.target.clone())).ok().flatten()
}

pub(crate) fn probe_lane<T>(route: &str, target: &str, inventory: &Arc<hw::LocalInventory>,
    work: impl FnOnce() -> Result<T, &'static str>) -> Result<T, &'static str> {
    if !Arc::ptr_eq(inventory, &hw::local_inventory()) { return Err("selection_changed"); }
    PROBE.sync_scope(ProbeLane { route: route.into(), target: target.into(), inventory: inventory.clone() }, work)
}

pub(crate) struct DeviceSession {
    pub server: Arc<Server>,
    _gate: MutexGuard<'static, ()>,
}

impl DeviceSession {
    pub(crate) fn current(build: Build, target: Option<&str>, turn: Option<&str>) -> Result<Option<Arc<Server>>, String> {
        let backend = build.backend();
        let Some(target) = target else {
            return Ok(if turn.is_some() {
                acpp_server::SERVERS.running_turn(backend)
            } else { acpp_server::SERVERS.running(backend) });
        };
        let Some(slot) = addresses().into_iter().find(|s| s.target == turn.unwrap_or(target)) else { return Ok(None) };
        let current = slot.current.try_lock().map_err(|_| "busy")?;
        let Some(r) = current.as_ref() else { return Ok(None) };
        let server = running(r.key, &r.config)?;
        Ok(server.filter(|s| s.pid() == r.pid && s.config().backend == backend))
    }

    pub(crate) fn release_probe(server: &Arc<Server>, id: &str) -> Result<(), String> {
        if let Some(address) = address(server) { release(address, server, &[id])?; }
        Ok(())
    }

    pub(crate) fn wait_recognition(target: &str, check: impl Fn() -> Result<(), String>) -> Result<(), String> {
        if let Some(slot) = addresses().into_iter().find(|s| s.target == target) {
            slot.pending.wait(check)?;
        }
        Ok(())
    }

    pub(crate) fn recognition_target(repo: &Path, build: Build, model: &str, snapshot: &JobSnapshot)
        -> Result<Option<String>, String>
    {
        let (_, target) = destination(&config(repo, Vec::new(), build), model, snapshot)?;
        check_external(std::env::var_os("SPEECH_STUDIO_AUDIOCPP_SERVER").is_some(), target.is_some())?;
        Ok(target)
    }

    pub(crate) fn recognition(repo: &Path, library: &Path, build: Build, model: &str,
        snapshot: &JobSnapshot, target: &Option<String>, stop: &AtomicBool,
        _held: &MutexGuard<'_, ()>) -> Result<Arc<Server>, String>
    {
        let call = Call { target: target.clone(), stop, addressed: true, tiny_profile: None };
        launch_bound(repo, config(repo, models(library), build), build, model, snapshot, None, Some(&call))
    }
}

pub(super) struct Call<'a> {
    target: Option<String>,
    stop: &'a AtomicBool,
    addressed: bool,
    tiny_profile: Option<(acpp_server::Mode, Option<&'a str>)>,
}

impl<'a> Call<'a> {
    pub(super) fn recognition_lane(&self) -> bool { self.addressed }

    pub(super) fn targeted(&self) -> bool { self.target.is_some() }

    pub(super) fn backend(stop: &'a AtomicBool) -> Self {
        Self { target: None, stop, addressed: false, tiny_profile: None }
    }
}

/// Hold this through the final response or the end of a Live stream.
pub(crate) fn open_device(repo: &Path, library: &Path, build: Build, model: &str,
    snapshot: &JobSnapshot, stop: &AtomicBool) -> Result<DeviceSession, String>
{
    let repo = server_root(repo, library, build, model)?;
    let config = config(&repo, models(library), build);
    let (held, call) = acquire(&config, model, snapshot, stop)?;
    let server = launch_bound(&repo, super::config(&repo, models(library), build), build, model, snapshot, None, Some(&call))?;
    Ok(DeviceSession { server, _gate: held })
}

pub(super) fn acquire<'a>(config: &ServerConfig, model: &str, snapshot: &JobSnapshot, stop: &'a AtomicBool)
    -> Result<(MutexGuard<'static, ()>, Call<'a>), String>
{
    acquire_mode(config, model, snapshot, stop, None, &|| false)
}

pub(super) fn acquire_mode<'a>(config: &ServerConfig, model: &str, snapshot: &JobSnapshot, stop: &'a AtomicBool,
    tiny_profile: Option<(acpp_server::Mode, Option<&'a str>)>, cancelled: &dyn Fn() -> bool)
    -> Result<(MutexGuard<'static, ()>, Call<'a>), String>
{
    let preliminary = Call { target:None, stop, addressed:false, tiny_profile };
    let placement = resolve(config, model, snapshot, Some(&preliminary))?;
    let target = if let Some(placement) = placement {
        let slot = slot(&placement.target, &placement.group)?;
        slot.pending.wait(|| {
            if cancelled() { return Err("cancelled".into()); }
            checked(stop)
        })?;
        Some(placement.target)
    } else {
        None
    };
    let key = target.as_deref().unwrap_or(backend_key(config.backend));
    let held = wait_for_gate(key, stop, cancelled)?;
    Ok((held, Call { target, stop, addressed: true, tiny_profile }))
}

fn destination(config: &ServerConfig, model: &str, snapshot: &JobSnapshot)
    -> Result<(String, Option<String>), String>
{
    destination_for(config, model, snapshot, None)
}

fn destination_for(config: &ServerConfig, model: &str, snapshot: &JobSnapshot,
    tiny_profile: Option<(acpp_server::Mode, Option<&str>)>)
    -> Result<(String, Option<String>), String>
{
    let model = if model.starts_with("higgs-custom-") { HIGGS } else { model };
    let spec = capabilities::audio_specs().into_iter().find(|s| s.0 == model)
        .or_else(|| profiles::analysis::asset(model).map(|a| (a.route.model, a.route.family, a.route.task, a.route.mode)))
        .or_else(|| profiles::slots::tts_models().find(|route| route.model == model)
            .map(|route| (route.model, route.family, route.task, route.mode)))
        .or_else(|| (model == mat3::MAT).then_some((mat3::MAT, "mat_tts_v3", "tts", acpp_server::Mode::Streaming)));
    let row = if let Some((id, family, task, mode)) = spec {
        json!({"engine":"audio.cpp", "family":family, "task":task, "mode":mode, "model":id,
            "planned_backend":backend_key(config.backend)})
    } else {
        let entry = config.models.iter().find(|m| m.id == model).ok_or("model_missing")?;
        // The UI distinguishes file/Live profiles, even though both issue
        // offline transcription requests against the exact same GGUF entry.
        let tiny = entry.family == "tinyasr";
        let engine = if tiny { "tinyasr" } else { "audio.cpp" };
        let mode = if tiny { tiny_profile.map_or(entry.mode, |(mode, _)| mode) } else { entry.mode };
        json!({"engine":engine, "family":entry.family, "task":entry.task, "mode":mode,
            "model":entry.id, "planned_backend":backend_key(config.backend)})
    };
    let route = profiles::route_id(&row);
    let plan = snapshot.audio_assignment(&route).map_err(|e| e.to_string())?;
    let target = if let Some(proposed) = probe_target(&route) {
        Some(proposed)
    } else if let Some(plan) = plan {
        Some(plan.candidate.target_id.clone())
    } else {
        let stage = settings::audio_stage(row["task"].as_str().ok_or("unsupported_mode")?);
        let binding = snapshot.audio_stage_binding(stage).map_err(|e| e.to_string())?;
        let current = stage_target(&binding)?;
        if tiny_profile.is_some_and(|(_, expected)| current.as_deref() != expected) {
            return Err("selection_changed".into());
        }
        current
    };
    Ok((route, target))
}

pub(in crate::engines) fn voice_stage_target(root: &Path) -> Result<Option<String>, String> {
    let binding = settings::stage_binding(root, "tts_backend").map_err(|e| e.to_string())?;
    if matches!(binding[0].as_str(), Some("gpu" | "auto")) && binding[1]["indexed"] != true {
        let selection = settings::try_load_selection(root).map_err(|e| e.to_string())?;
        if selection.get("gpu_index").is_some_and(|index| index != "auto" && !index.is_null()) {
            return Err("unavailable".into());
        }
    }
    stage_target(&binding)
}

pub(in crate::engines) fn stage_target(binding: &Value) -> Result<Option<String>, String> {
    let saved = &binding[1];
    if !saved.is_null() && saved["backend"] != binding[0] {
        return Err("selection_changed".into());
    }
    match binding[0].as_str() {
        Some("gpu" | "vulkan") if !saved.is_null() => Ok(Some(saved["target"].as_str().ok_or("device_missing")?.into())),
        Some("auto") if saved["indexed"] == true => Ok(Some(saved["target"].as_str().ok_or("device_missing")?.into())),
        _ => Ok(None),
    }
}

#[derive(Clone, Debug, PartialEq)]
pub(in crate::engines) struct VoicePlacement {
    pub(in crate::engines) target: Option<String>,
    pub(in crate::engines) build: Build,
    plan: Option<uuid::Uuid>,
    generations: Vec<String>,
    pub(in crate::engines) weights: Option<PathBuf>,
}

impl VoicePlacement {
    pub(in crate::engines) fn wait(&self, check: impl Fn() -> Result<(), String>) -> Result<(), String> {
        if let Some(target) = &self.target {
            if let Some(slot) = addresses().into_iter().find(|slot| &slot.target == target) {
                slot.pending.wait(check)?;
            }
        }
        Ok(())
    }

    pub(in crate::engines) fn verify(&self, target: Option<&str>, build: Build, plan: Option<uuid::Uuid>) -> Result<(), String> {
        if self.target.as_deref() != target || self.build != build || self.plan != plan {
            return Err("selection_changed".into());
        }
        Ok(())
    }

    pub(in crate::engines) fn capture(root: &Path, build: Build, model: &str, unit: &str) -> Result<Self, String> {
        let snapshot = crate::jobs::current_components();
        let mut generations = Vec::new();
        let mut weights = None;
        let mut plan = None;
        let target = if let Some(snapshot) = &snapshot {
            let (route, target) = destination(&config(root, Vec::new(), build), model, snapshot)?;
            if let Some(assignment) = snapshot.audio_assignment(&route).map_err(|e| e.to_string())? {
                plan = Some(assignment.plan_id());
                generations.push(assignment.generation.clone());
            }
            target
        } else {
            voice_stage_target(root)?
        };
        if snapshot.is_some() && plan.is_none() && target != voice_stage_target(root)? {
            return Err("selection_changed".into());
        }
        check_external(std::env::var_os("SPEECH_STUDIO_AUDIOCPP_SERVER").is_some(), target.is_some())?;
        let actual = match &target {
            Some(target) => resolve_target(target, build.backend())?.0,
            None => build,
        };
        if let Some(snapshot) = &snapshot {
            for component in [unit, server_unit(actual)] {
                if component.is_empty() { continue; }
                if let Some(lease) = selected(snapshot, component)? {
                    if component == unit && model == HIGGS && std::env::var_os("SPEECH_STUDIO_HIGGS_MODEL").is_none() {
                        let quant = match unit {
                            "higgs" => "q8_0",
                            "higgs-q6_k" => "q6_k",
                            "higgs-q4_k_m" => "q4_k_m",
                            _ => return Err("missing_release".into()),
                        };
                        weights = Some(lease.lookup(&format!("models/higgs-{quant}/{quant}.gguf")).map_err(|e| e.to_string())?);
                    }
                    generations.push(format!("{component}:{}", lease.generation()));
                }
            }
        }
        Ok(Self { target, build: actual, plan, generations, weights })
    }
}

pub(super) struct Placement {
    pub(super) build: Build,
    target: String,
    route: String,
    group: MemoryGroup,
    resources: Resources,
    mask: Option<hw::cards::ChildMask>,
}

pub(super) fn check_external(external: bool, targeted: bool) -> Result<(), String> {
    if external && targeted { Err("external_server".into()) } else { Ok(()) }
}

pub(super) fn resolve(config: &ServerConfig, model: &str, snapshot: &JobSnapshot, call: Option<&Call<'_>>)
    -> Result<Option<Placement>, String>
{
    let (route, target) = destination_for(config, model, snapshot, call.and_then(|c| c.tiny_profile))?;
    if call.is_some_and(|c| c.addressed && c.target != target) { return Err("selection_changed".into()); }
    let external = std::env::var_os("SPEECH_STUDIO_AUDIOCPP_SERVER").is_some();
    check_external(external, target.is_some())?;
    let Some(target) = target else { return Ok(None) };
    let (build, group, resources, mask) = resolve_target(&target, config.backend)?;
    Ok(Some(Placement { build, target, route, group, resources, mask }))
}

fn resolve_target(target: &str, backend: Backend)
    -> Result<(Build, MemoryGroup, Resources, Option<hw::cards::ChildMask>), String>
{
    if settings::LAUNCH.get().is_some_and(|l| !l.unchanged()) { return Err("visibility_changed".into()); }
    let inventory = match PROBE.try_with(|p| p.inventory.clone()) {
        Ok(current) if Arc::ptr_eq(&current, &hw::local_inventory()) => current,
        Ok(_) => return Err("selection_changed".into()),
        Err(_) => hw::refresh_local_inventory(),
    };
    let resources = Resources::read(&inventory, target, None)
        .map_err(|e| e.to_string())?;
    let device = resources.device.as_ref().ok_or("identity_unknown")?;
    let group = inventory.memory_group(device).map_err(|_| "identity_unknown")?;
    let (build, mask) = match inventory.resolve(device).map_err(|_| "device_missing")? {
        LocalDevice::Cuda(card) => {
            let Availability::Available(cuda) = &inventory.cuda else { return Err("device_missing".into()) };
            let build = speech_setup::build::build_for_card(card.compute.ok_or("device_unknown")?,
                cuda.cuda_driver.ok_or("device_unknown")?).ok_or("backend_unavailable")?;
            let id = card.id.as_ref().ok_or("identity_unknown")?;
            let mask = hw::cards::child_mask(id).map_err(|_| "visibility_changed")?;
            (build, Some(mask))
        }
        LocalDevice::Cpu => (Build::Cpu, None),
        LocalDevice::Vulkan(_) => (Build::Vulkan, None),
        LocalDevice::MetalAndCpu => return Err("mixed_execution".into()),
    };
    if build.backend() != backend { return Err("backend_conflict".into()); }
    Ok((build, group, resources, mask))
}

fn token() -> NonZeroU64 {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    NonZeroU64::new(NEXT.fetch_add(1, Ordering::Relaxed)).expect("audio address exhausted")
}

pub(super) struct Slot {
    target: String,
    pub(super) physical: NonZeroU64,
    group: MemoryGroup,
    pub(super) pending: Arc<UnloadPool>,
    current: Mutex<Option<Resident>>,
}

static SLOTS: Mutex<Vec<Arc<Slot>>> = Mutex::new(Vec::new());

pub(super) fn slot(target: &str, group: &MemoryGroup) -> Result<Arc<Slot>, String> {
    let mut slots = SLOTS.lock().map_err(|_| "device_registry_failed")?;
    if let Some(slot) = slots.iter().find(|s| s.target == target) {
        if &slot.group != group { return Err("device_changed".into()); }
        return Ok(slot.clone());
    }
    let pending = slots.iter().find(|s| &s.group == group).map(|s| s.pending.clone()).unwrap_or_default();
    let slot = Arc::new(Slot { target: target.into(), physical: token(), group: group.clone(),
        pending, current: Mutex::new(None) });
    slots.push(slot.clone());
    Ok(slot)
}

struct Pins {
    model: String,
    device: Option<DeviceLease>,
    _physical: Option<PhysicalLease>,
    _components: Vec<Arc<Lease>>,
}

struct Resident {
    key: DeviceKey,
    config: ServerConfig,
    instance: PathBuf,
    executable: speech_setup::FileIdentity,
    pid: u32,
    backend_gate: bool,
    pins: Vec<Pins>,
}

fn running(key: DeviceKey, config: &ServerConfig) -> Result<Option<Arc<Server>>, String> {
    acpp_server::SERVERS.running_on(key, config).map_err(|e| localize(&e))
}

fn checked(stop: &AtomicBool) -> Result<(), String> {
    if stop.load(Ordering::Acquire) { return Err(crate::jobs::CANCELLED.into()); }
    crate::jobs::check_cancelled()?;
    tts_host::remaining(Duration::MAX).map(|_| ())
}

pub(super) fn prepare(command: &mut std::process::Command, intent: &DeviceIntent,
    apply: impl FnOnce(&mut std::process::Command) -> Result<(), hw::cards::Error>)
{
    // get_on checks the intent between the infallible prepare hook and spawn.
    if apply(command).is_err() {
        intent.cancelled.store(true, Ordering::Release);
    }
}

pub(super) fn instance_path(command: &std::process::Command) -> Result<PathBuf, String> {
    let mut args = command.get_args();
    if args.next() != Some(std::ffi::OsStr::new("--config")) {
        return Err("generation_changed".into());
    }
    args.next().map(PathBuf::from).ok_or_else(|| "generation_changed".into())
}

fn start_child(key: DeviceKey, config: &ServerConfig, mask: Option<&hw::cards::ChildMask>,
    stop: &AtomicBool, instance: Option<PathBuf>) -> Result<(Arc<Server>, PathBuf), String>
{
    if (config.backend == Backend::Cuda) != mask.is_some() { return Err("visibility_changed".into()); }
    let ready = tts_host::remaining(READY_WITHIN)?;
    let intent = DeviceIntent::default();
    let job = crate::jobs::current();
    let failed = AtomicBool::new(false);
    let path = std::cell::RefCell::new(instance);
    std::thread::scope(|scope| {
        let (done, finished) = std::sync::mpsc::channel::<()>();
        let cancel = &intent.cancelled;
        scope.spawn(move || {
            while let Err(std::sync::mpsc::RecvTimeoutError::Timeout) = finished.recv_timeout(Duration::from_millis(25)) {
                if stop.load(Ordering::Acquire) || job.as_ref().is_some_and(|j| j.is_cancelled()) {
                    cancel.store(true, Ordering::Release);
                    break;
                }
            }
        });
        let result = acpp_server::SERVERS.get_on(key, config, ready, &|cmd| {
            match instance_path(cmd) {
                Ok(file) => *path.borrow_mut() = Some(file),
                Err(_) => {
                    intent.cancelled.store(true, Ordering::Release);
                    return;
                }
            }
            if let Some(mask) = mask {
                prepare(cmd, &intent, |cmd| mask.apply_to(cmd).inspect_err(|_| failed.store(true, Ordering::Release)));
            }
        }, &intent);
        drop(done);
        if failed.load(Ordering::Acquire) { return Err("visibility_changed".into()); }
        let server = result.map_err(|e| localize(&e))?;
        Ok((server, path.into_inner().ok_or("generation_changed")?))
    })
}

pub(super) fn verify(config: &ServerConfig, model: &str, health: &Value, models: &Value)
    -> Result<(), String>
{
    if health.get("schema").is_some() || models.get("schema").is_some()
        || health.get("status").is_some_and(|s| s != "ok") {
        return Err("probe_failed".into());
    }
    let backend = backend_key(config.backend);
    if health["backend"] != backend { return Err("backend_unconfirmed".into()); }
    let mut matches = models["data"].as_array().ok_or("unknown_schema")?.iter().filter(|m| m["id"] == model);
    let entry = matches.next().ok_or("model_missing")?;
    if matches.next().is_some() || entry.get("schema").is_some() { return Err("unknown_schema".into()); }
    for row in [health, entry] {
        if row.get("backend").is_some_and(|v| v != backend)
            || row.get("device").is_some_and(|v| *v != config.device) {
            return Err("device_changed".into());
        }
    }
    let expected = config.models.iter().find(|m| m.id == model).ok_or("model_missing")?;
    let registered = json!(expected);
    for field in ["family", "task", "mode", "load_options", "session_options", "path"] {
        if entry.get(field).is_some_and(|v| *v != registered[field]) { return Err("generation_changed".into()); }
    }
    Ok(())
}

fn observe(server: &Arc<Server>, instance: &Path, key: DeviceKey, config: &ServerConfig, model: &str, stop: &AtomicBool)
    -> Result<(), String>
{
    if server.config() != config { return Err("generation_changed".into()); }
    let bytes = std::fs::read(instance).map_err(|e| e.to_string())?;
    let data: Value = serde_json::from_slice(&bytes).map_err(|e| e.to_string())?;
    if data["host"] != "127.0.0.1" || data["backend"] != backend_key(config.backend)
        || data["device"] != config.device || data["models"] != json!(config.models)
        || data["threads"] != config.threads {
        return Err("generation_changed".into());
    }
    let port = data["port"].as_u64().and_then(|p| u16::try_from(p).ok()).filter(|p| *p != 0).ok_or("probe_failed")?;
    let read = |endpoint: &str| -> Result<Value, String> {
        let bytes = request_local(&format!("http://127.0.0.1:{port}/{endpoint}"), None, Duration::from_secs(2), stop)?;
        serde_json::from_slice(&bytes).map_err(|e| e.to_string())
    };
    let health = read("health")?;
    let models = read("v1/models?include_spec=true&include_params=true")?;
    verify(config, model, &health, &models)?;
    if !running(key, config)?.is_some_and(|s| Arc::ptr_eq(&s, server))
        || std::fs::read(instance).map_err(|e| e.to_string())? != bytes {
        return Err("generation_changed".into());
    }
    crate::app::hub::device::observe(server, &health, &models);
    Ok(())
}

pub(super) fn activate<S>(
    start: impl FnOnce() -> Result<S, String>,
    observe: impl FnOnce(&S) -> Result<(), String>,
    confirm: impl FnOnce() -> Result<(), String>,
    reject: impl FnOnce(&S),
) -> Result<S, String> {
    let server = start()?;
    if let Err(error) = observe(&server).and_then(|_| confirm()) {
        reject(&server);
        return Err(error);
    }
    Ok(server)
}

impl Placement {
    pub(super) fn verify_voice(placement: Option<&Self>, build: Build, snapshot: &JobSnapshot) -> Result<(), String> {
        match placement {
            Some(selected) => {
                let plan = snapshot.audio_assignment(&selected.route).map_err(|e| e.to_string())?;
                tts_host::check_destination(Some(&selected.target), selected.build, plan.map(|p| p.plan_id()))
            }
            None => tts_host::check_destination(None, build, None),
        }
    }

    pub(super) fn start(self, mut config: ServerConfig, model: &str, snapshot: &JobSnapshot,
        leases: Vec<Arc<Lease>>, call: Option<&Call<'_>>) -> Result<Arc<Server>, String>
    {
        let fallback = AtomicBool::new(false);
        let job = crate::jobs::current();
        let stop = call.map(|c| c.stop).or_else(|| job.as_ref().and_then(|j| j.probe_stop())).unwrap_or(&fallback);
        // Distinct child and request gate, same allocation pool, device proof and visibility mask.
        let turn = call.filter(|c| c.addressed).and_then(|_| detector_gate(model, &self.target));
        let slot = slot(turn.as_deref().unwrap_or(&self.target), &self.group)?;
        let backend_gate = call.is_none_or(|c| !c.addressed);
        let _held = if call.is_some_and(|c| c.addressed) { None } else { Some(one_at_a_time_or_cancel(&slot.target, stop)?) };
        checked(stop)?;
        if !slot.pending.is_idle() { return Err("busy".into()); }
        let assignment = snapshot.audio_assignment(&self.route).map_err(|e| e.to_string())?;
        // A preview reserves physical resources, not the previous device
        // assignment: no published change before the confirmation POST.
        let plan = assignment.filter(|_| probe_target(&self.route).is_none());
        let executable = speech_setup::opened_identity(&std::fs::File::open(&config.exe).map_err(|e| e.to_string())?)
            .map_err(|e| e.to_string())?;
        let mut current = slot.current.lock().map_err(|_| "device_registry_failed")?;
        let mut key = DeviceKey { physical: slot.physical, mapping: slot.physical, package: token() };
        let mut warm = false;
        if let Some(old) = current.as_ref() {
            if let Some(server) = running(old.key, &old.config)? {
                config.data_dir.clone_from(&old.config.data_dir);
                if old.config == config && old.executable == executable && server.pid() == old.pid {
                    if !old.pins.is_empty() && old.backend_gate != backend_gate { return Err("busy".into()); }
                    key = old.key;
                    warm = true;
                } else if !old.pins.is_empty() {
                    return Err("busy".into());
                }
            } else {
                *current = None;
            }
        }
        if !warm {
            config.data_dir.push(format!("device-{}-{}", key.physical, key.package));
            if tts_host::controlled() { tts_host::server_session(None)?; }
        }
        let previous = current.as_ref().filter(|_| warm)
            .and_then(|r| r.pins.iter().find(|p| p.model == model));
        if let Some(pins) = previous {
            if pins.device.as_ref().map(|d| d.assignment().plan_id()) != plan.map(|p| p.plan_id()) {
                return Err("selection_changed".into());
            }
        }
        let pinned = previous.is_some();
        let instance = current.as_ref().filter(|_| warm).map(|r| r.instance.clone());
        drop(current);
        let mut device = None;
        let mut physical = None;
        let mut generation = None;
        if let Some(plan) = plan {
            let component = selected(snapshot, &plan.request.unit)?.ok_or("not_selected")?;
            if !leases.iter().any(|lease| Arc::ptr_eq(lease, &component)) { return Err("generation_changed".into()); }
            generation = Some(component.generation().to_owned());
            if !pinned {
                let expected = self.resources.device.as_ref().ok_or("identity_unknown")?;
                device = Some(snapshot.start_audio_device(&self.route, expected, self.mask.as_ref())
                    .map_err(|e| e.to_string())?);
            }
        } else if !pinned {
            physical = Some(self.resources.claim_audio().map_err(|e| e.to_string())?);
        }
        let (server, instance) = activate(
            || start_child(key, &config, self.mask.as_ref(), stop, instance),
            |(server, instance)| observe(server, instance, key, &config, model, stop),
            || {
                checked(stop)?;
                let (route, target) = destination_for(&config, model, snapshot, call.and_then(|c| c.tiny_profile))?;
                if route != self.route || target.as_deref() != Some(&self.target) {
                    return Err("selection_changed".into());
                }
                let file = std::fs::File::open(&config.exe).map_err(|e| e.to_string())?;
                if speech_setup::opened_identity(&file).map_err(|e| e.to_string())? != executable {
                    return Err("generation_changed".into());
                }
                for lease in &leases {
                    lease.confirm(lease.generation(), true).map_err(|e| e.to_string())?;
                }
                if let Some(device) = device.as_mut() {
                    device.confirm_audio(&self.target, generation.as_deref().ok_or("generation_changed")?)
                        .map_err(|e| e.to_string())?;
                }
                Ok(())
            },
            |(server, _)| if !warm { server.kill(); },
        )?;
        let mut current = slot.current.lock().map_err(|_| "device_registry_failed")?;
        if !warm {
            *current = Some(Resident { key, config, instance, executable, pid: server.pid(),
                backend_gate, pins: Vec::new() });
        }
        let resident = current.as_mut().ok_or("generation_changed")?;
        resident.backend_gate = backend_gate;
        if !resident.pins.iter().any(|pins| pins.model == model) {
            resident.pins.push(Pins { model: model.into(), device, _physical: physical, _components: leases });
        }
        Ok(server)
    }
}

pub(super) struct Address {
    slot: Arc<Slot>,
    backend_gate: bool,
}

fn addresses() -> Vec<Arc<Slot>> {
    SLOTS.lock().unwrap_or_else(|e| e.into_inner()).clone()
}

// Even a weak Server reference would prevent Dub from replacing the idle process.
static BACKEND_INSTANCES: Mutex<Vec<(Backend, bool, u32, PathBuf)>> = Mutex::new(Vec::new());

pub(super) fn record_instance(server: &Arc<Server>, path: PathBuf) -> Result<(), String> {
    let backend = server.config().backend;
    let mut instances = BACKEND_INSTANCES.lock().map_err(|_| "device_registry_failed")?;
    let detector = detector_config(server.config());
    instances.retain(|(kind, lane, _, _)| *kind != backend || *lane != detector);
    instances.push((backend, detector, server.pid(), path));
    Ok(())
}

pub(super) fn at_instance(mut config: ServerConfig, path: &Path) -> Result<ServerConfig, String> {
    config.data_dir = path.parent().ok_or("generation_changed")?.into();
    if config.config_path() != path { return Err("generation_changed".into()); }
    Ok(config)
}

/// Dub keeps the logical config as its reuse key, but writes each attempt in a private directory.
pub(crate) fn instance_config(server: &Arc<Server>) -> Result<ServerConfig, String> {
    let config = server.config().clone();
    if let Some(address) = address(server) {
        let current = address.slot.current.lock().map_err(|_| "device_registry_failed")?;
        let resident = current.as_ref().ok_or("generation_changed")?;
        if !running(resident.key, &config)?.is_some_and(|s| Arc::ptr_eq(server, &s)) {
            return Err("generation_changed".into());
        }
        return at_instance(config, &resident.instance);
    }
    if !running_legacy(&config).is_some_and(|s| Arc::ptr_eq(server, &s)) {
        return Err("generation_changed".into());
    }
    let instances = BACKEND_INSTANCES.lock().map_err(|_| "device_registry_failed")?;
    let (_, _, _, path) = instances.iter().find(|(backend, _, pid, _)| *backend == config.backend && *pid == server.pid())
        .ok_or("generation_changed")?;
    at_instance(config, path)
}

pub(super) fn address(server: &Arc<Server>) -> Option<Address> {
    for slot in addresses() {
        let current = slot.current.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(r) = current.as_ref().filter(|r| r.pid == server.pid() && &r.config == server.config()) {
            return Some(Address { slot: slot.clone(), backend_gate: r.backend_gate });
        }
    }
    None
}

pub(super) fn unload_exact<S>(actual: &Arc<S>, expected: &Arc<S>, ids: &[&str],
    unload: impl FnOnce(&Arc<S>, &[&str]) -> Result<(), String>) -> Result<bool, String>
{
    if !Arc::ptr_eq(actual, expected) || ids.is_empty() { return Ok(false); }
    unload(expected, ids)?;
    Ok(true)
}

fn release(address: Address, server: &Arc<Server>, ids: &[&str]) -> Result<(), String> {
    let _legacy = address.backend_gate.then(|| one_at_a_time(backend_key(server.config().backend)));
    let _gate = one_at_a_time(&address.slot.target);
    let mut current = address.slot.current.lock().map_err(|_| "device_registry_failed")?;
    let Some(r) = current.as_ref() else { return Ok(()) };
    if r.pid != server.pid() || r.backend_gate != address.backend_gate || &r.config != server.config() {
        return Ok(());
    }
    let Some(actual) = running(r.key, &r.config)? else {
        *current = None;
        return Ok(());
    };
    let ids: Vec<_> = ids.iter().copied().filter(|id| r.pins.iter().any(|p| p.model == *id)).collect();
    drop(current);
    if !unload_exact(&actual, server, &ids, unload_under_gate)? { return Ok(()); }
    let mut current = address.slot.current.lock().map_err(|_| "device_registry_failed")?;
    let resident = current.as_mut().ok_or("generation_changed")?;
    resident.pins.retain(|p| !ids.contains(&p.model.as_str()));
    if resident.pins.is_empty() {
        // The Dub registry needs unique ownership, including weak handles, before replacing a process.
        crate::app::hub::device::observe(server, &Value::Null, &Value::Null);
    }
    Ok(())
}

pub(super) fn defer(address: Address, server: Arc<Server>, ids: Vec<impl AsRef<str> + Send + 'static>, pin: impl Send + 'static) {
    let pool = address.slot.pending.clone();
    let work = move || {
        let _pin = pin;
        let ids: Vec<_> = ids.iter().map(AsRef::as_ref).collect();
        if let Err(error) = release(address, &server, &ids) {
            tracing::error!("audio.cpp unload: {error}");
        }
    };
    if let Err(error) = pool.start(work, |work| std::thread::Builder::new().name("acpp-unload".into()).spawn(work)) {
        tracing::error!("audio.cpp unload spawn: {error}");
    }
}

pub(super) fn unload(ids: &[&str]) {
    for slot in addresses() {
        let current = slot.current.lock().unwrap_or_else(|e| e.into_inner());
        let Some(r) = current.as_ref() else { continue };
        if !r.pins.iter().any(|p| ids.contains(&p.model.as_str())) { continue; }
        let address = Address { slot: slot.clone(), backend_gate: r.backend_gate };
        let server = running(r.key, &r.config);
        drop(current);
        if let Err(error) = server.and_then(|s| match s {
            Some(server) => release(address, &server, ids),
            None => {
                let _gate = one_at_a_time(&slot.target);
                let mut current = slot.current.lock().map_err(|_| "device_registry_failed")?;
                if let Some(resident) = current.as_ref() {
                    if running(resident.key, &resident.config)?.is_none() {
                        *current = None;
                    }
                }
                Ok(())
            },
        }) {
            tracing::error!("audio.cpp unload: {error}");
        }
    }
}
