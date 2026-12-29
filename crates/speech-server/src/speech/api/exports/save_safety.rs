use super::{joined, json, refuse, sp, IntoResponse, Json, Path, PathBuf, Response, StatusCode, Value};
use std::collections::HashSet;
use std::ffi::{OsStr, OsString};
use std::fs::{self, File};
use std::io::{self, BufReader, ErrorKind};
use std::path::Component;
use std::time::SystemTime;

pub(super) enum Destination {
    Path(PathBuf),
    File(PathBuf),
    Folder(PathBuf),
}

pub(super) fn valid_part(path: &str) -> bool {
    path.split(std::path::is_separator).all(|name| {
        !matches!(name, "" | "." | "..") && !name.contains([':', '\\', '\0'])
            && (!cfg!(windows) || !name.ends_with(['.', ' ']))
    })
}

pub(super) async fn publish(workspace: PathBuf, pid: String, files: Vec<String>, target: Destination) -> Response {
    #[cfg(test)]
    let fault = super::save_safety_tests::FAULT.try_with(Clone::clone).ok();
    let result = tokio::task::spawn_blocking(move || {
        let run = || save(&workspace, &pid, files, target);
        #[cfg(test)]
        if let Some(fault) = fault {
            return super::save_safety_tests::FAULT.sync_scope(fault, run);
        }
        run()
    }).await;
    match joined(result) {
        Ok(Ok(value)) => Json(value).into_response(),
        Ok(Err(error)) => refuse(StatusCode::BAD_REQUEST, "save_failed", error.to_string()),
        Err(response) => response,
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct Identity {
    volume: u64,
    index: u64,
}

#[cfg(windows)]
fn identity(file: &File) -> io::Result<Identity> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Storage::FileSystem::{
        GetFileInformationByHandle, BY_HANDLE_FILE_INFORMATION, FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_REPARSE_POINT,
    };
    let mut info = BY_HANDLE_FILE_INFORMATION::default();
    // The file owns the handle throughout the call.
    if unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut info) } == 0 {
        return Err(io::Error::last_os_error());
    }
    if info.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT != 0
        || (info.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY == 0 && info.nNumberOfLinks != 1)
    {
        return Err(io::Error::other("unexpected file link or reparse point"));
    }
    Ok(Identity {
        volume: info.dwVolumeSerialNumber.into(),
        index: (u64::from(info.nFileIndexHigh) << 32) | u64::from(info.nFileIndexLow),
    })
}

#[cfg(unix)]
fn identity(file: &File) -> io::Result<Identity> {
    use std::os::unix::fs::MetadataExt;
    let info = file.metadata()?;
    if info.is_file() && info.nlink() != 1 {
        return Err(io::Error::other("unexpected file link"));
    }
    Ok(Identity { volume: info.dev(), index: info.ino() })
}

#[derive(PartialEq)]
struct Snapshot {
    id: Identity,
    bytes: u64,
    modified: SystemTime,
}

fn snapshot(file: &File) -> io::Result<Snapshot> {
    let info = file.metadata()?;
    if !info.is_file() {
        return Err(io::Error::other("expected a regular file"));
    }
    Ok(Snapshot { id: identity(file)?, bytes: info.len(), modified: info.modified()? })
}

fn optional<T>(result: io::Result<T>) -> io::Result<Option<T>> {
    match result {
        Ok(value) => Ok(Some(value)),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

// Windows must keep every ancestor open without FILE_SHARE_DELETE. On Unix all leaf
// operations, including failure cleanup, are relative to the retained directory fd.
struct Directory {
    path: PathBuf,
    id: Identity,
    #[cfg(windows)]
    _pins: Vec<File>,
    #[cfg(unix)]
    handle: File,
}

impl Directory {
    fn open(path: &Path, forbidden: Option<Identity>) -> io::Result<Self> {
        if path.components().any(|part| matches!(part, Component::ParentDir)) {
            return Err(io::Error::other("ambiguous directory path"));
        }
        let path = std::path::absolute(path)?;
        #[cfg(windows)]
        let mut pins = Vec::new();
        #[cfg(unix)]
        let mut parent: Option<File> = None;
        let mut current = PathBuf::new();
        let mut last = None;
        for part in path.components() {
            current.push(part);
            if !matches!(part, Component::Normal(_) | Component::RootDir) {
                continue;
            }
            #[cfg(windows)]
            let handle = {
                use std::os::windows::fs::OpenOptionsExt;
                use windows_sys::Win32::Storage::FileSystem::{
                    FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, FILE_SHARE_READ, FILE_SHARE_WRITE,
                };
                File::options().access_mode(0)
                    .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
                    .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
                    .open(&current)?
            };
            #[cfg(unix)]
            let handle = match &parent {
                Some(folder) => open_at(folder, part.as_os_str(), libc::O_RDONLY | libc::O_DIRECTORY)?,
                None => File::open(&current)?,
            };
            let id = identity(&handle)?;
            if Some(id) == forbidden {
                return Err(io::Error::other("choose a destination outside the project workspace"));
            }
            if !handle.metadata()?.is_dir() {
                return Err(io::Error::other("expected a directory"));
            }
            last = Some(id);
            #[cfg(windows)]
            pins.push(handle);
            #[cfg(unix)]
            { parent = Some(handle); }
        }
        Ok(Self {
            path,
            id: last.ok_or_else(|| io::Error::other("missing directory"))?,
            #[cfg(windows)]
            _pins: pins,
            #[cfg(unix)]
            handle: parent.ok_or_else(|| io::Error::other("missing directory handle"))?,
        })
    }

    fn read(&self, name: &OsStr) -> io::Result<File> {
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            use windows_sys::Win32::Storage::FileSystem::{FILE_FLAG_OPEN_REPARSE_POINT, FILE_SHARE_DELETE, FILE_SHARE_READ};
            File::options().read(true).share_mode(FILE_SHARE_READ | FILE_SHARE_DELETE)
                .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT).open(self.path.join(name))
        }
        #[cfg(unix)]
        {
            open_at(&self.handle, name, libc::O_RDONLY | libc::O_NONBLOCK)
        }
    }

    fn inspect(&self, name: &OsStr) -> io::Result<Option<Snapshot>> {
        optional(self.read(name))?.as_ref().map(snapshot).transpose()
    }
}

#[cfg(unix)]
fn component(name: &OsStr) -> io::Result<std::ffi::CString> {
    use std::os::unix::ffi::OsStrExt;
    Ok(std::ffi::CString::new(name.as_bytes())?)
}

#[cfg(unix)]
fn open_at(dir: &File, name: &OsStr, flags: i32) -> io::Result<File> {
    use std::os::fd::{AsRawFd, FromRawFd};
    let name = component(name)?;
    let flags = flags | libc::O_CLOEXEC | libc::O_NOFOLLOW;
    // The directory and the nul-terminated name live across openat; only a new fd becomes owned.
    let fd = unsafe { libc::openat(dir.as_raw_fd(), name.as_ptr(), flags, 0o600 as libc::c_int) };
    if fd < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(unsafe { File::from_raw_fd(fd) })
}

fn check_origins(workspace: &Path, targets: &HashSet<Identity>) -> io::Result<()> {
    if targets.is_empty() {
        return Ok(());
    }
    #[derive(serde::Deserialize)]
    struct Header {
        kind: String,
        #[serde(default)]
        origin: String,
    }
    for entry in fs::read_dir(workspace)? {
        let entry = entry?;
        if !entry.file_name().to_str().is_some_and(sp::is_pid) || !entry.file_type()?.is_dir() {
            continue;
        }
        let dir = Directory::open(&entry.path(), None)?;
        let Some(document) = optional(dir.read(OsStr::new("project.json")))? else { continue };
        snapshot(&document)?;
        let header: Header = serde_json::from_reader(BufReader::new(document))?;
        if header.kind != crate::listening::KIND || header.origin.is_empty() || header.origin.contains("://") {
            continue;
        }
        let origin = Path::new(&header.origin);
        #[cfg(windows)]
        if matches!(origin.components().next(), Some(Component::Prefix(p)) if !matches!(
            p.kind(), std::path::Prefix::Disk(_) | std::path::Prefix::VerbatimDisk(_)
        )) {
            continue;
        }
        // An import may itself have used a link; compare its referent, never the spelling.
        let Some(info) = optional(fs::metadata(origin))? else { continue };
        if info.is_file() && targets.contains(&identity(&File::open(origin)?)?) {
            return Err(io::Error::other("cannot replace an imported recording"));
        }
    }
    Ok(())
}

struct CopyPlan {
    source: File,
    source_path: PathBuf,
    source_directory: Identity,
    original: Snapshot,
    name: OsString,
    previous: Option<Snapshot>,
}

impl CopyPlan {
    fn verify(&self, output: &Directory) -> io::Result<()> {
        let source = Directory::open(self.source_path.parent().unwrap(), None)?;
        if source.id != self.source_directory
            || source.inspect(self.source_path.file_name().unwrap())?.as_ref() != Some(&self.original)
            || output.inspect(&self.name)? != self.previous
        {
            return Err(io::Error::other("export or destination changed during save"));
        }
        Ok(())
    }
}

fn save(workspace: &Path, pid: &str, files: Vec<String>, target: Destination) -> io::Result<Value> {
    let root = Directory::open(workspace, None)?;
    let exports = root.path.join(pid).join("exports");
    let (folder, single) = match target {
        Destination::Folder(folder) => (folder, None),
        Destination::Path(path) if path.is_dir() => (path.clone(), Some(path.join(&files[0]))),
        Destination::Path(path) | Destination::File(path) => {
            let parent = std::path::absolute(&path)?.parent().ok_or_else(|| io::Error::other("missing destination directory"))?.to_owned();
            (parent, Some(path))
        }
    };
    let output = Directory::open(&folder, Some(root.id))?;
    let mut names = HashSet::new();
    let mut targets = HashSet::new();
    let mut plans = Vec::with_capacity(files.len());
    for file in files {
        let source_path = exports.join(file);
        let name = single.as_deref().unwrap_or(&source_path).file_name()
            .ok_or_else(|| io::Error::other("missing destination name"))?;
        let text = name.to_str().ok_or_else(|| io::Error::other("invalid destination name"))?;
        if !valid_part(text) {
            return Err(io::Error::other("invalid destination name"));
        }
        let key = if cfg!(any(windows, target_os = "macos")) {
            use unicode_normalization::UnicodeNormalization;
            text.nfc().collect::<String>().to_uppercase()
        } else {
            text.to_owned()
        };
        if !names.insert(key) {
            return Err(io::Error::other("duplicate export destination"));
        }
        let source_dir = Directory::open(source_path.parent().unwrap(), None)?;
        let source = source_dir.read(source_path.file_name().unwrap())?;
        let original = snapshot(&source)?;
        let previous = output.inspect(name)?;
        if let Some(old) = &previous {
            if old.id == original.id || !targets.insert(old.id) {
                return Err(io::Error::other("destination aliases an export or another destination"));
            }
        }
        plans.push(CopyPlan { name: name.to_owned(), source, source_path, source_directory: source_dir.id, original, previous });
    }
    check_origins(&root.path, &targets)?;
    let mut staged = Vec::with_capacity(plans.len());
    for plan in &mut plans {
        let mut temp = Temporary::new(&output)?;
        #[cfg(test)]
        if let Ok(result) = super::save_safety_tests::FAULT.try_with(|fault| fault(&plan.source_path, &mut temp.file)) {
            result?;
        }
        let bytes = io::copy(&mut plan.source, &mut temp.file)?;
        temp.file.sync_all()?;
        if bytes != plan.original.bytes || temp.file.metadata()?.len() != bytes {
            return Err(io::Error::other("incomplete export copy"));
        }
        staged.push(temp);
    }
    check_origins(&root.path, &targets)?;
    if plans.len() > 1 {
        for plan in &plans {
            plan.verify(&output)?;
        }
    }
    for (plan, temp) in plans.iter().zip(staged) {
        if Directory::open(&root.path, None)?.id != root.id || Directory::open(&output.path, Some(root.id))?.id != output.id {
            return Err(io::Error::other("save directory changed"));
        }
        plan.verify(&output)?;
        temp.publish(&plan.name, plan.previous.is_some())?;
    }
    Ok(match single {
        Some(path) => json!({ "path": path.to_string_lossy(), "bytes": plans[0].original.bytes }),
        None => json!({ "folder": folder.to_string_lossy(), "copied": plans.len() }),
    })
}

pub(in crate::speech) fn save_personal(
    workspace: &Path, target: &Path, bytes: &[u8],
    commit: impl for<'a> FnOnce(Box<dyn FnOnce() -> Result<(), String> + 'a>) -> Result<(), String>,
) -> Result<(), String> {
    use io::Write;
    let failed = |_: io::Error| "save_failed".to_owned();
    let name = target.file_name().ok_or("save_failed")?;
    if !target.is_absolute() || !name.to_str().is_some_and(|s| valid_part(s) && s.ends_with(".speechproj")) {
        return Err("save_failed".into());
    }
    let workspace = Directory::open(workspace, None).map_err(failed)?;
    let dir = Directory::open(target.parent().ok_or("save_failed")?, Some(workspace.id)).map_err(failed)?;
    if dir.inspect(name).map_err(failed)?.is_some() {
        return Err("save_failed".into());
    }
    let mut temp = Temporary::new(&dir).map_err(failed)?;
    temp.file.write_all(bytes).and_then(|_| temp.file.sync_all()).map_err(failed)?;
    commit(Box::new(move || temp.publish(name, false).map_err(failed)))
}

struct Temporary<'a> {
    dir: &'a Directory,
    name: OsString,
    file: File,
    published: bool,
}

impl<'a> Temporary<'a> {
    fn new(dir: &'a Directory) -> io::Result<Self> {
        let name = OsString::from(format!(".{}.tmp", uuid::Uuid::new_v4()));
        #[cfg(windows)]
        let file = {
            use std::os::windows::fs::OpenOptionsExt;
            use windows_sys::Win32::Storage::FileSystem::{FILE_SHARE_DELETE, FILE_SHARE_READ};
            File::options().read(true).write(true).create_new(true)
                .share_mode(FILE_SHARE_READ | FILE_SHARE_DELETE).open(dir.path.join(&name))?
        };
        #[cfg(unix)]
        let file = open_at(&dir.handle, &name, libc::O_RDWR | libc::O_CREAT | libc::O_EXCL)?;
        Ok(Self { dir, name, file, published: false })
    }

    fn check_name(&self) -> io::Result<()> {
        #[cfg(windows)]
        let named = {
            use std::os::windows::fs::OpenOptionsExt;
            use windows_sys::Win32::Storage::FileSystem::FILE_FLAG_OPEN_REPARSE_POINT;
            File::options().read(true).custom_flags(FILE_FLAG_OPEN_REPARSE_POINT).open(self.dir.path.join(&self.name))?
        };
        #[cfg(unix)]
        let named = self.dir.read(&self.name)?;
        if identity(&named)? != identity(&self.file)? {
            return Err(io::Error::other("temporary file replaced"));
        }
        Ok(())
    }

    fn publish(mut self, name: &OsStr, replace: bool) -> io::Result<()> {
        self.check_name()?;
        #[cfg(windows)]
        {
            use std::os::windows::ffi::OsStrExt;
            use windows_sys::Win32::Storage::FileSystem::{MoveFileExW, MOVEFILE_REPLACE_EXISTING};
            let wide = |name: &OsStr| self.dir.path.join(name).as_os_str().encode_wide().chain([0]).collect::<Vec<_>>();
            let from = wide(&self.name);
            let to = wide(name);
            let flags = if replace { MOVEFILE_REPLACE_EXISTING } else { 0 };
            // Both paths are nul-terminated siblings below the pinned directory.
            if unsafe { MoveFileExW(from.as_ptr(), to.as_ptr(), flags) } == 0 {
                return Err(io::Error::last_os_error());
            }
        }
        #[cfg(unix)]
        {
            use std::os::fd::AsRawFd;
            let fd = self.dir.handle.as_raw_fd();
            let from = component(&self.name)?;
            let to = component(name)?;
            // linkat is exclusive for a new name. Only a verified replacement may use renameat.
            if replace {
                if unsafe { libc::renameat(fd, from.as_ptr(), fd, to.as_ptr()) } != 0 {
                    return Err(io::Error::last_os_error());
                }
            } else {
                if unsafe { libc::linkat(fd, from.as_ptr(), fd, to.as_ptr(), 0) } != 0 {
                    return Err(io::Error::last_os_error());
                }
                self.unlink()?;
            }
        }
        self.published = true;
        Ok(())
    }

    fn unlink(&self) -> io::Result<()> {
        #[cfg(windows)]
        {
            fs::remove_file(self.dir.path.join(&self.name))
        }
        #[cfg(unix)]
        {
            use std::os::fd::AsRawFd;
            let name = component(&self.name)?;
            if unsafe { libc::unlinkat(self.dir.handle.as_raw_fd(), name.as_ptr(), 0) } != 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(())
        }
    }
}

impl Drop for Temporary<'_> {
    fn drop(&mut self) {
        if !self.published && self.check_name().is_ok() {
            if let Err(error) = self.unlink() {
                tracing::warn!("temporary export cleanup failed: {}", error.kind());
            }
        }
    }
}
