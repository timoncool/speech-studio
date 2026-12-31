use std::fs;
use std::io;
use std::path::{Path, PathBuf};

#[derive(Clone, Debug)]
pub(crate) struct Roots {
    pub(crate) data: PathBuf,
    pub(crate) models: PathBuf,
}

impl Roots {
    pub(crate) fn new(data: &Path, models: &Path) -> Self {
        Self { data: data.to_owned(), models: models.to_owned() }
    }

    pub(crate) fn resolve(data: &Path) -> Self {
        let models = std::env::var_os("SPEECH_STUDIO_MODELS_ROOT")
            .map(PathBuf::from)
            .unwrap_or_else(|| data.join("models"));
        Self::new(data, &models)
    }

    pub(crate) fn absolute(&self) -> io::Result<Self> {
        Ok(Self { data: std::path::absolute(&self.data)?, models: std::path::absolute(&self.models)? })
    }

    // ORT and the CUDA loaders look under data/models even with a separate model store.
    pub(crate) fn base(&self, rel: &str) -> PathBuf {
        match rel.strip_prefix("models/") {
            Some(path) => match path.split('/').next() {
                Some("runtime" | "higgs-engine" | "cuda12-runtime") => self.data.join("models"),
                _ => self.models.clone(),
            },
            None => self.data.clone(),
        }
    }

    pub(crate) fn target(&self, rel: &str) -> PathBuf {
        self.base(rel).join(rel.strip_prefix("models/").unwrap_or(rel))
    }

    pub(crate) fn record(&self, f: &crate::FileSpec) -> PathBuf {
        crate::with_suffix(&self.target(f.dest_rel), ".json")
    }

    pub(crate) fn part(&self, f: &crate::FileSpec) -> PathBuf {
        match f.extract {
            crate::Extract::None => crate::with_suffix(&self.target(f.dest_rel), ".part"),
            _ => {
                let mut key = f.dest_rel.replace('/', "_");
                // Leave room for both suffixes in a single filesystem component.
                // Keep existing resumable names when they fit.
                if key.len() + ".part.done".len() > 255 {
                    use sha2::{Digest, Sha256};
                    let digest: String = Sha256::digest(f.dest_rel.as_bytes()).iter()
                        .map(|b| format!("{b:02x}")).collect();
                    key = format!("archive-{digest}");
                }
                self.models.join(".download").join(format!("{key}.part"))
            }
        }
    }

    pub(crate) fn cache_base(&self, f: &crate::FileSpec) -> PathBuf {
        if f.extract == crate::Extract::None { self.base(f.dest_rel) } else { self.models.clone() }
    }

    pub(crate) fn checked(&self, rel: &str) -> io::Result<PathBuf> {
        if !(rel.starts_with("models/") || rel.starts_with("tools/")) || !crate::safe_relative(rel) {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, format!("unsafe installation path: {rel}")));
        }
        self.checked_target(rel)
    }

    pub(crate) fn checked_target(&self, rel: &str) -> io::Result<PathBuf> {
        let path = self.target(rel);
        check_below(&self.base(rel), &path)?;
        Ok(path)
    }
}

pub(crate) fn linked(meta: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        meta.file_attributes() & 0x400 != 0
    }
    #[cfg(unix)]
    meta.is_symlink()
}

// The configured root itself may be a junction. Check every child before inspecting its descendants.
pub(crate) fn check_below(root: &Path, path: &Path) -> io::Result<()> {
    let relative = path.strip_prefix(root).map_err(|e| io::Error::new(io::ErrorKind::InvalidInput, e))?;
    let mut current = root.to_owned();
    for part in relative.components() {
        if !matches!(part, std::path::Component::Normal(_)) {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "invalid installation path component"));
        }
        current.push(part);
        let meta = match fs::symlink_metadata(&current) {
            Ok(meta) => meta,
            Err(e) if e.kind() == io::ErrorKind::NotFound => break,
            Err(e) => return Err(e),
        };
        if linked(&meta) {
            // The unpacker creates Unix SONAME aliases to a regular file in this same directory.
            #[cfg(unix)]
            if current == path && path.file_name().and_then(|name| name.to_str()).is_some_and(|name| {
                crate::is_shared_library(name) || name.ends_with(".dylib")
            }) {
                let target = fs::read_link(path)?;
                if target.to_str().is_some_and(|s| crate::safe_relative(s) && !s.contains('/'))
                    && fs::symlink_metadata(path.with_file_name(target))?.is_file()
                {
                    return Ok(());
                }
            }
            return Err(io::Error::new(io::ErrorKind::InvalidInput, format!("unsafe link: {}", current.display())));
        }
        if current != path && !meta.is_dir() {
            return Err(io::Error::new(io::ErrorKind::NotADirectory, current.display().to_string()));
        }
    }
    Ok(())
}

pub(crate) fn existing_directory(path: &Path) -> Option<PathBuf> {
    let absolute = std::path::absolute(path).ok()?;
    for ancestor in absolute.ancestors() {
        match fs::metadata(ancestor) {
            Ok(meta) if meta.is_dir() => return Some(ancestor.to_owned()),
            Ok(_) => return None,
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                if fs::symlink_metadata(ancestor).is_ok() {
                    return None;
                }
            }
            Err(_) => return None,
        }
    }
    None
}

pub(crate) fn different_volumes(a: &Path, b: &Path) -> bool {
    matches!((volume_identity(a), volume_identity(b)), (Some(x), Some(y)) if x != y)
}

#[cfg(unix)]
fn volume_identity(path: &Path) -> Option<u64> {
    use std::os::unix::fs::MetadataExt;
    Some(fs::metadata(existing_directory(path)?).ok()?.dev())
}

#[cfg(windows)]
fn volume_identity(path: &Path) -> Option<PathBuf> {
    use std::ffi::OsString;
    use std::os::windows::ffi::{OsStrExt, OsStringExt};
    use std::path::{Component, Prefix};

    extern "system" {
        fn GetVolumePathNameW(path: *const u16, mount: *mut u16, length: u32) -> i32;
        fn GetVolumeNameForVolumeMountPointW(mount: *const u16, name: *mut u16, length: u32) -> i32;
    }

    let dir = fs::canonicalize(existing_directory(path)?).ok()?;
    let wide: Vec<u16> = dir.as_os_str().encode_wide().chain([0]).collect();
    let mut mount = vec![0u16; 32768];
    if unsafe { GetVolumePathNameW(wide.as_ptr(), mount.as_mut_ptr(), mount.len() as u32) } == 0 {
        return None;
    }
    // Network shares have a UNC root but no local volume GUID.
    if let Some(Component::Prefix(prefix)) = dir.components().next() {
        if matches!(prefix.kind(), Prefix::UNC(..) | Prefix::VerbatimUNC(..)) {
            return Some(PathBuf::from(prefix.as_os_str()));
        }
    }
    let mut name = [0u16; 64];
    if unsafe { GetVolumeNameForVolumeMountPointW(mount.as_ptr(), name.as_mut_ptr(), name.len() as u32) } == 0 {
        return None;
    }
    let len = name.iter().position(|&c| c == 0)?;
    Some(PathBuf::from(OsString::from_wide(&name[..len])))
}

pub(crate) fn download_space_checks(default: &Path, models: &Path, model_need: u64, native_need: u64) -> Vec<(PathBuf, u64)> {
    space_checks_with(default, models, model_need, native_need, volume_identity)
}

#[derive(Default)]
pub(crate) struct Budget {
    models: u64,
    local: u64,
    tools: u64,
}

impl Budget {
    pub(crate) fn add(&mut self, roots: &Roots, base: &Path, bytes: u64) {
        let slot = if base == roots.models {
            &mut self.models
        } else if base == roots.data {
            &mut self.tools
        } else {
            &mut self.local
        };
        *slot = slot.saturating_add(bytes);
    }

    pub(crate) fn check(&self, roots: &Roots) -> Result<(), crate::DlError> {
        let tools = roots.data.join("tools");
        let mut checks = download_space_checks(&tools, &roots.models, self.models, self.tools);
        if self.local != 0 {
            let local = roots.data.join("models");
            let id = volume_identity(&local);
            if let Some((_, need)) = checks.iter_mut().find(|(p, _)| id.is_some() && volume_identity(p) == id) {
                *need = need.saturating_add(self.local);
            } else {
                checks.push((local, self.local));
            }
        }
        for (path, need) in checks {
            crate::ensure_space(&path, need)?;
        }
        Ok(())
    }
}

fn space_checks_with<V: Eq>(
    default: &Path,
    models: &Path,
    model_need: u64,
    native_need: u64,
    volume: impl Fn(&Path) -> Option<V>,
) -> Vec<(PathBuf, u64)> {
    match (model_need, native_need) {
        (0, 0) => vec![],
        (0, _) => vec![(default.to_owned(), native_need)],
        (_, 0) => vec![(models.to_owned(), model_need)],
        _ if default == models || volume(default).is_some_and(|id| Some(id) == volume(models)) => {
            vec![(models.to_owned(), model_need.saturating_add(native_need))]
        }
        _ => vec![(models.to_owned(), model_need), (default.to_owned(), native_need)],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paths_follow_the_loader_not_the_extension() {
        let data = Path::new("profile");
        let models = Path::new("chosen");
        let roots = Roots::new(data, models);
        for rel in [
            "tools/audiocpp/audiocpp_server.exe",
            "models/runtime/ort/lib/onnxruntime.dll",
            "models/higgs-engine/cudart64_13.dll",
            "models/cuda12-runtime/cudart64_12.dll",
        ] {
            assert_eq!(roots.target(rel), data.join(rel));
        }
        for rel in [
            "qwen3-tts/qwen.dll",
            "qwen3-tts/codec.gguf",
            "transcribe-engine/transcribe.dll",
            "drama-engine/drama_engine.dll",
            "models/веса.gguf",
            "runtime-extra/file",
        ] {
            assert_eq!(roots.target(&format!("models/{rel}")), models.join(rel));
        }
    }

    #[test]
    fn long_archive_paths_keep_resume_files_writable_and_distinct() {
        let temp = tempfile::tempdir().unwrap();
        let roots = Roots::new(temp.path(), &temp.path().join("models"));
        let pin = |rel| crate::FileSpec { dest_rel: rel, url: "", sha256: "", size: 1, extract: crate::Extract::Flat };
        let name = |generation: char| {
            let rel = format!("models/.speech-incoming/{}/tools/voxcpm-runner/{}/voxcpm-runner-0.14.0-{}-windows-x64-msvc-cuda13-sm89.zip",
                generation.to_string().repeat(64), "b".repeat(64), "c".repeat(40));
            roots.part(&pin(Box::leak(rel.into_boxed_str())))
        };
        let part = name('a');
        assert_eq!(part, name('a'));
        assert_ne!(part, name('d'));
        assert_eq!(roots.part(&pin("models/foo.zip")), roots.models.join(".download/models_foo.zip.part"));
        std::fs::create_dir_all(part.parent().unwrap()).unwrap();
        let done = crate::with_suffix(&part, ".done");
        assert!(done.file_name().unwrap().len() <= 255);
        std::fs::write(&part, b"data").unwrap();
        std::fs::write(done, b"offsets").unwrap();
    }

    #[test]
    fn receipts_only_name_safe_manifest_paths() {
        let temp = tempfile::tempdir().unwrap();
        let roots = Roots::new(temp.path(), &temp.path().join("модели"));
        for rel in [
            "", "models", "models/", "tools//x", "models/../x", "models/./x", "other/x", "/models/x",
            "C:/models/x", "models/D:x", "tools/x:stream", r"\\server\share\x", "models//server/share",
            r"models/..\x", "models/.download/x", "tools/NUL.txt",
        ] {
            assert!(roots.checked(rel).is_err(), "{rel}");
        }
        assert_eq!(roots.checked("models/голос/音声.bin").unwrap(), roots.models.join("голос/音声.bin"));
        assert!(!roots.models.exists());
    }

    #[test]
    fn download_budget_combines_different_directories_on_the_same_volume() {
        let temp = tempfile::tempdir().unwrap();
        let default = temp.path().join("данные");
        let models = temp.path().join("модели 音声");
        fs::create_dir(&default).unwrap();
        fs::create_dir(&models).unwrap();
        assert_eq!(download_space_checks(&default, &models, 5, 7), [(models.clone(), 12)]);
        let missing = models.join("new/nested");
        assert_eq!(download_space_checks(&default, &missing, 5, 7), [(missing.clone(), 12)]);
        assert!(!missing.exists());
    }

    #[test]
    fn download_budget_distinguishes_unknown_and_separate_volumes() {
        let default = Path::new("default");
        let models = Path::new("models");
        let separate = [(models.to_owned(), 5), (default.to_owned(), 7)];
        assert_eq!(space_checks_with(default, models, 5, 7, |p| Some(p == default)), separate);
        assert_eq!(space_checks_with(default, models, 5, 7, |_| None::<u64>), separate);
        assert_eq!(space_checks_with(default, models, 5, 7, |p| (p == default).then_some(1)), separate);
        assert_eq!(space_checks_with(default, default, 5, 7, |_| None::<u64>), [(default.to_owned(), 12)]);
        assert_eq!(space_checks_with(default, models, u64::MAX, 7, |_| Some(1)), [(models.to_owned(), u64::MAX)]);
        assert!(download_space_checks(default, models, 0, 0).is_empty());
        assert_eq!(space_checks_with(default, models, 5, 0, |_| -> Option<u64> { panic!() }), [(models.to_owned(), 5)]);
        assert_eq!(space_checks_with(default, models, 0, 7, |_| -> Option<u64> { panic!() }), [(default.to_owned(), 7)]);
        assert_eq!(download_space_checks(default, models, 5, 0), [(models.to_owned(), 5)]);
        assert_eq!(download_space_checks(default, models, 0, 7), [(default.to_owned(), 7)]);
    }
}
