//! Installed voxr profiles. A status check is not permission to execute a file.

use std::ffi::OsString;
use std::fs::{self, File};
use std::io::{self, Read};
use std::path::{Path, PathBuf};

use sha2::{Digest, Sha256};
use speech_setup::{Component, Delivery, Extract};
use speech_setup::voxcpm_runner::{self, RUNNER};
use speech_sys::hw::{cards, CudaBuild};

use super::voxcpm_train::{Base, Binary, Device, Tool};

const REVISION: &str = voxcpm_runner::REV;
const FINETUNE: &str = "voxcpm_finetune.exe";
const CLONE: &str = "voxcpm_clone.exe";
// ml-rust/VoxCPM2-Q8_0-GGUF c4e9349121809f40e16d9d1a7e254eff5aa7b2b5
// The digest covers config_json, tokenizer and vae.* as well as the weights.
const MODEL: Pin = Pin {
    name: "VoxCPM2-Q8_0.gguf",
    size: voxcpm_runner::MODEL.size,
    sha256: voxcpm_runner::MODEL.sha256,
};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) struct Pin {
    pub(crate) name: &'static str,
    pub(crate) size: u64,
    pub(crate) sha256: &'static str,
}

/// Only from trusted setup metadata for the applied archive, never a local review.json.
#[derive(Clone, PartialEq, Eq)]
pub(crate) struct Release {
    pub(crate) archive: Pin,
    pub(crate) revision: &'static str,
    pub(crate) version: &'static str,
    pub(crate) abi: &'static str,
    pub(crate) programs: [Pin; 2],
    pub(crate) libraries: Vec<Pin>,
    pub(crate) notices: Vec<Pin>,
    pub(crate) cpu_qualified: bool,
    pub(crate) can_train: bool,
    pub(crate) can_compare: bool,
    pub(crate) can_warm_start: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Role {
    Archive,
    Finetune,
    Clone,
    Library,
    Notice,
    ModelWithVae,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Reason {
    UnsupportedPlatform,
    UnconfirmedReleaseReport,
    MissingRunnerComponent,
    MissingRelease,
    InvalidRelease,
    UnsupportedAbi,
    InvalidArchive,
    InvalidMarker,
    MissingModelPin,
    AmbiguousComponent,
    InvalidPath,
    Missing(Role),
    Unreadable(Role),
    SizeMismatch(Role),
    DigestMismatch(Role),
    UnexpectedLibrary,
    ProfileChanged,
    UnsupportedOperation,
    CpuNotQualified,
    CpuOnly,
    Gpu(cards::Error),
    IncompleteInventory,
    UnknownCompute,
    WrongSm,
    DriverIncompatible,
    WrongCudaBuild,
    UnknownFreeMemory,
    NoFreeMemory,
    SelectorRequired,
    VisibilityChanged,
    DriverChanged,
}

type Result<T> = std::result::Result<T, Reason>;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Build {
    Cpu,
    Cuda13(u32),
}

use speech_setup::voxcpm_runner::allowed_library;

pub(crate) mod applied;

impl Release {
    fn members(&self) -> impl Iterator<Item = &Pin> {
        self.programs.iter().chain(&self.libraries).chain(&self.notices)
    }

    fn build(&self) -> Result<Build> {
        let has_notice = |name: &str| self.notices.iter().any(|pin| pin.name == name);
        let needs_cuda_license = !self.libraries.is_empty();
        if self.revision != REVISION || self.version.trim().is_empty()
            || !self.archive.name.ends_with(".zip")
            || !self.programs.iter().any(|pin| pin.name == FINETUNE)
            || !self.programs.iter().any(|pin| pin.name == CLONE)
            || self.libraries.iter().any(|pin| !allowed_library(pin.name))
            || self.notices.iter().any(|pin| !matches!(pin.name,
                "NOTICE.txt" | "THIRD-PARTY-LICENSES.txt" | "CUDA-LICENSE.txt"
                | "voxr-license.txt" | "voxr-notice.txt"))
            || !has_notice("NOTICE.txt") || !has_notice("THIRD-PARTY-LICENSES.txt")
            || !has_notice("voxr-license.txt") || has_notice("CUDA-LICENSE.txt") != needs_cuda_license
        {
            return Err(Reason::InvalidRelease);
        }
        let mut names = std::collections::HashSet::new();
        for pin in self.members().chain([&self.archive]) {
            if !valid_name(pin.name) || !names.insert(pin.name.to_ascii_lowercase())
                || pin.size == 0 || pin.sha256.len() != 64
                || !pin.sha256.bytes().all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
            {
                return Err(Reason::InvalidRelease);
            }
        }
        if self.abi == "windows-x64-msvc-cpu" {
            return Ok(Build::Cpu);
        }
        let sm = self.abi.strip_prefix("windows-x64-msvc-cuda13-sm")
            .and_then(|value| value.parse::<u32>().ok()).ok_or(Reason::UnsupportedAbi)?;
        if sm < 75 || self.abi != format!("windows-x64-msvc-cuda13-sm{sm}") {
            return Err(Reason::UnsupportedAbi);
        }
        Ok(Build::Cuda13(sm))
    }
}

fn valid_name(name: &str) -> bool {
    !name.is_empty() && !name.ends_with(['.', ' '])
        && !name.contains(['/', '\\', ':', '*', '?', '"', '<', '>', '|', '~'])
        && !name.chars().any(char::is_control)
}

#[derive(Clone, PartialEq, Eq)]
struct Installed {
    role: Role,
    pin: Pin,
    path: PathBuf,
    identity: (u64, u64),
}

#[derive(Clone, PartialEq, Eq)]
struct Kit {
    release: Release,
    build: Build,
    model_component: &'static str,
    directories: Vec<(PathBuf, (u64, u64))>,
    files: Vec<Installed>,
}

fn file_error(role: Role, error: io::Error) -> Reason {
    if error.kind() == io::ErrorKind::NotFound { Reason::Missing(role) } else { Reason::Unreadable(role) }
}

#[cfg(windows)]
fn identity(file: &File, single_link: bool) -> io::Result<(u64, u64)> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Storage::FileSystem::{
        GetFileInformationByHandle, BY_HANDLE_FILE_INFORMATION, FILE_ATTRIBUTE_REPARSE_POINT,
    };
    let mut info = BY_HANDLE_FILE_INFORMATION::default();
    // The file keeps the handle alive for the call.
    if unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut info) } == 0 {
        return Err(io::Error::last_os_error());
    }
    if info.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT != 0 || (single_link && info.nNumberOfLinks != 1) {
        return Err(io::Error::other("linked path"));
    }
    Ok((info.dwVolumeSerialNumber.into(), (u64::from(info.nFileIndexHigh) << 32) | u64::from(info.nFileIndexLow)))
}

#[cfg(unix)]
fn identity(file: &File, single_link: bool) -> io::Result<(u64, u64)> {
    use std::os::unix::fs::MetadataExt;
    let metadata = file.metadata()?;
    if single_link && metadata.nlink() != 1 {
        return Err(io::Error::other("linked path"));
    }
    Ok((metadata.dev(), metadata.ino()))
}

fn open(path: &Path, role: Role, directory: bool) -> Result<File> {
    let meta = path.symlink_metadata().map_err(|e| file_error(role, e))?;
    if (directory && !meta.is_dir()) || (!directory && !meta.is_file()) {
        return Err(Reason::InvalidPath);
    }
    let mut options = File::options();
    options.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        use windows_sys::Win32::Storage::FileSystem::{FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT};
        options.custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT);
    }
    options.open(path).map_err(|e| file_error(role, e))
}

fn directory(root: &Path, relative: &str, role: Role, kit: &mut Kit) -> Result<PathBuf> {
    let mut path = root.to_owned();
    let mut parts = relative.split_terminator('/');
    loop {
        let handle = open(&path, role, true)?;
        kit.directories.push((path.clone(), identity(&handle, false).map_err(|e| file_error(role, e))?));
        let Some(part) = parts.next() else { return Ok(path) };
        if !valid_name(part) {
            return Err(Reason::InvalidPath);
        }
        path.push(part);
    }
}

thread_local! {
    static RENDER_FILES: std::cell::RefCell<Option<Vec<(Installed, super::RenderInput)>>> =
        const { std::cell::RefCell::new(None) };
}

// Only overlapping checks on this blocking worker may reuse a digest. The
// open file and traversal guard, not length or timestamps, delimit the pass.
pub(crate) struct RenderPass(bool, std::marker::PhantomData<std::rc::Rc<()>>);

pub(crate) fn render_pass() -> RenderPass {
    let owner = RENDER_FILES.with_borrow_mut(|files| {
        if files.is_some() { return false; }
        *files = Some(Vec::new());
        true
    });
    RenderPass(owner, std::marker::PhantomData)
}

impl Drop for RenderPass {
    fn drop(&mut self) {
        if self.0 { RENDER_FILES.set(None); }
    }
}

impl Kit {
    fn add(&mut self, dir: &Path, role: Role, pin: Pin, verify: bool) -> Result<()> {
        let path = dir.join(pin.name);
        let mut file = open(&path, role, false)?;
        let single_link = role != Role::ModelWithVae;
        let file_id = identity(&file, single_link).map_err(|e| file_error(role, e))?;
        if file.metadata().map_err(|e| file_error(role, e))?.len() != pin.size {
            return Err(Reason::SizeMismatch(role));
        }
        let installed = Installed { role, pin, path, identity: file_id };
        let held = verify && RENDER_FILES.with_borrow(Option::is_some);
        let cached = held && RENDER_FILES.with_borrow(|files| -> Result<bool> {
            let Some((_, guard)) = files.iter().flatten().find(|(entry, _)| entry == &installed) else {
                return Ok(false);
            };
            guard.verify(&installed.path).map_err(|_| Reason::ProfileChanged)?;
            Ok(true)
        })?;
        if verify && !cached {
            let guard = if held {
                let guard = super::RenderInput::open(&installed.path).map_err(|_| Reason::ProfileChanged)?;
                if identity(guard.file(), single_link).map_err(|e| file_error(role, e))? != file_id {
                    return Err(Reason::ProfileChanged);
                }
                Some(guard)
            } else {
                None
            };
            let mut digest = Sha256::new();
            let mut buffer = [0; 64 * 1024];
            loop {
                let n = file.read(&mut buffer).map_err(|e| file_error(role, e))?;
                if n == 0 {
                    break;
                }
                digest.update(&buffer[..n]);
            }
            let hex: String = digest.finalize().iter().map(|b| format!("{b:02x}")).collect();
            if hex != pin.sha256 {
                return Err(Reason::DigestMismatch(role));
            }
            if let Some(guard) = guard {
                guard.verify(&installed.path).map_err(|_| Reason::ProfileChanged)?;
                RENDER_FILES.with_borrow_mut(|files| files.as_mut().expect("render pass").push((installed.clone(), guard)));
            }
        }
        self.files.push(installed);
        Ok(())
    }
}

struct Catalogue<'a> {
    manifest: &'a [Component],
    release: Option<&'a Release>,
    model: Pin,
    supported: bool,
}

impl<'a> Catalogue<'a> {
    fn applied(manifest: &'a [Component], release: Option<&'a Release>) -> Self {
        Self {
            manifest, release, model: MODEL,
            supported: voxcpm_runner::SUPPORTED,
        }
    }

    fn component_ids(&self) -> Vec<&'static str> {
        let mut ids = self.manifest.iter().filter(|c| c.id == RUNNER || self.matches_model(c)).map(|c| c.id).collect::<Vec<_>>();
        if self.release.is_some() && !ids.contains(&RUNNER) { ids.push(RUNNER); }
        ids
    }

    fn matches_model(&self, component: &Component) -> bool {
        let [file] = component.files else { return false };
        component.delivery == Delivery::Download && file.extract == Extract::None
            && file.sha256 == self.model.sha256 && file.size == self.model.size
            && (self.model != MODEL || (component.id == voxcpm_runner::MODEL_ID
                && file.dest_rel == voxcpm_runner::MODEL.dest_rel && file.url == voxcpm_runner::MODEL.url))
    }

    fn inspect(&self, repo: &Path, models: &Path, verify: bool) -> Result<Kit> {
        if !self.supported {
            return Err(Reason::UnsupportedPlatform);
        }
        let mut runners = self.manifest.iter().filter(|c| c.id == RUNNER);
        if self.release.is_none() && !self.manifest.iter().any(|c| c.id == RUNNER) {
            return Err(Reason::UnconfirmedReleaseReport);
        }
        let Some(runner) = runners.next() else {
            let mut bases = self.manifest.iter().filter(|c| self.matches_model(c));
            let component = bases.next().ok_or(Reason::MissingModelPin)?;
            if bases.next().is_some() { return Err(Reason::AmbiguousComponent); }
            return applied::inspect(repo, models, component, self.release.ok_or(Reason::MissingRelease)?, verify);
        };
        if runners.next().is_some() {
            return Err(Reason::AmbiguousComponent);
        }
        let release = self.release.ok_or(Reason::MissingRelease)?;
        let build = release.build()?;
        let archive = release.archive;
        let install = format!("tools/{RUNNER}/{}", archive.sha256);
        let [file] = runner.files else { return Err(Reason::InvalidArchive) };
        if runner.delivery != Delivery::Download || file.extract != Extract::Flat
            || file.dest_rel != format!("{install}/{}", archive.name)
            || file.sha256 != archive.sha256 || file.size != archive.size
        {
            return Err(Reason::InvalidArchive);
        }
        let members: std::collections::HashMap<_, _> = release.members()
            .map(|pin| (format!("{install}/{}", pin.name), pin)).collect();
        if runner.markers.len() != members.len() || members.iter().any(|(path, pin)| {
            !runner.markers.iter().any(|marker| {
                marker.rel == path.as_str() && marker.expect == pin.size
            })
        }) {
            return Err(Reason::InvalidMarker);
        }
        let mut bases = self.manifest.iter().filter(|c| self.matches_model(c));
        let component = bases.next().ok_or(Reason::MissingModelPin)?;
        let base = &component.files[0];
        if bases.next().is_some() {
            return Err(Reason::AmbiguousComponent);
        }
        let model_path = base.dest_rel.strip_prefix("models/").ok_or(Reason::InvalidPath)?;
        let (parent, name) = model_path.rsplit_once('/').unwrap_or(("", model_path));
        if name != self.model.name || !model_path.split('/').all(valid_name) {
            return Err(Reason::InvalidPath);
        }
        if component.markers.iter().any(|m| m.rel == base.dest_rel && m.expect != 0 && m.expect != base.size) {
            return Err(Reason::InvalidMarker);
        }
        let mut kit = Kit {
            release: release.clone(), build, model_component: component.id,
            directories: Vec::new(), files: Vec::new(),
        };
        let repo = std::path::absolute(repo).map_err(|_| Reason::InvalidPath)?;
        let dir = directory(&repo, &install, Role::Archive, &mut kit)?;
        for &pin in &release.programs {
            let role = if pin.name == FINETUNE { Role::Finetune } else { Role::Clone };
            kit.add(&dir, role, pin, verify)?;
        }
        for &pin in &release.libraries {
            kit.add(&dir, Role::Library, pin, verify)?;
        }
        for &pin in &release.notices {
            kit.add(&dir, Role::Notice, pin, verify)?;
        }
        let record_name = format!("{}.json", archive.name);
        let mut entries = 0;
        for entry in fs::read_dir(&dir).map_err(|e| file_error(Role::Archive, e))? {
            let name = entry.map_err(|e| file_error(Role::Archive, e))?.file_name();
            let name = name.to_str().ok_or(Reason::InvalidPath)?;
            if name == record_name || members.contains_key(&format!("{install}/{name}")) {
                entries += 1;
                continue;
            }
            if name.to_ascii_lowercase().ends_with(".dll") {
                return Err(Reason::UnexpectedLibrary);
            }
            return Err(Reason::InvalidArchive);
        }
        if entries != members.len() + 1 {
            return Err(Reason::InvalidArchive);
        }
        // Setup validates archive provenance and every listed member, not completeness of the list.
        #[derive(serde::Deserialize)]
        struct Receipt {
            archive: String,
            sha256: String,
            files: Vec<Member>,
            digests: std::collections::BTreeMap<String, String>,
        }
        #[derive(serde::Deserialize)]
        struct Member {
            path: String,
            size: u64,
        }
        let record = dir.join(record_name);
        let handle = open(&record, Role::Archive, false)?;
        identity(&handle, true).map_err(|e| file_error(Role::Archive, e))?;
        let receipt: Receipt = serde_json::from_reader(handle.take(1024 * 1024)).map_err(|_| Reason::InvalidArchive)?;
        if receipt.archive != file.dest_rel || receipt.sha256 != archive.sha256
            || receipt.files.len() != members.len() || receipt.digests.len() != members.len()
            || members.iter().any(|(path, pin)| {
                receipt.digests.get(path).map(String::as_str) != Some(pin.sha256)
                    || !receipt.files.iter().any(|member| member.path == *path && member.size == pin.size)
            })
            || !speech_setup::component_status(&repo, runner).installed
        {
            return Err(Reason::InvalidArchive);
        }
        // The selected model root itself can be a junction. No child may redirect the lookup.
        let models = models.canonicalize().map_err(|e| file_error(Role::ModelWithVae, e))?;
        let dir = directory(&models, parent, Role::ModelWithVae, &mut kit)?;
        kit.add(&dir, Role::ModelWithVae, self.model, verify)?;
        Ok(kit)
    }
}

#[derive(Clone, PartialEq, Eq)]
struct Visibility {
    mask: Option<OsString>,
    order: Option<OsString>,
}

impl Visibility {
    fn current() -> Self {
        Self {
            mask: std::env::var_os("CUDA_VISIBLE_DEVICES"),
            order: std::env::var_os("CUDA_DEVICE_ORDER"),
        }
    }
}

struct Card<K> {
    id: Option<K>,
    ordinal: u32,
    nvml: std::result::Result<u32, cards::Error>,
    _legacy_index: Option<u32>,
    name: Option<String>,
    compute: Option<(u32, u32)>,
    build: Option<CudaBuild>,
    total: Option<u64>,
    free: Option<u64>,
}

#[derive(Clone, PartialEq, Eq)]
struct Driver {
    api: Option<u32>,
    version: Option<String>,
}

struct Scan<K> {
    visibility: Visibility,
    driver: Driver,
    complete: bool,
    cards: Vec<Card<K>>,
}

impl Scan<cards::CardId> {
    fn current() -> Result<Self> {
        let visibility = Visibility::current();
        let inventory = cards::inventory().map_err(Reason::Gpu)?;
        if visibility != Visibility::current() {
            return Err(Reason::VisibilityChanged);
        }
        Ok(Self {
            visibility,
            driver: Driver { api: inventory.cuda_driver, version: inventory.driver_version },
            complete: inventory.complete,
            cards: inventory.cards.into_iter().map(|card| Card {
                id: card.id, ordinal: card.ordinal, nvml: card.nvml_index, _legacy_index: card.legacy_index,
                name: card.name, compute: card.compute, build: card.cuda_build,
                total: card.total_bytes, free: card.free_bytes,
            }).collect(),
        })
    }
}

impl<K: Eq> Scan<K> {
    fn bind(&self, id: &K, build: Build) -> Result<&Card<K>> {
        if !self.complete {
            return Err(Reason::IncompleteInventory);
        }
        let mut matches = self.cards.iter().filter(|c| c.id.as_ref() == Some(id));
        let card = matches.next().ok_or(Reason::Gpu(cards::Error::Missing))?;
        if matches.next().is_some() || self.cards.iter().filter(|c| c.ordinal == card.ordinal).count() != 1 {
            return Err(Reason::Gpu(cards::Error::Ambiguous));
        }
        card.nvml.map_err(Reason::Gpu)?;
        let Build::Cuda13(sm) = build else { return Err(Reason::CpuOnly) };
        let (major, minor) = card.compute.ok_or(Reason::UnknownCompute)?;
        if (major, minor) != (sm / 10, sm % 10) {
            return Err(Reason::WrongSm);
        }
        if self.driver.api.is_none_or(|api| api < 13_000) {
            return Err(Reason::DriverIncompatible);
        }
        if card.build != Some(CudaBuild::Cuda13) {
            return Err(Reason::WrongCudaBuild);
        }
        Ok(card)
    }
}

#[derive(Clone)]
enum Target<K> {
    Cpu,
    Inherited { id: K, ordinal: u32, visibility: Visibility, driver: Driver },
}

pub(crate) struct DeviceRow<K = cards::CardId> {
    pub(crate) kind: Device,
    pub(crate) label: Option<String>,
    pub(crate) total_bytes: Option<u64>,
    pub(crate) free_bytes: Option<u64>,
    pub(crate) reason: Option<Reason>,
    target: Result<Target<K>>,
}

impl<K> DeviceRow<K> {
    pub(crate) fn card_id(&self) -> Option<&K> {
        match &self.target {
            Ok(Target::Inherited { id, .. }) => Some(id),
            _ => None,
        }
    }
}

pub(crate) struct Snapshot<K = cards::CardId> {
    pub(crate) component_ids: Vec<&'static str>,
    pub(crate) devices: Vec<DeviceRow<K>>,
    pub(crate) cuda_error: Option<Reason>,
    pub(crate) reason: Option<Reason>,
    pub(crate) ready: bool,
    pub(crate) can_train: bool,
    pub(crate) can_compare: bool,
    pub(crate) can_render: bool,
    pub(crate) can_warm_start: bool,
    pub(crate) can_resume: bool,
    pub(crate) can_scale: bool,
    kit: Result<Kit>,
}

pub(crate) struct Selection<K = cards::CardId> {
    kit: Kit,
    target: Target<K>,
    tool: Tool,
}

pub(crate) struct Resolved {
    pub(crate) program: PathBuf,
    pub(crate) binary: Binary,
    pub(crate) device: Device,
    pub(crate) free_bytes: Option<u64>,
    model: PathBuf,
}

impl Resolved {
    pub(crate) fn base(&self) -> Base<'_> {
        Base::VoxrGgufWithVae(&self.model)
    }
}

impl Catalogue<'_> {
    fn snapshot<K: Eq + Clone>(&self, repo: &Path, models: &Path, scan: Result<Scan<K>>) -> Snapshot<K> {
        let kit = self.inspect(repo, models, false);
        let checked = kit.as_ref().map_err(|e| *e);
        let cpu = checked.and_then(|k| k.release.cpu_qualified.then_some(Target::Cpu).ok_or(Reason::CpuNotQualified));
        let mut devices = vec![DeviceRow {
            kind: Device::Cpu, label: None, total_bytes: None, free_bytes: None,
            reason: cpu.as_ref().err().copied(), target: cpu,
        }];
        let cuda_error = match scan {
            Err(reason) => Some(reason),
            Ok(scan) if scan.cards.is_empty() => Some(Reason::Gpu(cards::Error::NoDevice)),
            Ok(scan) => {
                for card in &scan.cards {
                    let target = checked.and_then(|k| {
                        card.nvml.map_err(Reason::Gpu)?;
                        let id = card.id.as_ref().ok_or(Reason::Gpu(cards::Error::UnknownIdentity))?;
                        scan.bind(id, k.build)?;
                        Ok(Target::Inherited { id: id.clone(), ordinal: card.ordinal,
                            visibility: scan.visibility.clone(), driver: scan.driver.clone() })
                    });
                    let reason = match &target {
                        Err(reason) => Some(*reason),
                        // Only the signed launcher binds a child CUDA mask for each physical card.
                        Ok(_) if card.ordinal != 0 && self.manifest.iter().any(|c| c.id == RUNNER) => Some(Reason::SelectorRequired),
                        Ok(_) if card.free.is_none() => Some(Reason::UnknownFreeMemory),
                        Ok(_) if card.free == Some(0) => Some(Reason::NoFreeMemory),
                        Ok(_) => None,
                    };
                    devices.push(DeviceRow {
                        kind: Device::Cuda, label: card.name.clone(), total_bytes: card.total,
                        free_bytes: card.free, reason, target,
                    });
                }
                None
            }
        };
        let reason = if checked.is_ok_and(|k| !k.release.can_train && !k.release.can_compare) {
            Some(Reason::UnsupportedOperation)
        } else if devices.iter().any(|d| d.reason.is_none()) {
            None
        } else {
            checked.err().or(cuda_error).or_else(|| devices.iter().find(|d| d.kind == Device::Cuda)?.reason)
                .or(devices[0].reason)
        };
        let ready = reason.is_none();
        let can_train = ready && checked.is_ok_and(|k| k.release.can_train);
        Snapshot {
            component_ids: self.component_ids(), devices, cuda_error, reason, ready, can_train,
            can_compare: ready && checked.is_ok_and(|k| k.release.can_compare),
            can_warm_start: can_train && checked.is_ok_and(|k| k.release.can_warm_start),
            can_render: false, can_resume: false, can_scale: false, kit,
        }
    }
}

impl<K: Clone> Snapshot<K> {
    pub(crate) fn select(&self, row: &DeviceRow<K>, tool: Tool) -> Result<Selection<K>> {
        if !self.devices.iter().any(|d| std::ptr::eq(d, row)) {
            return Err(Reason::ProfileChanged);
        }
        if let Some(reason) = row.reason {
            return Err(reason);
        }
        match tool {
            Tool::VoxcpmFinetune if !self.can_train => return Err(Reason::UnsupportedOperation),
            Tool::VoxcpmClone if !self.can_compare => return Err(Reason::UnsupportedOperation),
            _ => (),
        }
        Ok(Selection { kit: self.kit.clone()?, target: row.target.clone()?, tool })
    }
}

impl<K: Eq> Selection<K> {
    fn verify(
        &self, catalogue: &Catalogue<'_>, repo: &Path, models: &Path,
        inventory: impl FnOnce() -> Result<Scan<K>>,
        free_memory: impl FnOnce(&K) -> std::result::Result<u64, cards::Error>,
    ) -> Result<Resolved> {
        let kit = catalogue.inspect(repo, models, true)?;
        if kit != self.kit {
            return Err(Reason::ProfileChanged);
        }
        let (device, free_bytes) = match &self.target {
            Target::Cpu => (Device::Cpu, None),
            Target::Inherited { id, ordinal, visibility, driver } => {
                let scan = inventory()?;
                let card = scan.bind(id, kit.build)?;
                if card.ordinal != *ordinal {
                    return Err(Reason::SelectorRequired);
                }
                if *visibility != scan.visibility {
                    return Err(Reason::VisibilityChanged);
                }
                if *driver != scan.driver {
                    return Err(Reason::DriverChanged);
                }
                let free = free_memory(id).map_err(Reason::Gpu)?;
                if free == 0 {
                    return Err(Reason::NoFreeMemory);
                }
                (Device::Cuda, Some(free))
            }
        };
        let path = |role| kit.files.iter().find(|f| f.role == role).map(|f| f.path.clone()).ok_or(Reason::Missing(role));
        let program = path(match self.tool {
            Tool::VoxcpmFinetune => Role::Finetune,
            Tool::VoxcpmClone => Role::Clone,
        })?;
        let binary = match kit.build {
            Build::Cpu => Binary::CpuOnly,
            Build::Cuda13(_) => Binary::CudaEnabled,
        };
        Ok(Resolved { program, binary, device, free_bytes, model: path(Role::ModelWithVae)? })
    }
}

pub(crate) fn snapshot(repo: &Path, models: &Path, release: Option<&Release>) -> Snapshot {
    let manifest = speech_setup::manifest();
    let catalogue = Catalogue::applied(&manifest, release);
    catalogue.snapshot(repo, models, Scan::current())
}

impl Selection {
    pub(crate) fn recheck(&self, repo: &Path, models: &Path, release: Option<&Release>) -> Result<Resolved> {
        let manifest = speech_setup::manifest();
        let catalogue = Catalogue::applied(&manifest, release);
        self.verify(&catalogue, repo, models, Scan::current, cards::free_memory)
    }
}

#[cfg(test)]
mod tests;
