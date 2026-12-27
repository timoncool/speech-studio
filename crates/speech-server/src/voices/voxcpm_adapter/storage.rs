use std::{
    collections::{HashMap, HashSet},
    fs::{self, File, OpenOptions},
    io::{Read, Write},
    path::{Component, Path, PathBuf},
};

use anyhow::{ensure, Context, Result};
use sha2::{Digest, Sha256};
use tempfile::TempDir;

use super::{format, validate, Adapter, Current, Factors, Kind, Profile, Provenance, Snapshot, VOXR};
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

fn write_new(path: &Path, bytes: &[u8]) -> Result<()> {
    let mut options = OpenOptions::new();
    options.read(true).write(true).create_new(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        options.share_mode(windows_sys::Win32::Storage::FileSystem::FILE_SHARE_READ);
    }
    let mut file = options.open(path)?;
    file.write_all(bytes)?;
    file.sync_all()?;
    Ok(())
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
    // On Windows release directory locks before TempDir cleanup. Linux cleanup
    // itself needs the parent descriptor, so it must run first.
    #[cfg(windows)]
    _guards: Vec<File>,
    dir: TempDir,
    #[cfg(not(windows))]
    _guards: Vec<File>,
    owner: PathBuf,
    runner: PathBuf,
    out: PathBuf,
}

impl Attempt {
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
}

struct Directories {
    adapters: PathBuf,
    ledger: PathBuf,
    guards: Vec<File>,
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
        Self { root: data_root.to_owned(), publication_key }
    }

    pub(super) fn receipt_tag(&self, body: &[u8]) -> blake3::Hash {
        let mut mac = blake3::Hasher::new_keyed(&self.publication_key);
        mac.update(b"speech/voxcpm2/publication/v1\0");
        mac.update(self.root.as_os_str().as_encoded_bytes());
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
        Ok(Some(Directories { adapters, ledger, guards }))
    }

    pub(crate) fn begin(&self) -> Result<Attempt> {
        let mut dirs = self.directory(true)?.context("missing adapter directory")?;
        let dir = tempfile::Builder::new().prefix(".attempt-").tempdir_in(&dirs.adapters)?;
        let runner = pin_dir(dir.path(), &mut dirs.guards)?.join("output");
        Ok(Attempt {
            out: runner.join("adapter.safetensors"), runner, dir,
            owner: self.root.clone(), _guards: dirs.guards,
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
        ensure!(attempt.owner == self.root && plan.out == attempt.out, "foreign attempt");
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            let original = fs::metadata(attempt.dir.path().parent().context("missing attempt parent")?)?;
            let current = fs::metadata(&dirs.adapters)?;
            ensure!((original.dev(), original.ino()) == (current.dev(), current.ino()), "attempt root changed");
        }
        let mut pinned = Vec::new();
        let output = pin_dir(attempt.runner_dir(), &mut pinned)?;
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
        let staging = tempfile::Builder::new().prefix("version-").rand_bytes(24).tempdir_in(&dirs.adapters)?;
        let mut installed_guards = Vec::new();
        let version = pin_dir(staging.path(), &mut installed_guards)?;
        let mut saved = HashSet::new();
        let selected = record.primary().1 as usize - 1;
        let mut selected_tensors = None;
        for (index, sha) in record.epoch_sha256.iter().chain([&record.primary_sha256]).enumerate() {
            let primary = index == record.epoch_sha256.len();
            let source = if primary { plan.out.clone() } else { plan.epoch_path(index as u32 + 1)? };
            let source = output.join(source.file_name().context("missing output name")?);
            let (_, bytes) = read_weights(&source, record.factors(), sha)?;
            if record.primary_sha256 != record.epoch_sha256[selected] {
                if index == selected {
                    selected_tensors = Some(tensor_digest(&bytes)?);
                } else if primary {
                    ensure!(selected_tensors == Some(tensor_digest(&bytes)?), "primary tensors differ from epoch");
                }
            }
            if saved.insert(sha) {
                let installed = version.join(format!("{sha}.safetensors"));
                write_new(&installed, &bytes)?;
                drop(bytes);
                installed_guards.push(read_weights(&installed, record.factors(), sha)?.0);
            }
        }
        write_new(&version.join("record.json"), &manifest)?;
        // Only the runner-owned ledger outside adapters makes a directory discoverable.
        // Publish its receipt last, without renaming a directory of locked children.
        let ledger = &dirs.ledger;
        let name = staging.path().file_name().and_then(|n| n.to_str()).context("invalid staging name")?;
        let mut receipt = tempfile::Builder::new().prefix(".pending-").tempfile_in(ledger)?;
        let mut body = format!("{name}\n").into_bytes();
        body.extend_from_slice(&manifest);
        receipt.write_all(&body)?;
        write!(receipt, "{}", self.receipt_tag(&body).to_hex())?;
        receipt.as_file().sync_all()?;
        #[cfg(not(windows))]
        for sha in saved {
            read_weights(&version.join(format!("{sha}.safetensors")), record.factors(), sha)?;
        }
        Self::verify_record(&version, &id, &mut installed_guards)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            let installed = guard(staging.path(), true)?.metadata()?;
            let checked = fs::metadata(&version)?;
            ensure!((installed.dev(), installed.ino()) == (checked.dev(), checked.ino()),
                "staged directory replaced");
        }
        receipt.into_temp_path().persist_noclobber(ledger.join(&id))
            .context("cannot publish adapter receipt")?;
        staging.keep();
        Ok(record.versions(&id, current))
    }

    fn verify_record(dir: &Path, id: &str, guards: &mut Vec<File>) -> Result<()> {
        let mut file = guard(&dir.join("record.json"), false)?;
        let mut bytes = Vec::new();
        (&mut file).take(MAX_RECORD + 1).read_to_end(&mut bytes)?;
        ensure!(bytes.len() as u64 <= MAX_RECORD && digest(&bytes) == id, "bad provenance digest");
        guards.push(file);
        Ok(())
    }

    fn publication(&self, dirs: &Directories, id: &str, guards: &mut Vec<File>) -> Result<(PathBuf, Provenance)> {
        ensure!(is_digest(id), "invalid publication ID");
        let mut file = guard(&dirs.ledger.join(id), false)?;
        let mut bytes = Vec::new();
        (&mut file).take(MAX_RECORD + 192).read_to_end(&mut bytes)?;
        let (bytes, tag) = bytes.split_at(bytes.len().checked_sub(64).context("unsigned receipt")?);
        let tag = blake3::Hash::from_hex(std::str::from_utf8(tag)?).context("invalid receipt tag")?;
        ensure!(self.receipt_tag(bytes) == tag, "untrusted publication");
        let end = bytes.iter().position(|&b| b == b'\n').context("missing publication name")?;
        let name = std::str::from_utf8(&bytes[..end])?;
        ensure!(name.starts_with("version-") && name.len() < 100
            && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-'), "invalid publication name");
        let manifest = &bytes[end + 1..];
        ensure!(manifest.len() as u64 <= MAX_RECORD && digest(manifest) == id, "bad receipt digest");
        let record: Provenance = serde_json::from_slice(manifest)?;
        record.check()?;
        guards.push(file);
        Ok((dirs.adapters.join(name), record))
    }

    pub(crate) fn list(&self, current: &Current<'_>) -> Result<Vec<Adapter>> {
        let mut versions = Vec::new();
        let Some(dirs) = self.directory(false)? else { return Ok(versions) };
        for entry in fs::read_dir(&dirs.ledger)? {
            let entry = entry?;
            let name = entry.file_name();
            let id = name.to_string_lossy();
            if id.starts_with(".pending-") {
                continue;
            }
            let mut guards = Vec::new();
            let (dir, record) = match self.publication(&dirs, &id, &mut guards) {
                Ok(publication) => publication,
                Err(error) => {
                    tracing::warn!(%error, "invalid VoxCPM publication receipt");
                    continue;
                }
            };
            let verified = pin_dir(&dir, &mut guards).and_then(|dir| {
                Self::verify_record(&dir, &id, &mut guards)?;
                Ok(dir)
            });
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
        let mut guards = Vec::new();
        let (dir, record) = self.publication(&dirs, id, &mut guards)?;
        guards.extend(dirs.guards);
        let dir = pin_dir(&dir, &mut guards)?;
        Self::verify_record(&dir, id, &mut guards)?;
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
