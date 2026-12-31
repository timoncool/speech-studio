pub use speech_sys::hw::*;
use std::sync::{Arc, Mutex};

mod vulkan;
pub use vulkan::{VideoMemory, VulkanCard, VulkanError, VulkanId};

pub fn snapshot() -> HardwareSnapshot {
    speech_sys::hw::snapshot_with(&t!("hw-no-nvidia"))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HostPackage {
    Cpu,
    MetalAndCpu,
}

pub enum Availability<T, E> {
    Available(T),
    NoDevices,
    Unknown(E),
    Unsupported,
}

pub struct LocalInventory {
    pub host: HostPackage,
    pub cuda: Availability<cards::Inventory, cards::Error>,
    pub vulkan: Availability<Vec<VulkanCard>, VulkanError>,
}

#[derive(Clone, PartialEq, Eq, Hash)]
pub enum DeviceKey {
    Cpu,
    MetalAndCpu,
    Cuda(cards::CardId),
    Vulkan(VulkanId),
}

pub enum LocalDevice<'a> {
    Cpu,
    MetalAndCpu,
    Cuda(&'a cards::Card),
    Vulkan(&'a VulkanCard),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ResolveError {
    Unsupported,
    Missing,
    Unknown,
}

#[derive(Clone, PartialEq, Eq, Hash)]
pub enum MemoryGroup<K = cards::CardId> {
    System,
    Cuda(K),
    Vulkan(VulkanId),
    Unknown,
}

impl<T, E> Availability<T, E> {
    fn get(&self) -> Result<&T, ResolveError> {
        match self {
            Self::Available(value) => Ok(value),
            Self::NoDevices => Err(ResolveError::Missing),
            Self::Unknown(_) => Err(ResolveError::Unknown),
            Self::Unsupported => Err(ResolveError::Unsupported),
        }
    }
}

impl LocalInventory {
    fn probe() -> Self {
        #[cfg(any(windows, target_os = "linux"))]
        {
            Self::read(HostPackage::Cpu, true, cards::inventory, vulkan::probe)
        }
        #[cfg(not(any(windows, target_os = "linux")))]
        {
            let host = if cfg!(all(target_os = "macos", target_arch = "aarch64")) {
                HostPackage::MetalAndCpu
            } else {
                HostPackage::Cpu
            };
            Self { host, cuda: Availability::Unsupported, vulkan: Availability::Unsupported }
        }
    }

    #[cfg(any(windows, target_os = "linux", test))]
    fn read(
        host: HostPackage,
        gpu_support: bool,
        cuda: impl FnOnce() -> Result<cards::Inventory, cards::Error>,
        vulkan: impl FnOnce() -> Result<Vec<VulkanCard>, VulkanError>,
    ) -> Self {
        use Availability::*;
        if !gpu_support || host == HostPackage::MetalAndCpu {
            return Self { host, cuda: Unsupported, vulkan: Unsupported };
        }
        let cuda = match cuda() {
            Ok(inventory) if inventory.cards.is_empty() && inventory.complete => NoDevices,
            Ok(inventory) => Available(inventory),
            Err(cards::Error::NoDevice) => NoDevices,
            Err(error) => Unknown(error),
        };
        let vulkan = match vulkan() {
            Ok(cards) if cards.is_empty() => NoDevices,
            Ok(cards) => Available(cards),
            Err(error) => Unknown(error),
        };
        Self { host, cuda, vulkan }
    }

    /// Resolve only this identity in this snapshot. A package is not an execution guarantee.
    pub fn resolve(&self, key: &DeviceKey) -> Result<LocalDevice<'_>, ResolveError> {
        match key {
            DeviceKey::Cpu if self.host == HostPackage::Cpu => Ok(LocalDevice::Cpu),
            DeviceKey::MetalAndCpu if self.host == HostPackage::MetalAndCpu => Ok(LocalDevice::MetalAndCpu),
            DeviceKey::Cpu | DeviceKey::MetalAndCpu => Err(ResolveError::Unsupported),
            DeviceKey::Cuda(id) => {
                let cuda = self.cuda.get()?;
                if !cuda.complete {
                    return Err(ResolveError::Unknown);
                }
                cuda.cards.iter().find(|card| card.id.as_ref() == Some(id))
                    .map(LocalDevice::Cuda).ok_or(ResolveError::Missing)
            }
            DeviceKey::Vulkan(id) => self.vulkan.get()?.iter().find(|card| card.id == *id)
                .map(LocalDevice::Vulkan).ok_or(ResolveError::Missing),
        }
    }

    pub fn memory_group(&self, key: &DeviceKey) -> Result<MemoryGroup, ResolveError> {
        Ok(match self.resolve(key)? {
            LocalDevice::Cpu | LocalDevice::MetalAndCpu => MemoryGroup::System,
            LocalDevice::Cuda(card) => MemoryGroup::Cuda(card.id.clone().ok_or(ResolveError::Unknown)?),
            LocalDevice::Vulkan(card) => {
                let matched = self.cuda.get().ok().and_then(|cuda| card.cuda_id(cuda).ok()).cloned();
                vulkan_group(card, matched)
            }
        })
    }
}

fn vulkan_group<K>(card: &VulkanCard, matched: Option<K>) -> MemoryGroup<K> {
    if card.memory == VideoMemory::Unified {
        MemoryGroup::System
    } else if let Some(id) = matched {
        MemoryGroup::Cuda(id)
    } else if card.nvidia {
        MemoryGroup::Unknown
    } else {
        MemoryGroup::Vulkan(card.id.clone())
    }
}

struct InventoryCache(Mutex<Option<Arc<LocalInventory>>>);

impl InventoryCache {
    fn read(&self, refresh: bool, load: impl FnOnce() -> LocalInventory) -> Arc<LocalInventory> {
        let mut slot = self.0.lock().expect("local hardware inventory lock poisoned");
        if refresh {
            *slot = None;
        }
        #[cfg(test)]
        if FIXTURE_SCOPE.try_with(|_| ()).is_ok() {
            // The endpoint propagates this scope across both spawn_blocking
            // boundaries. Keep its CPU target independent of the host's Metal.
            return Arc::clone(slot.get_or_insert_with(|| Arc::new(cpu_fixture())));
        }
        Arc::clone(slot.get_or_insert_with(|| Arc::new(load())))
    }
}

static LOCAL: InventoryCache = InventoryCache(Mutex::new(None));

// Mock routes must not observe a rescan made by an unrelated test's server.
#[cfg(test)]
tokio::task_local! { pub(crate) static FIXTURE_SCOPE: (); }

fn inventory_cache() -> &'static InventoryCache {
    #[cfg(test)]
    if FIXTURE_SCOPE.try_with(|_| ()).is_ok() {
        static FIXTURE: InventoryCache = InventoryCache(Mutex::new(None));
        return &FIXTURE;
    }
    &LOCAL
}

#[cfg(test)]
tokio::task_local! { static BINDING_HARDWARE: Arc<LocalInventory>; }

#[cfg(test)]
fn cpu_fixture() -> LocalInventory {
    LocalInventory { host: HostPackage::Cpu, cuda: Availability::NoDevices, vulkan: Availability::NoDevices }
}

#[cfg(test)]
pub(crate) async fn with_cpu_inventory(test: impl std::future::Future<Output = ()>) {
    BINDING_HARDWARE.scope(Arc::new(cpu_fixture()), test).await
}

#[cfg(test)]
pub(crate) fn with_binding_hardware(test: impl FnOnce()) {
    // A standalone Vulkan adapter must not require matching CUDA memory ownership.
    let mut cards = vulkan::tests::cards(&[1]).unwrap();
    cards[0].nvidia = false;
    let inventory = LocalInventory {
        host: HostPackage::Cpu, cuda: Availability::NoDevices,
        vulkan: Availability::Available(cards),
    };
    BINDING_HARDWARE.sync_scope(Arc::new(inventory), test)
}

pub fn local_inventory() -> Arc<LocalInventory> {
    #[cfg(test)]
    if let Ok(value) = BINDING_HARDWARE.try_with(Arc::clone) { return value; }
    inventory_cache().read(false, LocalInventory::probe)
}

/// Refresh on explicit rescan or before confirming a saved DeviceKey, never on a polling timer.
pub fn refresh_local_inventory() -> Arc<LocalInventory> {
    #[cfg(test)]
    if let Ok(value) = BINDING_HARDWARE.try_with(Arc::clone) { return value; }
    inventory_cache().read(true, LocalInventory::probe)
}

#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Observation {
    #[serde(skip)]
    pub keys: Vec<DeviceKey>,
    kind: &'static str,
    memory: &'static str,
    total_bytes: Option<u64>,
    free_bytes: Option<u64>,
    used_bytes: Option<u64>,
    process_bytes: Option<u64>,
}

impl Observation {
    fn new(key: DeviceKey, kind: &'static str, memory: &'static str,
        total: Option<u64>, free: Option<u64>, process: Option<u64>) -> Self {
        let total_bytes = total.filter(|n| (1..=9_007_199_254_740_991).contains(n));
        let free_bytes = free.filter(|n| total_bytes.is_some_and(|size| *n <= size));
        let used_bytes = total_bytes.zip(free_bytes).and_then(|(size, available)| size.checked_sub(available));
        let process_bytes = process.filter(|n| *n > 0 && total_bytes.is_some_and(|size| *n <= size));
        Self { keys: vec![key], kind, memory, total_bytes, free_bytes, used_bytes, process_bytes }
    }
}

pub(crate) fn observations(snapshot: &HardwareSnapshot, inventory: &LocalInventory,
    cuda: Option<&cards::Inventory>) -> Vec<Observation> {
    let (host, kind, memory) = match inventory.host {
        HostPackage::Cpu => (DeviceKey::Cpu, "cpu", "system"),
        HostPackage::MetalAndCpu => (DeviceKey::MetalAndCpu, "mixed", "shared"),
    };
    let mut rows = vec![Observation::new(host, kind, memory, Some(snapshot.total_ram),
        snapshot.total_ram.checked_sub(snapshot.used_ram), Some(snapshot.process_ram))];
    let cuda = cuda.filter(|scan| scan.complete);
    if let Some(scan) = cuda {
        for card in &scan.cards {
            let Some(id) = &card.id else { continue };
            if scan.cards.iter().filter(|other| other.id.as_ref() == Some(id)).count() != 1 { continue; }
            rows.push(Observation::new(DeviceKey::Cuda(id.clone()), "gpu", "dedicated",
                card.total_bytes, card.free_bytes, None));
        }
    }
    if let Availability::Available(cards) = &inventory.vulkan {
        for card in cards {
            let key = DeviceKey::Vulkan(card.id.clone());
            if let Some(id) = cuda.and_then(|scan| card.cuda_id(scan).ok()) {
                if let Some(row) = rows.iter_mut().find(|r| r.keys.contains(&DeviceKey::Cuda(id.clone()))) {
                    if card.memory == VideoMemory::Unified {
                        *row = Observation::new(DeviceKey::Cuda(id.clone()), "gpu", "shared", None, None, None);
                    }
                    row.keys.push(key);
                }
                continue;
            }
            // An unmatched NVIDIA adapter may alias an existing CUDA budget.
            if card.nvidia && (cuda.is_some_and(|scan| !scan.cards.is_empty()) ||
                matches!(inventory.cuda, Availability::Available(_))) {
                continue;
            }
            let (memory, total) = match card.memory {
                VideoMemory::DeviceLocalHeap(bytes) => ("dedicated", Some(bytes)),
                VideoMemory::Unified => ("shared", None),
                VideoMemory::Unknown => ("unknown", None),
            };
            rows.push(Observation::new(key, "gpu", memory, total, None, None));
        }
    }
    rows
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn same_name_cards_and_shared_memory_have_distinct_rows_without_identifiers() {
        let mut cards = vulkan::tests::cards(&[1, 2]).unwrap();
        for card in &mut cards {
            card.name = "GPU-secret".into();
            card.nvidia = false;
        }
        cards[0].memory = VideoMemory::DeviceLocalHeap(1024);
        cards[1].memory = VideoMemory::Unified;
        let inventory = LocalInventory::read(HostPackage::Cpu, true,
            || Err(cards::Error::NoDevice), || Ok(cards));
        let rows = observations(&HardwareSnapshot::default(), &inventory, None);
        assert_eq!(rows.len(), 3);
        assert!(rows[1].keys != rows[2].keys);
        assert_eq!(rows[1].total_bytes, Some(1024));
        assert_eq!(rows[1].free_bytes, None);
        assert_eq!(rows[2].memory, "shared");
        assert_eq!(rows[2].total_bytes, None);
        let wire = serde_json::to_string(&rows).unwrap();
        assert!(!wire.contains("secret") && !wire.contains("keys"));
    }

    #[test]
    fn card_memory_is_not_process_memory() {
        let sample = |total, free| Observation::new(DeviceKey::Cpu, "gpu", "dedicated", Some(total), Some(free), None);
        let row = sample(100, 40);
        assert_eq!(row.used_bytes, Some(60));
        assert_eq!(row.process_bytes, None);
        assert_eq!(sample(0, 0).free_bytes, None);
        assert_eq!(sample(100, 101).used_bytes, None);
        assert_eq!(sample(u64::MAX, 0).total_bytes, None);
    }

    #[test]
    fn cpu_needs_no_driver_and_explicit_choices_do_not_fall_back() {
        let inventory = LocalInventory::read(HostPackage::Cpu, true,
            || Err(cards::Error::NoDriver), || Err(VulkanError::Loader));
        assert!(matches!(inventory.resolve(&DeviceKey::Cpu), Ok(LocalDevice::Cpu)));
        assert!(matches!(inventory.cuda, Availability::Unknown(cards::Error::NoDriver)));
        assert!(matches!(inventory.vulkan, Availability::Unknown(VulkanError::Loader)));
        let empty = LocalInventory::read(HostPackage::Cpu, true,
            || Err(cards::Error::NoDevice), || Ok(Vec::new()));
        assert!(matches!(empty.cuda, Availability::NoDevices));
        assert!(matches!(empty.vulkan, Availability::NoDevices));
        let cpu_only = LocalInventory::read(HostPackage::Cpu, false, || panic!(), || panic!());
        assert!(matches!(cpu_only.cuda, Availability::Unsupported));
        assert!(matches!(cpu_only.vulkan, Availability::Unsupported));
        assert!(matches!(cpu_only.resolve(&DeviceKey::MetalAndCpu), Err(ResolveError::Unsupported)));
    }

    #[test]
    fn mac_package_does_not_promise_cpu_execution() {
        let inventory = LocalInventory::read(HostPackage::MetalAndCpu, false, || panic!(), || panic!());
        assert!(matches!(inventory.resolve(&DeviceKey::Cpu), Err(ResolveError::Unsupported)));
        assert!(matches!(inventory.resolve(&DeviceKey::MetalAndCpu), Ok(LocalDevice::MetalAndCpu)));
        assert!(matches!(inventory.memory_group(&DeviceKey::MetalAndCpu), Ok(MemoryGroup::System)));
    }

    #[test]
    fn polling_and_confirming_a_saved_card_use_different_snapshots() {
        let cache = InventoryCache(Mutex::new(None));
        let read = |numbers: &[u8]| LocalInventory::read(HostPackage::Cpu, true,
            || Err(cards::Error::NoDriver), || vulkan::tests::cards(numbers));
        let first = cache.read(false, || read(&[1, 2]));
        let key = DeviceKey::Vulkan(first.vulkan.get().unwrap()[0].id.clone());
        assert!(Arc::ptr_eq(&first, &cache.read(false, || panic!())));
        let reordered = cache.read(true, || read(&[2, 1]));
        let Ok(LocalDevice::Vulkan(card)) = reordered.resolve(&key) else { panic!() };
        assert_eq!((card.physical_index, card.visible_index), (1, 1));
        let replaced = cache.read(true, || read(&[2, 3]));
        assert!(matches!(replaced.resolve(&key), Err(ResolveError::Missing)));
        assert!(matches!(cache.read(false, || panic!()).resolve(&key), Err(ResolveError::Missing)));
    }

    #[test]
    fn cuda_and_vulkan_share_one_budget_and_uma_uses_system_memory() {
        let mut cards = vulkan::tests::cards(&[1, 2]).unwrap();
        let gpu = &mut cards[0];
        assert!(vulkan_group(gpu, Some(7)) == MemoryGroup::Cuda(7));
        assert!(vulkan_group::<u8>(gpu, None) == MemoryGroup::Unknown);
        gpu.memory = VideoMemory::Unified;
        assert!(vulkan_group(gpu, Some(7)) == MemoryGroup::System);
        cards[1].nvidia = false;
        assert!(matches!(vulkan_group::<u8>(&cards[1], None), MemoryGroup::Vulkan(_)));
    }
}
