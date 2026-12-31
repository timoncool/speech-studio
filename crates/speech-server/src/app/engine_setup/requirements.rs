//! File-level requirements of a voicing mode, from the same snapshot as the component cards.

use std::path::Path;

use acpp_server::asset::Build;
use serde::Serialize;
use speech_engines::supertonic;
use speech_setup::{Component, ComponentStatus, Extract, FileSpec};

use crate::engines::{acpp, hw, models, qwen_tts as qwen};

const QWEN_ENGINE: &str = "qwen3-tts-engine";

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum State {
    Ready,
    Missing,
    Blocked,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Plan {
    #[serde(skip)]
    pub(crate) submitted_blocks: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub target: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub target_id: Option<String>,
    pub key: String,
    pub backend: Option<&'static str>,
    #[serde(skip)]
    pub(crate) build: Option<Build>,
    pub state: State,
    pub reason: Option<&'static str>,
    pub parts: Vec<Part>,
    #[serde(skip)]
    pub(super) verified: Vec<(String, speech_setup::FileIdentity)>,
    pub download_bytes: u64,
    #[serde(skip)]
    pub(super) external_server: Option<std::path::PathBuf>,
    #[serde(skip)]
    pub(super) external_identity: Option<speech_setup::FileIdentity>,
    #[serde(skip)]
    pub(super) isolated: Vec<(&'static str, String, speech_setup::FileIdentity)>,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Part {
    pub role: &'static str,
    pub component_id: &'static str,
    pub dest_rel: Option<&'static str>,
    pub bytes: u64,
    pub missing: bool,
    pub external: bool,
    #[serde(skip)]
    pub(super) pin: Option<(&'static str, Extract)>,
}

struct Snapshot<'a> {
    manifest: &'a [Component],
    statuses: &'a [ComponentStatus],
    live: Option<Live<'a>>,
}

struct Live<'a> {
    data: &'a Path,
    models: &'a Path,
    keys: &'a [String],
    cache: Vec<std::cell::OnceCell<ComponentStatus>>,
}

impl Snapshot<'_> {
    fn wants(&self, key: &str) -> bool {
        self.live.as_ref().is_none_or(|live| live.keys.iter().any(|k| k == key))
    }

    fn status(&self, c: &Component) -> Option<&ComponentStatus> {
        if let Some(live) = &self.live {
            let index = self.manifest.iter().position(|item| item.id == c.id)?;
            return Some(live.cache[index].get_or_init(|| speech_setup::availability_at(live.data, live.models, c)));
        }
        self.statuses.iter().find(|s| s.id == c.id)
    }
}

impl Plan {
    // An independently installed Base owns the adjacent 12 Hz codec. The
    // optional LoRA is a different slot shared by both quantisations.
    pub(super) fn pin_base(&mut self, inspect: impl Fn(&str, &str) -> Result<Option<(String, std::path::PathBuf)>, ()>)
        -> Result<(), ()>
    {
        let base = self.parts.iter().find(|p| p.role == "talker").ok_or(())?.component_id;
        for part in &mut self.parts {
            let unit = match part.role {
                "codec" | "talker" => base,
                "stress" => qwen::STRESS_UNIT,
                _ => continue,
            };
            let member = part.dest_rel.ok_or(())?;
            let Some((generation, path)) = inspect(unit, member)? else { continue };
            let file = std::fs::File::open(&path).map_err(|_| ())?;
            let identity = speech_setup::opened_identity(&file).map_err(|_| ())?;
            self.isolated.push((part.role, generation, identity));
            // Do not schedule a second transfer to the legacy models root.
            part.dest_rel = None;
            part.missing = false;
        }
        let generation = |role: &str| self.isolated.iter().find(|p| p.0 == role).map(|p| &p.1);
        if generation("talker") != generation("codec") { return Err(()); }
        self.download_bytes = self.parts.iter().filter(|p| p.missing).map(|p| p.bytes).sum();
        if self.state == State::Missing && !self.parts.iter().any(|p| p.missing) {
            self.state = State::Ready;
        }
        Ok(())
    }

    fn block(&mut self, reason: &'static str) {
        self.state = State::Blocked;
        self.reason.get_or_insert(reason);
    }

    fn add(&mut self, snapshot: &Snapshot<'_>, id: &str, role: &'static str, select: impl Fn(&FileSpec) -> bool) {
        let Some(component) = snapshot.manifest.iter().find(|c| c.id == id) else {
            self.block("missing_pin");
            return;
        };
        let Some(status) = snapshot.status(component) else {
            self.block("missing_status");
            return;
        };
        let mut found = false;
        for file in component.files.iter().filter(|f| select(f)) {
            found = true;
            if file.dest_rel.is_empty() || !Path::new(file.dest_rel).components().all(|c| matches!(c, std::path::Component::Normal(_))) {
                self.block("invalid_pin_path");
                continue;
            }
            if self.parts.iter().any(|part| part.dest_rel == Some(file.dest_rel)) {
                continue;
            }
            let missing = status.missing.iter().any(|path| path == file.dest_rel)
                || (file.extract != Extract::None && archive_marker_missing(component, status, file));
            if missing {
                self.download_bytes += file.size;
                if self.state == State::Ready {
                    self.state = State::Missing;
                }
            }
            self.parts.push(Part {
                role,
                component_id: component.id,
                dest_rel: Some(file.dest_rel),
                bytes: file.size,
                missing,
                external: false,
                pin: Some((file.sha256, file.extract)),
            });
        }
        if !found {
            self.block("missing_pin");
        }
    }

    fn direct(&mut self, snapshot: &Snapshot<'_>, id: &str, role: &'static str, path: &Path) {
        self.add(snapshot, id, role, |f| f.extract == Extract::None && Path::new(f.dest_rel) == path);
    }
}

fn archive_marker_missing(component: &Component, status: &ComponentStatus, file: &FileSpec) -> bool {
    component.markers.iter().any(|marker| {
        status.missing.iter().any(|path| path == marker.rel)
            && speech_setup::archive_marker_owner(component, marker) == Some(file.dest_rel)
    })
}

pub(super) fn plans(repo_root: &Path, models_root: &Path, manifest: &[Component], statuses: &[ComponentStatus]) -> Vec<Plan> {
    let mut plans = resolve(repo_root, models_root, Snapshot { manifest, statuses, live: None });
    let selection = crate::engines::models::load_selection(models_root);
    for plan in &mut plans {
        if plan.state != State::Blocked {
            plan.target = Some(plan.fingerprint(&selection));
        }
    }
    plans
}

pub(super) fn requested(data: &Path, models: &Path, manifest: &[Component], keys: &[String]) -> Vec<Plan> {
    let cache = (0..manifest.len()).map(|_| std::cell::OnceCell::new()).collect();
    let live = Live { data, models, keys, cache };
    resolve(data, models, Snapshot { manifest, statuses: &[], live: Some(live) })
}

fn resolve(repo_root: &Path, models_root: &Path, snapshot: Snapshot<'_>) -> Vec<Plan> {
    let device = synthesis_device(models_root);
    let program = device.as_ref().ok().map(|&(build, _)| acpp::program(repo_root, build)).transpose();
    let actual = program.as_ref().ok().and_then(Option::as_ref);
    let independent = actual.filter(|p| p.managed || p.external);
    let mut plans = resolved_plans(snapshot, device.as_ref().map(|(build, _)| (*build, acpp::component(*build)))
        .map_err(|reason| reason.to_string()), independent.map(|p| p.path.as_path()),
        actual.is_some_and(|p| p.managed), program.is_err());
    let pinned = std::cell::OnceCell::new();
    for plan in &mut plans {
        if plan.key.starts_with("qwen-base") && plan.state != State::Blocked
            && plan.pin_base(|unit, member| {
                let snapshot = pinned.get_or_init(|| acpp::audio_snapshot(repo_root)).as_ref().map_err(|_| ())?;
                if snapshot.studio_root() != repo_root { return Err(()); }
                snapshot.inspect_member(unit, member).map_err(|_| ())
            }).is_err()
        {
            plan.block("verification_failed");
        }
        match &device {
            Ok((_, target)) => plan.target_id = target.clone(),
            Err(reason) => plan.reason = Some(reason),
        }
    }
    plans
}

fn synthesis_device(root: &Path) -> Result<(Build, Option<String>), &'static str> {
    use crate::components::capabilities::targets::{target_device, target_id, visible_cards};
    let selection = models::try_load_selection(root).map_err(|_| "selection_invalid")?;
    let saved = &selection["device_selection"]["tts_backend"];
    let choice = models::server_choice(root, "tts_backend");
    if models::LAUNCH.get().is_some_and(|launch| launch.library == root && !launch.unchanged()) {
        return Err("visibility_changed");
    }
    let build = acpp::build_for(choice).map_err(|_| "backend_unavailable")?;
    let inventory = matches!(build, Build::Cuda12 | Build::Cuda13 | Build::Vulkan)
        .then(hw::refresh_local_inventory);
    let cards = inventory.as_deref().map(visible_cards);
    if !saved.is_null() {
        if saved["backend"] != choice { return Err("selection_changed"); }
        match &cards {
            Some(cards) => models::check_target(saved, cards)?,
            None => models::check_target(saved, &[])?,
        }
    } else if matches!(choice, "gpu" | "auto") && selection.get("gpu_index").is_some_and(|i| i != "auto") {
        return Err("identity_unknown");
    }
    let target = match build {
        Build::Metal => None,
        Build::Cpu => Some(target_id("cpu", ())),
        Build::Cuda12 | Build::Cuda13 | Build::Vulkan => {
            let inventory = inventory.as_deref().ok_or("device_unknown")?;
            let backend = if build == Build::Vulkan { "vulkan" } else { "gpu" };
            let mut matches = cards.as_ref().ok_or("device_unknown")?.iter()
                .filter(|card| card.backend == backend && card.slot == 0);
            let card = matches.next().ok_or("device_missing")?;
            if matches.next().is_some() { return Err("identity_unknown"); }
            if !card.supported { return Err("backend_unavailable"); }
            let device = target_device(inventory, &card.id)?;
            match inventory.resolve(&device).map_err(|_| "device_missing")? {
                hw::LocalDevice::Cuda(cuda) => {
                    let hw::Availability::Available(list) = &inventory.cuda else { return Err("device_unknown") };
                    let actual = speech_setup::build::build_for_card(cuda.compute.ok_or("device_unknown")?,
                        list.cuda_driver.ok_or("device_unknown")?);
                    if actual != Some(build) { return Err("backend_conflict"); }
                }
                hw::LocalDevice::Vulkan(_) if build == Build::Vulkan => {}
                _ => return Err("backend_conflict"),
            }
            Some(card.id.clone())
        }
    };
    let current = models::try_load_selection(root).map_err(|_| "selection_invalid")?;
    if !models::same_selection_except_dictation_language(&current, &selection) {
        return Err("selection_changed");
    }
    Ok((build, target))
}

pub(super) fn executable_identity(path: &Path) -> std::io::Result<speech_setup::FileIdentity> {
    if !std::fs::metadata(path)?.is_file() {
        return Err(std::io::ErrorKind::InvalidInput.into());
    }
    let file = std::fs::File::open(path)?;
    let metadata = file.metadata()?;
    if !metadata.is_file() {
        return Err(std::io::ErrorKind::InvalidInput.into());
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if metadata.permissions().mode() & 0o111 == 0 {
            return Err(std::io::ErrorKind::PermissionDenied.into());
        }
    }
    speech_setup::opened_identity(&file)
}

#[cfg(test)]
fn plans_for(snapshot: Snapshot<'_>, device: Result<(Build, &'static str), String>, external: Option<&Path>) -> Vec<Plan> {
    resolved_plans(snapshot, device, external, false, false)
}

fn resolved_plans(snapshot: Snapshot<'_>, device: Result<(Build, &'static str), String>,
    external: Option<&Path>, managed: bool, invalid_program: bool) -> Vec<Plan> {
    let backend = device.as_ref().ok().map(|(build, _)| match build {
        Build::Cpu => "cpu",
        Build::Vulkan => "vulkan",
        Build::Cuda12 => "cuda12",
        Build::Cuda13 => "cuda13",
        Build::Metal => "metal",
    });
    let external_identity = external.and_then(|path| executable_identity(path).ok());
    let external_missing = external.is_some() && external_identity.is_none();
    let new_plan = |key, native: bool| {
        let mut plan = Plan {
            key, backend, state: State::Ready, reason: None, parts: Vec::new(), download_bytes: 0,
            build: device.as_ref().ok().map(|(build, _)| *build),
            submitted_blocks: Vec::new(), target: None, target_id: None, external_server: None,
            external_identity: None, isolated: Vec::new(),
            verified: Vec::new(),
        };
        let Ok((build, server)) = device else {
            plan.block("backend_unavailable");
            return plan;
        };
        if native {
            plan.add(&snapshot, QWEN_ENGINE, "library", |f| f.extract != Extract::None);
            if let Some(module) = qwen::module_component(build) {
                plan.add(&snapshot, module, "module", |_| true);
            }
        } else if invalid_program {
            plan.block("verification_failed");
            return plan;
        } else if let Some(path) = external {
            plan.external_server = Some(path.to_path_buf());
            plan.external_identity = external_identity.clone();
            plan.parts.push(Part {
                role: "server",
                component_id: server,
                dest_rel: None,
                bytes: 0,
                missing: external_missing,
                external: !managed,
                pin: None,
            });
            if external_missing {
                plan.block(if managed { "verification_failed" } else { "external_server_missing" });
            }
            // A generation may ship its own libraries. Do not fetch a second
            // runtime unless the selected executable actually depends on it.
            if !managed || external_missing || acpp_server::asset::missing_libraries(build,
                &[path.parent().unwrap_or(path)]).is_empty() { return plan; }
        } else if !snapshot.manifest.iter().any(|c| c.id == server && !c.files.is_empty()) {
            plan.block("unsupported_platform");
        } else {
            plan.add(&snapshot, server, "server", |_| true);
        }
        if let Some(runtime) = acpp::runtime_component(build) {
            plan.add(&snapshot, runtime, "runtime", |_| true);
        }
        plan
    };

    let models = Path::new("models");
    let dir = qwen::dir(models);
    let mut plans = Vec::new();
    for &(quant, custom, base) in qwen::QUANTS {
        let suffix = if quant == qwen::QUANTS[0].0 { String::new() } else { format!("-{}", quant.to_ascii_lowercase()) };
        let talkers = format!("qwen3-tts{suffix}");
        let design = format!("qwen3-tts-design{suffix}");
        for (mode, native, component, path) in [
            ("qwen-base", false, &talkers, dir.join(base)),
            ("qwen-base-ru", false, &talkers, dir.join(base)),
            ("qwen-custom", true, &talkers, dir.join(custom)),
            ("qwen-design", true, &design, qwen::design_talker(models, quant)),
        ] {
            let key = format!("{mode}:{quant}");
            if !snapshot.wants(&key) { continue; }
            let mut plan = new_plan(key, native);
            plan.direct(&snapshot, QWEN_ENGINE, "codec", &dir.join(qwen::CODEC));
            plan.direct(&snapshot, component, "talker", &path);
            if mode == "qwen-base-ru" {
                plan.direct(&snapshot, qwen::STRESS_UNIT, "stress", &dir.join(qwen::STRESS_LORA));
            }
            plans.push(plan);
        }
    }

    if !snapshot.wants(supertonic::ENGINE) { return plans; }
    let mut plan = new_plan(supertonic::ENGINE.to_string(), false);
    let dir = supertonic::dir(models);
    for graph in ["duration_predictor", "text_encoder", "vector_estimator", "vocoder"] {
        plan.direct(&snapshot, supertonic::DIR, "graph", &dir.join("onnx").join(format!("{graph}.onnx")));
    }
    for config in ["tts.json", "unicode_indexer.json"] {
        plan.direct(&snapshot, supertonic::DIR, "config", &dir.join("onnx").join(config));
    }
    for voice in supertonic::VOICES {
        plan.direct(&snapshot, supertonic::DIR, "style", &dir.join("voice_styles").join(format!("{voice}.json")));
    }
    plan.direct(&snapshot, supertonic::DIR, "license", &dir.join("LICENSE"));
    plans.push(plan);
    plans
}

#[cfg(test)]
mod tests;
