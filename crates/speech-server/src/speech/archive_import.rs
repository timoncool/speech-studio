//! One decision on the workspace volume; the voice receipt is only an index.
//! Register trusted roots at recovery, never resolve a path supplied by a receipt.
use super::jobs::SpeechPaths;
use crate::voices::{self, checked_zip::{portable_keys, private_stage, safe_name}};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::{self, File},
    io::{self, Write},
    path::{Path, PathBuf},
    sync::{LazyLock, Mutex},
};
use tempfile::TempDir;

#[cfg(test)]
mod tests;

const CLAIMS: &str = ".archive-claims";
const LOCKS: &str = ".archive-locks";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ImportState {
    Ordinary,
    Pending,
    Committed,
}

fn failure(path: &Path) -> impl Fn(io::Error) -> String + '_ {
    move |e| format!("{}: {e}", path.display())
}

fn exists(path: &Path) -> Result<bool, String> {
    match fs::symlink_metadata(path) {
        Ok(info) => {
            #[cfg(windows)]
            {
                use std::os::windows::fs::MetadataExt;
                if info.file_attributes() & 0x400 != 0 {
                    return Err(format!("{}: reparse point", path.display()));
                }
            }
            if !info.is_file() && !info.is_dir() {
                return Err(format!("{}: unexpected link or special file", path.display()));
            }
            Ok(true)
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(failure(path)(e)),
    }
}

#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq)]
struct Id(u64, u64);

fn identity(path: &Path, directory: bool) -> Result<Id, String> {
    let info = fs::symlink_metadata(path).map_err(failure(path))?;
    let invalid = || format!("{}: invalid import object", path.display());
    if !(if directory { info.is_dir() } else { info.is_file() }) {
        return Err(invalid());
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if !directory && info.nlink() != 1 {
            return Err(invalid());
        }
        Ok(Id(info.dev(), info.ino()))
    }
    #[cfg(windows)]
    {
        use std::os::windows::{fs::OpenOptionsExt, io::AsRawHandle};
        use windows_sys::Win32::Storage::FileSystem::{
            GetFileInformationByHandle, BY_HANDLE_FILE_INFORMATION, FILE_ATTRIBUTE_REPARSE_POINT,
            FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT,
        };
        let handle = File::options().read(true)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_BACKUP_SEMANTICS)
            .open(path).map_err(failure(path))?;
        let mut actual = BY_HANDLE_FILE_INFORMATION::default();
        // The handle and output buffer remain live for the duration of the call.
        if unsafe { GetFileInformationByHandle(handle.as_raw_handle(), &mut actual) } == 0 {
            return Err(failure(path)(io::Error::last_os_error()));
        }
        if actual.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT != 0
            || (!directory && actual.nNumberOfLinks != 1) {
            return Err(invalid());
        }
        Ok(Id(actual.dwVolumeSerialNumber.into(),
            (u64::from(actual.nFileIndexHigh) << 32) | u64::from(actual.nFileIndexLow)))
    }
}

fn directory(path: &Path) -> Result<(), String> {
    if !exists(path)? {
        fs::create_dir_all(path).map_err(failure(path))?;
    }
    identity(path, true)?;
    Ok(())
}

fn flush_dir(path: &Path) -> Result<(), String> {
    #[cfg(unix)]
    File::open(path).and_then(|file| file.sync_all()).map_err(failure(path))?;
    #[cfg(windows)]
    identity(path, true)?;
    Ok(())
}

fn move_exclusive(from: &Path, to: &Path) -> Result<(), String> {
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        use windows_sys::Win32::Storage::FileSystem::{MoveFileExW, MOVEFILE_WRITE_THROUGH};
        let wide = |p: &Path| p.as_os_str().encode_wide().chain([0]).collect::<Vec<_>>();
        let (source, target) = (wide(from), wide(to));
        // Both names are terminated and owned until MoveFileExW returns. Never replace.
        if unsafe { MoveFileExW(source.as_ptr(), target.as_ptr(), MOVEFILE_WRITE_THROUGH) } == 0 {
            return Err(failure(to)(io::Error::last_os_error()));
        }
    }
    #[cfg(unix)]
    {
        use std::ffi::{CString, c_char};
        let source = CString::new(from.as_os_str().as_encoded_bytes()).map_err(|e| e.to_string())?;
        let target = CString::new(to.as_os_str().as_encoded_bytes()).map_err(|e| e.to_string())?;
        #[cfg(target_os = "linux")]
        unsafe extern "C" {
            fn renameat2(a: i32, from: *const c_char, b: i32, to: *const c_char, flags: u32) -> i32;
        }
        #[cfg(target_os = "macos")]
        unsafe extern "C" {
            fn renamex_np(from: *const c_char, to: *const c_char, flags: u32) -> i32;
        }
        // RENAME_NOREPLACE / RENAME_EXCL also protect an empty foreign directory.
        #[cfg(target_os = "linux")]
        let result = unsafe { renameat2(-100, source.as_ptr(), -100, target.as_ptr(), 1) };
        #[cfg(target_os = "macos")]
        let result = unsafe { renamex_np(source.as_ptr(), target.as_ptr(), 4) };
        if result != 0 {
            return Err(failure(to)(io::Error::last_os_error()));
        }
    }
    Ok(())
}

fn transfer(from: &Path, to: &Path) -> Result<(), String> {
    move_exclusive(from, to)?;
    flush_dir(to.parent().ok_or("missing destination directory")?)?;
    flush_dir(from.parent().ok_or("missing source directory")?)
}

fn remove(path: &Path, dir: bool) -> Result<(), String> {
    if dir { fs::remove_dir(path) } else { fs::remove_file(path) }.map_err(failure(path))?;
    flush_dir(path.parent().ok_or("missing parent")?)
}

fn entries(path: &Path) -> Result<Vec<String>, String> {
    identity(path, true)?;
    fs::read_dir(path).map_err(failure(path))?.map(|entry| {
        entry.map_err(failure(path))?.file_name().into_string()
            .map_err(|_| format!("{}: invalid file name", path.display()))
    }).collect()
}

fn root_key(path: &Path) -> Result<String, String> {
    let id = identity(path, true)?;
    let canonical = path.canonicalize().map_err(failure(path))?;
    let hash = blake3::hash(canonical.as_os_str().as_encoded_bytes());
    Ok(format!("{}:{}:{hash}", id.0, id.1))
}

static ROOTS: LazyLock<Mutex<BTreeMap<String, PathBuf>>> = LazyLock::new(Default::default);

fn register(workspace: &Path, voices: &Path) -> Result<(String, String), String> {
    let ws = root_key(workspace)?;
    let library = root_key(voices)?;
    if ws == library {
        return Err("overlapping import roots".into());
    }
    let mut roots = ROOTS.lock().map_err(|_| "import roots unavailable")?;
    for (key, path) in [(&ws, workspace), (&library, voices)] {
        roots.insert(key.clone(), path.canonicalize().map_err(failure(path))?);
    }
    Ok((ws, library))
}

fn trusted(key: &str) -> Result<PathBuf, String> {
    let path = ROOTS.lock().map_err(|_| "import roots unavailable")?
        .get(key).cloned().ok_or("unregistered import root")?;
    if root_key(&path)? != key {
        return Err(format!("{}: import root changed", path.display()));
    }
    Ok(path)
}

fn project_keys(pid: &str) -> Result<BTreeSet<String>, String> {
    if !crate::platform::workspace::is_pid(pid) || !safe_name(pid) {
        return Err("invalid import project id".into());
    }
    Ok(BTreeSet::from([pid.to_ascii_lowercase()]))
}

fn family(name: &str) -> Result<BTreeSet<String>, String> {
    if !safe_name(name) || voices::check_name(name)? != name {
        return Err("invalid import voice name".into());
    }
    Ok(family_keys(name))
}

fn family_keys(name: &str) -> BTreeSet<String> {
    let mut keys = BTreeSet::from(portable_keys(name));
    if let Some((base, suffix)) = name.rsplit_once('.') {
        if portable_keys(suffix).iter().any(|key| matches!(
            key.to_ascii_lowercase().as_str(), "words" | "wav" | "flac" | "m4a" | "mp3" | "ogg"
        )) {
            keys.extend(portable_keys(base));
        }
    }
    keys
}

fn try_lock(path: &Path, shared: bool) -> Result<Option<File>, String> {
    if exists(path)? {
        identity(path, false)?;
    }
    let file = File::options().create(true).truncate(false).read(true).write(true)
        .open(path).map_err(failure(path))?;
    identity(path, false)?;
    match if shared { file.try_lock_shared() } else { file.try_lock() } {
        Ok(()) => Ok(Some(file)),
        Err(fs::TryLockError::WouldBlock) => Ok(None),
        Err(e) => Err(format!("{}: {e}", path.display())),
    }
}

fn lock(path: &Path) -> Result<File, String> {
    try_lock(path, false)?.ok_or_else(|| format!("{}: import busy", path.display()))
}

#[must_use]
pub(crate) struct WriteGuard(Vec<File>);

fn lock_path(dir: &Path, key: &str) -> PathBuf {
    dir.join(blake3::hash(key.as_bytes()).to_hex().as_str())
}

fn reserve(root: &Path, keys: &BTreeSet<String>) -> Result<WriteGuard, String> {
    directory(root)?;
    let dir = root.join(LOCKS);
    directory(&dir)?;
    let mut guards = Vec::new();
    for key in keys {
        guards.push(lock(&lock_path(&dir, key))?);
    }
    Ok(WriteGuard(guards))
}

// These guards precede the project writer/lifecycle/saves or the voice .work locks.
// Committed claims do not block subsequent edits; cleanup never touches committed data.
pub(crate) fn project_write_guard(workspace: &Path, pid: &str) -> Result<WriteGuard, String> {
    let guard = reserve(workspace, &project_keys(pid)?)?;
    if project_state(workspace, pid)? == ImportState::Pending {
        return Err(format!("{pid}: import pending"));
    }
    Ok(guard)
}

pub(crate) fn voice_write_guard(voices_dir: &Path, name: &str) -> Result<WriteGuard, String> {
    let guard = reserve(voices_dir, &family(name)?)?;
    if voice_state(voices_dir, name)? == ImportState::Pending {
        return Err(format!("{name}: import pending"));
    }
    Ok(guard)
}

#[derive(Serialize, Deserialize, Debug, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
struct Stamp {
    id: Id,
    data: Option<(u64, std::time::SystemTime, String)>,
}

type Tree = BTreeMap<String, Stamp>;

fn stamp(path: &Path, sync: bool) -> Result<Stamp, String> {
    let id = identity(path, false)?;
    let mut file = File::options().read(true).write(sync).open(path).map_err(failure(path))?;
    if sync {
        file.sync_all().map_err(failure(path))?;
    }
    let info = file.metadata().map_err(failure(path))?;
    let mut hash = blake3::Hasher::new();
    io::copy(&mut file, &mut hash).map_err(failure(path))?;
    Ok(Stamp { id, data: Some((info.len(), info.modified().map_err(failure(path))?, hash.finalize().to_string())) })
}

fn scan(dir: &Path, prefix: &str, tree: &mut Tree, sync: bool) -> Result<(), String> {
    if prefix.matches('/').count() > 2 {
        return Err(format!("{}: unexpected import depth", dir.display()));
    }
    tree.insert(prefix.to_owned(), Stamp { id: identity(dir, true)?, data: None });
    for name in entries(dir)? {
        let file = dir.join(&name);
        let key = format!("{prefix}/{name}");
        if file.symlink_metadata().map_err(failure(&file))?.is_dir() {
            scan(&file, &key, tree, sync)?;
        } else {
            tree.insert(key, stamp(&file, sync)?);
        }
    }
    if sync { flush_dir(dir)?; }
    Ok(())
}

fn snapshot(dir: &Path, sync: bool) -> Result<Tree, String> {
    let mut tree = Tree::new();
    scan(dir, "", &mut tree, sync)?;
    Ok(tree)
}

fn check(path: &Path, expected: &Stamp) -> Result<(), String> {
    let changed = || format!("{}: import identity changed", path.display());
    if identity(path, expected.data.is_none())? != expected.id {
        return Err(changed());
    }
    if let Some((len, time, _)) = &expected.data {
        let info = fs::metadata(path).map_err(failure(path))?;
        if info.len() != *len || info.modified().map_err(failure(path))? != *time {
            return Err(changed());
        }
    }
    Ok(())
}

#[derive(Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
struct Plan {
    operation: String,
    workspace: String,
    voices: String,
    pid: String,
    added: BTreeSet<String>,
    reused: BTreeMap<String, String>,
    existing: Tree,
    project_stage: String,
    project_parent: Id,
    voice_stage: String,
    project: Tree,
    files: Tree,
    authority: Id,
    mirror: Id,
}

fn voice_keys<'a>(names: impl Iterator<Item = &'a String>) -> Result<BTreeSet<String>, String> {
    let mut keys = BTreeSet::new();
    for name in names {
        keys.extend(family(name)?);
    }
    Ok(keys)
}

fn owner(file: &str) -> Option<&str> {
    let (stem, _) = file.rsplit_once('.')?;
    Some(stem)
}

impl Plan {
    fn validate(&self) -> Result<(), String> {
        project_keys(&self.pid)?;
        let mut keys = BTreeSet::new();
        for name in self.added.iter().chain(self.reused.keys()) {
            let aliases = family(name)?;
            if !keys.is_disjoint(&aliases) {
                return Err(format!("{name}: ambiguous import family"));
            }
            keys.extend(aliases);
        }
        for name in [&self.project_stage, &self.voice_stage] {
            if !name.strip_prefix(".speech-import-").is_some_and(safe_name) {
                return Err("invalid private stage".into());
            }
        }
        for tree in [&self.files, &self.project] {
            if !tree.get("").is_some_and(|s| s.data.is_none()) {
                return Err("missing stage identity".into());
            }
            for key in tree.keys().filter(|key| !key.is_empty()) {
                let relative = key.strip_prefix('/').ok_or("invalid staged path")?;
                if !relative.split('/').all(|part| part == ".project.rev" || safe_name(part)) {
                    return Err(format!("invalid staged path: {key}"));
                }
            }
        }
        if !self.project.contains_key("/project.json") || !self.project.contains_key("/.project.rev") {
            return Err("incomplete import project".into());
        }
        let mut audio = BTreeSet::new();
        for (file, stamp) in self.voice_files() {
            if let Some((stem, ext)) = file.rsplit_once('.') {
                if matches!(ext, "wav" | "mp3" | "ogg" | "flac" | "m4a") {
                    audio.insert(stem.to_owned());
                }
            }
            if !safe_name(file) || stamp.data.is_none() ||
                !owner(file).is_some_and(|stem| self.added.contains(stem)
                    || stem.rsplit_once('.').is_some_and(|(base, _)| self.added.contains(base))) {
                return Err(format!("{file}: invalid import member"));
            }
        }
        if audio != self.added {
            return Err("incomplete staged voice family".into());
        }
        Ok(())
    }

    fn voice_files(&self) -> impl Iterator<Item = (&str, &Stamp)> {
        self.files.iter().filter_map(|(key, value)| key.strip_prefix('/').map(|file| (file, value)))
    }

    fn record(&self, root: &Path, phase: &str) -> PathBuf {
        root.join(CLAIMS).join(format!("{}.{phase}", self.operation))
    }

    fn verify(&self, root: &Path, phase: &str) -> Result<(), String> {
        let file = self.record(root, phase);
        if read_plan(&file, phase)? != *self {
            return Err(format!("{}: inconsistent import receipts", file.display()));
        }
        Ok(())
    }

    fn transition(&self, workspace: &Path, from: &str, to: &str) -> Result<(), String> {
        self.verify(workspace, from)?;
        transfer(&self.record(workspace, from), &self.record(workspace, to))
    }

    fn decision(&self) -> Result<ImportState, String> {
        let ws = trusted(&self.workspace)?;
        let library = trusted(&self.voices)?;
        identity(&ws.join(CLAIMS), true)?;
        identity(&library.join(CLAIMS), true)?;
        let mut state = None;
        for phase in ["open", "pending", "aborted", "committed"] {
            if exists(&self.record(&ws, phase))? {
                self.verify(&ws, phase)?;
                if state.is_some() {
                    return Err("ambiguous import decision".into());
                }
                state = Some(phase);
            }
        }
        let phase = state.ok_or("missing import decision")?;
        if phase == "pending" || exists(&self.record(&library, "claim"))? {
            self.verify(&library, "claim")?;
        }
        Ok(if phase == "committed" { ImportState::Committed } else { ImportState::Pending })
    }
}

fn read_plan(file: &Path, phase: &str) -> Result<Plan, String> {
    let id = identity(file, false)?;
    let invalid = || format!("{}: invalid import claim", file.display());
    let bytes = fs::read(file).map_err(failure(file))?;
    let (checksum, json) = bytes.split_at_checked(32).ok_or_else(invalid)?;
    if blake3::hash(json).as_bytes() != checksum {
        return Err(invalid());
    }
    let plan: Plan = serde_json::from_slice(json).map_err(|e| format!("{}: {e}", file.display()))?;
    if plan.operation.len() != 32 || !plan.operation.bytes().all(|b| b.is_ascii_hexdigit())
        || file.file_stem().and_then(|s| s.to_str()) != Some(plan.operation.as_str())
        || id != (if phase == "claim" { plan.mirror } else { plan.authority }) {
        return Err(invalid());
    }
    plan.validate()?;
    Ok(plan)
}

fn records(root: &Path, voice: bool) -> Result<Vec<(Plan, String)>, String> {
    let dir = root.join(CLAIMS);
    if !exists(root)? || !exists(&dir)? {
        return Ok(Vec::new());
    }
    let key = root_key(root)?;
    let mut plans = Vec::new();
    for name in entries(&dir)? {
        let (_, phase) = name.rsplit_once('.').ok_or("invalid import receipt")?;
        if !(if voice { phase == "claim" } else { matches!(phase, "open" | "pending" | "committed" | "aborted") }) {
            return Err(format!("{}: unexpected receipt {name}", dir.display()));
        }
        let plan = read_plan(&dir.join(&name), phase)?;
        if (if voice { &plan.voices } else { &plan.workspace }) != &key {
            return Err(format!("{}: wrong import root", dir.display()));
        }
        plans.push((plan, phase.to_owned()));
    }
    Ok(plans)
}

fn lookup(root: &Path, keys: &BTreeSet<String>, voice: bool) -> Result<ImportState, String> {
    let mut state = ImportState::Ordinary;
    for (plan, _) in records(root, voice)? {
        let claimed = if voice { voice_keys(plan.added.iter())? } else { project_keys(&plan.pid)? };
        if !keys.is_disjoint(&claimed) {
            if state != ImportState::Ordinary {
                return Err(format!("{}: overlapping import claims", root.display()));
            }
            state = plan.decision()?;
        }
    }
    Ok(state)
}

pub(crate) fn project_state(workspace: &Path, pid: &str) -> Result<ImportState, String> {
    lookup(workspace, &project_keys(pid)?, false)
}

pub(crate) fn voice_state(voices_dir: &Path, name: &str) -> Result<ImportState, String> {
    lookup(voices_dir, &family(name)?, true)
}

fn selected(root: &Path, keys: &BTreeSet<String>) -> Result<BTreeSet<String>, String> {
    let mut files = BTreeSet::new();
    if keys.is_empty() { return Ok(files); }
    for file in entries(root)? {
        if file.starts_with('.') { continue; }
        if let Some(stem) = owner(&file) {
            if !family_keys(stem).is_disjoint(keys) {
                if !safe_name(&file) {
                    return Err(format!("{file}: invalid voice file"));
                }
                files.insert(file);
            }
        }
    }
    Ok(files)
}

pub(super) struct Destination {
    snapshot: PreparedSnapshot,
    voices: Option<voices::http::PreparedVoiceArchive>,
}

#[derive(PartialEq, Eq)]
struct PreparedSnapshot {
    workspace: String,
    library: Option<String>,
    project: Tree,
    reused: Tree,
    originals: Tree,
    renamed_keys: BTreeSet<String>,
    occupied: Tree,
}

fn members(root: &Path, keys: &BTreeSet<String>) -> Result<Tree, String> {
    selected(root, keys)?.into_iter().map(|name| {
        let value = stamp(&root.join(&name), false)?;
        Ok((name, value))
    }).collect()
}

impl Destination {
    pub(super) fn capture(
        paths: &SpeechPaths, project: &Path, voices: Option<voices::http::PreparedVoiceArchive>,
    ) -> Result<Self, String> {
        let snapshot = PreparedSnapshot::capture(paths, project, voices.as_ref())?;
        Ok(Self { snapshot, voices })
    }

    pub(super) fn voices(&self) -> Option<&voices::http::PreparedVoiceArchive> {
        self.voices.as_ref()
    }
}

impl PreparedSnapshot {
    fn capture(
        paths: &SpeechPaths, project: &Path, voices: Option<&voices::http::PreparedVoiceArchive>,
    ) -> Result<Self, String> {
        let mut destination = Self {
            workspace: root_key(&paths.workspace)?, library: None, project: snapshot(project, false)?,
            reused: Tree::new(), originals: Tree::new(),
            renamed_keys: BTreeSet::new(), occupied: Tree::new(),
        };
        if let Some(plan) = voices {
            let root = &paths.voices_dir;
            destination.library = Some(root_key(root)?);
            let added = voice_keys(plan.added.iter().map(|(_, name)| name))?;
            let reused = voice_keys(plan.reused.keys())?;
            for (source, target) in &plan.added {
                let base = voices::sanitize(source);
                if base != *target {
                    destination.renamed_keys.extend(family_keys(&base));
                }
            }
            if !destination.renamed_keys.is_empty()
                && lookup(root, &destination.renamed_keys, true)? == ImportState::Pending {
                return Err("voice_source_changed".into());
            }
            destination.occupied = members(root, &destination.renamed_keys)?;
            let originals = root.join(".originals");
            if !selected(root, &added)?.is_empty() {
                return Err("voice_source_changed".into());
            }
            destination.reused = members(root, &reused)?;
            if exists(&originals)? {
                if !selected(&originals, &added)?.is_empty() {
                    return Err("voice_source_changed".into());
                }
                let keys = reused.union(&destination.renamed_keys).cloned().collect();
                destination.originals = members(&originals, &keys)?;
            }
        }
        Ok(destination)
    }

    fn verify(
        &self, paths: &SpeechPaths, project: &Path, voices: Option<&voices::http::PreparedVoiceArchive>,
    ) -> Result<(), String> {
        if Self::capture(paths, project, voices)? != *self {
            return Err("prepared import identity changed".into());
        }
        Ok(())
    }
}

fn capture_reused(root: &Path, mirror: &Path, keys: &BTreeSet<String>) -> Result<Tree, String> {
    let mut existing = Tree::new();
    for file in selected(root, keys)? {
        let path = root.join(&file);
        let original = stamp(&path, false)?;
        let copy = mirror.join(&file);
        fs::copy(&path, &copy).map_err(failure(&copy))?;
        if stamp(&copy, false)?.data.as_ref().map(|d| &d.2) != original.data.as_ref().map(|d| &d.2) {
            return Err(format!("{file}: reused voice changed"));
        }
        existing.insert(file, original);
    }
    Ok(existing)
}

fn acquire_voices(root: &Path, plan: &Plan, keys: &BTreeSet<String>) -> Result<WriteGuard, String> {
    let names: BTreeSet<_> = plan.added.iter().chain(plan.reused.keys()).collect();
    let mut guard = reserve(root, keys)?;
    if !names.is_empty() {
        let work = root.join(".work");
        directory(&work)?;
        guard.0.push(lock(&work.join(".archive-import.lock"))?);
        for name in names {
            let path = work.join(format!("{name}.lock"));
            let pin = try_lock(&path, plan.reused.contains_key(name))?
                .ok_or_else(|| format!("{}: voice busy", path.display()))?;
            let pending = work.join(format!("{name}.pending"));
            if exists(&pending)? {
                identity(&pending, false)?;
                if fs::metadata(&pending).map_err(failure(&pending))?.len() != 0 {
                    return Err(format!("{}: voice publication pending", pending.display()));
                }
            }
            guard.0.push(pin);
        }
    }
    Ok(guard)
}

fn check_tree(root: &Path, tree: &Tree) -> Result<(), String> {
    for (key, expected) in tree {
        let path = key.strip_prefix('/').map_or_else(|| root.to_owned(), |part| root.join(part));
        check(&path, expected)?;
        if expected.data.is_none() {
            for child in entries(&path)? {
                if !tree.contains_key(&format!("{key}/{child}")) {
                    return Err(format!("{}: unexpected import member {child}", path.display()));
                }
            }
        }
    }
    Ok(())
}

fn check_legacy(workspace: &Path, pid: &str) -> Result<(), String> {
    for suffix in ["rev", "deleted"] {
        let path = workspace.join(format!(".{pid}.{suffix}"));
        if exists(&path)? {
            return Err(format!("{}: foreign project reservation", path.display()));
        }
    }
    Ok(())
}

fn vacant_project(ws: &Path, pid: &str) -> Result<(), String> {
    check_legacy(ws, pid)?;
    let target = ws.join(pid);
    if exists(&target)? || project_state(ws, pid)? != ImportState::Ordinary
        || crate::app::project_revision_at(&target)? != 0 {
        return Err(format!("{pid}: project already exists or reserved"));
    }
    Ok(())
}

impl Plan {
    fn verify_pair(&self, ws: &Path, library: &Path, installed: bool) -> Result<(), String> {
        if root_key(ws)? != self.workspace || root_key(library)? != self.voices {
            return Err("import roots changed".into());
        }
        let parent = ws.join(&self.project_stage);
        if identity(&parent, true)? != self.project_parent {
            return Err(format!("{}: private project changed", parent.display()));
        }
        let target = ws.join(&self.pid);
        check_legacy(ws, &self.pid)?;
        if !installed {
            if exists(&target)? {
                return Err(format!("{}: occupied project", target.display()));
            }
            check_tree(&parent.join(&self.pid), &self.project)?;
            check_tree(&library.join(&self.voice_stage), &self.files)?;
        } else {
            check_tree(&target, &self.project)?;
            for (file, stamp) in self.voice_files() {
                check(&library.join(file), stamp)?;
            }
        }
        let all = voice_keys(self.added.iter().chain(self.reused.keys()))?;
        let mut expected: BTreeSet<_> = self.existing.keys().cloned().collect();
        if installed {
            expected.extend(self.voice_files().map(|(file, _)| file.to_owned()));
        }
        if selected(library, &all)? != expected {
            return Err("voice_source_changed".into());
        }
        for (file, expected) in &self.existing {
            if stamp(&library.join(file), false)? != *expected {
                return Err("voice_source_changed".into());
            }
        }
        Ok(())
    }
}

#[cfg(test)]
fn boundary(point: &'static str) -> Result<(), String> {
    voices::checked_zip::failpoint(point)
}

#[cfg(test)]
pub(super) fn coordinate(
    paths: &SpeechPaths, pid: &str, project_stage: TempDir,
    voices: Option<voices::http::PreparedVoiceArchive>,
    finish: impl FnOnce(&SpeechPaths) -> Result<(), String>,
) -> Result<(), String> {
    publish(paths, pid, project_stage, voices, None, finish)
}

pub(super) fn coordinate_prepared(
    paths: &SpeechPaths, pid: &str, project_stage: TempDir,
    destination: Destination, finish: impl FnOnce(&SpeechPaths) -> Result<(), String>,
) -> Result<(), String> {
    publish(paths, pid, project_stage, destination.voices, Some(destination.snapshot), finish)
}

fn publish(
    paths: &SpeechPaths, pid: &str, project_stage: TempDir,
    voices: Option<voices::http::PreparedVoiceArchive>, destination: Option<PreparedSnapshot>,
    finish: impl FnOnce(&SpeechPaths) -> Result<(), String>,
) -> Result<(), String> {
    project_keys(pid)?;
    let ws = &paths.workspace;
    let library = &paths.voices_dir;
    if project_stage.path().parent() != Some(ws.as_path()) {
        return Err("wrong project staging volume".into());
    }
    vacant_project(ws, pid)?;
    let project_parent = identity(project_stage.path(), true)?;
    let project = project_stage.path().join(pid);
    let project_id = identity(&project, true)?;
    if let Some(owner) = &destination {
        owner.verify(paths, &project, voices.as_ref())?;
    }
    let single = destination.as_ref().filter(|owner| owner.library.is_none());
    let mirror_root = if single.is_some() {
        project_stage.path()
    } else {
        directory(library)?;
        library.as_path()
    };
    let mirror = private_stage(Some(mirror_root))?;
    let mut added = BTreeSet::new();
    let mut reused = BTreeMap::new();
    let mut existing = Tree::new();
    if let Some(prepared) = voices {
        added.extend(prepared.added.iter().map(|(_, target)| target.clone()));
        reused = prepared.reused.clone();
        existing = capture_reused(library, mirror.path(), &voice_keys(reused.keys())?)?;
        // The archive API owns its private files. Materialize and verify them
        // using that API in a closed library, including the revision pins.
        voices::http::commit_voice_archive(mirror.path(), prepared, |_, _| Ok(()))?;
    }
    finish(&SpeechPaths {
        workspace: project_stage.path().to_owned(),
        voices_dir: mirror.path().to_owned(),
        repo_root: paths.repo_root.clone(),
        models_root: paths.models_root.clone(),
    })?;
    if identity(project_stage.path(), true)? != project_parent || identity(&project, true)? != project_id {
        return Err("private project replaced".into());
    }
    let marker = project.join(".project.rev");
    File::create_new(&marker).and_then(|mut f| f.write_all(b"1")).map_err(failure(&marker))?;
    let staged = snapshot(&project, true)?;
    if let Some(owner) = &destination {
        // Finalization can rewrite the document and dictionary, but never the verified media.
        let resources = |key: &str| !matches!(key, "/project.json" | "/dictionary.json" | "/.project.rev");
        if !owner.project.iter().filter(|(key, _)| resources(key))
            .eq(staged.iter().filter(|(key, _)| resources(key))) {
            return Err("prepared project resources changed".into());
        }
    }
    if !staged.get("/project.json").is_some_and(|file| file.data.is_some()) {
        return Err("missing staged project document".into());
    }
    if let Some(owner) = single {
        // With no library contribution the no-replace directory move itself is the decision.
        mirror.close().map_err(failure(ws))?;
        flush_dir(project_stage.path())?;
        return crate::AppState::with_import_writer(ws, pid, || {
            super::storage::with_project_lock(ws, pid, || {
                vacant_project(ws, pid)?;
                if owner.workspace != root_key(ws)? {
                    return Err("import workspace changed".into());
                }
                check_tree(&project, &staged)?;
                #[cfg(test)]
                boundary("before-decision")?;
                crate::jobs::check_cancelled()?;
                move_exclusive(&project, &ws.join(pid))?;
                if let Err(error) = flush_dir(ws).and_then(|()| flush_dir(project_stage.path())) {
                    tracing::error!("committed project directory sync: {error}");
                }
                crate::AppState::archive_published(ws, pid, false);
                Ok(())
            })
        });
    }
    let (workspace, voices_key) = register(ws, library)?;
    let voice_stage = private_stage(Some(library))?;
    for name in selected(mirror.path(), &voice_keys(added.iter())?)? {
        transfer(&mirror.path().join(&name), &voice_stage.path().join(&name))?;
    }
    mirror.close().map_err(failure(library))?;
    let files = snapshot(voice_stage.path(), true)?;
    flush_dir(project_stage.path())?;
    for root in [ws, library] {
        directory(&root.join(CLAIMS))?;
        flush_dir(root)?;
    }
    let mut authority = tempfile::NamedTempFile::new_in(ws).map_err(failure(ws))?;
    let mut receipt = tempfile::NamedTempFile::new_in(library).map_err(failure(library))?;
    let stage_name = |dir: &TempDir| dir.path().file_name().and_then(|s| s.to_str())
        .map(str::to_owned).ok_or("invalid private stage");
    let plan = Plan {
        operation: uuid::Uuid::new_v4().simple().to_string(),
        workspace, voices: voices_key, pid: pid.to_owned(), added, reused, existing,
        project_stage: stage_name(&project_stage)?,
        project_parent,
        voice_stage: stage_name(&voice_stage)?,
        project: staged, files,
        authority: identity(authority.path(), false)?,
        mirror: identity(receipt.path(), false)?,
    };
    plan.validate()?;
    let json = serde_json::to_vec(&plan).map_err(|e| e.to_string())?;
    for tmp in [&mut authority, &mut receipt] {
        tmp.write_all(blake3::hash(&json).as_bytes()).and_then(|()| tmp.write_all(&json))
            .and_then(|()| tmp.as_file().sync_all()).map_err(failure(tmp.path()))?;
    }

    let _project = project_write_guard(ws, pid)?;
    vacant_project(ws, pid)?;
    super::storage::with_project_lock(ws, pid, || {
        vacant_project(ws, pid)?;
        let mut keys = voice_keys(plan.added.iter().chain(plan.reused.keys()))?;
        if let Some(owner) = &destination {
            keys.extend(owner.renamed_keys.iter().cloned());
        }
        let _voices = acquire_voices(library, &plan, &keys)?;
        if let Some(owner) = &destination {
            if owner.workspace != plan.workspace || owner.library.as_ref() != Some(&plan.voices)
                || owner.reused != plan.existing {
                return Err("prepared import destination changed".into());
            }
            if members(library, &owner.renamed_keys)? != owner.occupied {
                return Err("voice_source_changed".into());
            }
            let originals = library.join(".originals");
            let current = if exists(&originals)? {
                members(&originals, &keys)?
            } else {
                Tree::new()
            };
            if current != owner.originals {
                return Err("voice_source_changed".into());
            }
        }
        if lookup(library, &keys, true)? != ImportState::Ordinary {
            return Err("voice import claim already exists".into());
        }
        plan.verify_pair(ws, library, false)?;
        let authority = authority.into_temp_path();
        let receipt = receipt.into_temp_path();
        move_exclusive(&authority, &plan.record(ws, "open"))?;
        let _ = project_stage.keep();
        let _ = voice_stage.keep();
        #[cfg(test)]
        let interrupted = std::cell::Cell::new(false);
        #[cfg(test)]
        let interrupt = |point| boundary(point).inspect_err(|_| interrupted.set(true));
        let install = || -> Result<(), String> {
            flush_dir(&ws.join(CLAIMS))?;
            flush_dir(ws)?;
            #[cfg(test)]
            interrupt("workspace-claim")?;
            transfer(&receipt, &plan.record(library, "claim"))?;
            #[cfg(test)]
            interrupt("voice-claim")?;
            plan.verify(library, "claim")?;
            plan.transition(ws, "open", "pending")?;
            #[cfg(test)]
            interrupt("prepared")?;
            for (file, expected) in plan.voice_files() {
                let source = library.join(&plan.voice_stage).join(file);
                check(&source, expected)?;
                transfer(&source, &library.join(file))?;
                #[cfg(test)]
                interrupt("voice-file")?;
                #[cfg(test)]
                boundary("move-voice")?;
            }
            #[cfg(test)]
            boundary("move-project")?;
            transfer(&project, &ws.join(pid))?;
            #[cfg(test)]
            interrupt("project-dir")?;
            plan.verify_pair(ws, library, true)?;
            plan.verify(library, "claim")?;
            plan.verify(ws, "pending")?;
            #[cfg(test)]
            boundary("before-decision")?;
            crate::jobs::check_cancelled()?;
            move_exclusive(&plan.record(ws, "pending"), &plan.record(ws, "committed"))
        };
        if let Err(error) = install() {
            #[cfg(test)]
            if interrupted.get() {
                return Err(error);
            }
            let phase = if exists(&plan.record(ws, "open"))? { "open" } else { "pending" };
            return match plan.resolve(ws, library, phase) {
                Ok(()) => Err(error),
                Err(cause) => Err(format!("{error}; import recovery required: {cause}")),
            };
        }
        let synced = flush_dir(&ws.join(CLAIMS));
        #[cfg(test)]
        if let Err(stop) = boundary("committed") {
            if destination.is_none() {
                return Err(stop);
            }
            drop(_voices);
            crate::AppState::archive_published(ws, pid, !plan.added.is_empty());
            return Ok(());
        }
        match synced {
            Err(error) => tracing::error!("committed archive decision sync: {error}"),
            Ok(()) => {
                if let Err(error) = plan.cleanup(ws, library, "committed") {
                    tracing::warn!("committed import cleanup: {error}");
                }
            }
        }
        drop(_voices);
        crate::AppState::archive_published(ws, pid, !plan.added.is_empty());
        Ok(())
    })
}

fn clear_stage(root: &Path, tree: &Tree) -> Result<(), String> {
    if !exists(root)? { return Ok(()); }
    let remaining = snapshot(root, false)?;
    for (key, stamp) in &remaining {
        if tree.get(key) != Some(stamp) {
            return Err(format!("{}{key}: unrecognized private object", root.display()));
        }
    }
    for (key, stamp) in remaining.iter().rev() {
        let path = key.strip_prefix('/').map_or_else(|| root.to_owned(), |part| root.join(part));
        check(&path, stamp)?;
        remove(&path, stamp.data.is_none())?;
    }
    Ok(())
}

impl Plan {
    fn resolve(&self, ws: &Path, library: &Path, phase: &str) -> Result<(), String> {
        self.verify(ws, phase)?;
        self.decision()?;
        match phase {
            "pending" => self.rollback(ws, library)?,
            "open" => self.transition(ws, "open", "aborted")?,
            "aborted" | "committed" => return self.cleanup(ws, library, phase),
            _ => return Err("unknown import decision".into()),
        }
        self.cleanup(ws, library, "aborted")
    }

    fn rollback(&self, ws: &Path, library: &Path) -> Result<(), String> {
        check_legacy(ws, &self.pid)?;
        let parent = ws.join(&self.project_stage);
        let stage = library.join(&self.voice_stage);
        if identity(&parent, true)? != self.project_parent || identity(&stage, true)? != self.files[""].id {
            return Err("import stage replaced".into());
        }
        let private = parent.join(&self.pid);
        let live = ws.join(&self.pid);
        let published = exists(&live)?;
        if published == exists(&private)?
            || snapshot(if published { &live } else { &private }, false)? != self.project {
            return Err(format!("{}: cannot prove project ownership", live.display()));
        }
        let mut moves = Vec::new();
        for (file, expected) in self.voice_files() {
            let source = library.join(file);
            let target = stage.join(file);
            let installed = exists(&source)?;
            if installed == exists(&target)?
                || &stamp(if installed { &source } else { &target }, false)? != expected {
                return Err(format!("{}: cannot prove voice ownership", source.display()));
            }
            if installed {
                moves.push((source, target, expected));
            }
        }
        if published {
            check(&live, &self.project[""])?;
            transfer(&live, &private)?;
        }
        for (source, target, expected) in moves {
            check(&source, expected)?;
            transfer(&source, &target)?;
        }
        self.transition(ws, "pending", "aborted")
    }

    fn cleanup(&self, ws: &Path, library: &Path, phase: &str) -> Result<(), String> {
        self.verify(ws, phase)?;
        let stage = library.join(&self.voice_stage);
        let parent = ws.join(&self.project_stage);
        if exists(&stage)? {
            check(&stage, &self.files[""])?;
            if phase == "committed" {
                remove(&stage, true)?;
            } else {
                clear_stage(&stage, &self.files)?;
            }
        }
        if exists(&parent)? {
            if identity(&parent, true)? != self.project_parent {
                return Err(format!("{}: foreign stage", parent.display()));
            }
            if phase != "committed" {
                clear_stage(&parent.join(&self.pid), &self.project)?;
            }
            remove(&parent, true)?;
        }
        let mirror = self.record(library, "claim");
        if exists(&mirror)? {
            self.verify(library, "claim")?;
            remove(&mirror, false)?;
        }
        #[cfg(test)]
        boundary("voice-clean")?;
        self.verify(ws, phase)?;
        remove(&self.record(ws, phase), false)
    }
}

pub(crate) fn recover_imports(workspace: &Path, voices_dir: &Path) -> Result<(), String> {
    let projects = records(workspace, false)?;
    let voices = records(voices_dir, true)?;
    if projects.is_empty() && voices.is_empty() {
        if exists(workspace)? && exists(voices_dir)? {
            register(workspace, voices_dir)?;
        }
        return Ok(());
    }
    let (ws, library) = register(workspace, voices_dir)?;
    let mut pids = BTreeSet::new();
    let mut claimed = BTreeSet::new();
    for (plan, phase) in &projects {
        if plan.workspace != ws || plan.voices != library || !pids.insert(plan.pid.to_ascii_lowercase()) {
            return Err(format!("{}: conflicting import roots or pid", plan.operation));
        }
        // Once cleanup removes the mirror, another import can own the same family.
        if matches!(phase.as_str(), "aborted" | "committed") && !exists(&plan.record(voices_dir, "claim"))? {
            continue;
        }
        for key in voice_keys(plan.added.iter())? {
            if !claimed.insert(key) {
                return Err(format!("{}: overlapping voice claims", plan.operation));
            }
        }
    }
    for (mirror, _) in voices {
        if !projects.iter().any(|(plan, _)| plan == &mirror) {
            return Err(format!("{}: orphan voice claim", mirror.operation));
        }
    }
    let locks = workspace.join(LOCKS);
    identity(&locks, true)?;
    let mut errors = Vec::new();
    for (plan, phase) in projects {
        let recover = || {
            let Some(_project) = try_lock(&lock_path(&locks, &plan.pid.to_ascii_lowercase()), false)? else {
                return Ok(());
            };
            let keys = voice_keys(plan.added.iter().chain(plan.reused.keys()))?;
            let _voices = acquire_voices(voices_dir, &plan, &keys)?;
            plan.resolve(workspace, voices_dir, &phase)
        };
        if let Err(error) = recover() {
            errors.push(format!("{}: {error}", plan.operation));
        }
    }
    if errors.is_empty() { Ok(()) } else { Err(errors.join("; ")) }
}
