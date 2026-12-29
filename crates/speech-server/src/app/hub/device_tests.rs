use super::device::*;
use crate::jobs::{self, JobKind, JobMeta, JobQueue};
use serde_json::json;
use tokio::sync::watch;

fn publish(local: bool, model: Model, backend: Option<&'static str>) {
    let capture = Capture::begin(local);
    phrase(model, backend);
    phrase(model, backend);
    if let Some(take) = capture.finish() {
        take.accept(4.0, 2.0);
    }
}

async fn run(kind: JobKind, enabled: bool, work: impl FnOnce(watch::Sender<bool>) -> Result<(), String> + Send + 'static) -> Option<Work> {
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let queue = JobQueue::with_completion_observer(move |done| {
        let mut wrong = done.clone();
        wrong.job_id.push('!');
        assert!(take(&wrong).is_none());
        tx.send(take(done)).unwrap();
        assert!(take(done).is_none());
    });
    let (policy, permit) = watch::channel(enabled);
    let writer = policy.clone();
    let (_, result) = queue.enqueue_awaitable(JobMeta::new(kind, None), Box::new(move |_| {
        jobs::current().unwrap().accounting.permit(permit);
        work(writer)?;
        Ok(json!({"backend":"private://secret", "engine":"private-voice"}))
    })).await.unwrap();
    let _answer = result.await.unwrap();
    let receipt = rx.try_recv().unwrap();
    assert!(rx.try_recv().is_err());
    drop(policy);
    receipt
}

#[tokio::test]
async fn only_published_local_audio_and_confirmed_session_count_once() {
    let receipt = run(JobKind::Synth, true, |_| {
        let discarded = Capture::begin(true);
        phrase(Model::Drama, Some("cuda"));
        drop(discarded.finish());
        super::note_backend();
        let job = jobs::current().unwrap();
        std::thread::spawn(move || {
            let _entered = jobs::enter(job);
            publish(true, Model::Higgs, Some("cpu"));
        }).join().unwrap();
        publish(false, Model::Qwen, Some("cuda"));
        Ok(())
    }).await.unwrap();
    assert_eq!(receipt.models.into_iter().collect::<Vec<_>>(), ["higgs"]);
    assert_eq!(receipt.last, Some("cpu"));
}

#[tokio::test]
async fn duplicate_phrases_count_one_take_and_mixed_devices_do_not_share_a_speed() {
    for mixed in [false, true] {
        let receipt = run(JobKind::Synth, true, move |_| {
            publish(true, Model::Qwen, Some("cuda"));
            if mixed { publish(true, Model::Qwen, Some("cpu")); }
            Ok(())
        }).await.unwrap();
        if mixed {
            assert_eq!(receipt.last, Some("cpu"));
            assert!(receipt.speed().is_none());
        } else {
            assert_eq!(receipt.speed(), Some(("qwen3-tts", 4.0, std::time::Duration::from_secs(2))));
        }
    }
}

#[tokio::test]
async fn no_cpu_default_or_private_device_and_no_speed_for_unknown() {
    for device in [None, Some("C:/secret.wav")] {
        let receipt = run(JobKind::Synth, true, move |_| {
            publish(true, Model::Audio8, device);
            Ok(())
        }).await.unwrap();
        assert_eq!(receipt.last, None);
        assert!(receipt.models.contains("audio8"));
        assert!(receipt.speed().is_none());
    }
}

#[tokio::test]
async fn no_preconsent_or_revoked_capture_or_failed_work() {
    for enabled in [false, true] {
        assert!(run(JobKind::Synth, enabled, |policy| {
            publish(true, Model::Qwen, Some("cuda"));
            policy.send_replace(false);
            policy.send_replace(true);
            publish(true, Model::Qwen, Some("cpu"));
            Ok(())
        }).await.is_none());
    }
    assert!(run(JobKind::Frame, true, |_| Ok(())).await.is_none());
    let failed = run(JobKind::Synth, true, |_| {
        publish(true, Model::Qwen, Some("cpu"));
        Err("failed".to_string())
    }).await.unwrap();
    assert!(failed.models.is_empty());
}

#[test]
fn probe_requires_consistent_runtime_evidence() {
    let ok = json!({"backend":"cpu","status":"ok"});
    let models = json!({"data":[{"id":"tts","backend":"cpu"}]});
    assert!(confirmed(&ok, &models, "cpu").unwrap().contains("tts"));
    assert!(confirmed(&ok, &models, "cuda").is_none());
    assert!(confirmed(&json!({}), &models, "cpu").is_none());
    assert!(confirmed(&ok, &json!({"data":[{"id":"x","backend":"cuda"}]}), "cpu").is_none());
}
