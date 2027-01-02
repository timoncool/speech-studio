use super::*;
use sha2::{Digest, Sha256};
use std::io::Seek;

const CURRENT: &str = "models/asr-gguf-parakeet-v3/parakeet-tdt-0.6b-v3-Q8_0.gguf";
const PREVIOUS: &str = "models/asr-gguf-parakeet/parakeet-tdt-0.6b-v3-Q8_0.gguf";

pub(super) fn check_source(roots: &Roots, file: &File, size: u64) -> Result<(), DlError> {
    let path = roots.checked(PREVIOUS)?;
    // Earlier installations shared weights by hard link. Only the new copy must be private.
    if !regular_below(&roots.models, &path)?.is_some_and(|meta| meta.len() == size)
        || opened_identity(file)? != opened_identity(&File::open(&path)?)?
    {
        return Err(invalid(format!("changed model: {}", path.display())));
    }
    Ok(())
}

pub(super) fn candidate(
    roots: &Roots, f: &FileSpec, cancel: &dyn Fn() -> bool, progress: Option<&ProgressCb>,
) -> Result<Option<Source>, DlError> {
    if f.extract != Extract::None || f.dest_rel != CURRENT {
        return Ok(None);
    }
    checkpoint(cancel)?;
    let probe = || -> Result<Option<Source>, DlError> {
        let path = roots.checked(PREVIOUS)?;
        let Some(meta) = regular_below(&roots.models, &path)? else { return Ok(None) };
        if meta.len() != f.size {
            return Err(invalid(format!("unexpected model size: {}", path.display())));
        }
        let mut file = File::open(&path)?;
        check_source(roots, &file, f.size)?;
        if let Some(progress) = progress {
            // Hash and stage from the same read-only handle, never a reopened name.
            let mut hash = Sha256::new();
            let mut buffer = vec![0; 1 << 20];
            let mut read = 0;
            while read < f.size {
                checkpoint(cancel)?;
                let count = (f.size - read).min(buffer.len() as u64) as usize;
                file.read_exact(&mut buffer[..count])?;
                hash.update(&buffer[..count]);
                read += count as u64;
                if read == f.size || read.is_multiple_of(64 << 20) {
                    verify_progress(progress, f, read, f.size);
                }
            }
            if hash.finalize().iter().map(|b| format!("{b:02x}")).collect::<String>() != f.sha256 {
                return Err(invalid(format!("model digest mismatch: {}", path.display())));
            }
            file.rewind()?;
        } else if !matches_digest(roots, PREVIOUS, f.sha256, cancel)? {
            return Ok(None);
        }
        check_source(roots, &file, f.size)?;
        Ok(Some(Source::Neighbor { path, app: "speech".into(), local: Some(file) }))
    };
    let result = probe();
    checkpoint(cancel)?;
    match result {
        Err(e) if e.code != CANCELLED => {
            tracing::warn!("{PREVIOUS} rejected: {e}; checking other sources for {CURRENT}");
            Ok(None)
        }
        other => other,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    const PIN: FileSpec = FileSpec {
        url: "offline:test",
        dest_rel: CURRENT,
        size: 3,
        sha256: "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad",
        extract: Extract::None,
    };

    fn fixture() -> (tempfile::TempDir, Roots) {
        let temp = tempfile::tempdir().unwrap();
        let roots = Roots::new(&temp.path().join("profile"), &temp.path().join("weights"));
        let old = roots.target(PREVIOUS);
        fs::create_dir_all(old.parent().unwrap()).unwrap();
        fs::write(old, b"abc").unwrap();
        (temp, roots)
    }

    fn install(
        roots: &Roots, cancel: &dyn Fn() -> bool, progress: &ProgressCb,
        neighbor: impl Fn(&Path, u64) -> Option<(PathBuf, String)>,
        verify: impl FnOnce() -> Result<(), DlError>,
    ) -> Result<(), DlError> {
        let component = Component {
            id: "eng_setup_v3", name: String::new(), purpose: String::new(),
            requirement: Requirement::Optional, delivery: Delivery::Download, size: PIN.size,
            files: &[PIN], markers: &[Marker { rel: CURRENT, expect: PIN.size }], external_url: None,
        };
        execute(roots, None,
            #[cfg(all(windows, target_arch = "x86_64"))]
            roots.data.as_path(),
            &[component], &["eng_setup_v3".into()], &[], &PackageMirrors::new(),
            cancel, progress, neighbor, || Ok((None, ())), verify, |_| ())
    }

    #[test]
    #[ignore = "requires the installed Parakeet v3 GGUF directory in SPEECH_LEGACY_MODELS"]
    fn eng_setup_v3_installed_model_without_network() {
        let old_root = PathBuf::from(std::env::var_os("SPEECH_LEGACY_MODELS").unwrap());
        let temp = tempfile::tempdir().unwrap();
        let previous = Roots::new(&temp.path().join("read-only"), &old_root);
        let current = Roots::new(&temp.path().join("profile"), &temp.path().join("models"));
        let catalogue = manifest();
        let part = catalogue.iter().find(|c| c.id == "parakeet").unwrap();
        let file = &part.files[0];
        assert!(candidate(&previous, file, &|| false, Some(&|_| {})).unwrap().is_some());
        // Never ask a transaction to write to the owner's library.
        let original = current.target(PREVIOUS);
        fs::create_dir_all(original.parent().unwrap()).unwrap();
        fs::copy(previous.target(PREVIOUS), &original).unwrap();
        fs::hard_link(&original, temp.path().join("shared-gguf")).unwrap();
        fetch_in(&current, #[cfg(all(windows, target_arch = "x86_64"))] current.data.as_path(),
            &catalogue, &["parakeet".into()], &|| false, &|event| assert_ne!(event["from_network"], true),
            |_, _| panic!("local model was not reused"), |_| ()).unwrap();
        assert!(single_link(&current.target(CURRENT)).unwrap());
        for rel in [PREVIOUS, CURRENT] {
            assert!(matches_digest(&current, rel, file.sha256, &|| false).unwrap());
        }
    }

    #[test]
    fn eng_setup_v3_separate_models_root_without_neighbors() {
        let (_temp, roots) = fixture();
        assert_eq!(admission_space(&roots, &PIN, &mut storage::Budget::default()).unwrap(), (3, 3));
        install(&roots, &|| false, &|_| {}, |_, _| panic!("unexpected neighbor"), || Ok(())).unwrap();
        let current = roots.target(CURRENT);
        assert_eq!(fs::read(&current).unwrap(), b"abc");
        assert!(single_link(&current).unwrap());
        fs::write(current, b"new").unwrap();
        assert_eq!(fs::read(roots.target(PREVIOUS)).unwrap(), b"abc");
        assert!(!roots.data.join(CURRENT).exists());
    }

    #[test]
    fn eng_setup_v3_existing_hardlinks_are_read_only_sources() {
        let (temp, roots) = fixture();
        let old = roots.target(PREVIOUS);
        let alias = temp.path().join("shared-weights");
        fs::hard_link(&old, &alias).unwrap();
        assert_eq!(admission_space(&roots, &PIN, &mut storage::Budget::default()).unwrap(), (3, 3));
        install(&roots, &|| false, &|event| {
            assert_ne!(event["from_network"], true);
        }, |_, _| panic!("unexpected neighbor"), || Ok(())).unwrap();
        let current = roots.target(CURRENT);
        assert_eq!(fs::read(&current).unwrap(), b"abc");
        assert!(single_link(&current).unwrap());
        fs::write(current, b"new").unwrap();
        assert_eq!(fs::read(&old).unwrap(), b"abc");
        assert_eq!(fs::read(alias).unwrap(), b"abc");
        assert!(!single_link(&old).unwrap());
    }

    #[test]
    fn eng_setup_v3_only_configured_root_and_exact_destination() {
        let (_temp, roots) = fixture();
        let wrong_root = roots.data.join(PREVIOUS);
        fs::create_dir_all(wrong_root.parent().unwrap()).unwrap();
        fs::rename(roots.target(PREVIOUS), &wrong_root).unwrap();
        assert_eq!(admission_space(&roots, &PIN, &mut storage::Budget::default()).unwrap(), (0, 3));
        assert!(candidate(&roots, &PIN, &|| false, Some(&|_| panic!("wrong root"))).unwrap().is_none());
        fs::rename(wrong_root, roots.target(PREVIOUS)).unwrap();
        let other = FileSpec { dest_rel: "models/other/parakeet-tdt-0.6b-v3-Q8_0.gguf", ..PIN };
        assert!(candidate(&roots, &other, &|| false, Some(&|_| panic!("wrong pin"))).unwrap().is_none());
    }

    #[test]
    fn eng_setup_v3_wrong_digest_uses_neighbor() {
        let (_temp, roots) = fixture();
        fs::write(roots.target(PREVIOUS), b"bad").unwrap();
        let neighbor = roots.models.join("neighbor");
        fs::write(&neighbor, b"abc").unwrap();
        let called = Cell::new(false);
        install(&roots, &|| false, &|_| {}, |_, _| {
            called.set(true);
            Some((neighbor.clone(), "dub".into()))
        }, || Ok(())).unwrap();
        assert!(called.get());
        assert_eq!(fs::read(roots.target(CURRENT)).unwrap(), b"abc");
        assert_eq!(fs::read(roots.target(PREVIOUS)).unwrap(), b"bad");
    }

    #[test]
    fn eng_setup_v3_cancel_during_verification() {
        let (temp, roots) = fixture();
        let alias = temp.path().join("alias");
        fs::hard_link(roots.target(PREVIOUS), &alias).unwrap();
        let stop = Cell::new(false);
        let result = install(&roots, &|| stop.get(), &|event| {
            if event["phase"] == "verify" { stop.set(true); }
        }, |_, _| panic!("unexpected neighbor"), || Ok(()));
        assert_eq!(result.unwrap_err().code, CANCELLED);
        assert!(!roots.target(CURRENT).exists());
        assert_eq!(fs::read(roots.target(PREVIOUS)).unwrap(), b"abc");
        assert_eq!(fs::read(alias).unwrap(), b"abc");
    }

    #[test]
    fn eng_setup_v3_rechecks_staged_bytes() {
        let (_temp, roots) = fixture();
        let old = roots.target(PREVIOUS);
        let result = install(&roots, &|| false, &|event| {
            if event["phase"] == "verify" {
                fs::write(&old, b"bad").unwrap();
            }
        }, |_, _| panic!("unexpected neighbor"), || Ok(()));
        assert_eq!(result.unwrap_err().code, "hash_mismatch");
        assert!(!roots.target(CURRENT).exists());
        assert_eq!(fs::read(old).unwrap(), b"bad");
    }

    #[test]
    fn eng_setup_v3_rejects_hardlink_swap() {
        let (temp, roots) = fixture();
        let old = roots.target(PREVIOUS);
        let alias = temp.path().join("alias");
        fs::hard_link(&old, &alias).unwrap();
        let foreign = roots.models.join("foreign");
        fs::write(&foreign, b"abc").unwrap();
        let swapped = Cell::new(false);
        let source = candidate(&roots, &PIN, &|| false, Some(&|_| {
            fs::rename(&old, roots.models.join("saved")).unwrap();
            fs::hard_link(&foreign, &old).unwrap();
            swapped.set(true);
        })).unwrap();
        assert!(swapped.get());
        assert!(source.is_none());
        assert_eq!(fs::read(alias).unwrap(), b"abc");
        assert_eq!(fs::read(old).unwrap(), b"abc");
        assert_eq!(fs::read(foreign).unwrap(), b"abc");
        assert_eq!(fs::read(roots.models.join("saved")).unwrap(), b"abc");
    }

    #[cfg(unix)]
    #[test]
    fn eng_setup_v3_rejects_linked_directory() {
        let (_temp, roots) = fixture();
        let old = roots.target(PREVIOUS);
        let dir = old.parent().unwrap();
        let outside = roots.models.with_file_name("outside");
        fs::rename(dir, &outside).unwrap();
        std::os::unix::fs::symlink(outside, dir).unwrap();
        assert!(candidate(&roots, &PIN, &|| false, Some(&|_| panic!("followed link"))).unwrap().is_none());
    }

    #[test]
    fn eng_setup_v3_rejects_shared_publication() {
        let (temp, roots) = fixture();
        let current = roots.target(CURRENT);
        let result = install(&roots, &|| false, &|_| {}, |_, _| panic!("unexpected neighbor"), || {
            fs::hard_link(&current, temp.path().join("alias"))?;
            Ok(())
        });
        assert_eq!(result.unwrap_err().detail, "shared migrated model");
        assert!(!current.exists());
        assert_eq!(fs::read(roots.target(PREVIOUS)).unwrap(), b"abc");
    }

    #[test]
    fn eng_setup_v3_rollback_preserves_both_files() {
        let (temp, roots) = fixture();
        let alias = temp.path().join("alias");
        fs::hard_link(roots.target(PREVIOUS), &alias).unwrap();
        let current = roots.target(CURRENT);
        fs::create_dir_all(current.parent().unwrap()).unwrap();
        fs::write(&current, b"old").unwrap();
        let result = install(&roots, &|| false, &|_| {}, |_, _| panic!("unexpected neighbor"), || {
            assert_eq!(fs::read(&current).unwrap(), b"abc");
            Err(invalid("reject publication"))
        });
        assert_eq!(result.unwrap_err().detail, "reject publication");
        assert_eq!(fs::read(current).unwrap(), b"old");
        assert_eq!(fs::read(roots.target(PREVIOUS)).unwrap(), b"abc");
        assert_eq!(fs::read(alias).unwrap(), b"abc");
    }
}
