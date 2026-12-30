use super::{JobSnapshot, Lease, Live, Map, Sessions};
use crate::components::capabilities::targets::target_device;
use crate::engines::profiles::{self, ProfileSelection, ProfileSnapshot};
use crate::engines::models;
use crate::engines::hw::{DeviceKey, LocalDevice, LocalInventory, MemoryGroup};
use anyhow::{ensure, Context, Result};
use serde::{Deserialize, Serialize};
use std::sync::Arc;
use std::time::Instant;
use uuid::Uuid;

mod restore;

#[cfg(test)]
pub(crate) mod tests {
    include!("devices/tests.rs");

    pub(crate) fn llama_studio() -> (tempfile::TempDir, crate::AppState) {
        studio()
    }

    pub(crate) fn llama_plan(sessions: &Sessions, target: &str, ram: u64) -> Result<Assignment> {
        let revision = sessions.request_device(request("llama", target))?;
        let mut next = candidate(sessions, target);
        next.requirements.ram = ram;
        sessions.prepare_device("llama", revision, next, probe)
    }

    pub(crate) fn llama_lease(snapshot: &JobSnapshot) -> Result<DeviceLease> {
        snapshot.reserve_device("llama", probe)
    }

    #[tokio::test]
    async fn changed_mode_release_revision_and_late_stage_edit_invalidate_a_profile_plan() {
        let (_dir, app) = studio();
        let sessions = &app.sessions;
        let entry = acpp_server::ModelEntry::audio8_tts(crate::engines::acpp::AUDIO8, std::path::Path::new("fixture"));
        let mut row = json!({
            "engine":"audio.cpp", "family":entry.family, "model":entry.id, "mode":entry.mode, "task":entry.task,
            "planned_backend":"cpu", "backend":"cpu", "installed":true, "available":true,
            "running":true, "usable":true, "request_params":["seed"], "release_id":"a", "abi":"gguf",
            "plannedTargetId":"cpu", "requestedTargetId":"cpu", "revision":"first",
            "targets":[{"targetId":"cpu","kind":"cpu","backend":"cpu","state":"ready"}]
        });
        let route = profiles::route_id(&row);
        row["route_id"] = json!(route);
        let selection: ProfileSelection = serde_json::from_value(json!({
            "route_id":route, "targetId":"cpu", "request":{"seed":1}
        })).unwrap();
        let revision = sessions.request_device(request(&route, "cpu")).unwrap();
        let proposal = sessions.prepare_device_plan(std::slice::from_ref(&row), &selection,
            revision, candidate(sessions, "cpu"), probe).unwrap();
        for field in ["mode", "release_id", "revision", "plannedTargetId", "route_id"] {
            let mut changed = row.clone();
            changed[field] = "other".into();
            assert!(sessions.confirm_device_plan(proposal.plan_id(), &[changed], &selection).is_err(), "{field}");
        }
        models::set_selection(&sessions.models, "tts_backend", "gpu").unwrap();
        assert!(sessions.confirm_device_plan(proposal.plan_id(), &[row], &selection).is_err());
        assert!(sessions.pin().unwrap().device(&route).is_err());
    }

    #[tokio::test]
    async fn preset_does_not_replace_route_specific_requests() {
        let (dir, app) = studio();
        let sessions = &app.sessions;
        sessions.request_device(request("asr-offline", "cpu")).unwrap();
        sessions.request_device(request("tts-streaming", "cuda-b")).unwrap();
        models::set_selection(&sessions.models, "bench", "1").unwrap();
        crate::engines::presets::apply(&sessions.models, "cloud").unwrap();
        let saved = Sessions::open(dir.path()).requested_devices().unwrap();
        assert_eq!(saved["asr-offline"].requested_target_id, "cpu");
        assert_eq!(saved["tts-streaming"].requested_target_id, "cuda-b");
        assert_eq!(models::try_load_selection(&sessions.models).unwrap()["bench"], "1");
    }

    #[tokio::test]
    async fn offline_rollback_after_failed_activation_survives_reopen() {
        let (dir, app) = studio();
        let sessions = &app.sessions;
        let first = plan(sessions, "voice", "cpu");
        let lease = sessions.pin().unwrap().start_device("voice", probe).unwrap();
        lease.confirm("cpu", &first.generation).unwrap();
        assert!(lease.confirm("cpu", &first.generation).is_err());
        drop(lease);
        let next = plan(sessions, "voice", "cuda-a");
        let lease = sessions.pin().unwrap().start_device("voice", probe).unwrap();
        assert!(lease.confirm("cuda-b", &next.generation).is_err());
        drop(lease);
        let reopened = Sessions::open(dir.path());
        let status = reopened.device_status("voice").unwrap();
        assert_eq!(status.requested.confirmed.unwrap().requested_target_id, "cpu");
        assert!(status.running.is_empty());
        reopened.rollback_device("voice", next.revision).unwrap();
        let restored = Sessions::open(dir.path()).device_status("voice").unwrap();
        assert_eq!(restored.requested.request.requested_target_id, "cpu");
    }
}

#[derive(Clone, Serialize, Deserialize, PartialEq, Eq)]
pub(crate) struct Request {
    pub route_id: String,
    pub unit: String,
    pub requested_target_id: String,
    pub automatic: bool,
}

#[derive(Clone, Serialize, Deserialize)]
pub(crate) struct Intent {
    pub request: Request,
    pub revision: u64,
    pub previous: Option<Request>,
    pub confirmed: Option<Request>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    saved: Option<restore::Saved>,
}

#[derive(Clone, Copy, Default)]
pub(crate) struct Requirements {
    pub ram: u64,
    pub vram: u64,
    pub estimate: Option<u64>,
}

#[derive(Clone, PartialEq, Eq)]
enum Pool {
    System,
    Physical(MemoryGroup),
    #[cfg(test)]
    Fixture(u8),
}

// Live's legacy GPU selector and the native runner both require the default
// card. Managed leases also carry the CUDA/Vulkan physical memory identity.
struct Occupant {
    pool: Option<Pool>,
    exclusive: bool,
}

static OCCUPANTS: std::sync::Mutex<Vec<std::sync::Weak<Occupant>>> = std::sync::Mutex::new(Vec::new());

pub(crate) struct PhysicalLease(#[allow(dead_code)] Arc<Occupant>);

impl PhysicalLease {
    #[cfg(test)]
    pub(crate) fn fixture(card: u8, exclusive: bool) -> Result<Self> {
        Self::claim(Some(Pool::Fixture(card)), exclusive)
    }

    fn claim(pool: Option<Pool>, exclusive: bool) -> Result<Self> {
        let mut owners = OCCUPANTS.lock().map_err(|_| anyhow::anyhow!("device_registry_failed"))?;
        owners.retain(|owner| owner.strong_count() != 0);
        for active in owners.iter().filter_map(std::sync::Weak::upgrade) {
            if exclusive || active.exclusive {
                ensure!(pool.is_some() && active.pool.is_some() && active.pool != pool, "busy");
            }
        }
        let owner = Arc::new(Occupant { pool, exclusive });
        owners.push(Arc::downgrade(&owner));
        Ok(Self(owner))
    }

    pub(crate) fn live() -> Result<Self> {
        Self::claim(None, false)
    }

    pub(crate) fn train(group: MemoryGroup) -> Result<Self> {
        ensure!(matches!(group, MemoryGroup::Cuda(_)), "identity_unknown");
        Self::claim(Some(Pool::Physical(group)), true)
    }
}

pub(crate) struct Resources {
    target: String,
    pool: Pool,
    ram: Option<u64>,
    vram: Option<u64>,
    pub device: Option<DeviceKey>,
}

impl Resources {
    pub(crate) fn claim_audio(&self) -> Result<PhysicalLease> {
        PhysicalLease::claim(Some(self.pool.clone()), false)
    }

    pub(crate) fn read(inventory: &LocalInventory, target: &str, ram: Option<u64>) -> Result<Self> {
        Self::read_for(inventory, target, ram, false)
    }

    pub(crate) fn read_llama(inventory: &LocalInventory, target: &str, ram: Option<u64>) -> Result<Self> {
        Self::read_for(inventory, target, ram, true)
    }

    fn read_for(inventory: &LocalInventory, target: &str, ram: Option<u64>, addressed_vulkan: bool) -> Result<Self> {
        let device = target_device(inventory, target).map_err(anyhow::Error::msg)?;
        match inventory.resolve(&device).map_err(|_| anyhow::anyhow!("device_missing"))? {
            LocalDevice::Cuda(card) => {
                ensure!(card.cuda_build.is_some(), "backend_unavailable");
                crate::engines::hw::cards::child_mask(card.id.as_ref().context("identity_unknown")?)
                    .map_err(|_| anyhow::anyhow!("visibility_changed"))?;
            }
            LocalDevice::Vulkan(card) if !addressed_vulkan => ensure!(card.visible_index == 0, "device_selection_unsupported"),
            _ => {}
        }
        let group = inventory.memory_group(&device).map_err(|_| anyhow::anyhow!("identity_unknown"))?;
        let vram = match &group {
            MemoryGroup::Unknown => anyhow::bail!("identity_unknown"),
            MemoryGroup::Cuda(id) => match inventory.resolve(&DeviceKey::Cuda(id.clone())) {
                Ok(LocalDevice::Cuda(card)) => card.free_bytes,
                _ => anyhow::bail!("device_missing"),
            },
            MemoryGroup::Vulkan(_) | MemoryGroup::System => None,
        };
        let pool = if group == MemoryGroup::System { Pool::System } else { Pool::Physical(group) };
        Ok(Self { target: target.into(), pool, ram, vram, device: Some(device) })
    }
}

/// Supplied by the route owner from a ready capability, never from client memory estimates.
#[derive(Clone)]
pub(crate) struct Candidate {
    pub target_id: String,
    pub release_id: String,
    pub abi: String,
    pub digest: [u8; 32],
    pub expires: Instant,
    pub requirements: Requirements,
    pub process_slot: Option<String>,
    pub fixed_dll: bool,
}

#[derive(Clone)]
pub(crate) struct Assignment {
    pub request: Request,
    pub revision: u64,
    pub candidate: Candidate,
    pub generation: String,
    pool: Pool,
    token: Uuid,
    profile: Option<Arc<ProfileSnapshot>>,
    stage: Option<(&'static str, serde_json::Value)>,
    // HTTP preview is not a preference: the durable intent remains the previous
    // one until the package/profile and target are committed together.
    preview_base: Option<u64>,
}

pub(crate) struct Status {
    pub requested: Intent,
    pub planned: Option<Assignment>,
    pub running: Vec<Assignment>,
    pub pending: bool,
    pub restart: bool,
}

struct Reservation {
    assignment: Assignment,
    confirmed: bool,
    outstanding: Requirements,
}

#[derive(Default)]
pub(super) struct Registry {
    separations: Vec<std::sync::Weak<SeparationBudget>>,
    pub(super) proposals: Map<String, Assignment>,
    pub(super) plans: Map<String, Assignment>,
    active: Map<Uuid, Reservation>,
    fixed: Map<String, Assignment>,
    materializations: u64,
}

impl Assignment {
    pub(crate) fn plan_id(&self) -> Uuid { self.token }

    pub(crate) fn profile(&self) -> Option<&ProfileSnapshot> { self.profile.as_deref() }

    fn compatible(&self, other: &Self) -> bool {
        self.generation == other.generation && self.candidate.target_id == other.candidate.target_id
            && self.candidate.abi == other.candidate.abi
    }

    fn conflicts(&self, other: &Self) -> bool {
        self.request.route_id == other.request.route_id ||
            self.candidate.process_slot.is_some() && self.candidate.process_slot == other.candidate.process_slot
    }

    pub(super) fn check_profile(&self, live: &Live, models_root: &std::path::Path, digest: [u8; 32],
        plan_id: Uuid, profile: &ProfileSnapshot) -> Result<()> {
        ensure!(self.token == plan_id, "selection_changed");
        ensure!(self.profile() == Some(profile), "profile_changed");
        let (key, expected) = self.stage.as_ref().context("profile_changed")?;
        ensure!(models::stage_binding(models_root, key)? == *expected, "selection_changed");
        ensure!(self.candidate.digest == digest, "digest_changed");
        self.check(live)
    }

    fn check(&self, live: &Live) -> Result<()> {
        let route = &self.request.route_id;
        let current = live.index.devices.get(route);
        if let Some(base) = self.preview_base {
            ensure!(current.map_or(0, |i| i.revision) == base, "selection_changed");
        } else {
            ensure!(current.is_some_and(|i| i.revision == self.revision && i.request == self.request),
                "selection_changed");
        }
        ensure!(live.index.selected.get(&self.request.unit) == Some(&self.generation), "generation_changed");
        // The timeout protects the pending confirmation, not the lifetime of
        // a saved route. Each launch still rechecks budget, storage and identity.
        let applied = self.stage.is_some() && self.preview_base.is_none()
            && live.devices.plans.get(route).is_some_and(|active| active.token == self.token);
        ensure!(applied || self.candidate.expires > Instant::now(), "confirmation_expired");
        Ok(())
    }

    pub(super) fn stage_intent(&mut self, index: &mut super::Index) -> Result<()> {
        if let Some(base) = self.preview_base.take() {
            let current = index.devices.entry(self.request.route_id.clone()).or_insert_with(|| Intent {
                request: self.request.clone(), revision: 0, previous: None, confirmed: None, saved: None,
            });
            ensure!(current.revision == base, "selection_changed");
            current.saved = Some(restore::Saved::new(self)?);
            current.request = self.request.clone();
            current.revision = self.revision;
        }
        Ok(())
    }

    fn budget(&self, live: &Live, sample: &Resources, epoch: u64) -> Result<()> {
        self.check(live)?;
        ensure!(epoch == live.devices.materializations, "memory_changed");
        ensure!(sample.target == self.candidate.target_id && sample.pool == self.pool, "device_changed");
        sample.budget(live, self.candidate.requirements)
    }

    fn restart(&self, live: &Live) -> bool {
        live.devices.fixed.values().any(|old| self.conflicts(old) && !self.compatible(old))
    }
}

pub(crate) struct SeparationBudget {
    pool: Pool,
    requirements: Requirements,
    _physical: Option<PhysicalLease>,
}

impl Resources {
    fn budget(&self, live: &Live, mut total: Requirements) -> Result<()> {
        let mut add = |pool: &Pool, pending: Requirements| -> Result<()> {
            total.ram = total.ram.checked_add(pending.ram).context("insufficient_ram")?;
            if pool == &self.pool {
                total.vram = total.vram.checked_add(pending.vram).context("insufficient_vram")?;
            } else if pool == &Pool::System {
                total.ram = total.ram.checked_add(pending.vram).context("insufficient_ram")?;
            }
            Ok(())
        };
        for reservation in live.devices.active.values() {
            add(&reservation.assignment.pool, reservation.outstanding)?;
        }
        for reservation in live.devices.separations.iter().filter_map(std::sync::Weak::upgrade) {
            add(&reservation.pool, reservation.requirements)?;
        }
        if self.pool == Pool::System {
            total.ram = total.ram.checked_add(total.vram).context("insufficient_ram")?;
        } else if total.vram > 0 {
            ensure!(self.vram.context("vram_unknown")? >= total.vram, "insufficient_vram");
        }
        if total.ram > 0 {
            ensure!(self.ram.context("ram_unknown")? >= total.ram, "insufficient_ram");
        }
        Ok(())
    }
}

impl Sessions {
    pub(crate) fn requested_devices(&self) -> Result<Map<String, Request>> {
        self.access(|live| Ok(live.index.devices.iter()
            .map(|(route, intent)| (route.clone(), intent.request.clone())).collect()))
    }

    pub(crate) fn request_device(&self, request: Request) -> Result<u64> {
        let _permit = self.permit()?;
        ensure!(!request.route_id.is_empty() && !request.unit.is_empty() && !request.requested_target_id.is_empty(),
            "invalid_request");
        self.access(|live| {
            let mut index = live.index.clone();
            let route = request.route_id.clone();
            let intent = index.devices.entry(route.clone()).or_insert_with(|| Intent {
                request: request.clone(), revision: 0, previous: None, confirmed: None, saved: None,
            });
            intent.saved = None;
            intent.request = request;
            intent.revision = intent.revision.checked_add(1).context("revision_overflow")?;
            let revision = intent.revision;
            self.publish(live, index)?;
            live.devices.plans.remove(&route);
            live.devices.proposals.remove(&route);
            Ok(revision)
        })
    }

    pub(crate) fn rollback_device(&self, route: &str, revision: u64) -> Result<u64> {
        let _permit = self.permit()?;
        self.access(|live| {
            let mut index = live.index.clone();
            let intent = index.devices.get_mut(route).context("not_requested")?;
            ensure!(intent.revision == revision, "selection_changed");
            let target = if intent.confirmed.as_ref() == Some(&intent.request) {
                &intent.previous
            } else {
                &intent.confirmed
            };
            intent.request = target.clone().context("rollback_unavailable")?;
            intent.saved = None;
            let next = revision.checked_add(1).context("revision_overflow")?;
            intent.revision = next;
            self.publish(live, index)?;
            live.devices.plans.remove(route);
            live.devices.proposals.remove(route);
            Ok(next)
        })
    }

    pub(crate) fn device_status(&self, route: &str) -> Result<Status> {
        self.restore_device_plans()?;
        self.access(|live| {
            let requested = live.index.devices.get(route).context("not_requested")?.clone();
            let planned = live.devices.plans.get(route).filter(|p| p.check(live).is_ok()).cloned();
            let running: Vec<_> = live.devices.active.values()
                .filter(|r| r.confirmed && r.assignment.request.route_id == route)
                .map(|r| r.assignment.clone()).collect();
            let pending = !running.iter().any(|r| r.revision == requested.revision
                && planned.as_ref().is_none_or(|plan| plan.token == r.token));
            let restart = planned.as_ref().is_some_and(|p| p.restart(live));
            Ok(Status { requested, planned, running, pending, restart })
        })
    }

    pub(crate) fn prepare_device(&self, route: &str, revision: u64, candidate: Candidate,
        probe: impl FnOnce(&str) -> Result<Resources>) -> Result<Assignment>
    {
        self.prepare_assignment(route, revision, candidate, None, None, probe)
    }

    #[cfg(test)]
    pub(crate) fn prepare_device_plan(&self, routes: &[serde_json::Value], selection: &ProfileSelection,
        revision: u64, candidate: Candidate, probe: impl FnOnce(&str) -> Result<Resources>) -> Result<Assignment>
    {
        self.preview_device(routes, selection, revision, candidate, None, probe)
    }

    pub(crate) fn preview_device(&self, routes: &[serde_json::Value], selection: &ProfileSelection,
        revision: u64, candidate: Candidate, requested: Option<Request>,
        probe: impl FnOnce(&str) -> Result<Resources>) -> Result<Assignment>
    {
        let profile = profiles::resolve_activation(routes, selection).map_err(|e| anyhow::anyhow!("{e}"))?;
        let row = routes.iter().find(|r| r["route_id"] == selection.route_id).context("route_missing")?;
        ensure!(row["plannedTargetId"] == candidate.target_id, "device_changed");
        ensure!(row["release_id"] == candidate.release_id && row["abi"] == candidate.abi, "incompatible_abi");
        let stage = models::audio_stage(row["task"].as_str().context("unsupported_mode")?);
        let binding = models::stage_binding(&self.models, stage)?;
        let target = selection.target_id.as_deref().context("target_missing")?;
        let automatic = row["targets"].as_array().context("target_missing")?.iter()
            .any(|t| t["targetId"] == target && t["kind"] == "auto");
        self.prepare_assignment(&selection.route_id, revision, candidate, requested,
            Some((selection, profile, stage, binding, automatic)), probe)
    }

    fn prepare_assignment(&self, route: &str, revision: u64, candidate: Candidate, proposed: Option<Request>,
        profile: Option<(&ProfileSelection, ProfileSnapshot, &'static str, serde_json::Value, bool)>,
        probe: impl FnOnce(&str) -> Result<Resources>) -> Result<Assignment>
    {
        let _permit = self.permit()?;
        let preview_base = proposed.as_ref().map(|_| revision);
        let (request, receipt, epoch, changed) = self.access(|live| {
            let current = live.index.devices.get(route);
            ensure!(current.map_or(0, |i| i.revision) == revision, "selection_changed");
            let request = match &proposed {
                Some(request) => {
                    ensure!(request.route_id == route && !request.unit.is_empty() && !request.requested_target_id.is_empty(),
                        "invalid_request");
                    request
                }
                None => &current.context("not_requested")?.request,
            };
            let key = live.index.selected.get(&request.unit).context("not_selected")?;
            let receipt = live.index.installed.get(key).context("missing_receipt")?;
            ensure!(receipt.slot() == &request.unit, "generation_changed");
            Ok((request.clone(), receipt.clone(), live.devices.materializations, current.is_none_or(|i| i.request != *request)))
        })?;
        let revision = if changed { revision.checked_add(1).context("revision_overflow")? } else { revision };
        ensure!(request.automatic || request.requested_target_id == candidate.target_id, "device_changed");
        if let Some((selection, _, _, _, automatic)) = &profile {
            ensure!(selection.target_id.as_ref() == Some(&request.requested_target_id), "device_changed");
            ensure!(request.automatic == *automatic, "device_changed");
        }
        self.verify(&receipt)?;
        let catalogue = self.catalogue();
        ensure!(candidate.digest == catalogue.digest(), "digest_changed");
        let (_, selection) = super::Receipt::resolve(&catalogue, &receipt.unit, &receipt.release, &receipt.variant)?;
        let choice = selection.choices().iter().find(|c| c.unit_id == receipt.unit).context("missing_unit")?;
        ensure!(candidate.release_id == choice.release_id && candidate.abi == choice.abi, "incompatible_abi");
        let sample = probe(&candidate.target_id)?;
        ensure!(self.catalogue().digest() == candidate.digest, "digest_changed");
        let (profile, stage) = match profile {
            Some((_, snapshot, key, binding, _)) => (Some(Arc::new(snapshot)), Some((key, binding))),
            None => (None, None),
        };
        let plan = Assignment { request, revision, preview_base, candidate, generation: receipt.key, profile, stage,
            pool: sample.pool.clone(), token: Uuid::new_v4() };
        self.access(|live| {
            plan.budget(live, &sample, epoch)?;
            if plan.profile.is_some() {
                live.devices.proposals.insert(route.into(), plan.clone());
            } else {
                live.devices.proposals.remove(route);
                live.devices.plans.insert(route.into(), plan.clone());
            }
            Ok(plan)
        })
    }

    #[cfg(test)]
    pub(crate) fn confirm_device_plan(&self, plan_id: Uuid, routes: &[serde_json::Value],
        selection: &ProfileSelection) -> Result<Assignment>
    {
        let _permit = self.permit()?;
        let route = &selection.route_id;
        let profile = profiles::resolve(routes, selection, None).map_err(|e| anyhow::anyhow!("{e}"))?;
        let _held = models::selection_writes();
        let digest = self.catalogue().digest();
        self.access(|live| {
            let plan = live.devices.proposals.get(route).context("selection_changed")?;
            plan.check_profile(live, &self.models, digest, plan_id, &profile)?;
            let plan = live.devices.proposals.remove(route).context("selection_changed")?;
            live.devices.plans.insert(route.into(), plan.clone());
            Ok(plan)
        })
    }
}

impl JobSnapshot {
    pub(crate) fn check_separation_generation(&self, unit: &str) -> Result<()> {
        let pinned = self.0.selected.get(unit).map(|receipt| &receipt.key);
        self.0.owner.access(|live| {
            ensure!(live.index.selected.get(unit) == pinned, "generation_changed");
            Ok(())
        })
    }

    pub(crate) fn separation_assignment(&self, unit: &str) -> Result<Option<&Assignment>> {
        let route = self.0.owner.access(|live| {
            let mut routes = live.index.devices.iter().filter(|(_, i)| i.request.unit == unit);
            let route = routes.next().map(|(id, _)| id.clone());
            ensure!(routes.next().is_none(), "identity_unknown");
            Ok(route)
        })?;
        match route {
            Some(route) => self.audio_assignment(&route),
            None => Ok(None),
        }
    }

    pub(crate) fn reserve_separation(&self, target: &str, bytes: u64)
        -> Result<(Arc<SeparationBudget>, Arc<LocalInventory>)>
    {
        let owner = &self.0.owner;
        let epoch = owner.access(|live| Ok(live.devices.materializations))?;
        let inventory = crate::engines::hw::refresh_local_inventory();
        let ram = crate::engines::hw::snapshot();
        let free = ram.total_ram.checked_sub(ram.used_ram);
        let sample = if inventory.host == crate::engines::hw::HostPackage::MetalAndCpu {
            Resources { target: target.into(), pool: Pool::System, ram: free, vram: None,
                device: Some(DeviceKey::MetalAndCpu) }
        } else {
            Resources::read_for(&inventory, target, free, true)?
        };
        // A Vulkan heap size is not free VRAM. Serialize unmetered physical heaps.
        let unmetered = matches!(sample.pool, Pool::Physical(MemoryGroup::Vulkan(_)));
        let physical = (sample.pool != Pool::System)
            .then(|| PhysicalLease::claim(Some(sample.pool.clone()), unmetered)).transpose()?;
        let requirements = Requirements { vram: if unmetered { 0 } else { bytes },
            estimate: Some(bytes), ..Default::default() };
        owner.access(|live| {
            ensure!(epoch == live.devices.materializations, "memory_changed");
            live.devices.separations.retain(|r| r.strong_count() != 0);
            sample.budget(live, requirements)?;
            let budget = Arc::new(SeparationBudget { pool: sample.pool, requirements, _physical: physical });
            live.devices.separations.push(Arc::downgrade(&budget));
            Ok((budget, inventory))
        })
    }

    pub(crate) fn same_live_plan(&self, previous: &Self, model: &str, backend: &str) -> Result<bool> {
        let (id, family, task, mode) = crate::components::capabilities::audio_specs().into_iter()
            .find(|spec| spec.0 == model)
            .or_else(|| profiles::analysis::asset(model).map(|a| (a.route.model, a.route.family, a.route.task, a.route.mode)))
            .context("model_missing")?;
        let route = profiles::route_id(&serde_json::json!({"engine":"audio.cpp", "family":family,
            "task":task, "mode":mode, "model":id, "planned_backend":backend}));
        Ok(self.audio_assignment(&route)?.map(Assignment::plan_id)
            == previous.0.devices.get(&route).map(Assignment::plan_id))
    }

    // Compare at admission, never while a confirmed instance is processing PCM.
    pub(crate) fn live_devices(&self) -> Result<serde_json::Value> {
        let _held = models::selection_writes();
        let stages = ["asr_backend", "vad_backend", "langid_backend", "tts_backend"]
            .map(|key| self.audio_stage_binding(key)).into_iter().collect::<Result<Vec<_>>>()?;
        self.0.owner.access(|live| {
            let mut routes = std::collections::BTreeMap::new();
            for (route, intent) in &live.index.devices {
                let token = live.devices.plans.get(route).map(Assignment::plan_id);
                ensure!(token == self.0.devices.get(route).map(Assignment::plan_id), "selection_changed");
                routes.insert(route, (intent.revision, token.map(|id| id.to_string())));
            }
            Ok(serde_json::json!([stages, routes]))
        })
    }

    pub(crate) fn audio_stage_binding(&self, stage: &str) -> Result<serde_json::Value> {
        Ok(models::stage_binding(&self.0.owner.models, stage)?)
    }

    pub(crate) fn audio_assignment(&self, route: &str) -> Result<Option<&Assignment>> {
        let plan = self.0.devices.get(route);
        if let Some(plan) = plan {
            ensure!(self.0.owner.catalogue().digest() == plan.candidate.digest, "digest_changed");
            if let Some((key, expected)) = &plan.stage {
                ensure!(self.audio_stage_binding(key)? == *expected, "selection_changed");
            }
        }
        self.0.owner.access(|live| {
            if let Some(plan) = plan {
                plan.check(live)?;
                ensure!(live.devices.plans.get(route).is_some_and(|p| p.token == plan.token), "selection_changed");
            } else {
                ensure!(!live.index.devices.contains_key(route), "not_planned");
            }
            Ok(())
        })?;
        Ok(plan)
    }

    pub(crate) fn device(&self, route: &str) -> Result<&Assignment> {
        self.0.devices.get(route).context("not_planned")
    }

    pub(crate) fn start_device(&self, route: &str, probe: impl FnOnce(&str) -> Result<Resources>) -> Result<DeviceLease> {
        self.reserve_device(route, |target| {
            let sample = probe(target)?;
            if let Some(key @ DeviceKey::Cuda(_)) = &sample.device {
                let inventory = crate::engines::hw::local_inventory();
                ensure!(matches!(inventory.resolve(key), Ok(LocalDevice::Cuda(card)) if card.ordinal == 0),
                    "device_selection_unsupported");
            }
            Ok(sample)
        })
    }

    pub(crate) fn start_audio_device(&self, route: &str, expected: &DeviceKey,
        mask: Option<&crate::engines::hw::cards::ChildMask>) -> Result<DeviceLease>
    {
        ensure!(matches!(expected, DeviceKey::Cuda(_)) == mask.is_some(), "visibility_changed");
        self.reserve_device(route, |target| {
            let inventory = crate::engines::hw::refresh_local_inventory();
            let ram = crate::engines::hw::snapshot();
            let sample = Resources::read(&inventory, target, ram.total_ram.checked_sub(ram.used_ram))?;
            ensure!(sample.device.as_ref() == Some(expected), "device_changed");
            Ok(sample)
        })
    }

    pub(crate) fn start_llama_device(&self, route: &str) -> Result<(DeviceLease, Arc<LocalInventory>)> {
        self.start_addressed_device(route)
    }

    pub(crate) fn start_addressed_device(&self, route: &str) -> Result<(DeviceLease, Arc<LocalInventory>)> {
        let mut inventory = None;
        let lease = self.reserve_device(route, |target| {
            let current = crate::engines::hw::refresh_local_inventory();
            let ram = crate::engines::hw::snapshot();
            let sample = Resources::read_llama(&current, target, ram.total_ram.checked_sub(ram.used_ram))?;
            inventory = Some(current);
            Ok(sample)
        })?;
        Ok((lease, inventory.context("device_missing")?))
    }

    fn reserve_device(&self, route: &str, probe: impl FnOnce(&str) -> Result<Resources>) -> Result<DeviceLease> {
        let plan = self.device(route)?;
        let owner = &self.0.owner;
        let epoch = owner.access(|live| Ok(live.devices.materializations))?;
        let lease = self.acquire_resource(&plan.request.unit)?;
        ensure!(lease.generation() == plan.generation, "generation_changed");
        let sample = probe(&plan.candidate.target_id)?;
        let physical = (sample.pool != Pool::System)
            .then(|| PhysicalLease::claim(Some(sample.pool.clone()), false)).transpose()?;
        ensure!(owner.catalogue().digest() == plan.candidate.digest, "digest_changed");
        let id = Uuid::new_v4();
        let job = crate::jobs::current();
        owner.access(|live| {
            ensure!(!job.as_ref().is_some_and(|ctl| ctl.is_cancelled()), "job cancelled");
            ensure!(live.devices.plans.get(route).is_some_and(|p| p.token == plan.token), "selection_changed");
            ensure!(!plan.restart(live), "restart_required");
            ensure!(!live.devices.active.values().any(|r| plan.conflicts(&r.assignment)), "busy");
            plan.budget(live, &sample, epoch)?;
            live.devices.active.insert(id, Reservation { assignment: plan.clone(), confirmed: false,
                outstanding: plan.candidate.requirements });
            Ok(())
        })?;
        Ok(DeviceLease { id, lease, assignment: plan.clone(), device: sample.device, job, _physical: physical })
    }
}

/// Keep in the actual request or process owner until unload/exit, not in job history.
pub(crate) struct DeviceLease {
    _physical: Option<PhysicalLease>,
    id: Uuid,
    lease: Arc<Lease>,
    assignment: Assignment,
    device: Option<DeviceKey>,
    job: Option<Arc<crate::jobs::JobCtl>>,
}

impl DeviceLease {
    pub(crate) fn check_separation(&self) -> Result<()> {
        let owner = &self.lease.owner;
        owner.verify(&self.lease.receipt)?;
        ensure!(owner.catalogue().digest() == self.assignment.candidate.digest, "digest_changed");
        owner.access(|live| {
            ensure!(live.devices.active.contains_key(&self.id), "unmatched_lease");
            ensure!(live.index.selected.get(&self.assignment.request.unit) == Some(&self.assignment.generation),
                "generation_changed");
            Ok(())
        })
    }

    pub(crate) fn confirm_audio(&mut self, target: &str, generation: &str) -> Result<()> {
        self.confirm(target, generation)?;
        self.job = None;
        Ok(())
    }

    pub(crate) fn component(&self) -> &Lease { &self.lease }
    pub(crate) fn assignment(&self) -> &Assignment { &self.assignment }
    pub(crate) fn device(&self) -> Option<&DeviceKey> { self.device.as_ref() }

    pub(crate) fn confirm(&self, target: &str, generation: &str) -> Result<()> {
        let plan = &self.assignment;
        let owner = &self.lease.owner;
        ensure!(target == plan.candidate.target_id && generation == plan.generation, "device_changed");
        owner.verify(&self.lease.receipt)?;
        ensure!(owner.catalogue().digest() == plan.candidate.digest, "digest_changed");
        let route = &plan.request.route_id;
        let resident_permit = plan.candidate.fixed_dll.then(|| owner.permit()).transpose()?;
        let _held = models::selection_writes();
        if let Some((key, expected)) = &plan.stage {
            ensure!(models::stage_binding(&owner.models, key)? == *expected, "selection_changed");
        }
        owner.access(|live| {
            ensure!(!live.devices.active.get(&self.id).context("unmatched_lease")?.confirmed, "already_confirmed");
            plan.check(live)?;
            ensure!(live.devices.plans.get(route).is_some_and(|p| p.token == plan.token), "selection_changed");
            ensure!(!self.job.as_ref().is_some_and(|ctl| ctl.is_cancelled()), "job cancelled");
            let mut index = live.index.clone();
            let intent = index.devices.get_mut(route).context("not_requested")?;
            if intent.confirmed.as_ref() != Some(&plan.request) {
                intent.previous = intent.confirmed.replace(plan.request.clone());
                owner.publish(live, index)?;
            }
            live.devices.active.get_mut(&self.id).context("unmatched_lease")?.confirmed = true;
            if let Some(permit) = resident_permit {
                live.retain_resident(generation, permit);
                live.devices.fixed.insert(route.clone(), plan.clone());
            }
            Ok(())
        })
    }

    /// Only bytes already reflected by subsequent free-memory probes may be retired.
    pub(crate) fn materialized(&self, ram: u64, vram: u64) -> Result<()> {
        self.lease.owner.access(|live| {
            let pending = &mut live.devices.active.get_mut(&self.id).context("unmatched_lease")?.outstanding;
            ensure!(ram <= pending.ram && vram <= pending.vram, "invalid_materialization");
            pending.ram -= ram;
            pending.vram -= vram;
            live.devices.materializations += 1;
            Ok(())
        })
    }
}

impl Drop for DeviceLease {
    fn drop(&mut self) {
        if let Err(error) = self.lease.owner.access(|live| {
            live.devices.active.remove(&self.id).context("unmatched_lease")?;
            Ok(())
        }) {
            tracing::error!("device release: {error}");
        }
    }
}
