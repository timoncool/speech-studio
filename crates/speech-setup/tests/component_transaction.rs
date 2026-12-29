use speech_setup::{manifest, FileSpec};
#[path = "../src/transaction.rs"]
mod transaction;

use std::fs;
use std::io::{self, ErrorKind};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

use transaction::{recover, Transaction};

const BEFORE: [Option<&str>; 5] = [Some("old engine"), Some("old model"), None, Some("obsolete"), Some("old receipt")];
const AFTER: [Option<&str>; 5] = [Some("engine"), Some("model"), Some("new"), None, Some("receipt")];

struct Installation {
    data: PathBuf,
    models: PathBuf,
    files: [PathBuf; 5],
}

impl Installation {
    fn at(root: &Path) -> Self {
        let data = root.join("Студия");
        let models = root.join("веса 音声");
        let files = [
            data.join("tools/bin/engine.exe"),
            models.join("модель/веса.bin"),
            models.join("модель/new.bin"),
            data.join("tools/bin/obsolete.dll"),
            data.join("models/.installed/engine.json"),
        ];
        Self { data, models, files }
    }

    fn initialize(root: &Path) -> Self {
        let setup = Self::at(root);
        for (path, bytes) in setup.files.iter().zip(BEFORE) {
            if let Some(bytes) = bytes {
                fs::create_dir_all(path.parent().unwrap()).unwrap();
                fs::write(path, bytes).unwrap();
            }
        }
        setup
    }

    fn check(&self, expected: [Option<&str>; 5]) {
        for (path, bytes) in self.files.iter().zip(expected) {
            match bytes {
                Some(bytes) => assert_eq!(fs::read(path).unwrap(), bytes.as_bytes(), "{}", path.display()),
                None => assert_eq!(fs::symlink_metadata(path).unwrap_err().kind(), ErrorKind::NotFound),
            }
        }
    }

    fn begin(&self) -> Transaction {
        Transaction::begin(&self.data, &self.models).unwrap()
    }

    fn prepare(&self) -> Transaction {
        let mut tx = self.begin();
        for (path, bytes) in self.files.iter().zip(AFTER) {
            match bytes {
                Some(bytes) => replace(&mut tx, path, bytes),
                None => tx.retire(path).unwrap(),
            }
        }
        self.check(BEFORE);
        tx
    }

    fn reopen(&self, expected: [Option<&str>; 5]) {
        recover(&self.data, &self.models).unwrap();
        drop(self.begin());
        self.check(expected);
        let entries = |path: PathBuf| fs::read_dir(path).unwrap().map(|entry| entry.unwrap().file_name()).collect::<Vec<_>>();
        assert_eq!(entries(self.data.join(".speech-txn")), ["writer.lock"]);
        for dir in [self.data.join("models"), self.data.join("tools"), self.models.clone()] {
            assert_eq!(entries(dir.join(".speech-txn")), ["writer.lock"]);
        }
    }
}

fn replace(tx: &mut Transaction, target: &Path, bytes: &str) {
    let staged = tx.stage_path(target).unwrap();
    assert!(!staged.try_exists().unwrap());
    fs::write(&staged, bytes).unwrap();
    tx.replace(target, &staged).unwrap();
}

#[test]
fn commit_publishes_the_whole_set_without_writing_through_hard_links() {
    let dir = tempfile::tempdir().unwrap();
    let setup = Installation::initialize(dir.path());
    let neighbor = dir.path().join("other.exe");
    fs::hard_link(&setup.files[0], &neighbor).unwrap();
    setup.prepare().commit(&|| false, || {
        setup.check(AFTER);
        Ok(())
    }).unwrap();
    setup.reopen(AFTER);
    assert_eq!(fs::read(neighbor).unwrap(), b"old engine");
}

#[test]
fn verification_failure_unwind_and_cancellation_restore_the_entire_set() {
    let dir = tempfile::tempdir().unwrap();
    let setup = Installation::initialize(dir.path());
    let error = setup.prepare().commit(&|| false, || {
        setup.check(AFTER);
        Err(io::Error::other("bad final receipt"))
    }).unwrap_err();
    assert!(error.to_string().contains("bad final receipt"));
    setup.reopen(BEFORE);

    let panic = std::panic::catch_unwind(|| {
        setup.prepare().commit(&|| false, || panic!("verification panic")).unwrap();
    });
    assert!(panic.is_err());
    setup.reopen(BEFORE);

    for cancel_at in [None, Some(0), Some(4)] {
        let error = setup.prepare().commit(
            &|| match cancel_at {
                None => true,
                Some(i) => fs::read_to_string(&setup.files[i]).unwrap() == AFTER[i].unwrap(),
            },
            || panic!("cancelled before verification"),
        ).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::Interrupted);
        setup.reopen(BEFORE);
    }
    let verified = std::cell::Cell::new(false);
    let error = setup.prepare().commit(&|| verified.get(), || {
        verified.set(true);
        Ok(())
    }).unwrap_err();
    assert_eq!(error.kind(), ErrorKind::Interrupted);
    setup.reopen(BEFORE);
}

#[test]
fn changed_last_receipt_or_second_target_is_not_overwritten() {
    let dir = tempfile::tempdir().unwrap();
    let setup = Installation::initialize(dir.path());
    let tx = setup.prepare();
    fs::write(&setup.files[4], "replacement").unwrap();
    let err = tx.commit(&|| false, || panic!("must not verify")).unwrap_err();
    assert!(err.to_string().contains("engine.json"));
    let mut expected = BEFORE;
    expected[4] = Some("replacement");
    setup.reopen(expected);

    fs::write(&setup.files[4], BEFORE[4].unwrap()).unwrap();
    let tx = setup.prepare();
    let changed = std::cell::Cell::new(false);
    tx.commit(&|| {
        if fs::read(&setup.files[0]).unwrap() == b"engine" && !changed.replace(true) {
            fs::write(&setup.files[1], "new model").unwrap();
        }
        false
    }, || panic!("must not verify")).unwrap_err();
    assert!(changed.get());
    expected = BEFORE;
    expected[1] = Some("new model");
    setup.reopen(expected);
}

#[test]
fn preparation_remembers_the_original_and_rejects_tampered_staging() {
    let dir = tempfile::tempdir().unwrap();
    let setup = Installation::initialize(dir.path());
    let path = &setup.files[0];
    let mut tx = setup.begin();
    let staged = tx.stage_path(path).unwrap();
    fs::write(path, "new engine").unwrap();
    fs::write(&staged, "replacement").unwrap();
    tx.replace(path, &staged).unwrap();
    tx.commit(&|| false, || panic!("must not verify")).unwrap_err();
    assert_eq!(fs::read(path).unwrap(), b"new engine");
    fs::write(path, "old engine").unwrap();

    let mut tx = setup.begin();
    replace(&mut tx, path, "engine");
    let receipt = &setup.files[4];
    let staged = tx.stage_path(receipt).unwrap();
    fs::write(&staged, "valid").unwrap();
    tx.replace(receipt, &staged).unwrap();
    fs::write(&staged, "wrong").unwrap();
    tx.commit(&|| false, || panic!("must not verify")).unwrap_err();
    setup.check(BEFORE);
}

#[test]
fn failed_restore_keeps_backup_and_journal_for_retry() {
    let dir = tempfile::tempdir().unwrap();
    let setup = Installation::initialize(dir.path());
    let error = setup.prepare().commit(&|| false, || {
        fs::write(&setup.files[3], "foreign")?;
        Err(io::Error::other("verification rejected"))
    }).unwrap_err();
    assert!(error.to_string().contains("verification rejected; recovery failed"));
    assert!(setup.data.join(".speech-txn/journal.json").is_file());
    assert_eq!(fs::read(&setup.files[3]).unwrap(), b"foreign");
    fs::remove_file(&setup.files[3]).unwrap();
    drop(setup.begin());
    setup.reopen(BEFORE);
}

#[test]
fn shared_approved_models_exclude_other_profiles_even_during_verification() {
    let dir = tempfile::tempdir().unwrap();
    let setup = Installation::initialize(dir.path());
    let other = dir.path().join("other");
    let shared = setup.models.canonicalize().unwrap();
    let check_busy = || {
        let begin = Transaction::begin(&other, &shared).err().map(|e| e.kind());
        let recovery = recover(&other, &shared).err().map(|e| e.kind());
        assert_eq!((begin, recovery), (Some(ErrorKind::WouldBlock), Some(ErrorKind::WouldBlock)));
    };
    let tx = setup.prepare();
    check_busy();
    tx.commit(&|| false, || {
        check_busy();
        setup.check(AFTER);
        Ok(())
    }).unwrap();
    drop(Transaction::begin(&other, &shared).unwrap());
    setup.reopen(AFTER);
}

#[test]
fn local_models_and_another_profiles_approved_root_share_a_lock() {
    let dir = tempfile::tempdir().unwrap();
    let first = dir.path().join("first");
    let second = dir.path().join("second");
    let local = first.join("models");
    let external = dir.path().join("external");
    let tx = Transaction::begin(&first, &external).unwrap();
    let alias = local.canonicalize().unwrap();
    let begin = Transaction::begin(&second, &alias).err().map(|e| e.kind());
    let recovery = recover(&second, &alias).err().map(|e| e.kind());
    assert_eq!((begin, recovery), (Some(ErrorKind::WouldBlock), Some(ErrorKind::WouldBlock)));
    drop(tx);
    let other = Transaction::begin(&second, &alias).unwrap();
    assert_eq!(recover(&first, &external).unwrap_err().kind(), ErrorKind::WouldBlock);
    drop(other);
    drop(Transaction::begin(&first, &local).unwrap());
}

#[test]
fn single_writer_different_profiles_and_private_archive_extraction() {
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("first");
    let models = data.join("models");
    let other = dir.path().join("second");
    let mut tx = Transaction::begin(&data, &models).unwrap();
    assert_eq!(recover(&data, &models).unwrap_err().kind(), ErrorKind::WouldBlock);
    let mut second = Transaction::begin(&other, &other.join("models")).unwrap();
    let foreign = second.stage_path(&other.join("tools/dll")).unwrap();
    fs::write(&foreign, "foreign").unwrap();
    let target = models.join("bin/engine");
    let archive = tx.stage_path(&models.join("build.zip")).unwrap();
    let unpacked = archive.parent().unwrap().join("unpacked/bin");
    fs::create_dir_all(&unpacked).unwrap();
    let engine = unpacked.join("engine");
    fs::write(&engine, "unpacked").unwrap();
    assert!(tx.replace(&target, &foreign).is_err());
    assert!(tx.replace(&target, &unpacked).is_err());
    tx.replace(&target, &engine).unwrap();
    assert!(tx.retire(&target).is_err());
    assert!(tx.retire(&target.join("child")).is_err());
    assert!(tx.retire(target.parent().unwrap()).is_err());
    for bad in ["other/file", "models/../other", "tools/.speech-txn/reserve", "models", ".speech-txn/journal.json"] {
        assert!(tx.stage_path(&data.join(bad)).is_err(), "{bad}");
    }
    assert!(tx.retire(Path::new("tools/relative")).is_err());
    assert!(tx.retire(&other.join("tools/file")).is_err());
    tx.commit(&|| false, || Ok(())).unwrap();
    assert_eq!(fs::read(target).unwrap(), b"unpacked");
    assert_eq!(fs::read(&foreign).unwrap(), b"foreign");
    drop(second);
    assert!(!foreign.exists());
    recover(&data, &models).unwrap();
}

#[test]
fn crash_in_verification() {
    const CHILD: &str = "SPEECH_SETUP_TRANSACTION_CHILD";
    if let Some(path) = std::env::var_os(CHILD) {
        let setup = Installation::at(Path::new(&path));
        setup.prepare().commit(&|| false, || {
            setup.check(AFTER);
            std::process::exit(73)
        }).unwrap();
        panic!("child did not exit in verification");
    }
    let dir = tempfile::tempdir().unwrap();
    let setup = Installation::initialize(dir.path());
    let mut child = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "crash_in_verification"])
        .env(CHILD, dir.path())
        .spawn().unwrap();
    let start = Instant::now();
    loop {
        if let Some(status) = child.try_wait().unwrap() {
            assert_eq!(status.code(), Some(73));
            break;
        }
        if start.elapsed() > Duration::from_secs(30) {
            child.kill().unwrap();
            child.wait().unwrap();
            panic!("child did not finish");
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    setup.check(AFTER);
    let journal = setup.data.join(".speech-txn/journal.json");
    let bytes = fs::read(&journal).unwrap();
    let other = dir.path().join("other profile");
    for shared in [&setup.models, &setup.data.join("models")] {
        assert!(Transaction::begin(&other, shared).is_err(), "foreign profile admitted after crash");
        assert!(recover(&other, shared).is_err(), "foreign recovery admitted after crash");
        assert_eq!(fs::read(&journal).unwrap(), bytes);
        setup.check(AFTER);
    }
    let victim = dir.path().join("keep");
    fs::write(&victim, "neighbor").unwrap();
    for forged in [victim.to_str().unwrap(), "../../keep", ".speech-txn/other", "C:\\other\\file", "file:stream"] {
        let mut record: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        record["changes"][0]["target"]["rel"] = forged.into();
        fs::write(&journal, serde_json::to_vec(&record).unwrap()).unwrap();
        assert!(recover(&setup.data, &setup.models).is_err());
        setup.check(AFTER);
        assert_eq!(fs::read(&victim).unwrap(), b"neighbor");
    }
    fs::write(journal, bytes).unwrap();
    assert!(recover(&setup.data, &dir.path().join("other models")).is_err());
    setup.reopen(BEFORE);
    drop(Transaction::begin(&other, &setup.models).unwrap());
    recover(&other, &setup.data.join("models")).unwrap();
    setup.check(BEFORE);
}

#[cfg(unix)]
#[test]
fn only_the_approved_models_root_and_local_library_links_are_allowed() {
    use std::os::unix::fs::symlink;

    let dir = tempfile::tempdir().unwrap();
    let models = dir.path().join("weights");
    let data = dir.path().join("data");
    let local = data.join("models");
    let neighbor = dir.path().join("neighbor");
    for path in [&models, &data, &neighbor] {
        fs::create_dir(path).unwrap();
    }
    symlink(&models, &local).unwrap();
    symlink(&neighbor, models.join("escape")).unwrap();
    let victim = neighbor.join("keep");
    fs::write(&victim, "unchanged").unwrap();
    let mut tx = Transaction::begin(&data, &models).unwrap();
    let other = dir.path().join("other");
    assert_eq!(recover(&other, &local).unwrap_err().kind(), ErrorKind::WouldBlock);
    assert!(matches!(Transaction::begin(&other, &models), Err(e) if e.kind() == ErrorKind::WouldBlock));
    assert!(tx.stage_path(&local.join("escape/keep")).is_err());
    let target = local.join("lib.so");
    let staged = tx.stage_path(&target).unwrap();
    symlink(&victim, &staged).unwrap();
    assert!(tx.replace(&target, &staged).is_err());
    fs::remove_file(&staged).unwrap();
    symlink("lib.so.1", &staged).unwrap();
    tx.replace(&target, &staged).unwrap();
    assert!(tx.commit(&|| false, || Ok(())).is_err());
    let mut tx = Transaction::begin(&data, &models).unwrap();
    replace(&mut tx, &models.join("lib.so.1"), "library");
    let staged = tx.stage_path(&target).unwrap();
    symlink("lib.so.1", &staged).unwrap();
    tx.replace(&target, &staged).unwrap();
    tx.commit(&|| false, || Ok(())).unwrap();
    assert_eq!(fs::read(&target).unwrap(), b"library");
    assert_eq!(fs::read_link(target).unwrap(), Path::new("lib.so.1"));
    symlink(&neighbor, data.join(".speech-txn/journal.json")).unwrap();
    assert!(recover(&data, &models).is_err());
    assert_eq!(fs::read(victim).unwrap(), b"unchanged");
}

#[cfg(windows)]
#[test]
fn windows_lock_on_second_destination_rolls_back_first() {
    use std::os::windows::fs::OpenOptionsExt;

    let dir = tempfile::tempdir().unwrap();
    let setup = Installation::initialize(dir.path());
    let tx = setup.prepare();
    let lock = fs::OpenOptions::new().read(true).share_mode(1).open(&setup.files[1]).unwrap();
    let err = tx.commit(&|| false, || panic!("must not verify")).unwrap_err();
    assert!(err.to_string().contains("веса.bin"));
    drop(lock);
    setup.reopen(BEFORE);
}

#[cfg(windows)]
#[test]
fn committed_cleanup_retry_never_rolls_back_or_reinstalls() {
    use std::os::windows::fs::OpenOptionsExt;

    let dir = tempfile::tempdir().unwrap();
    let setup = Installation::initialize(dir.path());
    let tx = setup.prepare();
    let mut lock = None;
    let error = tx.commit(&|| false, || {
        let mut workspaces = fs::read_dir(setup.data.join("tools/.speech-txn"))?
            .collect::<io::Result<Vec<_>>>()?;
        workspaces.retain(|entry| entry.file_name() != "writer.lock");
        let [workspace] = workspaces.as_slice() else { panic!("expected one transaction workspace") };
        let work = workspace.path();
        lock = Some(fs::OpenOptions::new().read(true).share_mode(0).open(work.join("old-0"))?);
        Ok(())
    }).unwrap_err();
    assert!(error.to_string().contains("committed; cleanup failed"), "{error}");
    drop(lock);
    setup.check(AFTER);
    fs::write(&setup.files[0], "later").unwrap();
    let mut expected = AFTER;
    expected[0] = Some("later");
    setup.reopen(expected);
}
