use super::*;
use crate::model_storage::reserve;

fn delayed(root: &Path) -> (Receiver<()>, std::sync::mpsc::Sender<()>) {
    let (noticed, stopping) = channel();
    let (release, waiting) = channel();
    start_with(root, &root.join("models"), "ru", || {
        Ok(("first".into(), move |stop: Arc<LiveStop>| {
            Ok(std::thread::spawn(move || {
                let deadline = std::time::Instant::now() + Duration::from_secs(10);
                while !stop.stopped.load(Ordering::Acquire) {
                    assert!(std::time::Instant::now() < deadline);
                    std::thread::yield_now();
                }
                noticed.send(()).unwrap();
                waiting.recv_timeout(Duration::from_secs(10)).unwrap();
            }))
        }))
    }).unwrap();
    (stopping, release)
}

#[test]
fn admission_precedes_choice_and_failed_starts_do_not_replace_live() {
    let _slot = TEST_SLOT.lock().unwrap();
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let models = root.join("models");
    let moving = reserve(root).unwrap();
    conversation_for_test(std::time::Instant::now(), &[(0.0, 1.0, "kept", true, true)]);
    assert_eq!(start(root, &models, "ru", "missing").unwrap_err(), "busy");
    assert_eq!(finish().unwrap()[0].2, "kept");
    drop(moving);
    let failure = start_with(root, &models, "ru", || {
        assert_eq!(reserve(root).unwrap_err(), "busy");
        Ok(("test".into(), |_| Err("spawn failed".into())))
    });
    assert_eq!(failure.unwrap_err(), "spawn failed");
    assert!(engine().is_none());
    drop(reserve(root).unwrap());
}

#[test]
fn finish_holds_through_join_and_only_one_caller_takes_the_lines() {
    let _slot = TEST_SLOT.lock().unwrap();
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let (stopping, release) = delayed(root);
    type_line("first").unwrap();
    let closing = std::thread::spawn(finish);
    stopping.recv_timeout(Duration::from_secs(10)).unwrap();
    assert!(finish().unwrap().is_empty());
    assert_eq!(reserve(root).unwrap_err(), "busy");
    assert_eq!(start_with(root, &root.join("models"), "ru", || {
        Ok(("second".into(), |_| panic!("overlapping start")))
    }).unwrap_err(), "busy");
    release.send(()).unwrap();
    assert_eq!(closing.join().unwrap().unwrap()[0].2, "first");
    drop(reserve(root).unwrap());
}

#[test]
fn finish_during_switch_prevents_restart_and_keeps_the_transcript() {
    let _slot = TEST_SLOT.lock().unwrap();
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let (stopping, release) = delayed(root);
    type_line("saved").unwrap();
    let stop = with(|l| l.stop.clone()).unwrap();
    std::thread::scope(|scope| {
        let switching = scope.spawn(|| switch_with(root, &root.join("models"), |_| {
            Ok(("second".into(), |_| panic!("restarted after finish")))
        }));
        stopping.recv_timeout(Duration::from_secs(10)).unwrap();
        assert!(stop.switched());
        let closing = scope.spawn(finish);
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        while stop.switched() {
            assert!(std::time::Instant::now() < deadline);
            std::thread::yield_now();
        }
        assert!(finish().unwrap().is_empty());
        assert_eq!(reserve(root).unwrap_err(), "busy");
        release.send(()).unwrap();
        assert!(switching.join().unwrap().is_err());
        assert_eq!(closing.join().unwrap().unwrap()[0].2, "saved");
    });
    drop(reserve(root).unwrap());
}

#[test]
fn switch_holds_across_join_reconnect_and_worker_panic() {
    let _slot = TEST_SLOT.lock().unwrap();
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let models = root.join("models");
    for fail in [false, true] {
        let (stopping, release) = delayed(root);
        std::thread::scope(|scope| {
            let switching = scope.spawn(|| switch_with(root, &models, |_| {
                Ok(("second".into(), |_| {
                    assert_eq!(reserve(root).unwrap_err(), "busy");
                    if fail { return Err("reconnect".into()); }
                    Ok(std::thread::spawn(|| panic!("worker failed")))
                }))
            }));
            stopping.recv_timeout(Duration::from_secs(10)).unwrap();
            assert_eq!(reserve(root).unwrap_err(), "busy");
            release.send(()).unwrap();
            let switched = switching.join().unwrap();
            if fail {
                assert_eq!(switched.unwrap_err(), "reconnect");
            } else {
                assert_eq!(switched.unwrap(), "second");
                assert_eq!(reserve(root).unwrap_err(), "busy");
                assert!(finish().is_err());
            }
            assert!(finish().unwrap().is_empty());
            drop(reserve(root).unwrap());
        });
    }
}
