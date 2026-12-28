use super::*;
use crate::jobs::{self, JobKind, JobMeta};
use serde_json::json;
use sha2::{Digest, Sha256};
use std::fs;

const MODEL: &str = "models/asr/primary/a/model.gguf";
const OTHER: &str = "models/asr/secondary/d/model.gguf";
const DLL: &str = "onnxruntime-win-x64-1.31.1/lib/onnxruntime.dll";

fn digest(bytes: &[u8]) -> String {
    Sha256::digest(bytes).iter().map(|b| format!("{b:02x}")).collect()
}

fn catalogue() -> Snapshot {
    let label = json!({"en":"Test","ru":"Тест","zh":"测试","es":"Prueba","fr":"Test","pt":"Teste"});
    let mut files = Vec::new();
    let mut units = Vec::new();
    for (id, protocol, _path, versions) in [
        ("primary", "parakeet-tdt-v3", MODEL, "abc"),
        ("secondary", "parakeet-tdt-v3", OTHER, "de"),
    ] {
        let mut releases = Vec::new();
        for (i, version) in versions.chars().enumerate() {
            let version = version.to_string();
            files.push(json!({"file_id":version,"role":"weights","root":"models","path":format!("asr/{id}/{version}/model.gguf"),
                "url":"https://example.org/private","bytes":1,"sha256":digest(version.as_bytes()),"extract":"none"}));
            let needs = if version == "e" { vec![json!({"unit_id":"primary","release_id":"a","abi":"gguf"})] } else { vec![] };
            releases.push(json!({"release_id":version,"version":version,"order":i+1,"protocol":protocol,"abi":"gguf",
                "builds":[{"os":"any","arch":"any","backend":"any","variant":"q8_0","needs":needs,
                    "roles":[{"role":"weights","file_id":version}]}]}));
        }
        units.push(json!({"unit_id":id,"kind":"model","family":"analysis","label":label,"releases":releases}));
    }
    files.push(json!({"file_id":"rt","role":"runtime","root":"runtime","path":"_ort.zip",
        "url":"https://example.org/archive","bytes":9,"sha256":"f".repeat(64),"extract":"tree",
        "contents":[{"path":DLL,"role":"library","bytes":1,"sha256":digest(b"r")}]}));
    units.push(json!({"unit_id":"onnxruntime","kind":"runtime","family":"runtime","label":label,
        "releases":[{"release_id":"r","version":"1","order":1,"protocol":"onnxruntime","abi":"1.31.1",
            "builds":[{"os":"windows","arch":std::env::consts::ARCH,"backend":"cpu","variant":"cpu",
                "roles":[{"role":"runtime","file_id":"rt"}]}]}]}));
    Snapshot::fixture(serde_json::from_value(json!({"format":1,"files":files,"units":units})).unwrap())
}

fn plan(owner: &Arc<Sessions>, version: &str, action: Action) -> Plan {
    let unit = match version { "d" | "e" => "secondary", "r" => "onnxruntime", _ => "primary" };
    owner.prepare(Request { unit_id: unit.into(), release_id: version.into(),
        variant: if version == "r" { "cpu" } else { "q8_0" }.into(), digest: owner.catalogue().digest(),
        action, offline: true }).unwrap()
}

fn write(root: &Path, path: &str, value: &str) {
    let path = root.join(path);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, value).unwrap();
}

fn studio() -> (tempfile::TempDir, crate::AppState) {
    let dir = tempfile::tempdir().unwrap();
    let state = crate::AppState::new(dir.path());
    *state.sessions.fixture.lock().unwrap() = Some(catalogue());
    write(dir.path(), MODEL, "a");
    plan(&state.sessions, "a", Action::Update).execute(&state.downloads).unwrap();
    (dir, state)
}

#[tokio::test]
async fn queue_pins_closure_until_unload_and_last_manual_choice_wins() {
    let (dir, state) = studio();
    let sessions = &state.sessions;
    let (send, started) = tokio::sync::oneshot::channel();
    let (release, wait) = std::sync::mpsc::channel();
    let (_, done) = state.jobs.enqueue_awaitable(JobMeta::new(JobKind::Analyze, None), Box::new(move |_| {
        let snapshot = jobs::current_components().unwrap();
        let lease = snapshot.acquire("primary").unwrap();
        assert!(send.send(lease).is_ok());
        wait.recv_timeout(std::time::Duration::from_secs(10)).unwrap();
        let lease = snapshot.acquire("primary").unwrap();
        assert_eq!(fs::read(lease.lookup(MODEL).unwrap()).unwrap(), b"a");
        Ok(json!(true))
    })).await.unwrap();
    let lease = started.await.unwrap();
    let b = plan(sessions, "b", Action::Update);
    write(dir.path(), "models/asr/primary/b/model.gguf", "b");
    b.execute(&state.downloads).unwrap();
    b.execute(&state.downloads).unwrap();
    assert_eq!(b.status().unwrap().pending, Some(b.receipt.key.clone()));
    write(dir.path(), OTHER, "d");
    let independent = plan(sessions, "d", Action::Update);
    independent.execute(&state.downloads).unwrap();
    assert_eq!(independent.status().unwrap().selected, Some(independent.receipt.key));
    write(dir.path(), "models/asr/primary/c/model.gguf", "c");
    let c = plan(sessions, "c", Action::Update);
    c.execute(&state.downloads).unwrap();
    assert!(b.execute(&state.downloads).is_err());
    release.send(()).unwrap();
    assert_eq!(done.await.unwrap().unwrap(), true);
    assert!(model_storage::reserve(dir.path()).is_err());
    assert!(state.downloads.begin_mutation(Some(&["primary".into()])).is_err());
    assert_eq!(c.status().unwrap().selected.as_deref(), Some(lease.generation()));
    assert!(lease.lookup("../active.json").is_err());
    lease.confirm(lease.generation(), true).unwrap();
    drop(lease);
    assert!(model_storage::reserve(dir.path()).is_ok());
    assert_eq!(c.status().unwrap().selected, Some(c.receipt.key.clone()));
    let a = plan(sessions, "a", Action::Rollback);
    a.execute(&state.downloads).unwrap();
    let status = a.status().unwrap();
    assert_eq!(status.selected, Some(a.receipt.key.clone()));
    let safe = serde_json::to_string(&status).unwrap();
    assert!(!safe.contains("private") && !safe.contains("models/"));
    assert_eq!(fs::read(dir.path().join(MODEL)).unwrap(), b"a");
}

#[tokio::test]
async fn wrong_digest_wrong_bytes_hold_and_shared_dependency() {
    let (dir, state) = studio();
    let sessions = &state.sessions;
    let b = plan(sessions, "b", Action::Update);
    let mut wrong = b.intent.request.clone();
    wrong.digest = [0; 32];
    assert!(sessions.prepare(wrong).is_err());
    write(dir.path(), "models/asr/primary/b/model.gguf", "x");
    assert!(b.execute(&state.downloads).is_err());
    assert!(!b.status().unwrap().verified);
    plan(sessions, "a", Action::Hold).execute(&state.downloads).unwrap();
    write(dir.path(), "models/asr/primary/b/model.gguf", "b");
    assert!(plan(sessions, "b", Action::Update).execute(&state.downloads).is_err());
    plan(sessions, "a", Action::Unhold).execute(&state.downloads).unwrap();
    write(dir.path(), MODEL, "a");
    write(dir.path(), "models/asr/secondary/e/model.gguf", "e");
    plan(sessions, "e", Action::Update).execute(&state.downloads).unwrap();
    assert!(plan(sessions, "b", Action::Select).execute(&state.downloads).is_err());
    assert!(b.status().unwrap().verified);
    assert_eq!(fs::read(dir.path().join(MODEL)).unwrap(), b"a");
}

#[tokio::test]
async fn panic_and_cancellation_release_job_leases() {
    let (dir, state) = studio();
    for panic in [true, false] {
        let (send, started) = tokio::sync::oneshot::channel();
        let (id, done) = state.jobs.enqueue_awaitable(JobMeta::new(JobKind::Analyze, None), Box::new(move |_| {
            let _lease = jobs::current_components().unwrap().acquire("primary").unwrap();
            send.send(()).unwrap();
            if panic { panic!("controlled"); }
            while !jobs::cancelled() { std::thread::yield_now(); }
            Err(jobs::CANCELLED.into())
        })).await.unwrap();
        started.await.unwrap();
        if !panic { state.jobs.cancel(&id).await.unwrap(); }
        assert!(done.await.unwrap().is_err());
        assert!(model_storage::reserve(dir.path()).is_ok());
        assert!(plan(&state.sessions, "a", Action::Select).status().unwrap().in_use.is_empty());
    }
}

#[tokio::test]
async fn resident_survives_terminal_and_recovery_uses_only_durable_intent() {
    let (dir, state) = studio();
    let lease = state.sessions.pin().unwrap().acquire("primary").unwrap();
    lease.confirm(lease.generation(), false).unwrap();
    drop(lease);
    write(dir.path(), "models/asr/primary/b/model.gguf", "b");
    let b = plan(&state.sessions, "b", Action::Update);
    b.execute(&state.downloads).unwrap();
    assert!(b.status().unwrap().restart_required);
    assert!(model_storage::reserve(dir.path()).is_err());
    speech_setup::recover_installation(dir.path(), &dir.path().join("models")).unwrap();
    let restarted = Sessions::open(dir.path());
    *restarted.fixture.lock().unwrap() = Some(catalogue());
    restarted.drain(true).unwrap();
    assert_eq!(plan(&restarted, "b", Action::Select).status().unwrap().selected, Some(b.receipt.key));
}

#[cfg(windows)]
#[tokio::test]
async fn runtime_waits_for_startup_and_checks_members() {
    let (dir, state) = studio();
    let runtime = plan(&state.sessions, "r", Action::Update);
    let path = format!("models/runtime/{DLL}");
    write(dir.path(), &path, "x");
    assert!(runtime.execute(&state.downloads).is_err());
    write(dir.path(), &path, "r");
    runtime.execute(&state.downloads).unwrap();
    assert!(runtime.status().unwrap().restart_required);
    state.sessions.drain(false).unwrap();
    assert!(runtime.status().unwrap().selected.is_none());
    state.sessions.drain(true).unwrap();
    assert_eq!(runtime.status().unwrap().selected, Some(runtime.receipt.key));
}
