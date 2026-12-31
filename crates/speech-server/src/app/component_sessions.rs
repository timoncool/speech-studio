use crate::components::amphion;
use crate::components::packages::compatible;
use crate::{components::packages::{Selection, Snapshot as PackageSnapshot}, model_storage, setup::DlError};
use anyhow::{ensure, Context, Result};
use serde::{Deserialize, Serialize};
use speech_setup::package_catalogue::{Extract, Kind};
use std::collections::{BTreeMap as Map, BTreeSet as Set};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use tokio::sync::OwnedRwLockReadGuard;
#[cfg(test)]
pub(crate) use super::downloads::packages::rows as package_rows;

#[cfg(test)]
mod tests;
#[cfg(test)]
mod upgrade_tests;
#[cfg(test)]
mod qwen_tests;
#[cfg(all(test, target_arch = "x86_64", any(windows, target_os = "linux")))]
mod compatible_tests;
#[cfg(all(test, windows, target_arch = "x86_64", target_env = "msvc"))]
mod trainer_tests;
#[cfg(test)]
mod device_flow_tests;
pub(crate) mod devices;
mod gemma_pair;
mod reuse;
mod separation;
#[cfg(all(test, target_arch = "x86_64", any(windows, target_os = "linux")))]
#[path = "../engines/separation_target/managed_tests.rs"]
mod managed_tests;

#[derive(Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Debug)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Action { Install, Update, Select, Hold, Unhold, Repair, Rollback }

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct Request {
    pub unit_id: String,
    pub release_id: String,
    pub variant: String,
    pub digest: [u8; 32],
    pub action: Action,
    pub offline: bool,
}

#[derive(Clone, Serialize, Deserialize, PartialEq, Eq)]
struct Member {
    path: String,
    bytes: u64,
    sha256: String,
}

#[derive(Clone, Serialize, Deserialize, PartialEq, Eq)]
struct Receipt {
    unit: String,
    // The slot is derived from the validated interface, never taken from a client.
    // Older receipts keep exactly their original on-disk representation.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    binding: Option<compatible::Binding>,
    release: String,
    variant: String,
    key: String,
    units: Map<String, String>,
    files: Vec<Member>,
    restart: bool,
}

fn hash(value: impl Serialize) -> Result<String> {
    Ok(blake3::hash(&serde_json::to_vec(&value)?).to_hex().to_string())
}

#[path = "../components/families/audio/tinyasr.rs"]
pub(crate) mod tinyasr;

impl Receipt {
    fn is_audio_server(&self, build: acpp_server::asset::Build) -> bool {
        self.binding.as_ref().is_some_and(|b| b.slot == crate::engines::acpp::server_unit(build)
            && b.logical.starts_with("tools/") && self.variant.starts_with("bundle-"))
    }

    fn slot(&self) -> &String {
        self.binding.as_ref().map_or(&self.unit, |b| &b.slot)
    }

    fn resolve(snapshot: &PackageSnapshot, unit: &str, release: &str, variant: &str) -> Result<(Self, Selection)> {
        if tinyasr::is_pack(unit) {
            tinyasr::validate_declaration(Self::declaration(snapshot, unit, release).context("missing_release")?)?;
        }
        let backend = if cfg!(test) && unit == amphion::UNIT {
            acpp_server::asset::Build::Cuda13
        } else if unit == speech_setup::voxcpm_runner::RUNNER {
            acpp_server::asset::Build::Cuda13
        } else if variant.starts_with("bundle-") {
            compatible::backend(variant)?
        } else if unit == "fish-audio" && variant == "q8_0" {
            let gpu = speech_setup::build::build_for("gpu").map_err(anyhow::Error::msg)?;
            ensure!(matches!(gpu, acpp_server::asset::Build::Cuda12 | acpp_server::asset::Build::Cuda13), "backend_unavailable");
            gpu
        } else if unit == "voxcpm2" && variant == "q8_0" {
            acpp_server::asset::Build::for_this_mac().unwrap_or(acpp_server::asset::Build::Cpu)
        } else if unit.starts_with("qwen3-tts") && matches!(variant, "codec" | "q4_k_m" | "q8_0") {
            // The shared codec is a CPU inventory slot (Metal on macOS),
            // independent of the accelerator that will execute inference.
            if cfg!(target_os = "macos") { acpp_server::asset::Build::Metal } else { acpp_server::asset::Build::Cpu }
        } else if tinyasr::is_pack(unit) || matches!(variant, "cpu" | "q8_0" | "portable-q8_0") {
            acpp_server::asset::Build::Cpu
        } else {
            speech_setup::build::build()
        };
        let selection = snapshot.resolve(backend, &[unit.into()],
            &Map::from([(unit.into(), release.into())]), Map::from([(unit.into(), variant.into())]))?;
        Self::from_selection(unit, release, variant, backend, selection)
    }

    fn declaration<'a>(snapshot: &'a PackageSnapshot, unit: &str, release: &str)
        -> Option<&'a speech_setup::package_catalogue::Release>
    {
        snapshot.units()?.iter().find(|u| u.unit_id == unit)?
            .releases.iter().find(|r| r.release_id == release)
    }

    fn archived(&self, snapshot: &PackageSnapshot, root: &Path)
        -> Result<(Selection, speech_setup::package_catalogue::Unit)>
    {
        ensure!(tinyasr::is_pack(&self.unit) && self.key.len() == 64
            && self.key.bytes().all(|b| b.is_ascii_hexdigit()), "invalid_receipt");
        let path = checked(root, &format!("{BASE}/{}/catalogue.snapshot", self.key))?;
        let (selection, unit) = snapshot.tinyasr_archived(&path, &self.unit, &self.release)?;
        let (expected, selection) = Self::from_selection(&self.unit, &self.release, &self.variant,
            acpp_server::asset::Build::Cpu, selection)?;
        ensure!(*self == expected, "generation_changed");
        Ok((selection, unit))
    }

    fn from_selection(unit: &str, release: &str, variant: &str, backend: acpp_server::asset::Build,
        selection: Selection) -> Result<(Self, Selection)>
    {
        let mut units = Map::new();
        let mut restart = false;
        for (choice, build) in selection.choices().iter().zip(selection.builds()) {
            // Trainers bind their credentialed service during startup, after pending installs.
            restart |= matches!(choice.kind, Kind::Runtime | Kind::Trainer);
            let mut pins = Vec::new();
            for role in &build.roles {
                let mut file = selection.files().iter().find(|f| f.file_id == role.file_id).context("missing_pin")?.clone();
                file.url.clear();
                file.mirrors.clear();
                pins.push(file);
            }
            // Qwen's accelerator builds depend on the SAME base archive. Device
            // eligibility was checked by resolve above; it does not change the
            // identity of a byte-identical shared library. Keep all roles, ABI,
            // dependency pins, release and target platform in that identity.
            let base;
            let identity_build = if choice.unit_id == "qwen3-tts-engine" && build.variant.starts_with("bundle-") {
                base = speech_setup::package_catalogue::Build {
                    variant: "bundle-cpu".into(), backend: "cpu".into(),
                    requirements: Default::default(), ..build.clone()
                };
                &base
            } else { build };
            let identity = hash((&choice.unit_id, &choice.release_id, choice.kind, &choice.family,
                &choice.protocol, &choice.abi, identity_build, pins))?;
            units.insert(choice.unit_id.clone(), identity);
        }
        let mut files = Vec::new();
        for file in selection.files() {
            if file.extract == Extract::None {
                files.push(Member { path: file.root.destination(&file.path), bytes: file.bytes, sha256: file.sha256.clone() });
            } else {
                ensure!(!file.contents.is_empty(), "missing_members");
                for member in &file.contents {
                    files.push(Member { path: file.root.destination(&file.member_path(member)),
                        bytes: member.bytes, sha256: member.sha256.clone() });
                }
            }
        }
        let root = selection.choices().iter().find(|c| c.unit_id == unit).context("missing_unit")?;
        let binding = compatible::binding(root, backend);
        if let Some(b) = &binding {
            ensure!(files.iter().any(|f| f.path == b.member), "missing_entrypoint");
        }
        // Native server libraries live in the isolated child process and in a
        // per-generation directory. Only in-process DLLs require restarting Speech.
        restart |= binding.is_none() && (units.contains_key("qwen3-tts-engine")
            || files.iter().any(|f| f.path.to_ascii_lowercase().ends_with(".dll")));
        // Distinct top-level requests still have distinct receipts.
        let key = if unit == "qwen3-tts-engine" && variant != "bundle-cpu" {
            hash((unit, &units, variant))?
        } else { hash((unit, &units))? };
        let receipt = Self { unit: unit.into(), binding, release: release.into(), variant: variant.into(), key, units, files, restart };
        if receipt.units.keys().any(|id| id.starts_with("qwen3-tts")) {
            let mut projected = Set::new();
            for member in &receipt.files {
                ensure!(projected.insert(receipt.destination(member).to_ascii_lowercase()), "destination_conflict");
            }
        }
        tinyasr::validate(&receipt, &selection)?;
        Ok((receipt, selection))
    }

    fn isolated_voice(&self) -> bool {
        self.variant == "q8_0" && self.files.len() == 1 && self.units.len() == 1 && self.units.contains_key(&self.unit)
            && matches!(self.unit.as_str(), "voxcpm2" | "fish-audio")
    }

    fn repairable_module(&self) -> bool {
        use speech_setup::voxcpm_runner::{MODEL_ID, RUNNER};
        self.binding.is_some() || self.isolated_voice() || matches!(self.unit.as_str(), RUNNER | MODEL_ID)
            || self.units.contains_key("qwen3-tts-engine") || tinyasr::is_pack(&self.unit)
    }

    fn shares_members(&self) -> bool {
        self.unit == amphion::UNIT
    }

    fn binds_digest(&self) -> bool {
        self.shares_members() || tinyasr::is_pack(&self.unit)
    }

    fn model_path<'a>(&self, member: &'a Member) -> std::borrow::Cow<'a, str> {
        use std::borrow::Cow;
        let path = member.path.as_str();
        if let Some((id, rest)) = path.strip_prefix("models/modules/").and_then(|s| s.split_once('/')) {
            if self.isolated_voice() && id == self.unit {
                if let Some((release, name)) = rest.split_once('/') {
                    let pin = if id == "voxcpm2" { &speech_setup::VOXCPM2_FILE } else { &speech_setup::FISH_AUDIO_FILE };
                    if release == self.release && pin.dest_rel.strip_prefix("models/") == Some(name) {
                        return Cow::Borrowed(pin.dest_rel);
                    }
                }
            }
            if id.starts_with("qwen3-tts") && self.units.contains_key(id) {
                if let Some((_, name)) = rest.split_once('/') {
                    if name.starts_with("qwen3-tts/") {
                        return Cow::Owned(format!("models/{name}"));
                    }
                }
            }
        }
        Cow::Borrowed(path)
    }

    fn destination(&self, member: &Member) -> String {
        // Qwen opens CUDA beside the library. Keep the two transport names
        // distinct; only project the matching module inside its own generation.
        if let Some(path) = crate::components::qwen_flat_module(&self.unit, &member.path) {
            return format!("{}/{}", self.key, path);
        }
        if self.unit == amphion::UNIT {
            // Keep the descriptor's relative layout; an existing member must match before reuse.
            format!("{}/{}", amphion::UNIT, member.path)
        } else {
            format!("{}/{}", self.key, self.model_path(member))
        }
    }

    fn member_path(&self, root: &Path, member: &Member) -> Result<PathBuf> {
        checked(root, &format!("{BASE}/{}", self.destination(member)))
    }

    fn validate(&self, snapshot: &Snapshot) -> Result<()> {
        self.validated_selection(snapshot).map(drop)
    }

    fn validated_selection(&self, snapshot: &Snapshot) -> Result<(Selection, bool)> {
        if tinyasr::is_pack(&self.unit) && Self::declaration(snapshot, &self.unit, &self.release).is_none() {
            return Ok((self.archived(snapshot, &snapshot.root)?.0, true));
        }
        let (now, selection) = Self::resolve(snapshot, &self.unit, &self.release, &self.variant)?;
        if tinyasr::is_pack(&self.unit) && self.key != now.key && self.files == now.files {
            return Ok((self.archived(snapshot, &snapshot.root)?.0, true));
        }
        ensure!(*self == now, "generation_changed");
        Ok((selection, false))
    }

    fn conflicts(&self, other: &Self) -> bool {
        (self.slot() == other.slot() && self.key != other.key)
            || self.units.iter().any(|(id, key)| other.units.get(id).is_some_and(|old| old != key))
    }
}

#[derive(Default, Clone, Serialize, Deserialize)]
struct Index {
    #[serde(default, skip_serializing_if = "Map::is_empty")]
    profiles: Map<String, String>,
    #[serde(default, skip_serializing_if = "Map::is_empty")]
    devices: Map<String, devices::Intent>,
    installed: Map<String, Receipt>,
    selected: Map<String, String>,
    previous: Map<String, String>,
    pending: Map<String, String>,
    #[serde(default, skip_serializing_if = "Map::is_empty")]
    tinyasr_pending: Map<String, [u8; 32]>,
    held: Set<String>,
    revisions: Map<String, u64>,
}

impl Index {
    // A transport file_id change can create another receipt for the same revision.
    // Rows and requests must agree on which generation represents that revision.
    fn tinyasr_generations(&self) -> Map<(&str, &str, &str), &Receipt> {
        let mut generations = Map::new();
        for key in self.selected.values().chain(self.previous.values())
            .chain(self.pending.values()).chain(self.installed.keys())
        {
            let Some(receipt) = self.installed.get(key) else { continue };
            if receipt.key == *key && tinyasr::is_pack(&receipt.unit) {
                generations.entry((receipt.unit.as_str(), receipt.release.as_str(), receipt.variant.as_str()))
                    .or_insert(receipt);
            }
        }
        generations
    }
}

#[derive(Serialize)]
pub(crate) struct Status {
    available: String,
    pub(crate) verified: bool,
    damaged: bool,
    pub(crate) selected: Option<String>,
    previous: Option<String>,
    pending: Option<String>,
    held: bool,
    in_use: Vec<String>,
    #[serde(skip)]
    pub(crate) profile_busy: bool,
    restart_required: bool,
}

#[derive(Clone, Serialize, Deserialize)]
struct Intent {
    request: Request,
    revision: u64,
    key: String,
}

pub(crate) struct Plan {
    owner: Arc<Sessions>,
    intent: Intent,
    receipt: Receipt,
    selection: Selection,
}

#[derive(Default)]
struct Live {
    devices: devices::Registry,
    index: Index,
    bytes: Option<Vec<u8>>,
    users: Map<String, usize>,
    // Out-of-process, replaceable generations protect their files but don't
    // require restarting the app or block selecting another generation.
    children: Map<String, usize>,
    repairing: Set<String>,
    resident: Set<String>,
    resident_permit: Option<OwnedRwLockReadGuard<()>>,
    removing: Vec<Vec<String>>,
}

impl Live {
    fn retain_resident(&mut self, generation: &str, permit: OwnedRwLockReadGuard<()>) {
        self.resident.insert(generation.to_owned());
        self.resident_permit = Some(permit);
    }
}

pub(crate) struct Sessions {
    root: PathBuf,
    models: PathBuf,
    live: Arc<Mutex<Result<Live, String>>>,
    #[cfg(test)]
    fixture: Mutex<Option<Snapshot>>,
}

// A single catalogue cannot contain two pins for the same destination. Only
// the listing joins releases; resolution still uses one signed document.
#[derive(Clone)]
pub(crate) struct Snapshot {
    current: PackageSnapshot,
    root: PathBuf,
    live: Option<Arc<Mutex<Result<Live, String>>>>,
    listing: Arc<std::sync::OnceLock<Option<Vec<speech_setup::package_catalogue::Unit>>>>,
}

impl std::ops::Deref for Snapshot {
    type Target = PackageSnapshot;
    fn deref(&self) -> &PackageSnapshot { &self.current }
}

#[cfg(test)]
impl From<PackageSnapshot> for Snapshot {
    fn from(current: PackageSnapshot) -> Self {
        Self { current, root: PathBuf::new(), live: None, listing: Default::default() }
    }
}

impl Snapshot {
    #[cfg(test)]
    fn fixture(doc: speech_setup::package_catalogue::Catalogue) -> Self {
        PackageSnapshot::fixture(doc).into()
    }

    pub(crate) fn units(&self) -> Option<&[speech_setup::package_catalogue::Unit]> {
        let units = self.current.units();
        self.listing.get_or_init(|| {
            let result = self.with_installed(units);
            match result {
                Ok(listing) => listing,
                Err(error) => {
                    tracing::error!("TinyASR installed releases: {error}");
                    None
                }
            }
        }).as_deref().or(units)
    }

    fn with_installed(&self, units: Option<&[speech_setup::package_catalogue::Unit]>)
        -> Result<Option<Vec<speech_setup::package_catalogue::Unit>>>
    {
        let installed = {
            let Some(state) = &self.live else { return Ok(None) };
            let guard = state.lock().map_err(|_| anyhow::anyhow!("session_poisoned"))?;
            let live = guard.as_ref().map_err(|_| anyhow::anyhow!("generation_index_invalid"))?;
            live.index.tinyasr_generations().into_values()
                .filter(|r| Receipt::declaration(&self.current, &r.unit, &r.release).is_none())
                .cloned().collect::<Vec<_>>()
        };
        if installed.is_empty() { return Ok(None); }
        let mut listing: Vec<speech_setup::package_catalogue::Unit> = match units {
            Some(units) => serde_json::from_value(serde_json::to_value(units)?)?,
            None => Vec::new(),
        };
        for receipt in installed {
            match receipt.archived(&self.current, &self.root) {
                Ok((_, archived)) => {
                    if let Some(unit) = listing.iter_mut().find(|u| u.unit_id == receipt.unit) {
                        ensure!(unit.family == archived.family && unit.kind == archived.kind, "invalid_unit");
                        unit.releases.extend(archived.releases);
                    } else {
                        listing.push(archived);
                    }
                }
                Err(error) => tracing::error!("TinyASR release verification: {error}"),
            }
        }
        Ok(Some(listing))
    }
}

fn checked(root: &Path, relative: &str) -> Result<PathBuf> {
    let path = root.join(relative);
    for ancestor in path.ancestors().take_while(|p| *p != root && *p != root.join("models")) {
        match std::fs::symlink_metadata(ancestor) {
            Ok(meta) => ensure!(!model_storage::linked(&meta), "unsafe_generation"),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => (),
            Err(e) => return Err(e.into()),
        }
    }
    Ok(path)
}

const BASE: &str = "models/.speech-generations";

impl Sessions {
    pub(super) fn diagnostics(&self) -> serde_json::Value {
        use serde_json::json;
        let result = (|| -> Result<_> {
            let _permit = self.permit()?;
            let (index, running, resident) = self.access(|live| {
                let running = live.users.keys().chain(&live.resident).chain(live.children.keys()).cloned().collect::<Set<_>>();
                Ok((live.index.clone(), running, live.resident.clone()))
            })?;
            for (unit, key) in index.selected.iter().chain(&index.pending).chain(&index.previous) {
                ensure!(index.installed.get(key).is_some_and(|r| r.slot() == unit), "invalid_index");
            }
            let snapshot = self.catalogue();
            let mut generations = Vec::new();
            for (key, receipt) in &index.installed {
                // Only catalogue-bound identifiers may leave the local index. Do not hash
                // gigabytes of weights just to collect a report.
                ensure!(key == &receipt.key, "invalid_index");
                receipt.validate(&snapshot).map_err(|_| anyhow::anyhow!("incompatible"))?;
                let path = checked(&self.root, &format!("{BASE}/{key}/receipt.json"))?;
                ensure!(std::fs::read(path)? == serde_json::to_vec(receipt)?, "invalid_receipt");
                let unit = receipt.slot();
                let pending = index.pending.get(unit) == Some(key);
                let restart = pending && (receipt.restart || resident.iter().any(|old|
                    index.installed.get(old).is_some_and(|r| receipt.conflicts(r))));
                generations.push(json!({
                    "unit": receipt.unit, "release": receipt.release, "variant": receipt.variant,
                    "installed": true, "selected": index.selected.get(unit) == Some(key),
                    "running": running.contains(key), "held": index.held.contains(unit),
                    "busy": running.iter().any(|old| index.installed.get(old).is_some_and(|r| r.slot() == unit || r.units.contains_key(unit))),
                    "pending": pending, "restartRequired": restart,
                    "action": if restart { "restart" } else if pending { "wait" } else { "none" }
                }));
            }
            Ok(json!({"generations": generations}))
        })();
        match result {
            Ok(data) => data,
            Err(e) => match e.to_string().as_str() {
                "busy" => json!({"reason":"busy","stage":"storage","action":"wait"}),
                "incompatible" => json!({"reason":"incompatible","stage":"resolve","action":"check_catalogue"}),
                _ => json!({"reason":"invalid_record","stage":"receipt","action":"verify_installation"}),
            }
        }
    }

    pub(crate) fn open(root: &Path) -> Arc<Self> {
        Self::open_in(root, super::models_root(root))
    }

    fn open_in(root: &Path, models: PathBuf) -> Arc<Self> {
        let read = || -> Result<Live> {
            let path = checked(root, &format!("{BASE}/index.json"))?;
            match std::fs::read(path) {
                Ok(bytes) => Ok(Live { index: serde_json::from_slice(&bytes)?, bytes: Some(bytes), ..Live::default() }),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Live::default()),
                Err(e) => Err(e.into()),
            }
        };
        Arc::new(Self { root: root.into(), models, live: Arc::new(Mutex::new(read().map_err(|e| e.to_string()))),
            #[cfg(test)] fixture: Mutex::new(None) })
    }

    #[cfg(test)]
    pub(crate) fn set_fixture(&self, snapshot: impl Into<Snapshot>) {
        *self.fixture.lock().unwrap() = Some(snapshot.into());
    }

    pub(crate) fn catalogue(&self) -> Snapshot {
        Snapshot { current: self.snapshot(), root: self.root.clone(), live: Some(self.live.clone()),
            listing: Default::default() }
    }

    fn snapshot(&self) -> PackageSnapshot {
        #[cfg(test)]
        if let Some(doc) = self.fixture.lock().unwrap().as_ref() { return doc.current.clone(); }
        PackageSnapshot::current()
    }

    fn access<T>(&self, work: impl FnOnce(&mut Live) -> Result<T>) -> Result<T> {
        let mut lock = self.live.lock().map_err(|_| anyhow::anyhow!("session_poisoned"))?;
        work(lock.as_mut().map_err(|_| anyhow::anyhow!("generation_index_invalid"))?)
    }

    fn permit(&self) -> Result<OwnedRwLockReadGuard<()>> {
        model_storage::writer(&self.root).map_err(|_| anyhow::anyhow!("busy"))
    }

    fn verify(&self, receipt: &Receipt) -> Result<()> {
        self.verify_members(receipt, false)
    }

    fn verify_members(&self, receipt: &Receipt, polling: bool) -> Result<()> {
        receipt.validate(&self.catalogue())?;
        let dir = format!("{BASE}/{}", receipt.key);
        let bytes = std::fs::read(checked(&self.root, &format!("{dir}/receipt.json"))?)?;
        ensure!(bytes == serde_json::to_vec(receipt)?, "receipt_mismatch");
        for file in &receipt.files {
            let path = receipt.member_path(&self.root, file)?;
            if polling {
                let meta = std::fs::metadata(&path)?;
                ensure!(meta.is_file() && meta.len() == file.bytes &&
                    speech_setup::generation_intact(&path, &file.sha256)
                        .map_err(|_| anyhow::anyhow!("verification_failed"))?, "pin_mismatch");
            } else {
                verify_file(&path, file)?;
            }
            #[cfg(unix)]
            if receipt.program() == Some(file.path.as_str()) {
                use std::os::unix::fs::PermissionsExt;
                ensure!(std::fs::metadata(&path)?.permissions().mode() & 0o100 != 0, "program_not_executable");
            }
        }
        if receipt.unit == amphion::UNIT {
            let descriptor = receipt.files.iter().find(|f| f.path == amphion::DESCRIPTOR).context("amphion_layout")?;
            amphion::verify_descriptor(&receipt.release, &receipt.member_path(&self.root, descriptor)?)?;
        }
        Ok(())
    }

    fn verify_candidate(&self, receipt: &Receipt, digest: Option<[u8; 32]>) -> Result<()> {
        if let Some(expected) = digest {
            ensure!(self.catalogue().digest() == expected, "digest_changed");
        }
        self.verify(receipt)?;
        if let Some(expected) = digest {
            ensure!(self.catalogue().digest() == expected, "digest_changed");
        }
        Ok(())
    }

    pub(crate) fn prepare(self: &Arc<Self>, request: Request) -> Result<Plan> {
        let snapshot = self.catalogue();
        ensure!(snapshot.digest() == request.digest, "digest_changed");
        let id = &request.unit_id;
        let historical = tinyasr::is_pack(id)
            && Receipt::declaration(&snapshot, id, &request.release_id).is_none();
        let exact = matches!(request.action, Action::Rollback | Action::Hold | Action::Unhold);
        // Package rows use Install to inspect a coordinate. A renamed file_id
        // does not change the selected coordinate; Update targets the new pin.
        let installed = if tinyasr::is_pack(id) && (historical || request.action != Action::Update) {
            self.access(|live| {
                let index = &live.index;
                if exact {
                    let key = if request.action == Action::Rollback {
                        index.previous.get(id).context("rollback_unavailable")?
                    } else {
                        index.selected.get(id).context("not_selected")?
                    };
                    let receipt = index.installed.get(key).context("missing_receipt")?;
                    ensure!(receipt.key == *key && receipt.unit == *id && receipt.release == request.release_id
                        && receipt.variant == request.variant, "selection_changed");
                    return Ok(Some(receipt.clone()));
                }
                let generations = index.tinyasr_generations();
                let receipt = generations
                    .get(&(id.as_str(), request.release_id.as_str(), request.variant.as_str()))
                    .copied();
                ensure!(!historical || receipt.is_some(), "missing_release");
                Ok(receipt.filter(|r| historical || index.selected.get(id) == Some(&r.key)
                    || index.previous.get(id) == Some(&r.key)).cloned())
            })?
        } else { None };
        let (receipt, selection) = if let Some(receipt) = installed {
            let (selection, _) = receipt.validated_selection(&snapshot)?;
            (receipt, selection)
        } else {
            Receipt::resolve(&snapshot, id, &request.release_id, &request.variant)?
        };
        if receipt.units.contains_key("drama-engine") {
            let gpu = speech_sys::hw::gpu_report();
            ensure!(matches!(gpu.compute.as_deref(),
                Some("7.5" | "8.0" | "8.6" | "8.9" | "9.0" | "10.0" | "12.0")), "drama_device");
            if let Some(reason) = crate::engines::models::drama_unavailable(&self.models) {
                anyhow::bail!("{reason}");
            }
        }
        let revision = self.access(|live| {
            let id = receipt.slot();
            if request.action == Action::Rollback {
                ensure!(live.index.previous.get(id) == Some(&receipt.key), "rollback_unavailable");
            }
            Ok(live.index.revisions.get(id).copied().unwrap_or_default())
        })?;
        let intent = Intent { request, revision, key: receipt.key.clone() };
        Ok(Plan { owner: self.clone(), intent, receipt, selection })
    }

    fn publish(&self, live: &mut Live, index: Index) -> Result<()> {
        self.publish_bound(live, index, None)
    }

    fn publish_bound(&self, live: &mut Live, index: Index, digest: Option<[u8; 32]>) -> Result<()> {
        let bytes = serde_json::to_vec(&index)?;
        if live.bytes.as_ref() != Some(&bytes) {
            speech_setup::MoveWriter::publish_generation(&self.root, &self.models,
                live.bytes.as_deref(), &bytes, &[], &[], || {
                    if digest.is_some_and(|expected| self.catalogue().digest() != expected) {
                        return Err(std::io::Error::other("digest_changed"));
                    }
                    Ok(())
                })?;
            live.bytes = Some(bytes);
            live.index = index;
        }
        Ok(())
    }

    fn apply(&self, receipt: &Receipt, intent: Option<&Intent>, startup: bool) -> Result<()> {
        self.apply_bound(receipt, intent, startup, None)
    }

    fn apply_bound(&self, receipt: &Receipt, intent: Option<&Intent>, startup: bool,
        profile: Option<&crate::engines::profiles::packages::Binding>) -> Result<()> {
        let _permit = self.permit()?;
        let digest = if receipt.binds_digest() {
            Some(match intent {
                Some(intent) => intent.request.digest,
                None => self.access(|live| live.index.tinyasr_pending.get(&receipt.unit).copied().context("digest_changed"))?,
            })
        } else { None };
        self.verify_candidate(receipt, digest)?;
        self.access(|live| {
            let mut index = live.index.clone();
            let id = receipt.slot();
            let key = &receipt.key;
            let mut proposal = None;
            ensure!(index.installed.get(key) == Some(receipt), "not_installed");
            ensure!(!live.removing.iter().flatten().any(|u| receipt.units.contains_key(u)), "busy");
            if let Some(intent) = intent {
                let action = intent.request.action;
                if let Some(binding) = profile {
                    ensure!(binding.inventory.as_ref().is_none_or(|inventory|
                        Arc::ptr_eq(inventory, &crate::engines::hw::local_inventory())), "selection_changed");
                    ensure!(action == Action::Select && self.catalogue().digest() == intent.request.digest, "digest_changed");
                    ensure!(index.revisions.get(id).copied().unwrap_or_default() == intent.revision, "selection_changed");
                    ensure!(!index.pending.contains_key(id), "busy");
                    if let Some(plan_id) = binding.plan_id {
                        let requested = live.devices.proposals.get(&binding.route_id);
                        let plan = requested.or_else(|| live.devices.plans.get(&binding.route_id))
                            .context("selection_changed")?;
                        plan.check_profile(live, &self.models, intent.request.digest, plan_id, &binding.profile)?;
                        ensure!(plan.generation == *key && plan.request.unit == *id, "generation_changed");
                        proposal = requested.cloned();
                        if let Some(plan) = &mut proposal {
                            plan.stage_intent(&mut index)?;
                        }
                    }
                    if proposal.is_none() && index.selected.get(id) == Some(key)
                        && index.profiles.get(&binding.route_id) == Some(key) {
                        return Ok(());
                    }
                    ensure!(!index.held.contains(id) || index.selected.get(id) == Some(key), "held");
                }
                if action == Action::Install || action == Action::Repair { return Ok(()); }
                let revision = index.revisions.entry(id.clone()).or_default();
                if *revision != intent.revision {
                    ensure!(index.pending.get(id).or(index.selected.get(id)) == Some(key)
                        && !matches!(action, Action::Hold | Action::Unhold), "selection_changed");
                    return Ok(());
                }
                if matches!(action, Action::Hold | Action::Unhold) {
                    ensure!(index.selected.get(id) == Some(key), "selection_changed");
                    if action == Action::Hold { index.held.insert(id.clone()); } else { index.held.remove(id); }
                    index.pending.remove(id);
                    index.tinyasr_pending.remove(id);
                    *revision += 1;
                    return self.publish_bound(live, index, digest);
                }
                ensure!(action != Action::Update || !index.held.contains(id), "held");
                if index.pending.get(id) != Some(key) { *revision += 1; }
            } else if index.pending.get(id) != Some(key) {
                return Ok(());
            }
            let conflict = index.selected.iter().any(|(other, old)| other != id
                && index.installed.get(old).is_none_or(|r| receipt.conflicts(r)));
            ensure!(!conflict, "dependency_busy");
            let busy = live.users.keys().chain(&live.resident).any(|old|
                index.installed.get(old).is_none_or(|r| receipt.conflicts(r)));
            if let Some(binding) = profile {
                ensure!(!busy && (!receipt.restart || index.selected.get(id) == Some(key)), "busy");
                index.profiles.insert(binding.route_id.clone(), key.clone());
            }
            if index.selected.get(id) != Some(key) && (busy || (receipt.restart && !startup)) {
                index.pending.insert(id.clone(), key.clone());
                if let Some(expected) = digest { index.tinyasr_pending.insert(id.clone(), expected); }
            } else {
                index.pending.remove(id);
                index.tinyasr_pending.remove(id);
                if index.selected.get(id) != Some(key) {
                    if let Some(old) = index.selected.insert(id.clone(), key.clone()) {
                        index.previous.insert(id.clone(), old);
                    }
                }
            }
            self.publish_bound(live, index, digest)?;
            if let Some(plan) = proposal {
                let route = &plan.request.route_id;
                live.devices.proposals.remove(route);
                live.devices.plans.insert(route.clone(), plan);
            }
            Ok(())
        })
    }

    pub(super) fn drain(&self, startup: bool) -> Result<()> {
        let pending = self.access(|live| live.index.pending.values().map(|key|
            live.index.installed.get(key).cloned().context("missing_receipt")).collect::<Result<Vec<_>>>())?;
        for receipt in pending {
            if startup || !receipt.restart { self.apply(&receipt, None, startup)?; }
        }
        Ok(())
    }

    pub(crate) fn check_move(&self) -> Result<()> {
        self.access(|live| {
            ensure!(live.index.pending.is_empty() && live.removing.is_empty(), "busy");
            Ok(())
        })
    }

    pub(crate) fn pin(self: &Arc<Self>) -> Result<JobSnapshot> {
        self.pin_with(self.permit()?)
    }

    pub(crate) fn pin_live(root: &Path, models: &Path) -> Result<JobSnapshot> {
        let permit = model_storage::writer(root).map_err(|_| anyhow::anyhow!("busy"))?;
        let sessions = model_storage::sessions(root);
        ensure!(sessions.models == models, "busy");
        sessions.pin_with(permit)
    }

    fn pin_with(self: &Arc<Self>, permit: OwnedRwLockReadGuard<()>) -> Result<JobSnapshot> {
        self.restore_device_plans()?;
        let (selected, devices) = self.access(|live| {
            ensure!(live.removing.is_empty() && live.repairing.is_empty(), "busy");
            let selected = live.index.selected.iter().map(|(unit, key)| {
                let receipt = live.index.installed.get(key).context("missing_receipt")?;
                ensure!(receipt.slot() == unit && receipt.key == *key, "invalid_receipt");
                Ok((unit.clone(), receipt.clone()))
            }).collect::<Result<Map<_, _>>>()?;
            Ok((selected, live.devices.plans.clone()))
        })?;
        Ok(JobSnapshot(Arc::new(Pinned { owner: self.clone(), selected, devices, _permit: permit, leases: Mutex::default() })))
    }
}

fn verify_file(path: &Path, member: &Member) -> Result<()> {
    let meta = std::fs::metadata(path)?;
    ensure!(meta.is_file() && meta.len() == member.bytes &&
        speech_setup::sha256_file(path, &|| false)?.as_ref() == Some(&member.sha256), "pin_mismatch");
    Ok(())
}

impl Plan {
    pub(crate) fn selection(&self) -> &Selection { &self.selection }

    pub(crate) fn includes(&self, unit: &str) -> bool { self.receipt.units.contains_key(unit) }

    pub(crate) fn generation(&self) -> &str { &self.receipt.key }

    pub(crate) fn provider(&self) -> &str { &self.receipt.unit }

    pub(crate) fn slot(&self) -> &str { self.receipt.slot() }

    pub(crate) fn select_profile(&self, binding: &crate::engines::profiles::packages::Binding,
        downloads: &super::Downloads) -> Result<()> {
        use super::downloads::DownloadStatus;
        let queue = downloads.snapshot().map_err(|_| anyhow::anyhow!("busy"))?.queue;
        if let Some(job) = queue.items.iter().rev().find(|job| job.ids.iter().any(|id|
            self.receipt.units.contains_key(id) || self.selection.files().iter().any(|f| &f.file_id == id)))
        {
            ensure!(!matches!(job.status, DownloadStatus::Paused | DownloadStatus::Interrupted
                | DownloadStatus::Downloading | DownloadStatus::Queued), "busy");
        }
        self.owner.apply_bound(&self.receipt, Some(&self.intent), false, Some(binding))
    }

    pub(crate) fn profile_selected(&self, route: &str) -> Result<bool> {
        self.owner.access(|live| Ok(live.index.selected.get(self.receipt.slot()) == Some(&self.receipt.key)
            && live.index.profiles.get(route) == Some(&self.receipt.key)))
    }

    pub(super) fn token(&self) -> Result<String, DlError> {
        serde_json::to_string(&self.intent).map(|s| format!("generation:{s}"))
            .map_err(|_| DlError::new("invalid_request", "Invalid generation request"))
    }

    pub(super) fn resume(root: &Path, token: &str) -> Result<Self, DlError> {
        let changed = || DlError::new("requirement_changed", "Generation target changed");
        let intent: Intent = serde_json::from_str(token.strip_prefix("generation:").ok_or_else(changed)?)
            .map_err(|_| changed())?;
        if intent.request.offline || !matches!(intent.request.action, Action::Install | Action::Update | Action::Repair) {
            return Err(changed());
        }
        let plan = model_storage::sessions(root).prepare(intent.request).map_err(|_| changed())?;
        if plan.intent.key != intent.key || plan.intent.revision != intent.revision { return Err(changed()); }
        Ok(plan)
    }

    fn reusable(&self) -> Result<Map<String, PathBuf>> {
        if self.receipt.shares_members() {
            let mut sources = Map::new();
            for file in &self.receipt.files {
                let path = self.receipt.member_path(&self.owner.root, file)?;
                if path.try_exists()? {
                    if self.receipt.unit == amphion::UNIT && self.intent.request.action == Action::Repair {
                        let meta = path.symlink_metadata()?;
                        ensure!(meta.is_file(), "unsafe_generation");
                        if meta.len() != file.bytes ||
                            speech_setup::sha256_file(&path, &|| false)?.as_ref() != Some(&file.sha256)
                        {
                            continue;
                        }
                    } else {
                        verify_file(&path, file)?;
                    }
                    sources.insert(file.path.clone(), path);
                }
            }
            return Ok(sources);
        }
        if self.receipt.unit != "drama3" {
            return self.reusable_pins(false);
        }
        let selected = self.owner.access(|live| Ok(live.index.selected.get("drama3").cloned()))?;
        self.selection.drama_sources(&self.owner.root, &self.owner.models, selected.as_deref())
    }

    pub(crate) fn local_bytes(&self) -> Result<u64> {
        let sources = if self.receipt.shares_members() || self.receipt.unit == "drama3" {
            self.reusable()?
        } else {
            self.reusable_pins(true)?
        };
        // The UI subtracts these bytes from the transport total, not the unpacked size.
        self.pin_groups()?.into_iter().filter(|(_, group)| group.iter().all(|m| sources.contains_key(&m.path)))
            .try_fold(0u64, |sum, (pin, _)| sum.checked_add(pin.bytes).context("invalid_size"))
    }

    pub(crate) fn transfer(&self) -> Result<speech_setup::TransferPlan, DlError> {
        let root = &self.owner.root;
        self.reusable().and_then(|sources| {
            if sources.is_empty() {
                self.selection.staged_transfer(root, &self.owner.models, &self.receipt.key)
            } else {
                self.selection.staged_missing(root, &self.owner.models, &self.receipt.key, &sources)
            }
        })
            .map_err(|_| DlError::new("invalid_installation", "Unsupported generation transfer"))
    }

    pub(super) fn complete(&self) -> Result<(), DlError> {
        self.install(&Selection::incoming(&self.owner.root, &self.owner.models, &self.receipt.key), None)
            .and_then(|_| self.owner.apply(&self.receipt, Some(&self.intent), false))
            .map_err(|_| DlError::new("generation_changed", "Generation publication failed"))
    }

    pub(crate) fn status(&self) -> Result<Status> {
        let _permit = self.owner.permit()?;
        let receipt = &self.receipt;
        let mut status = self.owner.access(|live| {
            let index = &live.index;
            let id = receipt.slot();
            let pending = index.pending.get(id).cloned();
            Ok(Status {
                available: receipt.key.clone(), verified: index.installed.get(&receipt.key) == Some(receipt), damaged: false,
                selected: index.selected.get(id).cloned(), previous: index.previous.get(id).cloned(),
                restart_required: pending.as_ref().is_some_and(|key| index.installed[key].restart ||
                    live.resident.iter().any(|old| index.installed[old].conflicts(&index.installed[key]))),
                // An idle, out-of-process engine still pins its files against
                // repair/removal. It must not veto binding a route to them.
                profile_busy: pending.is_some() || live.users.keys().chain(&live.resident).any(|key| {
                    let running = &index.installed[key];
                    running.slot() == id || running.units.contains_key(id)
                }),
                pending, held: index.held.contains(id),
                in_use: live.users.keys().chain(&live.resident).chain(live.children.keys()).filter(|key| {
                    let running = &index.installed[*key];
                    running.slot() == id || running.units.contains_key(id)
                }).cloned().collect::<Set<_>>().into_iter().collect(),
            })
        })?;
        if status.verified {
            if let Err(error) = self.owner.verify_members(receipt, true) {
                if !receipt.repairable_module() { return Err(error); }
                // A corrupt private module cannot authorize use, but must not
                // take the entire setup catalogue (and its repair action) down.
                status.damaged = true;
                status.verified = false;
            }
        }
        Ok(status)
    }

    pub(crate) fn execute(&self, downloads: &super::Downloads) -> Result<Option<super::downloads::DownloadJob>> {
        self.execute_for(downloads, None)
    }

    pub(crate) fn execute_for(&self, downloads: &super::Downloads, window: Option<uuid::Uuid>)
        -> Result<Option<super::downloads::DownloadJob>>
    {
        let action = self.intent.request.action;
        let installed = self.owner.access(|l| Ok(l.index.installed.contains_key(&self.receipt.key)))?;
        if !installed || action == Action::Repair {
            ensure!(matches!(action, Action::Install | Action::Update | Action::Repair), "not_installed");
            let _permit = self.owner.permit()?;
            let sources = self.reusable()?;
            if sources.len() != self.receipt.files.len() {
                ensure!(!self.intent.request.offline, "offline_missing");
                return downloads.enqueue_generation_for(self, window).map(Some).map_err(|e| anyhow::anyhow!("{}", e.code));
            }
            self.install_sources("", None, &sources)?;
        }
        self.owner.apply(&self.receipt, Some(&self.intent), false)?;
        Ok(None)
    }

    pub(crate) fn import_from_dir(&self, folder: &Path) -> Result<()> {
        let request = &self.intent.request;
        ensure!(request.offline && matches!(request.action, Action::Install | Action::Update | Action::Repair),
            "invalid_offline_action");
        ensure!(folder.is_absolute() && folder.is_dir(), "invalid_import_root");
        let installed = self.owner.access(|live| Ok(live.index.installed.get(&self.receipt.key) == Some(&self.receipt)))?;
        if !installed || request.action == Action::Repair {
            self.install("", Some(folder)).map_err(|_| anyhow::anyhow!("offline_import_failed"))?;
        }
        self.owner.apply(&self.receipt, Some(&self.intent), false)
    }

    fn install(&self, prefix: &str, import_root: Option<&Path>) -> Result<()> {
        let sources = if import_root.is_none() || self.receipt.shares_members() { self.reusable()? } else { Map::new() };
        self.install_sources(prefix, import_root, &sources)
    }

    fn install_sources(&self, prefix: &str, import_root: Option<&Path>, sources: &Map<String, PathBuf>) -> Result<()> {
        let sessions = &self.owner;
        let _permit = sessions.permit()?;
        let receipt = &self.receipt;
        let snapshot = sessions.catalogue();
        let (_, archived) = receipt.validated_selection(&snapshot)?;
        if archived {
            ensure!(self.intent.request.action == Action::Repair, "missing_release");
        }
        let key = &receipt.key;
        let repairing_module = receipt.repairable_module() && self.intent.request.action == Action::Repair;
        let (mut index, expected) = sessions.access(|live| {
            let repair = receipt.unit == amphion::UNIT && self.intent.request.action == Action::Repair;
            if repair {
                for (generation, installed) in &live.index.installed {
                    if installed.unit != amphion::UNIT { continue; }
                    ensure!(!live.users.contains_key(generation) && !live.resident.contains(generation), "busy");
                    ensure!(installed.files.iter().all(|old| receipt.files.iter()
                        .all(|new| new.path != old.path || new == old)), "amphion_pin_mismatch");
                }
            }
            ensure!(!live.users.contains_key(key) && !live.resident.contains(key) &&
                !live.children.contains_key(key) && !live.repairing.contains(key)
                && (repair || repairing_module || !live.index.selected.values().any(|v| v == key)), "busy");
            if repairing_module {
                ensure!(live.index.installed.get(key) == Some(receipt), "not_installed");
                ensure!(live.index.revisions.get(receipt.slot()).copied().unwrap_or_default()
                    == self.intent.revision, "selection_changed");
                live.repairing.insert(key.clone());
            }
            Ok((live.index.clone(), live.bytes.clone()))
        })?;
        let _repair = repairing_module.then(|| RepairGuard(sessions, key));
        let digest = (receipt.binds_digest() || receipt.isolated_voice() || repairing_module)
            .then_some(self.intent.request.digest);
        let mut receipts = vec![(Path::new(key).join("receipt.json"), serde_json::to_vec(receipt)?)];
        if tinyasr::is_pack(&receipt.unit) && !archived {
            receipts.push((Path::new(key).join("catalogue.snapshot"), snapshot.tinyasr_archive()?));
        }
        let mut copies = Vec::new();
        for file in &receipt.files {
            if let Some(expected) = digest.filter(|_| receipt.shares_members()) {
                ensure!(sessions.catalogue().digest() == expected, "digest_changed");
                if sources.contains_key(&file.path) {
                    verify_file(&receipt.member_path(&sessions.root, file)?, file)?;
                    continue;
                }
                if let Some(folder) = import_root {
                    for parent in folder.ancestors() {
                        ensure!(!model_storage::linked(&parent.symlink_metadata()?), "unsafe_import");
                    }
                    let path = checked(folder, &file.path)?;
                    ensure!(!model_storage::linked(&folder.join("models").symlink_metadata()?), "unsafe_import");
                    let meta = path.symlink_metadata()?;
                    ensure!(meta.is_file() && meta.len() == file.bytes, "pin_mismatch");
                }
            }
            let source = if import_root.is_some() {
                PathBuf::from(&file.path)
            } else if let Some(path) = sources.get(&file.path) {
                path.clone()
            } else {
                speech_setup::MoveWriter::generation_source(&sessions.root, &sessions.models, &format!("{prefix}{}", file.path))?
            };
            copies.push((source, PathBuf::from(receipt.destination(file)), file.sha256.clone()));
        }
        index.installed.insert(key.clone(), receipt.clone());
        let bytes = serde_json::to_vec(&index)?;
        let verify = || {
            // Offline archives are often unpacked with a non-executable umask.
            // Normalize only the already digest-checked private entry point,
            // inside the publication transaction, never the original file.
            #[cfg(unix)]
            if let Some(program) = receipt.program() {
                use std::os::unix::fs::PermissionsExt;
                let member = receipt.files.iter().find(|m| m.path == program)
                    .ok_or(std::io::ErrorKind::InvalidData)?;
                let file = receipt.member_path(&sessions.root, member).map_err(std::io::Error::other)?;
                std::fs::File::open(file)?.set_permissions(std::fs::Permissions::from_mode(0o755))?;
            }
            sessions.verify_candidate(receipt, digest).map_err(std::io::Error::other)
        };
        match import_root {
            Some(folder) => speech_setup::MoveWriter::import_generation(&sessions.root, &sessions.models,
                folder, expected.as_deref(), &bytes, &copies, &receipts, verify)?,
            None => speech_setup::MoveWriter::publish_generation(&sessions.root, &sessions.models,
                expected.as_deref(), &bytes, &copies, &receipts, verify)?,
        }
        sessions.access(|live| {
            ensure!(live.bytes == expected, "selection_changed");
            live.index = index;
            live.bytes = Some(bytes);
            Ok(())
        })
    }
}

struct Pinned {
    devices: Map<String, devices::Assignment>,
    owner: Arc<Sessions>,
    selected: Map<String, Receipt>,
    _permit: OwnedRwLockReadGuard<()>,
    leases: Mutex<Map<String, Arc<Lease>>>,
}

struct RepairGuard<'a>(&'a Sessions, &'a str);

impl Drop for RepairGuard<'_> {
    fn drop(&mut self) {
        let _ = self.0.access(|live| { live.repairing.remove(self.1); Ok(()) });
    }
}

pub(super) struct Removal(Arc<Sessions>, Vec<String>);

impl Sessions {
    pub(super) fn removal(self: &Arc<Self>, ids: &[String]) -> Result<Removal, DlError> {
        self.access(|live| {
            ensure!(live.repairing.is_empty() && !live.users.keys().chain(&live.resident).chain(live.children.keys()).any(|key|
                ids.iter().any(|id| live.index.installed[key].units.contains_key(id))), "busy");
            live.removing.push(ids.to_vec());
            Ok(Removal(self.clone(), ids.to_vec()))
        }).map_err(|_| DlError::new("busy", "Component in use"))
    }
}

impl Drop for Removal {
    fn drop(&mut self) {
        if let Err(e) = self.0.access(|live| {
            live.removing.retain(|ids| ids != &self.1);
            Ok(())
        }) { tracing::error!("component removal guard: {e}"); }
    }
}

#[derive(Clone)]
pub(crate) struct JobSnapshot(Arc<Pinned>);

impl JobSnapshot {
    /// Only return pins derived again from the signed catalogue, never arbitrary
    /// paths from the index. No selection and a broken selection are distinct.
    pub(crate) fn training_asset(&self, unit: &str) -> Result<Option<(Selection, String)>> {
        use speech_setup::voxcpm_runner::{MODEL_ID, RUNNER};
        ensure!(matches!(unit, RUNNER | MODEL_ID), "unsupported_training_asset");
        let Some(receipt) = self.0.selected.get(unit) else { return Ok(None) };
        let snapshot = self.0.owner.catalogue();
        let (expected, selection) = Receipt::resolve(&snapshot, unit, &receipt.release, &receipt.variant)?;
        ensure!(expected == *receipt && expected.unit == unit, "generation_changed");
        if unit == MODEL_ID {
            let [pin] = selection.files() else { anyhow::bail!("missing_model_pin") };
            let model = &speech_setup::voxcpm_runner::MODEL;
            ensure!(pin.bytes == model.size && pin.sha256 == model.sha256
                && pin.root.destination(&pin.path) == model.dest_rel, "model_pin_changed");
        }
        self.0.owner.verify_members(receipt, true)?;
        ensure!(self.0.owner.catalogue().digest() == snapshot.digest(), "catalogue_changed");
        Ok(Some((selection, format!("{BASE}/{}", receipt.key))))
    }

    /// For UI and planning only. An absent selection permits the legacy layout;
    /// a broken selection never does. Starting a process still requires acquire.
    pub(crate) fn inspect(&self, root: &Path, slot: &str, logical: &str) -> Result<Option<PathBuf>> {
        ensure!(self.0.owner.root == root, "selection_changed");
        Ok(self.inspect_member(slot, logical)?.map(|(_, path)| path))
    }

    pub(crate) fn inspect_member(&self, slot: &str, logical: &str) -> Result<Option<(String, PathBuf)>> {
        let Some(receipt) = self.0.selected.get(slot) else { return Ok(None); };
        self.0.owner.verify_members(receipt, true)?;
        Ok(Some((receipt.key.clone(), receipt.lookup(&self.0.owner.root, logical)?)))
    }

    pub(crate) fn has_voice_server(&self, build: acpp_server::asset::Build) -> bool {
        self.0.selected.get(crate::engines::acpp::server_unit(build)).is_some_and(|r| r.is_audio_server(build))
    }

    pub(crate) fn studio_root(&self) -> &Path { &self.0.owner.root }

    pub(crate) fn models_root(&self) -> &Path { &self.0.owner.models }

    pub(crate) fn belongs_to(&self, root: &Path, models: &Path) -> bool {
        self.0.owner.root == root && self.0.owner.models == models
    }

    pub(crate) fn acquire(&self, unit: &str) -> Result<Arc<Lease>> {
        let pinned = &self.0;
        let mut leases = pinned.leases.lock().map_err(|_| anyhow::anyhow!("lease_poisoned"))?;
        if let Some(lease) = leases.get(unit) { return Ok(lease.clone()); }
        let lease = self.acquire_resource(unit)?;
        leases.insert(unit.to_owned(), lease.clone());
        Ok(lease)
    }

    fn acquire_resource(&self, unit: &str) -> Result<Arc<Lease>> {
        let pinned = &self.0;
        let receipt = pinned.selected.get(unit).context("not_selected")?;
        let permit = pinned.owner.permit()?;
        pinned.owner.verify(receipt)?;
        pinned.owner.access(|live| {
            ensure!(!live.repairing.contains(&receipt.key)
                && !live.removing.iter().flatten().any(|id| receipt.units.contains_key(id)), "busy");
            *live.users.entry(receipt.key.clone()).or_default() += 1;
            Ok(())
        })?;
        let lease = Arc::new(Lease { owner: pinned.owner.clone(), receipt: receipt.clone(), _permit: permit });
        Ok(lease)
    }
}

pub(crate) struct Lease {
    owner: Arc<Sessions>,
    receipt: Receipt,
    _permit: OwnedRwLockReadGuard<()>,
}

pub(crate) struct ChildPin {
    owner: Arc<Sessions>,
    generation: String,
    _permit: OwnedRwLockReadGuard<()>,
}

impl Drop for ChildPin {
    fn drop(&mut self) {
        let _ = self.owner.access(|live| {
            let count = live.children.get_mut(&self.generation).context("unmatched_child")?;
            *count -= 1;
            if *count == 0 { live.children.remove(&self.generation); }
            Ok(())
        });
    }
}

impl Lease {
    pub(crate) fn is_audio_server(&self, build: acpp_server::asset::Build) -> bool {
        self.receipt.is_audio_server(build)
    }

    pub(crate) fn isolated_audio(&self) -> bool {
        // GGUF weights opened in the child are no more resident in Speech
        // than the server executable itself. Keep both until the child exits.
        !self.receipt.restart && (self.receipt.binding.is_some() ||
            matches!(self.receipt.files.as_slice(), [f] if f.path.starts_with("models/") && f.path.ends_with(".gguf")))
    }

    pub(crate) fn child_pin(&self) -> Result<ChildPin> {
        ensure!(self.isolated_audio(), "unsupported_generation");
        let pin = ChildPin { owner: self.owner.clone(), generation: self.generation().into(),
            _permit: self.owner.permit()? };
        self.owner.access(|live| {
            *live.children.entry(pin.generation.clone()).or_default() += 1;
            Ok(())
        })?;
        Ok(pin)
    }

    pub(crate) fn amphion_entry(&self) -> Result<acpp_server::ModelEntry> {
        ensure!(self.receipt.unit == amphion::UNIT, "amphion_contract_mismatch");
        self.owner.verify(&self.receipt)?;
        Ok(acpp_server::ModelEntry {
            id: self.receipt.key.clone(),
            family: amphion::UNIT.into(),
            path: self.lookup(amphion::DESCRIPTOR)?,
            task: "s2s".into(),
            mode: acpp_server::Mode::Streaming,
            load_options: Default::default(),
            session_options: Default::default(),
            default_request_options: Default::default(),
            busy_timeout_ms: None,
            output_rate: Some(48_000),
        })
    }

    pub(crate) fn includes(&self, unit: &str) -> bool { self.receipt.units.contains_key(unit) }

    pub(crate) fn generation(&self) -> &str { &self.receipt.key }

    /// Use only the pin re-resolved and verified by acquire, not the loose-install manifest.
    pub(crate) fn fish_weights(&self) -> Result<(PathBuf, u64, &str)> {
        ensure!(self.receipt.isolated_voice() && self.receipt.unit == "fish-audio", "unsupported_voice");
        let member = self.receipt.files.iter().find(|m|
            self.receipt.model_path(m) == speech_setup::FISH_AUDIO_FILE.dest_rel).context("missing_pin")?;
        Ok((self.receipt.member_path(&self.owner.root, member)?, member.bytes, &member.sha256))
    }

    pub(crate) fn lookup(&self, relative: &str) -> Result<PathBuf> {
        self.receipt.lookup(&self.owner.root, relative)
    }

    pub(crate) fn confirm(&self, generation: &str, unload_guaranteed: bool) -> Result<()> {
        ensure!(self.generation() == generation, "generation_changed");
        if !unload_guaranteed {
            let permit = self.owner.permit()?;
            self.owner.access(|live| {
                live.retain_resident(generation, permit);
                Ok(())
            })?;
        }
        Ok(())
    }
}

impl Receipt {
    fn lookup(&self, root: &Path, relative: &str) -> Result<PathBuf> {
        let relative = self.binding.as_ref().filter(|b| b.logical == relative)
            .map_or(relative, |b| b.member.as_str());
        let file = self.files.iter().find(|file| file.path == relative || self.model_path(file) == relative).context("unknown_member")?;
        self.member_path(root, file)
    }
}

impl Drop for Lease {
    fn drop(&mut self) {
        let released = self.owner.access(|live| {
            let count = live.users.get_mut(self.generation()).context("unmatched_lease")?;
            *count -= 1;
            if *count == 0 { live.users.remove(self.generation()); }
            Ok(())
        });
        if let Err(error) = released.and_then(|_| self.owner.drain(false)) {
            tracing::error!("component switch deferred: {error}");
        }
    }
}

#[cfg(test)]
#[test]
fn pending_generation_prevents_move_even_without_an_active_user() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let sessions = model_storage::sessions(root);
    sessions.access(|live| {
        live.index.pending.insert("runtime".into(), "next".into());
        Ok(())
    }).unwrap();
    assert_eq!(model_storage::reserve(root).unwrap_err(), "busy");
    sessions.access(|live| {
        assert_eq!(live.index.pending.remove("runtime").as_deref(), Some("next"));
        Ok(())
    }).unwrap();
    let moving = model_storage::reserve(root).unwrap();
    assert_eq!(sessions.pin().err().unwrap().to_string(), "busy");
    drop(moving);
    drop(sessions.pin().unwrap());
}
