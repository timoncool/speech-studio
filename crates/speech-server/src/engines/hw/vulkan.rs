//! Enumeration only: no logical device, queue, context or allocation.

use super::cards;
use std::ffi::OsStr;

type Pci = (u32, u8, u8, u8);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VulkanError {
    Loader,
    Symbol,
    Version,
    Driver(i32),
    InvalidData,
    InvalidMask,
    Identity,
}

#[derive(Clone, PartialEq, Eq, Hash)]
pub struct VulkanId {
    uuid: [u8; 16],
    pci: Option<Pci>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VideoMemory {
    /// A heap size, never a measurement of free memory.
    DeviceLocalHeap(u64),
    Unified,
    Unknown,
}

pub struct VulkanCard {
    pub id: VulkanId,
    pub physical_index: u32,
    pub visible_index: u32,
    pub name: String,
    pub nvidia: bool,
    pub memory: VideoMemory,
}

impl VulkanCard {
    pub fn cuda_id<'a>(&self, cuda: &'a cards::Inventory) -> Result<&'a cards::CardId, cards::Error> {
        if !self.nvidia {
            return Err(cards::Error::Missing);
        }
        cuda.match_vulkan(self.id.uuid, self.id.pci)
    }
}

const INTEGRATED: u32 = 1;
const DISCRETE: u32 = 2;
const NVIDIA: u32 = 0x10de;

struct Adapter {
    uuid: [u8; 16],
    luid: Option<[u8; 8]>,
    pci: Option<Pci>,
    name: String,
    vendor: u32,
    kind: u32,
    compute: bool,
    storage_buffer_16_bit_access: bool,
    local_heap: Option<u64>,
}

impl Adapter {
    fn ggml_candidate(&self) -> bool {
        matches!(self.kind, INTEGRATED | DISCRETE) && self.storage_buffer_16_bit_access
    }

    fn shares_slot(&self, other: &Self) -> bool {
        self.uuid == other.uuid || (self.luid.is_some() && self.luid == other.luid)
    }
}

fn discover(
    mask: Option<&OsStr>,
    load: impl FnOnce() -> Result<Vec<Adapter>, VulkanError>,
) -> Result<Vec<VulkanCard>, VulkanError> {
    let mut indices = Vec::new();
    if let Some(mask) = mask {
        let mask = mask.to_str().ok_or(VulkanError::InvalidMask)?;
        if mask.is_empty() {
            return Ok(Vec::new());
        }
        for group in mask.split(',') {
            if group.trim_ascii().is_empty() {
                return Err(VulkanError::InvalidMask);
            }
            for field in group.split_ascii_whitespace() {
                let index = field.parse::<usize>().map_err(|_| VulkanError::InvalidMask)?;
                if !field.bytes().all(|b| b.is_ascii_digit()) || indices.contains(&index) {
                    return Err(VulkanError::InvalidMask);
                }
                indices.push(index);
            }
        }
    }
    let adapters = load()?;
    if mask.is_none() {
        // Only automatic GGML enumeration filters and deduplicates before assigning slots.
        for (physical, adapter) in adapters.iter().enumerate() {
            if adapter.ggml_candidate() && !indices.iter().any(|&i| adapter.shares_slot(&adapters[i])) {
                indices.push(physical);
            }
        }
    }
    let mut cards = Vec::new();
    let mut uncertain = false;
    // Local rejections must leave gaps in the engine's slot sequence.
    for (visible, physical) in indices.into_iter().enumerate() {
        let adapter = adapters.get(physical).ok_or(VulkanError::InvalidMask)?;
        if !adapter.ggml_candidate() || !adapter.compute
            || adapter.name.to_ascii_uppercase().contains("NPU")
        {
            continue;
        }
        if adapter.uuid == [0; 16] || adapters.iter().enumerate().any(|(index, other)| {
            index != physical && (adapter.shares_slot(other)
                || (adapter.pci.is_some() && other.pci == adapter.pci))
        }) {
            uncertain = true;
            continue;
        }
        let memory = match (adapter.kind, adapter.local_heap) {
            (INTEGRATED, _) => VideoMemory::Unified,
            (_, Some(bytes)) if bytes > 0 => VideoMemory::DeviceLocalHeap(bytes),
            _ => VideoMemory::Unknown,
        };
        cards.push(VulkanCard {
            id: VulkanId { uuid: adapter.uuid, pci: adapter.pci },
            physical_index: physical as u32,
            visible_index: visible as u32,
            name: adapter.name.clone(),
            nvidia: adapter.vendor == NVIDIA,
            memory,
        });
    }
    if uncertain && cards.is_empty() {
        return Err(VulkanError::Identity);
    }
    Ok(cards)
}

#[cfg(any(windows, target_os = "linux"))]
pub(super) fn probe() -> Result<Vec<VulkanCard>, VulkanError> {
    discover(std::env::var_os("GGML_VK_VISIBLE_DEVICES").as_deref(), native::enumerate)
}

#[cfg(any(windows, target_os = "linux"))]
mod native {
    use super::{Adapter, VulkanError as Error};
    use std::ffi::{c_char, c_void, CStr};
    use std::ptr::{null, null_mut};

    type Handle = *mut c_void;
    const API_1_1: u32 = (1 << 22) | (1 << 12);
    const QUEUE_COMPUTE: u32 = 2;
    const HEAP_DEVICE_LOCAL: u32 = 1;

    #[repr(C)]
    pub(super) struct Application {
        tag: u32,
        next: *const c_void,
        name: *const c_char,
        version: u32,
        engine: *const c_char,
        engine_version: u32,
        api: u32,
    }

    #[repr(C)]
    pub(super) struct CreateInfo {
        tag: u32,
        next: *const c_void,
        flags: u32,
        app: *const Application,
        layer_count: u32,
        layers: *const *const c_char,
        extension_count: u32,
        extensions: *const *const c_char,
    }

    #[repr(C)]
    pub(super) struct Properties {
        tag: u32,
        next: Handle,
        api: u32,
        driver: u32,
        vendor: u32,
        device: u32,
        kind: u32,
        name: [u8; 256],
        pipeline_cache_uuid: [u8; 16],
        // Opaque VkPhysicalDeviceLimits (504 bytes on LP64/LLP64) and sparse properties.
        limits: [u64; 63],
        sparse: [u32; 5],
    }

    #[repr(C)]
    struct Identifiers {
        tag: u32,
        next: Handle,
        uuid: [u8; 16],
        driver_uuid: [u8; 16],
        luid: [u8; 8],
        node_mask: u32,
        luid_valid: u32,
    }

    #[repr(C)]
    pub(super) struct Features {
        tag: u32,
        next: Handle,
        core: [u32; 55],
    }

    #[repr(C)]
    struct Storage16 {
        tag: u32,
        next: Handle,
        storage_buffer_16_bit_access: u32,
        uniform_and_storage_buffer_16_bit_access: u32,
        storage_push_constant_16: u32,
        storage_input_output_16: u32,
    }

    #[repr(C)]
    struct Bus {
        tag: u32,
        next: Handle,
        domain: u32,
        bus: u32,
        slot: u32,
        function: u32,
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    pub(super) struct Extension {
        name: [u8; 256],
        version: u32,
    }

    #[repr(C)]
    #[derive(Clone, Copy, Default)]
    pub(super) struct QueueFamily {
        flags: u32,
        count: u32,
        timestamp_bits: u32,
        granularity: [u32; 3],
    }

    #[repr(C)]
    #[derive(Clone, Copy, Default)]
    struct Heap {
        size: u64,
        flags: u32,
    }

    #[repr(C)]
    #[derive(Default)]
    pub(super) struct Memory {
        type_count: u32,
        types: [[u32; 2]; 32],
        heap_count: u32,
        heaps: [Heap; 16],
    }

    #[cfg(target_pointer_width = "64")]
    const _: () = {
        use std::mem::{offset_of, size_of};
        assert!(size_of::<Application>() == 48 && size_of::<CreateInfo>() == 64);
        assert!(size_of::<Properties>() == 840 && offset_of!(Properties, name) == 36);
        assert!(size_of::<Identifiers>() == 64 && size_of::<Bus>() == 32);
        assert!(size_of::<Features>() == 240 && offset_of!(Features, core) == 16);
        assert!(size_of::<Storage16>() == 32 && offset_of!(Storage16, storage_buffer_16_bit_access) == 16);
        assert!(size_of::<QueueFamily>() == 24 && size_of::<Extension>() == 260);
        assert!(size_of::<Memory>() == 520 && offset_of!(Memory, heaps) == 264);
    };

    type Version = unsafe extern "system" fn(*mut u32) -> i32;
    type Create = unsafe extern "system" fn(*const CreateInfo, *const c_void, *mut Handle) -> i32;
    type Destroy = unsafe extern "system" fn(Handle, *const c_void);
    type Devices = unsafe extern "system" fn(Handle, *mut u32, *mut Handle) -> i32;
    type Extensions = unsafe extern "system" fn(Handle, *const c_char, *mut u32, *mut Extension) -> i32;
    type GetProperties = unsafe extern "system" fn(Handle, *mut Properties);
    type GetFeatures = unsafe extern "system" fn(Handle, *mut Features);
    type Queues = unsafe extern "system" fn(Handle, *mut u32, *mut QueueFamily);
    type GetMemory = unsafe extern "system" fn(Handle, *mut Memory);

    pub(super) struct Api {
        version: Version,
        create: Create,
        destroy: Destroy,
        devices: Devices,
        extensions: Extensions,
        properties: GetProperties,
        features: GetFeatures,
        queues: Queues,
        memory: GetMemory,
    }

    struct Instance<'a> {
        api: &'a Api,
        handle: Handle,
    }

    impl Drop for Instance<'_> {
        fn drop(&mut self) {
            unsafe { (self.api.destroy)(self.handle, null()) }
        }
    }

    fn check(code: i32) -> Result<(), Error> {
        match code {
            0 => Ok(()),
            other => Err(Error::Driver(other)),
        }
    }

    fn list<T: Copy>(initial: T, mut query: impl FnMut(*mut u32, *mut T) -> i32) -> Result<Vec<T>, Error> {
        let mut count = 0;
        check(query(&mut count, null_mut()))?;
        if count > 4096 {
            return Err(Error::InvalidData);
        }
        let mut items = vec![initial; count as usize];
        if count != 0 {
            check(query(&mut count, items.as_mut_ptr()))?;
            if count as usize != items.len() {
                return Err(Error::InvalidData);
            }
        }
        Ok(items)
    }

    impl Api {
        /// Symbols must have the Vulkan system ABI and outlive every call through this table.
        pub(super) unsafe fn load(mut symbol: impl FnMut(&CStr) -> *const c_void) -> Result<Self, Error> {
            macro_rules! function {
                ($name:literal, $ty:ty) => {{
                    let address = symbol($name);
                    if address.is_null() {
                        return Err(Error::Symbol);
                    }
                    unsafe { std::mem::transmute::<*const c_void, $ty>(address) }
                }};
            }
            Ok(Self {
                version: function!(c"vkEnumerateInstanceVersion", Version),
                create: function!(c"vkCreateInstance", Create),
                destroy: function!(c"vkDestroyInstance", Destroy),
                devices: function!(c"vkEnumeratePhysicalDevices", Devices),
                extensions: function!(c"vkEnumerateDeviceExtensionProperties", Extensions),
                properties: function!(c"vkGetPhysicalDeviceProperties2", GetProperties),
                features: function!(c"vkGetPhysicalDeviceFeatures2", GetFeatures),
                queues: function!(c"vkGetPhysicalDeviceQueueFamilyProperties", Queues),
                memory: function!(c"vkGetPhysicalDeviceMemoryProperties", GetMemory),
            })
        }

        pub(super) fn read(&self) -> Result<Vec<Adapter>, Error> {
            let mut version = 0;
            check(unsafe { (self.version)(&mut version) })?;
            if version < API_1_1 || version >> 22 != 1 {
                return Err(Error::Version);
            }
            let app = Application {
                tag: 0, next: null(), name: null(), version: 0,
                engine: null(), engine_version: 0, api: API_1_1,
            };
            let info = CreateInfo {
                tag: 1, next: null(), flags: 0, app: &app,
                layer_count: 0, layers: null(), extension_count: 0, extensions: null(),
            };
            let mut handle = null_mut();
            check(unsafe { (self.create)(&info, null(), &mut handle) })?;
            if handle.is_null() {
                return Err(Error::InvalidData);
            }
            let instance = Instance { api: self, handle };
            let devices = list(null_mut(), |count, values| unsafe {
                (self.devices)(instance.handle, count, values)
            })?;
            devices.into_iter().map(|device| self.adapter(device)).collect()
        }

        fn adapter(&self, device: Handle) -> Result<Adapter, Error> {
            if device.is_null() {
                return Err(Error::InvalidData);
            }
            let extensions = list(Extension { name: [0; 256], version: 0 }, |count, values| unsafe {
                (self.extensions)(device, null(), count, values)
            })?;
            let has_bus = extensions.iter().any(|ext| {
                ext.version >= 1 && ext.name.starts_with(b"VK_EXT_pci_bus_info\0")
            });
            let mut bus = Bus {
                tag: 1_000_212_000, next: null_mut(), domain: 0, bus: u32::MAX, slot: 0, function: 0,
            };
            let mut ids = Identifiers {
                tag: 1_000_071_004,
                next: if has_bus { std::ptr::from_mut(&mut bus).cast() } else { null_mut() },
                uuid: [0; 16], driver_uuid: [0; 16], luid: [0; 8], node_mask: 0, luid_valid: 0,
            };
            let mut properties = Properties {
                tag: 1_000_059_001, next: std::ptr::from_mut(&mut ids).cast(),
                api: 0, driver: 0, vendor: 0, device: 0, kind: 0, name: [0; 256],
                pipeline_cache_uuid: [0; 16], limits: [0; 63], sparse: [0; 5],
            };
            unsafe { (self.properties)(device, &mut properties) };
            let mut storage = Storage16 {
                tag: 1_000_083_000, next: null_mut(),
                storage_buffer_16_bit_access: 0, uniform_and_storage_buffer_16_bit_access: 0,
                storage_push_constant_16: 0, storage_input_output_16: 0,
            };
            let mut features = Features {
                tag: 1_000_059_000, next: std::ptr::from_mut(&mut storage).cast(), core: [0; 55],
            };
            unsafe { (self.features)(device, &mut features) };
            if ids.luid_valid > 1 || storage.storage_buffer_16_bit_access > 1 {
                return Err(Error::InvalidData);
            }
            let name = CStr::from_bytes_until_nul(&properties.name).map_err(|_| Error::InvalidData)?;
            let pci = if has_bus {
                if bus.bus > 255 || bus.slot >= 32 || bus.function >= 8 {
                    return Err(Error::InvalidData);
                }
                Some((bus.domain, bus.bus as u8, bus.slot as u8, bus.function as u8))
            } else {
                None
            };
            let queues = list(QueueFamily::default(), |count, values| {
                unsafe { (self.queues)(device, count, values) };
                0
            })?;
            let mut memory = Memory::default();
            unsafe { (self.memory)(device, &mut memory) };
            if memory.type_count > 32 || memory.heap_count > 16 {
                return Err(Error::InvalidData);
            }
            let local_heap = memory.heaps[..memory.heap_count as usize].iter()
                .filter(|heap| heap.flags & HEAP_DEVICE_LOCAL != 0)
                .map(|heap| heap.size)
                .max();
            Ok(Adapter {
                uuid: ids.uuid, pci,
                luid: (ids.luid_valid == 1).then_some(ids.luid),
                storage_buffer_16_bit_access: storage.storage_buffer_16_bit_access == 1,
                name: name.to_string_lossy().into_owned(),
                vendor: properties.vendor, kind: properties.kind,
                compute: properties.api >= API_1_1 && properties.api >> 22 == 1
                    && queues.iter().any(|q| q.count != 0 && q.flags & QUEUE_COMPUTE != 0),
                local_heap,
            })
        }
    }

    pub(super) fn enumerate() -> Result<Vec<Adapter>, Error> {
        #[cfg(windows)]
        let library = unsafe {
            use windows_sys::Win32::System::LibraryLoader::LOAD_LIBRARY_SEARCH_SYSTEM32;
            libloading::os::windows::Library::load_with_flags("vulkan-1.dll", LOAD_LIBRARY_SEARCH_SYSTEM32)
                .map(libloading::Library::from)
        };
        #[cfg(target_os = "linux")]
        let library = unsafe { libloading::Library::new("libvulkan.so.1") };
        let library = library.map_err(|_| Error::Loader)?;
        let api = unsafe {
            Api::load(|name| {
                match library.get::<*const c_void>(name.to_bytes_with_nul()) {
                    Ok(symbol) => *symbol,
                    Err(_) => null(),
                }
            })?
        };
        api.read()
    }
}

#[cfg(test)]
pub(super) mod tests;
