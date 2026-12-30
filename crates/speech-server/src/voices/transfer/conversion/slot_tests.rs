use super::*;
use crate::voices::{transfer::compare, VoicePaths};
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex};

static PROBES: LazyLock<Mutex<HashMap<PathBuf, Value>>> = LazyLock::new(Default::default);

pub(super) fn probe(dir: &Path) -> Option<Value> {
    PROBES.lock().unwrap().get(dir).cloned()
}

struct Trial {
    _root: tempfile::TempDir,
    state: AppState,
    body: Value,
}

impl Trial {
    fn new() -> Self {
        let root = tempfile::tempdir().unwrap();
        let state = tests::isolated(root.path());
        let body = tests::input(&state);
        PROBES.lock().unwrap().insert(state.voices_dir.clone(), slots::conversion_fixture::row());
        Self { _root: root, state, body }
    }

    fn bind(&self) -> Binding {
        prepare(self.state.clone(), self.body.clone()).unwrap()
    }
}

impl Drop for Trial {
    fn drop(&mut self) {
        PROBES.lock().unwrap().remove(&self.state.voices_dir);
    }
}

#[tokio::test]
async fn rejects_mixed_requests_and_revoked_rights_before_enqueue() {
    use axum::{extract::State, Json};
    let trial = Trial::new();
    let state = &trial.state;
    let submit = |body| crate::app::RequestContext::new("window:conversion".into(), None)
        .run(crate::voices::api::transfer(State(state.clone()), Json(body)));
    for (key, value) in [
        ("text", json!("read")), ("mode", json!("clon")), ("source", json!("../Source")),
        ("target", json!("Source")), ("adapter", json!("extra")),
        ("span", json!({"start":0,"end":1,"path":"other"})),
    ] {
        let mut body = trial.body.clone();
        body[key] = value;
        assert!(submit(body).await.status().is_client_error());
    }
    for name in ["Target", "Source"] {
        let key = format!("{}_revision", name.to_lowercase());
        let dir = &state.voices_dir;
        lib::patch_card(dir, name, trial.body[&key].as_str().unwrap(), &json!({"consent":""})).unwrap();
        let mut body = trial.body.clone();
        body[&key] = lib::voice_revision(dir, name).unwrap().into();
        assert!(submit(body).await.status().is_client_error());
        lib::write_card(dir, name, &lib::VoiceCard { consent:"permitted".into(), ..Default::default() }).unwrap();
    }
    assert!(state.jobs.list(None).await.is_empty());
}

#[tokio::test]
async fn invalid_probe_or_switched_method_never_publishes() {
    let trial = Trial::new();
    let dir = &trial.state.voices_dir;
    for (field, value) in [
        ("task", json!("clon")), ("task", json!("tts")), ("mode", json!("streaming")),
        ("selectable", json!(false)), ("usable", json!(false)), ("release_id", Value::Null),
        ("profile_slug", json!("unbound")), ("generation", json!("g2")),
    ] {
        let mut row = slots::conversion_fixture::row();
        row[field] = value;
        PROBES.lock().unwrap().insert(dir.clone(), row.clone());
        assert!(prepare(trial.state.clone(), trial.body.clone()).is_err());
        PROBES.lock().unwrap().insert(dir.clone(), slots::conversion_fixture::row());
        let result = trial.bind().generate(&|event| {
            if event["pct"] == 90 {
                PROBES.lock().unwrap().insert(dir.clone(), row.clone());
            }
        });
        assert!(result.is_err(), "{field}");
    }
    assert_eq!(fs::read_dir(super::super::preview_root(dir)).unwrap().count(), 0);
}

#[tokio::test]
async fn revocation_during_conversion_invalidates_the_snapshot() {
    for (name, pct) in [("Source", 25), ("Target", 90)] {
        let trial = Trial::new();
        let dir = &trial.state.voices_dir;
        let result = trial.bind().generate(&|event| {
            if event["pct"] == pct {
                let rev = lib::voice_revision(dir, name).unwrap();
                lib::patch_card(dir, name, &rev, &json!({"consent":""})).unwrap();
            }
        });
        assert_eq!(result.unwrap_err(), lib::CHANGED);
    }
}

#[tokio::test]
async fn rejects_unchanged_silent_and_reference_only_computation() {
    for gain in [1.0, 0.0] {
        let mut trial = Trial::new();
        let dir = &trial.state.voices_dir;
        let mut samples = vec![0.25; 48000];
        samples[0] = gain;
        crate::audio::wavio::write_mono_f32(&dir.join("Target.wav"), &samples, 24000).unwrap();
        trial.body["target_revision"] = lib::voice_revision(dir, "Target").unwrap().into();
        assert!(trial.bind().generate(&|_| {}).is_err());
        assert!(!super::super::preview_root(dir).exists());
    }
    let mut trial = Trial::new();
    let dir = &trial.state.voices_dir;
    crate::audio::wavio::write_mono_f32(&dir.join("Source.wav"), &vec![1.0; 48000], 24000).unwrap();
    trial.body["source_revision"] = lib::voice_revision(dir, "Source").unwrap().into();
    trial.body.as_object_mut().unwrap().remove("span");
    assert!(trial.bind().generate(&|_| {}).is_err());
    assert!(!super::super::preview_root(dir).exists());
}

#[tokio::test]
async fn only_heard_preview_can_be_kept_once_as_a_distinct_copy() {
    let trial = Trial::new();
    let state = &trial.state;
    let paths = VoicePaths {
        repo_root: state.repo_root.clone(), models_root: state.models_root.clone(),
        voices_dir: state.voices_dir.clone(),
    };
    tokio::task::spawn_blocking(move || {
        let dir = &paths.voices_dir;
        let original = fs::read(dir.join("Source.wav")).unwrap();
        let target = fs::read(dir.join("Target.wav")).unwrap();
        let result = trial.bind().generate(&|_| {}).unwrap();
        let owner = crate::app::current_actor();
        let id = result["id"].as_str().unwrap();
        let key = result["recipe"]["reference_id"].as_str().unwrap();
        let keep = || compare::keep_selected(&paths, &owner, id, "Copy", None, Some((key, "g1")));
        assert!(keep().is_err());
        assert!(!dir.join("Copy.wav").exists());
        let file = dir.join(".work/listen.wav");
        compare::sample(&paths, &owner, id, &file).unwrap();
        compare::sampled(&paths, &owner, id).unwrap();
        keep().unwrap();
        assert!(keep().is_err());
        assert_eq!(fs::read(dir.join("Copy.wav")).unwrap(), fs::read(file).unwrap());
        let (samples, rate) = crate::audio::wavio::read_mono_f32(&dir.join("Copy.wav")).unwrap();
        assert_eq!(rate, 24000);
        assert_eq!(samples, vec![0.125; 24000]);
        assert_eq!(fs::read(dir.join("Source.wav")).unwrap(), original);
        assert_eq!(fs::read(dir.join("Target.wav")).unwrap(), target);
    }).await.unwrap();
}

#[tokio::test]
async fn cancellation_before_dispatch_and_after_compute_discards_preview() {
    for pct in [25, 90] {
        let trial = Trial::new();
        let binding = trial.bind();
        let (send, ready) = tokio::sync::oneshot::channel();
        let (resume, wait) = std::sync::mpsc::channel();
        let meta = jobs::JobMeta::new(jobs::JobKind::VoiceTransfer, Some("voice:transfer"));
        let queue = &trial.state.jobs;
        let id = queue.enqueue(meta, Box::new(move |_| {
            let send = std::cell::RefCell::new(Some(send));
            binding.generate(&|event| {
                if event["pct"] == pct {
                    send.borrow_mut().take().unwrap().send(()).unwrap();
                    wait.recv_timeout(std::time::Duration::from_secs(5)).unwrap();
                }
            })
        })).await.unwrap();
        ready.await.unwrap();
        queue.cancel(&id).await.unwrap();
        resume.send(()).unwrap();
        assert_eq!(queue.wait(&id, 5).await.unwrap()["status"], "cancelled");
        let root = super::super::preview_root(&trial.state.voices_dir);
        assert!(!root.exists() || fs::read_dir(root).unwrap().next().is_none());
    }
}
