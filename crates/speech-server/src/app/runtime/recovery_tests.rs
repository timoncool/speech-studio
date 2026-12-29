#[allow(dead_code)]
#[path = "../../../../speech-setup/src/transaction.rs"]
mod transaction;

use super::{library_path, prepare_with, Path, PathBuf};
use crate::app::bootstrap::{embedded_listener, prepare_embedded, wait_for_own_service, Startup};
use crate::service::{Claim, Occupant, PortBusy, Running};
use std::cell::{Cell, RefCell};
use std::sync::mpsc;
use std::time::{Duration, Instant};
use std::{fs, io};
use transaction::Transaction;

fn prepare(data: &Path, models: &Path) -> anyhow::Result<()> {
    let events = RefCell::new(Vec::new());
    let result = prepare_with(
        data,
        Some(models.as_os_str().to_owned()),
        |root, weights| {
            assert_eq!((root, weights), (data, models));
            events.borrow_mut().push("recover");
            crate::setup::recover_installation(root, weights)
        },
        |_| events.borrow_mut().push("gpu"),
        |_| events.borrow_mut().push("tools"),
        |_| events.borrow_mut().push("proxy"),
        |root| {
            assert_eq!(root, data);
            events.borrow_mut().push("ort");
        },
        |_| events.borrow_mut().push("state/cleanup"),
    );
    if result.is_ok() {
        assert_eq!(events.into_inner(), ["recover", "gpu", "tools", "proxy", "ort", "state/cleanup"]);
    } else {
        assert_eq!(events.into_inner(), ["recover"]);
    }
    result
}

#[test]
fn only_explicit_models_override_requires_unicode() {
    use std::ffi::OsString;
    #[cfg(windows)]
    let native = {
        use std::os::windows::ffi::OsStringExt;
        OsString::from_wide(&[0xd800])
    };
    #[cfg(unix)]
    let native = {
        use std::os::unix::ffi::OsStringExt;
        OsString::from_vec(vec![0xff])
    };
    let data = PathBuf::from("profile").join(native);
    let models = data.join("models");
    let recovered = Cell::new(false);
    let start = |setting| prepare_with(
        &data,
        setting,
        |root, weights| {
            assert_eq!(root, data);
            assert_eq!(weights, models);
            assert!(!recovered.replace(true));
            Ok(())
        },
        |_| {},
        |_| {},
        |_| {},
        |_| {},
        |_| {},
    );
    let error = start(Some(models.clone().into_os_string())).unwrap_err();
    assert!(error.to_string().contains("SPEECH_STUDIO_MODELS_ROOT"));
    assert!(!recovered.get());
    start(None).unwrap();
    assert!(recovered.get());
}

#[test]
fn standalone_bound_empty_and_reopened() {
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path();
    let models = library_path(data, None);
    for _ in 0..2 {
        prepare(data, &models).unwrap();
        assert!(data.join("models/.speech-txn/writer.lock").is_file());
        assert!(!data.join(".speech-txn/journal.json").exists());
    }
}

#[test]
fn tauri_bound_with_and_without_web_override() {
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("profile");
    let models = library_path(&data, Some(dir.path().join("веса").into_os_string()));
    let web = dir.path().join("resources/frontend/dist");
    for override_path in [None, Some(web.clone())] {
        let signals = Cell::new(0);
        let actual = prepare_embedded(
            &data,
            override_path.clone(),
            |root| {
                assert_eq!(root, data);
                prepare(root, &models)?;
                Ok(root.join("default"))
            },
            |path, replacement| *path = replacement,
            || {
                assert!(models.join(".speech-txn/writer.lock").is_file());
                signals.set(signals.get() + 1);
                Ok(())
            },
        ).unwrap();
        assert_eq!(signals.get(), 1);
        assert_eq!(actual, override_path.unwrap_or_else(|| data.join("default")));
        assert!(!web.exists());
        assert!(!models.join("models").exists());
    }
}

#[test]
fn reused_service_only_sets_proxy_and_port_errors_do_not_prepare() {
    let running = || Ok(Claim::AlreadyRunning(Running {
        version: "1".into(),
        service_executable: "server".into(),
        repo_root: "profile".into(),
        port: Some(8797),
    }));
    let proxy = Cell::new(0);
    assert!(embedded_listener(running(), 8797, false, || proxy.set(proxy.get() + 1)).unwrap().is_none());
    assert_eq!(proxy.get(), 1);
    assert!(embedded_listener(running(), 8797, true, || panic!()).unwrap_err().contains("SPEECH_STUDIO_PORT"));
    let busy = PortBusy {
        port: 8797,
        occupant: Occupant::Other("foreign".into()),
        error: io::Error::other("occupied"),
        waited: Duration::from_secs(20),
    };
    assert!(embedded_listener(Err(busy), 8797, false, || panic!()).unwrap_err().contains("8797"));
}

#[test]
fn health_budget_starts_after_preparation_and_requires_a_positive_probe() {
    let (tx, rx) = mpsc::channel();
    let start = Instant::now();
    let elapsed = Cell::new(0);
    let probes = Cell::new(0);
    let now = || start + Duration::from_secs(elapsed.get());
    let delayed_preparation = || {
        elapsed.set(120);
        tx.send(Startup::Prepared).unwrap();
        rx.recv()
    };
    let poll = || rx.try_recv();
    wait_for_own_service(8797, delayed_preparation, poll, now, || {
        probes.set(probes.get() + 1);
        elapsed.set(149);
        probes.get() == 2
    }).unwrap();
    assert_eq!(probes.get(), 2);
    tx.send(Startup::Prepared).unwrap();
    assert!(wait_for_own_service(8797, || rx.recv(), poll, now, || {
        elapsed.set(179);
        false
    }).unwrap_err().contains("30"));
    tx.send(Startup::Stopped(Err("recovery failed".into()))).unwrap();
    assert!(wait_for_own_service(8797, || rx.recv(), poll, || panic!(), || panic!()).unwrap_err().contains("recovery failed"));
    drop(tx);
    assert!(wait_for_own_service(8797, || rx.recv(), poll, || panic!(), || panic!()).is_err());
}

#[test]
fn final_failed_probe_reports_server_failure_before_timeout() {
    for failure in [Some("startup failed"), None] {
        let (tx, rx) = mpsc::channel();
        tx.send(Startup::Prepared).unwrap();
        let sender = Cell::new(Some(tx));
        let now = Cell::new(Instant::now());
        let error = wait_for_own_service(8797, || rx.recv(), || rx.try_recv(), || now.get(), || {
            let tx = sender.take().unwrap();
            if let Some(reason) = failure {
                tx.send(Startup::Stopped(Err(reason.into()))).unwrap();
            }
            now.set(now.get() + Duration::from_secs(30));
            false
        }).unwrap_err();
        assert!(error.contains(failure.unwrap_or("аварийно завершился")), "{error}");
    }
}

#[test]
fn busy_writer_stops_before_prepared_and_preserves_staging() {
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path();
    let models = data.join("models");
    let mut writer = Transaction::begin(data, &models).unwrap();
    let staged = writer.stage_path(&models.join("weights")).unwrap();
    fs::write(&staged, "pending").unwrap();
    let journal = data.join(".speech-txn/journal.json");
    let bytes = fs::read(&journal).unwrap();
    let err = prepare_embedded(data, None, |root| prepare(root, &models), |_, _| panic!(), || panic!()).unwrap_err();
    assert_eq!(err.downcast_ref::<io::Error>().unwrap().kind(), io::ErrorKind::WouldBlock);
    assert_eq!(fs::read(journal).unwrap(), bytes);
    assert_eq!(fs::read(staged).unwrap(), b"pending");
    drop(writer);
    prepare(data, &models).unwrap();
}

fn replacement(tx: &mut Transaction, path: &Path) -> PathBuf {
    fs::write(path, "old").unwrap();
    let staged = tx.stage_path(path).unwrap();
    fs::write(&staged, "new").unwrap();
    tx.replace(path, &staged).unwrap();
    staged.ancestors().nth(3).unwrap().to_owned()
}

#[test]
fn interrupted_update_keeps_backups_until_conflict_resolved() {
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("profile");
    let models = dir.path().join("weights");
    let mut tx = Transaction::begin(&data, &models).unwrap();
    let engine = data.join("tools/engine");
    let receipt = models.join("receipt");
    let conflict = data.join("tools/obsolete");
    let engine_backup = replacement(&mut tx, &engine).join("old-0");
    let receipt_backup = replacement(&mut tx, &receipt).join("old-1");
    fs::write(&conflict, "original").unwrap();
    tx.retire(&conflict).unwrap();
    let failure = tx.commit(&|| false, || {
        fs::write(&conflict, "foreign")?;
        Err(io::Error::other("verification rejected"))
    }).unwrap_err();
    assert!(failure.to_string().contains("recovery failed"));
    let journal = data.join(".speech-txn/journal.json");
    let bytes = fs::read(&journal).unwrap();
    for (root, reason) in [(data.join("models"), "changed roots"), (models.clone(), "obsolete")] {
        let error = prepare(&data, &root).unwrap_err();
        assert!(format!("{error:#}").contains(reason), "{error:#}");
        assert_eq!(fs::read(&journal).unwrap(), bytes);
        for path in [&engine_backup, &receipt_backup] {
            assert_eq!(fs::read(path).unwrap(), b"old");
        }
        assert_eq!(fs::read(&conflict).unwrap(), b"foreign");
        assert_eq!(fs::read(&engine).unwrap(), b"new");
        assert_eq!(fs::read(&receipt).unwrap(), b"new");
    }
    fs::remove_file(&conflict).unwrap();
    for _ in 0..2 {
        prepare(&data, &models).unwrap();
        assert_eq!(fs::read(&engine).unwrap(), b"old");
        assert_eq!(fs::read(&receipt).unwrap(), b"old");
        assert_eq!(fs::read(&conflict).unwrap(), b"original");
        assert!(!journal.exists());
    }
}

#[cfg(windows)]
#[test]
fn committed_cleanup_only_removes_backups() {
    use std::os::windows::fs::OpenOptionsExt;
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path();
    let models = data.join("models");
    let mut tx = Transaction::begin(data, &models).unwrap();
    let engine = data.join("tools/engine");
    let backup = replacement(&mut tx, &engine).join("old-0");
    let mut lock = None;
    let error = tx.commit(&|| false, || {
        lock = Some(fs::OpenOptions::new().read(true).share_mode(0).open(&backup)?);
        Ok(())
    }).unwrap_err();
    assert!(error.to_string().contains("committed; cleanup failed"));
    assert_eq!(fs::read(&engine).unwrap(), b"new");
    fs::write(&engine, "later").unwrap();
    prepare(data, &models).unwrap_err();
    drop(lock);
    assert_eq!(fs::read(&backup).unwrap(), b"old");
    for _ in 0..2 {
        prepare(data, &models).unwrap();
        assert_eq!(fs::read(&engine).unwrap(), b"later");
        assert!(!backup.exists());
        assert!(!data.join(".speech-txn/journal.json").exists());
    }
}
