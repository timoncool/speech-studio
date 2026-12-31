use std::{
    collections::HashMap,
    fs,
    io::{self, Read},
    path::{Path, PathBuf},
    sync::{Arc, LazyLock, Mutex, RwLock},
};

use serde_json::json;

use super::{context, events};
use crate::platform::{fs::write_atomic, workspace::is_pid};
use crate::speech::archive_import::{self, ImportState};

mod floor;

pub(crate) const PROJECT_CHANGED: &str = "project_changed";
const MAX_REVISION: u64 = (1 << 53) - 1;
const MARKER: &str = ".project.rev";

#[derive(Clone)]
pub(super) struct Workspace(pub PathBuf);

tokio::task_local! { static IMPORT_WRITER: (PathBuf, bool); }

impl super::AppState {
    pub(crate) fn publish_at_revision<T>(
        dir: &Path, expected: u64, publish: impl FnOnce() -> Result<T, String>,
    ) -> Result<T, String> {
        let files = Files::open(dir)?;
        let _available = files.available()?;
        let mut saves = files.state.saves.lock().unwrap_or_else(|p| p.into_inner());
        if saves.observe(&files)? != expected || !dir.join("project.json").is_file() {
            return Err(PROJECT_CHANGED.into());
        }
        publish()
    }

    pub(crate) const IMPORT_PENDING: &'static str = "import_pending";

    pub(crate) fn check_import(workspace: &Path, pid: &str) -> Result<(), String> {
        if !is_pid(pid) {
            return Err(format!("bad project id {pid}"));
        }
        match archive_import::project_state(workspace, pid) {
            Ok(ImportState::Pending) => Err(Self::IMPORT_PENDING.into()),
            Ok(ImportState::Ordinary | ImportState::Committed) => Ok(()),
            Err(error) => Err(format!("{}: {error}", workspace.join(pid).display())),
        }
    }

    // Coordinate takes the import reservation before the Speech writer. Nested
    // revision publication must reuse that reservation, never take it in reverse.
    pub(crate) fn with_import_writer<T>(
        workspace: &Path, pid: &str, operation: impl FnOnce() -> Result<T, String>,
    ) -> Result<T, String> {
        if !is_pid(pid) {
            return Err(format!("bad project id {pid}"));
        }
        let dir = workspace.join(pid);
        let guard = import_guard(&dir)?;
        IMPORT_WRITER.sync_scope((dir, guard.is_some()), operation)
    }
}

fn import_guard(dir: &Path) -> Result<Option<archive_import::WriteGuard>, String> {
    let pid = project_id(dir)?;
    let workspace = dir.parent().ok_or("missing workspace")?;
    super::AppState::check_import(workspace, pid)?;
    // The first coordinator creates its lock namespace before entering the
    // project writer. Legacy workspaces must not acquire extra directory entries.
    if !workspace.join(".archive-locks").try_exists().map_err(|e| format!("{}: {e}", dir.display()))? {
        return Ok(None);
    }
    if let Ok(Some(held)) = IMPORT_WRITER.try_with(|(path, held)| (path == dir).then_some(*held)) {
        return if held { Ok(None) } else { Err(format!("{PROJECT_CHANGED}: import reservation changed")) };
    }
    match archive_import::project_write_guard(workspace, pid) {
        Ok(guard) => Ok(Some(guard)),
        Err(error) => {
            super::AppState::check_import(workspace, pid)?;
            Err(error)
        }
    }
}

pub(super) fn parse_revision(bytes: &[u8]) -> Option<u64> {
    if bytes.is_empty() || !bytes.iter().all(u8::is_ascii_digit) {
        return None;
    }
    std::str::from_utf8(bytes).ok()?.parse().ok().filter(|value| *value <= MAX_REVISION)
}

#[derive(Default)]
struct Saves {
    rev: u64,
    boundary: u64,
    last: String,
    /// The latest revision saved by anyone other than `last`.
    other: u64,
}

impl Saves {
    fn reset(&mut self, rev: u64) {
        *self = Self { rev, boundary: rev, ..Self::default() };
    }

    fn observe(&mut self, files: &Files) -> Result<u64, String> {
        if files.floor()?.revision().is_some() {
            return Err(format!("{PROJECT_CHANGED}: deletion or restoration pending"));
        }
        let rev = files.current()?;
        if rev < self.rev {
            return Err(format!("{}: revision fell from {} to {rev}", files.marker.display(), self.rev));
        }
        if rev != self.rev {
            // Disk proves a number, not who saved it in this server session.
            self.reset(rev);
        }
        Ok(rev)
    }

    fn record(&mut self, actor: &str) -> u64 {
        if self.last != actor {
            self.other = self.rev;
            self.last = actor.to_string();
        }
        self.rev += 1;
        self.rev
    }

    fn only_by_since(&self, actor: &str, base: u64) -> bool {
        // A future base never matches; intervening saves must all belong to this actor.
        let others = if self.last == actor { self.other } else { self.rev };
        base <= self.rev && others <= base
    }
}

#[derive(Default)]
struct Project {
    lifecycle: RwLock<()>,
    saves: Mutex<Saves>,
}

static REVISIONS: LazyLock<Mutex<HashMap<PathBuf, Arc<Project>>>> = LazyLock::new(Mutex::default);

struct Files {
    marker: PathBuf,
    legacy: PathBuf,
    deleted: PathBuf,
    index: floor::Index,
    state: Arc<Project>,
}

fn project_id(dir: &Path) -> Result<&str, String> {
    dir.file_name().and_then(|name| name.to_str()).filter(|pid| is_pid(pid))
        .ok_or_else(|| format!("{}: invalid project id", dir.display()))
}

impl Files {
    fn open(dir: &Path) -> Result<Self, String> {
        let pid = project_id(dir)?;
        // The directory itself can be in the bin. Its lock must survive disappearance and re-creation.
        let root = dir.parent().ok_or("missing workspace")?;
        super::AppState::check_import(root, pid)?;
        let root = root.canonicalize().map_err(|error| format!("{}: {error}", root.display()))?;
        let canonical_pid = if cfg!(windows) { pid.to_ascii_lowercase() } else { pid.to_owned() };
        let key = root.join(&canonical_pid);
        let state = REVISIONS.lock().unwrap_or_else(|p| p.into_inner()).entry(key).or_default().clone();
        Ok(Self {
            marker: dir.join(MARKER),
            legacy: root.join(format!(".{pid}.rev")),
            deleted: root.join(format!(".{pid}.deleted")),
            index: floor::Index::open(&root, canonical_pid),
            state,
        })
    }

    fn current(&self) -> Result<u64, String> {
        let marker = read_revision(&self.marker)?.unwrap_or(0);
        Ok(marker.max(read_revision(&self.legacy)?.unwrap_or(0)))
    }

    fn available(&self) -> Result<std::sync::RwLockReadGuard<'_, ()>, String> {
        self.state.lifecycle.try_read().map_err(|_| {
            context::record_conflict();
            format!("{PROJECT_CHANGED}: project is being moved")
        })
    }

    fn migrate(&self, current: u64) -> Result<(), String> {
        if read_revision(&self.legacy)?.is_some() {
            write_atomic(&self.marker, current.to_string().as_bytes())?;
            remove(&self.legacy)?;
        }
        Ok(())
    }

    fn rollback(&self, previous: u64) -> Result<(), String> {
        if read_revision(&self.marker)? != Some(previous + 1) {
            return Err(format!("{}: reservation changed", self.marker.display()));
        }
        if previous == 0 {
            remove(&self.marker)
        } else {
            write_atomic(&self.marker, previous.to_string().as_bytes())
        }
    }
}

fn metadata(path: &Path) -> Result<Option<fs::Metadata>, String> {
    match fs::symlink_metadata(path) {
        Ok(metadata) => Ok(Some(metadata)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(format!("{}: {error}", path.display())),
    }
}

#[derive(PartialEq)]
struct FileIdentity {
    volume: u64,
    index: u64,
}

fn open_regular_file(file: &Path) -> Result<Option<(fs::File, FileIdentity)>, String> {
    let Some(info) = metadata(file)? else { return Ok(None) };
    if !info.is_file() {
        return Err(format!("{}: expected regular file", file.display()));
    }
    let mut options = fs::File::options();
    options.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        use windows_sys::Win32::Storage::FileSystem::FILE_FLAG_OPEN_REPARSE_POINT;
        options.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
    }
    let failed = |error: io::Error| format!("{}: {error}", file.display());
    let opened = options.open(file).map_err(failed)?;
    #[cfg(windows)]
    let identity = {
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::Storage::FileSystem::{
            GetFileInformationByHandle, BY_HANDLE_FILE_INFORMATION, FILE_ATTRIBUTE_REPARSE_POINT,
        };
        let mut actual = BY_HANDLE_FILE_INFORMATION::default();
        // The handle stays open and the output buffer is exclusively borrowed for the call.
        if unsafe { GetFileInformationByHandle(opened.as_raw_handle(), &mut actual) } == 0 {
            return Err(failed(io::Error::last_os_error()));
        }
        if actual.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT != 0 || actual.nNumberOfLinks != 1 {
            return Err(format!("{}: unexpected file link", file.display()));
        }
        FileIdentity {
            volume: u64::from(actual.dwVolumeSerialNumber),
            index: (u64::from(actual.nFileIndexHigh) << 32) | u64::from(actual.nFileIndexLow),
        }
    };
    #[cfg(unix)]
    let identity = {
        use std::os::unix::fs::MetadataExt;
        let actual = opened.metadata().map_err(failed)?;
        if actual.nlink() != 1 || actual.dev() != info.dev() || actual.ino() != info.ino() {
            return Err(format!("{}: unexpected file link", file.display()));
        }
        FileIdentity { volume: actual.dev(), index: actual.ino() }
    };
    Ok(Some((opened, identity)))
}

fn read_metadata_file(file: &Path) -> Result<Option<Vec<u8>>, String> {
    let Some((mut opened, _)) = open_regular_file(file)? else { return Ok(None) };
    let mut bytes = Vec::new();
    opened.read_to_end(&mut bytes).map_err(|error| format!("{}: {error}", file.display()))?;
    Ok(Some(bytes))
}

fn read_revision(file: &Path) -> Result<Option<u64>, String> {
    let Some(bytes) = read_metadata_file(file)? else { return Ok(None) };
    parse_revision(&bytes).map(Some).ok_or_else(|| format!("{}: invalid project revision", file.display()))
}

fn remove(file: &Path) -> Result<(), String> {
    fs::remove_file(file).map_err(|error| format!("{}: {error}", file.display()))
}

fn next(rev: u64) -> Result<u64, String> {
    if rev >= MAX_REVISION {
        return Err("project revision exhausted".into());
    }
    Ok(rev + 1)
}

pub(super) fn revision_at(dir: &Path) -> Result<u64, String> {
    let files = Files::open(dir)?;
    // Reject re-entry during a move, but don't let a GET veto a restore.
    // Both lifecycle writers hold saves across the move and revision update.
    drop(files.available()?);
    let mut saves = files.state.saves.lock().unwrap_or_else(|p| p.into_inner());
    super::AppState::check_import(dir.parent().ok_or("missing workspace")?, project_id(dir)?)?;
    saves.observe(&files).inspect_err(|error| {
        if error.starts_with(PROJECT_CHANGED) {
            context::record_conflict();
        }
    })
}

#[derive(Debug)]
pub(crate) enum RestoreError {
    AlreadyExists(PathBuf),
    Failed(String),
}

impl RestoreError {
    pub(crate) fn is_already_exists(&self) -> bool {
        matches!(self, Self::AlreadyExists(_))
    }
}

impl From<String> for RestoreError {
    fn from(message: String) -> Self {
        Self::Failed(message)
    }
}

impl std::fmt::Display for RestoreError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::AlreadyExists(document) => write!(f, "{}: project already exists", document.display()),
            Self::Failed(message) => f.write_str(message),
        }
    }
}

fn check_lifecycle_revision(current: u64) -> Result<(), String> {
    if context::save_origin().expected.is_some_and(|base| base != current) {
        context::record_conflict();
        return Err(format!("{PROJECT_CHANGED}: project is at revision {current}"));
    }
    Ok(())
}

impl super::AppState {
    pub(crate) fn delete_with_revision(dir: &Path, delete: impl FnOnce() -> Result<(), String>) -> Result<(), String> {
        let _import = import_guard(dir)?;
        let files = Files::open(dir)?;
        let _moving = files.state.lifecycle.try_write().map_err(|_| format!("{PROJECT_CHANGED}: project is busy"))?;
        let mut saves = files.state.saves.lock().unwrap_or_else(|p| p.into_inner());
        let current = saves.observe(&files)?;
        check_lifecycle_revision(current)?;
        let document = dir.join("project.json");
        // Keep only the identity: a live file handle can prevent moving the directory on Windows.
        let Some((_, original)) = open_regular_file(&document)? else {
            return Err(format!("{}: project not found", document.display()));
        };
        let pending = files.floor()?;
        if pending.revision().is_some() {
            return Err(format!("{PROJECT_CHANGED}: deletion or restoration pending"));
        }
        pending.protect(current)?;
        let result = files.migrate(current).and_then(|()| delete());
        if let Some((_, present)) = open_regular_file(&document)? {
            // Put Back can beat this check. Only a failed move with the original document
            // and revision still in place is evidence for undoing our reservation.
            if result.is_err() && present == original && files.current()? == current {
                files.floor()?.rollback(current)?;
            }
            result?;
            return Err(format!("{}: project was not deleted", document.display()));
        }
        saves.reset(current);
        if result.is_ok() {
            context::record_save(current);
        }
        result
    }

    pub(crate) fn restore_with_revision(dir: &Path, restore: impl FnOnce() -> Result<(), String>) -> Result<(), String> {
        Self::restore_with_revision_checked(dir, restore).map_err(|error| error.to_string())
    }

    pub(crate) fn restore_with_revision_checked(
        dir: &Path,
        restore: impl FnOnce() -> Result<(), String>,
    ) -> Result<(), RestoreError> {
        let _import = import_guard(dir)?;
        let files = Files::open(dir)?;
        let _moving = files.state.lifecycle.try_write().map_err(|_| format!("{PROJECT_CHANGED}: project is busy"))?;
        let mut saves = files.state.saves.lock().unwrap_or_else(|p| p.into_inner());
        let document = dir.join("project.json");
        let deleted = files.floor()?.revision();
        let returned = match metadata(dir)? {
            Some(info) if info.is_dir() => true,
            Some(_) => return Err(format!("{}: invalid restore destination", dir.display()).into()),
            None => false,
        };
        if returned && deleted.is_none() {
            return Err(RestoreError::AlreadyExists(document));
        }
        let disk = files.current()?;
        let floor = saves.rev.max(deleted.unwrap_or(0)).max(disk);
        check_lifecycle_revision(floor)?;
        next(floor)?;
        // Only an explicit restore may finish Finder's Put Back or an interrupted return.
        // A reader cannot tell either from the interval just before deletion.
        let floor = files.floor()?.protect(floor)?;
        if !returned {
            if let Err(error) = restore() {
                // A project moved outside the studio may have left its last revision only in memory.
                if deleted.is_none() && saves.rev <= disk && metadata(dir)?.is_none() {
                    files.floor()?.rollback(floor)?;
                }
                return Err(error.into());
            }
        }
        validate_restored(dir, &document)?;
        let current = floor.max(files.current()?);
        let protected = files.floor()?.protect(current)?;
        let rev = next(protected)?;
        write_atomic(&files.marker, rev.to_string().as_bytes())?;
        if read_revision(&files.legacy)?.is_some() {
            remove(&files.legacy)?;
        }
        files.floor()?.release(protected)?;
        saves.reset(rev);
        context::record_save(rev);
        Ok(())
    }
}

fn validate_restored(dir: &Path, document: &Path) -> Result<(), String> {
    let workspace = dir.parent().ok_or("missing workspace")?;
    let pid = project_id(dir)?;
    let directory = fs::symlink_metadata(dir).map_err(|error| format!("{}: {error}", dir.display()))?;
    if !directory.is_dir() {
        return Err(format!("{}: invalid restored project directory", dir.display()));
    }
    let file = fs::symlink_metadata(document).map_err(|error| format!("{}: {error}", document.display()))?;
    if !file.is_file() {
        return Err(format!("{}: invalid restored project file", document.display()));
    }
    let data = fs::read(document).map_err(|error| format!("{}: {error}", document.display()))?;
    let invalid = |error: serde_json::Error| format!("{}: {error}", document.display());
    let project: serde_json::Value = serde_json::from_slice(&data).map_err(invalid)?;
    match project["kind"].as_str() {
        Some(crate::speech::KIND) if project["chapters"].is_array() => {
            let mut speech = serde_json::from_value(project).map_err(invalid)?;
            crate::speech::attach_dictionary(workspace, pid, &mut speech)?;
            crate::speech::validate(&speech)
        }
        Some(crate::listening::KIND) => {
            let recording: crate::listening::ListenProject = serde_json::from_value(project).map_err(invalid)?;
            recording.validate()?;
            crate::listening::source_path(workspace, pid, &recording)?;
            Ok(())
        }
        _ => Err(format!("{}: unknown or incomplete restored project", document.display())),
    }
}

#[cfg(test)]
pub(crate) fn revision(pid: &str) -> u64 {
    let state = REVISIONS.lock().unwrap().iter()
        .find(|(dir, _)| dir.file_name().is_some_and(|name| name == pid))
        .map(|(_, state)| state.clone());
    state.map_or(0, |state| state.saves.lock().unwrap().rev)
}

#[cfg(test)]
pub(super) fn forget(dir: &Path) {
    let files = Files::open(dir).unwrap();
    REVISIONS.lock().unwrap().retain(|_, state| !Arc::ptr_eq(state, &files.state));
}

pub(crate) fn save_with_revision(dir: &Path, write: impl FnOnce() -> Result<(), String>) -> Result<(), String> {
    let pid = project_id(dir)?;
    let root = dir.parent().ok_or("missing workspace")?;
    let directory_error = |error: io::Error| format!("{}: {error}", dir.display());
    fs::create_dir_all(root).map_err(directory_error)?;
    let _import = import_guard(dir)?;
    let files = Files::open(dir)?;
    let context::SaveOrigin { actor, expected, exact, observed, job } = context::save_origin();
    // A job keeps the author that started it, but its saves count as another author's for a revision check: the
    // window's next save on the revision it knew then rebases its edits on the takes the job wrote instead of
    // overwriting them.
    let author = if job { format!("job/{actor}") } else { actor.clone() };
    let _available = files.available()?;
    let mut saves = files.state.saves.lock().unwrap_or_else(|p| p.into_inner());
    let current = saves.observe(&files).inspect_err(|error| {
        if error.starts_with(PROJECT_CHANGED) {
            context::record_conflict();
        }
    })?;
    if observed.is_some_and(|rev| rev < saves.boundary)
        || expected.is_some_and(|base| if exact { base != current } else { !saves.only_by_since(&author, base) })
    {
        context::record_conflict();
        return Err(format!("{PROJECT_CHANGED}: project {pid} is at revision {current}"));
    }
    let reserved = next(current)?;
    // Even an empty project directory would make restore skip the move from the bin.
    super::AppState::check_import(root, pid)?;
    fs::create_dir_all(dir).map_err(directory_error)?;
    super::AppState::check_import(root, pid)?;
    files.migrate(current)?;
    // A crash can leave an unused number, never a new document bearing its predecessor's number.
    write_atomic(&files.marker, reserved.to_string().as_bytes())?;
    if let Err(error) = write() {
        return match files.rollback(current) {
            Ok(()) => Err(error),
            Err(cause) => Err(format!("{error}; revision rollback failed: {cause}")),
        };
    }
    let rev = saves.record(&author);
    context::record_save(rev);
    let mut notice = json!({ "changed": "project", "pid": pid, "rev": rev, "by": actor, "job": job });
    // Listening accepts a new transcript only from the exact job it started.
    if job {
        if let Some(id) = crate::jobs::current().and_then(|ctl| ctl.analysis_id.clone()) {
            notice["job_id"] = id.into();
        }
    }
    events::publish(notice);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn project(root: &Path, pid: &str) -> PathBuf {
        let dir = root.join(pid);
        fs::create_dir(&dir).unwrap();
        dir
    }

    #[test]
    fn exact_save_without_a_request_cannot_recreate_a_deleted_recording_or_overwrite_its_restore() {
        use crate::{app::RequestContext, listening};
        let root = tempfile::tempdir().unwrap();
        let ws = root.path().join("workspace");
        let pid = "deletedrecording";
        let dir = ws.join(pid);
        let item = root.path().join("bin");
        let mut recording = listening::ListenProject::new("Original", "source.wav", "recording");
        listening::save(&ws, pid, &recording).unwrap();
        fs::write(dir.join("source.wav"), b"audio").unwrap();
        let base = RequestContext::revision_for_snapshot(&dir).unwrap();
        assert_eq!(base, 1);
        let original = fs::read(dir.join("project.json")).unwrap();
        recording.name = "Late".into();
        let late = || RequestContext::with_exact_revision(base, || listening::save(&ws, pid, &recording));
        crate::AppState::delete_with_revision(&dir, || fs::rename(&dir, &item).map_err(|e| e.to_string())).unwrap();
        let floor = ws.join(".deleted-revisions.json");
        let protected = fs::read(&floor).unwrap();
        assert!(late().unwrap_err().starts_with(PROJECT_CHANGED));
        assert!(!dir.try_exists().unwrap());
        assert_eq!(fs::read(&floor).unwrap(), protected);
        assert_eq!(fs::read(item.join(MARKER)).unwrap(), b"1");
        crate::AppState::restore_with_revision(&dir, || fs::rename(&item, &dir).map_err(|e| e.to_string())).unwrap();
        assert!(late().unwrap_err().starts_with(PROJECT_CHANGED));
        assert_eq!(RequestContext::revision_for_snapshot(&dir).unwrap(), 2);
        assert_eq!(fs::read(dir.join("project.json")).unwrap(), original);
    }

    #[test]
    fn delete_in_progress_is_not_an_external_return() {
        let root = tempfile::tempdir().unwrap();
        let dir = project(root.path(), "deleting");
        let original = serde_json::to_vec(&crate::speech::from_text("Deleting", "First.", "Anna")).unwrap();
        save_with_revision(&dir, || write_atomic(&dir.join("project.json"), &original)).unwrap();
        let result = crate::AppState::delete_with_revision(&dir, || {
            assert!(revision_at(&dir).unwrap_err().starts_with(PROJECT_CHANGED));
            let restore = crate::AppState::restore_with_revision(&dir, || panic!("cannot restore during delete"));
            assert!(restore.unwrap_err().starts_with(PROJECT_CHANGED));
            assert!(save_with_revision(&dir, || panic!("cannot save during delete")).is_err());
            assert_eq!(fs::read(dir.join(MARKER)).unwrap(), b"1");
            Err("delete failed".into())
        });
        assert_eq!(result.unwrap_err(), "delete failed");
        assert_eq!(revision_at(&dir).unwrap(), 1);
        assert_eq!(fs::read(dir.join("project.json")).unwrap(), original);
        assert_eq!(fs::read_dir(root.path()).unwrap().count(), 1);
    }

    #[test]
    fn damaged_or_partial_put_back_stays_closed_until_repaired() {
        let root = tempfile::tempdir().unwrap();
        let dir = project(root.path(), "partial");
        let files = Files::open(&dir).unwrap();
        let document = dir.join("project.json");
        let good = serde_json::to_vec(&crate::speech::from_text("Book", "Page.", "Anna")).unwrap();
        let incomplete = serde_json::to_vec(&crate::listening::ListenProject::new("Audio", "missing.wav", "recording")).unwrap();
        let retry = || crate::AppState::restore_with_revision(&dir, || panic!("a returned directory must not be replaced"));
        write_atomic(&files.deleted, b"8").unwrap();
        assert!(retry().is_err(), "missing project.json");
        for bytes in [b"{".as_slice(), b"{}", br#"{"kind":"speech"}"#, br#"{"kind":"speech","chapters":[42]}"#, &incomplete] {
            write_atomic(&document, bytes).unwrap();
            assert!(retry().is_err());
            forget(&dir);
            assert!(revision_at(&dir).is_err());
            assert!(save_with_revision(&dir, || panic!("incomplete project")).is_err());
            assert_eq!(fs::read(&document).unwrap(), bytes);
            assert!(!files.marker.exists());
            assert_eq!(fs::read(&files.deleted).unwrap(), b"8");
        }
        write_atomic(&document, &good).unwrap();
        for path in [&files.deleted, &files.legacy, &files.marker] {
            write_atomic(path, b"invalid").unwrap();
            assert!(retry().is_err());
            assert_eq!(fs::read(path).unwrap(), b"invalid");
            assert!(revision_at(&dir).is_err());
            write_atomic(path, b"8").unwrap();
        }
        write_atomic(&files.marker, b"9007199254740991").unwrap();
        assert!(retry().unwrap_err().contains("exhausted"));
        assert!(revision_at(&dir).is_err());
        assert_eq!(fs::read(&files.marker).unwrap(), b"9007199254740991");
        assert_eq!(fs::read(&files.deleted).unwrap(), b"8");
        assert_eq!(fs::read(&document).unwrap(), good);
    }

    #[test]
    fn retry_after_marker_publication_exceeds_memory_disk_and_legacy_without_replaying_the_move() {
        let root = tempfile::tempdir().unwrap();
        let dir = project(root.path(), "published");
        let files = Files::open(&dir).unwrap();
        let data = serde_json::to_vec(&crate::speech::from_text("Book", "Page.", "Anna")).unwrap();
        write_atomic(&dir.join("project.json"), &data).unwrap();
        write_atomic(&files.marker, b"18").unwrap();
        assert_eq!(revision_at(&dir).unwrap(), 18);
        write_atomic(&files.deleted, b"9").unwrap();
        write_atomic(&files.marker, b"12").unwrap();
        write_atomic(&files.legacy, b"14").unwrap();
        let retry = || crate::AppState::restore_with_revision(&dir, || panic!("already returned"));
        retry().unwrap();
        assert_eq!(revision_at(&dir).unwrap(), 19);
        write_atomic(&files.deleted, b"18").unwrap();
        forget(&dir);
        retry().unwrap();
        assert_eq!(revision_at(&dir).unwrap(), 20);
        assert!(retry().unwrap_err().contains("already exists"));
        assert_eq!(revision_at(&dir).unwrap(), 20);
        assert_eq!(fs::read_dir(root.path()).unwrap().count(), 1);
    }

    #[test]
    fn independent_projects_do_not_share_revision_or_writer_lock() {
        let first = tempfile::tempdir().unwrap();
        let second = tempfile::tempdir().unwrap();
        let a = project(first.path(), "sameid");
        let b = project(second.path(), "sameid");
        let c = project(first.path(), "otherid");
        let (sent, received) = std::sync::mpsc::channel();
        std::thread::scope(|scope| {
            save_with_revision(&a, || {
                scope.spawn(|| {
                    save_with_revision(&c, || Ok(())).unwrap();
                    save_with_revision(&b, || Ok(())).unwrap();
                    save_with_revision(&b, || Ok(())).unwrap();
                    sent.send(()).unwrap();
                });
                received.recv_timeout(std::time::Duration::from_secs(5)).unwrap();
                Ok(())
            }).unwrap();
        });
        assert_eq!(revision_at(&a).unwrap(), 1);
        assert_eq!(revision_at(&b).unwrap(), 2);
        assert_eq!(revision_at(&c).unwrap(), 1);
    }

    #[tokio::test]
    async fn interrupted_reservation_and_rollback_cannot_reuse_a_published_revision() {
        let root = tempfile::tempdir().unwrap();
        let dir = project(root.path(), "interrupted");
        let file = dir.join(MARKER);
        let data = dir.join("project.json");
        save_with_revision(&dir, || write_atomic(&data, b"first")).unwrap();
        let failure = save_with_revision(&dir, || {
            assert_eq!(fs::read(&file).unwrap(), b"2");
            Err("disk full".into())
        });
        assert_eq!(failure.unwrap_err(), "disk full");
        assert_eq!(fs::read(&file).unwrap(), b"1");
        write_atomic(&file, b"2").unwrap();
        forget(&dir);
        let request = context::RequestContext::new("window:old".into(), Some(1)).document(2, true);
        let outcome = request.outcome();
        let error = request.run(async { save_with_revision(&dir, || panic!("stale write")) }).await.unwrap_err();
        assert!(error.starts_with(PROJECT_CHANGED));
        assert!(outcome.conflicted());
        assert_eq!(outcome.saved_revision(), None);
        assert_eq!(fs::read(&data).unwrap(), b"first");
        assert_eq!(revision_at(&dir).unwrap(), 2);
        let failure = save_with_revision(&dir, || {
            write_atomic(&file, b"4")?;
            Err("failed".into())
        });
        assert!(failure.unwrap_err().contains("reservation changed"));
        assert_eq!(revision_at(&dir).unwrap(), 4);
    }

    #[test]
    fn corrupt_or_exhausted_revision_never_reaches_the_writer() {
        let root = tempfile::tempdir().unwrap();
        let dir = project(root.path(), "badrevision");
        let file = dir.join(MARKER);
        let data = dir.join("project.json");
        fs::write(&data, b"old").unwrap();
        for value in ["", "-1", "1\n", "+4", "word", "9007199254740992"] {
            fs::write(&file, value).unwrap();
            assert!(revision_at(&dir).is_err());
            assert!(save_with_revision(&dir, || panic!("invalid revision")).is_err());
            assert_eq!(fs::read(&file).unwrap(), value.as_bytes());
        }
        fs::write(&file, b"9007199254740990").unwrap();
        save_with_revision(&dir, || Ok(())).unwrap();
        assert_eq!(revision_at(&dir).unwrap(), MAX_REVISION);
        assert!(save_with_revision(&dir, || panic!("overflow")).unwrap_err().contains("exhausted"));
        assert_eq!(fs::read(&data).unwrap(), b"old");
        assert_eq!(fs::read(&file).unwrap(), b"9007199254740991");
    }

    #[tokio::test]
    async fn a_job_save_counts_as_another_author_so_the_window_rebases_on_its_takes() {
        let root = tempfile::tempdir().unwrap();
        let pid = &uuid::Uuid::new_v4().simple().to_string();
        let dir = project(root.path(), pid);
        // the window saves the project it has read
        context::RequestContext::new("window:one".into(), Some(0))
            .run(async {
                save_with_revision(&dir, || Ok(())).unwrap();
            })
            .await;
        let base = revision(pid);
        // the voicing job the window started saves a take while the window's edits wait to be saved
        let job = context::RequestContext::new("window:one".into(), None)
            .run(async {
                let dir = dir.clone();
                context::carry_job(move |()| save_with_revision(&dir, || Ok(())))
            })
            .await;
        job(()).unwrap();
        assert_eq!(revision(pid), base + 1);
        // the window's save on the revision it knew is now a conflict: the frontend merges its edits over the take
        let called = std::cell::Cell::new(false);
        let result = context::RequestContext::new("window:one".into(), Some(base))
            .document(base + 1, true)
            .run(async {
                save_with_revision(&dir, || {
                    called.set(true);
                    Ok(())
                })
            })
            .await;
        assert!(result.unwrap_err().starts_with(PROJECT_CHANGED), "a job's save is another author's for the revision check");
        assert!(!called.get(), "the window's stale copy is not written over the take");
        assert_eq!(revision(pid), base + 1);
    }
    #[test]
    fn saves_tell_whether_one_author_alone_saved_after_a_revision() {
        let mut saves = Saves::default();
        assert!(saves.only_by_since("window:a", 0), "a project nobody saved");
        saves.record("window:a");
        saves.record("window:a");
        assert!(saves.only_by_since("window:a", 0) && !saves.only_by_since("agent", 0) && saves.only_by_since("agent", 2));
        saves.record("agent");
        saves.record("window:a");
        assert_eq!(saves.rev, 4);
        assert!(!saves.only_by_since("window:a", 2) && saves.only_by_since("window:a", 3));
        assert!(!saves.only_by_since("agent", 3) && saves.only_by_since("agent", 4));
        assert!(!saves.only_by_since("window:a", 5));
    }

    #[tokio::test]
    async fn failed_writes_do_not_advance_the_revision_or_mark_the_request_saved() {
        let root = tempfile::tempdir().unwrap();
        let pid = &uuid::Uuid::new_v4().simple().to_string();
        let dir = project(root.path(), pid);
        let request = context::RequestContext::new("api".into(), None);
        let outcome = request.outcome();
        request
            .run(async {
                assert_eq!(save_with_revision(&dir, || Err("disk full".into())), Err("disk full".into()));
                assert_eq!(revision(pid), 0);
                assert_eq!(outcome.saved_revision(), None);
                assert!(!outcome.conflicted());
                save_with_revision(&dir, || Ok(())).unwrap();
            })
            .await;
        assert_eq!(revision(pid), 1);
        assert_eq!(outcome.saved_revision(), Some(1));
    }

    #[tokio::test]
    async fn a_conflict_never_calls_the_writer_and_marks_the_request_outcome() {
        let root = tempfile::tempdir().unwrap();
        let pid = &uuid::Uuid::new_v4().simple().to_string();
        let dir = project(root.path(), pid);
        let file = dir.join(MARKER);
        context::RequestContext::new("agent".into(), None)
            .run(async {
                save_with_revision(&dir, || Ok(())).unwrap();
            })
            .await;
        let request = context::RequestContext::new("window:one".into(), Some(0));
        let outcome = request.outcome();
        let called = std::cell::Cell::new(false);
        let result = request
            .run(async {
                save_with_revision(&dir, || {
                    called.set(true);
                    Ok(())
                })
            })
            .await;
        assert!(result.unwrap_err().starts_with(PROJECT_CHANGED));
        assert!(!called.get());
        assert!(outcome.conflicted());
        assert_eq!(outcome.saved_revision(), None);
        assert_eq!(revision(pid), 1);
        assert_eq!(fs::read(file).unwrap(), b"1");
    }
}
