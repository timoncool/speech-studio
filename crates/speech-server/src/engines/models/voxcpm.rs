use speech_engines::voxcpm::{gguf, open_gguf};
use std::fs::File;
use std::io;
use std::path::{Path, PathBuf};

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct VoxSource {
    pub(crate) gguf: PathBuf,
    pub(crate) key: String,
}

#[cfg(windows)]
fn stamp(file: &File) -> io::Result<(u32, u32, u32)> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Storage::FileSystem::{
        GetFileInformationByHandle, BY_HANDLE_FILE_INFORMATION, FILE_ATTRIBUTE_REPARSE_POINT,
    };
    let mut info = BY_HANDLE_FILE_INFORMATION::default();
    // The borrowed file keeps its read-only share lock and handle alive for the call.
    if unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut info) } == 0 {
        return Err(io::Error::last_os_error());
    }
    if info.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
        return Err(io::Error::other("VoxCPM2: reparse point"));
    }
    Ok((info.dwVolumeSerialNumber, info.nFileIndexHigh, info.nFileIndexLow))
}

#[cfg(unix)]
fn stamp(file: &File) -> io::Result<(u64, u64, i64, i64)> {
    use std::os::unix::fs::MetadataExt;
    let meta = file.metadata()?;
    Ok((meta.dev(), meta.ino(), meta.ctime(), meta.ctime_nsec()))
}

impl VoxSource {
    fn capture(path: PathBuf) -> Result<Self, String> {
        let conflict = || format!("VoxCPM2: model changed during capture: {}", path.display());
        let read_error = |e: io::Error| format!("VoxCPM2: {}: {e}", path.display());
        let mut file = open_gguf(&path).map_err(|e| {
            if e.kind() == io::ErrorKind::NotFound {
                t!("render-voxcpm-model-missing", path = path.display().to_string())
            } else {
                read_error(e)
            }
        })?;
        let before = stamp(&file).map_err(read_error)?;
        let len = file.metadata().map_err(read_error)?.len();
        let mut hash = blake3::Hasher::new();
        let bytes = io::copy(&mut file, &mut hash).map_err(read_error)?;
        let current = open_gguf(&path).map_err(|e| format!("{}: {e}", conflict()))?;
        if bytes != len || stamp(&file).map_err(read_error)? != before || stamp(&current).map_err(read_error)? != before {
            return Err(conflict());
        }
        Ok(Self { gguf: path, key: format!("voxcpm2-v1-{}", hash.finalize()) })
    }

    /// Blocking content check at model open and before publication, not per block.
    pub(crate) fn verify(&self) -> Result<(), String> {
        if Self::capture(self.gguf.clone())? != *self {
            return Err(format!("VoxCPM2: model changed: {}", self.gguf.display()));
        }
        Ok(())
    }
}

/// Capture once on the operation's blocking worker and share the result across blocks.
pub(crate) fn voxcpm_source(mroot: &Path) -> Result<VoxSource, String> {
    use crate::engines::{acpp, prepared_host};
    let snapshot = if let Some(snapshot) = crate::jobs::current_components() {
        snapshot
    } else {
        let root = prepared_host::service_profile(mroot)?.or_else(||
            mroot.ends_with("models").then(|| mroot.parent().map(Path::to_path_buf)).flatten());
        let Some(root) = root else { return VoxSource::capture(gguf(mroot)); };
        acpp::audio_snapshot(&root)?
    };
    let Some(lease) = acpp::selected(&snapshot, acpp::VOXCPM2)? else {
        return VoxSource::capture(gguf(mroot));
    };
    if !snapshot.belongs_to(snapshot.studio_root(), mroot) { return Err("selection_changed".into()); }
    let path = lease.lookup(speech_setup::VOXCPM2_FILE.dest_rel).map_err(|e| e.to_string())?;
    VoxSource::capture(path)
}
