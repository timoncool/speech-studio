use super::*;
use super::super::{Action, Request as Package, Snapshot};
use crate::jobs::{self, JobKind, JobMeta};
use crate::model_storage;
use serde_json::json;
use std::{fs, time::Duration};

fn studio() -> (tempfile::TempDir, crate::AppState) {
    let root = tempfile::tempdir().unwrap();
    let app = crate::AppState::new(root.path());
    let catalogue = json!({
        "format":1,
        "files":[{"file_id":"a","role":"weights","root":"models","path":"asr/primary/a/model.gguf",
            "url":"https://example.org/a","bytes":1,"extract":"none",
            "sha256":"ca978112ca1bbdcafac231b39a23dc4da786eff8147c4e72b9807785afee48bb"}],
        "units":[{"unit_id":"primary","kind":"model","family":"analysis",
            "label":{"en":"Test","ru":"Тест","zh":"测试","es":"Prueba","fr":"Test","pt":"Teste"},
            "releases":[{"release_id":"a","version":"a","order":1,"protocol":"parakeet-tdt-v3","abi":"gguf",
                "builds":[{"os":"any","arch":"any","backend":"any","variant":"q8_0","needs":[],
                    "roles":[{"role":"weights","file_id":"a"}]}]}]}]
    });
    *app.sessions.fixture.lock().unwrap() = Some(Snapshot::fixture(serde_json::from_value(catalogue).unwrap()));
    fs::create_dir_all(root.path().join("models/asr/primary/a")).unwrap();
    fs::write(root.path().join("models/asr/primary/a/model.gguf"), "a").unwrap();
    app.sessions.prepare(Package {
        unit_id: "primary".into(), release_id: "a".into(), variant: "q8_0".into(),
        digest: app.sessions.catalogue().digest(), action: Action::Update, offline: true,
    }).unwrap().execute(&app.downloads).unwrap();
    (root, app)
}

fn probe(target: &str) -> Result<Resources> {
    let pool = match target {
        "cuda-a" | "vk-a" => Pool::Fixture(1),
        "cuda-b" => Pool::Fixture(2),
        "uma" | "cpu" => Pool::System,
        _ => anyhow::bail!("device_missing"),
    };
    Ok(Resources { target: target.into(), pool, ram: Some(100), vram: Some(100), device: None })
}

fn request(route: &str, target: &str) -> Request {
    Request { route_id: route.into(), unit: "primary".into(), requested_target_id: target.into(), automatic: false }
}

fn candidate(s: &Sessions, target: &str) -> Candidate {
    Candidate {
        target_id: target.into(), release_id: "a".into(), abi: "gguf".into(),
        digest: s.catalogue().digest(), expires: Instant::now() + Duration::from_secs(60),
        requirements: Requirements { ram: 10, vram: 60, estimate: Some(u64::MAX) },
        process_slot: None, fixed_dll: false,
    }
}

fn plan(s: &Sessions, route: &str, target: &str) -> Assignment {
    let revision = s.request_device(request(route, target)).unwrap();
    s.prepare_device(route, revision, candidate(s, target), probe).unwrap()
}

#[tokio::test]
async fn profile_plan_is_invisible_until_confirmed_and_cannot_be_replayed() {
    let (_dir, app) = studio();
    let s = &app.sessions;
    let entry = acpp_server::ModelEntry::audio8_tts(crate::engines::acpp::AUDIO8, std::path::Path::new("fixture"));
    let mut row = json!({
        "engine":"audio.cpp", "family":entry.family, "model":entry.id, "mode":entry.mode, "task":entry.task,
        "planned_backend":"cpu", "backend":"cpu", "installed":true, "available":true,
        "running":true, "usable":true, "request_params":["seed"], "release_id":"a", "abi":"gguf",
        "plannedTargetId":"cpu", "requestedTargetId":"cpu",
        "targets":[{"targetId":"cpu","kind":"cpu","backend":"cpu","state":"ready"}]
    });
    let route = profiles::route_id(&row);
    row["route_id"] = json!(route);
    let routes = [row];
    let selection: ProfileSelection = serde_json::from_value(json!({
        "route_id":route, "targetId":"cpu", "request":{"seed":1}
    })).unwrap();
    let revision = s.request_device(request(&route, "cpu")).unwrap();
    let proposal = s.prepare_device_plan(&routes, &selection, revision, candidate(s, "cpu"), probe).unwrap();
    let before = s.pin().unwrap();
    assert!(before.device(&route).is_err());
    let mut other = selection.clone();
    other.request.insert("seed".into(), profiles::Parameter::Integer(2));
    let id = proposal.plan_id();
    assert_eq!(s.confirm_device_plan(id, &routes, &other).err().unwrap().to_string(), "profile_changed");
    assert!(s.device_status(&route).unwrap().planned.is_none());
    s.confirm_device_plan(id, &routes, &selection).unwrap();
    assert!(before.device(&route).is_err());
    assert_eq!(s.confirm_device_plan(id, &routes, &selection).err().unwrap().to_string(), "selection_changed");
    // A slow book must not lose the route when the preview deadline passes.
    s.access(|live| {
        live.devices.plans.get_mut(&route).unwrap().candidate.expires = Instant::now() - Duration::from_secs(10);
        Ok(())
    }).unwrap();
    let lease = s.pin().unwrap().start_device(&route, probe).unwrap();
    assert_eq!(lease.assignment().plan_id(), id);
    assert_eq!(lease.assignment().profile(), proposal.profile());
    lease.confirm("cpu", &proposal.generation).unwrap();
    assert!(!s.device_status(&route).unwrap().pending);
}

#[tokio::test]
async fn identical_cards_share_model_not_budget_and_cuda_vulkan_race() {
    let (_dir, app) = studio();
    let s = &app.sessions;
    for target in ["cuda-a", "vk-a", "cuda-b"] { plan(s, target, target); }
    let barrier = Arc::new(std::sync::Barrier::new(2));
    let threads = ["cuda-a", "vk-a"].map(|route| {
        let snapshot = s.pin().unwrap();
        let barrier = barrier.clone();
        std::thread::spawn(move || snapshot.start_device(route, |target| {
            barrier.wait();
            probe(target)
        }))
    });
    let mut results = threads.map(|thread| thread.join().unwrap());
    results.sort_by_key(Result::is_err);
    let [winner, loser] = results;
    let winner = winner.unwrap();
    assert_eq!(loser.err().unwrap().to_string(), "insufficient_vram");
    let _other = s.pin().unwrap().start_device("cuda-b", probe).unwrap();
    winner.materialized(10, 60).unwrap();
    plan(s, "next", "cuda-a");
    let _next = s.pin().unwrap().start_device("next", |target| {
        Ok(Resources { vram: Some(60), ..probe(target)? })
    }).unwrap();
}

#[tokio::test]
async fn uma_and_cpu_use_ram_and_start_rechecks_both_limits() {
    let (dir, app) = studio();
    let s = &app.sessions;
    plan(s, "gpu", "cuda-a");
    for (ram, vram, error) in [(9, 100, "insufficient_ram"), (100, 59, "insufficient_vram")] {
        assert_eq!(s.pin().unwrap().start_device("gpu", |target| {
            Ok(Resources { ram: Some(ram), vram: Some(vram), ..probe(target)? })
        }).err().unwrap().to_string(), error);
        assert!(model_storage::reserve(dir.path()).is_ok());
    }
    plan(s, "uma", "uma");
    let _uma = s.pin().unwrap().start_device("uma", probe).unwrap();
    let revision = s.request_device(request("cpu", "cpu")).unwrap();
    let mut cpu = candidate(s, "cpu");
    cpu.requirements.ram = 31;
    cpu.requirements.vram = 0;
    assert_eq!(s.prepare_device("cpu", revision, cpu, probe).err().unwrap().to_string(), "insufficient_ram");
}

#[tokio::test]
async fn carried_job_before_unload_and_deferred_switch() {
    let (dir, app) = studio();
    let s = &app.sessions;
    let a = plan(s, "voice", "cuda-a");
    let (send, receive) = tokio::sync::oneshot::channel();
    let (_, done) = app.jobs.enqueue_awaitable(JobMeta::new(JobKind::Synth, None), Box::new(move |_| {
        let snapshot = jobs::current_components().unwrap();
        let lease = snapshot.start_device("voice", probe).unwrap();
        lease.confirm("cuda-a", &a.generation).unwrap();
        assert!(send.send((lease, jobs::carry_current())).is_ok());
        Ok(json!(true))
    })).await.unwrap();
    done.await.unwrap().unwrap();
    let (lease, carry) = receive.await.unwrap();
    plan(s, "voice", "cuda-b");
    std::thread::spawn(move || {
        let _entered = carry();
        assert_eq!(jobs::current_components().unwrap().device("voice").unwrap().token, a.token);
    }).join().unwrap();
    let status = s.device_status("voice").unwrap();
    assert!(status.pending && !status.restart);
    assert_eq!(status.running[0].candidate.target_id, "cuda-a");
    assert_eq!(status.planned.unwrap().candidate.target_id, "cuda-b");
    assert_eq!(s.pin().unwrap().start_device("voice", probe).err().unwrap().to_string(), "busy");
    assert!(model_storage::reserve(dir.path()).is_err());
    drop(lease);
    assert!(model_storage::reserve(dir.path()).is_ok());
    let b = s.pin().unwrap().start_device("voice", probe).unwrap();
    b.confirm("cuda-b", b.component().generation()).unwrap();
    assert!(!s.device_status("voice").unwrap().pending);
    let revision = b.assignment().revision;
    let rollback = s.rollback_device("voice", revision).unwrap();
    assert_eq!(s.rollback_device("voice", revision).unwrap_err().to_string(), "selection_changed");
    s.prepare_device("voice", rollback, candidate(s, "cuda-a"), probe).unwrap();
    assert_eq!(s.pin().unwrap().start_device("voice", probe).err().unwrap().to_string(), "busy");
    drop(b);
    let restored = s.pin().unwrap().start_device("voice", probe).unwrap();
    restored.confirm("cuda-a", restored.component().generation()).unwrap();
    assert!(!s.device_status("voice").unwrap().pending);
}

#[tokio::test]
async fn late_b_cannot_replace_a_or_c_and_restart_does_not_replay_liveness() {
    let (dir, app) = studio();
    let s = &app.sessions;
    for target in ["cuda-a", "cpu"] {
        let a = plan(s, "voice", "cuda-a");
        let lease = s.pin().unwrap().start_device("voice", probe).unwrap();
        lease.confirm("cuda-a", &a.generation).unwrap();
        drop(lease);
        let b = plan(s, "voice", "cuda-b");
        let stale = s.pin().unwrap().start_device("voice", probe).unwrap();
        plan(s, "voice", target);
        assert_eq!(stale.confirm("cuda-b", &b.generation).unwrap_err().to_string(), "selection_changed");
        drop(stale);
        let status = s.device_status("voice").unwrap();
        assert_eq!(status.requested.confirmed.unwrap().requested_target_id, "cuda-a");
        assert_eq!(status.requested.request.requested_target_id, target);
    }
    let revision = s.request_device(request("voice", "missing")).unwrap();
    let reopened = Sessions::open(dir.path());
    *reopened.fixture.lock().unwrap() = Some(s.catalogue());
    let error = reopened.prepare_device("voice", revision, candidate(&reopened, "missing"), probe).err().unwrap();
    assert_eq!(error.to_string(), "device_missing");
    let status = reopened.device_status("voice").unwrap();
    assert!(status.running.is_empty() && status.planned.is_none() && status.pending);
    assert_eq!(status.requested.request.requested_target_id, "missing");
    assert!(model_storage::reserve(dir.path()).is_ok());
}

#[tokio::test]
async fn panic_cancel_and_fixed_restart() {
    let (dir, app) = studio();
    let s = &app.sessions;
    for name in ["voice.wav", "project.json"] { fs::write(dir.path().join(name), "original").unwrap(); }
    for panic in [true, false] {
        let a = plan(s, "voice", "cuda-a");
        let (send, started) = tokio::sync::oneshot::channel();
        let (id, done) = app.jobs.enqueue_awaitable(JobMeta::new(JobKind::Synth, None), Box::new(move |_| {
            let lease = jobs::current_components().unwrap().start_device("voice", probe).unwrap();
            send.send(()).unwrap();
            if panic { panic!("controlled"); }
            while !jobs::cancelled() { std::thread::yield_now(); }
            assert!(lease.confirm("cuda-a", &a.generation).is_err());
            Err(jobs::CANCELLED.into())
        })).await.unwrap();
        started.await.unwrap();
        if !panic { app.jobs.cancel(&id).await.unwrap(); }
        assert!(done.await.unwrap().is_err());
        assert!(model_storage::reserve(dir.path()).is_ok());
        assert!(s.device_status("voice").unwrap().running.is_empty());
    }
    for name in ["voice.wav", "project.json", "models/asr/primary/a/model.gguf"] {
        assert_eq!(fs::read_to_string(dir.path().join(name)).unwrap(), if name.starts_with("models") { "a" } else { "original" });
    }
    let revision = s.request_device(request("voice", "cuda-a")).unwrap();
    let mut fixed = candidate(s, "cuda-a");
    fixed.fixed_dll = true;
    let a = s.prepare_device("voice", revision, fixed, probe).unwrap();
    let lease = s.pin().unwrap().start_device("voice", probe).unwrap();
    lease.confirm("cuda-a", &a.generation).unwrap();
    drop(lease);
    plan(s, "voice", "cuda-b");
    assert!(s.device_status("voice").unwrap().restart);
    assert_eq!(s.pin().unwrap().start_device("voice", probe).err().unwrap().to_string(), "restart_required");
}
