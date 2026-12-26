//! Read-only component availability; no active selection or engine construction.

use super::*;
use storage::Roots;

#[path = "storage.rs"]
pub(crate) mod storage;

/// Archive records must name the pinned hash and contain files of the recorded sizes.
pub(super) fn archive_installed(repo_root: &Path, f: &FileSpec) -> bool {
    archive_installed_in(&Roots::resolve(repo_root), f)
}

fn selected_record(roots: &Roots, f: &FileSpec) -> Option<ArchiveRecord> {
    let path = record_path(&roots.data, f);
    if path != with_suffix(&roots.target(f.dest_rel), ".json") || storage::check_below(&roots.base(f.dest_rel), &path).is_err() {
        return None;
    }
    read_record(&roots.data, f)
}

pub(crate) fn archive_installed_in(roots: &Roots, f: &FileSpec) -> bool {
    let Some(record) = selected_record(roots, f) else { return false };
    let Some(dir) = Path::new(f.dest_rel).parent() else { return false };
    record.sha256 == f.sha256 && !record.files.is_empty() && record.files.iter().all(|file| {
        Path::new(&file.path).starts_with(dir)
            && roots.checked(&file.path).is_ok_and(|path| file_ok(&path, file.size))
    })
}

/// A program in one file (engine, CLI): builds with other flags can match in size, only sha256 tells them apart.
pub(super) fn is_program(f: &FileSpec) -> bool {
    f.extract == Extract::None && (f.dest_rel.starts_with("tools/") || [".dll", ".so", ".dylib", ".exe"].iter().any(|ext| f.dest_rel.ends_with(ext)))
}

/// A program counts when it has the pinned size and its record names the pinned sha256. A file without a record
/// (laid down before records or taken from a neighbouring program) is hashed once and the record keeps its real
/// sha256, so a foreign build stays not installed and is not hashed again.
fn program_installed(roots: &Roots, f: &FileSpec, dest: PathBuf) -> bool {
    if !file_ok(&dest, f.size) {
        return false;
    }
    if let Some(r) = selected_record(roots, f) {
        return r.sha256 == f.sha256 && matches!(r.files.as_slice(), [file] if file.path == f.dest_rel && file.size == f.size);
    }
    match sha256_file(&dest, &|| false) {
        Ok(Some(h)) => {
            if h != f.sha256 {
                tracing::warn!("{} is not the pinned build (sha256 {h}, pinned {}); it counts as not installed", f.dest_rel, f.sha256);
            }
            // Only the original local layout permits populating the hash cache during a status read.
            let record = record_path(&roots.data, f);
            if dest != roots.data.join(f.dest_rel)
                || storage::check_below(&roots.data, &record).is_err()
                || !std::fs::symlink_metadata(with_suffix(&record, ".tmp")).is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound)
            {
                return h == f.sha256;
            }
            if let Err(e) = write_record_of(&roots.data, f, &h, &[dest]) {
                tracing::error!("[ERROR] the install record of {}: {e}", f.dest_rel);
                return false;
            }
            h == f.sha256
        }
        Ok(None) => false,
        Err(e) => {
            tracing::error!("[ERROR] {}: {e}", f.dest_rel);
            false
        }
    }
}

pub(super) fn file_installed(repo_root: &Path, f: &FileSpec) -> bool {
    file_installed_in(&Roots::resolve(repo_root), f)
}

pub(crate) fn file_installed_in(roots: &Roots, f: &FileSpec) -> bool {
    match f.extract {
        Extract::None => {
            let Ok(dest) = roots.checked_target(f.dest_rel) else { return false };
            if is_program(f) {
                program_installed(roots, f, dest)
            } else {
                file_ok(&dest, f.size)
            }
        }
        _ => archive_installed_in(roots, f),
    }
}

/// Статус компонента на диске.
pub fn component_status(repo_root: &Path, c: &Component) -> ComponentStatus {
    let system = if FOUND_IN_SYSTEM_DIR.contains(&c.id) { system_dir() } else { None };
    status_with_system_dir(repo_root, c, system.as_deref())
}

/// `system` — системный каталог, где засчитываются маркеры компонентов FOUND_IN_SYSTEM_DIR.
pub(super) fn status_with_system_dir(repo_root: &Path, c: &Component, system: Option<&Path>) -> ComponentStatus {
    status_in(&Roots::resolve(repo_root), c, system)
}

pub(crate) fn status_in(roots: &Roots, c: &Component, system: Option<&Path>) -> ComponentStatus {
    let mut missing: Vec<String> = Vec::new();
    let mut bytes_on_disk = 0u64;
    let mut space_needed = 0u64;
    for f in c.files {
        if file_installed_in(roots, f) {
            bytes_on_disk += f.size;
        } else {
            missing.push(f.dest_rel.to_string());
            let part = part_path(&roots.data, f);
            let base = roots.base(f.dest_rel);
            if (f.extract != Extract::None || part.parent() == roots.target(f.dest_rel).parent())
                && storage::check_below(&base, &part).is_ok()
                && storage::check_below(&base, &done_manifest_path(&part)).is_ok()
            {
                bytes_on_disk += resumed_bytes(&part, f.size);
                space_needed = space_needed.saturating_add(file_space_needed(&roots.data, f));
            } else {
                // No credit for partial downloads outside this profile.
                space_needed = space_needed.saturating_add(f.size);
            }
        }
    }
    let mut from_system = false;
    if c.delivery == Delivery::Bundled {
        bytes_on_disk = 0;
    }
    for m in c.markers {
        let path = roots.checked_target(m.rel);
        if c.delivery == Delivery::Bundled {
            if let Ok(path) = &path {
                bytes_on_disk += file_len(path);
            }
        }
        if path.is_ok_and(|path| file_ok(&path, m.expect)) || missing.iter().any(|x| x == m.rel) {
            continue;
        }
        if system.is_some_and(|dir| in_system_dir(dir, m)) {
            from_system = true;
        } else {
            missing.push(m.rel.to_string());
        }
    }
    let (installed, detail) = match c.delivery {
        Delivery::External => {
            let gpu = speech_sys::hw::gpu_report();
            (gpu.cuda13_ok, gpu.summary())
        }
        _ if c.id == "ffmpeg" && !missing.is_empty() && ffmpeg_on_path() => {
            // ffmpeg из PATH годится пайплайну (Command::new("ffmpeg") его найдёт) — закачку не навязываем.
            missing.clear();
            space_needed = 0;
            (true, Some("PATH".to_string()))
        }
        _ => (missing.is_empty(), from_system.then(|| "system".to_string())),
    };
    ComponentStatus {
        id: c.id.to_string(),
        name: c.name.to_string(),
        purpose: c.purpose.to_string(),
        requirement: c.requirement,
        delivery: c.delivery,
        size: c.size,
        installed,
        bytes_on_disk,
        space_needed,
        missing,
        detail,
        external_url: c.external_url.map(|s| s.to_string()),
        vram: vram_estimate(c.id),
        fits_vram: None,
        taken_from: lock(taken()).get(c.id).cloned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    const WEIGHTS: FileSpec = FileSpec {
        url: "",
        dest_rel: "models/qwen3-tts/веса.gguf",
        size: 3,
        sha256: "",
        extract: Extract::None,
    };
    const PROGRAM: FileSpec = FileSpec {
        url: "",
        dest_rel: "tools/test/engine.exe",
        size: 3,
        sha256: "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad",
        extract: Extract::None,
    };
    const LIBRARY: Marker = Marker { rel: "models/qwen3-tts/qwen.dll", expect: 4 };

    fn component() -> Component {
        Component {
            id: "test-model",
            name: String::new(),
            purpose: String::new(),
            requirement: Requirement::Required,
            delivery: Delivery::Download,
            size: WEIGHTS.size + PROGRAM.size,
            files: &[WEIGHTS, PROGRAM],
            markers: &[LIBRARY],
            external_url: None,
        }
    }

    #[test]
    fn profiles_share_tools_but_not_weights_or_markers() {
        let temp = tempfile::tempdir().unwrap();
        let data = temp.path().join("studio");
        let local = Roots::new(&data, &data.join("models"));
        let selected = Roots::new(&data, &temp.path().join("голос 音声"));
        let c = component();
        fs::create_dir_all(data.join("tools/test")).unwrap();
        fs::write(data.join(PROGRAM.dest_rel), b"abc").unwrap();
        fs::create_dir_all(data.join("models/qwen3-tts")).unwrap();
        fs::write(data.join(WEIGHTS.dest_rel), b"old").unwrap();
        fs::write(data.join(LIBRARY.rel), b"abcd").unwrap();
        assert!(status_in(&local, &c, None).installed);

        let absent = status_in(&selected, &c, None);
        assert_eq!(absent.missing, [WEIGHTS.dest_rel, LIBRARY.rel]);
        assert_eq!(absent.bytes_on_disk, PROGRAM.size);
        assert!(!selected.models.exists());

        let dir = selected.models.join("qwen3-tts");
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("веса.gguf"), b"x").unwrap();
        fs::write(dir.join("qwen.dll"), b"bad").unwrap();
        assert_eq!(status_in(&selected, &c, None).missing, [WEIGHTS.dest_rel, LIBRARY.rel]);
        fs::write(dir.join("веса.gguf"), b"new").unwrap();
        fs::write(data.join(WEIGHTS.dest_rel), b"bad size").unwrap();
        let partial = status_in(&selected, &c, None);
        assert_eq!(partial.missing, [LIBRARY.rel]);
        assert_eq!(partial.bytes_on_disk, c.size);
        fs::write(dir.join("qwen.dll"), b"good").unwrap();
        assert!(status_in(&selected, &c, None).installed);
        assert_eq!(status_in(&local, &c, None).missing, [WEIGHTS.dest_rel]);

        let bundled = Component { delivery: Delivery::Bundled, files: &[], ..c };
        fs::write(data.join(LIBRARY.rel), b"x").unwrap();
        assert_eq!(status_in(&selected, &bundled, None).bytes_on_disk, 4);
        assert_eq!(status_in(&local, &bundled, None).bytes_on_disk, 1);
    }

    #[test]
    fn checking_an_external_program_neither_trusts_local_records_nor_writes_any() {
        let temp = tempfile::tempdir().unwrap();
        let roots = Roots::new(temp.path(), &temp.path().join("chosen"));
        let program = FileSpec { dest_rel: "models/qwen3-tts/qwen.dll", ..PROGRAM };
        fs::create_dir_all(roots.data.join("models/qwen3-tts")).unwrap();
        fs::create_dir_all(roots.models.join("qwen3-tts")).unwrap();
        let local = roots.data.join(program.dest_rel);
        fs::write(&local, b"abc").unwrap();
        write_record(&roots.data, &program, &[local]).unwrap();
        let external = roots.models.join("qwen3-tts/qwen.dll");
        fs::write(&external, b"bad").unwrap();
        assert!(!file_installed_in(&roots, &program));
        fs::write(&external, b"abc").unwrap();
        assert!(file_installed_in(&roots, &program));
        assert_eq!(fs::read_dir(external.parent().unwrap()).unwrap().count(), 1);
    }

    #[test]
    fn an_archive_cannot_count_a_file_outside_its_directory() {
        let temp = tempfile::tempdir().unwrap();
        let roots = Roots::new(temp.path(), &temp.path().join("models"));
        let archive = FileSpec { dest_rel: "tools/test/_engine.zip", extract: Extract::Flat, ..PROGRAM };
        fs::create_dir_all(roots.data.join("tools/test")).unwrap();
        let other = roots.data.join("tools/other.dll");
        fs::write(&other, b"abc").unwrap();
        write_record(&roots.data, &archive, &[roots.data.join("tools/test/../other.dll")]).unwrap();
        assert!(!archive_installed_in(&roots, &archive));
        write_record(&roots.data, &archive, &[other]).unwrap();
        assert!(!archive_installed_in(&roots, &archive));
    }

    fn directory_link(target: &Path, link: &Path) {
        #[cfg(unix)]
        std::os::unix::fs::symlink(target, link).unwrap();
        #[cfg(windows)]
        {
            let result = std::process::Command::new("cmd.exe")
                .args(["/D", "/C", "mklink", "/J"])
                .arg(link)
                .arg(target)
                .output()
                .unwrap();
            assert!(result.status.success(), "{result:?}");
        }
    }

    #[test]
    fn a_moved_models_root_is_allowed_but_nested_links_are_not() {
        let temp = tempfile::tempdir().unwrap();
        let roots = Roots::new(temp.path(), &temp.path().join("models"));
        let real = temp.path().join("moved models");
        fs::create_dir_all(real.join("qwen3-tts")).unwrap();
        fs::write(real.join("qwen3-tts/веса.gguf"), b"abc").unwrap();
        directory_link(&real, &roots.models);
        assert!(file_installed_in(&roots, &WEIGHTS));
        assert_eq!(storage::download_space_checks(&real, &roots.models, 5, 7), [(roots.models.clone(), 12)]);

        let outside = temp.path().join("outside");
        fs::rename(real.join("qwen3-tts"), &outside).unwrap();
        directory_link(&outside, &real.join("qwen3-tts"));
        assert!(roots.checked(WEIGHTS.dest_rel).is_err());
        assert!(!file_installed_in(&roots, &WEIGHTS));
        assert_eq!(fs::read(outside.join("веса.gguf")).unwrap(), b"abc");
    }
}
