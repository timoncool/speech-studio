use super::*;
use crate::hw::{driver_api_probe, DriverApi};

fn device(ordinal: u32, number: u8, compute: (u32, u32)) -> CudaDevice {
    CudaDevice {
        ordinal,
        uuid: Some([number; 16]),
        pci: Some((0, number, 0, 0)),
        compute: Some(compute),
        name: Some("same model".into()),
        total_bytes: Some(1024),
    }
}

fn adapter(index: u32, number: u8, free: u64) -> Adapter<u64> {
    Adapter {
        index,
        uuid: Some([number; 16]),
        pci: Some((0, number, 0, 0)),
        partition: false,
        name: Some("same model".into()),
        device: free,
    }
}

fn readings(visibility: Visibility, devices: Vec<CudaDevice>, adapters: Vec<Adapter<u64>>) -> Scan<u64> {
    let cuda = CudaProbe { devices, version: Some(13_000), complete: true };
    Scan::read(visibility, Ok(cuda), || Ok(Management {
        adapters, driver_version: Some("580".into()), complete: true,
    })).unwrap()
}

fn bytes(free: &u64) -> Result<(u64, u64), Error> {
    Ok((8 << 30, *free))
}

#[test]
fn same_models_in_different_orders_keep_their_memory_and_build() {
    let scan = readings(
        Visibility::Unmasked,
        vec![device(0, 9, (6, 1)), device(1, 2, (8, 9))],
        vec![adapter(0, 2, 77), adapter(1, 9, 33)],
    );
    let inventory = scan.inventory(bytes);
    let [pascal, ada] = inventory.cards.as_slice() else { panic!() };
    assert!(pascal.id != ada.id);
    assert_eq!((pascal.ordinal, pascal.nvml_index, pascal.legacy_index), (0, Ok(1), Some(1)));
    assert_eq!((ada.ordinal, ada.nvml_index, ada.legacy_index), (1, Ok(0), Some(0)));
    assert_eq!((pascal.free_bytes, ada.free_bytes), (Some(33), Some(77)));
    assert_eq!((pascal.cuda_build, pascal.reason), (Some(CudaBuild::Cuda12), Some("gpu_old")));
    assert_eq!((ada.cuda_build, ada.reason), (Some(CudaBuild::Cuda13), None));
    let report = legacy_report(Ok(inventory), None);
    assert_eq!(report.cuda_build, Some(CudaBuild::Cuda12));
    assert_eq!(report.compute.as_deref(), Some("6.1"));
    assert_eq!(report.reason, Some("gpu_old"));
    assert!(!report.cuda13_ok);
    assert_eq!(report.cards[0].index, 0);
    assert_eq!(report.cards[1].memory_mb, 8192);
    assert!(report.pci_bus_id.is_none());
}

#[test]
fn uuid_mask_uses_only_driver_rows_and_leaves_environment_alone() {
    let env = || (std::env::var_os("CUDA_VISIBLE_DEVICES"), std::env::var_os("CUDA_DEVICE_ORDER"));
    let before = env();
    let visibility = Visibility::parse(Ok("GPU-03030303,GPU-01010101".into()), true);
    let scan = readings(
        visibility,
        vec![device(0, 3, (8, 0)), device(1, 1, (8, 0))],
        vec![adapter(0, 1, 10), adapter(1, 2, 20), adapter(2, 3, 30)],
    );
    let inventory = scan.inventory(bytes);
    assert_eq!(inventory.cards.len(), 2);
    assert_eq!(inventory.cards[0].nvml_index, Ok(2));
    assert_eq!(inventory.cards[1].nvml_index, Ok(0));
    assert!(inventory.cards.iter().all(|c| c.legacy_index.is_none()));
    assert_eq!(scan.free_memory(&CardId([2; 16]), bytes), Err(Error::Missing));
    assert_eq!(visibility.chosen(), None);
    assert_eq!(env(), before);
}

#[test]
fn empty_mask_and_driver_failures_do_not_enumerate_nvml() {
    let cuda = CudaProbe { devices: vec![device(0, 2, (8, 0))], version: Some(13_000), complete: true };
    let empty = Visibility::parse(Ok(String::new()), true);
    let result = Scan::<u64>::read(empty, Ok(cuda), || panic!());
    assert!(matches!(result, Err(Error::NoDevice)));
    for (error, reason) in [(Error::NoDevice, "no_device"), (Error::NoDriver, "no_nvidia"), (Error::CudaInit, "cuda_init")] {
        let scan = Scan::<u64>::read(Visibility::Unmasked, Err(error), || panic!());
        let report = legacy_report(scan.map(|s| s.inventory(bytes)), None);
        assert_eq!(report.reason, Some(reason));
        assert_eq!(report.nvidia, error != Error::NoDriver);
        assert!(!report.cuda13_ok);
    }
}

#[test]
fn selected_pci_index_is_not_bounded_by_nvml_count_or_the_masked_count() {
    let visibility = Visibility::parse(Ok("5".into()), true);
    let scan = readings(visibility, vec![device(0, 1, (7, 5))], vec![adapter(0, 1, 0)]);
    let inventory = scan.inventory(bytes);
    assert_eq!(inventory.cards[0].free_bytes, Some(0));
    let report = legacy_report(Ok(inventory), visibility.chosen());
    assert!(report.cuda13_ok);
    assert_eq!(report.cards[0].index, 5);
    assert_eq!(report.chosen, Some(5));
    assert_eq!(legacy_report(Err(Error::NoDevice), visibility.chosen()).reason, Some("gpu_missing"));
    assert_eq!(Visibility::parse(Ok("5".into()), false).chosen(), None);
}

#[test]
fn pci_requires_a_complete_one_to_one_join() {
    let mut gpu = device(0, 10, (8, 0));
    gpu.uuid = None;
    gpu.pci = pci_id("0000:0a:00.0");
    let mut board = adapter(1, 10, 99);
    board.pci = pci_id("00000000:0A:00.0");
    let mut scan = readings(Visibility::Unmasked, vec![gpu], vec![board]);
    assert_eq!(scan.free_memory(&CardId([10; 16]), bytes), Ok(99));
    scan.management.as_mut().unwrap().complete = false;
    assert_eq!(scan.inventory(bytes).cards[0].nvml_index, Err(Error::Ambiguous));
    scan.management.as_mut().unwrap().complete = true;
    scan.management.as_mut().unwrap().adapters.push(adapter(2, 10, 5));
    scan.management.as_mut().unwrap().adapters[1].uuid = Some([8; 16]);
    let inventory = scan.inventory(|_| panic!());
    assert_eq!(inventory.cards[0].nvml_index, Err(Error::Ambiguous));
    assert!(inventory.cards[0].id.is_none());
    assert_eq!(inventory.cards[0].free_bytes, None);
    assert!(pci_id("0000:01:20.0").is_none());
}

#[test]
fn partitions_require_instance_uuids_even_when_only_one_is_visible() {
    let mut a = adapter(0, 1, 19);
    let mut b = adapter(0, 2, 35);
    a.partition = true;
    b.partition = true;
    b.pci = a.pci;
    let mut gpu = device(0, 2, (8, 0));
    gpu.pci = b.pci;
    let mut scan = readings(Visibility::External, vec![gpu], vec![a, b]);
    assert_eq!(scan.free_memory(&CardId([2; 16]), bytes), Ok(35));
    scan.cuda.devices[0].uuid = None;
    scan.management.as_mut().unwrap().adapters.remove(0);
    assert_eq!(scan.inventory(|_| panic!()).cards[0].nvml_index, Err(Error::Ambiguous));
    assert!(nvml_uuid("MIG-02020202-0202-0202-0202-020202020202") == Some([2; 16]));
    assert!(nvml_uuid("GPU-00000000-0000-0000-0000-000000000000").is_none());
    assert!(nvml_uuid("MIG-GPU-invalid/1/2").is_none());
}

#[test]
fn conflicting_and_duplicate_uuids_never_use_the_first_board() {
    let id = CardId([1; 16]);
    let mut scan = readings(Visibility::Unmasked, vec![device(0, 1, (7, 5))], vec![adapter(0, 1, 1)]);
    scan.management.as_mut().unwrap().adapters[0].uuid = Some([2; 16]);
    assert_eq!(scan.free_memory(&id, |_| panic!()), Err(Error::Missing));
    scan.management.as_mut().unwrap().adapters[0].uuid = None;
    assert_eq!(scan.free_memory(&id, |_| panic!()), Err(Error::Missing));
    scan.management.as_mut().unwrap().adapters = vec![adapter(0, 1, 3), adapter(1, 1, 4)];
    assert_eq!(scan.free_memory(&id, |_| panic!()), Err(Error::Ambiguous));
    scan.cuda.devices.push(device(1, 1, (7, 5)));
    assert!(scan.inventory(|_| panic!()).cards.iter().all(|card| card.id.is_none()));
    assert_eq!(scan.free_memory(&id, |_| panic!()), Err(Error::Ambiguous));
}

#[test]
fn removal_and_return_revalidate_the_id_and_sample_only_its_current_free_bytes() {
    let mut scan = readings(Visibility::Unmasked, vec![device(0, 1, (8, 0))], vec![adapter(0, 1, 7)]);
    let inventory = scan.inventory(bytes);
    let id = inventory.cards[0].id.as_ref().unwrap();
    assert_eq!(inventory.cards[0].free_bytes, Some(7));
    scan.cuda.devices = vec![device(0, 2, (8, 0))];
    assert_eq!(scan.free_memory(id, |_| panic!()), Err(Error::Missing));
    scan.cuda.devices.push(device(1, 1, (8, 0)));
    scan.management.as_mut().unwrap().adapters = vec![adapter(0, 2, 70), adapter(3, 1, 11)];
    assert_eq!(scan.free_memory(id, |value| {
        assert_eq!(*value, 11);
        bytes(value)
    }), Ok(11));
    assert_eq!(scan.inventory(bytes).cards[1].nvml_index, Ok(3));
    assert_eq!(scan.free_memory(id, |_| Err(Error::Memory)), Err(Error::Memory));
    assert_eq!(scan.inventory(|_| Err(Error::Memory)).cards[1].free_bytes, None);
}

#[test]
fn missing_nvml_does_not_erase_driver_facts_or_invent_free_memory() {
    let mut scan = readings(Visibility::Unmasked, vec![device(0, 1, (8, 9))], vec![]);
    scan.management = Err(Error::Nvml);
    let inventory = scan.inventory(|_| panic!());
    let card = &inventory.cards[0];
    assert_eq!(card.nvml_index, Err(Error::Nvml));
    assert_eq!(card.cuda_build, Some(CudaBuild::Cuda13));
    assert_eq!(card.total_bytes, Some(1024));
    assert_eq!(card.free_bytes, None);
    assert_eq!(scan.free_memory(card.id.as_ref().unwrap(), bytes), Err(Error::Nvml));
    assert!(legacy_report(Ok(inventory), None).cuda13_ok);
}

#[test]
fn old_architecture_old_driver_and_unknown_support_are_distinct() {
    let mut scan = readings(
        Visibility::Unmasked,
        vec![device(0, 1, (5, 0)), device(1, 2, (8, 6)), device(2, 3, (7, 5))],
        vec![],
    );
    scan.cuda.version = Some(11_080);
    scan.cuda.devices[2].compute = None;
    let inventory = scan.inventory(bytes);
    assert_eq!(inventory.cards[0].reason, Some("gpu_old"));
    assert_eq!(inventory.cards[1].reason, Some("driver_old"));
    assert_eq!(inventory.cards[2].reason, Some("cuda_init"));
    assert!(inventory.cards.iter().all(|c| c.cuda_build.is_none()));
    scan.cuda.version = Some(12_000);
    assert_eq!(scan.inventory(bytes).cards[1].cuda_build, Some(CudaBuild::Cuda12));
}

extern "system" fn init(_: u32) -> i32 {
    0
}

unsafe extern "system" fn count(out: *mut i32) -> i32 {
    unsafe { *out = 3 };
    0
}

unsafe extern "system" fn get(out: *mut i32, ordinal: i32) -> i32 {
    if ordinal == 1 {
        return 101;
    }
    unsafe { *out = ordinal + 40 };
    0
}

unsafe extern "system" fn uuid(out: *mut [u8; 16], handle: i32) -> i32 {
    unsafe { *out = [handle as u8; 16] };
    0
}

#[test]
fn missing_symbols_and_filtered_devices_do_not_renumber_survivors() {
    let absent = unsafe { DriverApi::load(|_| std::ptr::null_mut()) };
    assert!(matches!(absent, Err(Error::CudaInit)));
    let api = unsafe {
        DriverApi::load(|symbol| match symbol {
            b"cuInit\0" => init as *mut _,
            b"cuDeviceGetCount\0" => count as *mut _,
            b"cuDeviceGet\0" => get as *mut _,
            b"cuDeviceGetUuid_v2\0" => uuid as *mut _,
            _ => std::ptr::null_mut(),
        })
    }.unwrap();
    let scan = Scan::read(Visibility::Unmasked, driver_api_probe(&api), || Ok(Management {
        driver_version: None, complete: true,
        adapters: vec![adapter(0, 40, 10), adapter(1, 90, 5), adapter(2, 42, 20)],
    })).unwrap();
    let inventory = scan.inventory(bytes);
    assert!(!inventory.complete);
    assert_eq!(inventory.cards.len(), 2);
    assert_eq!(inventory.cards[1].ordinal, 2);
    assert_eq!(inventory.cards[1].free_bytes, Some(20));
    assert_eq!(inventory.cards[1].legacy_index, None);
    assert_eq!(inventory.cards[1].reason, Some("cuda_init"));
    assert!(inventory.cards[1].cuda_build.is_none());
}
