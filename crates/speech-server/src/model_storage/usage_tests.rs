use super::*;
use crate::engines::models;
use crate::jobs::{self, JobKind, JobMeta, JobQueue};
use std::sync::mpsc::channel;
use std::time::Duration;

#[tokio::test]
async fn running_job_and_carried_snapshot_exclude_both_directions() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("studio");
    let home = tmp.path().join(HOME);
    let models = root.join("models");
    fs::create_dir_all(&models).unwrap();
    fs::write(models.join("weights"), b"model").unwrap();
    let sessions = sessions(&root);
    let queue = JobQueue::new().with_sessions(sessions.clone());
    for target in [Some(home.as_path()), None] {
        let (send, started) = tokio::sync::oneshot::channel();
        let (release, waiting) = channel();
        let path = models.join("weights");
        let (id, result) = queue.enqueue_awaitable(JobMeta::new(JobKind::Render, None), Box::new(move |_| {
            assert_eq!(fs::read(path).unwrap(), b"model");
            assert!(send.send(jobs::current_components().unwrap()).is_ok());
            waiting.recv_timeout(Duration::from_secs(10)).unwrap();
            Ok(serde_json::json!(true))
        })).await.unwrap();
        let child = started.await.unwrap();
        let attempt = || run_move(&root, target, &AtomicBool::new(false), &mut |_| {});
        assert_eq!(attempt().unwrap_err().to_string(), "busy");
        assert_eq!(home.exists(), target.is_none());
        release.send(()).unwrap();
        assert_eq!(result.await.unwrap().unwrap(), true);
        assert_eq!(queue.snapshot(&id).await.unwrap()["status"], "done");
        assert_eq!(attempt().unwrap_err().to_string(), "busy");
        drop(child);
        attempt().unwrap();
        drop(sessions.pin().unwrap());
        assert_eq!(fs::read(models.join("weights")).unwrap(), b"model");
    }
}

#[test]
fn copy_waits_for_active_selection_then_writes_through_new_path() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("studio");
    let home = tmp.path().join(HOME);
    let models = root.join("models");
    fs::create_dir_all(&models).unwrap();
    fs::write(models.join("weights"), b"weights").unwrap();
    models::set_selection(&models, "original", "preserved").unwrap();
    for target in [Some(home.as_path()), None] {
        let permit = reserve(&root).unwrap();
        let mut movement = Movement::prepare(&root, target).unwrap().unwrap();
        movement.copy = true;
        let (copied, progress) = channel();
        let (committed, published) = channel();
        let value = if target.is_some() { "away" } else { "back" };
        std::thread::scope(|scope| {
            let writing = models::selection_writes();
            let mut selection = models::try_load_selection(&models).unwrap();
            let moving = scope.spawn(move || {
                movement.run(&AtomicBool::new(false), &mut |_| copied.send(()).unwrap(), &mut |boundary| {
                    if boundary == Boundary::Switched { committed.send(()).unwrap(); }
                    Ok(())
                })
            });
            progress.recv_timeout(Duration::from_secs(10)).unwrap();
            assert!(published.try_recv().is_err());
            selection["during"] = value.into();
            models::write_selection(&models, &selection).unwrap();
            drop(writing);
            published.recv_timeout(Duration::from_secs(10)).unwrap();
            models::set_selection(&models, "after", value).unwrap();
            moving.join().unwrap().unwrap();
        });
        drop(permit);
        let actual = models::try_load_selection(&models).unwrap();
        assert_eq!(actual, serde_json::json!({"original":"preserved","during":value,"after":value}));
        assert_eq!(actual, models::try_load_selection(&current_dir(&root)).unwrap());
    }
}

#[test]
fn cancelled_and_invalid_copy_preserve_settings_and_allow_retry() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("studio");
    let home = tmp.path().join(HOME);
    let models = root.join("models");
    fs::create_dir_all(models.join(".download")).unwrap();
    let part = models.join(".download/model.part");
    fs::write(&part, b"partial").unwrap();
    let settings = models.join("active.json");
    fs::write(&settings, b"{").unwrap();
    for cancel_copy in [true, false] {
        let permit = reserve(&root).unwrap();
        let mut movement = Movement::prepare(&root, Some(&home)).unwrap().unwrap();
        movement.copy = true;
        let cancel = AtomicBool::new(false);
        let error = movement.run(&cancel, &mut |_| cancel.store(cancel_copy, Ordering::Release),
            &mut |_| panic!("published incomplete copy")).unwrap_err();
        assert_eq!(error.to_string(), if cancel_copy { "move cancelled" } else { "invalid active.json" });
        drop(permit);
        assert_eq!(fs::read(&settings).unwrap(), b"{");
        assert_eq!(fs::read(&part).unwrap(), b"partial");
        assert!(!home.join("models").exists());
        drop(sessions(&root).pin().unwrap());
    }
    fs::write(&settings, b"{}").unwrap();
    move_out(&root, &home, &AtomicBool::new(false), &mut |_| {}).unwrap();
    models::set_selection(&models, "retry", "ok").unwrap();
    move_back(&root, &AtomicBool::new(false), &mut |_| {}).unwrap();
    assert_eq!(models::try_load_selection(&models).unwrap()["retry"], "ok");
    assert_eq!(fs::read(part).unwrap(), b"partial");
}
