use std::{
    collections::{HashMap, HashSet},
    fs::{self, File, OpenOptions},
    io::{Read, Write},
    path::{Component, Path, PathBuf},
};

use anyhow::{ensure, Context, Result};
use sha2::{Digest, Sha256};

use super::{format, validate, Adapter, Current, Factors, Kind, Profile, Provenance, Snapshot, VOXR};
use super::super::voxcpm_process::Artifact;
use super::super::voxcpm_train::{Primary, Training};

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

impl Provenance {
    fn check(&self) -> Result<()> {
        ensure!(opaque(&self.profile.voxr_revision) && is_digest(&self.profile.train_gguf_sha256)
            && is_digest(&self.profile.voxr_archive_sha256)
            && !self.profile.voxr_version.trim().is_empty() && self.profile.voxr_version.len() <= 128
            && is_digest(&self.dataset_sha256), "invalid profile or dataset fingerprint");
        ensure!([&self.run_id, &self.dataset_id, &self.profile.profile_id].iter().all(|s| opaque(s))
            && (1..=128).contains(&self.device_id.len())
            && self.warm_start_adapter_id.as_deref().is_none_or(opaque), "invalid provenance");
        ensure!(self.epochs > 0 && self.epochs as usize == self.epoch_sha256.len()
            && is_digest(&self.primary_sha256)
            && self.epoch_sha256.iter().all(|s| is_digest(s)), "invalid artifact digests");
        ensure!(self.rank > 0 && self.alpha.is_finite() && self.alpha > 0.
            && self.lr.is_finite() && self.lr > 0. && self.max_patches > 0
            && self.seed <= (1 << 53) - 1, "invalid recipe");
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
        for (kind, epoch) in (1..=self.epochs).map(|n| (Kind::Epoch, n)).chain([self.primary()]) {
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

fn read_weights(path: &Path, factors: Factors, expected: &str) -> Result<(File, Vec<u8>)> {
    let mut file = guard(path, false)?;
    let size = usize::try_from(file.metadata()?.len())?;
    let mut prefix = [0; 8];
    file.read_exact(&mut prefix)?;
    format::check_size(&prefix, size, factors)?;
    let mut bytes = Vec::new();
    bytes.try_reserve_exact(size)?;
    bytes.extend_from_slice(&prefix);
    bytes.resize(size, 0);
    file.read_exact(&mut bytes[8..])?;
    ensure!(digest(&bytes) == expected, "adapter digest mismatch");
    validate(&bytes, factors)?;
    Ok((file, bytes))
}

type Identity = (u64, u64);

#[cfg(windows)]
fn identity(file: &File) -> Result<Identity> {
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
fn identity(file: &File) -> Result<Identity> {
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
    fn write(parent: &Path, bytes: &[u8]) -> Result<Self> {
        #[cfg(windows)]
        let mut pending = {
            use std::os::windows::fs::OpenOptionsExt;
            use windows_sys::Win32::Storage::FileSystem::{DELETE, FILE_SHARE_READ};
            use windows_sys::Win32::Foundation::{GENERIC_READ, GENERIC_WRITE};
            let path = parent.join(format!(".pending-{}", uuid::Uuid::new_v4()));
            let file = OpenOptions::new().write(true).create_new(true)
                .access_mode(GENERIC_READ | GENERIC_WRITE | DELETE).share_mode(FILE_SHARE_READ).open(&path)?;
            Self { file, #[cfg(test)] path, committed: false }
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
    fn install(mut self, destination: &Path) -> Result<Identity> {
        use std::os::windows::{ffi::OsStrExt, io::AsRawHandle};
        use windows_sys::Win32::Storage::FileSystem::{
            FileRenameInfo, SetFileInformationByHandle, FILE_RENAME_INFO,
        };
        let id = identity(&self.file)?;
        let name: Vec<_> = destination.as_os_str().encode_wide().collect();
        let length = std::mem::size_of_val(name.as_slice());
        let size = std::mem::size_of::<FILE_RENAME_INFO>() + length;
        let mut buffer = vec![0usize; size.div_ceil(std::mem::size_of::<usize>())];
        let info = buffer.as_mut_ptr().cast::<FILE_RENAME_INFO>();
        // Aligned, zero-filled storage includes the variable UTF-16 tail.
        // ReplaceIfExists is false; the pending handle denies writes and deletion.
        let ok = unsafe {
            (*info).FileNameLength = length as u32;
            std::ptr::copy_nonoverlapping(name.as_ptr(), std::ptr::addr_of_mut!((*info).FileName).cast(), name.len());
            SetFileInformationByHandle(self.file.as_raw_handle(), FileRenameInfo, info.cast(), size as u32)
        };
        if ok == 0 {
            return Err(std::io::Error::last_os_error().into());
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

fn remove_owned(path: &Path, expected: Identity) -> Result<()> {
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        use windows_sys::Win32::Storage::FileSystem::{DELETE, FILE_FLAG_OPEN_REPARSE_POINT, FILE_READ_ATTRIBUTES};
        let file = OpenOptions::new().read(true).access_mode(DELETE | FILE_READ_ATTRIBUTES)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT).share_mode(0).open(path)?;
        ensure!(identity(&file)? == expected, "owned file replaced");
        delete_handle(&file)?;
    }
    #[cfg(unix)]
    {
        let file = guard(path, false)?;
        ensure!(identity(&file)? == expected, "owned file replaced");
        fs::remove_file(path)?;
    }
    Ok(())
}

// The writer holds the library lock through verification and cleanup. Only
// objects created by this transaction are candidates for rollback.
#[derive(Default)]
struct Installation {
    created: Vec<(PathBuf, Identity)>,
}

impl Installation {
    fn install(&mut self, parent: &Path, path: &Path, bytes: &[u8]) -> Result<()> {
        match fs::symlink_metadata(path) {
            Ok(_) => Ok(()),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                let id = Pending::write(parent, bytes)?.install(path)?;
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
            if let Err(error) = remove_owned(&path, id) {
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

pub(crate) struct Attempt {
    guards: Vec<File>,
    pub(super) dir: PathBuf,
    owner: Identity,
    output_id: Option<Identity>,
    artifacts: HashMap<std::ffi::OsString, Identity>,
    #[cfg(unix)]
    observed: Vec<File>,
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
    fn check_leaf(&self) -> Result<()> {
        let leaf = guard(&self.dir, true)?;
        ensure!(identity(&leaf)? == identity(self.guards.last().context("missing attempt handle")?)?,
            "attempt directory replaced");
        Ok(())
    }

    /// Called with the handle supplied by Runner's validation callback.
    /// A directory found for the first time at cleanup is never ours to erase.
    pub(crate) fn observe(&mut self, plan: &Training, artifact: Artifact, file: &File) -> Result<()> {
        self.check_leaf()?;
        ensure!(plan.out == self.out, "foreign attempt");
        let source = match artifact {
            Artifact::Epoch(epoch) => plan.epoch_path(epoch)?,
            Artifact::Primary => plan.out.clone(),
            Artifact::Wav => anyhow::bail!("unexpected adapter artifact"),
        };
        let name = source.file_name().context("missing output name")?;
        let mut pins = Vec::new();
        let output = pin_dir(&self.runner, &mut pins)?;
        let dir_id = identity(&pins[0])?;
        ensure!(self.output_id.is_none_or(|expected| expected == dir_id), "runner directory replaced");
        let leaf = guard(&output.join(name), false)?;
        let id = identity(file)?;
        ensure!(identity(&leaf)? == id, "runner artifact replaced");
        ensure!(self.artifacts.get(name).is_none_or(|expected| *expected == id), "runner artifact changed");
        self.artifacts.insert(name.to_owned(), id);
        #[cfg(unix)]
        {
            if self.output_id.is_none() {
                self.observed.extend(pins);
            }
            self.observed.push(leaf);
        }
        self.output_id = Some(dir_id);
        Ok(())
    }

    fn cleanup(&mut self) -> Result<()> {
        if let Some(expected) = self.output_id {
            let mut pins = Vec::new();
            let output = pin_dir(&self.runner, &mut pins)?;
            ensure!(identity(&pins[0])? == expected, "runner directory replaced before cleanup");
            for (name, id) in &self.artifacts {
                let path = output.join(name);
                if let Err(error) = remove_owned(&path, *id) {
                    tracing::warn!(%error, "runner artifact cleanup refused");
                }
            }
            ensure!(identity(&guard(&self.runner, true)?)? == expected, "runner directory replaced");
            drop(pins);
            fs::remove_dir(&self.runner)?;
        }
        self.check_leaf()?;
        self.guards.pop();
        fs::remove_dir(&self.dir)?;
        Ok(())
    }

    pub(crate) fn runner_dir(&self) -> &Path {
        &self.runner
    }

    pub(crate) fn output(&self) -> &Path {
        &self.out
    }
}

pub(crate) struct Library {
    root: PathBuf,
    publication_key: [u8; 32],
    #[cfg(test)]
    pub(super) before_commit: Option<fn(&Pending, &Path, &Provenance) -> Result<()>>,
    #[cfg(test)]
    pub(super) after_commit: Option<fn(&Path) -> Result<()>>,
}

struct Directories {
    root_id: Identity,
    adapters: PathBuf,
    ledger: PathBuf,
    guards: Vec<File>,
}

impl Directories {
    // A snapshot retains its own data handles, not the transaction lock.
    fn lock(&self, exclusive: bool) -> Result<File> {
        let gate = guard(&self.ledger.join(".gate"), false)?;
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
    /// adapter tree. Never derive it from, or store it in, a publication receipt.
    pub(crate) fn new(data_root: &Path, publication_key: [u8; 32]) -> Self {
        Self {
            root: data_root.to_owned(),
            publication_key,
            #[cfg(test)]
            before_commit: None,
            #[cfg(test)]
            after_commit: None,
        }
    }

    #[cfg(test)]
    pub(super) fn test_tag(&self, manifest: &[u8]) -> Result<blake3::Hash> {
        let dirs = self.directory(false)?.context("missing library")?;
        Ok(self.receipt_tag(dirs.root_id, manifest))
    }

    fn receipt_tag(&self, root: Identity, body: &[u8]) -> blake3::Hash {
        let mut mac = blake3::Hasher::new_keyed(&self.publication_key);
        mac.update(b"speech/voxcpm2/publication/v1\0");
        mac.update(&root.0.to_le_bytes());
        mac.update(&root.1.to_le_bytes());
        mac.update(&[0]);
        mac.update(body);
        mac.finalize()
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
                    path = pin_dir(&path, &mut guards)?;
                }
                _ => anyhow::bail!("invalid data root"),
            }
        }
        if guards.is_empty() {
            path = pin_dir(&path, &mut guards)?;
        }
        let root_id = identity(guards.last().context("missing root handle")?)?;
        let mut child = |parent: &Path, name: &str| -> Result<Option<PathBuf>> {
            let path = parent.join(name);
            if create {
                if let Err(error) = fs::create_dir(&path) {
                    ensure!(error.kind() == std::io::ErrorKind::AlreadyExists, "{error}");
                }
            } else if matches!(fs::symlink_metadata(&path), Err(e) if e.kind() == std::io::ErrorKind::NotFound) {
                return Ok(None);
            }
            pin_dir(&path, &mut guards).map(Some)
        };
        let Some(training) = child(&path, "training")? else { return Ok(None) };
        let Some(model) = child(&training, "voxcpm2")? else { return Ok(None) };
        let Some(adapters) = child(&model, "adapters")? else { return Ok(None) };
        let Some(ledger) = child(&model, "publications")? else { return Ok(None) };
        Ok(Some(Directories { root_id, adapters, ledger, guards }))
    }

    pub(crate) fn begin(&self) -> Result<Attempt> {
        let mut dirs = self.directory(true)?.context("missing adapter directory")?;
        let gate = dirs.ledger.join(".gate");
        if matches!(fs::symlink_metadata(&gate), Err(e) if e.kind() == std::io::ErrorKind::NotFound) {
            if let Err(error) = File::create_new(&gate) {
                ensure!(error.kind() == std::io::ErrorKind::AlreadyExists, "{error}");
            }
        }
        let dir = dirs.adapters.join(format!(".attempt-{}", uuid::Uuid::new_v4()));
        fs::create_dir(&dir)?;
        let runner = pin_dir(&dir, &mut dirs.guards)?.join("output");
        Ok(Attempt {
            out: runner.join("adapter.safetensors"), runner, dir,
            owner: dirs.root_id, guards: dirs.guards, output_id: None, artifacts: HashMap::new(),
            #[cfg(unix)]
            observed: Vec::new(),
        })
    }

    pub(crate) fn register(
        &self,
        attempt: &Attempt,
        plan: &Training,
        record: &Provenance,
        current: &Current<'_>,
    ) -> Result<Vec<Adapter>> {
        record.check()?;
        ensure!(record.profile.voxr_revision == VOXR && record.profile == *current.profile, "profile changed");
        let dirs = self.directory(false)?.context("missing adapter directory")?;
        ensure!(attempt.owner == dirs.root_id && plan.out == attempt.out, "foreign attempt");
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            let original = fs::metadata(attempt.dir.parent().context("missing attempt parent")?)?;
            let current = fs::metadata(&dirs.adapters)?;
            ensure!((original.dev(), original.ino()) == (current.dev(), current.ino()), "attempt root changed");
        }
        attempt.check_leaf()?;
        let mut pinned = Vec::new();
        let output = pin_dir(attempt.runner_dir(), &mut pinned)?;
        ensure!(attempt.output_id == Some(identity(&pinned[0])?), "unverified runner directory");
        ensure!(matches!((&plan.primary, record.best_epoch),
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
        for (index, sha) in record.epoch_sha256.iter().chain([&record.primary_sha256]).enumerate() {
            let primary = index == record.epoch_sha256.len();
            let source = if primary { plan.out.clone() } else { plan.epoch_path(index as u32 + 1)? };
            let name = source.file_name().context("missing output name")?;
            let source = output.join(name);
            let (file, bytes) = read_weights(&source, record.factors(), sha)?;
            ensure!(attempt.artifacts.get(name) == Some(&identity(&file)?), "unverified runner artifact");
            if record.primary_sha256 != record.epoch_sha256[selected] {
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
        let target = dirs.ledger.join(&id);
        ensure!(!target.try_exists()?, "adapter already registered");
        let mut object_dir = Vec::new();
        let version = dirs.adapters.join("objects");
        match fs::create_dir(&version) {
            Ok(()) => {}
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(error.into()),
        }
        let version = pin_dir(&version, &mut object_dir)?;
        let mut transaction = Installation::default();
        let mut installed_guards = Vec::new();
        for (source, sha, expected) in sources {
            let (file, bytes) = read_weights(&source, record.factors(), sha)?;
            ensure!(identity(&file)? == expected, "runner artifact changed before installation");
            let installed = version.join(format!("{sha}.safetensors"));
            transaction.install(&version, &installed, &bytes)?;
            drop(bytes);
            installed_guards.push(read_weights(&installed, record.factors(), sha)?.0);
        }
        let record_path = dirs.adapters.join(format!("{id}.json"));
        transaction.install(&dirs.adapters, &record_path, &manifest)?;
        Self::verify_record(&dirs, &id, &mut installed_guards)?;
        let mut body = manifest;
        let tag = self.receipt_tag(dirs.root_id, &body);
        body.extend_from_slice(tag.to_hex().as_bytes());
        let mut receipt = Pending::write(&dirs.ledger, &body)?;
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
        ensure!(attempt.output_id == Some(identity(&guard(attempt.runner_dir(), true)?)?), "runner directory replaced");
        let committed = receipt.install(&target).context("cannot publish adapter receipt")?;
        let verify = || -> Result<()> {
            #[cfg(test)]
            if let Some(hook) = self.after_commit {
                hook(&target)?;
            }
            let fresh = self.directory(false)?.context("missing installed library")?;
            ensure!(fresh.root_id == dirs.root_id, "library root changed");
            let mut guards = Vec::new();
            let installed = self.publication(&fresh, &id, &mut guards)?;
            ensure!(identity(&guards[0])? == committed, "publication receipt replaced");
            Self::verify_record(&fresh, &id, &mut guards)?;
            let objects = pin_dir(&fresh.adapters.join("objects"), &mut guards)?;
            for sha in saved {
                guards.push(read_weights(&objects.join(format!("{sha}.safetensors")), installed.factors(), sha)?.0);
            }
            Ok(())
        };
        if let Err(error) = verify() {
            if let Err(rollback) = remove_owned(&target, committed) {
                // Do not remove objects while an unexpected receipt could reference them.
                transaction.created.clear();
                return Err(rollback.context(format!("cannot roll back failed publication: {error:#}")));
            }
            return Err(error);
        }
        transaction.created.clear();
        Ok(record.versions(&id, current))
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
        let mut file = guard(&dirs.ledger.join(id), false)?;
        let mut bytes = Vec::new();
        (&mut file).take(MAX_RECORD + 65).read_to_end(&mut bytes)?;
        let (manifest, tag) = bytes.split_at(bytes.len().checked_sub(64).context("unsigned receipt")?);
        let tag = blake3::Hash::from_hex(std::str::from_utf8(tag)?).context("invalid receipt tag")?;
        ensure!(self.receipt_tag(dirs.root_id, manifest) == tag, "untrusted publication");
        ensure!(manifest.len() as u64 <= MAX_RECORD && digest(manifest) == id, "bad receipt digest");
        let record: Provenance = serde_json::from_slice(manifest)?;
        record.check()?;
        guards.push(file);
        Ok(record)
    }

    pub(crate) fn list(&self, current: &Current<'_>) -> Result<Vec<Adapter>> {
        let mut versions = Vec::new();
        let Some(dirs) = self.directory(false)? else { return Ok(versions) };
        let _reader = dirs.lock(false)?;
        for entry in fs::read_dir(&dirs.ledger)? {
            let entry = entry?;
            let name = entry.file_name();
            let id = name.to_string_lossy();
            if id == ".gate" || id.starts_with(".pending-") {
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
            ("best", (Kind::Best, n)) | ("last", (Kind::Last, n)) => (n, &record.primary_sha256),
            _ => {
                let n = suffix.parse::<u32>()?;
                ensure!(suffix == n.to_string() && (1..=record.epochs).contains(&n), "unknown epoch");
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
            let seals = libc::F_SEAL_WRITE | libc::F_SEAL_SHRINK | libc::F_SEAL_GROW | libc::F_SEAL_SEAL;
            if unsafe { libc::fcntl(fd, libc::F_ADD_SEALS, seals) } < 0 {
                return Err(std::io::Error::last_os_error().into());
            }
            let path = PathBuf::from(format!("/proc/{}/fd/{}", std::process::id(), snapshot.as_raw_fd()));
            guards.push(snapshot);
            path
        };
        drop(bytes);
        Ok(Snapshot { provenance: record, epoch, path, _guards: guards })
    }
}
