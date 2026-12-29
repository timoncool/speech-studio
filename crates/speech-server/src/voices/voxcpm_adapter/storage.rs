use std::{
    collections::{HashMap, HashSet},
    fs::{self, File, OpenOptions},
    io::{Read, Write},
    path::{Component, Path, PathBuf},
    sync::OnceLock,
};

use anyhow::{ensure, Context, Result};
use sha2::{Digest, Sha256};

use super::{format, validate, Adapter, Current, Factors, Kind, Profile, Provenance, RunContext, Snapshot, VOXR};
use super::super::voxcpm_process::Artifact;
use super::super::voxcpm_train::{Device, EvalMetric, Mode, Primary, Training, VerifiedAdapter};

const MAX_RECORD: u64 = 1024 * 1024;

pub(super) fn digest(bytes: &[u8]) -> String {
    Sha256::digest(bytes).iter().map(|byte| format!("{byte:02x}")).collect()
}

fn is_digest(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
}

fn opaque(s: &str) -> bool {
    (1..=128).contains(&s.len()) && s.bytes().all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
}

impl RunContext {
    fn check(&self) -> Result<()> {
        ensure!(opaque(&self.profile.voxr_revision) && is_digest(&self.profile.train_gguf_sha256)
            && is_digest(&self.profile.voxr_archive_sha256)
            && !self.profile.voxr_version.trim().is_empty() && self.profile.voxr_version.len() <= 128
            && is_digest(&self.dataset_sha256), "invalid profile or dataset fingerprint");
        ensure!([&self.run_id, &self.dataset_id, &self.profile.profile_id].iter().all(|s| opaque(s))
            && (1..=128).contains(&self.device_id.len()) && !self.device_id.trim().is_empty()
            && !self.device_id.trim().eq_ignore_ascii_case("cuda")
            && self.warm_start_adapter_id.as_deref().is_none_or(opaque), "invalid provenance");
        ensure!(self.epochs > 0, "no training epochs");
        ensure!(self.rank > 0 && self.alpha.is_finite() && self.alpha > 0.
            && self.lr.is_finite() && self.lr > 0. && self.max_patches > 0
            && self.seed <= (1 << 53) - 1, "invalid recipe");
        Ok(())
    }
}

impl Provenance {
    fn partial(&self) -> bool {
        self.primary_sha256.is_empty()
    }

    fn check(&self) -> Result<()> {
        self.run.check()?;
        if self.partial() {
            ensure!(self.best_epoch.is_none() && !self.epoch_sha256.is_empty()
                && self.epoch_sha256.len() <= self.epochs as usize
                && self.epoch_sha256.iter().all(|sha| is_digest(sha)), "invalid partial receipt");
            return Ok(());
        }
        ensure!(self.epochs > 0 && self.epochs as usize == self.epoch_sha256.len()
            && is_digest(&self.primary_sha256)
            && self.epoch_sha256.iter().all(|s| is_digest(s)), "invalid artifact digests");
        match self.best_epoch {
            Some(n) => ensure!(self.eval_rows > 0 && (1..=self.epochs).contains(&n), "invalid best epoch"),
            None => ensure!(self.eval_rows == 0, "missing best epoch"),
        }
        Ok(())
    }

    fn primary(&self) -> (Kind, u32) {
        match self.best_epoch {
            Some(epoch) => (Kind::Best, epoch),
            None => (Kind::Last, self.epochs),
        }
    }

    fn versions(&self, id: &str, current: &Current<'_>) -> Vec<Adapter> {
        let compatible = self.profile.voxr_revision == VOXR && self.profile == *current.profile;
        let mut versions = Vec::new();
        let primary = (!self.partial()).then(|| self.primary());
        for (kind, epoch) in (1..=self.epoch_sha256.len() as u32).map(|n| (Kind::Epoch, n)).chain(primary) {
            let suffix = match kind {
                Kind::Epoch => epoch.to_string(),
                Kind::Best => "best".into(),
                Kind::Last => "last".into(),
            };
            versions.push(Adapter {
                adapter_id: format!("{id}-{suffix}"),
                kind,
                epoch,
                run_id: self.run_id.clone(),
                profile_id: self.profile.profile_id.clone(),
                rank: self.rank,
                alpha: self.alpha,
                can_compare: compatible && current.can_compare,
                can_render: compatible && current.can_render,
                can_scale: false,
                can_warm_start: compatible && current.can_warm_start,
                reason: if !compatible {
                    Some("incompatible_profile")
                } else if !current.can_render {
                    Some("render_unavailable")
                } else {
                    None
                },
            });
        }
        versions
    }
}

// A lock on the leaf alone would not pin the path passed to voxr.
fn guard(path: &Path, directory: bool) -> Result<File> {
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        use windows_sys::Win32::Storage::FileSystem::{
            FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, FILE_SHARE_READ, FILE_SHARE_WRITE,
        };
        // Renaming a child requires write access to its parent. Neither kind
        // of handle shares DELETE, and a verified file never shares WRITE.
        let sharing = if directory { FILE_SHARE_READ | FILE_SHARE_WRITE } else { FILE_SHARE_READ };
        options.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_BACKUP_SEMANTICS)
            .share_mode(sharing);
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    let file = options.open(path).context(if directory {
        "cannot pin adapter directory"
    } else {
        "cannot lock adapter file"
    })?;
    let meta = file.metadata()?;
    ensure!(if directory { meta.is_dir() } else { meta.is_file() }, "wrong file type");
    #[cfg(windows)]
    {
        use std::os::windows::{fs::MetadataExt, io::AsRawHandle};
        use windows_sys::Win32::Storage::FileSystem::{
            GetFileInformationByHandle, BY_HANDLE_FILE_INFORMATION, FILE_ATTRIBUTE_REPARSE_POINT,
        };
        ensure!(meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT == 0, "reparse point");
        if !directory {
            let mut info = BY_HANDLE_FILE_INFORMATION::default();
            // The file owns the handle and info is a writable output for this call.
            if unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut info) } == 0 {
                return Err(std::io::Error::last_os_error().into());
            }
            ensure!(info.nNumberOfLinks == 1, "linked adapter");
        }
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        ensure!(directory || meta.nlink() == 1, "linked adapter");
    }
    Ok(file)
}

fn file_digest(file: &mut File) -> Result<String> {
    std::io::Seek::rewind(file)?;
    let mut hash = Sha256::new();
    let mut chunk = [0u8; 64 * 1024];
    loop {
        let n = file.read(&mut chunk)?;
        if n == 0 { break; }
        hash.update(&chunk[..n]);
    }
    Ok(hash.finalize().iter().map(|b| format!("{b:02x}")).collect())
}

fn validated_bytes(file: &mut File, factors: Factors) -> Result<Vec<u8>> {
    std::io::Seek::rewind(file)?;
    let size = usize::try_from(file.metadata()?.len())?;
    let mut prefix = [0; 8];
    file.read_exact(&mut prefix)?;
    format::check_size(&prefix, size, factors)?;
    let end = 8 + u64::from_le_bytes(prefix) as usize;
    let mut bytes = vec![0; end];
    bytes[..8].copy_from_slice(&prefix);
    file.read_exact(&mut bytes[8..])?;
    format::check_header(&bytes[8..], factors)?;
    bytes.try_reserve_exact(size - end)?;
    bytes.resize(size, 0);
    file.read_exact(&mut bytes[end..])?;
    ensure!(file.metadata()?.len() == size as u64, "adapter length changed");
    validate(&bytes, factors)?;
    Ok(bytes)
}

fn read_weights(path: &Path, factors: Factors, expected: &str) -> Result<(File, Vec<u8>)> {
    let mut file = guard(path, false)?;
    let bytes = validated_bytes(&mut file, factors)?;
    ensure!(digest(&bytes) == expected, "adapter digest mismatch");
    Ok((file, bytes))
}

pub(super) type Identity = (u64, u64);

#[cfg(windows)]
pub(super) fn identity(file: &File) -> Result<Identity> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Storage::FileSystem::{GetFileInformationByHandle, BY_HANDLE_FILE_INFORMATION};
    let mut info = BY_HANDLE_FILE_INFORMATION::default();
    // The handle is borrowed and info is writable for the duration of the call.
    if unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut info) } == 0 {
        return Err(std::io::Error::last_os_error().into());
    }
    Ok((info.dwVolumeSerialNumber.into(), (u64::from(info.nFileIndexHigh) << 32) | u64::from(info.nFileIndexLow)))
}

#[cfg(unix)]
pub(super) fn identity(file: &File) -> Result<Identity> {
    use std::os::unix::fs::MetadataExt;
    let meta = file.metadata()?;
    Ok((meta.dev(), meta.ino()))
}

pub(super) struct Pending {
    pub(super) file: File,
    #[cfg(all(test, windows))]
    pub(super) path: PathBuf,
    #[cfg(windows)]
    committed: bool,
    #[cfg(windows)]
    parent: File,
}

#[cfg(windows)]
fn delete_handle(file: &File) -> Result<()> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Storage::FileSystem::{
        FileDispositionInfo, SetFileInformationByHandle, FILE_DISPOSITION_INFO,
    };
    let mut info = FILE_DISPOSITION_INFO::default();
    // DeleteFile is the first and only flag in FILE_DISPOSITION_INFO.
    unsafe { std::ptr::from_mut(&mut info).cast::<u8>().write(1) };
    // Disposition applies to the opened object, not to a later occupant of its name.
    if unsafe { SetFileInformationByHandle(file.as_raw_handle(), FileDispositionInfo,
        std::ptr::from_ref(&info).cast(), std::mem::size_of_val(&info) as u32) } == 0 {
        return Err(std::io::Error::last_os_error().into());
    }
    Ok(())
}

#[cfg(windows)]
impl Drop for Pending {
    fn drop(&mut self) {
        if !self.committed {
            if let Err(error) = delete_handle(&self.file) {
                tracing::warn!(%error, "cannot discard unpublished adapter file");
            }
        }
    }
}

impl Pending {
    #[cfg(all(test, windows))]
    pub(super) fn write(parent: &Path, bytes: &[u8]) -> Result<Self> {
        Self::write_pinned(parent, bytes, &guard(parent, true)?)
    }

    fn write_pinned(parent: &Path, bytes: &[u8], pinned: &File) -> Result<Self> {
        #[cfg(windows)]
        let mut pending = {
            let path = parent.join(format!(".pending-{}", uuid::Uuid::new_v4()));
            let parent = pinned.try_clone()?;
            let file = create_nt_leaf(&parent, path.file_name().context("missing pending name")?, false, true)?;
            Self { file, parent, #[cfg(test)] path, committed: false }
        };
        #[cfg(target_os = "linux")]
        let mut pending = {
            use std::os::{fd::FromRawFd, unix::ffi::OsStrExt};
            let directory = std::ffi::CString::new(parent.as_os_str().as_bytes())?;
            // O_TMPFILE keeps the inode unnamed until linkat publishes this descriptor.
            let fd = unsafe { libc::open(directory.as_ptr(), libc::O_TMPFILE | libc::O_RDWR | libc::O_CLOEXEC,
                0o600 as libc::mode_t) };
            if fd < 0 {
                return Err(std::io::Error::last_os_error().into());
            }
            Self { file: unsafe { File::from_raw_fd(fd) } }
        };
        #[cfg(not(any(windows, target_os = "linux")))]
        let mut pending: Self = anyhow::bail!("unsupported adapter storage platform");
        pending.file.write_all(bytes)?;
        pending.file.sync_all()?;
        Ok(pending)
    }

    #[cfg(windows)]
    pub(super) fn install(mut self, destination: &Path) -> Result<Identity> {
        use std::os::windows::{ffi::OsStrExt, io::AsRawHandle};
        use windows_sys::Win32::Storage::FileSystem::FILE_RENAME_INFO;
        use std::ffi::c_void;
        #[link(name = "ntdll")]
        unsafe extern "system" {
            fn NtSetInformationFile(handle: *mut c_void, status: *mut [usize; 2],
                info: *mut c_void, length: u32, class: u32) -> i32;
            fn RtlNtStatusToDosError(status: i32) -> u32;
        }
        let mut status = [0usize; 2];
        let id = identity(&self.file)?;
        let name: Vec<_> = destination.file_name().context("missing destination leaf")?.encode_wide().collect();
        let length = std::mem::size_of_val(name.as_slice());
        let size = std::mem::size_of::<FILE_RENAME_INFO>() + length;
        let mut buffer = vec![0usize; size.div_ceil(std::mem::size_of::<usize>())];
        let info = buffer.as_mut_ptr().cast::<FILE_RENAME_INFO>();
        // Aligned, zero-filled storage includes the variable UTF-16 tail.
        // ReplaceIfExists is false; the pending handle denies writes and deletion.
        let result = unsafe {
            (*info).RootDirectory = self.parent.as_raw_handle();
            (*info).FileNameLength = length as u32;
            std::ptr::copy_nonoverlapping(name.as_ptr(), std::ptr::addr_of_mut!((*info).FileName).cast(), name.len());
            // FileRenameInformation (10) resolves only the leaf against the
            // original directory, even if its pathname now redirects elsewhere.
            NtSetInformationFile(self.file.as_raw_handle(), &mut status, info.cast(), size as u32, 10)
        };
        if result < 0 {
            return Err(std::io::Error::from_raw_os_error(unsafe { RtlNtStatusToDosError(result) } as i32).into());
        }
        self.committed = true;
        Ok(id)
    }

    #[cfg(target_os = "linux")]
    fn install(self, destination: &Path) -> Result<Identity> {
        use std::os::{fd::AsRawFd, unix::ffi::OsStrExt};
        let id = identity(&self.file)?;
        let source = std::ffi::CString::new(format!("/proc/self/fd/{}", self.file.as_raw_fd()))?;
        let target = std::ffi::CString::new(destination.as_os_str().as_bytes())?;
        // Both C strings and the source descriptor outlive linkat. It never replaces a name.
        if unsafe { libc::linkat(libc::AT_FDCWD, source.as_ptr(), libc::AT_FDCWD,
            target.as_ptr(), libc::AT_SYMLINK_FOLLOW) } != 0 {
            return Err(std::io::Error::last_os_error().into());
        }
        Ok(id)
    }

    #[cfg(not(any(windows, target_os = "linux")))]
    fn install(self, _: &Path) -> Result<Identity> {
        anyhow::bail!("unsupported adapter storage platform")
    }
}

#[cfg(target_os = "linux")]
fn move_exclusive(from: &Path, to: &Path) -> Result<()> {
    use std::os::unix::ffi::OsStrExt;
    let from = std::ffi::CString::new(from.as_os_str().as_bytes())?;
    let to = std::ffi::CString::new(to.as_os_str().as_bytes())?;
    // The two NUL-terminated paths stay live through the syscall.
    if unsafe { libc::renameat2(libc::AT_FDCWD, from.as_ptr(), libc::AT_FDCWD,
        to.as_ptr(), libc::RENAME_NOREPLACE) } != 0 {
        return Err(std::io::Error::last_os_error().into());
    }
    Ok(())
}

#[cfg(target_os = "linux")]
pub(super) fn retire_file(path: &Path, expected: Identity, before_move: impl FnOnce()) -> Result<()> {
    retire_entry(path, expected, false, before_move)
}

#[cfg(target_os = "linux")]
pub(super) fn retire_entry(path: &Path, expected: Identity, directory: bool, before_move: impl FnOnce()) -> Result<()> {
    retire_into(path, expected, directory, path.parent().context("missing parent")?, before_move)
}

#[cfg(target_os = "linux")]
fn retire_into(path: &Path, expected: Identity, directory: bool, model: &Path, before_move: impl FnOnce()) -> Result<()> {
    use std::os::unix::fs::DirBuilderExt;
    let original = guard(path, directory)?;
    ensure!(identity(&original)? == expected, "owned file replaced");
    // A persistent sibling outside attempts and object storage never needs
    // pathname-based cleanup of the quarantine itself.
    let private = model.join(".retired");
    match fs::DirBuilder::new().mode(0o700).create(&private) {
        Ok(()) => {}
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
        Err(error) => return Err(error.into()),
    }
    let mut guards = Vec::new();
    let pinned = pin_dir(&private, &mut guards)?;
    use std::os::{fd::AsRawFd, unix::fs::{MetadataExt, OpenOptionsExt}};
    let meta = guards[0].metadata()?;
    ensure!(meta.uid() == unsafe { libc::geteuid() } && meta.mode() & 0o077 == 0,
        "unsafe adapter quarantine permissions");
    let writable = if directory {
        None
    } else {
        let file = OpenOptions::new().write(true).custom_flags(libc::O_NONBLOCK)
            .open(format!("/proc/self/fd/{}", original.as_raw_fd()))?;
        ensure!(identity(&file)? == expected, "wrong retirement handle");
        Some(file)
    };
    let retired = pinned.join(format!(".retired-{}-{}", expected.1, uuid::Uuid::new_v4()));
    before_move();
    // First detach the entry into a private namespace, then verify the
    // captured object. Never unlink the original, publicly replaceable name.
    move_exclusive(path, &retired)?;
    let captured = fs::symlink_metadata(&retired)?;
    if (captured.dev(), captured.ino()) != expected {
        move_exclusive(&retired, path).context("replacement retained in quarantine")?;
        anyhow::bail!("owned file exchanged during cleanup");
    }
    // Linux has no conditional unlink by inode. Retain an empty tombstone
    // rather than unlinking a replaceable name, even inside private quarantine.
    if let Some(file) = writable {
        ensure!(file.metadata()?.nlink() == 1, "linked retirement object");
        file.set_len(0)?;
    } else if fs::read_dir(format!("/proc/self/fd/{}", original.as_raw_fd()))?.next().is_some() {
        move_exclusive(&retired, path).context("nonempty directory retained in quarantine")?;
        anyhow::bail!("unowned entries remain in directory");
    }
    Ok(())
}

fn remove_owned(path: &Path, expected: Identity, _model: &Path) -> Result<()> {
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        use windows_sys::Win32::Storage::FileSystem::{DELETE, FILE_FLAG_OPEN_REPARSE_POINT, FILE_READ_ATTRIBUTES};
        let file = OpenOptions::new().read(true).access_mode(DELETE | FILE_READ_ATTRIBUTES)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT).share_mode(0).open(path)?;
        ensure!(identity(&file)? == expected, "owned file replaced");
        delete_handle(&file)?;
    }
    #[cfg(target_os = "linux")]
    retire_into(path, expected, false, _model, || {})?;
    #[cfg(not(any(windows, target_os = "linux")))]
    anyhow::bail!("unsupported adapter storage platform");
    Ok(())
}

fn remove_directory(path: &Path, expected: Identity, _model: &Path) -> Result<()> {
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        use windows_sys::Win32::Storage::FileSystem::{
            DELETE, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, FILE_READ_ATTRIBUTES,
        };
        let directory = OpenOptions::new().read(true).access_mode(DELETE | FILE_READ_ATTRIBUTES)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_BACKUP_SEMANTICS)
            .share_mode(0).open(path)?;
        ensure!(directory.metadata()?.is_dir() && identity(&directory)? == expected, "directory replaced");
        delete_handle(&directory)?;
    }
    #[cfg(target_os = "linux")]
    retire_into(path, expected, true, _model, || {})?;
    #[cfg(not(any(windows, target_os = "linux")))]
    anyhow::bail!("unsupported adapter storage platform");
    Ok(())
}

// The writer holds the library lock through verification and cleanup. Only
// objects created by this transaction are candidates for rollback.
#[derive(Default)]
struct Installation {
    model: PathBuf,
    created: Vec<(PathBuf, Identity)>,
    #[cfg(target_os = "linux")]
    pins: HashMap<PathBuf, File>,
}

#[cfg(target_os = "linux")]
pub(super) fn lease_read(file: &File) -> Result<()> {
    use std::os::fd::AsRawFd;
    let fd = file.as_raw_fd();
    // Linux F_SETSIG: use a normally ignored lease notification rather than
    // SIGIO. No process-wide handler or signal-mask change is needed.
    const SET_SIGNAL: libc::c_int = 10;
    const SET_LEASE: libc::c_int = 1024;
    if unsafe { libc::fcntl(fd, SET_SIGNAL, libc::SIGURG) } < 0
        || unsafe { libc::fcntl(fd, SET_LEASE, libc::F_RDLCK as libc::c_int) } < 0
    {
        return Err(std::io::Error::last_os_error()).context("cannot protect adapter against mapped writes");
    }
    Ok(())
}

impl Installation {
    #[cfg(target_os = "linux")]
    fn lease(&mut self, path: &Path) -> Result<()> {
        let file = match self.pins.entry(path.to_owned()) {
            std::collections::hash_map::Entry::Occupied(entry) => entry.into_mut(),
            std::collections::hash_map::Entry::Vacant(entry) => entry.insert(guard(path, false)?),
        };
        lease_read(file)?;
        ensure!(identity(file)? == identity(&guard(path, false)?)?, "installed object replaced");
        Ok(())
    }

    fn install(&mut self, parent: &Path, path: &Path, bytes: &[u8], pinned: &File) -> Result<()> {
        match fs::symlink_metadata(path) {
            Ok(_) => Ok(()),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                let pending = Pending::write_pinned(parent, bytes, pinned)?;
                #[cfg(target_os = "linux")]
                {
                    use std::os::fd::AsRawFd;
                    let pin = File::open(format!("/proc/self/fd/{}", pending.file.as_raw_fd()))?;
                    self.pins.insert(path.to_owned(), pin);
                }
                let id = pending.install(path)?;
                self.created.push((path.to_owned(), id));
                Ok(())
            }
            Err(error) => Err(error.into()),
        }
    }
}

impl Drop for Installation {
    fn drop(&mut self) {
        for (path, id) in self.created.drain(..).rev() {
            #[cfg(target_os = "linux")]
            if let Some(pin) = self.pins.get(&path) {
                use std::os::fd::AsRawFd;
                // Release our own lease before reopening for truncation. Keep
                // the descriptor itself alive so the inode cannot be recycled.
                let fd = pin.as_raw_fd();
                if unsafe { libc::fcntl(fd, 1025) } != libc::F_UNLCK as i32
                    && unsafe { libc::fcntl(fd, 1024, libc::F_UNLCK as i32) } < 0
                {
                    tracing::warn!(error = %std::io::Error::last_os_error(), "cannot release rollback lease");
                }
            }
            if let Err(error) = remove_owned(&path, id, &self.model) {
                tracing::warn!(%error, "adapter object rollback refused");
            }
        }
    }
}

// Shapes and names have already been checked against the fixed profile.
fn tensor_digest(bytes: &[u8]) -> Result<[u8; 32]> {
    let tensors = safetensors::tensor::SafeTensors::deserialize(bytes)?;
    let mut hash = Sha256::new();
    for (module, _, _) in format::projections() {
        for suffix in ["a", "b"] {
            hash.update(tensors.tensor(&format!("{module}.lora_{suffix}"))?.data());
        }
    }
    Ok(hash.finalize().into())
}

struct ArtifactReceipt {
    id: Identity,
    digest: OnceLock<String>,
    validated: OnceLock<()>,
    _file: File,
}

/// Writes a private staging copy, never the native producer's output.
pub(crate) struct ArtifactWriter<'a> {
    file: File,
    hash: Sha256,
    receipt: &'a ArtifactReceipt,
}

impl Write for ArtifactWriter<'_> {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        let written = self.file.write(bytes)?;
        self.hash.update(&bytes[..written]);
        Ok(written)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        self.file.flush()
    }
}

impl ArtifactWriter<'_> {
    pub(crate) fn finish(self) -> Result<()> {
        self.file.sync_all()?;
        let sha = self.hash.finalize().iter().map(|byte| format!("{byte:02x}")).collect::<String>();
        ensure!(self.receipt.digest.set(sha).is_ok(), "artifact already finalized");
        Ok(())
    }
}

struct RunnerOutput {
    id: Identity,
    run: RunContext,
    files: HashMap<std::ffi::OsString, ArtifactReceipt>,
    completed: OnceLock<Provenance>,
    published: OnceLock<()>,
    #[cfg(unix)]
    _directory: File,
}

#[cfg(target_os = "linux")]
fn watch_changes(parent: &Path, extra: u32) -> Result<File> {
    use std::os::{fd::FromRawFd, unix::ffi::OsStrExt};
    let parent = std::ffi::CString::new(parent.as_os_str().as_bytes())?;
    let fd = unsafe { libc::inotify_init1(libc::IN_NONBLOCK | libc::IN_CLOEXEC) };
    if fd < 0 {
        return Err(std::io::Error::last_os_error().into());
    }
    // inotify_init1 returned a new descriptor, now owned only by watch.
    let watch = unsafe { File::from_raw_fd(fd) };
    let mask = extra | libc::IN_CREATE | libc::IN_DELETE | libc::IN_MOVE | libc::IN_DELETE_SELF | libc::IN_MOVE_SELF;
    if unsafe { libc::inotify_add_watch(fd, parent.as_ptr(), mask) } < 0 {
        return Err(std::io::Error::last_os_error().into());
    }
    Ok(watch)
}

#[cfg(target_os = "linux")]
fn create_owned(path: &Path) -> Result<File> {
    use std::os::unix::{ffi::OsStrExt, fs::DirBuilderExt};
    let parent = path.parent().context("missing directory parent")?;
    let name = path.file_name().context("missing directory name")?.as_bytes();
    let mut watch = watch_changes(parent, 0)?;
    fs::DirBuilder::new().mode(0o700).create(path)?;
    let directory = guard(path, true)?;
    let mut events = [0u8; 4096];
    let mut created = false;
    loop {
        let n = match watch.read(&mut events) {
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => break,
            Err(e) => return Err(e.into()),
            Ok(n) => n,
        };
        let mut data = &events[..n];
        let head = std::mem::size_of::<libc::inotify_event>();
        ensure!(n > 0, "missing creation events");
        while !data.is_empty() {
            ensure!(data.len() >= head, "short creation event");
            // inotify records may start at an unaligned byte address.
            let event = unsafe { data.as_ptr().cast::<libc::inotify_event>().read_unaligned() };
            let end = head + event.len as usize;
            ensure!(end <= data.len() && end > head, "directory watch invalidated");
            if data[head..end].split(|b| *b == 0).next() == Some(name) {
                ensure!(!created && event.mask == (libc::IN_CREATE | libc::IN_ISDIR), "directory exchanged during creation");
                created = true;
            }
            data = &data[end..];
        }
    }
    ensure!(created, "missing directory creation event");
    Ok(directory)
}

#[cfg(windows)]
pub(super) fn create_relative(parent: &File, leaf: &std::ffi::OsStr, directory: bool) -> Result<File> {
    create_nt_leaf(parent, leaf, directory, false)
}

#[cfg(windows)]
fn create_nt_leaf(parent: &File, leaf: &std::ffi::OsStr, directory: bool, pending: bool) -> Result<File> {
    nt_leaf(parent, leaf, directory, pending, 2)
}

#[cfg(windows)]
pub(super) fn nt_leaf(parent: &File, leaf: &std::ffi::OsStr, directory: bool, pending: bool, disposition: u32) -> Result<File> {
    use std::{ffi::c_void, os::windows::{ffi::OsStrExt, io::{AsRawHandle, FromRawHandle}}};
    use windows_sys::Win32::Storage::FileSystem::{FILE_SHARE_READ, FILE_SHARE_WRITE, FILE_READ_ATTRIBUTES};

    // Win32 CreateDirectory does not return the created handle. FILE_CREATE
    // relative to the pinned parent creates and pins the leaf in one operation.
    #[repr(C)]
    struct UnicodeName { length: u16, capacity: u16, data: *mut u16 }
    #[repr(C)]
    struct Attributes {
        length: u32, parent: *mut c_void, name: *mut UnicodeName, flags: u32,
        security: *mut c_void, qos: *mut c_void,
    }
    #[link(name = "ntdll")]
    unsafe extern "system" {
        fn NtCreateFile(handle: *mut *mut c_void, access: u32, attributes: *mut Attributes,
            status: *mut [usize; 2], allocation: *const i64, flags: u32, sharing: u32,
            disposition: u32, options: u32, ea: *const c_void, ea_len: u32) -> i32;
        fn RtlNtStatusToDosError(status: i32) -> u32;
    }
    let mut data: Vec<u16> = leaf.encode_wide().collect();
    ensure!(!data.is_empty() && !data.iter().any(|c| matches!(*c, 0 | 47 | 58 | 92)), "invalid leaf");
    let sharing = if pending { 0 } else { FILE_SHARE_READ | FILE_SHARE_WRITE };
    let (access, options) = if disposition != 2 {
        // FILE_OPEN / FILE_OPEN_IF. Never traverse a reparse point.
        (FILE_READ_ATTRIBUTES | 0x100000, if directory { 0x200021 } else { 0x200060 })
    } else if pending {
        use windows_sys::Win32::{Foundation::{GENERIC_READ, GENERIC_WRITE}, Storage::FileSystem::DELETE};
        (GENERIC_READ | GENERIC_WRITE | DELETE | 0x100000, 0x200060)
    } else if directory {
        (FILE_READ_ATTRIBUTES | 0x100000, 0x21)
    } else {
        // GENERIC_WRITE | FILE_READ_ATTRIBUTES | SYNCHRONIZE,
        // FILE_NON_DIRECTORY_FILE | FILE_OPEN_REPARSE_POINT | FILE_SYNCHRONOUS_IO_NONALERT.
        (0x40100000 | FILE_READ_ATTRIBUTES, 0x200060)
    };
    let length = u16::try_from(data.len() * 2)?;
    let mut name = UnicodeName { length, capacity: length, data: data.as_mut_ptr() };
    let mut attrs = Attributes {
        length: std::mem::size_of::<Attributes>() as u32, parent: parent.as_raw_handle(),
        // OBJ_CASE_INSENSITIVE | OBJ_DONT_REPARSE
        name: &mut name, flags: 0x1040, security: std::ptr::null_mut(), qos: std::ptr::null_mut(),
    };
    let mut handle = std::ptr::null_mut();
    let mut status = [0usize; 2];
    // The NT name, attributes and IO_STATUS_BLOCK live through synchronous creation.
    let result = unsafe {
        NtCreateFile(&mut handle, access, &mut attrs, &mut status,
            std::ptr::null(), 0, sharing, disposition, options, std::ptr::null(), 0)
    };
    if result < 0 {
        return Err(std::io::Error::from_raw_os_error(unsafe { RtlNtStatusToDosError(result) } as i32).into());
    }
    // NtCreateFile transferred one owned handle on success.
    let file = unsafe { File::from_raw_handle(handle) };
    use std::os::windows::fs::MetadataExt;
    let metadata = file.metadata()?;
    ensure!(metadata.file_attributes() & 0x400 == 0 && metadata.is_dir() == directory, "invalid adapter component");
    Ok(file)
}

#[cfg(not(any(windows, target_os = "linux")))]
fn create_owned(_: &Path) -> Result<File> {
    anyhow::bail!("unsupported adapter storage platform")
}

pub(crate) struct Attempt {
    nonce: uuid::Uuid,
    model: PathBuf,
    guards: Vec<File>,
    pub(super) dir: PathBuf,
    owner: Identity,
    authority: blake3::Hash,
    execution: OnceLock<RunnerOutput>,
    runner: PathBuf,
    out: PathBuf,
}

impl Drop for Attempt {
    fn drop(&mut self) {
        if let Err(error) = self.cleanup() {
            tracing::warn!(%error, "adapter attempt cleanup refused");
        }
    }
}

impl Attempt {
    #[cfg(target_os = "linux")]
    pub(super) fn check_descriptor_budget(&self, epochs: u32, used: u64, limit: u64) -> Result<()> {
        // Creation and rollback handles per epoch. Registration opens two more
        // directory chains; object validation streams one file at a time.
        let needed = 2 * u64::from(epochs) + self.guards.len() as u64 * 2 + 64;
        ensure!(needed <= limit.saturating_sub(used), "insufficient descriptor budget for adapter epochs");
        Ok(())
    }

    fn check_leaf(&self) -> Result<()> {
        let leaf = guard(&self.dir, true)?;
        ensure!(identity(&leaf)? == identity(self.guards.last().context("missing attempt handle")?)?,
            "attempt directory replaced");
        Ok(())
    }

    /// Reserve only the library's private staging area, not Runner's workspace.
    pub(crate) fn start(&mut self, run: RunContext) -> Result<()> {
        self.check_leaf()?;
        ensure!(self.execution.get().is_none(), "attempt already started");
        run.check()?;
        ensure!(run.profile.voxr_revision == VOXR, "unsupported runner revision");
        ensure!(u64::from(run.epochs) * 67 <= MAX_RECORD, "too many epochs for a receipt");
        let envelope = Provenance {
            run: run.clone(),
            best_epoch: (run.eval_rows > 0).then_some(run.epochs),
            epoch_sha256: Vec::new(),
            primary_sha256: "0".repeat(64),
        };
        // Replacing [] with N quoted hex digests adds N * 66 plus N - 1 commas.
        ensure!(serde_json::to_vec(&envelope)?.len() as u64 + u64::from(run.epochs) * 67 - 1 <= MAX_RECORD,
            "oversized provenance");
        #[cfg(target_os = "linux")]
        {
            let mut limit = libc::rlimit { rlim_cur: 0, rlim_max: 0 };
            if unsafe { libc::getrlimit(libc::RLIMIT_NOFILE, &mut limit) } != 0 {
                return Err(std::io::Error::last_os_error().into());
            }
            let used = fs::read_dir("/proc/self/fd")?.count() as u64;
            self.check_descriptor_budget(run.epochs, used, limit.rlim_cur as u64)?;
        }
        #[cfg(windows)]
        let directory = create_relative(self.guards.last().context("missing attempt")?, "output".as_ref(), true)?;
        #[cfg(not(windows))]
        let directory = create_owned(&self.runner)?;
        let id = identity(&directory)?;
        #[cfg(target_os = "linux")]
        {
            use std::os::fd::AsRawFd;
            self.out = PathBuf::from(format!("/proc/{}/fd/{}", std::process::id(), directory.as_raw_fd()))
                .join("adapter.safetensors");
        }
        ensure!(identity(&guard(&self.runner, true)?)? == id, "runner directory exchanged");
        ensure!(self.execution.set(RunnerOutput {
            id, run, files: HashMap::new(), completed: OnceLock::new(), published: OnceLock::new(),
            #[cfg(unix)]
            _directory: directory,
        }).is_ok(), "runner already bound");
        Ok(())
    }

    fn check_output(&self, plan: &Training) -> Result<&RunnerOutput> {
        self.check_leaf()?;
        let execution = self.execution.get().context("runner not started")?;
        ensure!(execution.id == identity(&guard(&self.runner, true)?)?, "runner directory replaced");
        ensure!(plan.out == self.out, "foreign attempt");
        plan.epoch_path(execution.run.epochs)?;
        ensure!(plan.epoch_path(execution.run.epochs + 1).is_err(), "epoch mismatch");
        ensure!(matches!((&plan.primary, execution.run.eval_rows),
            (Primary::LastEpoch, 0) | (Primary::LowestEvalTotal, 1..)), "wrong primary mode");
        Ok(execution)
    }

    fn artifact_path(plan: &Training, artifact: Artifact) -> Result<PathBuf> {
        match artifact {
            Artifact::Epoch(epoch) => plan.epoch_path(epoch),
            Artifact::Primary => Ok(plan.out.clone()),
            Artifact::Wav => anyhow::bail!("unexpected adapter artifact"),
        }
    }

    pub(super) fn create_artifact(&mut self, plan: &Training, artifact: Artifact) -> Result<ArtifactWriter<'_>> {
        let _output_guard = guard(&self.runner, true)?;
        let execution = self.check_output(plan)?;
        ensure!(execution.completed.get().is_none(), "completed attempt");
        let path = Self::artifact_path(plan, artifact)?;
        let name = path.file_name().context("missing output name")?.to_owned();
        ensure!(!execution.files.contains_key(&name), "duplicate artifact");
        #[cfg(windows)]
        let file = create_relative(&_output_guard, &name, false)?;
        #[cfg(not(windows))]
        let file = File::create_new(&path)?;
        // Keep the creation identity live without retaining write access on Windows.
        #[cfg(windows)]
        let pin = {
            use std::os::windows::fs::OpenOptionsExt;
            use windows_sys::Win32::Storage::FileSystem::{FILE_FLAG_OPEN_REPARSE_POINT, FILE_READ_ATTRIBUTES};
            let pin = OpenOptions::new().read(true).access_mode(FILE_READ_ATTRIBUTES)
                .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT).open(&path)?;
            ensure!(identity(&pin)? == identity(&file)?, "artifact exchanged at creation");
            pin
        };
        #[cfg(unix)]
        let pin = file.try_clone()?;
        let receipt = ArtifactReceipt {
            id: identity(&file)?,
            digest: OnceLock::new(),
            validated: OnceLock::new(),
            _file: pin,
        };
        let execution = self.execution.get_mut().context("runner not started")?;
        let receipt = execution.files.entry(name).or_insert(receipt);
        Ok(ArtifactWriter { file, hash: Sha256::new(), receipt })
    }

    pub(super) fn observe(&self, plan: &Training, artifact: Artifact, file: &File) -> Result<()> {
        let execution = self.check_output(plan)?;
        let path = Self::artifact_path(plan, artifact)?;
        let name = path.file_name().context("missing output name")?;
        let receipt = execution.files.get(name).context("missing creation receipt")?;
        ensure!(identity(file)? == receipt.id, "runner artifact replaced");
        let sha = receipt.digest.get().context("producer did not finalize artifact")?;
        let factors = Factors { rank: execution.run.rank, alpha: execution.run.alpha };
        let (leaf, _) = read_weights(&path, factors, sha)?;
        ensure!(identity(&leaf)? == receipt.id, "runner artifact exchanged");
        ensure!(receipt.validated.set(()).is_ok(), "duplicate validation");
        Ok(())
    }

    /// Called only on successful completion with the runner's selection evidence.
    pub(super) fn complete(&self, plan: &Training, best_epoch: Option<u32>) -> Result<Provenance> {
        self.seal(plan, best_epoch, None)
    }

    fn seal(&self, plan: &Training, best_epoch: Option<u32>, prefix: Option<u32>) -> Result<Provenance> {
        let execution = self.check_output(plan)?;
        let sha = |artifact| -> Result<String> {
            let path = Self::artifact_path(plan, artifact)?;
            let name = path.file_name().context("missing output name")?;
            let receipt = execution.files.get(name).context("missing artifact")?;
            receipt.validated.get().context("unverified artifact")?;
            Ok(receipt.digest.get().context("missing digest")?.clone())
        };
        let record = Provenance {
            run: execution.run.clone(),
            best_epoch,
            epoch_sha256: (1..=prefix.unwrap_or(execution.run.epochs))
                .map(|epoch| sha(Artifact::Epoch(epoch))).collect::<Result<_>>()?,
            primary_sha256: if prefix.is_some() { String::new() } else { sha(Artifact::Primary)? },
        };
        record.check()?;
        ensure!(execution.completed.set(record.clone()).is_ok(), "attempt already completed");
        Ok(record)
    }

    fn cleanup(&mut self) -> Result<()> {
        if let Some(execution) = self.execution.take() {
            let expected = execution.id;
            let mut pins = Vec::new();
            let output = pin_dir(&self.runner, &mut pins)?;
            ensure!(identity(&pins[0])? == expected, "runner directory replaced before cleanup");
            for (name, receipt) in execution.files {
                let path = output.join(name);
                if let Err(error) = remove_owned(&path, receipt.id, &self.model) {
                    tracing::warn!(%error, "runner artifact cleanup refused");
                }
            }
            ensure!(identity(&guard(&self.runner, true)?)? == expected, "runner directory replaced");
            drop(pins);
            remove_directory(&self.runner, expected, &self.model)?;
        }
        self.check_leaf()?;
        let leaf = self.guards.pop().context("missing attempt directory")?;
        let expected = identity(&leaf)?;
        #[cfg(windows)]
        drop(leaf);
        remove_directory(&self.dir, expected, &self.model)?;
        Ok(())
    }

    pub(super) fn staging_dir(&self) -> &Path {
        &self.runner
    }

    pub(crate) fn output(&self) -> &Path {
        &self.out
    }

    pub(crate) fn native_output(&self) -> PathBuf {
        self.runner.with_file_name(format!("native-{}", self.nonce)).join("adapter.safetensors")
    }
}

/// A verified producer streams checkpoints as they are emitted. It owns the
/// immutable training inputs and reports success only after its final checks.
/// No checkpoint pathname or post-exit digest is accepted as evidence here.
pub(crate) struct Production<'a> {
    attempt: &'a mut Attempt,
    plan: &'a Training,
    parent: Option<Snapshot>,
    nonce: uuid::Uuid,
    evaluations: u32,
    best: Option<(u32, f64)>,
}

/// Not constructible from a backend, a path or another run's measurements.
pub(crate) struct Success {
    prefix: Option<u32>,
    nonce: uuid::Uuid,
    best_epoch: Option<u32>,
    producer_tag: [u8; 32],
}

impl Production<'_> {
    pub(crate) fn context(&self) -> &RunContext {
        &self.attempt.execution.get().expect("production started").run
    }

    pub(crate) fn warm_start(&self) -> Result<Option<VerifiedAdapter<'_>>> {
        let run = self.context();
        self.parent.as_ref().map(|parent| parent.warm_start(Factors { rank: run.rank, alpha: run.alpha })).transpose()
    }

    /// Runner creates this leaf. It must not be the private staging directory.
    pub(crate) fn runner_output(&self) -> PathBuf {
        self.attempt.native_output()
    }

    /// Copy a Runner validation handle. Identity checks bind the callback to
    /// this job, but do not attest what happened before Runner opened the file.
    pub(crate) fn capture(&mut self, artifact: Artifact, source: &mut File) -> Result<()> {
        let staged = Attempt::artifact_path(self.plan, artifact)?;
        let output = self.runner_output();
        let mut pins = Vec::new();
        let dir = pin_dir(output.parent().context("missing native workspace")?, &mut pins)?;
        let path = dir.join(staged.file_name().context("missing checkpoint name")?);
        let pin = guard(&path, false)?;
        ensure!(identity(source)? == identity(&pin)?, "foreign runner artifact");
        let run = self.context();
        let bytes = validated_bytes(source, Factors { rank: run.rank, alpha: run.alpha })?;
        ensure!(identity(&guard(&path, false)?)? == identity(&pin)?, "runner artifact replaced");
        let mut writer = self.writer(artifact)?;
        writer.write_all(&bytes)?;
        writer.finish()
    }

    pub(crate) fn writer(&mut self, artifact: Artifact) -> Result<ArtifactWriter<'_>> {
        self.attempt.create_artifact(self.plan, artifact)
    }

    /// Only training metrics validated against the producer's training plan.
    pub(crate) fn evaluation(&mut self, metric: &EvalMetric) -> Result<()> {
        let run = self.context();
        let epoch = self.evaluations + 1;
        let device = if run.device_id == "cpu" { Device::Cpu } else { Device::Cuda };
        ensure!(metric.mode == Mode::Train && metric.epoch == Some(epoch) && epoch <= run.epochs
            && run.eval_rows > 0 && metric.eval_rows == run.eval_rows && metric.max_patches == run.max_patches
            && metric.device == device && !metric.weights_dense && metric.eval_seed == 0xE7A1_5EED
            && metric.lambda_diff == 1. && metric.lambda_stop == 1.
            && metric.eval_total.is_finite() && metric.eval_total >= 0., "invalid evaluation sequence");
        if self.best.is_none_or(|(_, total)| metric.eval_total < total) {
            self.best = Some((epoch, metric.eval_total));
        }
        self.evaluations = epoch;
        Ok(())
    }

    /// Send this challenge to the trusted producer before it emits any weights.
    pub(crate) fn challenge(&self) -> [u8; 16] {
        *self.nonce.as_bytes()
    }

    /// The tag must come from the producer's original output stream, not
    /// from the caller copying files after the child exits.
    pub(crate) fn success(self, producer_tag: [u8; 32]) -> Result<Success> {
        let epochs = self.context().epochs;
        ensure!(self.context().eval_rows == 0 || self.evaluations == epochs, "incomplete evaluation");
        for artifact in (1..=epochs).map(Artifact::Epoch).chain([Artifact::Primary]) {
            let path = Attempt::artifact_path(self.plan, artifact)?;
            self.attempt.observe(self.plan, artifact, &guard(&path, false)?)?;
        }
        Ok(Success { prefix: None, producer_tag, nonce: self.nonce, best_epoch: self.best.map(|(epoch, _)| epoch) })
    }

    pub(crate) fn interrupted(self, count: u32, producer_tag: [u8; 32]) -> Result<Success> {
        ensure!((1..=self.context().epochs).contains(&count), "invalid checkpoint count");
        for epoch in 1..=count {
            let artifact = Artifact::Epoch(epoch);
            let path = Attempt::artifact_path(self.plan, artifact)?;
            self.attempt.observe(self.plan, artifact, &guard(&path, false)?)?;
        }
        Ok(Success { prefix: Some(count), producer_tag, nonce: self.nonce, best_epoch: None })
    }
}

/// A successful link is irrevocable. A later sync error is not a retryable
/// registration failure and must never trigger deletion of published weights.
#[derive(Debug)]
#[must_use]
pub(crate) struct Publication {
    pub(crate) versions: Vec<Adapter>,
    pub(crate) durability_error: Option<anyhow::Error>,
}

impl std::ops::Deref for Publication {
    type Target = [Adapter];
    fn deref(&self) -> &[Adapter] { &self.versions }
}

impl IntoIterator for Publication {
    type Item = Adapter;
    type IntoIter = std::vec::IntoIter<Adapter>;
    fn into_iter(self) -> Self::IntoIter { self.versions.into_iter() }
}

pub(crate) struct Library {
    root: PathBuf,
    producer_key: [u8; 32],
    publication_key: [u8; 32],
    library_id: [u8; 16],
    #[cfg(test)]
    pub(super) before_commit: Option<fn(&Pending, &Path, &Provenance) -> Result<()>>,
    #[cfg(test)]
    pub(super) before_publish: Option<fn(&File, &Path, &Path) -> Result<()>>,
    #[cfg(all(test, target_os = "linux"))]
    pub(super) before_seal: Option<fn(&File) -> Result<()>>,
    #[cfg(all(test, target_os = "linux"))]
    pub(super) after_lookup: Option<fn(&Path) -> Result<()>>,
    #[cfg(all(test, target_os = "linux"))]
    pub(super) before_link: Option<fn(&Path) -> Result<()>>,
    #[cfg(all(test, target_os = "linux"))]
    pub(super) after_link: Option<fn(&Path) -> Result<()>>,
    #[cfg(all(test, target_os = "linux"))]
    pub(super) after_authentication: Option<fn(&File) -> Result<()>>,
}

struct Directories {
    model: PathBuf,
    root_id: Identity,
    library_id: [u8; 16],
    #[cfg(unix)]
    root: PathBuf,
    adapters: PathBuf,
    ledger: PathBuf,
    guards: Vec<File>,
}

impl Directories {
    // A snapshot retains its own data handles, not the transaction lock.
    fn lock(&self, exclusive: bool) -> Result<File> {
        #[cfg(windows)]
        let gate = guard(&self.ledger.join(".gate"), false)?;
        // Reopen the pinned root for an independent flock description. A dup
        // would keep the lock alive in snapshots retaining the root handle.
        #[cfg(unix)]
        let gate = File::open(&self.root)?;
        if exclusive {
            gate.lock()?;
        } else {
            gate.lock_shared()?;
        }
        Ok(gate)
    }
}

// Each next lookup starts at the opened directory, never its replaceable Unix name.
fn pin_dir(path: &Path, guards: &mut Vec<File>) -> Result<PathBuf> {
    let file = guard(path, true)?;
    #[cfg(target_os = "linux")]
    let pinned = {
        use std::os::fd::AsRawFd;
        PathBuf::from(format!("/proc/{}/fd/{}", std::process::id(), file.as_raw_fd()))
    };
    #[cfg(windows)]
    let pinned = path.to_owned();
    #[cfg(not(any(windows, target_os = "linux")))]
    let pinned: PathBuf = anyhow::bail!("unsupported adapter storage platform");
    guards.push(file);
    Ok(pinned)
}

impl Library {
    /// The trusted runner supplies its persistent private key independently of the
    /// adapter tree, plus the persistent ID from its trusted library registry.
    /// Neither value is loaded from the replaceable publication tree.
    pub(crate) fn belongs_to(&self, root: &Path) -> bool {
        self.root == root && self.publication_key != self.producer_key
    }

    pub(crate) fn new(data_root: &Path, publication_key: [u8; 32], library_id: [u8; 16], producer_key: [u8; 32]) -> Self {
        Self {
            root: data_root.to_owned(),
            publication_key, library_id, producer_key,
            #[cfg(test)]
            before_commit: None,
            #[cfg(test)]
            before_publish: None,
            #[cfg(all(test, target_os = "linux"))]
            before_seal: None,
            #[cfg(all(test, target_os = "linux"))]
            after_lookup: None,
            #[cfg(all(test, target_os = "linux"))]
            before_link: None,
            #[cfg(all(test, target_os = "linux"))]
            after_link: None,
            #[cfg(all(test, target_os = "linux"))]
            after_authentication: None,
        }
    }

    #[cfg(test)]
    pub(super) fn test_tag(&self, manifest: &[u8]) -> Result<blake3::Hash> {
        let dirs = self.directory(false)?.context("missing library")?;
        Ok(self.receipt_tag(dirs.library_id, manifest))
    }

    fn attempt_authority(&self) -> blake3::Hash {
        let mut auth = blake3::Hasher::new_keyed(&self.publication_key);
        auth.update(b"speech/voxcpm2/attempt/v2\0");
        auth.update(&self.library_id);
        auth.update(&self.producer_key);
        auth.finalize()
    }

    fn receipt_tag(&self, library_id: [u8; 16], body: &[u8]) -> blake3::Hash {
        let mut mac = blake3::Hasher::new_keyed(&self.publication_key);
        mac.update(b"speech/voxcpm2/publication/v1\0");
        mac.update(&library_id);
        mac.update(&[0]);
        mac.update(body);
        mac.finalize()
    }

    pub(super) fn receipt_name(&self, id: &str) -> String {
        // The commit capability is part of the final name only. Even a
        // recovered pending file does not contain this domain-separated MAC.
        let mut mac = blake3::Hasher::new_keyed(&self.publication_key);
        mac.update(b"speech/voxcpm2/commit/v1\0");
        mac.update(&self.library_id);
        mac.update(id.as_bytes());
        format!("{id}.{}", mac.finalize().to_hex())
    }

    fn directory(&self, create: bool) -> Result<Option<Directories>> {
        ensure!(self.root.is_absolute(), "absolute data root required");
        let mut path = PathBuf::new();
        let mut guards = Vec::new();
        for part in self.root.components() {
            path.push(part.as_os_str());
            match part {
                Component::Prefix(_) | Component::RootDir => {}
                Component::Normal(name) => {
                    ensure!(!name.to_string_lossy().contains(':'), "invalid data root");
                    #[cfg(windows)]
                    if let Some(parent) = guards.last() {
                        let handle = nt_leaf(parent, name, true, false, 1)?;
                        guards.push(handle);
                        continue;
                    }
                    path = pin_dir(&path, &mut guards)?;
                }
                _ => anyhow::bail!("invalid data root"),
            }
        }
        if guards.is_empty() {
            path = pin_dir(&path, &mut guards)?;
        }
        let root_id = identity(guards.last().context("missing root handle")?)?;
        #[cfg(windows)]
        let mut parents = std::collections::HashMap::from([(path.clone(), guards.len() - 1)]);
        let mut child = |parent: &Path, name: &str| -> Result<Option<PathBuf>> {
            let path = parent.join(name);
            #[cfg(windows)]
            {
                let handle = match nt_leaf(&guards[parents[parent]], name.as_ref(), true, false, if create { 3 } else { 1 }) {
                    Ok(file) => file,
                    Err(e) if !create && e.downcast_ref::<std::io::Error>().is_some_and(|e| e.kind() == std::io::ErrorKind::NotFound) => return Ok(None),
                    Err(e) => return Err(e),
                };
                parents.insert(path.clone(), guards.len());
                guards.push(handle);
                Ok(Some(path))
            }
            #[cfg(not(windows))]
            {
            if create {
                if let Err(error) = fs::create_dir(&path) {
                    ensure!(error.kind() == std::io::ErrorKind::AlreadyExists, "{error}");
                }
            } else if matches!(fs::symlink_metadata(&path), Err(e) if e.kind() == std::io::ErrorKind::NotFound) {
                return Ok(None);
            }
            pin_dir(&path, &mut guards).map(Some)
            }
        };
        let Some(training) = child(&path, "training")? else { return Ok(None) };
        let Some(model) = child(&training, "voxcpm2")? else { return Ok(None) };
        let Some(adapters) = child(&model, "adapters")? else { return Ok(None) };
        let Some(ledger) = child(&model, "publications")? else { return Ok(None) };
        #[cfg(windows)]
        if !create && !ledger.join(".gate").try_exists()? && fs::read_dir(&ledger)?.next().is_none() {
            return Ok(None);
        }
        Ok(Some(Directories {
            model, root_id, library_id: self.library_id, adapters, ledger, guards,
            #[cfg(unix)]
            root: path,
        }))
    }

    /// Single-use boundary for trusted producers. An error (including late
    /// cancellation) consumes the attempt without creating a publishable record.
    pub(crate) fn produce(
        &self, mut attempt: Attempt, plan: &Training, current: &Current<'_>,
        produce: impl FnOnce(Production<'_>) -> Result<Success>,
    ) -> Result<(Attempt, Provenance)> {
        let execution = attempt.check_output(plan)?;
        let run = &execution.run;
        ensure!(execution.files.is_empty() && execution.completed.get().is_none(), "attempt already used");
        ensure!(run.profile == *current.profile && attempt.authority == self.attempt_authority(),
            "foreign production context");
        let dirs = self.directory(false)?.context("missing adapter library")?;
        ensure!(attempt.owner == dirs.root_id, "attempt root changed");
        let parent = run.warm_start_adapter_id.as_deref().map(|id| self.open(id, current.profile)).transpose()?;
        if let Some(snapshot) = &parent {
            ensure!(current.can_warm_start, "unsupported warm start");
            snapshot.warm_start(Factors { rank: run.rank, alpha: run.alpha })?;
        }
        let nonce = attempt.nonce;
        let success = produce(Production {
            attempt: &mut attempt, plan, parent, nonce, evaluations: 0, best: None,
        })?;
        ensure!(success.nonce == nonce, "foreign completion");
        let record = match success.prefix {
            Some(count) => attempt.seal(plan, None, Some(count))?,
            None => attempt.complete(plan, success.best_epoch)?,
        };
        // The publication key cannot be used to attest production. The
        // independent MAC covers epoch order, selection and all run inputs.
        ensure!(self.producer_key != self.publication_key, "independent producer key required");
        let mut auth = blake3::Hasher::new_keyed(&self.producer_key);
        auth.update(b"speech/voxcpm2/producer/v1\0");
        auth.update(nonce.as_bytes());
        auth.update(&serde_json::to_vec(&record)?);
        ensure!(auth.finalize() == blake3::Hash::from_bytes(success.producer_tag), "invalid producer evidence");
        Ok((attempt, record))
    }

    /// Offline maintenance only: the owner must exclude other same-UID filesystem
    /// writers. Linux has no conditional unlink; live attempts never unlink a
    /// quarantine name. The root lock also excludes normal library publishers.
    #[cfg(target_os = "linux")]
    pub(crate) fn reclaim_offline(&self) -> Result<usize> {
        use std::os::unix::fs::MetadataExt;
        let Some(dirs) = self.directory(false)? else { return Ok(0) };
        let _lock = dirs.lock(true)?;
        let path = dirs.model.join(".retired");
        if !path.try_exists()? {
            return Ok(0);
        }
        let mut guards = Vec::new();
        let pinned = pin_dir(&path, &mut guards)?;
        let meta = guards[0].metadata()?;
        ensure!(meta.uid() == unsafe { libc::geteuid() } && meta.mode() & 0o077 == 0,
            "unsafe adapter quarantine permissions");
        let mut count = 0;
        for entry in fs::read_dir(&pinned)? {
            let entry = entry?;
            let name = entry.file_name();
            let Some((inode, nonce)) = name.to_str().and_then(|s| s.strip_prefix(".retired-"))
                .and_then(|s| s.split_once('-')) else { continue };
            if uuid::Uuid::parse_str(nonce).is_err() { continue; }
            let path = entry.path();
            let info = fs::symlink_metadata(&path)?;
            if info.uid() != meta.uid() || info.dev() != meta.dev() || Some(info.ino()) != inode.parse().ok() {
                continue;
            }
            if info.is_file() && info.len() == 0 && info.nlink() == 1 {
                fs::remove_file(path)?;
            } else if info.is_dir() && fs::read_dir(&path)?.next().is_none() {
                fs::remove_dir(path)?;
            } else {
                continue;
            }
            count += 1;
        }
        Ok(count)
    }

    pub(crate) fn begin(&self) -> Result<Attempt> {
        let mut dirs = self.directory(true)?.context("missing adapter directory")?;
        #[cfg(windows)]
        nt_leaf(dirs.guards.last().context("missing ledger")?, ".gate".as_ref(), false, false, 3)?;
        let dir = dirs.adapters.join(format!(".attempt-{}", uuid::Uuid::new_v4()));
        #[cfg(windows)]
        let created = create_relative(&dirs.guards[dirs.guards.len() - 2], dir.file_name().unwrap(), true)?;
        #[cfg(not(windows))]
        let created = create_owned(&dir)?;
        let parent = pin_dir(&dir, &mut dirs.guards)?;
        ensure!(identity(&created)? == identity(dirs.guards.last().context("missing attempt handle")?)?,
            "new attempt exchanged");
        let runner = parent.join("output");
        Ok(Attempt {
            nonce: uuid::Uuid::new_v4(),
            model: dirs.model,
            out: runner.join("adapter.safetensors"), runner, dir,
            authority: self.attempt_authority(),
            owner: dirs.root_id, guards: dirs.guards, execution: OnceLock::new(),
        })
    }

    pub(crate) fn register(
        &self,
        attempt: &Attempt,
        plan: &Training,
        record: &Provenance,
        current: &Current<'_>,
    ) -> Result<Publication> {
        record.check()?;
        ensure!(record.profile.voxr_revision == VOXR && record.profile == *current.profile, "profile changed");
        let dirs = self.directory(false)?.context("missing adapter directory")?;
        ensure!(attempt.owner == dirs.root_id && attempt.authority == self.attempt_authority()
            && plan.out == attempt.out, "foreign attempt");
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            let original = fs::metadata(attempt.dir.parent().context("missing attempt parent")?)?;
            let current = fs::metadata(&dirs.adapters)?;
            ensure!((original.dev(), original.ino()) == (current.dev(), current.ino()), "attempt root changed");
        }
        attempt.check_leaf()?;
        let mut pinned = Vec::new();
        let output = pin_dir(attempt.staging_dir(), &mut pinned)?;
        let execution = attempt.check_output(plan)?;
        let frozen = execution.completed.get().context("run not completed")?;
        ensure!(serde_json::to_vec(record)? == serde_json::to_vec(frozen)?, "attempt provenance changed");
        let record = frozen;
        ensure!(execution.id == identity(&pinned[0])?, "unverified runner directory");
        ensure!(record.partial() || matches!((&plan.primary, record.best_epoch),
            (Primary::LowestEvalTotal, Some(_)) | (Primary::LastEpoch, None)), "wrong primary");
        plan.epoch_path(record.epochs)?;
        ensure!(record.epochs.checked_add(1).is_none_or(|n| plan.epoch_path(n).is_err()), "epoch mismatch");
        if let Some(id) = &record.warm_start_adapter_id {
            self.open(id, current.profile)?.warm_start(record.factors())?;
        }
        let manifest = serde_json::to_vec(record)?;
        ensure!(manifest.len() as u64 <= MAX_RECORD, "oversized provenance");
        let id = digest(&manifest);
        let mut sources = Vec::new();
        let mut saved = HashSet::new();
        let selected = record.primary().1 as usize - 1;
        let mut selected_tensors = None;
        let main = (!record.partial()).then_some(&record.primary_sha256);
        for (index, sha) in record.epoch_sha256.iter().chain(main).enumerate() {
            let primary = index == record.epoch_sha256.len();
            let source = if primary { plan.out.clone() } else { plan.epoch_path(index as u32 + 1)? };
            let name = source.file_name().context("missing output name")?;
            let source = output.join(name);
            let (file, bytes) = read_weights(&source, record.factors(), sha)?;
            let observed = execution.files.get(name).context("unverified runner artifact")?;
            ensure!(observed.id == identity(&file)?, "runner artifact exchanged");
            if !record.partial() && record.primary_sha256 != record.epoch_sha256[selected] {
                if index == selected {
                    selected_tensors = Some(tensor_digest(&bytes)?);
                } else if primary {
                    ensure!(selected_tensors == Some(tensor_digest(&bytes)?), "primary tensors differ from epoch");
                }
            }
            if saved.insert(sha) {
                sources.push((source, sha, identity(&file)?));
            }
        }

        // Validate the complete set before allocating any permanent objects.
        // Re-read each source under its recorded digest instead of retaining every epoch in RAM.
        let _writer = dirs.lock(true)?;
        ensure!(execution.published.get().is_none(), "attempt already published");
        let target = dirs.ledger.join(self.receipt_name(&id));
        ensure!(!target.try_exists()?, "adapter already registered");
        #[cfg(target_os = "linux")]
        {
            use std::os::unix::fs::{DirBuilderExt, MetadataExt};
            let quarantine = dirs.model.join(".retired");
            match fs::DirBuilder::new().mode(0o700).create(&quarantine) {
                Ok(()) => {}
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
                Err(e) => return Err(e.into()),
            }
            let meta = guard(&quarantine, true)?.metadata()?;
            ensure!(meta.uid() == unsafe { libc::geteuid() } && meta.mode() & 0o777 == 0o700,
                "unsafe adapter quarantine permissions");
        }
        let mut object_dir = Vec::new();
        let version = dirs.adapters.join("objects");
        #[cfg(windows)]
        let object_handle = nt_leaf(&dirs.guards[dirs.guards.len() - 2], "objects".as_ref(), true, false, 3)?;
        #[cfg(not(windows))]
        match fs::create_dir(&version) {
            Ok(()) => {}
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(error.into()),
        }
        let version = pin_dir(&version, &mut object_dir)?;
        #[cfg(windows)]
        ensure!(identity(&object_dir[0])? == identity(&object_handle)?, "object directory redirected");
        let mut transaction = Installation::default();
        transaction.model = dirs.model.clone();
        let mut installed_guards = Vec::new();
        for (source, sha, expected) in sources {
            let (file, bytes) = read_weights(&source, record.factors(), sha)?;
            ensure!(identity(&file)? == expected, "runner artifact changed before installation");
            let installed = version.join(format!("{sha}.safetensors"));
            transaction.install(&version, &installed, &bytes, &object_dir[0])?;
            drop(bytes);
            let _checked = read_weights(&installed, record.factors(), sha)?.0;
            #[cfg(windows)]
            installed_guards.push(_checked);
        }
        let record_path = dirs.adapters.join(format!("{id}.json"));
        transaction.install(&dirs.adapters, &record_path, &manifest, &dirs.guards[dirs.guards.len() - 2])?;
        Self::verify_record(&dirs, &id, &mut installed_guards)?;
        let mut body = manifest;
        let tag = self.receipt_tag(dirs.library_id, &body);
        body.extend_from_slice(tag.to_hex().as_bytes());
        let mut receipt = Pending::write_pinned(&dirs.ledger, &body, dirs.guards.last().context("missing ledger")?)?;
        #[cfg(test)]
        if let Some(hook) = self.before_commit {
            hook(&receipt, &version, record)?;
        }
        std::io::Seek::rewind(&mut receipt.file)?;
        let mut written = Vec::new();
        (&mut receipt.file).take(MAX_RECORD + 65).read_to_end(&mut written)?;
        ensure!(written == body, "pending receipt changed");
        attempt.check_leaf()?;
        #[cfg(unix)]
        for sha in &saved {
            read_weights(&version.join(format!("{sha}.safetensors")), record.factors(), sha)?;
        }
        ensure!(execution.id == identity(&guard(attempt.staging_dir(), true)?)?, "staging directory replaced");
        let fresh = self.directory(false)?.context("missing installed library")?;
        ensure!(fresh.root_id == dirs.root_id && fresh.library_id == dirs.library_id, "library root changed");
        #[cfg(unix)]
        ensure!(identity(&File::open(&fresh.ledger)?)? == identity(&File::open(&dirs.ledger)?)?,
            "publication directory replaced");
        let mut guards = Vec::new();
        Self::verify_record(&fresh, &id, &mut guards)?;
        let objects = pin_dir(&fresh.adapters.join("objects"), &mut guards)?;
        #[cfg(target_os = "linux")]
        ensure!(identity(&File::open(&objects)?)? == identity(&object_dir[0])?,
            "installed weight directory exchanged");
        #[cfg(target_os = "linux")]
        let changes = watch_changes(&objects, libc::IN_ATTRIB | libc::IN_MODIFY | libc::IN_CLOSE_WRITE)?;
        #[cfg(target_os = "linux")]
        {
            use std::os::fd::AsRawFd;
            let record = guard(&record_path, false)?;
            for dir in dirs.guards.iter().chain([&record]) {
                let path = std::ffi::CString::new(format!("/proc/self/fd/{}", dir.as_raw_fd()))?;
                let mask = libc::IN_MOVE_SELF | libc::IN_DELETE_SELF
                    | if dir.as_raw_fd() == record.as_raw_fd() { libc::IN_ATTRIB | libc::IN_MODIFY | libc::IN_CLOSE_WRITE } else { 0 };
                if unsafe { libc::inotify_add_watch(changes.as_raw_fd(), path.as_ptr(), mask) } < 0 {
                    return Err(std::io::Error::last_os_error().into());
                }
            }
        }
        for sha in &saved {
            let _checked = read_weights(&objects.join(format!("{sha}.safetensors")), record.factors(), sha)?.0;
            #[cfg(windows)]
            guards.push(_checked);
        }
        #[cfg(test)]
        if let Some(hook) = self.before_publish {
            hook(&receipt.file, &target, &self.root)?;
        }
        std::io::Seek::rewind(&mut receipt.file)?;
        #[cfg(target_os = "linux")]
        {
            // Drop the final writable description of the unnamed inode before
            // authentication. A retained writable mapping now prevents leasing.
            use std::os::fd::AsRawFd;
            receipt.file = File::open(format!("/proc/self/fd/{}", receipt.file.as_raw_fd()))?;
            lease_read(&receipt.file)?;
        }
        #[cfg(target_os = "linux")]
        let receipt_pin = receipt.file.try_clone()?;
        #[cfg(target_os = "linux")]
        {
            // Persist object names, provenance and the new directory chain
            // before any recognizable commit name can reach disk.
            object_dir[0].sync_all()?;
            for dir in dirs.guards.iter().rev() {
                dir.sync_all()?;
            }
        }
        let installed = self.read_receipt(&fresh, &id, &mut receipt.file)?;
        #[cfg(all(test, target_os = "linux"))]
        if let Some(hook) = self.after_authentication {
            hook(&receipt.file)?;
        }
        let versions = installed.versions(&id, current);
        #[cfg(target_os = "linux")]
        {
            // A read lease excludes existing writable mappings and blocks new
            // writers through commit. Hold every lease, including reused objects.
            transaction.lease(&record_path)?;
            for sha in &saved {
                transaction.lease(&version.join(format!("{sha}.safetensors")))?;
            }
            for sha in &saved {
                let path = version.join(format!("{sha}.safetensors"));
                let pin = transaction.pins.get(&path).context("missing weight lease")?;
                let bytes = validated_bytes(&mut pin.try_clone()?, record.factors())
                    .context("weight store changed during final verification")?;
                ensure!(digest(&bytes) == **sha, "weight store changed during final verification");
            }
            let live = self.directory(false)?.context("publication tree disappeared")?;
            ensure!(live.root_id == dirs.root_id
                && identity(&File::open(&live.ledger)?)? == identity(&File::open(&dirs.ledger)?)?
                && identity(&File::open(&live.adapters)?)? == identity(&File::open(&dirs.adapters)?)?
                && identity(&guard(&live.adapters.join("objects"), true)?)? == identity(&File::open(&objects)?)?,
                "publication tree replaced during verification");
            Self::verify_record(&live, &id, &mut guards)?;
            #[cfg(test)]
            if let Some(hook) = self.after_lookup {
                hook(&self.root)?;
            }
            use std::os::fd::AsRawFd;
            const GET_LEASE: libc::c_int = 1025;
            ensure!(identity(&guard(&record_path, false)?)? == identity(&transaction.pins[&record_path])?,
                "provenance entry exchanged");
            for file in transaction.pins.values().chain([&receipt.file]) {
                ensure!(unsafe { libc::fcntl(file.as_raw_fd(), GET_LEASE) } == libc::F_RDLCK as i32,
                    "adapter lease broken");
            }
            let mut events = [0u8; 4096];
            match (&changes).read(&mut events) {
                Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {}
                Err(error) => return Err(error.into()),
                Ok(_) => anyhow::bail!("weight store changed during final verification"),
            }
        }
        #[cfg(all(test, target_os = "linux"))]
        if let Some(hook) = self.before_link {
            hook(&self.root)?;
        }
        #[cfg(not(target_os = "linux"))]
        let durability_error = None;
        #[cfg(not(target_os = "linux"))]
        receipt.install(&target).context("cannot publish adapter receipt")?;
        #[cfg(target_os = "linux")]
        let durability_error = {
            // Keep the leased inode unnamed until the only authoritative link.
            let receipt_id = identity(&receipt_pin)?;
            let live = self.directory(false)?.context("publication tree disappeared at commit")?;
            ensure!(live.root_id == dirs.root_id
                && identity(&File::open(&live.ledger)?)? == identity(&File::open(&dirs.ledger)?)?
                && identity(&File::open(&live.adapters)?)? == identity(&File::open(&dirs.adapters)?)?
                && identity(&guard(&live.adapters.join("objects"), true)?)? == identity(&object_dir[0])?,
                "publication displaced at commit");
            let mut events = [0u8; 4096];
            match (&changes).read(&mut events) {
                Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {}
                Err(error) => return Err(error.into()),
                Ok(_) => anyhow::bail!("publication tree changed at commit"),
            }
            let ledger = File::open(&live.ledger)?;
            use std::os::fd::AsRawFd;
            let check_leases = || -> Result<()> {
                for file in transaction.pins.values().chain([&receipt_pin]) {
                    ensure!(unsafe { libc::fcntl(file.as_raw_fd(), 1025) } == libc::F_RDLCK as i32,
                        "adapter lease broken during commit");
                }
                Ok(())
            };
            Self::verify_record(&live, &id, &mut guards)?;
            check_leases()?;
            receipt.install(&target).context("cannot publish adapter receipt")?;
            let durable = (|| -> Result<()> {
                #[cfg(test)]
                if let Some(hook) = self.after_link {
                    hook(&self.root)?;
                }
                ledger.sync_all()?;
                check_leases()?;
                let current = self.directory(false)?.context("missing committed library")?;
                ensure!(current.root_id == dirs.root_id
                    && identity(&File::open(&current.ledger)?)? == identity(&ledger)?
                    && identity(&File::open(&current.adapters)?)? == identity(&File::open(&dirs.adapters)?)?
                    && identity(&guard(&current.adapters.join("objects"), true)?)? == identity(&object_dir[0])?
                    && identity(&guard(&current.ledger.join(self.receipt_name(&id)), false)?)? == receipt_id,
                    "committed receipt displaced");
                match (&changes).read(&mut events) {
                    Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {}
                    Err(error) => return Err(error.into()),
                    Ok(_) => anyhow::bail!("publication tree changed during link"),
                }
                Ok(())
            })();
            durable.err()
        };
        execution.published.get_or_init(|| ());
        transaction.created.clear();
        Ok(Publication { versions, durability_error })
    }

    fn verify_record(dirs: &Directories, id: &str, guards: &mut Vec<File>) -> Result<()> {
        let mut file = guard(&dirs.adapters.join(format!("{id}.json")), false)?;
        let mut bytes = Vec::new();
        (&mut file).take(MAX_RECORD + 1).read_to_end(&mut bytes)?;
        ensure!(bytes.len() as u64 <= MAX_RECORD && digest(&bytes) == id, "bad provenance digest");
        guards.push(file);
        Ok(())
    }

    fn publication(&self, dirs: &Directories, id: &str, guards: &mut Vec<File>) -> Result<Provenance> {
        ensure!(is_digest(id), "invalid publication ID");
        let mut file = guard(&dirs.ledger.join(self.receipt_name(id)), false)?;
        let record = self.read_receipt(dirs, id, &mut file)?;
        guards.push(file);
        Ok(record)
    }

    fn read_receipt(&self, dirs: &Directories, id: &str, file: &mut File) -> Result<Provenance> {
        let mut bytes = Vec::new();
        file.take(MAX_RECORD + 65).read_to_end(&mut bytes)?;
        let (manifest, tag) = bytes.split_at(bytes.len().checked_sub(64).context("unsigned receipt")?);
        let tag = blake3::Hash::from_hex(std::str::from_utf8(tag)?).context("invalid receipt tag")?;
        ensure!(self.receipt_tag(dirs.library_id, manifest) == tag, "untrusted publication");
        ensure!(manifest.len() as u64 <= MAX_RECORD && digest(manifest) == id, "bad receipt digest");
        let record: Provenance = serde_json::from_slice(manifest)?;
        record.check()?;
        Ok(record)
    }

    pub(crate) fn list(&self, current: &Current<'_>) -> Result<Vec<Adapter>> {
        let mut versions = Vec::new();
        let Some(dirs) = self.directory(false)? else { return Ok(versions) };
        let _reader = dirs.lock(false)?;
        for entry in fs::read_dir(&dirs.ledger)? {
            let entry = entry?;
            let name = entry.file_name();
            let name = name.to_string_lossy();
            let Some((id, _)) = name.split_once('.') else { continue };
            if !is_digest(id) || name != self.receipt_name(id) {
                continue;
            }
            let mut guards = Vec::new();
            let record = match self.publication(&dirs, &id, &mut guards) {
                Ok(publication) => publication,
                Err(error) => {
                    tracing::warn!(%error, "invalid VoxCPM publication receipt");
                    continue;
                }
            };
            let verified = Self::verify_record(&dirs, &id, &mut guards)
                .and_then(|()| pin_dir(&dirs.adapters.join("objects"), &mut guards));
            let mut checked = HashMap::new();
            for (mut version, sha) in record.versions(&id, current).into_iter()
                .zip(record.epoch_sha256.iter().chain([&record.primary_sha256]))
            {
                let available = verified.as_ref().is_ok_and(|dir| *checked.entry(sha).or_insert_with(|| {
                    read_weights(&dir.join(format!("{sha}.safetensors")), record.factors(), sha).is_ok()
                }));
                if !available {
                    version.can_compare = false;
                    version.can_render = false;
                    version.can_warm_start = false;
                    version.reason = Some(if verified.is_ok() { "invalid_weights" } else { "invalid_record" });
                }
                versions.push(version);
            }
        }
        versions.sort_by(|a, b| a.adapter_id.cmp(&b.adapter_id));
        Ok(versions)
    }

    pub(crate) fn open(&self, adapter_id: &str, profile: &Profile) -> Result<Snapshot> {
        let (id, suffix) = adapter_id.split_once('-').context("invalid adapter ID")?;
        ensure!(is_digest(id), "invalid adapter ID");
        let dirs = self.directory(false)?.context("unknown adapter")?;
        let _reader = dirs.lock(false)?;
        let mut guards = Vec::new();
        let record = self.publication(&dirs, id, &mut guards)?;
        Self::verify_record(&dirs, id, &mut guards)?;
        let dir = pin_dir(&dirs.adapters.join("objects"), &mut guards)?;
        guards.extend(dirs.guards);
        ensure!(record.profile.voxr_revision == VOXR && record.profile == *profile, "incompatible profile");
        let (epoch, sha) = match (suffix, record.primary()) {
            ("best", (Kind::Best, n)) | ("last", (Kind::Last, n)) if !record.partial() => (n, &record.primary_sha256),
            _ => {
                let n = suffix.parse::<u32>()?;
                ensure!(suffix == n.to_string() && (1..=record.epoch_sha256.len()).contains(&(n as usize)), "unknown epoch");
                (n, &record.epoch_sha256[n as usize - 1])
            }
        };
        let path = dir.join(format!("{sha}.safetensors"));
        let (file, bytes) = read_weights(&path, record.factors(), sha)?;
        guards.push(file);
        #[cfg(target_os = "linux")]
        let path = {
            use std::os::fd::{AsRawFd, FromRawFd};
            // Unlike Windows share modes, an open Unix file can still be overwritten.
            let flags = libc::MFD_CLOEXEC | libc::MFD_ALLOW_SEALING;
            let fd = unsafe { libc::memfd_create(c"voxr.safetensors".as_ptr(), flags) };
            if fd < 0 {
                return Err(std::io::Error::last_os_error().into());
            }
            // memfd_create returned a fresh descriptor, now owned solely by snapshot.
            let mut snapshot = unsafe { File::from_raw_fd(fd) };
            snapshot.write_all(&bytes)?;
            drop(bytes);
            #[cfg(test)]
            if let Some(hook) = self.before_seal {
                hook(&snapshot)?;
            }
            let seals = libc::F_SEAL_WRITE | libc::F_SEAL_SHRINK | libc::F_SEAL_GROW | libc::F_SEAL_SEAL;
            if unsafe { libc::fcntl(fd, libc::F_ADD_SEALS, seals) } < 0 {
                return Err(std::io::Error::last_os_error().into());
            }
            ensure!(file_digest(&mut snapshot)? == *sha, "sealed adapter digest mismatch");
            let path = PathBuf::from(format!("/proc/{}/fd/{}", std::process::id(), snapshot.as_raw_fd()));
            guards.push(snapshot);
            path
        };
        #[cfg(not(target_os = "linux"))]
        drop(bytes);
        Ok(Snapshot { provenance: record, epoch, path, _guards: guards })
    }
}
