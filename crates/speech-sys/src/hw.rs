//! Монитор ресурсов: снимок GPU (NVML) + RAM (sysinfo). Отдаётся по GET /hw/snapshot, фронт опрашивает
//! раз в секунду. NVML/System держим в ленивых статиках — не тащим в AppState.

use std::sync::{Mutex, OnceLock};

use nvml_wrapper::enum_wrappers::device::TemperatureSensor;
use nvml_wrapper::Nvml;
use serde::Serialize;
use sysinfo::{Pid, System};

pub mod cards;

#[derive(Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct HardwareSnapshot {
    pub gpu_name: String,
    pub total_vram: u64,
    pub used_vram: u64,
    pub free_vram: u64,
    pub gpu_utilization: f64,
    pub temperature: f64,
    pub power_draw: f64,
    pub power_limit: f64,
    pub process_ram: u64,
    pub total_ram: u64,
    pub used_ram: u64,
    pub message: String,
}

fn nvml() -> Result<&'static Nvml, cards::Error> {
    static N: OnceLock<Nvml> = OnceLock::new();
    if let Some(n) = N.get() {
        return Ok(n);
    }
    let n = Nvml::init().map_err(|e| {
        tracing::warn!("NVML init: {e}");
        cards::Error::Nvml
    })?;
    Ok(N.get_or_init(|| n))
}

fn sysinfo() -> &'static Mutex<System> {
    static S: OnceLock<Mutex<System>> = OnceLock::new();
    S.get_or_init(|| Mutex::new(System::new().expect("sysinfo has Windows, Linux and macOS")))
}

pub fn snapshot_with(no_nvidia: &str) -> HardwareSnapshot {
    let mut snap = HardwareSnapshot::default();

    if let Err(error) = cards::our_device(|d| {
        snap.gpu_name = d.name().unwrap_or_else(|_| "NVIDIA GPU".into());
        match d.memory_info() {
            Ok(m) => {
                snap.total_vram = m.total;
                snap.used_vram = m.used;
                snap.free_vram = m.free;
            }
            Err(e) => snap.message = format!("NVML memory: {e}"),
        }
        if let Ok(u) = d.utilization_rates() {
            snap.gpu_utilization = u.gpu as f64;
        }
        if let Ok(t) = d.temperature(TemperatureSensor::Gpu) {
            snap.temperature = t as f64;
        }
        if let Ok(p) = d.power_usage() {
            snap.power_draw = p as f64 / 1000.0;
        }
        if let Ok(l) = d.power_management_limit() {
            snap.power_limit = l as f64 / 1000.0;
        }
    }) {
        snap.message = match error {
            cards::Error::NoDriver | cards::Error::NoDevice => no_nvidia.to_owned(),
            _ => format!("NVML device: {error:?}"),
        };
    }

    // RAM системы + процесса через sysinfo.
    let mut sg = sysinfo().lock().unwrap();
    sg.refresh_memory();
    snap.total_ram = sg.total_memory();
    snap.used_ram = sg.used_memory();
    let pid = Pid::from(std::process::id() as usize);
    sg.refresh_processes(sysinfo::ProcessesToUpdate::Some(&[pid]), true);
    if let Some(p) = sg.process(pid) {
        snap.process_ram = p.memory();
    }

    snap
}

/// Оперативная память машины, байт (sysinfo).
pub fn total_ram() -> u64 {
    let mut sg = sysinfo().lock().unwrap();
    sg.refresh_memory();
    sg.total_memory()
}

/// Видеопамять карты CUDA 0, байт; в старом интерфейсе 0 означает отсутствие данных.
pub fn total_vram() -> u64 {
    cards::inventory().ok()
        .and_then(|inventory| inventory.cards.into_iter().find(|card| card.ordinal == 0))
        .and_then(|card| card.total_bytes)
        .unwrap_or(0)
}

// ── Видеокарта против требований CUDA 13 ─────────────────────────────────────
//
// Весь GPU-стек (llama.cpp, Higgs, onnxruntime CUDA-EP, BSRoformer) собран под CUDA 13: ему нужен драйвер,
// поддерживающий CUDA 13 (ветка 580+, «minor version compatibility» NVIDIA), и карта не старше Turing
// (compute capability 7.5: CUDA 13 убрала Maxwell, Pascal и Volta). Решение берётся у самого драйвера CUDA
// (cuDriverGetVersion и атрибуты каждого устройства); NVML не определяет порядок или совместимость.

/// Bytes in the gigabyte memory is counted in: a "24 GB" card has 24 × 2³⁰ bytes, not 24 × 10⁹.
pub const GIB: f64 = (1u64 << 30) as f64;

/// Первый драйвер ветки CUDA 13 (Windows и Linux).
pub const CUDA13_DRIVER: u32 = 580;
/// Самая старая архитектура: CUDA 13 собирает от Turing, движок Higgs собран под неё на обеих платформах.
pub const CUDA13_OLDEST: (u32, u32) = (7, 5);
/// cuDriverGetVersion драйвера, поддерживающего CUDA 13.0 (1000 * major + 10 * minor).
const CUDA13_DRIVER_API: u32 = 13_000;
pub const CUDA12_OLDEST: (u32, u32) = (5, 2);
const CUDA12_DRIVER_API: u32 = 12_000;

/// Which CUDA build of an engine runs on this card: CUDA 13 where it can, else CUDA 12.9.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum CudaBuild {
    Cuda13,
    Cuda12,
}

/// The CUDA build for a card of this compute capability on a driver of this CUDA version; None — neither runs.
pub fn cuda_build(compute: (u32, u32), cuda_driver: u32) -> Option<CudaBuild> {
    if cuda13_verdict(compute, cuda_driver).is_ok() {
        Some(CudaBuild::Cuda13)
    } else if compute >= CUDA12_OLDEST && cuda_driver >= CUDA12_DRIVER_API {
        Some(CudaBuild::Cuda12)
    } else {
        None
    }
}

#[derive(Clone, Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GpuReport {
    /// Драйвер NVIDIA есть (nvcuda.dll грузится).
    pub nvidia: bool,
    pub name: Option<String>,
    /// Версия драйвера для показа, например "581.29" (NVML).
    pub driver_version: Option<String>,
    /// Какую CUDA поддерживает драйвер, например "13.0".
    pub cuda_driver: Option<String>,
    /// Compute capability карты 0, например "8.9".
    pub compute: Option<String>,
    /// Локальные стадии можно считать на GPU этой сборкой.
    pub cuda13_ok: bool,
    /// The CUDA build the card runs (engines that have both); None — neither.
    pub cuda_build: Option<CudaBuild>,
    /// Почему нельзя: no_nvidia | no_device | cuda_init | driver_old | gpu_old | gpu_missing.
    pub reason: Option<&'static str>,
    pub min_driver: u32,
    pub min_compute: String,
    /// Reserved for wire compatibility; hardware identifiers stay out of the report.
    pub pci_bus_id: Option<String>,
    /// Visible cards with a provable CUDA_DEVICE_ORDER=PCI_BUS_ID selection index.
    pub cards: Vec<GpuCard>,
    /// The card chosen in the settings, when one is.
    pub chosen: Option<u32>,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GpuCard {
    pub index: u32,
    pub name: String,
    pub memory_mb: u64,
}

impl GpuReport {
    /// Строка для колонки «драйвер» в «Первом запуске».
    pub fn summary(&self) -> Option<String> {
        let parts: Vec<String> = [
            self.name.clone(),
            self.driver_version.clone(),
            self.cuda_driver.as_ref().map(|c| format!("CUDA {c}")),
            self.compute.as_ref().map(|c| format!("CC {c}")),
        ]
        .into_iter()
        .flatten()
        .collect();
        (!parts.is_empty()).then(|| parts.join(" · "))
    }
}

/// Годится ли карта с этой compute capability на драйвере с этой версией CUDA (cuDriverGetVersion) под
/// сборку CUDA 13. Старая карта важнее старого драйвера: обновление драйвера её не спасёт.
pub fn cuda13_verdict(compute: (u32, u32), cuda_driver: u32) -> Result<(), &'static str> {
    if compute < CUDA13_OLDEST {
        Err("gpu_old")
    } else if cuda_driver < CUDA13_DRIVER_API {
        Err("driver_old")
    } else {
        Ok(())
    }
}

/// The display adapter that is not Microsoft's software one (Windows: the adapter with the most memory in the display
/// class of the registry; Linux: the first DRM card on PCI), named for the log, as YuE2 Studio finds it. None without
/// one, and on a Mac, whose one build is the processor's. Probed once a process.
pub fn display_adapter() -> Option<String> {
    static ADAPTER: OnceLock<Option<String>> = OnceLock::new();
    ADAPTER.get_or_init(probe_adapter).clone()
}

#[cfg(windows)]
fn probe_adapter() -> Option<String> {
    use std::os::windows::process::CommandExt;
    const CLASS: &str = r"HKLM\SYSTEM\CurrentControlSet\Control\Class\{4d36e968-e325-11ce-bfc1-08002be10318}";
    let query = |value: &str| -> Option<String> {
        let output = std::process::Command::new("reg").args(["query", CLASS, "/s", "/v", value]).creation_flags(0x0800_0000).output().ok()?;
        output.status.success().then(|| String::from_utf8_lossy(&output.stdout).into_owned())
    };
    best_adapter(&query("DriverDesc")?, &query("HardwareInformation.qwMemorySize")?)
}

/// Joins `reg query /s` listings of the adapter names and memory sizes by their subkey and keeps the adapter with the
/// most memory that is not Microsoft's.
#[cfg(any(windows, test))]
fn best_adapter(names: &str, sizes: &str) -> Option<String> {
    fn values(listing: &str) -> Vec<(String, String)> {
        let mut key = String::new();
        let mut out = Vec::new();
        for line in listing.lines() {
            if line.starts_with("HKEY_") {
                key = line.trim().to_owned();
            } else if let Some((_, value)) = line.trim().split_once("    REG_") {
                if let Some((_, data)) = value.split_once("    ") {
                    out.push((key.clone(), data.trim().to_owned()));
                }
            }
        }
        out
    }
    let names = values(names);
    values(sizes)
        .into_iter()
        .filter_map(|(key, size)| {
            let bytes = u64::from_str_radix(size.trim_start_matches("0x"), 16).ok()?;
            let name = names.iter().find(|(name_key, _)| *name_key == key)?.1.clone();
            (!name.starts_with("Microsoft")).then_some((name, bytes))
        })
        .max_by_key(|(_, bytes)| *bytes)
        .map(|(name, _)| name)
}

#[cfg(all(unix, not(target_os = "macos")))]
fn probe_adapter() -> Option<String> {
    let mut cards: Vec<std::path::PathBuf> = std::fs::read_dir("/sys/class/drm")
        .ok()?
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| path.file_name().and_then(|n| n.to_str()).is_some_and(|n| n.starts_with("card") && n.len() > 4 && n[4..].chars().all(|c| c.is_ascii_digit())))
        .collect();
    cards.sort();
    cards.into_iter().find_map(|path| {
        let read = |name: &str| std::fs::read_to_string(path.join("device").join(name)).ok().map(|v| v.trim().to_owned());
        let vendor = read("vendor")?;
        let device = read("device").unwrap_or_default();
        let who = match vendor.trim_start_matches("0x").to_ascii_lowercase().as_str() {
            "8086" => "Intel",
            "1002" | "1022" => "AMD",
            "10de" => "NVIDIA",
            _ => "PCI",
        };
        Some(format!("{who} display adapter ({vendor}:{device})"))
    })
}

#[cfg(target_os = "macos")]
fn probe_adapter() -> Option<String> {
    None
}

/// Отчёт о карте CUDA 0, с которой работают движки без явного выбора устройства.
pub fn gpu_report() -> GpuReport {
    cards::report()
}

struct CudaDevice {
    ordinal: u32,
    uuid: Option<[u8; 16]>,
    pci: Option<cards::PciId>,
    name: Option<String>,
    total_bytes: Option<u64>,
    compute: Option<(u32, u32)>,
}

struct CudaProbe {
    version: Option<u32>,
    devices: Vec<CudaDevice>,
    complete: bool,
}

#[cfg(windows)]
fn load_driver() -> Result<DriverApi, cards::Error> {
    use std::os::windows::ffi::OsStrExt;

    let wide: Vec<u16> = std::ffi::OsStr::new("nvcuda.dll").encode_wide().chain(std::iter::once(0)).collect();
    // Модуль не выгружаем: движки процесса всё равно работают через тот же драйвер.
    let module = unsafe { LoadLibraryW(wide.as_ptr()) };
    if module.is_null() {
        return Err(cards::Error::NoDriver);
    }
    unsafe { DriverApi::load(|name| GetProcAddress(module, name.as_ptr())) }
}

#[cfg(windows)]
extern "system" {
    fn LoadLibraryW(name: *const u16) -> *mut std::ffi::c_void;
    fn GetProcAddress(module: *mut std::ffi::c_void, name: *const u8) -> *mut std::ffi::c_void;
}

/// Linux: тот же API драйвера из libcuda.so.1, которую ставит драйвер NVIDIA.
#[cfg(all(not(windows), not(target_os = "macos")))]
fn load_driver() -> Result<DriverApi, cards::Error> {
    // Модуль не выгружаем: движки процесса всё равно работают через тот же драйвер.
    let module = unsafe { libc::dlopen(c"libcuda.so.1".as_ptr(), libc::RTLD_NOW | libc::RTLD_LOCAL) };
    if module.is_null() {
        return Err(cards::Error::NoDriver);
    }
    unsafe { DriverApi::load(|name| libc::dlsym(module, name.as_ptr().cast())) }
}

#[cfg(target_os = "macos")]
fn load_driver() -> Result<DriverApi, cards::Error> {
    Err(cards::Error::NoDriver)
}

fn cuda_driver_probe() -> Result<CudaProbe, cards::Error> {
    static DRIVER: OnceLock<Result<DriverApi, cards::Error>> = OnceLock::new();
    driver_api_probe(DRIVER.get_or_init(load_driver).as_ref().map_err(|e| *e)?)
}

type CuInt = unsafe extern "system" fn(*mut i32) -> i32;
type CuText = unsafe extern "system" fn(*mut u8, i32, i32) -> i32;

struct DriverApi {
    init: unsafe extern "system" fn(u32) -> i32,
    count: CuInt,
    get: unsafe extern "system" fn(*mut i32, i32) -> i32,
    version: Option<CuInt>,
    attr: Option<unsafe extern "system" fn(*mut i32, i32, i32) -> i32>,
    uuid: Option<unsafe extern "system" fn(*mut [u8; 16], i32) -> i32>,
    bus: Option<CuText>,
    name: Option<CuText>,
    total: Option<unsafe extern "system" fn(*mut usize, i32) -> i32>,
}

impl DriverApi {
    /// The resolver must supply the named CUDA driver functions with process lifetime.
    unsafe fn load(sym: impl Fn(&[u8]) -> *mut std::ffi::c_void) -> Result<Self, cards::Error> {
        macro_rules! function {
            ($name:literal, $ty:ty) => {{
                let ptr = sym(concat!($name, "\0").as_bytes());
                (!ptr.is_null()).then(|| unsafe { std::mem::transmute::<*mut std::ffi::c_void, $ty>(ptr) })
            }};
        }
        Ok(Self {
            init: function!("cuInit", unsafe extern "system" fn(u32) -> i32).ok_or(cards::Error::CudaInit)?,
            count: function!("cuDeviceGetCount", CuInt).ok_or(cards::Error::CudaInit)?,
            get: function!("cuDeviceGet", unsafe extern "system" fn(*mut i32, i32) -> i32).ok_or(cards::Error::CudaInit)?,
            version: function!("cuDriverGetVersion", CuInt),
            attr: function!("cuDeviceGetAttribute", unsafe extern "system" fn(*mut i32, i32, i32) -> i32),
            // Only v2 distinguishes MIG instances from their physical parent.
            uuid: function!("cuDeviceGetUuid_v2", unsafe extern "system" fn(*mut [u8; 16], i32) -> i32),
            bus: function!("cuDeviceGetPCIBusId", CuText),
            name: function!("cuDeviceGetName", CuText),
            total: function!("cuDeviceTotalMem_v2", unsafe extern "system" fn(*mut usize, i32) -> i32),
        })
    }
}

fn driver_api_probe(api: &DriverApi) -> Result<CudaProbe, cards::Error> {
    use cards::Error;
    let mut count = 0;
    match unsafe { (api.init)(0) } {
        0 => (),
        100 => return Err(Error::NoDevice),
        rc => {
            tracing::warn!("cuInit: CUresult {rc}");
            return Err(Error::CudaInit);
        }
    }
    let rc = unsafe { (api.count)(&mut count) };
    if rc == 100 || (rc == 0 && count == 0) {
        return Err(Error::NoDevice);
    }
    if rc != 0 || count < 0 {
        tracing::warn!("cuDeviceGetCount: CUresult {rc}");
        return Err(Error::CudaInit);
    }
    let version = api.version.and_then(|get| {
        let mut version = 0;
        (unsafe { get(&mut version) } == 0 && version > 0).then_some(version as u32)
    });
    let mut devices = Vec::new();
    for ordinal in 0..count {
        let mut device = 0;
        let rc = unsafe { (api.get)(&mut device, ordinal) };
        if rc != 0 {
            tracing::warn!("cuDeviceGet: CUresult {rc}");
            continue;
        }
        let text = |read: CuText| {
            let mut buf = [0; 256];
            if unsafe { read(buf.as_mut_ptr(), buf.len() as i32, device) } != 0 {
                return None;
            }
            let end = buf.iter().position(|b| *b == 0)?;
            (end != 0).then(|| String::from_utf8_lossy(&buf[..end]).into_owned())
        };
        let compute = api.attr.and_then(|attr| {
            const COMPUTE_CAPABILITY_MAJOR: i32 = 75;
            const COMPUTE_CAPABILITY_MINOR: i32 = 76;
            let (mut major, mut minor) = (0, 0);
            let rc = unsafe { attr(&mut major, COMPUTE_CAPABILITY_MAJOR, device) };
            let rc2 = unsafe { attr(&mut minor, COMPUTE_CAPABILITY_MINOR, device) };
            (rc == 0 && rc2 == 0 && major > 0 && minor >= 0).then_some((major as u32, minor as u32))
        });
        let uuid = api.uuid.and_then(|get| {
            let mut bytes = [0; 16];
            (unsafe { get(&mut bytes, device) } == 0 && bytes != [0; 16]).then_some(bytes)
        });
        let total_bytes = api.total.and_then(|get| {
            let mut bytes = 0;
            (unsafe { get(&mut bytes, device) } == 0 && bytes > 0).then_some(bytes as u64)
        });
        devices.push(CudaDevice {
            ordinal: ordinal as u32,
            uuid,
            pci: api.bus.and_then(text).as_deref().and_then(cards::pci_id),
            name: api.name.and_then(text),
            total_bytes,
            compute,
        });
    }
    if devices.is_empty() {
        return Err(Error::CudaInit);
    }
    Ok(CudaProbe { version, complete: devices.len() == count as usize, devices })
}


#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cuda13_needs_turing_and_a_cuda13_driver() {
        assert_eq!(cuda13_verdict(CUDA13_OLDEST, 13_000), Ok(()), "самая старая карта сборки на драйвере 580");
        assert_eq!(cuda13_verdict((8, 9), 13_040), Ok(()));
        assert_eq!(cuda13_verdict((12, 0), 13_000), Ok(()));
        assert_eq!(cuda13_verdict((8, 6), 12_080), Err("driver_old"), "RTX 30 на драйвере 566");
        assert_eq!(cuda13_verdict((6, 1), 13_000), Err("gpu_old"), "Pascal CUDA 13 не поддерживает");
        assert_eq!(cuda13_verdict((7, 0), 12_000), Err("gpu_old"), "старая карта важнее старого драйвера");
        assert_eq!(cuda13_verdict((5, 2), 13_040), Err("gpu_old"));
    }

    #[test]
    fn cuda12_takes_the_cards_and_drivers_cuda13_left() {
        assert_eq!(cuda_build((8, 9), 13_040), Some(CudaBuild::Cuda13));
        assert_eq!(cuda_build((8, 6), 12_080), Some(CudaBuild::Cuda12), "RTX 30 on driver 566");
        assert_eq!(cuda_build((6, 1), 13_000), Some(CudaBuild::Cuda12), "Pascal");
        assert_eq!(cuda_build((7, 0), 12_020), Some(CudaBuild::Cuda12), "V100");
        assert_eq!(cuda_build(CUDA12_OLDEST, 12_000), Some(CudaBuild::Cuda12), "Maxwell 2 on driver 525");
        assert_eq!(cuda_build((5, 0), 13_000), None, "Maxwell 1");
        assert_eq!(cuda_build((8, 6), 11_080), None, "driver of the CUDA 11 branch");
    }

    #[test]
    fn the_report_is_consistent_on_this_machine() {
        let r = gpu_report();
        assert_eq!(r.cuda13_ok, r.reason.is_none(), "{r:?}");
        if !r.nvidia {
            assert_eq!(r.reason, Some("no_nvidia"));
        }
    }

    #[test]
    fn a_card_reads_as_its_box_says() {
        let rtx4090 = 24_564u64 << 20;
        assert_eq!(format!("{:.0}", rtx4090 as f64 / GIB), "24");
        let rtx4060 = 8_188u64 << 20;
        assert_eq!(format!("{:.0}", rtx4060 as f64 / GIB), "8");
    }

}
