//! One route identity for catalogued ASR, turn detection and diarization.
//! File names and logical units belong to the registration, not the caller.
use super::{slots::{self, Cancel, Check}, ProfileSnapshot};
use crate::app::component_sessions::{JobSnapshot, Lease};
use crate::engines::{acpp, asr::{self, ServerPlan}, models};
use acpp_server::{Backend, Mode, ModelEntry, Server};
use serde_json::Value;
use std::{path::Path, sync::Arc};

pub(crate) const UNIFIED: &str = "nemotron-labs-unified-asr-0.6b";
pub(crate) const UNIFIED_LIVE: &str = "nemotron-labs-unified-asr-0.6b-live";

#[derive(Clone, Copy)]
pub(crate) struct Asset {
    pub route: &'static slots::Route,
    pub unit: &'static str,
    pub member: &'static str,
}

pub(crate) fn assets() -> impl Iterator<Item = Asset> {
    slots::analysis_models().map(|(route, unit, member)| Asset { route, unit, member })
}

pub(crate) fn asset(server_id: &str) -> Option<Asset> {
    assets().find(|asset| asset.id() == server_id)
}


// Fetch through the exact backend or physical lane used by the caller.
// Capabilities reads do not start a process or occupy a model.
pub(crate) fn registered_id(row: &Value) -> Option<&'static str> {
    if row["engine"] != "audio.cpp" { return None; }
    let route = slots::analysis_route(row)?;
    Some(if route.model == UNIFIED && route.mode == Mode::Streaming { UNIFIED_LIVE } else { route.model })
}

pub(crate) fn describe_languages(row: &mut Value) {
    let Some(id) = registered_id(row) else { return };
    if row["task"] != "asr" { return; }
    let languages = match row["family"].as_str() {
        Some("cohere_asr2") => Some(&super::tcpp_cohere::LANGUAGES[..]),
        Some("parakeet_tdt") if matches!(id, UNIFIED | UNIFIED_LIVE) => Some(&super::tcpp_unified::LANGUAGES[..]),
        _ => acpp::SERVER_ASR.iter().find(|&&base| base == id || acpp::live_id(base) == Some(id))
            .and_then(|base| super::super::recognition::model(base)).map(|m| m.languages),
    };
    if let Some(codes) = languages {
        row["languages"] = serde_json::json!(codes);
        row["languageReason"] = Value::Null;
    }
}

fn weight_member(id: &'static str) -> Check<(&'static str, String)> {
    if let Some(asset) = asset(id) {
        return Ok((asset.unit, format!("models/{}", asset.member)));
    }
    let pair = if id == acpp::SMART_TURN {
        ("smart-turn", String::from("models/smart-turn/smart-turn-v3.2-f32.gguf"))
    } else {
        let base = acpp::SERVER_ASR.iter().find(|&&base| id == base || acpp::live_id(base) == Some(id))
            .ok_or("unsupported_model")?;
        super::super::recognition::recognition_member(base).map_err(|_| "unsupported_model")?
    };
    Ok(pair)
}

fn weight_entry(id: &'static str, path: &Path) -> Check<ModelEntry> {
    if let Some(asset) = asset(id) { return Ok(asset.entry(path)); }
    let library = path.parent().and_then(Path::parent).ok_or("invalid_layout")?;
    speech_engines::acpp::server_models(library, None, None).into_iter()
        .find(|entry| entry.id == id && entry.path == path).ok_or("model_missing")
}

/// Discovery may poll all installed profiles. Never acquire a launch lease or
/// re-hash gigabytes of unchanged model data for every route in that poll.
pub(crate) fn inspect_weights(id: &'static str, job: &JobSnapshot) -> Check<(ModelEntry, String)> {
    let (unit, member) = weight_member(id)?;
    let (generation, path) = job.inspect_member(unit, &member).map_err(|_| "verification_failed")?
        .ok_or("artifact_missing")?;
    Ok((weight_entry(id, &path)?, generation))
}

pub(crate) fn registered_weights(id: &'static str, job: &JobSnapshot) -> Check<(ModelEntry, Arc<Lease>)> {
    let (unit, member) = weight_member(id)?;
    let lease = job.acquire(unit).map_err(|_| "package_not_selected")?;
    let path = lease.lookup(&member).map_err(|_| "artifact_missing")?;
    Ok((weight_entry(id, &path)?, lease))
}

/// Only explicit activation and execution can start the local engine. The server
/// verifies the device mapping and uses the same leases and mask as inference.
pub(crate) fn prepare(root: &Path, library: &Path, id: &'static str, build: acpp_server::asset::Build,
    expected: &Path, job: JobSnapshot) -> Check<()>
{
    if !job.belongs_to(root, library) { return Err("generation_changed"); }
    let (entry, lease) = registered_weights(id, &job)?;
    if entry.path != expected { return Err("generation_changed"); }
    let plan = ServerPlan::new(root, library, build, id, job).map_err(|_| "selection_changed")?;
    plan.wait().map_err(|_| "busy")?;
    let guard = acpp::try_one_at_a_time(plan.key()).ok_or("busy")?;
    let server = plan.open(&guard, None).map_err(|_| "server_unavailable")?;
    let result = (|| {
        let config = acpp::instance_config(&server).map_err(|_| "generation_changed")?;
        crate::components::capabilities::check_speech(&config, &entry, &mut serde_json::json!({}), build,
            &std::sync::atomic::AtomicBool::new(false)).map_err(|_| "probe_failed")?;
        lease.confirm(lease.generation(), true).map_err(|_| "generation_changed")?;
        plan.dispatch(|_| Ok(())).map_err(|_| "selection_changed")?;
        Ok(())
    })();
    drop(guard);
    // A metadata probe has not loaded any weights. Release the physical binding
    // synchronously so a subsequent selection cannot race a pending unload.
    acpp::DeviceSession::release_probe(&server, id).map_err(|_| "busy")?;
    result
}

impl Asset {
    pub(crate) fn id(self) -> &'static str {
        if self.route.model == UNIFIED && self.route.mode == Mode::Streaming {
            UNIFIED_LIVE
        } else {
            self.route.model
        }
    }

    pub(crate) fn entry(self, path: &Path) -> ModelEntry {
        let mut entry = ModelEntry {
            id: self.id().into(), family: self.route.family.into(), task: self.route.task.into(),
            mode: self.route.mode, path: path.to_owned(), load_options: Default::default(),
            session_options: Default::default(), default_request_options: Default::default(),
            output_rate: None, busy_timeout_ms: None,
        };
        if self.route.model == UNIFIED {
            entry.session_options.insert("parakeet_tdt.require_unified".into(), "true".into());
            if self.route.mode == Mode::Streaming {
                set_window(&mut entry, 5600, 1040, 1040);
            }
        }
        entry
    }

    pub(crate) fn leased(self, job: &JobSnapshot) -> Check<(ModelEntry, Arc<Lease>)> {
        let lease = job.acquire(self.unit).map_err(|_| "package_not_selected")?;
        let path = lease.lookup(&format!("models/{}", self.member)).map_err(|_| "invalid_layout")?;
        Ok((self.entry(&path), lease))
    }
}

pub(crate) fn set_window(entry: &mut ModelEntry, left: u32, center: u32, right: u32) {
    for (key, ms) in [("left_context_sec", left), ("audio_chunk_duration_sec", center), ("right_context_sec", right)] {
        entry.session_options.insert(format!("parakeet_tdt.{key}"), (f64::from(ms)/1000.0).to_string().into());
    }
}

pub(super) fn with_asr_server<T>(profile: &ProfileSnapshot, id: &'static str, cancelled: Cancel<'_>,
    call: impl FnOnce(&Server) -> Check<T>) -> Check<T>
{
    let job = crate::jobs::current_components().ok_or("missing_contract")?;
    with_pinned_server(&job, profile, id, None, cancelled, call)
}

pub(super) fn with_analysis_server<T>(profile: &ProfileSnapshot, expected: &ModelEntry,
    cancelled: Cancel<'_>, call: impl FnOnce(&Server) -> Check<T>) -> Check<T>
{
    let job = crate::jobs::current_components().ok_or("missing_contract")?;
    let id = asset(&expected.id).ok_or("unsupported_model")?.id();
    with_pinned_server(&job, profile, id, Some(expected), cancelled, call)
}

pub(super) fn with_pinned_server<T>(job: &JobSnapshot, profile: &ProfileSnapshot, id: &'static str,
    expected: Option<&ModelEntry>, cancelled: Cancel<'_>, call: impl FnOnce(&Server) -> Check<T>) -> Check<T>
{
    if cancelled() { return Err("cancelled"); }
    let row = profile.selection.checked(Some(id))?;
    let root = job.studio_root();
    let library = crate::app::models_root(root);
    if !job.belongs_to(root, &library) { return Err("generation_changed"); }
    let stage = match row["task"].as_str() {
        Some("diar") => "diar_backend",
        Some("turn") => "tts_backend",
        Some("asr") => "asr_backend",
        _ => return Err("unsupported_stage"),
    };
    let build = acpp::build_for(models::server_choice(&library, stage)).map_err(|_| "backend_conflict")?;
    let backend = acpp::backend_key(build.backend());
    if row["planned_backend"] != backend { return Err("backend_conflict"); }
    let (mut entry, lease) = match asset(id) {
        Some(source) => source.leased(job)?,
        None if id == acpp::PARAKEET => {
            let (unit, member) = super::super::recognition::recognition_member(id).map_err(|_| "unsupported_model")?;
            let lease = job.acquire(unit).map_err(|_| "package_not_selected")?;
            let path = lease.lookup(&member).map_err(|_| "invalid_layout")?;
            (ModelEntry::parakeet_tdt(id, &path), lease)
        }
        _ => return Err("unsupported_model"),
    };
    if let Some(desired) = expected {
        if desired.family == "nemotron_3_diar" {
            entry.session_options.clone_from(&desired.session_options);
        }
        if *desired != entry { return Err("generation_changed"); }
    }
    let generation = profile.binding[3].as_str().ok_or("identity_unknown")?;
    if generation != lease.generation() { return Err("generation_changed"); }
    let plan = ServerPlan::new(root, &library, build, id, job.clone()).map_err(|_| "selection_changed")?
        .with_analysis(&entry).map_err(|_| "generation_changed")?;
    plan.check_profile(&profile.selection).map_err(|_| "target_conflict")?;
    let gate = asr::job_gate(plan.key(), || if cancelled() { Err("cancelled".into()) } else { Ok(()) })
        .map_err(|_| "cancelled")?;
    if cancelled() { return Err("cancelled"); }
    let server = plan.open(&gate, None).map_err(|_| "session_failed")?;
    let result = (|| {
        if cancelled() { return Err("cancelled"); }
        verify_server(server.config(), &entry, build.backend(), &profile.actual_device)?;
        lease.confirm(generation, true).map_err(|_| "generation_changed")?;
        let answer = call(&server);
        if cancelled() { return Err("cancelled"); }
        if !server.alive() { return Err("session_failed"); }
        plan.dispatch(|p| p.check_profile(&profile.selection)).map_err(|_| "selection_changed")?;
        lease.confirm(generation, true).map_err(|_| "generation_changed")?;
        answer
    })();
    acpp::defer_unload_one(server, id);
    result
}

pub(super) fn verify_server(config: &acpp_server::ServerConfig, entry: &ModelEntry, backend: Backend,
    device: &Value) -> Check<()>
{
    if config.backend != backend || *device != config.device { return Err("target_conflict"); }
    if config.models.iter().filter(|m| m.id == entry.id).ne(std::iter::once(entry)) {
        return Err("generation_changed");
    }
    Ok(())
}
