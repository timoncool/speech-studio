use super::{hw, models};
use crate::app::component_sessions::{JobSnapshot, Sessions};
use crate::app::component_sessions::devices::DeviceLease;
use crate::app::Localize;
use crate::components::capabilities::targets::{target_device, target_id, visible_cards};
use dub_core::proc::target::{ChildTarget, Visibility};
use dub_sep::asset::Build;
use dub_sep::Backend;
use hw::{Availability, HostPackage, LocalDevice, LocalInventory};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};

#[cfg(test)]
mod proof_tests;
mod managed;

pub(crate) struct Bundle {
    pub(crate) cli: PathBuf,
    pub(crate) files: Vec<(String, speech_setup::FileIdentity)>,
    pub(crate) managed: Vec<managed::Members>,
    pub(crate) runtime_dirs: Vec<PathBuf>,
}

#[derive(PartialEq, Eq)]
pub(crate) enum Placement {
    Cpu,
    MetalAndCpu,
    Vulkan(u32),
    Cuda(Build, String),
}

impl Placement {
    fn resolve(inventory: &LocalInventory, id: &str) -> Result<Self, String> {
        if inventory.host == HostPackage::MetalAndCpu && id == target_id("mixed", ()) {
            return Ok(Self::MetalAndCpu);
        }
        let key = target_device(inventory, id)?;
        match inventory.resolve(&key).map_err(|_| "device_missing")? {
            LocalDevice::Cpu => Ok(Self::Cpu),
            LocalDevice::MetalAndCpu => Ok(Self::MetalAndCpu),
            LocalDevice::Vulkan(card) => Ok(Self::Vulkan(card.physical_index)),
            LocalDevice::Cuda(card) => {
                let build = match card.cuda_build.ok_or("backend_unavailable")? {
                    hw::CudaBuild::Cuda12 => Build::Cuda12,
                    hw::CudaBuild::Cuda13 => Build::Cuda13,
                };
                let mask = hw::cards::child_mask(card.id.as_ref().ok_or("identity_unknown")?)
                    .map_err(|_| "visibility_changed")?;
                let mut command = std::process::Command::new(dub_sep::ENGINE_CLI_FILE);
                mask.apply_to(&mut command).map_err(|_| "visibility_changed")?;
                let uuid = command.get_envs().find(|(name, _)| *name == "CUDA_VISIBLE_DEVICES")
                    .and_then(|(_, value)| value?.to_str()).ok_or("identity_unknown")?.to_owned();
                Ok(Self::Cuda(build, uuid))
            }
        }
    }

    pub(crate) fn address(&self) -> (Build, ChildTarget<'_>) {
        match self {
            Self::Cpu | Self::MetalAndCpu => (Build::Cpu, ChildTarget::Cpu),
            Self::Vulkan(index) => (Build::Vulkan, ChildTarget::Vulkan { physical_index: *index }),
            Self::Cuda(build, uuid) => (*build, ChildTarget::Cuda { uuid }),
        }
    }

    pub(crate) fn select(sel: &Value, inventory: &LocalInventory, assigned: Option<&str>)
        -> Result<(String, Self), String>
    {
        Self::select_with(sel, inventory, assigned, &Visibility::inherited(), Self::resolve)
    }

    pub(crate) fn select_with(sel: &Value, inventory: &LocalInventory, assigned: Option<&str>,
        visibility: &Visibility, resolve: impl FnOnce(&LocalInventory, &str) -> Result<Self, String>)
        -> Result<(String, Self), String>
    {
        for key in ["sep_backend", "local_backend"] {
            if sel.get(key).is_some_and(|v| !v.as_str().is_some_and(|s| models::is_selection_value(key, s))) {
                return Err("invalid_backend".into());
            }
        }
        let mode = models::backend(sel, "sep_backend");
        let devices = &sel["device_selection"];
        let saved = &devices["sep_backend"];
        if !devices.is_null() && !devices.is_object() || !saved.is_null() && saved["backend"] != mode {
            return Err("selection_changed".into());
        }
        let indexed = sel.get("gpu_index").filter(|v| *v != "auto" && matches!(mode, "gpu" | "auto"));
        if let Some(index) = indexed {
            let n = index.as_u64().or_else(|| index.as_str()?.parse().ok())
                .filter(|n| *n < 64).ok_or("invalid_gpu_index")?;
            if saved["indexed"] != true || devices["index"] != n || devices["cuda"] != saved["target"] {
                return Err("identity_unknown".into());
            }
        } else if saved["indexed"] == true {
            return Err("selection_changed".into());
        }
        let saved_id = if saved.is_null() { None } else {
            Some(saved["target"].as_str().ok_or("device_missing")?)
        };
        if indexed.is_some() && saved_id.is_none_or(|id| id == target_id("auto", ())) {
            return Err("identity_unknown".into());
        }
        let explicit = saved_id.filter(|id| mode != "auto" || *id != target_id("auto", ()));
        if assigned.zip(explicit).is_some_and(|(a, b)| a != b) {
            return Err("device_changed".into());
        }
        let id = if inventory.host == HostPackage::MetalAndCpu {
            if !cfg!(all(target_os = "macos", target_arch = "aarch64")) || !matches!(mode, "auto" | "cpu")
                || assigned.is_some() || explicit.is_some_and(|id| id != target_id("cpu", ())) {
                return Err("backend_unavailable".into());
            }
            target_id("mixed", ())
        } else if let Some(id) = assigned.or(explicit) {
            id.to_owned()
        } else if mode == "cpu" {
            target_id("cpu", ())
        } else {
            let cards = visible_cards(inventory);
            let backend = match mode {
                "auto" if cards.iter().any(|c| c.backend == "gpu" && c.slot == 0 && c.supported) => "gpu",
                "auto" if matches!(&inventory.vulkan, Availability::Available(cards)
                    if cards.iter().any(|c| c.visible_index == 0 && !c.nvidia)) => "vulkan",
                "auto" => return Ok((target_id("cpu", ()), Self::Cpu)),
                other => other,
            };
            let mut candidates = cards.iter().filter(|c| c.backend == backend && c.slot == 0);
            let card = candidates.next().ok_or("device_missing")?;
            if !card.supported || candidates.next().is_some() { return Err("backend_unavailable".into()); }
            card.id.clone()
        };
        let placement = resolve(inventory, &id)?;
        if (indexed.is_some() && !matches!(placement, Self::Cuda(..)))
            || !matches!((&placement, mode), (_, "auto") | (Self::Cpu | Self::MetalAndCpu, "cpu")
            | (Self::Vulkan(_), "vulkan") | (Self::Cuda(..), "gpu")) {
            return Err("backend_unavailable".into());
        }
        placement.address().1.validate(visibility)?;
        Ok((id, placement))
    }

    pub(crate) fn invoke<T>(&self, input: &Path, cli: &Path, model: &Path,
        target: &str, lease: Option<&DeviceLease>,
        separate: impl FnOnce(&Path, &Path, &Path, &Path, ChildTarget<'_>) -> Result<dub_sep::Observed, dub_sep::SepError>,
        check: impl Fn() -> Result<(), String>,
        consume: impl FnOnce(dub_sep::SepResult) -> Result<T, String>,
    ) -> Result<(T, Value), String> {
        let stage = tempfile::tempdir_in(input.parent().ok_or("invalid_input")?).map_err(|e| e.to_string())?;
        let output = (|| {
            check()?;
            let result = separate(input, &stage.path().join("stems"), cli, model, self.address().1);
            check()?;
            let observed = result.map_err(|e| e.localize())?;
            let actual = match (self, observed.backend) {
                (Self::Cpu | Self::MetalAndCpu, Backend::Cpu) => "cpu",
                (Self::MetalAndCpu, Backend::Metal) => "metal",
                (Self::Cuda(Build::Cuda12 | Build::Cuda13, _), Backend::Cuda) => "gpu",
                (Self::Vulkan(_), Backend::Vulkan) => "vulkan",
                _ => return Err("backend_mismatch".into()),
            };
            if let Some(lease) = lease {
                lease.confirm(target, &lease.assignment().generation).map_err(|e| e.to_string())?;
                check()?;
            }
            let value = consume(observed.stems)?;
            Ok((value, json!({"type":"progress", "stage":"separation", "plannedTargetId":target,
                "runningTargetId":target, "actualBackend":actual})))
        })();
        if let Err(e) = stage.close() {
            return Err(match output {
                Err(error) => format!("{error}; separation cleanup: {e}"),
                Ok(_) => format!("separation cleanup: {e}"),
            });
        }
        check()?;
        output
    }
}

pub(crate) struct Separation {
    snapshot: JobSnapshot,
    unit: Option<&'static str>,
    route: Option<String>,
    target: String,
    placement: Placement,
    bundle: Bundle,
    model: PathBuf,
    identity: speech_setup::FileIdentity,
    bytes: u64,
}

impl Separation {
    pub(crate) fn capture(root: &Path, models: &Path) -> Result<Self, String> {
        crate::jobs::check_cancelled()?;
        let snapshot = match crate::jobs::current_components() {
            Some(snapshot) if snapshot.belongs_to(root, models) => snapshot,
            Some(_) => return Err("selection_changed".into()),
            None => Sessions::pin_live(root, models).map_err(|e| e.to_string())?,
        };
        let sel = models::try_load_selection(models).map_err(|e| e.to_string())?;
        let external = std::env::var_os("SPEECH_STUDIO_BSROFORMER_MODEL");
        let catalogue_model = external.is_none();
        let model = models::resolve_sep_in(models, &sel, Some(&snapshot), external)
            .map_err(|e| format!("BS-Roformer: {e:#}"))?;
        let identity = speech_setup::opened_identity(&std::fs::File::open(&model).map_err(|e| e.to_string())?)
            .map_err(|e| e.to_string())?;
        let mut unit = None;
        let mut legacy = None;
        if catalogue_model {
            let (_, id, path) = models::SEP_WEIGHTS.into_iter().find(|(_, _, path)| model.ends_with(path))
                .ok_or("unknown_member")?;
            unit = Some(id);
            if model == models.join(path) { legacy = unit; }
        }
        let assignment = unit.map(|id| snapshot.separation_assignment(id)).transpose()
            .map_err(|e| e.to_string())?.flatten();
        let route = assignment.map(|a| a.request.route_id.clone());
        let inventory = hw::refresh_local_inventory();
        let (target, placement) = Placement::select(&sel, &inventory, assignment.map(|a| a.candidate.target_id.as_str()))?;
        let bundle = Bundle::capture(&snapshot, root, models, placement.address().0, legacy)
            .map_err(|e| format!("BS-Roformer: {e:#}"))?;
        let bytes = if let Some(id) = unit {
            let manifest = crate::setup::manifest();
            let component = manifest.iter().find(|c| c.id == id).ok_or("unknown_component")?;
            speech_setup::availability_at(root, models, component).vram
        } else {
            std::fs::metadata(&model).map_err(|e| e.to_string())?.len()
        };
        let plan = Self { snapshot, unit, route, target, placement, bundle, model, identity, bytes };
        plan.check(root, models)?;
        Ok(plan)
    }

    pub(crate) fn check(&self, root: &Path, models: &Path) -> Result<(), String> {
        crate::jobs::check_cancelled()?;
        if !self.snapshot.belongs_to(root, models) { return Err("selection_changed".into()); }
        let build = self.placement.address().0;
        for unit in std::iter::once(build.component()).chain(build.runtime_component()).chain(self.unit) {
            self.snapshot.check_separation_generation(unit).map_err(|e| e.to_string())?;
        }
        if models::LAUNCH.get().is_some_and(|l| l.library == models && !l.unchanged()) {
            return Err("visibility_changed".into());
        }
        let file = std::fs::File::open(&self.model).map_err(|e| e.to_string())?;
        if speech_setup::opened_identity(&file).map_err(|e| e.to_string())? != self.identity {
            return Err("generation_changed".into());
        }
        self.bundle.check(root, models).map_err(|e| e.to_string())
    }

    pub(crate) fn run<T>(&self, root: &Path, models: &Path, input: &Path, progress: &dyn Fn(Value),
        consume: impl FnOnce(dub_sep::SepResult) -> Result<T, String>) -> Result<T, String>
    {
        // Each window reopens its inputs by name. Deny replacement between child exits.
        #[cfg(windows)]
        let _files = {
            use std::os::windows::fs::OpenOptionsExt;
            let mut paths = vec![self.model.clone()];
            paths.extend(self.bundle.paths(root, models).map_err(|e| e.to_string())?
                .into_iter().map(|(path, _)| path));
            paths.into_iter().map(|path| std::fs::File::options().read(true).share_mode(1).open(path))
                .collect::<std::io::Result<Vec<_>>>().map_err(|e| e.to_string())?
        };
        let (lease, _budget, inventory) = if let Some(route) = &self.route {
            let (lease, inventory) = self.snapshot.start_addressed_device(route).map_err(|e| e.to_string())?;
            (Some(lease), None, inventory)
        } else {
            let (budget, inventory) = self.snapshot.reserve_separation(&self.target, self.bytes)
                .map_err(|e| e.to_string())?;
            (None, Some(budget), inventory)
        };
        if Placement::resolve(&inventory, &self.target)? != self.placement {
            return Err("device_changed".into());
        }
        let check = || {
            self.check(root, models)?;
            if let Some(lease) = &lease { lease.check_separation().map_err(|e| e.to_string())?; }
            Ok(())
        };
        let (result, event) = self.placement.invoke(input, &self.bundle.cli, &self.model,
            &self.target, lease.as_ref(), |wav, out, cli, model, target| {
                dub_sep::separate_observed_with_runtime(wav, out, cli, model, target, &self.bundle.runtime_dirs)
            }, check, consume)?;
        progress(event);
        check()?;
        Ok(result)
    }
}
