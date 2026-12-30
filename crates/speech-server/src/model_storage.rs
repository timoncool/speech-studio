//! Where the studio's models live: <repo_root>/models by default, and any folder a person picks. A move keeps
//! the folder where the studio looks for it — a directory junction on Windows, a symlink on Linux/macOS — so
//! engines, downloads and install records need to know nothing. On the same volume a move is an instant rename;
//! across drives the tree is copied whole, checked file by file, and only then published — the old copy goes
//! last, and a move stopped or failed leaves the folder where it was.

use std::fs;
use std::collections::{BTreeMap, HashMap};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use anyhow::{bail, Context, Result};
use serde::Serialize;
use crate::setup::{DlError, MoveWriter};
use axum::{http::StatusCode, response::{IntoResponse, Response}, Json};

#[cfg(test)]
mod coordination_tests;
#[cfg(test)]
mod usage_tests;

/// The folder made inside the one a person picks, so the models never mix with what is already there.
const HOME: &str = "Speech Studio models";
const WITNESS: &str = ".speech-models-home";

fn sibling(path: &Path, suffix: &str) -> PathBuf {
    let mut name = path.file_name().map(|name| name.to_os_string()).unwrap_or_default();
    name.push(suffix);
    path.with_file_name(name)
}

/// Where a link leads, when `path` is one: a junction's target on Windows, a symlink's on Unix.
pub fn link_target(path: &Path) -> Option<PathBuf> {
    let meta = fs::symlink_metadata(path).ok()?;
    #[cfg(windows)]
    {
        if junction::is(path).unwrap_or(false) {
            return junction::target(path);
        }
        meta.file_type().is_symlink().then(|| fs::read_link(path).ok()).flatten()
    }
    #[cfg(not(windows))]
    {
        meta.file_type().is_symlink().then(|| fs::read_link(path).ok()).flatten()
    }
}

/// Windows: link `link` to `target` as a directory junction; Unix: a symlink. Both need no rights to create.
pub(crate) fn make_link(target: &Path, link: &Path) -> std::io::Result<()> {
    #[cfg(windows)]
    {
        junction::make(target, link)
    }
    #[cfg(not(windows))]
    {
        std::os::unix::fs::symlink(target, link)
    }
}

#[cfg(windows)]
mod junction {
    use std::os::windows::ffi::OsStrExt;
    use std::os::windows::process::CommandExt;
    use windows_sys::Win32::Foundation::{CloseHandle, HANDLE, INVALID_HANDLE_VALUE};

    const FILE_SHARE_ALL: u32 = 1 | 2 | 4;
    const OPEN_EXISTING: u32 = 3;
    const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    const MAX_PATH: u32 = 640;

    fn wide(path: &std::path::Path) -> Vec<u16> {
        path.as_os_str().encode_wide().chain(std::iter::once(0)).collect()
    }

    extern "system" {
        fn CreateFileW(name: *const u16, access: u32, share: u32, security: *const std::ffi::c_void, creation: u32, flags_and_attributes: u32, template: *const std::ffi::c_void) -> HANDLE;
        fn GetFileAttributesW(name: *const u16) -> u32;
        fn GetFinalPathNameByHandleW(handle: HANDLE, buffer: *mut u16, size: u32, flags: u32) -> u32;
    }

    /// A path is a junction when it has the reparse-point attribute but is not a symlink.
    pub fn is(path: &std::path::Path) -> std::io::Result<bool> {
        let attrs = unsafe { GetFileAttributesW(wide(path).as_ptr()) };
        const INVALID: u32 = 0xFFFFFFFF;
        const REPARSE_POINT: u32 = 0x0000_0400;
        if attrs == INVALID {
            return Err(std::io::Error::last_os_error());
        }
        Ok(attrs & REPARSE_POINT != 0)
    }

    /// The folder a junction leads to, through its handle.
    pub fn target(path: &std::path::Path) -> Option<std::path::PathBuf> {
        let handle = unsafe {
            CreateFileW(wide(path).as_ptr(), 0, FILE_SHARE_ALL, std::ptr::null(), OPEN_EXISTING, FILE_FLAG_BACKUP_SEMANTICS, std::ptr::null_mut())
        };
        if handle == INVALID_HANDLE_VALUE {
            return None;
        }
        let mut buf = [0u16; MAX_PATH as usize];
        let got = unsafe { GetFinalPathNameByHandleW(handle, buf.as_mut_ptr(), MAX_PATH, 0) };
        unsafe { CloseHandle(handle) };
        if got == 0 || got as usize > buf.len() {
            return None;
        }
        let text = String::from_utf16_lossy(&buf[..got as usize]).trim_start_matches(r"\\?\").to_string();
        (!text.is_empty()).then(|| std::path::PathBuf::from(text))
    }

    /// Link `link` to `target` as a directory junction; needs no rights.
    pub fn make(target: &std::path::Path, link: &std::path::Path) -> std::io::Result<()> {
        // mklink parses forward slashes as switches. Keep both native paths
        // out of the command text so names containing % or & stay literal.
        let out = std::process::Command::new("cmd")
            .env("STUDIO_LINK", std::path::absolute(link)?)
            .env("STUDIO_TARGET", std::path::absolute(target)?)
            .raw_arg(r#"/D /V:OFF /C mklink /J "%STUDIO_LINK%" "%STUDIO_TARGET%""#)
            .creation_flags(CREATE_NO_WINDOW)
            .output()?;
        if out.status.success() {
            Ok(())
        } else {
            Err(std::io::Error::other(String::from_utf8_lossy(&out.stderr).trim().to_string()))
        }
    }
}

/// Remove the link itself, never what it leads to.
fn remove_link(link: &Path) -> std::io::Result<()> {
    #[cfg(windows)]
    {
        fs::remove_dir(link)
    }
    #[cfg(not(windows))]
    {
        fs::remove_file(link)
    }
}

/// Every file under `root`, added up; a link inside is not followed.
pub fn tree_bytes(root: &Path) -> u64 {
    let Ok(entries) = fs::read_dir(root) else { return 0 };
    entries
        .flatten()
        .map(|entry| match entry.metadata() {
            Ok(meta) if linked(&meta) => 0,
            Ok(meta) if meta.is_dir() => tree_bytes(&entry.path()),
            Ok(meta) if meta.is_file() => meta.len(),
            _ => 0,
        })
        .sum()
}

/// Where the studio's models are now: where their link leads, or <repo_root>/models when nothing moved.
pub fn current_dir(repo_root: &Path) -> PathBuf {
    let models = crate::app::models_root(repo_root);
    link_target(&models).unwrap_or(models)
}

/// The folder made inside the one a person picks, so the studio's own models never mix with what is there.
pub fn home_in(picked: &Path) -> PathBuf {
    if picked.file_name().is_some_and(|name| name.to_string_lossy().eq_ignore_ascii_case(HOME)) {
        picked.to_path_buf()
    } else {
        picked.join(HOME)
    }
}

/// Free bytes on the volume that holds `path`, walking up to the nearest existing directory.
pub fn space(path: &Path) -> Option<u64> {
    crate::setup::storage_free_bytes(path)
}

pub(crate) fn linked(meta: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        meta.file_attributes() & 0x400 != 0
    }
    #[cfg(unix)]
    meta.is_symlink()
}

fn inspect(path: &Path) -> Result<Option<fs::Metadata>> {
    match fs::symlink_metadata(path) {
        Ok(meta) => Ok(Some(meta)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e).with_context(|| format!("inspect {}", path.display())),
    }
}

fn vacant(path: &Path) -> Result<()> {
    if inspect(path)?.is_some() {
        bail!("target folder {} is not empty or already exists", path.display());
    }
    Ok(())
}

fn rename(from: &Path, to: &Path) -> Result<()> {
    vacant(to)?;
    fs::rename(from, to).with_context(|| format!("rename {} to {}", from.display(), to.display()))
}

pub fn check_place(repo_root: &Path, picked: &Path) -> Result<PathBuf> {
    if !picked.is_absolute() || picked.components().any(|c| c == std::path::Component::ParentDir) {
        bail!("choose a full path, not a relative folder");
    }
    let home = home_in(picked);
    let root = repo_root.canonicalize()?;
    for ancestor in home.ancestors() {
        if let Some(meta) = inspect(ancestor)? {
            if linked(&meta) || !meta.is_dir() || ancestor.canonicalize()?.starts_with(&root) {
                bail!("choose a folder outside the studio folder, not inside the studio or a link");
            }
            break;
        }
    }
    fs::create_dir_all(&home).with_context(|| format!("create {}", home.display()))?;
    if root.starts_with(home.canonicalize()?) || home.canonicalize()?.starts_with(root) {
        bail!("choose a folder outside the studio folder, not inside the studio");
    }
    let probe = home.join(format!(".studio-write-probe-{}", uuid::Uuid::new_v4()));
    drop(fs::File::create_new(&probe).with_context(|| format!("write into {}", home.display()))?);
    fs::remove_file(probe)?;
    Ok(home)
}

fn checkpoint(cancel: &AtomicBool) -> Result<()> {
    if cancel.load(Ordering::Acquire) {
        bail!("move cancelled");
    }
    Ok(())
}

type Inventory = BTreeMap<PathBuf, Option<String>>;

fn inventory(root: &Path, hash: bool, cancel: &AtomicBool) -> Result<Inventory> {
    let mut files = BTreeMap::new();
    let mut dirs = vec![PathBuf::new()];
    while let Some(dir) = dirs.pop() {
        for entry in fs::read_dir(root.join(&dir))? {
            checkpoint(cancel)?;
            let entry = entry?;
            let rel = dir.join(entry.file_name());
            if dir.as_os_str().is_empty() && matches!(rel.to_str(), Some(".speech-txn" | "active.json" | "active.json.tmp")) {
                continue;
            }
            let meta = entry.metadata()?;
            if linked(&meta) || !(meta.is_file() || meta.is_dir()) || entry.file_name().to_string_lossy().eq_ignore_ascii_case(".speech-txn") {
                bail!("unsafe model entry: {}", rel.display());
            }
            if meta.is_dir() {
                dirs.push(rel.clone());
                files.insert(rel, None);
            } else {
                let digest = if hash {
                    crate::setup::sha256_file(&entry.path(), &|| cancel.load(Ordering::Acquire))?
                        .context("move cancelled")?
                } else {
                    String::new()
                };
                files.insert(rel, Some(digest));
            }
        }
    }
    Ok(files)
}

fn copy_tree(source: &Path, stage: &Path, cancel: &AtomicBool, tell: &mut dyn FnMut(u64), created: &mut Vec<PathBuf>) -> Result<()> {
    let mut done = 0;
    let mut buffer = vec![0; 4 << 20];
    for (rel, file) in inventory(source, false, cancel)? {
        checkpoint(cancel)?;
        let to = stage.join(&rel);
        let from = source.join(&rel);
        if linked(&fs::symlink_metadata(&from)?) {
            bail!("link in models: {}", from.display());
        }
        if file.is_none() {
            fs::create_dir(&to)?;
            created.push(rel);
            continue;
        }
        let mut reader = fs::File::open(&from)?;
        let mut writer = fs::File::create_new(&to)?;
        created.push(rel);
        loop {
            checkpoint(cancel)?;
            let read = reader.read(&mut buffer)?;
            if read == 0 {
                break;
            }
            writer.write_all(&buffer[..read])?;
            done += read as u64;
            tell(done);
        }
        writer.sync_all()?;
        #[cfg(unix)]
        writer.set_permissions(reader.metadata()?.permissions())?;
    }
    if inventory(source, true, cancel)? != inventory(stage, true, cancel)? {
        bail!("model files changed during copy");
    }
    Ok(())
}

fn selection(root: &Path, name: &str) -> Result<Option<Vec<u8>>> {
    let path = root.join(name);
    match inspect(&path)? {
        None => Ok(None),
        Some(meta) if meta.is_file() && !linked(&meta) => Ok(Some(fs::read(path)?)),
        Some(_) => bail!("unsafe settings file: {name}"),
    }
}

fn create_file(path: &Path, bytes: &[u8]) -> Result<()> {
    let mut file = fs::File::create_new(path)?;
    if let Err(error) = file.write_all(bytes).and_then(|_| file.sync_all()) {
        drop(file);
        fs::remove_file(path).with_context(|| format!("{error}; remove incomplete {}", path.display()))?;
        return Err(error.into());
    }
    Ok(())
}

fn retire(writer: MoveWriter, path: &Path, staged: bool, files: &[PathBuf]) -> Result<()> {
    writer.verify(path, staged)?;
    inventory(path, false, &AtomicBool::new(false))?;
    for rel in files.iter().rev() {
        let entry = path.join(rel);
        let meta = fs::symlink_metadata(&entry)?;
        if linked(&meta) {
            bail!("unexpected link in retired storage: {}", rel.display());
        }
        if meta.is_dir() {
            fs::remove_dir(entry)?;
        } else {
            fs::remove_file(entry)?;
        }
    }
    writer.retire_empty(path, staged)?;
    Ok(())
}

struct Movement {
    writer: MoveWriter,
    place: PathBuf,
    source: PathBuf,
    target: PathBuf,
    witness: PathBuf,
    returning: bool,
    copy: bool,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Boundary {
    Copied,
    Published,
    Switched,
    Restored,
}

impl Movement {
    fn prepare(root: &Path, picked: Option<&Path>) -> Result<Option<Self>> {
        let place = root.join("models");
        if std::env::var_os("SPEECH_STUDIO_MODELS_ROOT").is_some() {
            bail!("external_root");
        }
        let witness = root.join(WITNESS);
        let returning = picked.is_none();
        let moved = inspect(&place)?.is_some_and(|m| linked(&m));
        if moved && !returning {
            bail!("bring the models back before choosing another folder");
        }
        let source = if moved {
            let source = link_target(&place).context("unresolved models link")?;
            if !source.is_absolute() || source.file_name().is_none_or(|n| n != "models")
                || source.parent().and_then(Path::file_name).is_none_or(|n| !n.to_string_lossy().eq_ignore_ascii_case(HOME))
                || selection(root, WITNESS)? != Some(ownership(&source, &MoveWriter::stored_identity(&source)?)?)
            {
                bail!("unmanaged models link");
            }
            source
        } else {
            place.clone()
        };
        let mut writer = MoveWriter::claim(root)?;
        writer.verify(&source, false)?;
        if returning && !moved {
            return Ok(None);
        }
        let target = if let Some(picked) = picked {
            vacant(&witness)?;
            let home = check_place(root, picked)?;
            writer.protect_home(&home)?;
            let target = home.join("models");
            if inspect(&target)?.is_some_and(|meta| meta.is_dir() && !linked(&meta))
                && inspect(&target.join(".speech-txn"))?.is_some()
            {
                return Err(std::io::Error::new(std::io::ErrorKind::WouldBlock, "target has its own storage writer").into());
            }
            vacant(&target)?;
            target
        } else {
            if fs::read(&witness)? != ownership(&source, &writer.identity(false)?)? {
                bail!("models link does not belong to this profile");
            }
            writer.protect_home(source.parent().unwrap())?;
            place.clone()
        };
        let copy = !crate::setup::same_storage_volume(&source, target.parent().unwrap());
        Ok(Some(Self { writer, place, source, target, witness, returning, copy }))
    }

    fn verify_entry(&self, physical: &Path, staged: bool, moved: bool) -> Result<()> {
        self.writer.verify(physical, staged)?;
        if linked(&fs::symlink_metadata(&self.place)?) != moved || self.place.canonicalize()? != physical.canonicalize()? {
            bail!("models entry changed");
        }
        Ok(())
    }

    fn run(mut self, cancel: &AtomicBool, tell: &mut dyn FnMut(u64), hook: &mut dyn FnMut(Boundary) -> Result<()>) -> Result<()> {
        checkpoint(cancel)?;
        let id = uuid::Uuid::new_v4();
        let stage = sibling(&self.target, &format!(".arriving-{id}"));
        let aside = sibling(&self.place, &format!(".leaving-{id}"));
        let incoming = if self.copy { &stage } else { &self.source };
        if self.copy {
            self.writer.create_stage(&stage)?;
        }
        let mut published = false;
        let mut detached = false;
        let mut installed = false;
        let mut witnessed = false;
        let mut created = Vec::new();
        let result = (|| -> Result<()> {
            if self.copy {
                copy_tree(&self.source, &stage, cancel, tell, &mut created)?;
                self.writer.verify(&stage, true)?;
            } else {
                inventory(&self.source, false, cancel)?;
            }
            checkpoint(cancel)?;
            let _settings = crate::engines::models::selection_writes();
            self.verify_entry(&self.source, false, self.returning)?;
            for name in ["active.json", "active.json.tmp"] {
                if let Some(bytes) = selection(&self.source, name)? {
                    if name == "active.json" && !matches!(serde_json::from_slice::<serde_json::Value>(&bytes), Ok(serde_json::Value::Object(_))) {
                        bail!("invalid active.json");
                    }
                    if self.copy {
                        create_file(&stage.join(name), &bytes)?;
                        created.push(PathBuf::from(name));
                        if selection(&stage, name)?.as_ref() != Some(&bytes) {
                            bail!("settings copy failed verification");
                        }
                    }
                }
            }
            if self.copy {
                hook(Boundary::Copied)?;
            }
            checkpoint(cancel)?;
            let switch = (|| -> Result<()> {
                if self.returning {
                    rename(&self.place, &aside)?;
                    detached = true;
                }
                self.writer.rename_area(incoming, &self.target, self.copy)?;
                published = true;
                hook(Boundary::Published)?;
                checkpoint(cancel)?;
                self.writer.verify(&self.target, self.copy)?;
                if !self.returning {
                    if self.copy {
                        self.writer.rename_area(&self.place, &aside, false)?;
                        detached = true;
                    }
                    let proof = ownership(&self.target, &self.writer.identity(self.copy)?)?;
                    create_file(&self.witness, &proof)?;
                    witnessed = true;
                    make_link(&self.target, &self.place)?;
                    installed = true;
                }
                hook(Boundary::Switched)?;
                self.verify_entry(&self.target, self.copy, !self.returning)?;
                if self.copy {
                    let old = if self.returning { &self.source } else { &aside };
                    self.writer.verify(old, false)?;
                    for name in ["active.json", "active.json.tmp"] {
                        if selection(old, name)? != selection(&self.target, name)? {
                            bail!("settings changed during publication");
                        }
                    }
                }
                checkpoint(cancel)
            })();
            if let Err(error) = switch {
                let rollback = (|| -> Result<()> {
                    if installed {
                        self.verify_entry(&self.target, self.copy, true)?;
                        remove_link(&self.place)?;
                    }
                    if published {
                        self.writer.rename_area(&self.target, incoming, self.copy)?;
                        published = false;
                    }
                    if detached {
                        if self.returning {
                            rename(&aside, &self.place)?;
                        } else {
                            self.writer.rename_area(&aside, &self.place, false)?;
                        }
                        detached = false;
                    }
                    self.verify_entry(&self.source, false, self.returning)?;
                    if witnessed {
                        fs::remove_file(&self.witness)?;
                    }
                    hook(Boundary::Restored)
                })();
                if let Err(recovery) = rollback {
                    bail!("{error:#}; rollback failed: {recovery:#}");
                }
                return Err(error);
            }
            Ok(())
        })();

        if let Err(error) = result {
            if self.copy && !published && !detached {
                self.verify_entry(&self.source, false, self.returning)?;
                retire(self.writer, &stage, true, &created).with_context(|| format!("{error:#}; cleanup {}", stage.display()))?;
            }
            return Err(error);
        }
        let cleanup = || -> Result<()> {
            if self.returning {
                remove_link(&aside)?;
                fs::remove_file(&self.witness)?;
            }
            if self.copy {
                let old = if self.returning { &self.source } else { &aside };
                self.writer.verify(old, false)?;
                self.verify_entry(&self.target, true, !self.returning)?;
                let committed = AtomicBool::new(false);
                if inventory(old, true, &committed)? != inventory(&self.target, true, &committed)? {
                    bail!("model contents differ; preserving the original at {}", old.display());
                }
                retire(self.writer, old, false, &created)?;
            }
            Ok(())
        };
        cleanup().context("storage move committed; cleanup failed")
    }
}

fn ownership(target: &Path, identity: &str) -> Result<Vec<u8>> {
    let mut proof = identity.as_bytes().to_vec();
    proof.push(0);
    proof.extend_from_slice(target.canonicalize()?.as_os_str().as_encoded_bytes());
    Ok(proof)
}

#[cfg(test)]
pub(crate) fn move_out(root: &Path, home: &Path, cancel: &AtomicBool, tell: &mut dyn FnMut(u64)) -> Result<()> {
    run_move(root, Some(home), cancel, tell)
}

#[cfg(test)]
fn move_back(root: &Path, cancel: &AtomicBool, tell: &mut dyn FnMut(u64)) -> Result<()> {
    run_move(root, None, cancel, tell)
}

#[cfg(test)]
fn run_move(root: &Path, picked: Option<&Path>, cancel: &AtomicBool, tell: &mut dyn FnMut(u64)) -> Result<()> {
    let _permit = reserve(root).map_err(|e| anyhow::anyhow!("{e}"))?;
    if let Some(movement) = Movement::prepare(root, picked)? {
        movement.run(cancel, tell, &mut |_| Ok(()))?;
    }
    Ok(())
}

/// Where a move stands, for the window to poll.
#[derive(Debug, Clone, Default, Serialize)]
pub struct MoveState {
    pub running: bool,
    pub copied_bytes: u64,
    pub total_bytes: u64,
    /// Why the move ended; null while it has not ended.
    pub error: Option<String>,
    pub ended_at: Option<u64>,
}

#[derive(serde::Deserialize)]
pub struct MoveRequest {
    pub target: Option<String>,
}

#[derive(Default)]
struct Profile {
    movement: std::sync::atomic::AtomicU64,
    sessions: OnceLock<Arc<crate::app::component_sessions::Sessions>>,
    access: Arc<tokio::sync::RwLock<()>>,
    job: Mutex<MoveState>,
}

fn profile(root: &Path) -> Arc<Profile> {
    static PROFILES: OnceLock<Mutex<HashMap<PathBuf, Arc<Profile>>>> = OnceLock::new();
    let profiles = PROFILES.get_or_init(Default::default);
    let mut profiles = profiles.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    profiles.entry(root.to_owned()).or_default().clone()
}

pub(crate) fn sessions(root: &Path) -> Arc<crate::app::component_sessions::Sessions> {
    profile(root).sessions.get_or_init(|| crate::app::component_sessions::Sessions::open(root)).clone()
}

pub(crate) fn writer(root: &Path) -> Result<tokio::sync::OwnedRwLockReadGuard<()>, DlError> {
    profile(root).access.clone().try_read_owned().map_err(|_| DlError::new("busy", "Model storage is moving"))
}

pub(crate) fn reserve(root: &Path) -> Result<tokio::sync::OwnedRwLockWriteGuard<()>, &'static str> {
    let profile = profile(root);
    let permit = profile.access.clone().try_write_owned().map_err(|_| {
        if profile.access.try_read().is_err() { "move_in_progress" } else { "busy" }
    })?;
    sessions(root).check_move().map_err(|_| "busy")?;
    profile.movement.fetch_add(1, Ordering::Release);
    Ok(permit)
}

pub(crate) fn movement_epoch(root: &Path) -> Option<u64> {
    let profile = profile(root);
    let _guard = profile.access.try_read().ok()?;
    Some(profile.movement.load(Ordering::Acquire))
}

pub(crate) fn reading_root(repo: &Path, models: &Path) -> Result<PathBuf> {
    let meta = fs::symlink_metadata(models)?;
    if !linked(&meta) {
        anyhow::ensure!(meta.is_dir(), "invalid_root");
        return Ok(models.canonicalize()?);
    }
    anyhow::ensure!(models == repo.join("models"), "unmanaged_root");
    let target = link_target(models).context("unresolved_root")?;
    anyhow::ensure!(target.is_absolute() && target.file_name().is_some_and(|name| name == "models")
        && target.parent().and_then(Path::file_name).is_some_and(|name| name.to_string_lossy().eq_ignore_ascii_case(HOME)),
        "unmanaged_root");
    let proof = ownership(&target, &MoveWriter::stored_identity(&target)?)?;
    let witness = repo.join(WITNESS);
    let info = fs::symlink_metadata(&witness)?;
    anyhow::ensure!(info.is_file() && !linked(&info) && info.len() == proof.len() as u64, "invalid_witness");
    let mut bytes = Vec::new();
    fs::File::open(witness)?.take(info.len() + 1).read_to_end(&mut bytes)?;
    let physical = target.canonicalize()?;
    anyhow::ensure!(bytes == proof && physical == models.canonicalize()?, "unmanaged_root");
    Ok(physical)
}

impl Profile {
    fn state(&self) -> std::sync::MutexGuard<'_, MoveState> {
        self.job.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

pub async fn storage_status(axum::extract::State(st): axum::extract::State<crate::app::AppState>) -> Response {
    let payload = tokio::task::spawn_blocking(move || {
        let default_path = st.repo_root.join("models");
        let moved = st.models_root == default_path && link_target(&default_path).is_some();
        let current = if moved { current_dir(&st.repo_root) } else { st.models_root };
        serde_json::json!({
            "path": current.to_string_lossy(),
            "default_path": default_path.to_string_lossy(),
            "moved": moved,
            "free_bytes": space(&current),
            "used_bytes": tree_bytes(&current),
            "job": profile(&st.repo_root).state().clone(),
        })
    })
    .await
    .unwrap_or_else(|_| serde_json::json!({ "error": "storage_status_failed" }));
    Json(payload).into_response()
}

fn refusal(status: StatusCode, code: &str, detail: &str) -> Response {
    (status, Json(serde_json::json!({ "error": code, "detail": detail }))).into_response()
}

pub async fn storage_move(
    axum::extract::State(st): axum::extract::State<crate::app::AppState>,
    Json(body): Json<MoveRequest>,
) -> Response {
    let root = st.repo_root;
    if st.models_root != root.join("models") || std::env::var_os("SPEECH_STUDIO_MODELS_ROOT").is_some() {
        return refusal(StatusCode::CONFLICT, "external_root", "An explicit models root cannot be moved.");
    }
    let permit = match reserve(&root) {
        Ok(permit) => permit,
        Err(code) => return refusal(StatusCode::CONFLICT, code, "Model storage is in use."),
    };
    if st.jobs.list(None).await.iter().any(|job| matches!(job["status"].as_str(), Some("queued" | "running"))) {
        return refusal(StatusCode::CONFLICT, "busy", "Wait for running jobs to finish before moving models.");
    }
    let target = body.target.as_deref().map(str::trim).filter(|s| !s.is_empty()).map(PathBuf::from);
    let profile = profile(&root);
    let prepared = tokio::task::spawn_blocking(move || {
        let movement = Movement::prepare(&root, target.as_deref())?;
        let total = movement.as_ref().filter(|m| m.copy).map_or(0, |m| tree_bytes(&m.source));
        Ok::<_, anyhow::Error>((permit, movement, total))
    }).await;
    let (permit, movement, total_bytes) = match prepared {
        Ok(Ok(ready)) => ready,
        Ok(Err(error)) => {
            if error.downcast_ref::<std::io::Error>().is_some_and(|e| e.kind() == std::io::ErrorKind::WouldBlock) {
                return refusal(StatusCode::CONFLICT, "busy", &format!("{error:#}"));
            }
            return refusal(StatusCode::BAD_REQUEST, "invalid_target", &format!("{error:#}"));
        }
        Err(e) => return refusal(StatusCode::INTERNAL_SERVER_ERROR, "storage_move_failed", &e.to_string()),
    };
    let job = MoveState { running: true, total_bytes, ..Default::default() };
    *profile.state() = job.clone();
    tokio::task::spawn_blocking(move || {
        let _permit = permit;
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            if let Some(movement) = movement {
                movement.run(&AtomicBool::new(false), &mut |done| profile.state().copied_bytes = done, &mut |_| Ok(()))?;
            }
            Ok::<_, anyhow::Error>(())
        }));
        *profile.state() = MoveState {
            error: match result {
                Ok(result) => result.err().map(|e| format!("{e:#}")),
                Err(_) => Some("storage worker panicked".to_string()),
            },
            ended_at: Some(std::time::UNIX_EPOCH.elapsed().unwrap_or_default().as_secs()),
            ..Default::default()
        };
    });
    (StatusCode::ACCEPTED, Json(serde_json::json!({ "ok": true, "job": job }))).into_response()
}

#[cfg(test)]
fn bytes_to_copy(repo_root: &Path, home: &Path) -> u64 {
    let real = current_dir(repo_root);
    if crate::setup::same_storage_volume(&real, home) { 0 } else { tree_bytes(&real) }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn studio(label: &str) -> (tempfile::TempDir, PathBuf) {
        let root = tempfile::tempdir().unwrap();
        let repo = root.path().join(label);
        fs::create_dir_all(repo.join("models/yue2-cpp")).unwrap();
        fs::write(repo.join("models/yue2-cpp/backbone.gguf"), b"weights").unwrap();
        fs::create_dir_all(repo.join("voices")).unwrap();
        fs::write(repo.join("voices/voice.wav"), b"voice").unwrap();
        (root, repo)
    }

    #[test]
    fn foreign_root_cannot_supply_dictionary_files() {
        let (_root, repo) = studio("unmanaged");
        let foreign = repo.parent().unwrap().join("other").join(HOME).join("models");
        fs::create_dir_all(&foreign).unwrap();
        let profile = repo.parent().unwrap().join("linked");
        fs::create_dir(&profile).unwrap();
        let models = profile.join("models");
        make_link(&foreign, &models).unwrap();
        assert!(reading_root(&profile, &models).is_err());
        remove_link(&models).unwrap();
    }

    #[test]
    fn status_before_and_after_a_move() {
        let (_root, repo) = studio("status");
        assert_eq!(current_dir(&repo), repo.join("models"));
        assert_eq!(tree_bytes(&repo.join("models")), 7);

        let elsewhere = repo.parent().unwrap().join("big disk");
        let home = check_place(&repo, &elsewhere).unwrap();
        fs::create_dir_all(home.join("models")).unwrap();
        fs::write(home.join("models/old.gguf"), b"old").unwrap();
        assert!(move_out(&repo, &home, &AtomicBool::new(false), &mut |_| {}).is_err());
        assert_eq!(current_dir(&repo), repo.join("models"), "a refused move keeps the folder in place");
        fs::remove_dir_all(home.join("models")).unwrap();

        fs::write(repo.join("models/yue2-cpp/backbone.gguf"), b"weights-longer").unwrap();
        move_out(&repo, &home, &AtomicBool::new(false), &mut |_| {}).unwrap();
        assert_eq!(reading_root(&repo, &repo.join("models")).unwrap(), home.join("models").canonicalize().unwrap());
        assert_eq!(fs::canonicalize(link_target(&repo.join("models")).unwrap()).unwrap(), fs::canonicalize(home.join("models")).unwrap());
        assert_eq!(fs::canonicalize(current_dir(&repo)).unwrap(), fs::canonicalize(home.join("models")).unwrap());
        assert_eq!(fs::read(repo.join("models/yue2-cpp/backbone.gguf")).unwrap(), b"weights-longer");
        assert_eq!(tree_bytes(&repo.join("models")), 14);
        assert_eq!(tree_bytes(&home.join("models")), 14);
        assert!(repo.join("voices/voice.wav").is_file(), "what the studio made stays where it was");

        move_back(&repo, &AtomicBool::new(false), &mut |_| {}).unwrap();
        assert!(link_target(&repo.join("models")).is_none());
        assert_eq!(current_dir(&repo), repo.join("models"));
        assert_eq!(fs::read(repo.join("models/yue2-cpp/backbone.gguf")).unwrap(), b"weights-longer");
        assert!(!home.join("models").exists(), "nothing of the folder stays at the chosen place");
    }

    #[test]
    fn validation_refuses_relative_inside_and_conflicting_targets() {
        let (_root, repo) = studio("validate");
        assert!(check_place(&repo, Path::new("relative")).unwrap_err().to_string().contains("full path"));
        assert!(check_place(&repo, &repo.join("inside")).unwrap_err().to_string().contains("inside the studio"));
        assert!(check_place(&repo, &repo.join("models").join("deep")).unwrap_err().to_string().contains("inside the studio"));
        let elsewhere = repo.parent().unwrap().join("elsewhere");
        let home = check_place(&repo, &elsewhere).unwrap();
        assert_eq!(home, elsewhere.join(HOME), "a folder of the studio is made inside the one picked");
        fs::create_dir_all(home.join("models")).unwrap();
        fs::write(home.join("models/theirs.bin"), b"x").unwrap();
        let error = move_out(&repo, &home, &AtomicBool::new(false), &mut |_| {}).unwrap_err().to_string();
        assert!(error.contains("not empty"), "{error}");
        assert_eq!(current_dir(&repo), repo.join("models"), "the folder stayed where it was");
        assert_eq!(fs::read(repo.join("models/yue2-cpp/backbone.gguf")).unwrap(), b"weights");
    }

    #[test]
    fn move_away_and_back_in_a_tempdir() {
        let (_root, repo) = studio("tempdir");
        let chosen = repo.parent().unwrap().join("second drive");
        let home = check_place(&repo, &chosen).unwrap();

        move_out(&repo, &home, &AtomicBool::new(false), &mut |_| {}).unwrap();
        assert_eq!(fs::read(repo.join("models/yue2-cpp/backbone.gguf")).unwrap(), b"weights", "the studio still reads it through the link");
        assert_eq!(fs::read(home.join("models/yue2-cpp/backbone.gguf")).unwrap(), b"weights");
        assert_eq!(tree_bytes(&repo.join("models")), 7);

        move_back(&repo, &AtomicBool::new(false), &mut |_| {}).unwrap();
        assert_eq!(fs::read(repo.join("models/yue2-cpp/backbone.gguf")).unwrap(), b"weights");
        assert!(link_target(&repo.join("models")).is_none());
        assert_eq!(tree_bytes(&repo.join("models")), 7);
        assert!(!home.join("models").exists());

        move_back(&repo, &AtomicBool::new(false), &mut |_| {}).unwrap();
        assert_eq!(current_dir(&repo), repo.join("models"));
    }

    #[test]
    fn a_stopped_copy_leaves_the_folder_where_it_is() {
        let (_root, repo) = studio("stop");
        let home = check_place(&repo, &repo.parent().unwrap().join("third")).unwrap();
        let cancel = AtomicBool::new(true);
        assert!(move_out(&repo, &home, &cancel, &mut |_| {}).is_err());
        assert!(link_target(&repo.join("models")).is_none(), "the link was never made");
        assert_eq!(fs::read(repo.join("models/yue2-cpp/backbone.gguf")).unwrap(), b"weights");
        assert!(!home.join("models").exists(), "nothing was published at the new place");
    }

    #[test]
    fn home_in_keeps_a_folder_already_named_for_the_studio() {
        let named = Path::new("C:/disk").join(HOME);
        assert_eq!(home_in(&named), named);
        assert_eq!(home_in(Path::new("C:/disk")), named);
    }

    #[test]
    fn bytes_to_copy_is_zero_when_nothing_moves() {
        let (_root, repo) = studio("bytes");
        assert_eq!(bytes_to_copy(&repo, &repo.parent().unwrap().join("x")), 0);
    }
}
