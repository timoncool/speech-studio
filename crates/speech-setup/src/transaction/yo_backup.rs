use super::*;

const DICTIONARY: &str = "ruaccent/dictionary/yo_words.json.gz";
const BACKUPS: &str = "ruaccent-backups";

pub(super) fn is_dictionary(roots: &Roots, target: &Target) -> bool {
    target.area == roots.areas.len() - 1 && target.rel == DICTIONARY
}

pub(super) fn file_spec() -> io::Result<&'static crate::FileSpec> {
    crate::manifest()
        .into_iter()
        .find(|component| component.id == "ruaccent")
        .and_then(|component| component.files.iter().find(|file| {
            file.dest_rel.strip_prefix("models/") == Some(DICTIONARY)
        }))
        .ok_or_else(|| invalid("missing RUAccent yo_words.json.gz pin"))
}

pub(super) fn preserve(
    tx: &mut Transaction,
    dest: &Target,
    previous: &State,
    replacement: &State,
    spec: &crate::FileSpec,
) -> io::Result<()> {
    let (State::File { digest, .. }, State::File { digest: new, .. }) = (previous, replacement) else {
        return Err(invalid("unsafe yo_words.json.gz link"));
    };
    let hash: String = digest.iter().map(|byte| format!("{byte:02x}")).collect();
    if digest == new || hash == spec.sha256 {
        return Ok(());
    }

    let backup = Target {
        area: dest.area,
        rel: format!("{BACKUPS}/yo_words.{}.json.gz", tx.journal.id),
    };
    let path = tx.roots.active(&backup, false)?;
    let staged = tx.stage_path(&path)?;
    if tx.previous[&backup].is_some() {
        return Err(Error::new(ErrorKind::AlreadyExists, format!("occupied backup: {}", path.display())));
    }
    let source = tx.roots.active(dest, false)?;
    unchanged(&source, &Some(previous.clone()))?;
    let mut output = File::create_new(&staged)?;
    io::copy(&mut File::open(source)?, &mut output)?;
    drop(output);
    tx.replace(&path, &staged)?;
    let saved = &tx.journal.changes.last().unwrap().new;
    if !matches!(saved, Some(State::File { digest: saved, .. }) if saved == digest) {
        return Err(invalid("yo_words.json.gz changed during backup"));
    }
    Ok(())
}

pub(super) fn verify(tx: &Transaction) -> io::Result<()> {
    for (i, change) in tx.journal.changes.iter().enumerate() {
        if is_dictionary(&tx.roots, &change.target) && change.new.is_some() && change.old.is_some() {
            // A writer may have swapped the original between unchanged() and the rename.
            let work = tx.roots.workspace(change.target.area, &tx.journal.id, false)?;
            unchanged(&work.join(format!("old-{i}")), &change.old)?;
            if let Some(backup) = tx.journal.changes[..i].last() {
                if backup.target.area == change.target.area
                    && backup.target.rel == format!("{BACKUPS}/yo_words.{}.json.gz", tx.journal.id)
                {
                    unchanged(&tx.roots.active(&backup.target, false)?, &backup.new)?;
                }
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn replace(tx: &mut Transaction, path: &Path, bytes: &[u8]) -> io::Result<()> {
        let staged = tx.stage_path(path)?;
        fs::write(&staged, bytes)?;
        tx.replace(path, &staged)
    }

    #[test]
    fn reinstall_keeps_each_edit_separate_from_user_dictionary() {
        let tmp = tempfile::tempdir().unwrap();
        let data = tmp.path().join("profile");
        let models = tmp.path().join("library");
        let path = models.join(DICTIONARY);
        let user = models.join("ruaccent/user/yo_words.json.gz");
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::create_dir_all(user.parent().unwrap()).unwrap();
        fs::write(&user, b"user").unwrap();
        for edit in [b"edit1", b"edit2"] {
            fs::write(&path, edit).unwrap();
            let mut tx = Transaction::begin(&data, &models).unwrap();
            replace(&mut tx, &path, b"stock").unwrap();
            tx.commit(&|| false, || Ok(())).unwrap();
            assert_eq!(fs::read(&path).unwrap(), b"stock");
            assert_eq!(fs::read(&user).unwrap(), b"user");
        }
        let mut copies: Vec<_> = fs::read_dir(models.join(BACKUPS)).unwrap()
            .map(|entry| fs::read(entry.unwrap().path()).unwrap())
            .collect();
        copies.sort();
        assert_eq!(copies, [b"edit1".to_vec(), b"edit2".to_vec()]);
    }

    #[test]
    fn skip_missing_identical_stock_and_unrelated_targets() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let models = root.join("models");
        let path = models.join(DICTIONARY);
        for _ in 0..2 {
            let mut tx = Transaction::begin(root, &models).unwrap();
            replace(&mut tx, &path, b"abc").unwrap();
            tx.commit(&|| false, || Ok(())).unwrap();
        }
        let mut tx = Transaction::begin(root, &models).unwrap();
        let dest = tx.roots.target(&path).unwrap();
        let spec = crate::FileSpec {
            sha256: "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad",
            size: 3,
            ..file_spec().unwrap().clone()
        };
        let previous = snapshot(&path, false).unwrap().unwrap();
        for other in [root.join("tools").join(DICTIONARY), models.join("other/yo_words.json.gz")] {
            fs::create_dir_all(other.parent().unwrap()).unwrap();
            fs::write(&other, b"original").unwrap();
            replace(&mut tx, &other, b"new").unwrap();
            let new = snapshot(&other, false).unwrap().unwrap();
            preserve(&mut tx, &dest, &previous, &new, &spec).unwrap();
        }
        assert_eq!(tx.journal.changes.len(), 2);
        tx.commit(&|| false, || Ok(())).unwrap();
        assert!(!models.join(BACKUPS).exists());
        assert!(!root.join("tools").join(BACKUPS).exists());
    }

    #[test]
    fn occupied_backup_and_unsafe_directory_stop_replacement() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let models = root.join("models");
        let path = models.join(DICTIONARY);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, b"edit").unwrap();
        let backups = models.join(BACKUPS);
        fs::write(&backups, b"blocked").unwrap();
        {
            let mut tx = Transaction::begin(root, &models).unwrap();
            assert!(replace(&mut tx, &path, b"new").is_err());
        }
        fs::remove_file(&backups).unwrap();
        fs::create_dir(&backups).unwrap();
        let mut tx = Transaction::begin(root, &models).unwrap();
        let occupied = backups.join(format!("yo_words.{}.json.gz", tx.journal.id));
        fs::write(&occupied, b"older").unwrap();
        assert_eq!(replace(&mut tx, &path, b"new").unwrap_err().kind(), ErrorKind::AlreadyExists);
        drop(tx);
        assert_eq!(fs::read(occupied).unwrap(), b"older");
        assert_eq!(fs::read(path).unwrap(), b"edit");
    }

    #[test]
    fn cancellation_verification_failure_and_concurrent_edit_roll_back() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let models = root.join("models");
        let path = models.join(DICTIONARY);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, b"edit").unwrap();
        let backups = models.join(BACKUPS);
        for case in ["cancel", "verify", "race"] {
            let mut tx = Transaction::begin(root, &models).unwrap();
            replace(&mut tx, &path, b"new").unwrap();
            if case == "race" {
                fs::write(&path, b"later").unwrap();
            }
            let error = tx.commit(
                &|| case == "cancel" && backups.is_dir(),
                || Err(invalid("failed verification")),
            ).unwrap_err();
            if case == "cancel" {
                assert_eq!(error.kind(), ErrorKind::Interrupted);
            } else if case == "verify" {
                assert_eq!(error.to_string(), "failed verification");
            }
            let expected = if case == "race" { "later" } else { "edit" };
            assert_eq!(fs::read(&path).unwrap(), expected.as_bytes());
            assert_eq!(fs::read_dir(&backups).unwrap().count(), 0);
        }
    }

    #[cfg(unix)]
    #[test]
    fn refuses_dictionary_and_backup_links() {
        use std::os::unix::fs::symlink;
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let models = root.join("models");
        let path = models.join(DICTIONARY);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        symlink("sibling", &path).unwrap();
        {
            let mut tx = Transaction::begin(root, &models).unwrap();
            assert!(replace(&mut tx, &path, b"new").is_err());
        }
        fs::remove_file(&path).unwrap();
        fs::write(&path, b"edit").unwrap();
        symlink(root, models.join(BACKUPS)).unwrap();
        let mut tx = Transaction::begin(root, &models).unwrap();
        assert!(replace(&mut tx, &path, b"new").is_err());
        assert_eq!(fs::read(path).unwrap(), b"edit");
    }
}
