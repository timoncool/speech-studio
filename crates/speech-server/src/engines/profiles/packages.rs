use super::{Fields, ProfileSelection, ProfileSnapshot};
use acpp_server::asset::Build;
use crate::app::component_sessions::{Action, Plan, Request, Sessions};
use crate::components::packages::Snapshot;
use crate::engines::{acpp, hw, models, qwen_tts};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{io::Write, path::Path, sync::Arc};

// Temporary roots still share the process-wide inventory and audio.cpp backend gates.
#[cfg(test)]
pub(crate) static AUDIO_FIXTURE_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

#[derive(Deserialize, Serialize)]
#[serde(untagged, deny_unknown_fields)]
pub(crate) enum Input {
    Component { id: String },
    Slot { key: String, value: String },
    Route(Route),
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Route {
    route_id: String,
    release_id: String,
    #[serde(default)]
    pub(crate) session: Fields,
    #[serde(default, deserialize_with = "package_request")]
    pub(crate) request: Fields,
    #[serde(rename = "targetId", default, deserialize_with = "present", skip_serializing_if = "Option::is_none")]
    target: Option<String>,
    #[serde(rename = "planId", default, deserialize_with = "present", skip_serializing_if = "Option::is_none")]
    plan: Option<String>,
    #[serde(default, deserialize_with = "present", skip_serializing_if = "Option::is_none")]
    revision: Option<String>,
}

fn present<'de, T: Deserialize<'de>, D: serde::Deserializer<'de>>(d: D) -> Result<Option<T>, D::Error> {
    T::deserialize(d).map(Some)
}

impl Input {
    pub(crate) fn valid(&self) -> bool {
        match self {
            Self::Component { id } => !id.trim().is_empty(),
            Self::Slot { key, value } => models::is_selection_key(key) && !value.trim().is_empty(),
            Self::Route(r) => !r.route_id.trim().is_empty() && !r.release_id.trim().is_empty()
                && r.target.as_ref().is_none_or(|s| !s.trim().is_empty())
                && r.revision.as_ref().is_none_or(|s| !s.trim().is_empty())
                && r.plan.as_ref().is_none_or(|s| uuid::Uuid::parse_str(s).is_ok()),
        }
    }
}

pub(crate) struct Binding {
    pub route_id: String,
    pub profile: ProfileSnapshot,
    pub plan_id: Option<uuid::Uuid>,
    pub inventory: Option<Arc<hw::LocalInventory>>,
}

type Check<T> = Result<T, &'static str>;

#[derive(Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
struct Parameters {
    session: Fields,
    #[serde(deserialize_with = "package_request")]
    request: Fields,
}

fn package_request<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Fields, D::Error> {
    super::parse_request(d, false)
}

fn parameters_path(models_root: &Path, route: &str, generation: &str) -> std::path::PathBuf {
    let key = blake3::hash(json!([route, generation]).to_string().as_bytes());
    models_root.join(format!(".speech-profile-{key}.json"))
}

fn read_parameters(path: &Path, row: &Value) -> Check<Option<Parameters>> {
    let bytes = match std::fs::read(path) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(_) => return Err("profile_read_failed"),
    };
    let params: Parameters = serde_json::from_slice(&bytes).map_err(|_| "selection_invalid")?;
    let mut saved = row.clone();
    saved["running"] = false.into();
    let rules = super::parameter_rules(&saved, |_, _| true);
    super::validate(&params.session, &rules["session"], "unknown_session_parameter")?;
    super::validate(&params.request, &rules["request"], "unknown_request_parameter")?;
    Ok(Some(params))
}

fn write_parameters(path: &Path, params: &Parameters) -> Check<()> {
    let mut tmp = tempfile::NamedTempFile::new_in(path.parent().ok_or("profile_write_failed")?)
        .map_err(|_| "profile_write_failed")?;
    serde_json::to_writer(&mut tmp, params).map_err(|_| "profile_write_failed")?;
    tmp.flush().map_err(|_| "profile_write_failed")?;
    tmp.as_file().sync_all().map_err(|_| "profile_write_failed")?;
    tmp.persist(path).map_err(|_| "profile_write_failed")?;
    Ok(())
}

pub(crate) fn base_unit(id: &str) -> bool {
    legacy_unit(id) || super::slots::supports(id)
}

pub(super) fn legacy_unit(id: &str) -> bool {
    matches!(id, "audio8" | "higgs" | "higgs-q6_k" | "higgs-q4_k_m" | "supertonic3"
        | "qwen3-tts" | "qwen3-tts-q8_0" | "crisperwhisper-turbo" | "parakeet"
        | "asr-gguf-nemotron" | "asr-gguf-gigaam-v4" | "asr-gguf-gigaam-multilingual"
        | "smart-turn" | "sortformer")
}

fn owner(row: &Value, models_root: &Path, settings: &Value) -> Check<&'static str> {
    use acpp::*;
    #[cfg(speech_profile = "drama_nv")]
    if row["model"] == super::DRAMA_NV { return Err(super::DRAMA_NV_REASON); }
    super::synthesis::check_release(row)?;
    if let Some((id, _, _)) = super::slots::package(row) {
        return Ok(id);
    }
    if !super::registered(row) { return Err("unsupported_mode"); }
    let model = row["model"].as_str().ok_or("route_missing")?;
    let id = match model {
        AUDIO8 => "audio8",
        SUPERTONIC => "supertonic3",
        SMART_TURN => "smart-turn",
        DIAR if std::env::var_os("SPEECH_STUDIO_SORTFORMER").is_none() => "sortformer",
        CRISPERWHISPER if std::env::var_os("SPEECH_STUDIO_CRISPERWHISPER").is_none() => "crisperwhisper-turbo",
        HIGGS if std::env::var_os("SPEECH_STUDIO_HIGGS_MODEL").is_none()
            && settings.get("higgs_model").is_none_or(|v| v == "none") => {
            let quant = models::resolve_tts(models_root, settings).1;
            if settings.get("tts").is_some_and(|v| v != &quant) { return Err("quant_changed"); }
            match quant.as_str() {
                "q8_0" => "higgs",
                "q6_k" => "higgs-q6_k",
                "q4_k_m" => "higgs-q4_k_m",
                _ => return Err("quant_changed"),
            }
        }
        qwen_tts::ENGINE => {
            let quant = models::qwen_quant(models_root);
            if settings.get("qwen_tts_quant").is_some_and(|v| v != &quant) { return Err("quant_changed"); }
            match quant.as_str() {
                "Q4_K_M" => "qwen3-tts",
                "Q8_0" => "qwen3-tts-q8_0",
                _ => return Err("quant_changed"),
            }
        }
        _ => SERVER_ASR.into_iter().find(|id| *id == model || live_id(id) == Some(model))
            .and_then(acpp_server::recognition::model).map(|m| m.component).ok_or("unsupported_model")?,
    };
    if !base_unit(id) { return Err("unsupported_model"); }
    Ok(id)
}

fn route_build(row: &Value) -> Check<Option<Build>> {
    let target = if let Some(id) = row["plannedTargetId"].as_str() {
        let mut matches = row["targets"].as_array().ok_or("target_missing")?.iter()
            .filter(|target| target["targetId"] == id);
        let target = matches.next().ok_or("target_missing")?;
        if matches.next().is_some() { return Err("identity_unknown"); }
        if target["backend"] != row["planned_backend"] { return Err("target_conflict"); }
        if !matches!(target["state"].as_str(), Some("ready" | "missing")) {
            return Err("target_unavailable");
        }
        Some(target)
    } else if row["requestedTargetId"].is_string() || row["targetReason"].is_string() {
        return Err("target_missing");
    } else {
        None
    };
    match row["planned_backend"].as_str() {
        Some("cpu") => Ok(Some(Build::Cpu)),
        Some("metal") => Ok(Some(Build::Metal)),
        Some("vulkan") => Ok(Some(Build::Vulkan)),
        Some("cuda") => match target.and_then(|t| t["build"].as_str()) {
            Some("cuda12") => Ok(Some(Build::Cuda12)),
            Some("cuda13") => Ok(Some(Build::Cuda13)),
            _ => Err("backend_unavailable"),
        },
        _ if target.is_none() && row["engine"] != "audio.cpp" => Ok(None),
        _ => Err("backend_unavailable"),
    }
}

fn plans(sessions: &Arc<Sessions>, snapshot: &Snapshot, id: &str, row: &Value,
    release_id: Option<&str>) -> Check<Vec<Plan>>
{
    let units = snapshot.units().ok_or("packages_absent")?;
    let mut found = false;
    let mut accepted = Vec::new();
    for unit in units.iter().filter(|unit| unit.unit_id == id ||
        (id == acpp::AUDIO8 && unit.family == "audio" && unit.releases.iter()
            .any(|release| release.protocol == "audio8" && release.abi == "gguf"))) {
        found = true;
        match provider_plans(sessions, snapshot, &unit.unit_id, row, release_id) {
            Ok(plans) => accepted.extend(plans.into_iter().filter(|p| p.slot() == id)),
            Err("package_incompatible") => (),
            Err(e) => return Err(e),
        }
    }
    if !found { return Err("missing_unit"); }
    if accepted.is_empty() { return Err("package_incompatible"); }
    Ok(accepted)
}

fn provider_plans(sessions: &Arc<Sessions>, snapshot: &Snapshot, id: &str, row: &Value,
    release_id: Option<&str>) -> Check<Vec<Plan>>
{
    let unit = snapshot.units().ok_or("packages_absent")?.iter()
        .find(|u| u.unit_id == id).ok_or("missing_unit")?;
    let extension = super::slots::package(row);
    let family = match extension {
        Some((_, family, _)) => family,
        None => legacy_family(id),
    };
    if unit.family != family { return Err("unsupported_family"); }
    let build = route_build(row)?;
    let mut plans = Vec::new();
    for release in unit.releases.iter().filter(|r| release_id.is_none_or(|s| s == r.release_id)) {
        if extension.is_some_and(|(_, _, r)| release.protocol != r.protocol || release.abi != r.abi) {
            continue;
        }
        let variants: std::collections::BTreeSet<_> = release.builds.iter().map(|b| &b.variant).collect();
        for variant in variants {
            let request = Request { unit_id: id.into(), release_id: release.release_id.clone(),
                variant: variant.clone(), digest: snapshot.digest(), action: Action::Select, offline: true };
            let expected = if let Some(build) = build {
                let Ok(selection) = snapshot.resolve(build, std::slice::from_ref(&request.unit_id),
                    &[(request.unit_id.clone(), request.release_id.clone())].into(),
                    [(request.unit_id.clone(), request.variant.clone())].into()) else { continue };
                Some(selection)
            } else {
                None
            };
            let plan = match sessions.prepare(request) {
                Ok(plan) => plan,
                Err(e) if e.to_string() == "digest_changed" => return Err("digest_changed"),
                Err(_) => continue,
            };
            let selection = plan.selection();
            // Never offer a host-default receipt for a different device closure.
            if expected.as_ref().is_some_and(|s| !s.same_execution(selection)) { continue; }
            if build.is_none() && selection.builds().iter()
                .any(|b| b.backend != "any" && row["planned_backend"] != b.backend) { continue; }
            if selection.choices().iter().any(|c| c.unit_id != id &&
                !(id.starts_with("qwen3-tts") && c.unit_id == "qwen3-tts-codec"))
            { continue; }
            if id.starts_with("qwen3-tts") && !selection.choices().iter().any(|c| c.unit_id == "qwen3-tts-codec")
            { continue; }
            plans.push(plan);
        }
    }
    if plans.is_empty() { return Err("package_incompatible"); }
    Ok(plans)
}

pub(super) fn legacy_family(id: &str) -> &'static str {
    match id {
        "smart-turn" | "sortformer" | "parakeet" | "silero-vad" => "analysis",
        "qwen3-tts" | "qwen3-tts-q8_0" | "supertonic3" => "tts",
        _ => "audio",
    }
}

fn describe(row: &Value, sessions: &Arc<Sessions>, snapshot: &Snapshot, models_root: &Path,
    settings: &Value) -> Check<Vec<Value>>
{
    let id = owner(row, models_root, settings)?;
    let digest: String = snapshot.digest().iter().map(|b| format!("{b:02x}")).collect();
    let mut result = Vec::new();
    for plan in plans(sessions, snapshot, id, row, None)? {
        let id = plan.provider();
        let selection = plan.selection();
        let choice = selection.choices().iter().find(|c| c.unit_id == id).ok_or("missing_unit")?;
        let status = plan.status().map_err(|_| "verification_failed")?;
        let busy = status.profile_busy;
        let status = json!(status);
        let installed = status["verified"] == true;
        let local = if installed { selection.bytes() } else { plan.local_bytes().map_err(|_| "verification_failed")? };
        let route = row["route_id"].as_str().ok_or("route_missing")?;
        let selected = plan.profile_selected(route)
            .map_err(|_| "selection_changed")?;
        let params = if selected {
            read_parameters(&parameters_path(models_root, route, plan.generation()), row)?
        } else { None };
        let transfer = if local < selection.bytes() {
            let transfer = plan.transfer().map_err(|_| "verification_failed")?;
            if transfer.bytes() != selection.bytes() - local { return Err("selection_changed"); }
            Some(transfer)
        } else {
            None
        };
        let mut missing_roles = Vec::new();
        let files: Vec<_> = selection.files().iter().map(|f| {
            let destination = f.root.destination(&f.path);
            let missing = transfer.as_ref().is_some_and(|transfer| transfer.pins().iter()
                .any(|pin| Path::new(pin.dest_rel).ends_with(&destination) && pin.sha256 == f.sha256));
            if missing { missing_roles.push(&f.role); }
            json!({"fileId":f.file_id,"role":f.role,"bytes":f.bytes,"missing":missing})
        }).collect();
        let closure: Vec<_> = selection.choices().iter().zip(selection.builds()).map(|(c, b)| json!({
            "unitId":c.unit_id,"releaseId":c.release_id,"variant":c.variant,"backend":b.backend
        })).collect();
        let dependencies: Vec<_> = selection.choices().iter().filter(|c| c.unit_id != id)
            .map(|c| json!({"unitId":c.unit_id,"releaseId":c.release_id,"variant":c.variant})).collect();
        let mut package = json!({
            "route_id":row["route_id"],"targetId":row["plannedTargetId"],"revision":row["revision"],
            "closure":closure,"missingRoles":missing_roles,
            "unitId":id,"interface":plan.slot(),"family":choice.family,"release_id":choice.release_id,"variant":choice.variant,
            "protocol":choice.protocol,"abi":choice.abi,"generation":status["available"],
            "files":files,"dependencies":dependencies,"localBytes":local,"downloadBytes":selection.bytes()-local,
            "installed":installed,"selected":selected,"held":status["held"],"restartRequired":status["restart_required"],
            "busy":busy,
            "package":(!installed).then(|| json!({"unitId":id,"releaseId":choice.release_id,
                "variant":choice.variant,"digest":digest,"action":"install","offline":local == selection.bytes()}))
        });
        if row["family"] == "gigaam_asr" || row["analysisProfile"] == true || row["model"] == "index_tts2" {
            package["unitSelected"] = json!(installed && status["selected"] == plan.generation());
        }
        if let Some(params) = params {
            package["session"] = json!(params.session);
            package["request"] = json!(params.request);
        }
        result.push(package);
    }
    Ok(result)
}

pub(crate) fn publish(root: &Path, models_root: &Path, caps: &mut Value) {
    let sessions = crate::model_storage::sessions(root);
    let snapshot = sessions.catalogue();
    let settings = models::try_load_selection(models_root).map_err(|_| "selection_invalid");
    let Some(routes) = caps["routes"].as_array_mut() else { return };
    let silero = std::cell::OnceCell::new();
    for row in routes.iter_mut() {
        // Language weights are delivered independently of the shared audio.cpp runtime.
        if row["engine"] == "tinyasr" {
            if row["acppOnDemand"] != true {
                row["packages"] = json!([]);
                row["packageReason"] = row["reason"].clone();
            }
            continue;
        }
        #[cfg(speech_profile = "gradium")]
        if super::slots::speech_slug(row) == Ok("gradium") {
            row["packages"] = json!([]);
            row["packageReason"] = "missing_release".into();
            continue;
        }
        #[cfg(speech_profile = "voxtream")]
        if super::slots::speech_slug(row) == Ok("voxtream") {
            row["packages"] = json!([]);
            row["packageReason"] = row["selection_reason"].clone();
            row["runningReleaseId"] = Value::Null;
            row["runningReason"] = row["selection_reason"].clone();
            continue;
        }
        if row["family"] == "deformer" && row["selection_reason"] == "missing_release" {
            row["runningReleaseId"] = Value::Null;
            row["runningReason"] = json!("missing_release");
            continue;
        }
        #[cfg(speech_profile = "drama_nv")]
        if super::slots::speech_slug(row) == Ok("drama_nv") {
            row["packages"] = json!([]);
            row["packageReason"] = super::DRAMA_NV_REASON.into();
            row["runningReleaseId"] = Value::Null;
            row["runningReason"] = super::DRAMA_NV_REASON.into();
            continue;
        }
        #[cfg(speech_profile = "neutts")]
        if super::slots::speech_slug(row) == Ok("neutts") {
            row["runningReleaseId"] = Value::Null;
            row["runningReason"] = "missing_release".into();
            row["packages"] = json!([]);
            row["packageReason"] = "missing_release".into();
            continue;
        }
        let result = if snapshot.units().is_none() { Err("packages_absent") } else {
            settings.as_ref().map_err(|e| *e).and_then(|s| describe(row, &sessions, &snapshot, models_root, s))
        };
        match result {
            Ok(packages) => {
                let running = row["route_id"].as_str().ok_or("route_missing")
                    .and_then(|route| sessions.device_status(route).map_err(|_| "identity_unknown"))
                    .and_then(|status| {
                        let first = status.running.first().ok_or("not_running")?;
                        let candidate = &first.candidate;
                        if !status.running.iter().all(|run| run.generation == first.generation
                            && run.candidate.target_id == candidate.target_id)
                            || candidate.digest != snapshot.digest()
                            || !packages.iter().any(|p| p["installed"] == true
                                && p["generation"] == first.generation && p["targetId"] == candidate.target_id
                                && p["release_id"] == candidate.release_id && p["abi"] == candidate.abi)
                        { return Err("identity_unknown"); }
                        Ok(candidate.release_id.clone())
                    });
                row["runningReleaseId"] = json!(running.as_ref().ok());
                row["runningReason"] = json!(running.err());
                if let Some(selected) = packages.iter().find(|p| p["selected"] == true) {
                    row["selected"] = true.into();
                    row["selectedReleaseId"] = selected["release_id"].clone();
                    if selected.get("session").is_some() {
                        row["session"] = selected["session"].clone();
                        row["request"] = selected["request"].clone();
                    }
                }
                row["packages"] = packages.into();
            }
            Err(reason) => {
                row["runningReleaseId"] = Value::Null;
                row["runningReason"] = reason.into();
                row["packages"] = json!([]);
                row["packageReason"] = reason.into();
            }
        }
        #[cfg(speech_profile = "index_tail")]
        if row["model"] == super::index_tail::MODEL {
            let mut candidates = row["packages"].as_array().into_iter().flatten()
                .filter(|p| p["unitSelected"] == true && p["installed"] == true && p["restartRequired"] != true);
            let selected = candidates.next().filter(|_| candidates.next().is_none()).cloned();
            if let Some(pkg) = selected {
                for key in ["release_id", "protocol", "abi", "generation", "files"] {
                    if row[key].is_null() { row[key] = pkg[key].clone(); }
                    else if row[key] != pkg[key] { row["packageReason"] = "generation_changed".into(); }
                }
                if row["usable"] == true && row["running"] == true && row["runningTargetId"] == pkg["targetId"]
                    && row["packageReason"].is_null() && row["generation"] == pkg["generation"] {
                    if row["runningReleaseId"].is_null() || row["runningReleaseId"] == pkg["release_id"] {
                        row["runningReleaseId"] = pkg["release_id"].clone();
                        row["runningReason"] = Value::Null;
                    } else { row["packageReason"] = "generation_changed".into(); }
                }
                row["canActivate"] = json!(row["installed"] == true && row["available"] == true
                    && row["packageReason"].is_null() && row["plannedTargetId"].is_string()
                    && (row["reason"].is_null() || row["reason"] == "not_running"));
            }
        }
        if row["engine"] == "audio.cpp" && row["family"] == "gigaam_asr" {
            row["batchReason"] = json!("missing_contract");
            let receipt = silero.get_or_init(|| -> Check<String> {
                let job = sessions.pin().map_err(|_| "verification_failed")?;
                let lease = job.acquire("silero-vad").map_err(|_| "resource_unverified")?;
                let plans = plans(&sessions, &snapshot, "silero-vad", row,
                    Some("a9b2d61c20ae4ddf3644edb34969e8185a485448"))?;
                let plan = plans.iter().find(|p| p.generation() == lease.generation()).ok_or("generation_changed")?;
                let [choice] = plan.selection().choices() else { return Err("package_conflict") };
                if choice.protocol != "silero-v6.2" || choice.abi != "gguf" || choice.variant != "f32" {
                    return Err("resource_unverified");
                }
                lease.lookup(acpp::SILERO_MEMBER).map_err(|_| "resource_unverified")?;
                Ok(lease.generation().into())
            });
            let verified = json!(receipt.as_ref().ok());
            if !row["silero_generation"].is_null() && row["silero_generation"] != verified {
                row["packageReason"] = json!("generation_changed");
            }
            row["silero_generation"] = verified;
            row["silero_reason"] = json!(receipt.as_ref().err());
        }
        if row["family"] == "gigaam_asr" || row["analysisProfile"] == true {
            let mut selected = row["packages"].as_array().unwrap().iter()
                .filter(|p| p["installed"] == true && p["unitSelected"] == true && p["restartRequired"] != true);
            if let Some(pkg) = selected.next().filter(|_| selected.next().is_none()).cloned() {
                let keys = ["release_id", "protocol", "abi", "generation", "files"];
                if keys.iter().all(|key| row[*key].is_null() || row[*key] == pkg[*key]) {
                    for key in keys { row[key] = pkg[key].clone(); }
                    if row["analysisProfile"] == true {
                        row["variant"] = pkg["variant"].clone();
                        if row["usable"] == true && row["running"] == true
                            && row["runningTargetId"].is_string() && row["runningTargetId"] == pkg["targetId"]
                            && row["generation"] == pkg["generation"] && row["packageReason"].is_null()
                        {
                            if row["runningReleaseId"].is_null() || row["runningReleaseId"] == pkg["release_id"] {
                                row["runningReleaseId"] = pkg["release_id"].clone();
                                row["runningReason"] = Value::Null;
                            } else {
                                row["packageReason"] = "generation_changed".into();
                            }
                        }
                    }
                } else {
                    row["packageReason"] = json!("generation_changed");
                }
            }
        }
    }
    let managed = |r: &&Value| r["family"] == "gigaam_asr" || r["analysisProfile"] == true;
    let mut analysis: Vec<_> = routes.iter().filter(managed).cloned().collect();
    if !analysis.is_empty() {
        super::describe(analysis.as_mut_slice());
        for (row, mut described) in routes.iter_mut().filter(|r| managed(&&**r)).zip(analysis) {
            if described["analysisProfile"] == true {
                described["canActivate"] = json!(described["installed"] == true && described["available"] == true
                    && described["packageReason"].is_null() && described["plannedTargetId"].is_string()
                    && (described["reason"].is_null() || described["reason"] == "not_running")
                    && described["packages"].as_array().is_some_and(|ps| ps.iter().filter(|pkg|
                        pkg["unitSelected"] == true && pkg["restartRequired"] != true).count() == 1));
            }
            *row = described;
        }
    }
}

/// Only an explicit selection POST may launch a cold analysis process.
/// The weight and program come from the same immutable job snapshot.
pub(crate) fn probe_for_selection(root: &Path, library: &Path, settings: &Value, row: &Value, release: &str)
    -> Check<Option<Value>>
{
    if row["canActivate"] != true { return Ok(None); }
    let target = row["route_id"].as_str().and_then(acpp::probe_target);
    if row["reason"] != "not_running" && target.as_deref().is_none_or(|id| row["runningTargetId"] == id) {
        return Ok(None);
    }
    #[cfg(speech_profile = "index_tail")]
    if row["model"] == super::index_tail::MODEL {
        if row["release_id"] != release || !row["generation"].is_string() { return Err("selection_changed"); }
        let job = crate::model_storage::sessions(root).pin().map_err(|_| "selection_changed")?;
        let lease = job.acquire(super::index_tail::PACKAGE).map_err(|_| "package_not_selected")?;
        let path = lease.lookup(super::index_tail::MEMBER).map_err(|_| "artifact_missing")?;
        if row["generation"] != lease.generation() { return Err("generation_changed"); }
        let build = route_build(row)?.ok_or("backend_unavailable")?;
        drop(lease);
        super::index_tail::probe(root, library, build, &job, &path)?;
        let caps = crate::components::capabilities::refresh_index(root, library, settings);
        let mut rows = caps["routes"].as_array().ok_or("route_missing")?.iter()
            .filter(|candidate| candidate["route_id"] == row["route_id"]);
        let probed = rows.next().ok_or("route_missing")?;
        if rows.next().is_some() || ["generation", "release_id", "protocol", "abi", "revision"]
            .iter().any(|&key| probed[key] != row[key]) { return Err("generation_changed"); }
        if probed["plannedTargetId"].as_str() != target.as_deref().or_else(|| row["plannedTargetId"].as_str())
            || probed["runningTargetId"] != probed["plannedTargetId"] { return Err("target_conflict"); }
        if probed["runningReleaseId"] != release || probed["usable"] != true || probed["running"] != true {
            return Err("probe_failed");
        }
        return Ok(Some(probed.clone()));
    }
    let id = super::analysis::registered_id(row).ok_or("unsupported_model")?;
    if row["release_id"] != release || !row["generation"].is_string() { return Err("selection_changed"); }
    let job = crate::model_storage::sessions(root).pin().map_err(|_| "selection_changed")?;
    let (entry, lease) = super::analysis::registered_weights(id, &job)?;
    if row["generation"] != lease.generation() { return Err("generation_changed"); }
    let build = route_build(row)?.ok_or("backend_unavailable")?;
    drop(lease);
    super::analysis::prepare(root, library, id, build, &entry.path, job)?;
    let caps = crate::components::capabilities::refresh_analysis(root, library, settings, &entry);
    let mut rows = caps["routes"].as_array().ok_or("route_missing")?.iter()
        .filter(|r| r["route_id"] == row["route_id"]);
    let probed = rows.next().ok_or("route_missing")?;
    if rows.next().is_some() { return Err("ambiguous_route"); }
    if ["generation", "release_id", "protocol", "abi", "revision"]
        .iter().any(|&field| probed[field] != row[field]) { return Err("generation_changed"); }
    if probed["plannedTargetId"].as_str() != target.as_deref().or_else(|| row["plannedTargetId"].as_str()) {
        return Err("target_conflict");
    }
    if probed["runningReleaseId"] != release || probed["usable"] != true || probed["running"] != true {
        return Err("probe_failed");
    }
    Ok(Some(probed.clone()))
}

fn activate(sessions: &Arc<Sessions>, downloads: &crate::app::Downloads, models_root: &Path, routes: &[Value], request: &Route,
    settings: &Value, snapshot: &Snapshot, inventory: Option<Arc<hw::LocalInventory>>) -> Check<Value>
{
    activate_on(sessions, downloads, models_root, routes, request, settings, snapshot, inventory, acpp::try_one_at_a_time)
}

fn activate_on(sessions: &Arc<Sessions>, downloads: &crate::app::Downloads, models_root: &Path, routes: &[Value], request: &Route,
    settings: &Value, snapshot: &Snapshot, inventory: Option<Arc<hw::LocalInventory>>,
    try_gate: fn(&str) -> Option<std::sync::MutexGuard<'static, ()>>) -> Check<Value>
{
    let row = routes.iter().find(|r| r["route_id"] == request.route_id).ok_or("route_missing")?;
    let id = owner(row, models_root, settings)?;
    let mut candidates = plans(sessions, snapshot, id, row, Some(&request.release_id))?;
    // Release names are local to providers. A duplicate label is not a
    // licence to select whichever provider happens to come first in JSON.
    if candidates.len() > 1 && id == acpp::AUDIO8 {
        let mut selected = Vec::new();
        for plan in candidates {
            let status = plan.status().map_err(|_| "verification_failed")?;
            if status.selected.as_deref() == Some(plan.generation()) { selected.push(plan); }
        }
        candidates = selected;
    }
    if candidates.len() != 1 { return Err("ambiguous_release"); }
    let plan = candidates.remove(0);
    let id = plan.provider();
    let choice = plan.selection().choices().iter().find(|c| c.unit_id == id).ok_or("missing_unit")?;
    if (!row["release_id"].is_null() && row["release_id"] != choice.release_id)
        || (!row["generation"].is_null() && row["generation"] != plan.generation())
        || (!row["abi"].is_null() && row["abi"] != choice.abi)
        || (!row["protocol"].is_null() && row["protocol"] != choice.protocol)
    { return Err("generation_changed"); }
    if request.revision.as_ref().is_some_and(|rev| row["revision"] != *rev)
        || request.target.as_ref().is_some_and(|target| !row["requestedTargetId"].is_null()
            && row["requestedTargetId"] != *target && row["plannedTargetId"] != *target)
    { return Err("selection_changed"); }
    let target_id = request.target.clone().or_else(|| row["requestedTargetId"].as_str().map(str::to_owned));
    let selection = ProfileSelection {
        route_id: request.route_id.clone(), session: request.session.clone(), request: request.request.clone(),
        resource: None, target_id,
    };
    let profile = super::resolve_activation(routes, &selection).map_err(|reason| match reason {
        "missing_contract" => "missing_contract",
        "target_missing" => "target_missing",
        "target_conflict" => "target_conflict",
        "busy" => "busy",
        "artifact_missing" => "artifact_missing",
        "generation_changed" => "generation_changed",
        "package_unknown" => "package_unknown",
        "unknown_session_parameter" => "unknown_session_parameter",
        "unknown_request_parameter" => "unknown_request_parameter",
        "invalid_parameter" => "invalid_parameter",
        _ => "route_unavailable",
    })?;
    if let Some(target) = row["targets"].as_array().and_then(|targets|
        targets.iter().find(|t| t["targetId"] == row["plannedTargetId"]))
    {
        if let Some(required) = target["requiredBytes"].as_u64() {
            if target["availableBytes"].as_u64().ok_or("memory_unknown")? < required {
                return Err(if target["kind"] == "cpu" { "insufficient_ram" } else { "insufficient_vram" });
            }
        }
    }
    let plan_id = request.plan.as_deref().map(uuid::Uuid::parse_str).transpose().map_err(|_| "selection_changed")?;
    let binding = Binding { route_id: request.route_id.clone(), profile, plan_id, inventory };
    let _mutation = downloads.begin_mutation(None).map_err(|_| "busy")?;
    let _gate = try_gate(row["planned_backend"].as_str().ok_or("backend_unavailable")?).ok_or("busy")?;
    let _lock = models::selection_writes();
    let current = models::try_load_selection(models_root).map_err(|_| "selection_invalid")?;
    if !models::same_selection_except_dictation_language(&current, settings) {
        return Err("selection_changed");
    }
    commit_profile(models_root, row, &plan, &binding, downloads, &selection)?;
    Ok(json!({"route_id":request.route_id,"release_id":request.release_id,"selected":true,
        "session":selection.session,"request":selection.request,
        "unitId":id,"variant":choice.variant,"generation":plan.generation(),
        "targetId":selection.target_id,"revision":row["revision"],"planId":request.plan,
        "requested_backend":row["requested_backend"],"actual_backend":row["backend"],
        "requested_device":row["requested_device"],"actual_device":row["actual_device"]}))
}

pub(crate) fn commit_profile(models_root: &Path, row: &Value, plan: &Plan, binding: &Binding,
    downloads: &crate::app::Downloads, selection: &ProfileSelection) -> Check<()> {
    let path = parameters_path(models_root, &selection.route_id, plan.generation());
    let old = read_parameters(&path, row)?;
    let mut params = Parameters { session: selection.session.clone(), request: selection.request.clone() };
    // A package generation is shared by books; vocabulary belongs only to the requesting book.
    params.request.remove("vocabulary");
    let changed = old.as_ref().map_or(!params.session.is_empty() || !params.request.is_empty(), |p| p != &params);
    // A new generation becomes visible at index publication; for an already
    // selected generation the atomic file replacement is the commit point.
    let stage = changed && !plan.profile_selected(&selection.route_id).map_err(|_| "selection_changed")?;
    if stage {
        write_parameters(&path, &params)?;
    }
    let result = plan.select_profile(binding, downloads).map_err(|e| match e.to_string().as_str() {
        "selection_changed" => "selection_changed",
        "profile_changed" => "selection_changed",
        "generation_changed" => "generation_changed",
        "device_missing" | "device_changed" => "device_missing",
        "confirmation_expired" => "confirmation_expired",
        "digest_changed" => "digest_changed",
        "busy" | "dependency_busy" => "busy",
        "held" => "held",
        _ => "verification_failed",
    });
    if let Err(reason) = result {
        if stage {
            match old {
                Some(previous) => write_parameters(&path, &previous)?,
                None => std::fs::remove_file(&path).map_err(|_| "profile_rollback_failed")?,
            }
        }
        return Err(reason);
    }
    if changed && !stage {
        write_parameters(&path, &params)?;
    }
    Ok(())
}

pub(crate) async fn select(st: crate::AppState, request: Route) -> Check<Value> {
    #[cfg(speech_profile = "gradium")]
    if super::gradium::candidates().any(|row| row["route_id"] == request.route_id) {
        let selection = ProfileSelection {
            route_id: request.route_id, session: request.session, request: request.request,
            target_id: request.target, resource: None,
        };
        super::gradium::validate(&selection)?;
        return Err("missing_release");
    }
    #[cfg(speech_profile = "voxtream")]
    if request.route_id == super::route_id(&super::voxtream::candidate()) {
        return Err("missing_release");
    }
    #[cfg(speech_profile = "neutts")]
    for mode in [acpp_server::Mode::Offline, acpp_server::Mode::Streaming] {
        let row = super::neutts::candidate(mode);
        if row["route_id"] == request.route_id {
            let profile = ProfileSelection { route_id: request.route_id.clone(), session: request.session.clone(),
                request: request.request.clone(), resource: None, target_id: request.target.clone() };
            profile.checked(Some(super::neutts::MODEL))?;
            super::synthesis::check_release(&row)?;
        }
    }
    let sessions = crate::model_storage::sessions(&st.repo_root);
    let snapshot = sessions.catalogue();
    if snapshot.units().is_none() { return Err("packages_absent"); }
    let settings = models::try_load_selection(&st.models_root).map_err(|_| "selection_invalid")?;
    let inventory = tokio::task::spawn_blocking(hw::refresh_local_inventory).await.map_err(|_| "device_unknown")?;
    let mut caps = crate::components::capabilities::snapshot(&st, settings.clone()).await;
    tokio::task::spawn_blocking(move || {
        if caps["routes"].as_array().is_some_and(|rows| rows.iter().any(|r|
            r["route_id"] == request.route_id && (r["analysisProfile"] == true || r["family"] == "gigaam_asr"))) {
            publish(&st.repo_root, &st.models_root, &mut caps);
            let rows = caps["routes"].as_array_mut().ok_or("route_missing")?;
            let mut matches = rows.iter_mut().filter(|r| r["route_id"] == request.route_id);
            let row = matches.next().ok_or("route_missing")?;
            if matches.next().is_some() { return Err("ambiguous_route"); }
            if request.revision.as_ref().is_some_and(|revision| row["revision"] != *revision) ||
                request.target.as_ref().is_some_and(|target| row["requestedTargetId"] != *target &&
                    row["plannedTargetId"] != *target) { return Err("selection_changed"); }
            if let Some(ready) = probe_for_selection(&st.repo_root, &st.models_root, &settings, row, &request.release_id)? {
                *row = ready;
            }
        }
        activate(&sessions, &st.downloads, &st.models_root, caps["routes"].as_array().ok_or("route_missing")?,
            &request, &settings, &snapshot, Some(inventory))
    }).await.map_err(|_| "verification_failed")?
}

#[cfg(test)]
mod device_tests;

#[cfg(test)]
pub(crate) use tests::fixture;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::components::capabilities;
    use sha2::{Digest, Sha256};
    use std::fs;

    pub(crate) fn fixture() -> Snapshot {
        let sha: String = Sha256::digest(b"abc").iter().map(|b| format!("{b:02x}")).collect();
        let doc = json!({"format":1,"files":[{
            "file_id":"sample","role":"weights","root":"models","bytes":3,"sha256":sha,
            "path":format!("audio8/{}",speech_engines::audio8::GGUF),"extract":"none",
            "url":"https://example.invalid/sample"
        }],"units":[{
            "unit_id":"audio8","kind":"model","family":"audio",
            "label":{"en":"Test","ru":"Test","zh":"Test","es":"Test","fr":"Test","pt":"Test"},
            "releases":[{"release_id":"one","version":"1","order":1,"protocol":"audio8","abi":"gguf",
                "builds":[{"os":"any","arch":"any","backend":"any","variant":"q8_0",
                    "roles":[{"role":"weights","file_id":"sample"}]}]}]
        }]});
        Snapshot::fixture(speech_setup::package_catalogue::parse(&serde_json::to_vec(&doc).unwrap()).unwrap())
    }

    pub(super) fn route() -> Value {
        let mut row = capabilities::route("audio.cpp", "audio8_tts", acpp::AUDIO8, "tts",
            acpp_server::Mode::Streaming, false);
        row["planned_backend"] = json!("cpu");
        row["requested_backend"] = json!("cpu");
        row["installed"] = json!(true);
        row["available"] = json!(true);
        row["reason"] = json!("not_running");
        row["route_id"] = super::super::route_id(&row).into();
        row
    }

    #[test]
    fn absent_catalogue_does_not_offer_install_or_change_legacy_selection() {
        let root = tempfile::tempdir().unwrap();
        let models = root.path().join("models");
        fs::create_dir(&models).unwrap();
        let previous = br#"{"tts":"q6_k"}"#;
        fs::write(models.join("active.json"), previous).unwrap();
        let sessions = crate::model_storage::sessions(root.path());
        sessions.set_fixture(Snapshot::without_packages());
        assert!(sessions.catalogue().units().is_none());
        let mut caps = json!({"routes":[route()]});
        publish(root.path(), &models, &mut caps);
        assert_eq!(caps["routes"][0]["packageReason"], "packages_absent");
        assert_eq!(caps["routes"][0]["packages"], json!([]));
        assert_eq!(fs::read(models.join("active.json")).unwrap(), previous);
    }

    #[tokio::test]
    async fn staged_queue_receipt_is_verified_before_atomic_profile_selection() {
        let _fixture = AUDIO_FIXTURE_LOCK.lock().await;
        let root = tempfile::tempdir().unwrap();
        let root = root.path();
        let models = root.join("models");
        assert_eq!(crate::app::models_root(root), models);
        fs::create_dir(&models).unwrap();
        let sessions = crate::model_storage::sessions(root);
        let snapshot = fixture();
        sessions.set_fixture(snapshot.clone());
        let downloads = crate::app::Downloads::open(root);
        let row = route();
        let settings = json!({});
        // Keep real contention checks without racing unrelated renders on the process-wide CPU lane.
        const LANE: &str = "test:packages:staged-queue:cpu";
        fn fixture_gate(backend: &str) -> Option<std::sync::MutexGuard<'static, ()>> {
            assert_eq!(backend, "cpu");
            acpp::try_one_at_a_time(LANE)
        }
        let choose = |row: &Value, request: &Route| activate_on(&sessions, &downloads, &models,
            std::slice::from_ref(row), request, &settings, &snapshot, None, fixture_gate);
        let mut request: Route = serde_json::from_value(json!({
            "route_id":row["route_id"],"release_id":"one"
        })).unwrap();
        assert!(choose(&row, &request).is_err());
        assert!(downloads.snapshot().unwrap().queue.items.is_empty());
        let before = describe(&row, &sessions, &snapshot, &models, &settings).unwrap();
        assert_eq!(before[0]["downloadBytes"], 3);
        assert!(!before[0].to_string().contains("example.invalid"));
        let mut target = before[0]["package"].clone();
        target["digest"] = json!(snapshot.digest());
        let plan = sessions.prepare(serde_json::from_value(target).unwrap()).unwrap();
        let transfer = plan.transfer().unwrap();
        let path = root.join(transfer.pins()[0].dest_rel);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, b"abc").unwrap();
        let job = plan.execute(&downloads).unwrap().unwrap();
        let done = tokio::time::timeout(std::time::Duration::from_secs(10), async {
            loop {
                let state = downloads.snapshot().unwrap();
                let item = state.queue.items.iter().find(|j| j.id == job.id && j.attempt == job.attempt).unwrap();
                let status = json!(item.status);
                if status != "queued" && status != "downloading" { break json!(item); }
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
        }).await.unwrap();
        assert_eq!(done["status"], "completed", "{done}");
        let ready = describe(&row, &sessions, &snapshot, &models, &settings).unwrap();
        assert_eq!(ready[0]["localBytes"], 3);
        assert_eq!(ready[0]["selected"], false);
        for status in ["paused", "cancelled"] {
            let mut stopped = done.clone();
            stopped["status"] = json!(status);
            fs::write(models.join(".setup-download.json"), json!({"active":stopped}).to_string()).unwrap();
            let restored = crate::app::Downloads::open(root);
            assert_eq!(json!(restored.snapshot().unwrap().queue.items[0].status), status);
            if status == "paused" {
                assert_eq!(activate_on(&sessions, &restored, &models, std::slice::from_ref(&row),
                    &request, &settings, &snapshot, None, fixture_gate).unwrap_err(), "busy");
            }
            assert!(!plan.profile_selected(&request.route_id).unwrap());
        }
        let mut live = row.clone();
        live["backend"] = json!("cpu");
        live["running"] = json!(true);
        live["usable"] = json!(true);
        live["reason"] = Value::Null;
        live["session_params"] = json!(["incremental_streaming"]);
        live["request_params"] = json!(["seed","stream_chunk_frames"]);
        let body = json!({"route_id":live["route_id"],"release_id":"one",
            "session":{"incremental_streaming":false},"request":{"seed":42,"stream_chunk_frames":8}});
        let Input::Route(mut scoped) = serde_json::from_value(body.clone()).unwrap() else { panic!() };
        assert_eq!(choose(&row, &scoped).unwrap_err(), "unknown_session_parameter");
        scoped.plan = Some(uuid::Uuid::new_v4().to_string());
        assert_eq!(choose(&live, &scoped).unwrap_err(), "selection_changed");
        let path = parameters_path(&models, &scoped.route_id, plan.generation());
        assert!(!path.exists());
        scoped.plan = None;
        let active = models.join("active.json");
        fs::write(&active, json!({"tinyasr_dictation_lang":"auto"}).to_string()).unwrap();
        let preview = models::try_load_selection(&models).unwrap();
        let confirm = || activate_on(&sessions, &downloads, &models, std::slice::from_ref(&live),
            &scoped, &preview, &snapshot, None, fixture_gate);
        {
            let _held = acpp::one_at_a_time(LANE);
            assert_eq!(confirm().unwrap_err(), "busy");
        }
        fs::write(&active, b"{").unwrap();
        assert_eq!(confirm().unwrap_err(), "selection_invalid");
        let language = json!({"tinyasr_dictation_lang":"ru"});
        for (key, value) in [("tinyasr_pack", "tinyasr-en-ru-uk"), ("asr_backend", "cpu")] {
            let mut changed = language.clone();
            changed[key] = json!(value);
            fs::write(&active, changed.to_string()).unwrap();
            assert_eq!(confirm().unwrap_err(), "selection_changed", "{key}");
            assert!(!plan.profile_selected(&scoped.route_id).unwrap());
            assert!(!path.exists());
        }
        fs::write(&active, language.to_string()).unwrap();
        let saved = confirm().unwrap();
        assert_eq!(models::try_load_selection(&models).unwrap(), language);
        fs::remove_file(&active).unwrap();
        assert_eq!(saved["session"], body["session"]);
        assert_eq!(saved["request"], body["request"]);
        let reopen = || {
            let reopened = Sessions::open(root);
            reopened.set_fixture(snapshot.clone());
            describe(&row, &reopened, &snapshot, &models, &settings).unwrap().remove(0)
        };
        let restored = reopen();
        assert_eq!(restored["selected"], true);
        assert_eq!(restored["session"], body["session"]);
        assert_eq!(restored["request"], body["request"]);
        for (scope, key, value, reason) in [
            ("session","seed",json!(1),"unknown_session_parameter"),
            ("request","api_key",json!(1),"unknown_request_parameter"),
            ("request","stream_chunk_frames",json!(9),"invalid_parameter"),
            ("request","seed",json!(false),"invalid_parameter"),
        ] {
            let mut invalid = body.clone();
            invalid[scope][key] = value;
            assert_eq!(choose(&live, &serde_json::from_value(invalid).unwrap()).unwrap_err(), reason);
        }
        scoped.request.insert("seed".into(), super::super::Parameter::Integer(7));
        let mut stale = live.clone();
        stale["generation"] = json!("replaced");
        assert_eq!(choose(&stale, &scoped).unwrap_err(), "generation_changed");
        assert_eq!(reopen()["request"], body["request"]);
        choose(&live, &scoped).unwrap();
        assert_eq!(reopen()["request"]["seed"], 7);
        let receipt = choose(&row, &request).unwrap();
        assert_eq!(receipt["selected"], true);
        assert!(receipt["actual_backend"].is_null());
        let index = models.join(".speech-generations/index.json");
        let bytes = fs::read(&index).unwrap();
        assert_eq!(choose(&row, &request).unwrap(), receipt);
        let mut changed = row.clone();
        changed["targets"] = json!([
            {"targetId":"first","backend":"cpu","state":"ready","kind":"cpu"},
            {"targetId":"second","backend":"cpu","state":"ready","kind":"cpu"}
        ]);
        changed["plannedTargetId"] = json!("second");
        changed["revision"] = json!("new");
        assert!(choose(&changed, &request).is_err());
        request.target = Some("first".into());
        assert!(choose(&changed, &request).is_err());
        request.target = Some("second".into());
        request.revision = Some("old".into());
        assert!(choose(&changed, &request).is_err());
        request.revision = Some("new".into());
        assert_eq!(choose(&changed, &request).unwrap()["targetId"], "second");
        changed["targets"][1]["requiredBytes"] = json!(10);
        changed["targets"][1]["availableBytes"] = json!(9);
        assert_eq!(choose(&changed, &request).unwrap_err(), "insufficient_ram");
        changed["targets"][1]["availableBytes"] = json!(10);
        changed["generation"] = json!("replaced");
        assert_eq!(choose(&changed, &request).unwrap_err(), "generation_changed");
        changed["generation"] = Value::Null;
        request.plan = Some(uuid::Uuid::new_v4().to_string());
        assert_eq!(choose(&changed, &request).unwrap_err(), "selection_changed");
        request.plan = None;
        let file = models.join(".speech-generations").join(ready[0]["generation"].as_str().unwrap())
            .join("models/audio8").join(speech_engines::audio8::GGUF);
        fs::write(&file, b"bad").unwrap();
        assert!(choose(&changed, &request).is_err());
        fs::remove_file(file).unwrap();
        assert!(choose(&changed, &request).is_err());
        assert_eq!(fs::read(index).unwrap(), bytes);
        assert!(!models.join("active.json").exists());
    }

    #[test]
    fn route_input_accepts_scoped_parameters_only() {
        let body = json!({"route_id":route()["route_id"],"release_id":"one",
            "session":{"incremental_streaming":false},"request":{"seed":42}});
        let input: Input = serde_json::from_value(body.clone()).unwrap();
        assert!(input.valid());
        for extra in [json!({"path":"private"}), json!({"resource":"private"}),
            json!({"request":{"key":"secret"}}), json!({"session":null}),
            json!({"request":{"seed":-1}}), json!({"request":{"seed":1.5}})] {
            let mut invalid = body.clone();
            invalid.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
            assert!(serde_json::from_value::<Input>(invalid).is_err());
        }
    }
}
