use std::fs;
use std::io::{self, Read, Seek};
use std::path::{Path, PathBuf};

pub const ENGINE: &str = "voxcpm2";
pub const DIR: &str = "voxcpm2";
pub const GGUF: &str = "voxcpm2-q8_0.gguf";

pub fn dir(models_root: &Path) -> PathBuf {
    models_root.join(DIR)
}

pub fn gguf(models_root: &Path) -> PathBuf {
    dir(models_root).join(GGUF)
}

pub fn open_gguf(path: &Path) -> io::Result<fs::File> {
    if !fs::symlink_metadata(path)?.is_file() {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "expected a regular GGUF file"));
    }
    let mut options = fs::OpenOptions::new();
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        // FILE_SHARE_READ and FILE_FLAG_OPEN_REPARSE_POINT prevent writes and link traversal during capture.
        options.share_mode(1).custom_flags(0x00200000);
    }
    let mut file = options.read(true).open(path)?;
    let mut magic = [0; 4];
    file.read_exact(&mut magic)?;
    if &magic != b"GGUF" {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "invalid GGUF signature"));
    }
    file.rewind()?;
    Ok(file)
}

pub fn installed(models_root: &Path) -> bool {
    open_gguf(&gguf(models_root)).is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_setup_path_counts() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("models");
        assert_eq!(gguf(&root), temp.path().join("models/voxcpm2/voxcpm2-q8_0.gguf"));
        assert!(!installed(&root));
        fs::create_dir_all(dir(&root)).unwrap();
        fs::write(dir(&root).join("other.gguf"), b"GGUF").unwrap();
        assert!(!installed(&root));
        fs::write(gguf(&root), b"GGUFdata").unwrap();
        assert!(installed(&root));
    }

    #[test]
    fn rejects_empty_invalid_and_non_file() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        fs::create_dir(dir(root)).unwrap();
        fs::write(gguf(root), b"").unwrap();
        assert!(!installed(root));
        fs::write(gguf(root), b"junk").unwrap();
        assert!(!installed(root));
        fs::remove_file(gguf(root)).unwrap();
        fs::create_dir(gguf(root)).unwrap();
        assert!(!installed(root));
    }
}
