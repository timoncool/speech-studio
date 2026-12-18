//! Where the studio's models live: <repo_root>/models by default, and any folder a person picks. A move keeps
//! the folder where the studio looks for it — a directory junction on Windows, a symlink on Linux/macOS — so
//! engines, downloads and install records need to know nothing. On the same volume a move is an instant rename;
//! across drives the tree is copied whole, checked file by file, and only then published — the old copy goes
//! last, and a move stopped or failed leaves the folder where it was.

use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};

use anyhow::{bail, Context, Result};
use serde::Serialize;

/// The folder made inside the one a person picks, so the models never mix with what is already there.
const HOME: &str = "Speech Studio models";
const STAGED: &str = ".arriving";
const LEAVING: &str = ".leaving";
/// A download writes its `.part` every few seconds; one touched this recently means the job is still running.
const PART_FRESH: std::time::Duration = std::time::Duration::from_secs(30);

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
fn make_link(target: &Path, link: &Path) -> std::io::Result<()> {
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
        let out = std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(link)
            .arg(target)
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
        .map(|entry| match entry.file_type() {
            Ok(kind) if kind.is_dir() => tree_bytes(&entry.path()),
            Ok(kind) if kind.is_file() => entry.metadata().map(|meta| meta.len()).unwrap_or(0),
            _ => 0,
        })
        .sum()
}

/// Where the studio's models are now: where their link leads, or <repo_root>/models when nothing moved.
pub fn current_dir(repo_root: &Path) -> PathBuf {
    link_target(&repo_root.join("models")).unwrap_or_else(|| repo_root.join("models"))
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
    let existing = path.ancestors().find(|candidate| candidate.exists()).unwrap_or(path);
    crate::setup::free_bytes(existing)
}

/// What is asked of a folder picked for the models, before anything moves: it is a full path outside the studio
/// folder, it can be written to, and it is not a home already made for another studio.
pub fn check_place(repo_root: &Path, picked: &Path) -> Result<PathBuf> {
    if !picked.is_absolute() {
        bail!("choose a full path, not a relative folder");
    }
    let home = home_in(picked);
    let inside = |path: &Path, root: &Path| {
        fs::canonicalize(root)
            .ok()
            .is_some_and(|root| fs::canonicalize(path.ancestors().find(|p| p.exists()).unwrap_or(path)).is_ok_and(|path| path.starts_with(root)))
    };
    if inside(&home, repo_root) || inside(&repo_root.join("models"), &home) {
        bail!("choose a folder outside the studio folder, not inside the studio");
    }
    fs::create_dir_all(&home).with_context(|| format!("create {}", home.display()))?;
    let probe = home.join(".studio-write-probe");
    fs::write(&probe, b"probe").with_context(|| format!("write into {}", home.display()))?;
    let _ = fs::remove_file(&probe);
    Ok(home)
}

/// Copies the tree at `source` to `staging`, file by file, telling how far it has got; a link inside refuses the
/// whole tree — its target is somebody else's folder to move.
fn copy_tree(source: &Path, staging: &Path, cancel: &AtomicBool, done: &mut u64, tell: &mut dyn FnMut(u64)) -> Result<()> {
    fs::create_dir_all(staging).with_context(|| format!("create {}", staging.display()))?;
    for entry in fs::read_dir(source).with_context(|| format!("read {}", source.display()))? {
        let entry = entry?;
        let (from, to) = (entry.path(), staging.join(entry.file_name()));
        let kind = entry.file_type()?;
        if kind.is_symlink() || link_target(&from).is_some() {
            bail!("{} is a link to another place; a folder with one is not moved", from.display());
        }
        if kind.is_dir() {
            copy_tree(&from, &to, cancel, done, tell)?;
            continue;
        }
        let mut reader = fs::File::open(&from).with_context(|| format!("open {}", from.display()))?;
        let mut writer = fs::File::create(&to).with_context(|| format!("create {}", to.display()))?;
        let mut buffer = vec![0u8; 4 << 20];
        loop {
            if cancel.load(Ordering::Relaxed) {
                bail!("cancelled");
            }
            let read = reader.read(&mut buffer).with_context(|| format!("read {}", from.display()))?;
            if read == 0 {
                break;
            }
            writer.write_all(&buffer[..read]).with_context(|| format!("write {}", to.display()))?;
            *done += read as u64;
            tell(*done);
        }
        writer.sync_all().with_context(|| format!("write {}", to.display()))?;
        let (written, wanted) = (fs::metadata(&to)?.len(), entry.metadata()?.len());
        if written != wanted {
            bail!("{} was copied as {written} bytes, not {wanted}", to.display());
        }
    }
    Ok(())
}

/// Puts the tree at `source` at `target`. Answers whether `source` is still there: it is gone when a rename was
/// enough (the same volume), left untouched when the tree had to be copied.
fn carry(source: &Path, target: &Path, cancel: &AtomicBool, tell: &mut dyn FnMut(u64)) -> Result<bool> {
    if target.exists() {
        if fs::read_dir(target).map(|mut entries| entries.next().is_some()).unwrap_or(true) {
            bail!("target folder {} is not empty", target.display());
        }
        fs::remove_dir(target).with_context(|| format!("replace the empty {}", target.display()))?;
    }
    if let Some(parent) = target.parent() {
        fs::create_dir_all(parent).with_context(|| format!("create {}", parent.display()))?;
    }
    if fs::rename(source, target).is_ok() {
        return Ok(false);
    }
    let staging = sibling(target, STAGED);
    if staging.exists() {
        fs::remove_dir_all(&staging).with_context(|| format!("clear what an earlier move left at {}", staging.display()))?;
    }
    let mut done = 0;
    if let Err(error) = copy_tree(source, &staging, cancel, &mut done, tell) {
        let _ = fs::remove_dir_all(&staging);
        return Err(error);
    }
    fs::rename(&staging, target).with_context(|| format!("publish {}", target.display()))?;
    Ok(true)
}

/// Moves <repo_root>/models into `home` and leaves a link where it was; on failure everything goes back.
pub fn move_out(repo_root: &Path, home: &Path, cancel: &AtomicBool, tell: &mut dyn FnMut(u64)) -> Result<()> {
    if cancel.load(Ordering::Relaxed) {
        bail!("move cancelled");
    }
    let place = repo_root.join("models");
    let target = home.join("models");
    let copied = carry(&place, &target, cancel, tell)?;
    let aside = sibling(&place, LEAVING);
    let linked = (|| -> Result<()> {
        if copied {
            fs::rename(&place, &aside).with_context(|| format!("a file in {} is in use: close what uses it, or restart the studio, and move again", place.display()))?;
        }
        make_link(&target, &place).with_context(|| format!("link {} to {}", place.display(), target.display()))
    })();
    if let Err(error) = linked {
        if copied {
            if aside.exists() && !place.exists() {
                let _ = fs::rename(&aside, &place);
            }
            let _ = fs::remove_dir_all(&target);
        } else {
            let _ = fs::rename(&target, &place);
        }
        return Err(error);
    }
    if copied {
        fs::remove_dir_all(&aside).with_context(|| format!("the folder moved, but its old copy at {} could not be removed; it is removed when the studio starts", aside.display()))?;
    }
    Ok(())
}

/// Brings the moved folder back into the studio folder, where its link was. The link stays until the folder is
/// whole beside it, so a move cut off leaves the studio reading the folder where it has been.
pub fn move_back(repo_root: &Path, cancel: &AtomicBool, tell: &mut dyn FnMut(u64)) -> Result<()> {
    let place = repo_root.join("models");
    let Some(target) = link_target(&place) else { return Ok(()) };
    let arriving = sibling(&place, STAGED);
    if arriving.exists() {
        fs::remove_dir_all(&arriving).with_context(|| format!("clear what an earlier move left at {}", arriving.display()))?;
    }
    let renamed = fs::rename(&target, &arriving).is_ok();
    if !renamed {
        let mut done = 0;
        if let Err(error) = copy_tree(&target, &arriving, cancel, &mut done, tell) {
            let _ = fs::remove_dir_all(&arriving);
            return Err(error);
        }
    }
    let swapped = remove_link(&place)
        .with_context(|| format!("remove the link at {}", place.display()))
        .and_then(|()| fs::rename(&arriving, &place).with_context(|| format!("put the folder back at {}", place.display())));
    if let Err(error) = swapped {
        if renamed {
            let _ = fs::rename(&arriving, &target);
        } else {
            let _ = fs::remove_dir_all(&arriving);
        }
        if link_target(&place).is_none() && !place.exists() {
            let _ = make_link(&target, &place);
        }
        return Err(error);
    }
    if !renamed {
        fs::remove_dir_all(&target).with_context(|| format!("the folder is back, but its copy at {} could not be removed", target.display()))?;
    }
    Ok(())
}

/// Where a move stands, for the window to poll.
#[derive(Debug, Clone, Serialize)]
pub struct MoveState {
    pub running: bool,
    pub copied_bytes: u64,
    pub total_bytes: u64,
    /// Why the move ended; null while it has not ended.
    pub error: Option<String>,
    pub ended_at: Option<u64>,
}

fn job() -> &'static Mutex<(MoveState, Arc<AtomicBool>)> {
    static JOB: OnceLock<Mutex<(MoveState, Arc<AtomicBool>)>> = OnceLock::new();
    JOB.get_or_init(|| Mutex::new((MoveState::default_now(), Arc::new(AtomicBool::new(false)))))
}

#[derive(serde::Deserialize)]
pub struct MoveRequest {
    pub target: Option<String>,
}

pub async fn storage_status(axum::extract::State(st): axum::extract::State<crate::app::AppState>) -> axum::response::Response {
    use axum::response::IntoResponse;
    let root = st.repo_root.clone();
    let payload = tokio::task::spawn_blocking(move || {
        let default_path = root.join("models");
        let current = current_dir(&root);
        let moved = link_target(&default_path).is_some();
        let free_bytes = space(&current).unwrap_or(0);
        let used_bytes = tree_bytes(&current);
        serde_json::json!({
            "path": current.to_string_lossy(),
            "default_path": default_path.to_string_lossy(),
            "moved": moved,
            "free_bytes": free_bytes,
            "used_bytes": used_bytes,
            "job": move_job(),
        })
    })
    .await
    .unwrap_or_else(|_| serde_json::json!({ "error": "storage_status_failed" }));
    axum::Json(payload).into_response()
}

// A merge stages its output on the models volume. Moving the tree mid-write
// could also copy a partial model into the destination.
pub(crate) static MODEL_LOCATION: tokio::sync::RwLock<()> = tokio::sync::RwLock::const_new(());

pub async fn storage_move(
    axum::extract::State(st): axum::extract::State<crate::app::AppState>,
    axum::Json(body): axum::Json<MoveRequest>,
) -> axum::response::Response {
    use axum::http::StatusCode;
    use axum::response::IntoResponse;
    let Ok(location) = MODEL_LOCATION.try_write() else {
        let code = if move_job().running { "move_in_progress" } else { "busy" };
        return (StatusCode::CONFLICT, axum::Json(serde_json::json!({ "error": code, "detail": t!("higgs-merge-storage-busy") }))).into_response();
    };
    if st.downloads.active().is_some_and(|j| serde_json::to_value(&j.status).ok().as_ref().and_then(serde_json::Value::as_str) == Some("downloading")) || download_running(&st.repo_root) {
        return (StatusCode::CONFLICT, axum::Json(serde_json::json!({ "error": "busy", "detail": "Wait for running downloads and jobs to finish before moving models." }))).into_response();
    }
    let root = st.repo_root.clone();
    let target = body.target.as_deref().map(str::trim).filter(|s| !s.is_empty()).map(PathBuf::from);
    let total = match &target {
        Some(picked) => match check_place(&root, picked) {
            Ok(home) => bytes_to_copy(&root, &home),
            Err(e) => return (StatusCode::BAD_REQUEST, axum::Json(serde_json::json!({ "error": "invalid_target", "detail": e.to_string() }))).into_response(),
        },
        None => tree_bytes(&current_dir(&root)),
    };
    let Some(cancel) = begin_move(total) else {
        return (StatusCode::CONFLICT, axum::Json(serde_json::json!({ "error": "move_in_progress", "detail": "A model storage move is already running." }))).into_response();
    };
    tokio::task::spawn_blocking(move || {
        let _location = location;
        let mut progress = |done: u64| note_progress(done);
        let res = match target {
            Some(picked) => check_place(&root, &picked).and_then(|home| move_out(&root, &home, &cancel, &mut progress)),
            None => move_back(&root, &cancel, &mut progress),
        };
        note_done(res.err().map(|e| e.to_string()));
    });
    (StatusCode::ACCEPTED, axum::Json(serde_json::json!({ "ok": true, "job": move_job() }))).into_response()
}

impl MoveState {
    fn default_now() -> Self {
        Self { running: false, copied_bytes: 0, total_bytes: 0, error: None, ended_at: None }
    }
}

pub fn move_job() -> MoveState {
    lock().0.clone()
}

fn lock() -> MutexGuard<'static, (MoveState, Arc<AtomicBool>)> {
    job().lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// Begin a background move: claims the job slot, returns the cancel flag. None when a move already runs.
pub fn begin_move(total_bytes: u64) -> Option<Arc<AtomicBool>> {
    let mut guard = lock();
    if guard.0.running {
        return None;
    }
    let cancel = Arc::new(AtomicBool::new(false));
    guard.0 = MoveState { running: true, copied_bytes: 0, total_bytes, error: None, ended_at: None };
    guard.1 = cancel.clone();
    Some(cancel)
}

/// Record how far the copy has got, and when the move ended.
pub fn note_progress(done: u64) {
    let mut guard = lock();
    guard.0.copied_bytes = done;
}

pub fn note_done(error: Option<String>) {
    let mut guard = lock();
    guard.0 = MoveState {
        running: false,
        copied_bytes: 0,
        total_bytes: 0,
        error,
        ended_at: Some(std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)),
    };
}

/// A download is writing into the studio folder right now: a `.part` touched within the last seconds.
pub fn download_running(repo_root: &Path) -> bool {
    let models = repo_root.join("models");
    let root = link_target(&models).unwrap_or(models);
    fn fresh(dir: &Path, depth: usize) -> bool {
        let Ok(entries) = fs::read_dir(dir) else { return false };
        entries.flatten().any(|entry| {
            let path = entry.path();
            if path.is_dir() {
                return depth > 0 && fresh(&path, depth - 1);
            }
            path.extension().is_some_and(|ext| ext == "part")
                && entry.metadata().ok().and_then(|m| m.modified().ok()).and_then(|at| at.elapsed().ok()).is_some_and(|age| age < PART_FRESH)
        })
    }
    fresh(&root, 6)
}

/// How much of what is in the studio folder would have to be copied to `home`: zero on the same volume.
pub fn bytes_to_copy(repo_root: &Path, home: &Path) -> u64 {
    let same_volume = |a: &Path, b: &Path| -> bool {
        #[cfg(windows)]
        {
            let root_of = |path: &Path| {
                fs::canonicalize(path.ancestors().find(|p| p.exists()).unwrap_or(path))
                    .ok()
                    .and_then(|p| p.components().next().map(|c| c.as_os_str().to_os_string()))
            };
            root_of(a).is_some() && root_of(a) == root_of(b)
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            let dev_of = |path: &Path| {
                let existing = path.ancestors().find(|p| p.exists()).unwrap_or(path);
                fs::canonicalize(existing).ok().and_then(|p| fs::metadata(&p).ok()).map(|m| m.dev())
            };
            dev_of(a).is_some() && dev_of(a) == dev_of(b)
        }
    };
    let real = current_dir(repo_root);
    if same_volume(&real, home) { 0 } else { tree_bytes(&real) }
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
