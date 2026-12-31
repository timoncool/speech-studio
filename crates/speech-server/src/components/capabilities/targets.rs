use super::{acpp, Build, Check};
use crate::engines::models;
use crate::app::component_sessions::devices::Request;
use std::collections::BTreeMap;
use crate::engines::hw::{self, Availability, DeviceKey, HostPackage, LocalInventory, MemoryGroup};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use speech_setup::build;
use std::hash::{Hash, Hasher};

#[cfg(test)]
mod tests;

struct Identity(Sha256);

impl Hasher for Identity {
    fn write(&mut self, bytes: &[u8]) {
        self.0.update(bytes);
    }

    fn finish(&self) -> u64 {
        let digest = self.0.clone().finalize();
        u64::from_be_bytes(digest[..8].try_into().expect("SHA-256 prefix"))
    }
}

pub(crate) fn target_id(kind: &str, key: impl Hash) -> String {
    let mut digest = Identity(Sha256::new_with_prefix(b"speech-local-device-v1"));
    kind.hash(&mut digest);
    key.hash(&mut digest);
    let sum = digest.0.finalize();
    let hex: String = sum.iter().map(|b| format!("{b:02x}")).collect();
    format!("t1-{hex}")
}

pub(crate) struct VisibleCard {
    pub id: String,
    pub backend: &'static str,
    pub legacy: Option<u32>,
    pub slot: u32,
    pub supported: bool,
}

pub(crate) fn visible_cards(inventory: &LocalInventory) -> Vec<VisibleCard> {
    let mut visible = Vec::new();
    if let Availability::Available(cuda) = &inventory.cuda {
        for card in cuda.cards.iter().filter(|_| cuda.complete) {
            let Some(key) = &card.id else { continue };
            if hw::cards::child_mask(key).is_err() {
                continue;
            }
            visible.push(VisibleCard {
                id: target_id("cuda", key), backend: "gpu", legacy: card.legacy_index,
                slot: card.ordinal, supported: card.cuda_build.is_some(),
            });
        }
    }
    if let Availability::Available(cards) = &inventory.vulkan {
        for card in cards {
            let key = DeviceKey::Vulkan(card.id.clone());
            visible.push(VisibleCard {
                id: target_id("vulkan", &card.id), backend: "vulkan", legacy: None,
                slot: card.visible_index,
                supported: inventory.memory_group(&key).is_ok_and(|group| group != MemoryGroup::Unknown),
            });
        }
    }
    visible
}

/// A policy is not a device. Resolve plannedTargetId in the caller's snapshot,
/// then use that same inventory's memory_group for cross-backend reservations.
pub(crate) fn target_device(inventory: &LocalInventory, id: &str) -> Check<DeviceKey> {
    if inventory.host == HostPackage::Cpu && id == target_id("cpu", ()) {
        return Ok(DeviceKey::Cpu);
    }
    let mut found = None;
    if let Availability::Available(cuda) = &inventory.cuda {
        if cuda.complete {
            for key in cuda.cards.iter().filter_map(|card| card.id.as_ref()) {
                if target_id("cuda", key) == id && found.replace(DeviceKey::Cuda(key.clone())).is_some() {
                    return Err("identity_unknown");
                }
            }
        }
    }
    if let Availability::Available(cards) = &inventory.vulkan {
        for card in cards {
            if target_id("vulkan", &card.id) == id && found.replace(DeviceKey::Vulkan(card.id.clone())).is_some() {
                return Err("identity_unknown");
            }
        }
    }
    found.ok_or("device_missing")
}

struct Card {
    id: String,
    display_name: Option<String>,
    slot: u32,
    build: Build,
    free: Option<u64>,
    memory_known: bool,
}

fn display_name(name: &str) -> Option<String> {
    let name = name.trim();
    if name.is_empty() || name.len() > 80
        || !name.bytes().all(|b| b.is_ascii_alphanumeric() || b" ()-".contains(&b))
    {
        return None;
    }
    let lower = name.to_ascii_lowercase();
    if ["uuid", "pci", "serial", "gpu-", "mig-", "t1-", "s-n", "sn"].iter().any(|tag| lower.contains(*tag))
        || lower.split(|c: char| !c.is_ascii_alphanumeric()).any(|word| {
            word.len() > 16 || word.bytes().filter(u8::is_ascii_digit).count() > 4
                || word.len() >= 8 && word.bytes().all(|b| b.is_ascii_hexdigit())
        })
    {
        return None;
    }
    Some(name.to_owned())
}

pub(super) struct Devices {
    selection: Check<(Value, BTreeMap<String, Request>)>,
    host: HostPackage,
    default_cuda: Option<Build>,
    cards: Vec<Card>,
    cuda_error: &'static str,
    vulkan_error: &'static str,
}

impl Devices {
    pub(super) fn from_inventory(inventory: &LocalInventory) -> Self {
        let selection = match models::LAUNCH.get() {
            None => Ok((Value::Null, BTreeMap::new())),
            Some(launch) if !launch.unchanged() => Err("visibility_changed"),
            Some(launch) => models::try_load_selection(&launch.library)
                .map_err(|_| "selection_invalid")
                .and_then(|selection| crate::model_storage::sessions(&launch.root).requested_devices()
                    .map(|requests| (selection, requests)).map_err(|_| "selection_invalid")),
        };
        let mut devices = Self {
            selection,
            host: inventory.host,
            cards: Vec::new(),
            default_cuda: None,
            cuda_error: "device_missing",
            vulkan_error: "device_missing",
        };
        match &inventory.cuda {
            Availability::Available(cuda) if cuda.complete => {
                for card in &cuda.cards {
                    let verified = card.id.as_ref().is_some_and(|key| {
                        matches!(inventory.memory_group(&DeviceKey::Cuda(key.clone())),
                            Ok(MemoryGroup::Cuda(group)) if &group == key)
                            && hw::cards::child_mask(key).is_ok()
                    });
                    devices.add_cuda(card.id.as_ref(), card.ordinal, card.compute, cuda.cuda_driver,
                        card.free_bytes, card.name.as_deref(), verified);
                }
            }
            Availability::Unknown(_) | Availability::Available(_) => devices.cuda_error = "device_unknown",
            Availability::Unsupported => devices.cuda_error = "unsupported_platform",
            Availability::NoDevices => {}
        }
        match &inventory.vulkan {
            Availability::Available(cards) => {
                for card in cards {
                    let id = target_id("vulkan", &card.id);
                    let Ok(key) = target_device(inventory, &id) else {
                        devices.vulkan_error = "identity_unknown";
                        continue;
                    };
                    let (memory_known, free) = match inventory.memory_group(&key) {
                        Ok(MemoryGroup::Cuda(id)) => match inventory.resolve(&DeviceKey::Cuda(id)) {
                            Ok(hw::LocalDevice::Cuda(cuda)) => (true, cuda.free_bytes),
                            _ => (false, None),
                        },
                        Ok(MemoryGroup::System | MemoryGroup::Vulkan(_)) => (true, None),
                        Ok(MemoryGroup::Unknown) | Err(_) => (false, None),
                    };
                    devices.cards.push(Card {
                        id, slot: card.visible_index, display_name: display_name(&card.name),
                        build: Build::Vulkan, free, memory_known,
                    });
                }
            }
            Availability::Unknown(_) => devices.vulkan_error = "device_unknown",
            Availability::Unsupported => devices.vulkan_error = "unsupported_platform",
            Availability::NoDevices => {}
        }
        devices
    }

    fn add_cuda(&mut self, key: Option<impl Hash>, slot: u32, compute: Option<(u32, u32)>,
        driver: Option<u32>, free: Option<u64>, name: Option<&str>, verified: bool)
    {
        let Some((compute, driver)) = compute.zip(driver) else {
            self.cuda_error = "device_unknown";
            return;
        };
        let Some(build) = build::build_for_card(compute, driver) else {
            self.cuda_error = "backend_unavailable";
            return;
        };
        if slot == 0 {
            self.default_cuda = Some(build);
        }
        let Some(key) = key else {
            self.cuda_error = "identity_unknown";
            return;
        };
        self.cards.push(Card { id: target_id("cuda", key), slot, build, free,
            display_name: name.and_then(display_name), memory_known: verified });
    }

    pub(super) fn build(&self, choice: &str) -> Check<Build> {
        if self.host == HostPackage::MetalAndCpu {
            return Ok(Build::Metal);
        }
        build::choose(choice, self.default_cuda, || {
            hw::display_adapter().is_some_and(|name| !name.to_ascii_lowercase().contains("nvidia"))
        }).map_err(|_| "backend_unavailable")
    }

    pub(super) fn publish(&self, row: &mut Value, build: Check<Build>, package: Check<bool>,
        external: bool, digest: [u8; 32])
    {
        let (selection, requests) = match &self.selection {
            Ok(binding) => binding,
            Err(reason) => return unverified(row, reason),
        };
        let stage = models::audio_stage(row["task"].as_str().unwrap_or_default());
        let saved = &selection["device_selection"][stage];
        if let Some(request) = row["route_id"].as_str().and_then(|route| requests.get(route)) {
            row["requestedTargetId"] = request.requested_target_id.clone().into();
        } else if row["requestedTargetId"].is_null() {
            if saved["backend"] == row["requested_backend"] && saved["target"].is_string() {
                row["requestedTargetId"] = saved["target"].clone();
            } else if selection.get("gpu_index").is_some_and(|v| v != "auto")
                && matches!(row["requested_backend"].as_str(), Some("gpu" | "auto"))
            {
                return unverified(row, "identity_unknown");
            }
        }
        let Ok(build) = build else {
            unverified(row, self.cuda_error);
            return;
        };
        let backend = acpp::backend_key(build.backend());
        if row["planned_backend"] != backend {
            unverified(row, "backend_conflict");
            return;
        }
        let mut reason = match package {
            _ if external => Some("external_server"),
            Err(error) => Some(error),
            Ok(false) => Some("package_unknown"),
            Ok(true) if row["installed"] != true && row["reason"].is_null() => Some("artifact_missing"),
            Ok(true) => row["reason"].as_str().filter(|s| *s != "not_running"),
        };
        let mut targets = Vec::new();
        let mut planned = None;
        let mut requested = row["requestedTargetId"].as_str().map(str::to_owned);
        let auto = row["requested_backend"] == "auto";
        let policy = target_id("auto", ());
        if build == Build::Metal {
            reason = reason.or(Some("mixed_execution"));
        } else if build == Build::Cpu && self.host == HostPackage::Cpu {
            let id = target_id("cpu", ());
            targets.push(target(&id, "cpu", backend, "cpu", reason, None));
            if !auto && requested.is_none() {
                requested = Some(id.clone());
            }
            if reason.is_none() {
                planned = Some(id);
            }
        } else {
            let explicit = requested.as_deref().filter(|id| *id != policy);
            let mut default_reason = Some(if build == Build::Vulkan { self.vulkan_error } else { self.cuda_error });
            for card in self.cards.iter().filter(|card| acpp::backend_key(card.build.backend()) == backend) {
                if self.cards.iter().filter(|other| other.id == card.id).count() != 1 {
                    if card.slot == 0 {
                        default_reason = Some("identity_unknown");
                    }
                    if !targets.iter().any(|t| t["targetId"] == card.id) {
                        targets.push(target(&card.id, backend, backend, "unavailable", Some("identity_unknown"), None));
                    }
                    continue;
                }
                let refusal = if card.slot != 0 && ((row["engine"] != "audio.cpp" && row["engine"] != "tinyasr")
                    || !matches!(build, Build::Cuda12 | Build::Cuda13))
                {
                    Some("device_selection_unsupported")
                } else if card.build != build {
                    Some("backend_conflict")
                } else if !card.memory_known {
                    Some("identity_unknown")
                } else {
                    reason
                };
                if card.slot == 0 {
                    default_reason = refusal;
                }
                if refusal.is_none() && explicit.map_or(card.slot == 0, |id| id == card.id) {
                    planned = Some(card.id.clone());
                }
                let mut value = target(&card.id, backend, backend, "fixed", refusal, card.free);
                value["displayName"] = json!(card.display_name);
                value["slot"] = card.slot.into();
                value["build"] = crate::engines::models::build_name(card.build).into();
                targets.push(value);
            }
            reason = default_reason;
        }
        if auto && requested.is_none() {
            requested = Some(policy.clone());
        }
        let policy_reason = if auto || build == Build::Metal { reason } else { Some("backend_not_automatic") };
        targets.push(target(&policy, "auto", backend, "policy", policy_reason, None));
        if let Some(id) = &requested {
            if id != &policy && planned.as_ref() != Some(id) {
                planned = None;
                let refusal = targets.iter().find(|t| t["targetId"] == *id)
                    .and_then(|t| t["reason"].as_str()).unwrap_or("device_missing");
                // The CPU fallback may have supplied an implicit request above.
                // Publish it before pending() takes the snapshot.
                row["requestedTargetId"] = json!(id);
                pending(row, refusal);
                if !targets.iter().any(|t| t["targetId"] == *id) {
                    targets.push(target(id, "unknown", backend, "unavailable", Some("device_missing"), None));
                }
            }
        }
        let mut topology = targets.clone();
        for target in &mut topology {
            target["availableBytes"] = Value::Null;
        }
        let revision = Sha256::new_with_prefix(digest)
            .chain_update(row["route_id"].to_string())
            .chain_update(json!([requested, planned, topology]).to_string()).finalize();
        row["targets"] = targets.into();
        row["requestedTargetId"] = json!(requested);
        row["plannedTargetId"] = json!(planned);
        let revision_hex: String = revision.iter().map(|b| format!("{b:02x}")).collect();
        row["revision"] = revision_hex.into();
    }
}

fn target(id: &str, kind: &str, backend: &str, capability: &str, reason: Option<&str>, free: Option<u64>) -> Value {
    let state = match reason {
        None => "ready",
        Some("artifact_missing") => "missing",
        Some("mixed_execution") => "mixed",
        Some("device_unknown" | "identity_unknown" | "package_unknown" | "abi_unknown" | "probe_required"
            | "external_server" | "probe_failed" | "unknown_schema") => "unknown",
        Some(_) => "blocked",
    };
    json!({
        "targetId": id, "kind": kind, "backend": backend, "capability": capability,
        "displayName": null, "slot": null,
        "state": state, "reason": reason, "requiredBytes": null, "availableBytes": free,
    })
}

fn pending(row: &mut Value, reason: &str) {
    row["plannedTargetId"] = Value::Null;
    row["available"] = false.into();
    row["usable"] = false.into();
    row["pendingTargetId"] = row["requestedTargetId"].clone();
    row["reason"] = reason.into();
    row["restartRequired"] = (reason == "device_selection_unsupported").into();
}

pub(super) fn unverified(row: &mut Value, reason: &str) {
    if row["engine"] == "audio.cpp" {
        pending(row, reason);
    }
    row["targets"] = json!([]);
    row["targetReason"] = reason.into();
}
