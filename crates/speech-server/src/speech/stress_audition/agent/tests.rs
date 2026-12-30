use super::*;
use axum::body::to_bytes;
use std::sync::atomic::{AtomicUsize, Ordering};
use tower::ServiceExt;

const PRIVATE: &str = "private-marker-059";

struct Fixture {
    _root: tempfile::TempDir,
    state: AppState,
    api: axum::Router,
    nonce: String,
    client: Uuid,
}

impl Fixture {
    async fn new(host: Option<Arc<Boundary>>) -> Self {
        let root = tempfile::tempdir().unwrap();
        let workspace = root.path().join("workspace");
        std::fs::create_dir(&workspace).unwrap();
        std::fs::write(workspace.join("acting.json"), br#"{"m1":true,"m2":false}"#).unwrap();
        let state = AppState::new(root.path());
        let mut book = project::from_text(PRIVATE, "замок", "Reader");
        book.settings.lang = "ru".into();
        book.settings.engine = supertonic::ENGINE.into();
        book.settings.normalize = false;
        book.settings.auto_stress = false;
        book.settings.voice = Some("F1".into());
        book.settings.params.seed_mode = "inc".into();
        book.settings.params.seed = 40;
        let block = &mut book.chapters[0].blocks[0];
        block.id = "line".into();
        block.voice = Some("F1".into());
        block.text = "замок".into();
        if let Some(host) = host {
            let paths = api::paths(&state);
            let dir = jobs::takes_dir(&paths, "book");
            std::fs::create_dir_all(&dir).unwrap();
            let file = dir.join("line-3.wav");
            let mut writer = hound::WavWriter::create(&file, hound::WavSpec {
                channels: 1, sample_rate: 24000, bits_per_sample: 16, sample_format: hound::SampleFormat::Int,
            }).unwrap();
            for _ in 0..2400 { writer.write_sample(12i16).unwrap(); }
            writer.finalize().unwrap();
            let key = jobs::block_identity(&paths, &book, &book.chapters[0].blocks[0]).unwrap().render;
            let block = &mut book.chapters[0].blocks[0];
            block.active = Some(3);
            block.takes.push(project::Take {
                n: 3, file: "line-3.wav".into(), bytes: file.metadata().unwrap().len(), duration: 0.1,
                source: "synth".into(), voice: "F1".into(), engine: "supertonic:int8".into(), seed: 42,
                key, text: "замок".into(), native_speed: 1.0, ..Default::default()
            });
            super::super::tests::ROUTER_HOST.set(Some(host));
        }
        storage::save(&workspace, "book", &book).unwrap();
        let api = crate::build_router(state.clone());
        let mut fixture = Self {
            _root: root, state, api, nonce: String::new(), client: Uuid::new_v4(),
        };
        fixture.nonce = fixture.open("one").await;
        let pending = fixture.author("pending", json!({})).await;
        assert_eq!(pending["pending"], json!([]));
        fixture
    }

    async fn open(&self, editor: &str) -> String {
        let req = AppState::author_performance_request(8797, "book", editor, None, None, false).unwrap();
        let response = self.api.clone().oneshot(req).await.unwrap();
        response.headers()["x-acting-nonce"].to_str().unwrap().to_owned()
    }

    async fn author(&self, operation: &str, body: Value) -> Value {
        let req = AppState::author_pronunciation_request(8797, "book", "line", "one", &self.nonce, 1, operation, body).unwrap();
        let response = self.api.clone().oneshot(req).await.unwrap();
        let bytes = to_bytes(response.into_body(), usize::MAX).await.unwrap();
        assert!(!String::from_utf8_lossy(&bytes).contains(PRIVATE));
        serde_json::from_slice(&bytes).unwrap()
    }

    async fn call(&self, id: Uuid, command: Command) -> Value {
        let result = CLIENT.scope((Some(self.state.repo_root.clone()), Some(self.client)),
            self.state.pronunciation_agent(id, command)).await.unwrap();
        for marker in [PRIVATE, "preview_token", "job_id", "engine_text", "dictionary", "path", "nonce"] {
            assert!(!result.to_string().contains(marker));
        }
        result
    }

    async fn propose(&self, id: Uuid, intent: Intent) -> Value {
        let propose = || Command::Propose { pid: "book".into(), bid: "line".into(), revision: 1, intent: intent.clone() };
        let reply = self.call(id, propose()).await;
        assert_eq!(reply["status"], "pending");
        assert!(!reply.to_string().contains("замок"));
        let retry = self.call(id, propose()).await;
        assert_eq!(reply, retry);
        let list = self.author("pending", json!({})).await;
        assert_eq!(list["pending"].as_array().unwrap().len(), 1);
        let item = &list["pending"][0];
        assert_eq!(reply["display_code"], item["display_code"]);
        assert_ne!(reply["request_id"], item["request_id"]);
        json!({"request_id":item["request_id"],"intent":item["intent"]})
    }
}

fn ipa() -> Intent {
    Intent::Ipa { start: 0, end: 5, literal: "замок".into() }
}

#[tokio::test]
async fn private_ipa_is_scoped_and_recoverable() {
    if !crate::mcp::isolated_test("speech::stress_audition::agent::tests::private_ipa_is_scoped_and_recoverable") { return; }
    let fixture = Fixture::new(None).await;
    let id = Uuid::new_v4();
    let decision = fixture.propose(id, ipa()).await;
    assert!(fixture.state.pronunciation_agent(id, Command::Status).await.is_err());
    let conflict = Command::Propose { pid: "book".into(), bid: "line".into(), revision: 1,
        intent: Intent::Stress { take: 3, start: 0, end: 5, literal: "замок".into(), vowel: 1 } };
    assert_eq!(CLIENT.scope((Some(fixture.state.repo_root.clone()), Some(fixture.client)),
        fixture.state.pronunciation_agent(id, conflict)).await.unwrap_err(), "request_conflict");
    for field in ["nonce", "path", "text", "include_local_stress_hints"] {
        let mut forged = json!(ipa());
        forged[field] = json!(PRIVATE);
        assert!(serde_json::from_value::<Intent>(forged).is_err());
    }
    assert_eq!(fixture.call(id, Command::Execute).await["status"], "pending");
    for command in [Command::Status, Command::Execute, Command::Cancel] {
        assert!(CLIENT.scope((Some(fixture.state.repo_root.clone()), Some(Uuid::new_v4())),
            fixture.state.pronunciation_agent(id, command)).await.is_err());
    }
    let nonce = fixture.open("two").await;
    for (editor, pid, token) in [("two", "book", &nonce), ("one", "other", &fixture.nonce)] {
        let request = AppState::author_pronunciation_request(8797, pid, "line", editor, token, 1, "allow", decision.clone()).unwrap();
        assert_eq!(fixture.api.clone().oneshot(request).await.unwrap().status(), StatusCode::FORBIDDEN);
    }
    let mut wrong = decision.clone();
    wrong["intent"]["start"] = json!(1);
    assert_eq!(fixture.author("allow", wrong).await["error"], "request_conflict");
    assert_eq!(fixture.author("allow", decision.clone()).await["status"], "allowed");
    let ready = fixture.call(id, Command::Execute).await;
    assert_eq!(ready["status"], "ready", "{ready}");
    assert_eq!(ready["result"]["selection"]["source"], "замок");
    assert_eq!(fixture.call(id, Command::Status).await, ready);
    assert_eq!(fixture.call(id, Command::Execute).await, ready);
    let lookup = json!({"request_id":decision["request_id"]});
    assert_eq!(fixture.author("owner-status", lookup.clone()).await["status"], "ready");
    assert_eq!(fixture.author("revoke", lookup).await["status"], "revoked");
    let revoked = fixture.call(id, Command::Execute).await;
    assert_eq!(revoked["status"], "revoked");
    assert!(revoked.get("result").is_none());
    assert!(fixture.state.jobs.list(None).await.is_empty());
}

#[tokio::test]
async fn rejection_expiry_and_dictionary_replacement_close_the_grant() {
    if !crate::mcp::isolated_test("speech::stress_audition::agent::tests::rejection_expiry_and_dictionary_replacement_close_the_grant") { return; }
    let fixture = Fixture::new(None).await;
    let id = Uuid::new_v4();
    let proposal = fixture.propose(id, ipa()).await;
    let lookup = json!({"request_id":proposal["request_id"]});
    assert_eq!(fixture.author("reject", lookup).await["status"], "rejected");
    assert_eq!(fixture.call(id, Command::Execute).await["status"], "rejected");
    let id = Uuid::new_v4();
    let decision = fixture.propose(id, ipa()).await;
    assert_eq!(fixture.author("allow", decision).await["status"], "allowed");
    let (base, _) = fixture.state.pronunciation_dictionary().unwrap();
    let request = axum::http::Request::put("/dictionary")
        .header("host", "127.0.0.1:8797").header("content-type", "application/json")
        .header("x-speech-agent", "1").header("x-dictionary-rev", base)
        .body(axum::body::Body::from(json!({"entries":[{"id":"word","find":"cat","say":PRIVATE}]}).to_string())).unwrap();
    assert_eq!(fixture.api.clone().oneshot(request).await.unwrap().status(), StatusCode::OK);
    assert_eq!(fixture.call(id, Command::Execute).await["status"], "stale");
    let id = Uuid::new_v4();
    let decision = fixture.propose(id, ipa()).await;
    assert_eq!(fixture.author("allow", decision).await["status"], "allowed");
    let service = SERVICES.lock().unwrap().iter().find_map(Weak::upgrade).unwrap();
    *service.clock.lock().unwrap() = Some(Instant::now() + TTL);
    assert_eq!(fixture.call(id, Command::Execute).await["status"], "expired");
}

#[derive(Default)]
struct Boundary {
    calls: AtomicUsize,
    entered: tokio::sync::Notify,
    release: std::sync::Condvar,
    finished: Mutex<bool>,
}

impl render::Host for Boundary {
    fn build(&self, _: &jobs::SpeechPaths, _: &project::SpeechProject, _: &project::Block) -> Result<Value, String> {
        Ok(json!({"test":"installed"}))
    }

    fn synth(&self, _: &jobs::SpeechPaths, _: &str, _: &project::SpeechProject, _: &project::Block,
        _: &tts_host::Request, guard: &dyn Fn() -> Result<(), String>) -> Result<tts_host::Synth, String> {
        guard()?;
        self.calls.fetch_add(1, Ordering::SeqCst);
        self.entered.notify_one();
        let (_lock, timeout) = self.release.wait_timeout_while(self.finished.lock().unwrap(),
            Duration::from_secs(10), |done| !*done).unwrap();
        assert!(!timeout.timed_out());
        Err(PRIVATE.into())
    }
}

#[tokio::test]
async fn revoke_before_queue_binding_cancels_only_the_admitted_plan() {
    if !crate::mcp::isolated_test("speech::stress_audition::agent::tests::revoke_before_queue_binding_cancels_only_the_admitted_plan") { return; }
    let host = Arc::new(Boundary::default());
    let fixture = Fixture::new(Some(host.clone())).await;
    let id = Uuid::new_v4();
    let intent = Intent::Stress { take: 3, start: 0, end: 5, literal: "замок".into(), vowel: 1 };
    let decision = fixture.propose(id, intent).await;
    assert_eq!(fixture.author("allow", decision.clone()).await["status"], "allowed");
    let service = SERVICES.lock().unwrap().iter().find_map(Weak::upgrade).unwrap();
    let gate = Arc::new(tokio::sync::Barrier::new(2));
    *service.admission_gate.lock().unwrap() = Some(gate.clone());
    let execute = fixture.call(id, Command::Execute);
    let revoke = async {
        gate.wait().await;
        let lookup = json!({"request_id":decision["request_id"]});
        assert_eq!(fixture.author("revoke", lookup).await["status"], "revoked");
        gate.wait().await;
    };
    let (result, ()) = tokio::time::timeout(Duration::from_secs(10), async {
        tokio::join!(execute, revoke)
    }).await.unwrap();
    assert_eq!(result["status"], "revoked");
    assert_eq!(host.calls.load(Ordering::SeqCst), 0);
    assert!(fixture.state.jobs.list(None).await.is_empty());
}

#[tokio::test]
async fn failed_job_never_replays_or_discloses_host_error() {
    if !crate::mcp::isolated_test("speech::stress_audition::agent::tests::failed_job_never_replays_or_discloses_host_error") { return; }
    let host = Arc::new(Boundary::default());
    *host.finished.lock().unwrap() = true;
    let fixture = Fixture::new(Some(host.clone())).await;
    let id = Uuid::new_v4();
    let intent = Intent::Stress { take: 3, start: 0, end: 5, literal: "замок".into(), vowel: 1 };
    let decision = fixture.propose(id, intent).await;
    assert_eq!(fixture.author("allow", decision).await["status"], "allowed");
    let mut result = fixture.call(id, Command::Execute).await;
    tokio::time::timeout(Duration::from_secs(10), async {
        while result["status"] == "running" {
            tokio::task::yield_now().await;
            result = fixture.call(id, Command::Status).await;
        }
    }).await.unwrap();
    assert_eq!(result["status"], "failed");
    assert_eq!(fixture.call(id, Command::Execute).await, result);
    assert_eq!(host.calls.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn one_job_despite_lost_response_and_revocation_while_running() {
    if !crate::mcp::isolated_test("speech::stress_audition::agent::tests::one_job_despite_lost_response_and_revocation_while_running") { return; }
    let host = Arc::new(Boundary::default());
    let fixture = Fixture::new(Some(host.clone())).await;
    let id = Uuid::new_v4();
    let intent = Intent::Stress { take: 3, start: 0, end: 5, literal: "замок".into(), vowel: 1 };
    let decision = fixture.propose(id, intent).await;
    let mut wrong = decision.clone();
    wrong["intent"]["vowel"] = json!(0);
    assert_eq!(fixture.author("allow", wrong).await["error"], "request_conflict");
    assert_eq!(fixture.author("allow", decision.clone()).await["status"], "allowed");
    let state = fixture.state.clone();
    let client = fixture.client;
    let waiter = tokio::spawn(async move {
        CLIENT.scope((Some(state.repo_root.clone()), Some(client)), state.pronunciation_agent(id, Command::Execute)).await
    });
    tokio::time::timeout(Duration::from_secs(10), host.entered.notified()).await.unwrap();
    waiter.abort();
    assert_eq!(fixture.call(id, Command::Execute).await["status"], "running");
    let lookup = json!({"request_id":decision["request_id"]});
    assert_eq!(fixture.author("revoke", lookup).await["status"], "revoked");
    *host.finished.lock().unwrap() = true;
    host.release.notify_all();
    assert_eq!(fixture.call(id, Command::Status).await["status"], "revoked");
    assert_eq!(host.calls.load(Ordering::SeqCst), 1);
}
