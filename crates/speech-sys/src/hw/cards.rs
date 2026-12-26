//! CUDA owns visibility and process ordinals. NVML only enriches a proven match.

use super::{
    cuda13_verdict, cuda_build, cuda_driver_probe, nvml, CudaBuild, CudaDevice, CudaProbe,
    GpuCard, GpuReport, CUDA13_DRIVER, CUDA13_OLDEST,
};
use nvml_wrapper::{error::NvmlError, Device, Nvml};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    NoDriver,
    NoDevice,
    CudaInit,
    Nvml,
    Missing,
    Ambiguous,
    UnknownIdentity,
    Memory,
}

/// Opaque even in diagnostics. An ordinal is never an identity.
#[derive(Clone, PartialEq, Eq, Hash)]
pub struct CardId([u8; 16]);

pub struct Inventory {
    pub cuda_driver: Option<u32>,
    pub driver_version: Option<String>,
    /// False if cuDeviceGet failed for one or more ordinals.
    pub complete: bool,
    pub cards: Vec<Card>,
}

pub struct Card {
    pub id: Option<CardId>,
    pub ordinal: u32,
    /// Physical NVML index; MIG siblings share it.
    pub nvml_index: Result<u32, Error>,
    pub legacy_index: Option<u32>,
    pub name: Option<String>,
    pub compute: Option<(u32, u32)>,
    pub cuda_build: Option<CudaBuild>,
    /// As in GpuReport, this is the CUDA 13 verdict, even when CUDA 12 runs.
    pub reason: Option<&'static str>,
    pub total_bytes: Option<u64>,
    pub free_bytes: Option<u64>,
}

pub fn inventory() -> Result<Inventory, Error> {
    Ok(scan(Visibility::current())?.inventory(memory))
}

/// Revalidate visibility and identity before sampling only this device.
pub fn free_memory(id: &CardId) -> Result<u64, Error> {
    scan(Visibility::current())?.free_memory(id, memory)
}

fn memory(device: &Device<'_>) -> Result<(u64, u64), Error> {
    device.memory_info().map(|m| (m.total, m.free)).map_err(|_| Error::Memory)
}

pub(super) fn our_device<T>(read: impl FnOnce(&Device<'_>) -> T) -> Result<T, Error> {
    let scan = scan(Visibility::current())?;
    let (card, device) = scan.entries().next().ok_or(Error::NoDevice)?;
    if card.ordinal != 0 {
        return Err(Error::Missing);
    }
    Ok(read(device?))
}

pub(super) fn report() -> GpuReport {
    let visibility = Visibility::current();
    legacy_report(scan(visibility).map(|s| s.inventory(memory)), visibility.chosen())
}

fn legacy_report(inventory: Result<Inventory, Error>, chosen: Option<u32>) -> GpuReport {
    let mut report = GpuReport {
        chosen,
        min_driver: CUDA13_DRIVER,
        min_compute: format!("{}.{}", CUDA13_OLDEST.0, CUDA13_OLDEST.1),
        nvidia: !matches!(inventory, Err(Error::NoDriver)),
        ..Default::default()
    };
    let inventory = match inventory {
        Ok(inventory) => inventory,
        Err(error) => {
            report.reason = Some(match error {
                Error::NoDriver => "no_nvidia",
                Error::NoDevice if chosen.is_some() => "gpu_missing",
                Error::NoDevice => "no_device",
                _ => "cuda_init",
            });
            return report;
        }
    };
    report.driver_version = inventory.driver_version;
    report.cuda_driver = inventory.cuda_driver.map(|v| format!("{}.{}", v / 1000, (v % 1000) / 10));
    report.reason = Some("cuda_init");
    for card in inventory.cards {
        if card.ordinal == 0 {
            report.name = card.name.clone();
            report.compute = card.compute.map(|(major, minor)| format!("{major}.{minor}"));
            report.cuda_build = card.cuda_build;
            report.reason = card.reason;
            report.cuda13_ok = card.reason.is_none();
        }
        if let (Some(index), Some(name), Some(bytes)) = (card.legacy_index, card.name, card.total_bytes) {
            report.cards.push(GpuCard { index, name, memory_mb: bytes >> 20 });
        }
    }
    report.cards.sort_by_key(|card| card.index);
    report
}

#[derive(Clone, Copy)]
enum Visibility {
    Unmasked,
    Empty,
    Selected(u32),
    External,
}

impl Visibility {
    fn current() -> Self {
        Self::parse(std::env::var("CUDA_VISIBLE_DEVICES"), std::env::var("CUDA_DEVICE_ORDER").as_deref() == Ok("PCI_BUS_ID"))
    }

    fn parse(mask: Result<String, std::env::VarError>, pci_order: bool) -> Self {
        match mask {
            Err(std::env::VarError::NotPresent) => Self::Unmasked,
            Ok(mask) if mask.trim().is_empty() => Self::Empty,
            Ok(mask) if pci_order => mask.trim().parse().map_or(Self::External, Self::Selected),
            _ => Self::External,
        }
    }

    fn chosen(self) -> Option<u32> {
        match self {
            Self::Selected(index) => Some(index),
            _ => None,
        }
    }
}

pub(super) type PciId = (u32, u8, u8, u8);

pub(super) fn pci_id(value: &str) -> Option<PciId> {
    let (domain, rest) = value.split_once(':')?;
    let (bus, rest) = rest.split_once(':')?;
    let (slot, function) = rest.split_once('.')?;
    if !matches!(domain.len(), 4 | 8) || bus.len() != 2 || slot.len() != 2 || function.len() != 1
        || ![domain, bus, slot, function].iter().all(|part| part.bytes().all(|b| b.is_ascii_hexdigit()))
    {
        return None;
    }
    let domain = u32::from_str_radix(domain, 16).ok()?;
    let bus = u8::from_str_radix(bus, 16).ok()?;
    let slot = u8::from_str_radix(slot, 16).ok()?;
    let function = u8::from_str_radix(function, 16).ok()?;
    (slot < 32 && function < 8).then_some((domain, bus, slot, function))
}

fn nvml_uuid(value: &str) -> Option<[u8; 16]> {
    let value = value.strip_prefix("GPU-").or_else(|| value.strip_prefix("MIG-"))?;
    if value.len() != 36 || !value.is_ascii() || ![8, 13, 18, 23].iter().all(|&i| value.as_bytes()[i] == b'-') {
        return None;
    }
    let hex = value.replace('-', "");
    if hex.len() != 32 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let mut uuid = [0; 16];
    for (i, byte) in uuid.iter_mut().enumerate() {
        *byte = u8::from_str_radix(&hex[2 * i..2 * i + 2], 16).ok()?;
    }
    (uuid != [0; 16]).then_some(uuid)
}

struct Adapter<D> {
    index: u32,
    uuid: Option<[u8; 16]>,
    pci: Option<PciId>,
    partition: bool,
    name: Option<String>,
    device: D,
}

struct Management<D> {
    adapters: Vec<Adapter<D>>,
    driver_version: Option<String>,
    complete: bool,
}

fn management<'a>(n: &'a Nvml) -> Result<Management<Device<'a>>, Error> {
    let count = n.device_count().map_err(|_| Error::Nvml)?;
    let mut adapters = Vec::new();
    let mut complete = true;
    for index in 0..count {
        let Ok(parent) = n.device_by_index(index) else {
            complete = false;
            continue;
        };
        let pci = parent.pci_info().ok().and_then(|info| pci_id(&info.bus_id));
        let mut push = |device: Device<'a>, partition| {
            adapters.push(Adapter {
                index, pci, partition,
                uuid: device.uuid().ok().as_deref().and_then(nvml_uuid),
                name: device.name().ok(),
                device,
            });
        };
        match parent.mig_mode() {
            Ok(mode) if mode.current != 0 => {
                let Ok(limit) = parent.mig_device_count() else {
                    complete = false;
                    continue;
                };
                for slot in 0..limit {
                    match parent.mig_device_by_index(slot) {
                        Ok(instance) => push(instance, true),
                        Err(NvmlError::NotFound) => (),
                        Err(_) => complete = false,
                    }
                }
            }
            Ok(_) | Err(NvmlError::NotSupported) => push(parent, false),
            Err(_) => {
                complete = false;
                push(parent, false);
            }
        }
    }
    Ok(Management { adapters, driver_version: n.sys_driver_version().ok(), complete })
}

struct Scan<D> {
    cuda: CudaProbe,
    management: Result<Management<D>, Error>,
    visibility: Visibility,
}

fn scan(visibility: Visibility) -> Result<Scan<Device<'static>>, Error> {
    Scan::read(visibility, cuda_driver_probe(), || nvml().and_then(management))
}

impl<D> Scan<D> {
    fn read(
        visibility: Visibility,
        cuda: Result<CudaProbe, Error>,
        management: impl FnOnce() -> Result<Management<D>, Error>,
    ) -> Result<Self, Error> {
        let cuda = cuda?;
        if matches!(visibility, Visibility::Empty) {
            return Err(Error::NoDevice);
        }
        Ok(Self { cuda, management: management(), visibility })
    }

    fn matched(&self, device: &CudaDevice) -> Result<&Adapter<D>, Error> {
        let management = self.management.as_ref().map_err(|e| *e)?;
        let adapters = &management.adapters;
        if let Some(uuid) = device.uuid {
            let mut same = adapters.iter().filter(|a| a.uuid == Some(uuid));
            let adapter = same.next().ok_or(Error::Missing)?;
            if same.next().is_some() || device.pci.zip(adapter.pci).is_some_and(|(a, b)| a != b) {
                return Err(Error::Ambiguous);
            }
            return Ok(adapter);
        }

        // A PCI join needs both complete sets. A UUID mismatch is never repaired by a bus match.
        let pci = device.pci.ok_or(Error::UnknownIdentity)?;
        if !self.cuda.complete || !management.complete || self.cuda.devices.iter().any(|d| d.pci.is_none())
            || adapters.iter().any(|a| a.pci.is_none())
            || self.cuda.devices.iter().filter(|d| d.pci == Some(pci)).count() != 1
        {
            return Err(Error::Ambiguous);
        }
        let mut same = adapters.iter().filter(|a| a.pci == Some(pci));
        let adapter = same.next().ok_or(Error::Missing)?;
        if same.next().is_some() || adapter.partition {
            return Err(Error::Ambiguous);
        }
        let uuid = adapter.uuid.ok_or(Error::UnknownIdentity)?;
        if self.cuda.devices.iter().any(|d| d.uuid == Some(uuid))
            || adapters.iter().filter(|a| a.uuid == Some(uuid)).count() != 1
        {
            return Err(Error::Ambiguous);
        }
        Ok(adapter)
    }

    fn legacy_index(&self, device: &CudaDevice) -> Option<u32> {
        if !self.cuda.complete {
            return None;
        }
        match self.visibility {
            Visibility::Selected(index) if self.cuda.devices.len() == 1 => Some(index),
            Visibility::Unmasked => {
                let pci = device.pci?;
                let mut buses = self.cuda.devices.iter().map(|d| d.pci).collect::<Option<Vec<_>>>()?;
                buses.sort_unstable();
                if buses.windows(2).any(|pair| pair[0] == pair[1]) {
                    return None;
                }
                buses.binary_search(&pci).ok().map(|i| i as u32)
            }
            _ => None,
        }
    }

    fn entries(&self) -> impl Iterator<Item = (Card, Result<&D, Error>)> {
        self.cuda.devices.iter().map(|device| {
            let duplicate = device.uuid.is_some()
                && self.cuda.devices.iter().filter(|d| d.uuid == device.uuid).count() != 1;
            let matched = if duplicate { Err(Error::Ambiguous) } else { self.matched(device) };
            let id = if duplicate { None } else { device.uuid.or_else(|| matched.ok()?.uuid).map(CardId) };
            let (build, reason) = match device.compute.zip(self.cuda.version) {
                Some((cc, version)) => (cuda_build(cc, version), cuda13_verdict(cc, version).err()),
                None => (None, Some("cuda_init")),
            };
            let legacy_index = if id.is_some() && !matched.is_ok_and(|a| a.partition) {
                self.legacy_index(device)
            } else {
                None
            };
            let card = Card {
                id,
                ordinal: device.ordinal,
                nvml_index: matched.map(|a| a.index),
                legacy_index,
                name: matched.ok().and_then(|a| a.name.clone()).or_else(|| device.name.clone()),
                compute: device.compute,
                cuda_build: build,
                reason,
                total_bytes: device.total_bytes,
                free_bytes: None,
            };
            (card, matched.map(|a| &a.device))
        })
    }

    fn inventory(&self, read: impl Fn(&D) -> Result<(u64, u64), Error>) -> Inventory {
        let cards = self.entries().map(|(mut card, device)| {
            if let Ok((total, free)) = device.and_then(&read) {
                card.total_bytes = Some(total);
                card.free_bytes = Some(free);
            }
            card
        }).collect();
        Inventory {
            cuda_driver: self.cuda.version,
            driver_version: self.management.as_ref().ok().and_then(|m| m.driver_version.clone()),
            complete: self.cuda.complete,
            cards,
        }
    }

    fn free_memory(&self, id: &CardId, read: impl FnOnce(&D) -> Result<(u64, u64), Error>) -> Result<u64, Error> {
        if self.cuda.devices.iter().filter(|d| d.uuid == Some(id.0)).count() > 1 {
            return Err(Error::Ambiguous);
        }
        let mut matches = self.entries().filter(|(card, _)| card.id.as_ref() == Some(id));
        let (_, device) = matches.next().ok_or(Error::Missing)?;
        if matches.next().is_some() {
            return Err(Error::Ambiguous);
        }
        read(device?).map(|(_, free)| free)
    }
}

#[cfg(test)]
mod tests;
