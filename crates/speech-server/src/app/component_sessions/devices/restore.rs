//! A confirmation is a preference. A running process, its reservation and a
//! preview token never survive a restart. Resolve the address again before
//! handing even the preference to a job.
use super::*;
use sha2::{Digest, Sha256};

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct Saved {
    generation: String,
    target: String,
    release: String,
    abi: String,
    backend: String,
    stage: String,
    binding: [u8; 32],
    ram: u64,
    vram: u64,
}

fn fingerprint(value: &serde_json::Value) -> [u8; 32] {
    Sha256::digest(value.to_string().as_bytes()).into()
}

impl Saved {
    pub(super) fn new(plan: &Assignment) -> Result<Self> {
        let (stage, binding) = plan.stage.as_ref().context("profile_changed")?;
        let c = &plan.candidate;
        Ok(Self {
            generation: plan.generation.clone(), target: c.target_id.clone(), release: c.release_id.clone(),
            abi: c.abi.clone(), backend: c.process_slot.clone().context("backend_unavailable")?,
            stage: (*stage).into(), binding: fingerprint(binding),
            ram: c.requirements.ram, vram: c.requirements.vram,
        })
    }

    fn resolve(&self, owner: &Sessions, intent: &Intent, receipt: &super::super::Receipt) -> Result<Assignment> {
        let request = &intent.request;
        ensure!(receipt.slot() == &request.unit && receipt.key == self.generation, "generation_changed");
        let snapshot = owner.catalogue();
        receipt.validate(&snapshot)?;
        let (_, selection) = super::super::Receipt::resolve(&snapshot, &receipt.unit, &receipt.release, &receipt.variant)?;
        let choice = selection.choices().iter().find(|item| item.unit_id == receipt.unit).context("missing_unit")?;
        ensure!(choice.release_id == self.release && choice.abi == self.abi, "generation_changed");
        let stage = ["tts_backend", "asr_backend", "diar_backend", "align_backend", "langid_backend", "vad_backend"]
            .into_iter().find(|key| *key == self.stage).context("profile_changed")?;
        let binding = models::stage_binding(&owner.models, stage)?;
        ensure!(fingerprint(&binding) == self.binding, "selection_changed");
        let inventory = crate::engines::hw::local_inventory();
        let sample = Resources::read(&inventory, &self.target, None)?;
        ensure!(matches!((&sample.device, self.backend.as_str()),
            (Some(DeviceKey::Cpu), "cpu") | (Some(DeviceKey::Cuda(_)), "cuda")
                | (Some(DeviceKey::Vulkan(_)), "vulkan")), "backend_unavailable");
        let exact_request = if request.automatic {
            crate::components::capabilities::targets::target_id("auto", ())
        } else { self.target.clone() };
        ensure!(request.requested_target_id == exact_request, "device_changed");
        Ok(Assignment {
            request: request.clone(), revision: intent.revision, preview_base: None,
            pool: sample.pool, token: Uuid::new_v4(), profile: None, stage: Some((stage, binding)),
            generation: receipt.key.clone(),
            candidate: Candidate { target_id: self.target.clone(), release_id: self.release.clone(),
                abi: self.abi.clone(), digest: snapshot.digest(), process_slot: Some(self.backend.clone()),
                expires: Instant::now(), fixed_dll: false,
                requirements: Requirements { ram: self.ram, vram: self.vram, estimate: None },
            },
        })
    }
}

impl Sessions {
    pub(in crate::app::component_sessions) fn restore_device_plans(&self) -> Result<()> {
        let pending = self.access(|live| {
            Ok(live.index.devices.iter().filter_map(|(route, intent)| {
                let saved = intent.saved.as_ref()?;
                if route != &intent.request.route_id || live.devices.plans.contains_key(route)
                    || live.index.profiles.get(route) != Some(&saved.generation)
                    || live.index.selected.get(&intent.request.unit) != Some(&saved.generation) {
                    return None;
                }
                Some((intent.clone(), live.index.installed.get(&saved.generation)?.clone()))
            }).collect::<Vec<_>>())
        })?;
        for (intent, receipt) in pending {
            let Some(saved) = &intent.saved else { continue };
            // An unplugged GPU must neither break unrelated jobs nor switch
            // this job silently to another GPU. No plan means "not_planned".
            let Ok(plan) = saved.resolve(self, &intent, &receipt) else { continue };
            self.access(|live| {
                let route = &intent.request.route_id;
                if live.index.devices.get(route).is_some_and(|now| {
                    now.revision == intent.revision && now.request == intent.request && now.saved == intent.saved
                }) && live.index.selected.get(&intent.request.unit) == Some(&saved.generation)
                    && live.index.profiles.get(route) == Some(&saved.generation)
                    && self.catalogue().digest() == plan.candidate.digest {
                    live.devices.plans.entry(route.clone()).or_insert(plan);
                }
                Ok(())
            })?;
        }
        Ok(())
    }
}
