use super::*;
use std::io::{Seek, SeekFrom};
use std::os::windows::fs::OpenOptionsExt;

pub(crate) fn is_library(f: &FileSpec) -> bool {
    f.dest_rel.eq_ignore_ascii_case(platform::DRAMA_ENGINE.dest_rel)
}

fn failure(code: &'static str) -> DlError {
    DlError::new(code, code)
}

fn io_error(error: std::io::Error) -> DlError {
    let code = match error.raw_os_error() {
        Some(32 | 33) => "busy",
        Some(2 | 3) => "missing",
        _ => "io",
    };
    DlError::new(code, error.to_string())
}

fn check_pe(mut file: &File, path: &Path) -> Result<(), DlError> {
    let invalid = || failure("drama_pe");
    let mut dos = [0; 64];
    file.read_exact(&mut dos).map_err(|_| invalid())?;
    if &dos[..2] != b"MZ" {
        return Err(invalid());
    }
    let offset = u32::from_le_bytes(dos[60..].try_into().unwrap());
    file.seek(SeekFrom::Start(offset.into())).map_err(io_error)?;
    let mut header = [0; 26];
    file.read_exact(&mut header).map_err(|_| invalid())?;
    if &header[..4] != b"PE\0\0" || header[23] & 0x20 == 0 {
        return Err(invalid());
    }
    if header[4..6] != 0x8664u16.to_le_bytes() || header[24..] != 0x20bu16.to_le_bytes() {
        return Err(failure("drama_arch"));
    }
    let imports = pe::imported_libraries(path).map_err(|_| invalid())?;
    if !imports.iter().any(|name| name.eq_ignore_ascii_case("cublas64_13.dll")) || imports.iter().any(|name| {
        !name.to_ascii_lowercase().ends_with(".dll") || name.contains(['/', '\\', ':'])
    }) {
        return Err(failure("drama_imports"));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_bad_header_x86_and_foreign_import() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("image");
        let mut bytes = vec![0u8; 1024];
        let error = |image: &[u8]| {
            std::fs::write(&path, image).unwrap();
            check_pe(&File::open(&path).unwrap(), &path).unwrap_err().code
        };
        assert_eq!(error(&bytes), "drama_pe");
        bytes[..2].copy_from_slice(b"MZ");
        bytes[60] = 0x80;
        bytes[0x80..0x86].copy_from_slice(b"PE\0\0\x4c\x01");
        bytes[0x97] = 0x20;
        bytes[0x98..0x9a].copy_from_slice(&0x10bu16.to_le_bytes());
        assert_eq!(error(&bytes), "drama_arch");
        bytes[0x84..0x86].copy_from_slice(&0x8664u16.to_le_bytes());
        bytes[0x98..0x9a].copy_from_slice(&0x20bu16.to_le_bytes());
        bytes[0x86] = 1;
        bytes[0x94] = 240;
        for (offset, value) in [(0x104, 16u32), (0x110, 0x1000), (0x194, 0x1000),
            (0x198, 512), (0x19c, 512), (0x20c, 0x1100)] {
            bytes[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
        }
        bytes[0x300..0x30b].copy_from_slice(b"../evil.dll");
        assert_eq!(error(&bytes), "drama_imports");
    }

    #[test]
    fn staging_checks_cancellation_and_full_digest() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("staged");
        let pin = platform::DRAMA_ENGINE;
        File::create(&path).unwrap().set_len(pin.size).unwrap();
        let verify = |stop| verify_download(&pin, &path, &|| stop, &|_| {}, 0, pin.size).unwrap_err().code;
        assert_eq!(verify(true), CANCELLED);
        assert_eq!(verify(false), "hash_mismatch");
    }
}

pub(crate) fn verify(f: &FileSpec, path: &Path, cancel: &dyn Fn() -> bool, hashed: &dyn Fn(u64)) -> Result<(), DlError> {
    if cancel() {
        return Err(cancelled());
    }
    let pin = platform::DRAMA_ENGINE;
    if f.extract != Extract::None || f.dest_rel != pin.dest_rel || f.url != pin.url
        || f.size != pin.size || f.sha256 != pin.sha256
    {
        return Err(failure("drama_pin_mismatch"));
    }
    let meta = std::fs::symlink_metadata(path).map_err(io_error)?;
    if !meta.is_file() || storage::linked(&meta) {
        return Err(failure("drama_file"));
    }
    // FILE_SHARE_READ keeps the image immutable across the parser and digest opens.
    let file = File::options().read(true).share_mode(1).open(path).map_err(io_error)?;
    let identity = opened_identity(&file).map_err(io_error)?;
    if identity.length != pin.size {
        return Err(failure("size_mismatch"));
    }
    // The exact image pin binds the complete import tables and c-load-ex-u32x3 ABI;
    // neither a matching export name nor an available CUDA driver is sufficient.
    let digest = sha256_file_with(path, cancel, hashed).map_err(io_error)?.ok_or_else(cancelled)?;
    if cancel() {
        return Err(cancelled());
    }
    if digest != pin.sha256 {
        return Err(failure("hash_mismatch"));
    }
    check_pe(&file, path)?;
    if identity != opened_identity(&File::open(path).map_err(io_error)?).map_err(io_error)? {
        return Err(failure("drama_changed"));
    }
    Ok(())
}
