use super::*;

const REFERENCE: &str = "/voices/transfer/reference";
const KEEP: &str = "/voices/transfer/keep";
const SUGGEST: &str = "/voices/transfer/suggest";

fn action(op: &str, request: &Value) -> Value {
    json!({"operation":op, "body":{"id":request["request_id"]}})
}

fn reference() -> Value {
    json!({"action":"prepare","request_author":true, "name":"A", "source":"current",
        "span":{"start":0,"end":16000}, "lang":"en","draft":"Source"})
}

fn follow(op: &str, request: &Value) -> Value {
    json!({"action":op,"request_id":request["request_id"]})
}

#[tokio::test]
async fn private_trial_is_reviewed_by_the_author_exactly_once() {
    let (temp, p) = crate::voices::ref_selection::tests::fixture();
    let mut state = AppState::new(temp.path());
    state.voices_dir = p.voices_dir.clone();
    state.models_root = p.models_root.clone();
    let inbox = Inbox::default();
    let key = Uuid::new_v4();
    let actor = format!("transfer:{key}");
    let request = |route: &'static str, body| inbox.handle(&state, key, route, body, actor.clone());
    let ticket = request(REFERENCE, reference()).await.unwrap();
    let pending = inbox.pending().unwrap();
    assert!(pending["requests"][0]["reference_id"].is_null());
    inbox
        .author(&state, action("approve", &ticket))
        .await
        .unwrap();
    let ready = request(REFERENCE, follow("status", &ticket)).await.unwrap();
    let id = ready["reference_id"].as_str().unwrap();
    let trial = crate::app::RequestContext::new(actor.clone(), None)
        .run(async { compare::test_trial(&p, id, "ref_text", 77) })
        .await;
    let save = json!({"action":"prepare", "request_author":true, "name":"Chosen", "id":trial,
        "reference_id":id, "generation":ready["generation"]});
    let mut wrong = save.clone();
    wrong["generation"] = json!("wrong");
    assert!(request(KEEP, wrong).await.is_err());
    let first = request(KEEP, save.clone()).await.unwrap();
    // A tool fetching its own generated WAV is not an author audition.
    compare::sampled(&p, &actor, &trial).unwrap();
    assert!(inbox
        .author(&state, action("approve", &first))
        .await
        .is_err());
    inbox.author(&state, action("audio", &first)).await.unwrap();
    inbox
        .author(&state, action("reject", &first))
        .await
        .unwrap();
    assert!(inbox
        .author(&state, action("approve", &first))
        .await
        .is_err());
    assert_eq!(
        request(KEEP, follow("status", &first)).await.unwrap()["status"],
        "rejected"
    );
    assert!(!state.voices_dir.join("Chosen.wav").exists());
    let chosen = request(KEEP, save.clone()).await.unwrap();
    assert!(inbox
        .author(&state, action("approve", &chosen))
        .await
        .is_err());
    let wav = inbox
        .author(&state, action("audio", &chosen))
        .await
        .unwrap();
    let audio = base64::engine::general_purpose::STANDARD
        .decode(wav["wav"].as_str().unwrap())
        .unwrap();
    let approval = action("approve", &chosen);
    let (a, b) = tokio::join!(
        inbox.author(&state, approval.clone()),
        inbox.author(&state, approval)
    );
    assert_ne!(a.is_ok(), b.is_ok(), "{a:?} {b:?}");
    // A library voice uses the studio's 44.1 kHz loudness normalization.
    // Normalize the independently decoded author audition and compare it to the saved file.
    let check = tempfile::tempdir().unwrap();
    let source = check.path().join("heard.wav");
    let expected = check.path().join("expected.wav");
    std::fs::write(&source, audio).unwrap();
    lib::normalize_reference(&source, &expected).unwrap();
    let digest = |path| blake3::hash(&std::fs::read(path).unwrap());
    assert_eq!(digest(state.voices_dir.join("Chosen.wav")), digest(expected));
    let result = request(KEEP, follow("status", &chosen)).await.unwrap();
    assert_eq!(
        result,
        json!({"status":"done","request_id":chosen["request_id"],"saved":true,"name":"Chosen"})
    );
    assert!(request(KEEP, save).await.is_err());
}

#[tokio::test]
async fn stale_cut_expiry_and_cancellation_never_publish_a_reference() {
    let (temp, p) = crate::voices::ref_selection::tests::fixture();
    let mut state = AppState::new(temp.path());
    state.voices_dir = p.voices_dir.clone();
    state.models_root = p.models_root.clone();
    let inbox = Inbox::default();
    let key = Uuid::new_v4();
    let request = |body| inbox.handle(&state, key, REFERENCE, body, format!("transfer:{key}"));
    let old = request(reference()).await.unwrap();
    {
        let id = Uuid::parse_str(old["request_id"].as_str().unwrap()).unwrap();
        inbox.items.lock().unwrap().get_mut(&id).unwrap().deadline = Instant::now();
    }
    assert!(inbox.author(&state, action("approve", &old)).await.is_err());
    assert!(request(follow("status", &old)).await.is_err());
    let cancelled = request(reference()).await.unwrap();
    assert_eq!(
        request(follow("cancel", &cancelled)).await.unwrap()["status"],
        "cancelled"
    );
    assert!(inbox
        .author(&state, action("approve", &cancelled))
        .await
        .is_err());
    let stale = request(reference()).await.unwrap();
    std::fs::write(p.voices_dir.join("A.txt"), "Changed").unwrap();
    assert!(inbox.author(&state, action("audio", &stale)).await.is_err());
    assert!(inbox
        .author(&state, action("approve", &stale))
        .await
        .is_err());
    let result = request(follow("status", &stale)).await.unwrap();
    assert_eq!(
        result,
        json!({"request_id":stale["request_id"],"status":"failed"})
    );
}

#[tokio::test]
async fn changed_recipient_cannot_receive_the_reviewed_text() {
    let root = tempfile::tempdir().unwrap();
    let mut state = AppState::new(root.path());
    state.models_root = root.path().join("models");
    std::fs::create_dir_all(&state.models_root).unwrap();
    let server = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = format!("http://{}", server.local_addr().unwrap());
    let config = |model: &str| {
        std::fs::write(
            state.models_root.join("active.json"),
            json!({"srv_url":address,"srv_llm":model}).to_string(),
        )
        .unwrap()
    };
    config("reviewed");
    let inbox = Inbox::default();
    let key = Uuid::new_v4();
    let request = |body| inbox.handle(&state, key, SUGGEST, body, format!("transfer:{key}"));
    let proposed = request(json!({"action":"prepare","request_author":true,"input":{
        "operation":"punctuate","text":"Private excerpt","provider":"server"
    }}))
    .await
    .unwrap();
    assert!(!proposed.to_string().contains(&address));
    let view = inbox.pending().unwrap();
    assert_eq!(view["requests"][0]["recipient"]["model"], "reviewed");
    assert!(!view.to_string().contains("token"));
    config("changed");
    let blocked = inbox.author(&state, action("approve", &proposed));
    tokio::select! {
        sent=server.accept()=>panic!("recipient contacted: {sent:?}"),
        result=blocked=>assert!(result.is_err()),
        _=tokio::time::sleep(Duration::from_secs(3))=>panic!("review did not terminate"),
    }
    assert_eq!(
        request(follow("status", &proposed)).await.unwrap()["status"],
        "failed"
    );
    assert!(inbox
        .author(&state, action("approve", &proposed))
        .await
        .is_err());
}
