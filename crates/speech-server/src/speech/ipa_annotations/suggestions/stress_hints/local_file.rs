use super::{Pin, Failure};
use std::{fs::File, io::{self, Read}, path::Path};
use sha2::{Digest, Sha256};

#[cfg(windows)]
fn open(root: &Path, relative: &Path) -> io::Result<(File, Vec<File>)> {
    use std::os::windows::{fs::OpenOptionsExt, io::AsRawHandle, ffi::OsStringExt};
    use windows_sys::Win32::Storage::FileSystem::{
        GetFileInformationByHandle, GetFinalPathNameByHandleW, BY_HANDLE_FILE_INFORMATION,
        FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, FILE_SHARE_READ,
    };
    if !matches!(root.components().next(), Some(std::path::Component::Prefix(p))
        if matches!(p.kind(), std::path::Prefix::VerbatimDisk(_))) {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    let mut path = root.to_owned();
    let mut dirs = Vec::new();
    let mut parts = relative.iter();
    loop {
        let next = parts.next();
        // Without delete sharing, ancestors cannot be swapped under the next open.
        let file = File::options().read(true).share_mode(FILE_SHARE_READ)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT).open(&path)?;
        let info = file.metadata()?;
        if crate::model_storage::linked(&info) || (next.is_some() && !info.is_dir()) {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        if let Some(component) = next {
            dirs.push(file);
            path.push(component);
            continue;
        }
        let mut identity = BY_HANDLE_FILE_INFORMATION::default();
        let mut name = vec![0u16; 32768];
        // Both buffers and the file handle outlive these synchronous calls.
        let length = unsafe {
            if GetFileInformationByHandle(file.as_raw_handle(), &mut identity) == 0 {
                return Err(io::Error::last_os_error());
            }
            GetFinalPathNameByHandleW(file.as_raw_handle(), name.as_mut_ptr(), name.len() as u32, 0)
        } as usize;
        if !info.is_file() || identity.nNumberOfLinks != 1 || length == 0 || length >= name.len()
            || std::ffi::OsString::from_wide(&name[..length]) != path.as_os_str()
        {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        return Ok((file, dirs));
    }
}

#[cfg(unix)]
fn open(root: &Path, relative: &Path) -> io::Result<(File, Vec<File>)> {
    use std::os::{fd::{AsRawFd, FromRawFd}, unix::{ffi::OsStrExt, fs::{MetadataExt, OpenOptionsExt}}};
    let flags = libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_CLOEXEC;
    let mut parent = File::options().read(true).custom_flags(flags | libc::O_DIRECTORY).open(root)?;
    let mut parts = relative.iter().peekable();
    while let Some(part) = parts.next() {
        let name = std::ffi::CString::new(part.as_bytes())?;
        let directory = if parts.peek().is_some() { libc::O_DIRECTORY } else { 0 };
        // The directory descriptor anchors each lookup even during a rename.
        let fd = unsafe { libc::openat(parent.as_raw_fd(), name.as_ptr(), flags | directory | libc::O_NOCTTY) };
        if fd < 0 { return Err(io::Error::last_os_error()); }
        parent = unsafe { File::from_raw_fd(fd) };
    }
    let info = parent.metadata()?;
    let expected = std::fs::symlink_metadata(root.join(relative))?;
    if !info.is_file() || info.nlink() != 1 || info.dev() != expected.dev() || info.ino() != expected.ino() {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    Ok((parent, Vec::new()))
}

pub(super) fn digest(bytes: &[u8]) -> String {
    Sha256::digest(bytes).iter().map(|b| format!("{b:02x}")).collect()
}

pub(super) fn read(root: &Path, pin: &Pin, check: &impl Fn() -> Result<(), Failure>) -> Result<Vec<u8>, Failure> {
    let relative = Path::new(pin.path);
    if !relative.components().all(|part| matches!(part, std::path::Component::Normal(_))) {
        return Err("unsafe_file");
    }
    let (mut file, _parents) = open(root, relative).map_err(|e| match e.kind() {
        io::ErrorKind::NotFound => "input_missing",
        io::ErrorKind::PermissionDenied => "unsafe_file",
        _ => "input_unavailable",
    })?;
    let initial = file.metadata().map_err(|_| "input_unavailable")?;
    if initial.len() != pin.size { return Err("invalid_size"); }
    let mut bytes = Vec::with_capacity(pin.size as usize);
    let mut buffer = [0; 32768];
    loop {
        check()?;
        let count = file.read(&mut buffer).map_err(|_| "read_failed")?;
        if count == 0 { break; }
        if bytes.len() + count > pin.size as usize { return Err("invalid_size"); }
        bytes.extend_from_slice(&buffer[..count]);
    }
    if bytes.len() as u64 != pin.size { return Err("invalid_size"); }
    if digest(&bytes) != pin.sha { return Err("invalid_sha256"); }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let (current, _) = open(root, relative).map_err(|_| "input_changed")?;
        let info = current.metadata().map_err(|_| "input_changed")?;
        if initial.dev() != info.dev() || initial.ino() != info.ino() { return Err("input_changed"); }
    }
    check()?;
    Ok(bytes)
}
