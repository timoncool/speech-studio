use super::*;

fn adapter(number: u8) -> Adapter {
    Adapter {
        uuid: [number; 16],
        luid: None,
        pci: Some((0, number, 0, 0)),
        name: "same model".into(),
        vendor: NVIDIA,
        kind: DISCRETE,
        compute: true,
        storage_buffer_16_bit_access: true,
        local_heap: Some(8 << 30),
    }
}

pub(in super::super) fn cards(numbers: &[u8]) -> Result<Vec<VulkanCard>, VulkanError> {
    discover(None, || Ok(numbers.iter().copied().map(adapter).collect()))
}

#[test]
fn visibility_precedes_filtering_and_never_renumbers_the_physical_device() {
    let before = std::env::var_os("GGML_VK_VISIBLE_DEVICES");
    let load = || {
        let mut software = adapter(1);
        software.kind = 4;
        let mut npu = adapter(2);
        npu.name = "processor npu".into();
        let mut display = adapter(4);
        display.compute = false;
        Ok(vec![software, npu, adapter(3), display, adapter(5)])
    };
    let only = discover(Some(OsStr::new("2")), load).unwrap();
    assert_eq!(only.len(), 1);
    assert_eq!((only[0].visible_index, only[0].physical_index), (0, 2));
    let reverse = discover(Some(OsStr::new("4,1,2")), load).unwrap();
    assert_eq!(reverse.len(), 2);
    assert_eq!((reverse[1].visible_index, reverse[1].physical_index), (2, 2));
    assert!(reverse[1].id == only[0].id && reverse[0].id != only[0].id);
    let all = discover(None, load).unwrap();
    assert_eq!(all.len(), 2);
    assert_eq!((all[0].physical_index, all[1].physical_index), (2, 4));
    assert_eq!((all[0].visible_index, all[1].visible_index), (1, 3));
    assert!(before == std::env::var_os("GGML_VK_VISIBLE_DEVICES"));
}

#[test]
fn ggml_automatic_slots_skip_software_and_missing_storage_but_explicit_slots_do_not() {
    let load = || {
        let mut software = adapter(1);
        software.kind = 4;
        let mut integrated = adapter(2);
        integrated.kind = INTEGRATED;
        integrated.storage_buffer_16_bit_access = false;
        Ok(vec![software, integrated, adapter(3), adapter(4)])
    };
    let slots = |mask: Option<&str>| {
        discover(mask.map(OsStr::new), load).unwrap().iter()
            .map(|card| (card.visible_index, card.physical_index)).collect::<Vec<_>>()
    };
    assert_eq!(slots(None), [(0, 2), (1, 3)]);
    assert_eq!(slots(Some("0, 1, 2, 3")), [(2, 2), (3, 3)]);
    for mask in ["3,1,2", "3, 1, 2", " 3 1\t2 ", "3, 1 2"] {
        assert_eq!(slots(Some(mask)), [(0, 3), (2, 2)]);
    }
}

#[test]
fn a_duplicate_appearing_on_refresh_shares_a_slot_without_becoming_a_target() {
    let original = cards(&[1, 3]).unwrap();
    for same_uuid in [false, true] {
        let mut first = adapter(1);
        let mut second = adapter(2);
        if same_uuid {
            second.uuid = first.uuid;
        } else {
            first.luid = Some([7; 8]);
            second.luid = first.luid;
        }
        let refreshed = discover(None, || Ok(vec![first, second, adapter(3)])).unwrap();
        assert_eq!(refreshed.len(), 1);
        assert!(refreshed[0].id == original[1].id);
        assert_eq!((refreshed[0].visible_index, refreshed[0].physical_index), (1, 2));
    }
    let explicit = discover(Some(OsStr::new("0, 1, 2")), || Ok(vec![adapter(1), adapter(1), adapter(3)])).unwrap();
    assert_eq!(explicit.len(), 1);
    assert_eq!((explicit[0].visible_index, explicit[0].physical_index), (2, 2));
}

#[test]
fn malformed_or_empty_masks_do_not_expand_visibility() {
    for mask in ["-1", "1,0,1", "0,0", "+0", "2", "1,", "x", "0 0", "0, ,1", "0 1x"] {
        let result = discover(Some(OsStr::new(mask)), || Ok(vec![adapter(1), adapter(2)]));
        assert!(matches!(result, Err(VulkanError::InvalidMask)));
    }
    assert!(discover(Some(OsStr::new("")), || panic!()).unwrap().is_empty());
}

#[test]
fn duplicate_or_missing_ids_and_conflicting_bus_are_not_selectors() {
    assert!(matches!(cards(&[0]), Err(VulkanError::Identity)));
    let mut duplicate = adapter(2);
    duplicate.uuid = [1; 16];
    let hidden = discover(Some(OsStr::new("0")), || Ok(vec![adapter(1), duplicate]));
    assert!(matches!(hidden, Err(VulkanError::Identity)));
    let mut conflict = adapter(2);
    conflict.pci = adapter(1).pci;
    let same_bus = discover(None, || Ok(vec![adapter(1), conflict]));
    assert!(matches!(same_bus, Err(VulkanError::Identity)));
    let remaining = cards(&[1, 1, 3]).unwrap();
    assert_eq!(remaining.len(), 1);
    assert_eq!((remaining[0].visible_index, remaining[0].physical_index), (1, 2));
    let mut no_pci = adapter(3);
    no_pci.pci = None;
    assert_eq!(discover(None, || Ok(vec![no_pci])).unwrap().len(), 1);
}

#[test]
fn heap_sizes_are_not_free_memory_or_an_extra_system_budget() {
    let mut integrated = adapter(2);
    integrated.kind = INTEGRATED;
    let mut unknown = adapter(3);
    unknown.local_heap = None;
    let devices = discover(None, || Ok(vec![adapter(1), integrated, unknown])).unwrap();
    assert_eq!(devices[0].memory, VideoMemory::DeviceLocalHeap(8 << 30));
    assert_eq!(devices[1].memory, VideoMemory::Unified);
    assert_eq!(devices[2].memory, VideoMemory::Unknown);
}

#[test]
fn loader_failure_is_distinct_from_no_devices() {
    assert!(matches!(discover(None, || Err(VulkanError::Loader)), Err(VulkanError::Loader)));
    assert!(cards(&[]).unwrap().is_empty());
}

#[cfg(any(windows, target_os = "linux"))]
#[test]
fn missing_symbol_old_loader_and_partial_enumeration_fail_without_leaking() {
    use std::ffi::{c_char, c_void, CStr};
    use std::ptr::{dangling_mut, null};
    use std::sync::atomic::{AtomicUsize, Ordering};

    type Handle = *mut c_void;
    static DESTROYED: AtomicUsize = AtomicUsize::new(0);

    unsafe extern "system" fn version(out: *mut u32) -> i32 {
        unsafe { *out = (1 << 22) | (1 << 12) };
        0
    }
    unsafe extern "system" fn old(out: *mut u32) -> i32 {
        unsafe { *out = 1 << 22 };
        0
    }
    unsafe extern "system" fn create(_: *const native::CreateInfo, _: *const c_void, out: *mut Handle) -> i32 {
        unsafe { *out = dangling_mut() };
        0
    }
    extern "system" fn destroy(_: Handle, _: *const c_void) {
        DESTROYED.fetch_add(1, Ordering::SeqCst);
    }
    unsafe extern "system" fn devices(_: Handle, count: *mut u32, out: *mut Handle) -> i32 {
        unsafe { *count = 2 };
        if out.is_null() { 0 } else { 5 }
    }
    extern "system" fn extensions(_: Handle, _: *const c_char, _: *mut u32, _: *mut native::Extension) -> i32 {
        -1
    }
    extern "system" fn props(_: Handle, _: *mut native::Properties) {}
    extern "system" fn features(_: Handle, _: *mut native::Features) {}
    extern "system" fn queues(_: Handle, _: *mut u32, _: *mut native::QueueFamily) {}
    extern "system" fn memory(_: Handle, _: *mut native::Memory) {}

    let symbols = |name: &CStr| -> *const c_void {
        match name.to_bytes() {
            b"vkEnumerateInstanceVersion" => version as _,
            b"vkCreateInstance" => create as _,
            b"vkDestroyInstance" => destroy as _,
            b"vkEnumeratePhysicalDevices" => devices as _,
            b"vkEnumerateDeviceExtensionProperties" => extensions as _,
            b"vkGetPhysicalDeviceProperties2" => props as _,
            b"vkGetPhysicalDeviceFeatures2" => features as _,
            b"vkGetPhysicalDeviceQueueFamilyProperties" => queues as _,
            b"vkGetPhysicalDeviceMemoryProperties" => memory as _,
            _ => null(),
        }
    };
    for absent in [c"vkDestroyInstance", c"vkGetPhysicalDeviceFeatures2"] {
        let missing = unsafe { native::Api::load(|name| {
            if name == absent { null() } else { symbols(name) }
        }) };
        assert!(matches!(missing, Err(VulkanError::Symbol)));
    }
    let obsolete = unsafe { native::Api::load(|name| {
        if name == c"vkEnumerateInstanceVersion" { old as _ } else { symbols(name) }
    }) }.unwrap();
    assert!(matches!(obsolete.read(), Err(VulkanError::Version)));
    let api = unsafe { native::Api::load(symbols) }.unwrap();
    assert!(matches!(api.read(), Err(VulkanError::Driver(5))));
    assert_eq!(DESTROYED.load(Ordering::SeqCst), 1);
}
