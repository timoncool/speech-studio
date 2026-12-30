//! Local trust for voxr-produced adapters. Persist in the existing per-user
//! secret store, never in model weights, a job, a project, or the adapter tree.
//! A copied publication must not authorize itself in a different library.
use std::{fs::{self, File}, io::{self, Read, Write}, os::windows::{fs::OpenOptionsExt, io::AsRawHandle},
    path::Path, ptr::null};
use anyhow::{ensure, Result};
use windows_sys::Win32::{
    Foundation::LocalFree, Security::Cryptography::*, Storage::FileSystem::*,
};

pub(crate) struct Authority {
    pub(crate) publication: [u8; 32],
    pub(crate) library: [u8; 16],
    pub(crate) producer: [u8; 32],
}

fn open(path: &Path, directory: bool) -> io::Result<(File, BY_HANDLE_FILE_INFORMATION)> {
    let file = File::options().read(true).share_mode(if directory { FILE_SHARE_READ | FILE_SHARE_WRITE } else { FILE_SHARE_READ })
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_BACKUP_SEMANTICS).open(path)?;
    let mut info = BY_HANDLE_FILE_INFORMATION::default();
    // SAFETY: file is kept open and the result points at writable storage.
    if unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut info) } == 0 {
        return Err(io::Error::last_os_error());
    }
    if (info.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY != 0) != directory
        || info.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT != 0
        || (!directory && info.nNumberOfLinks != 1)
    {
        return Err(io::Error::other("invalid voxr registry entry"));
    }
    Ok((file, info))
}

fn protect(bytes: &mut [u8], scope: &mut [u8], seal: bool) -> Result<Vec<u8>> {
    let input = CRYPT_INTEGER_BLOB { cbData: bytes.len().try_into()?, pbData: bytes.as_mut_ptr() };
    let entropy = CRYPT_INTEGER_BLOB { cbData: scope.len().try_into()?, pbData: scope.as_mut_ptr() };
    let mut out = CRYPT_INTEGER_BLOB::default();
    // SAFETY: the input buffers stay live across the call; DPAPI owns the
    // returned allocation until LocalFree. Do not prompt or use machine scope.
    unsafe {
        let ok = if seal {
            CryptProtectData(&input, null(), &entropy, null(), null(), CRYPTPROTECT_UI_FORBIDDEN, &mut out)
        } else {
            CryptUnprotectData(&input, std::ptr::null_mut(), &entropy, null(), null(), CRYPTPROTECT_UI_FORBIDDEN, &mut out)
        };
        if ok == 0 { return Err(io::Error::last_os_error().into()); }
        ensure!(!out.pbData.is_null(), "empty voxr credential");
        let clear = std::slice::from_raw_parts_mut(out.pbData, out.cbData as usize);
        let copy = clear.to_vec();
        clear.fill(0);
        LocalFree(out.pbData.cast());
        Ok(copy)
    }
}

pub(crate) fn load(root: &Path) -> Result<Authority> {
    let secrets = super::secrets_dir().ok_or_else(|| anyhow::anyhow!("missing credential store"))?;
    load_in(root, &secrets)
}

fn load_in(root: &Path, dir: &Path) -> Result<Authority> {
    let root = fs::canonicalize(root)?;
    let (_root, id) = open(&root, true)?;
    let mut scope = b"speech/voxr/keyset/v1\0".to_vec();
    for n in [id.dwVolumeSerialNumber, id.nFileIndexHigh, id.nFileIndexLow,
        id.ftCreationTime.dwHighDateTime, id.ftCreationTime.dwLowDateTime] {
        scope.extend_from_slice(&n.to_le_bytes());
    }
    ensure!(dir.is_absolute(), "invalid credential store");
    fs::create_dir_all(dir)?;
    let (_dir, _) = open(dir, true)?;
    ensure!(!fs::canonicalize(dir)?.starts_with(root.join("training")), "credential store overlaps training");
    let key = dir.join(format!("voxr-{}.dpapi", blake3::hash(&scope).to_hex()));
    let mut file = match open(&key, false) {
        Ok((file, _)) => file,
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            // No rotation on a missing/damaged authority for a populated library.
            ensure!(!root.join("training/voxcpm2/adapters").try_exists()?, "existing library lacks its registry");
            let mut bytes = [0u8; 80];
            // SAFETY: system-preferred provider fills exactly this buffer.
            let status = unsafe { BCryptGenRandom(std::ptr::null_mut(), bytes.as_mut_ptr(),
                bytes.len() as u32, BCRYPT_USE_SYSTEM_PREFERRED_RNG) };
            ensure!(status == 0, "voxr entropy unavailable");
            let sealed = protect(&mut bytes, &mut scope, true);
            bytes.fill(0);
            let mut tmp = tempfile::NamedTempFile::new_in(dir)?;
            tmp.write_all(&sealed?)?;
            tmp.as_file().sync_all()?;
            match tmp.persist_noclobber(&key) {
                Ok(saved) => drop(saved),
                Err(e) if e.error.kind() == io::ErrorKind::AlreadyExists => (),
                Err(e) => return Err(e.error.into()),
            }
            open(&key, false)?.0
        }
        Err(e) => return Err(e.into()),
    };
    ensure!((1..=16_384).contains(&file.metadata()?.len()), "invalid voxr registry");
    let mut sealed = Vec::new();
    file.read_to_end(&mut sealed)?;
    let mut raw = protect(&mut sealed, &mut scope, false)?;
    ensure!(raw.len() == 80 && raw[..32] != raw[48..], "invalid voxr keyset");
    let authority = Authority {
        publication: raw[..32].try_into()?,
        library: raw[32..48].try_into()?,
        producer: raw[48..].try_into()?,
    };
    raw.fill(0);
    Ok(authority)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn same_library_after_reopen_but_not_after_copy_or_replacement() {
        let tmp = tempfile::tempdir().unwrap();
        let store = tmp.path().join("per-user");
        let root = tmp.path().join("data");
        let other = tmp.path().join("other");
        fs::create_dir(&root).unwrap();
        fs::create_dir(&other).unwrap();
        let a = load_in(&root, &store).unwrap();
        let path = fs::read_dir(&store).unwrap().next().unwrap().unwrap().path();
        let sealed = fs::read(&path).unwrap();
        assert!(!sealed.windows(32).any(|window| window == a.publication || window == a.producer));
        fs::create_dir_all(root.join("training/voxcpm2/adapters")).unwrap();
        let reopened = load_in(&root, &store).unwrap();
        assert!(a.library == reopened.library && a.publication == reopened.publication && a.producer == reopened.producer);
        assert!(a.publication != a.producer);
        let b = load_in(&other, &store).unwrap();
        assert!(a.library != b.library && a.publication != b.publication);
        let path_b = fs::read_dir(&store).unwrap().map(|f| f.unwrap().path()).find(|p| p != &path).unwrap();
        fs::write(&path, fs::read(path_b).unwrap()).unwrap();
        assert!(load_in(&root, &store).is_err());
        fs::write(&path, b"corrupt").unwrap();
        assert!(load_in(&root, &store).is_err());
        assert_eq!(fs::read(&path).unwrap(), b"corrupt");
        fs::remove_file(&path).unwrap();
        assert!(load_in(&root, &store).is_err());
        assert!(!path.exists());
    }
}
