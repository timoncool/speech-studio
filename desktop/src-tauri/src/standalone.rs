mod compatible_crt;
mod generation;
mod payload;
mod version;

use std::ffi::{OsStr, OsString};
use std::fs::File;
use std::io;
use std::mem::size_of;
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::os::windows::io::AsRawHandle;
use std::path::{Path, PathBuf};
use std::ptr::null;

use compatible_crt::{Origin, Pin};
use tauri::utils::config::BundleType;

pub(super) fn embedded(version: &str) -> Result<Option<payload::Payload<'static>>, String> {
    #[cfg(speech_standalone)]
    {
        let bytes = include_bytes!(concat!(env!("OUT_DIR"), "/standalone.bin"));
        payload::verify(bytes, version, env!("SPEECH_RESOURCE_ID")).map(Some)
    }
    #[cfg(not(speech_standalone))]
    {
        let _ = version;
        Ok(None)
    }
}

pub(super) fn resolve() -> Result<Option<(crate::layout::Layout, crate::layout::Resources)>, String> {
    let Some(payload) = embedded(speech_server::service::app_version())? else {
        return Ok(None);
    };
    let local = std::env::var_os("LOCALAPPDATA").ok_or("LOCALAPPDATA is not set")?;
    generation::publish(Path::new(&local), &payload)
        .map(Some)
        .map_err(|e| format!("Cannot prepare Speech Studio standalone: {e}"))
}

pub(super) fn check() -> Result<String, String> {
    let payload = embedded(env!("CARGO_PKG_VERSION"))?.ok_or("No embedded standalone resources")?;
    Ok(serde_json::json!({
        "version": payload.version,
        "id": payload.id,
        "count": payload.files.len(),
    }).to_string())
}

pub(super) fn prepare(
    layout: &crate::layout::Layout,
    executable: &Path,
    portable: bool,
    bundle: Option<BundleType>,
    runtime: &mut impl Runtime,
) -> Result<(), String> {
    if !layout.redirect_temp || portable || bundle.is_some() {
        return Ok(());
    }
    let chosen = compatible_crt::select(executable, runtime)?;
    chosen.activate(runtime)
}

pub(super) trait Runtime {
    fn system_directory(&self) -> Result<PathBuf, String>;
    fn authenticate(&self, origin: Origin, pin: &Pin, path: &Path, file: &File, data: &[u8]) -> Result<(), String>;
    fn modules(&self) -> Result<Vec<PathBuf>, String>;
    fn load(&mut self, path: &Path) -> Result<PathBuf, String>;
}

pub(super) struct Windows;

#[link(name = "kernel32")]
extern "system" {
    fn GetSystemDirectoryW(buffer: *mut u16, size: u32) -> u32;
    fn GetCurrentProcess() -> isize;
    fn K32EnumProcessModules(process: isize, modules: *mut isize, size: u32, needed: *mut u32) -> i32;
    fn GetModuleFileNameW(module: isize, buffer: *mut u16, size: u32) -> u32;
    fn LoadLibraryExW(path: *const u16, file: isize, flags: u32) -> isize;
}

fn wide(path: &Path) -> Vec<u16> {
    path.as_os_str().encode_wide().chain(Some(0)).collect()
}

fn module_path(module: isize) -> Result<PathBuf, String> {
    let mut buffer = vec![0; 32768];
    let len = unsafe { GetModuleFileNameW(module, buffer.as_mut_ptr(), buffer.len() as u32) } as usize;
    if len == 0 || len >= buffer.len() {
        return Err(format!("GetModuleFileNameW: {}", io::Error::last_os_error()));
    }
    Ok(OsString::from_wide(&buffer[..len]).into())
}

impl Runtime for Windows {
    fn system_directory(&self) -> Result<PathBuf, String> {
        let mut buffer = vec![0; 32768];
        let len = unsafe { GetSystemDirectoryW(buffer.as_mut_ptr(), buffer.len() as u32) } as usize;
        if len == 0 || len >= buffer.len() {
            return Err(format!("GetSystemDirectoryW: {}", io::Error::last_os_error()));
        }
        Ok(OsString::from_wide(&buffer[..len]).into())
    }

    fn authenticate(&self, origin: Origin, pin: &Pin, path: &Path, file: &File, data: &[u8]) -> Result<(), String> {
        match origin {
            Origin::Bundled => pin.verify(data),
            Origin::System => microsoft_signature(path, file),
        }
    }

    fn modules(&self) -> Result<Vec<PathBuf>, String> {
        // A lookup by basename alone can hide a second loaded copy of the same DLL.
        let mut modules = vec![0isize; 256];
        loop {
            let mut needed = 0;
            let size = std::mem::size_of_val(modules.as_slice()) as u32;
            if unsafe { K32EnumProcessModules(GetCurrentProcess(), modules.as_mut_ptr(), size, &mut needed) } == 0 {
                return Err(format!("K32EnumProcessModules: {}", io::Error::last_os_error()));
            }
            modules.resize(needed as usize / size_of::<isize>(), 0);
            if needed <= size {
                return modules.into_iter().map(module_path).collect();
            }
        }
    }

    fn load(&mut self, path: &Path) -> Result<PathBuf, String> {
        const LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR: u32 = 0x100;
        const LOAD_LIBRARY_SEARCH_SYSTEM32: u32 = 0x800;
        // Keep our reference for the process lifetime, including for modules already present.
        let flags = LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR | LOAD_LIBRARY_SEARCH_SYSTEM32;
        let module = unsafe { LoadLibraryExW(wide(path).as_ptr(), 0, flags) };
        if module == 0 {
            return Err(format!("LoadLibraryExW: {}", io::Error::last_os_error()));
        }
        module_path(module)
    }
}

#[repr(C)]
struct TrustFile {
    size: u32,
    path: *const u16,
    file: isize,
    subject: *const u8,
}

#[repr(C)]
struct TrustData {
    size: u32,
    policy: isize,
    sip: isize,
    ui: u32,
    revocation: u32,
    choice: u32,
    file: *const TrustFile,
    action: u32,
    state: isize,
    url: *const u16,
    flags: u32,
    context: u32,
    settings: isize,
}

// Only the leading fields of CRYPT_PROVIDER_SGNR and CRYPT_PROVIDER_CERT are accessed.
#[repr(C)]
struct Signer {
    size: u32,
    verified_at: [u32; 2],
    count: u32,
    chain: *const ProviderCertificate,
}

#[repr(C)]
struct ProviderCertificate {
    size: u32,
    certificate: isize,
}

#[link(name = "wintrust")]
extern "system" {
    fn WinVerifyTrust(window: isize, action: *const [u32; 4], data: *mut TrustData) -> i32;
    fn WTHelperProvDataFromStateData(state: isize) -> isize;
    fn WTHelperGetProvSignerFromChain(data: isize, index: u32, counter: i32, counter_index: u32) -> *const Signer;
}

#[link(name = "crypt32")]
extern "system" {
    fn CertGetNameStringW(cert: isize, kind: u32, flags: u32, oid: *const u8, name: *mut u16, len: u32) -> u32;
}

fn microsoft_signature(path: &Path, file: &File) -> Result<(), String> {
    // WINTRUST_ACTION_GENERIC_VERIFY_V2, little-endian GUID.
    const VERIFY: [u32; 4] = [0x00aac56b, 0x11d0cd44, 0xc000c28c, 0xee95c24f];
    const WTD_CACHE_ONLY_URL_RETRIEVAL: u32 = 0x1000;
    let path = wide(path);
    let subject = TrustFile {
        size: size_of::<TrustFile>() as u32,
        path: path.as_ptr(),
        file: file.as_raw_handle() as isize,
        subject: null(),
    };
    let mut trust = TrustData {
        size: size_of::<TrustData>() as u32,
        policy: 0,
        sip: 0,
        ui: 2, // WTD_UI_NONE
        revocation: 0,
        choice: 1, // WTD_CHOICE_FILE
        file: &subject,
        action: 1, // WTD_STATEACTION_VERIFY
        state: 0,
        url: null(),
        flags: WTD_CACHE_ONLY_URL_RETRIEVAL,
        context: 0,
        settings: 0,
    };
    let status = unsafe { WinVerifyTrust(-1, &VERIFY, &mut trust) };
    let mut organization = [0u16; 128];
    let mut len = 0;
    if status == 0 && trust.state != 0 {
        // Inspect the leaf of the verified signer, not a name from the DLL's version strings.
        unsafe {
            let provider = WTHelperProvDataFromStateData(trust.state);
            if provider != 0 {
                let signer = WTHelperGetProvSignerFromChain(provider, 0, 0, 0);
                if !signer.is_null() && (*signer).count != 0 && !(*signer).chain.is_null() {
                    let cert = (*(*signer).chain).certificate;
                    len = CertGetNameStringW(cert, 3, 0, b"2.5.4.10\0".as_ptr(), organization.as_mut_ptr(), 128);
                }
            }
        }
    }
    trust.action = 2; // WTD_STATEACTION_CLOSE
    let close = unsafe { WinVerifyTrust(-1, &VERIFY, &mut trust) };
    if status != 0 || close != 0 {
        return Err(format!("WinVerifyTrust: {status:#x}, close: {close:#x}"));
    }
    if len == 0 || OsString::from_wide(&organization[..len as usize - 1]) != OsStr::new("Microsoft Corporation") {
        return Err("издатель подписи не Microsoft Corporation".into());
    }
    Ok(())
}
