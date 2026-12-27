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
    !s.is_empty() && s.bytes().all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
}

impl Provenance {
    fn check(&self) -> Result<()> {
        ensure!(!self.profile.voxr_revision.is_empty() && is_digest(&self.profile.train_gguf_sha256)
            && is_digest(&self.dataset_sha256), "invalid profile or dataset fingerprint");
        ensure!([&self.run_id, &self.dataset_id, &self.profile.profile_id].iter().all(|s| opaque(s))
            && !self.device_id.is_empty(), "invalid provenance");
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
    _guards: Vec<File>,
    dir: TempDir,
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
}

impl Library {
    pub(crate) fn new(data_root: &Path) -> Self {
        Self { root: data_root.to_owned() }
    }

    fn directory(&self, create: bool) -> Result<Option<(PathBuf, Vec<File>)>> {
        ensure!(self.root.is_absolute(), "absolute data root required");
        let mut path = PathBuf::new();
        let mut guards = Vec::new();
        for part in self.root.components() {
            path.push(part.as_os_str());
            match part {
                Component::Prefix(_) | Component::RootDir => {}
                Component::Normal(name) => {
                    ensure!(!name.to_string_lossy().contains(':'), "invalid data root");
                    guards.push(guard(&path, true)?);
                }
                _ => anyhow::bail!("invalid data root"),
            }
        }
        let training = path.join("training");
        let model = training.join("voxcpm2");
        let adapters = model.join("adapters");
        let ledger = model.join("publications");
        for path in [&training, &model, &adapters, &ledger] {
            if create {
                if let Err(error) = fs::create_dir(path) {
                    ensure!(error.kind() == std::io::ErrorKind::AlreadyExists, "{error}");
                }
            } else if !path.try_exists()? {
                return Ok(None);
            }
            guards.push(guard(path, true)?);
        }
        Ok(Some((adapters, guards)))
    }

    pub(crate) fn begin(&self) -> Result<Attempt> {
        let (root, mut guards) = self.directory(true)?.context("missing adapter directory")?;
        let dir = tempfile::Builder::new().prefix(".attempt-").tempdir_in(root)?;
        guards.push(guard(dir.path(), true)?);
        let runner = dir.path().join("output");
        Ok(Attempt { out: runner.join("adapter.safetensors"), runner, dir, _guards: guards })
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
        let (root, _guards) = self.directory(false)?.context("missing adapter directory")?;
        ensure!(attempt.dir.path().parent() == Some(root.as_path()) && plan.out == attempt.out,
            "foreign attempt");
        let _attempt = guard(attempt.dir.path(), true)?;
        let _output = guard(attempt.runner_dir(), true)?;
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
        let staging = tempfile::Builder::new().prefix("version-").rand_bytes(24).tempdir_in(&root)?;
        let mut pinned = vec![guard(staging.path(), true)?];
        let mut saved = HashSet::new();
        let selected = record.primary().1 as usize - 1;
        let mut selected_tensors = None;
        for (index, sha) in record.epoch_sha256.iter().chain([&record.primary_sha256]).enumerate() {
            let primary = index == record.epoch_sha256.len();
            let source = if primary { plan.out.clone() } else { plan.epoch_path(index as u32 + 1)? };
            let (_, bytes) = read_weights(&source, record.factors(), sha)?;
            if record.primary_sha256 != record.epoch_sha256[selected] {
                if index == selected {
                    selected_tensors = Some(tensor_digest(&bytes)?);
                } else if primary {
                    ensure!(selected_tensors == Some(tensor_digest(&bytes)?), "primary tensors differ from epoch");
                }
            }
            if saved.insert(sha) {
                let installed = staging.path().join(format!("{sha}.safetensors"));
                write_new(&installed, &bytes)?;
                drop(bytes);
                pinned.push(read_weights(&installed, record.factors(), sha)?.0);
            }
        }
        write_new(&staging.path().join("record.json"), &manifest)?;
        // Only the runner-owned ledger outside adapters makes a directory discoverable.
        // Publish its receipt last, without renaming a directory of locked children.
        let ledger = root.with_file_name("publications");
        let name = staging.path().file_name().and_then(|n| n.to_str()).context("invalid staging name")?;
        let mut receipt = tempfile::Builder::new().prefix(".pending-").tempfile_in(&ledger)?;
        writeln!(receipt, "{name}")?;
        receipt.write_all(&manifest)?;
        receipt.as_file().sync_all()?;
        #[cfg(not(windows))]
        for sha in saved {
            read_weights(&staging.path().join(format!("{sha}.safetensors")), record.factors(), sha)?;
        }
        Self::verify_record(staging.path(), &id, &mut pinned)?;
        receipt.into_temp_path().persist_noclobber(ledger.join(&id))
            .context("cannot publish adapter receipt")?;
        staging.keep();
        Ok(record.versions(&id, current))
    }

    fn verify_record(dir: &Path, id: &str, guards: &mut Vec<File>) -> Result<()> {
        guards.push(guard(dir, true)?);
        let mut file = guard(&dir.join("record.json"), false)?;
        let mut bytes = Vec::new();
        (&mut file).take(MAX_RECORD + 1).read_to_end(&mut bytes)?;
        ensure!(bytes.len() as u64 <= MAX_RECORD && digest(&bytes) == id, "bad provenance digest");
        guards.push(file);
        Ok(())
    }

    fn publication(root: &Path, id: &str, guards: &mut Vec<File>) -> Result<(PathBuf, Provenance)> {
        ensure!(is_digest(id), "invalid publication ID");
        let mut file = guard(&root.with_file_name("publications").join(id), false)?;
        let mut bytes = Vec::new();
        (&mut file).take(MAX_RECORD + 128).read_to_end(&mut bytes)?;
        let end = bytes.iter().position(|&b| b == b'\n').context("missing publication name")?;
        let name = std::str::from_utf8(&bytes[..end])?;
        ensure!(name.starts_with("version-") && name.len() < 100
            && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-'), "invalid publication name");
        let manifest = &bytes[end + 1..];
        ensure!(manifest.len() as u64 <= MAX_RECORD && digest(manifest) == id, "bad receipt digest");
        let record: Provenance = serde_json::from_slice(manifest)?;
        record.check()?;
        guards.push(file);
        Ok((root.join(name), record))
    }

    pub(crate) fn list(&self, current: &Current<'_>) -> Result<Vec<Adapter>> {
        let mut versions = Vec::new();
        let Some((root, _guards)) = self.directory(false)? else { return Ok(versions) };
        for entry in fs::read_dir(root.with_file_name("publications"))? {
            let entry = entry?;
            let name = entry.file_name();
            let id = name.to_string_lossy();
            if id.starts_with(".pending-") {
                continue;
            }
            let mut guards = Vec::new();
            let (dir, record) = match Self::publication(&root, &id, &mut guards) {
                Ok(publication) => publication,
                Err(error) => {
                    tracing::warn!(%error, "invalid VoxCPM publication receipt");
                    continue;
                }
            };
            let valid_record = Self::verify_record(&dir, &id, &mut guards).is_ok();
            let mut checked = HashMap::new();
            for (mut version, sha) in record.versions(&id, current).into_iter()
                .zip(record.epoch_sha256.iter().chain([&record.primary_sha256]))
            {
                if !valid_record || !*checked.entry(sha).or_insert_with(|| {
                    read_weights(&dir.join(format!("{sha}.safetensors")), record.factors(), sha).is_ok()
                }) {
                    version.can_compare = false;
                    version.can_render = false;
                    version.can_warm_start = false;
                    version.reason = Some(if valid_record { "invalid_weights" } else { "invalid_record" });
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
        let (root, mut guards) = self.directory(false)?.context("unknown adapter")?;
        let (dir, record) = Self::publication(&root, id, &mut guards)?;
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
