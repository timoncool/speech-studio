use super::device::*;
use crate::jobs::{self, JobKind, JobMeta, JobQueue};
use serde_json::json;
use speech_engines::acpp;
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
        if done.kind == JobKind::Analyze {
            let mut wrong = done.clone();
            wrong.kind = JobKind::Synth;
            assert!(take(&wrong).is_none());
            wrong.kind = JobKind::Analyze;
            wrong.status = jobs::JobStatus::Running;
            assert!(take(&wrong).is_none());
        }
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
async fn hub_listen_deduplicates_recognition_across_job_threads() {
    let receipt = run(JobKind::Analyze, true, |_| {
        publish(true, Model::Drama, Some("cpu"));
        recognized(acpp::DIAR, Some("cuda"));
        let job = jobs::current().unwrap();
        std::thread::spawn(move || {
            let _entered = jobs::enter(job);
            for id in acpp::SERVER_ASR {
                recognized(id, Some("cuda"));
            }
            recognized(acpp::CRISPERWHISPER, Some("cuda"));
        }).join().unwrap();
        recognized(acpp::DIAR, Some("cuda"));
        recognized("PrivatePath", Some("cpu"));
        recognized("whisper", Some("cpu"));
        Ok(())
    }).await.unwrap();
    assert_eq!(receipt.last, Some("cuda"));
    assert!(receipt.speed().is_none());
    assert_eq!(receipt.models.into_iter().collect::<Vec<_>>(), [
        "asr:crisperwhisper-turbo", "asr:gigaam-multilingual-v2", "asr:gigaam-v4",
        "asr:nemotron-3.5-int8", "asr:parakeet-int8", "asr:parakeet-ultra-int8", "diar:nemotron3",
    ]);
}

#[tokio::test]
async fn hub_listen_mixed_or_unknown_devices_stay_unattributed() {
    for device in [None, Some("C:/PrivatePath"), Some("cpu")] {
        let receipt = run(JobKind::Analyze, true, move |_| {
            recognized(acpp::NEMOTRON, Some("cuda"));
            recognized(acpp::NEMOTRON, device);
            recognized(acpp::NEMOTRON, Some("cuda"));
            Ok(())
        }).await.unwrap();
        assert_eq!(receipt.last, None);
        assert_eq!(receipt.models.into_iter().collect::<Vec<_>>(), ["asr:nemotron-3.5-int8"]);
    }
}

#[tokio::test]
async fn hub_listen_requires_success_and_uninterrupted_consent() {
    for enabled in [false, true] {
        assert!(run(JobKind::Analyze, enabled, |policy| {
            recognized(acpp::ULTRA, Some("cuda"));
            policy.send_replace(false);
            policy.send_replace(true);
            recognized(acpp::DIAR, Some("cpu"));
            Ok(())
        }).await.is_none());
    }
    let failed = run(JobKind::Analyze, true, |_| {
        recognized(acpp::ULTRA, Some("cuda"));
        Err("failed".into())
    }).await.unwrap();
    assert!(failed.models.is_empty());
    assert_eq!(failed.last, None);
}

#[tokio::test]
async fn hub_listen_cancelled_job_discards_earlier_recognition() {
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let queue = JobQueue::with_completion_observer(move |done| {
        tx.send((done.status, take(done))).unwrap();
    });
    let (_policy, permit) = watch::channel(true);
    let (started, ready) = tokio::sync::oneshot::channel();
    let (release, gate) = std::sync::mpsc::channel();
    let (id, result) = queue.enqueue_awaitable(JobMeta::new(JobKind::Analyze, None), Box::new(move |_| {
        jobs::current().unwrap().accounting.permit(permit);
        recognized(acpp::ULTRA, Some("cuda"));
        started.send(()).unwrap();
        gate.recv_timeout(std::time::Duration::from_secs(5)).unwrap();
        jobs::check_cancelled()?;
        Ok(json!({}))
    })).await.unwrap();
    ready.await.unwrap();
    queue.cancel(&id).await.unwrap();
    release.send(()).unwrap();
    assert_eq!(result.await.unwrap().unwrap_err(), jobs::CANCELLED);
    let (status, receipt) = rx.try_recv().unwrap();
    assert_eq!(status, jobs::JobStatus::Cancelled);
    let receipt = receipt.unwrap();
    assert!(receipt.models.is_empty());
    assert_eq!(receipt.last, None);
}

#[tokio::test]
async fn hub_listen_does_not_claim_other_jobs_or_cached_results() {
    for kind in [JobKind::Analyze, JobKind::VoiceTranscript, JobKind::Synth] {
        let receipt = run(kind, true, move |_| {
            if kind != JobKind::Analyze {
                recognized(acpp::DIAR, Some("cuda"));
            }
            if kind == JobKind::Synth {
                publish(true, Model::Higgs, Some("cpu"));
            }
            Ok(())
        }).await.unwrap();
        if kind == JobKind::Synth {
            assert_eq!(receipt.last, Some("cpu"));
            assert_eq!(receipt.models.into_iter().collect::<Vec<_>>(), ["higgs"]);
        } else {
            assert!(receipt.models.is_empty());
            assert_eq!(receipt.last, None);
        }
    }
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
async fn daily_synth_speed_keeps_each_completed_jobs_confirmed_backend() {
    const CHILD: &str = "SPEECH_HUB_SYNTH_SPEED_ROOT";
    const TEST: &str = "app::hub::device_tests::daily_synth_speed_keeps_each_completed_jobs_confirmed_backend";

    let Some(root) = std::env::var_os(CHILD) else {
        for _ in 0..2 {
            let root = tempfile::tempdir().unwrap();
            let mut child = tokio::process::Command::new(std::env::current_exe().unwrap());
            child.args(["--exact", TEST, "--nocapture"])
                .current_dir(root.path())
                .env(CHILD, root.path())
                .env("TIMONCOOL_SHARED_DIR", root.path())
                .env_remove("STUDIO_HUB_URL")
                .env_remove("DO_NOT_TRACK")
                .env_remove("STUDIO_TELEMETRY")
                .kill_on_drop(true);
            let output = tokio::time::timeout(std::time::Duration::from_secs(30), child.output())
                .await.unwrap().unwrap();
            assert!(output.status.success(), "{output:?}");
            let result = std::fs::read_to_string(root.path().join("result")).unwrap();
            if result == "verified" {
                return;
            }
            assert_eq!(result, "utc_rollover");
        }
        panic!("UTC date changed during both synth speed checks");
    };
    let root = std::path::PathBuf::from(root);
    assert_eq!(std::env::current_dir().unwrap(), root);
    assert_eq!(std::env::var_os("TIMONCOOL_SHARED_DIR").as_deref(), Some(root.as_os_str()));
    let hub = studio_hub_client::Hub::new(studio_hub_client::HubConfig {
        app: "speech".into(),
        version: "1.2.3".into(),
        data_dir: root.clone(),
        http: reqwest::Client::builder().no_proxy().build().unwrap(),
        os_label: "test os".into(),
        gpu: studio_hub_client::Gpu {
            vendor: "none".into(), vram_gb: "?".into(), backend: "cpu".into(),
            compute: None, active: None,
        },
        ui_lang: "en".into(),
        urls: vec!["http://127.0.0.1:1".into()],
    }).unwrap();
    hub.acknowledge(true);

    let day = chrono::Utc::now().date_naive();
    for backend in [Some("cpu"), Some("cuda"), None] {
        let receipt = run(JobKind::Synth, true, move |_| {
            publish(true, Model::Qwen, backend);
            Ok(())
        }).await.unwrap();
        receipt.report(&hub, JobKind::Synth);
    }

    if chrono::Utc::now().date_naive() != day {
        std::fs::write(root.join("result"), "utc_rollover").unwrap();
        return;
    }
    let report = serde_json::to_value(hub.report_for(&day.to_string()).unwrap()).unwrap();
    let speed = report["speed"].as_array().unwrap();
    assert_eq!(speed.len(), 2, "{speed:?}");
    for backend in ["cpu", "cuda"] {
        let row = speed.iter().find(|row| row["backend"] == backend).unwrap();
        assert_eq!(row["kind"], "synth");
        assert_eq!(row["set"], "qwen3-tts");
        assert_eq!(row["media_s"].as_f64(), Some(4.0));
        assert_eq!(row["work_s"].as_f64(), Some(2.0));
    }
    std::fs::write(root.join("result"), "verified").unwrap();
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

#[cfg(speech_profile = "index_tail")]
#[tokio::test]
async fn index_tts2_reports_only_its_standard_model_id_and_confirmed_backend() {
    let receipt = run(JobKind::Synth, true, |_| {
        publish(true, Model::IndexTts2, Some("vulkan"));
        Ok(())
    }).await.unwrap();
    assert_eq!(receipt.models.iter().copied().collect::<Vec<_>>(), ["index_tts2"]);
    assert_eq!(receipt.last, Some("vulkan"));
    assert_eq!(receipt.speed(), Some(("index_tts2", 4.0, std::time::Duration::from_secs(2))));
}

#[cfg(speech_profile = "index_tail")]
#[tokio::test]
async fn index_tts2_without_confirmed_backend_does_not_invent_a_device() {
    for backend in [None, Some("C:/PrivatePath")] {
        let receipt = run(JobKind::Synth, true, move |_| {
            publish(true, Model::IndexTts2, backend);
            Ok(())
        }).await.unwrap();
        assert_eq!(receipt.models.iter().copied().collect::<Vec<_>>(), ["index_tts2"]);
        assert_eq!(receipt.last, None);
        assert!(receipt.speed().is_none());
    }
}

#[cfg(speech_profile = "index_tail")]
#[tokio::test]
async fn index_tts2_is_not_counted_without_consent_or_successful_job_completion() {
    assert!(run(JobKind::Synth, false, |_| {
        publish(true, Model::IndexTts2, Some("cpu"));
        Ok(())
    }).await.is_none());

    let failed = run(JobKind::Synth, true, |_| {
        publish(true, Model::IndexTts2, Some("cpu"));
        Err("failed".to_string())
    }).await.unwrap();
    assert!(failed.models.is_empty());
    assert_eq!(failed.last, None);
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
