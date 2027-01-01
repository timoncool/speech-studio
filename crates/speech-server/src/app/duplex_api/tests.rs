use super::*;
use axum::{body::Body, extract::Request as HttpRequest, routing::{get, post}, Router};
use tower::ServiceExt;

pub(super) fn api(root: &std::path::Path, sessions: Sessions) -> Router {
    Router::new()
        .route("/speech/listen", post(start).delete(stop))
        .route("/speech/live", get(events))
        .route("/speech/listen/mute", post(mute))
        .route("/speech/listen/playback", post(playback))
        .layer(Extension(sessions))
        .with_state(AppState::new(root))
}

fn external(uri: &str, body: Value, agent: bool) -> HttpRequest {
    let mut request = axum::http::Request::post(uri)
        .header("host","127.0.0.1:8797").header("origin","http://127.0.0.1:8797")
        .header("x-speech-window","main").header("content-type","application/json");
    if agent { request = request.header("x-speech-agent","1"); }
    request.body(Body::from(body.to_string())).unwrap()
}

async fn send(api: &Router, request: HttpRequest, status: StatusCode) -> Value {
    let response = api.clone().oneshot(request).await.unwrap();
    let actual = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), 8192).await.unwrap();
    assert_eq!(actual, status, "{bytes:?}");
    serde_json::from_slice(&bytes).unwrap()
}

#[tokio::test]
async fn classic_and_native_consent() {
    let _slot = crate::listening::recognition::TEST_SLOT.lock().unwrap_or_else(|p| p.into_inner());
    let root = tempfile::tempdir().unwrap();
    let api = api(root.path(), Sessions::default());
    for body in [json!({}), json!({"engine":"parakeet"}), json!({"profile":HARU})] {
        let answer = send(&api, external("/speech/listen",body,true), StatusCode::CONFLICT).await;
        assert_eq!(answer["error"], "mic_off");
    }
    for body in [json!({"profile":HARU,"engine":"parakeet"}), json!({"profile":"unknown"}),
        json!({"profile":HARU,"live_profile":{}}), json!({"profile":HARU,"tool_result":"no"})] {
        let answer = send(&api, external("/speech/listen",body,false), StatusCode::BAD_REQUEST).await;
        assert_eq!(answer["error"], "bad_live_profile");
    }
    let answer = send(&api, external("/speech/listen",json!({"profile":HARU}),false), StatusCode::CONFLICT).await;
    assert_eq!(answer["error"], "mic_off");
    assert!(crate::listening::recording().is_none());
    let owner = AppState::live_player();
    let request = owner.request(8797, Method::POST, "/speech/listen", Some(json!({"profile":HARU}))).unwrap();
    let answer = send(&api, request, StatusCode::CONFLICT).await;
    assert_ne!(answer["error"], "mic_off", "the trusted action must preflight the actual package");
    assert_ne!(answer["error"], "record_failed");
    assert!(crate::listening::recording().is_none());
    owner.0.lock().unwrap().revoked = true;
    assert!(matches!(capture::acquire(&AppState::new(root.path()), &owner, None).await, Err("session_closed")));
    assert!(crate::listening::recording().is_none());
}

#[tokio::test]
async fn missing_native_package() {
    let root = tempfile::tempdir().unwrap();
    let mut state = AppState::new(root.path());
    state.models_root = root.path().join("models");
    std::fs::create_dir_all(&state.models_root).unwrap();
    let settings = state.models_root.join("active.json");
    std::fs::write(&settings, br#"{"live_echo_guard":"gate"}"#).unwrap();
    assert!(matches!(package(&state), Err("owner_gate_unavailable")));
    std::fs::write(&settings, br#"{"live_echo_guard":"duplex"}"#).unwrap();
    assert!(matches!(package(&state), Err("missing_release")));
}

#[tokio::test]
async fn backend_error_ends_the_stream() {
    let root = tempfile::tempdir().unwrap();
    let owner = AppState::live_player();
    let session = Arc::new(Session::new(owner.clone(), "test-input".into()));
    session.output.lock().unwrap().haru = true;
    let api = api(root.path(), Sessions(Arc::new(Mutex::new(Some(session.clone())))));
    session.output.lock().unwrap().error = Some("missing_contract");
    let answer = send(&api, external("/speech/listen",json!({"profile":HARU}),true),StatusCode::CONFLICT).await;
    assert_eq!(answer["reason_code"], "missing_contract");
    let uri = format!("/speech/live?profile={HARU}&session_id={}&epoch={}",session.id,session.epoch);
    let request = owner.request(8797,Method::GET,&uri,None).unwrap();
    let response = api.oneshot(request).await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let bytes = axum::body::to_bytes(response.into_body(), 4096).await.unwrap();
    let events: Vec<Value> = std::str::from_utf8(&bytes).unwrap().lines()
        .filter_map(|line| line.strip_prefix("data:"))
        .map(|data| serde_json::from_str(data).unwrap()).collect();
    assert_eq!(events.len(), 2);
    assert_eq!(events[0]["kind"], "error");
    assert_eq!(events[0]["reason_code"], "missing_contract");
    assert_eq!(events[1]["kind"], "session_end");
    for (index, event) in events.iter().enumerate() {
        assert_eq!(event["seq"], index + 1);
        assert_eq!(event["session_id"], session.id);
        assert!(event["time_ms"].is_u64());
    }
}

#[tokio::test]
async fn owner_receipts_and_boundaries() {
    let root = tempfile::tempdir().unwrap();
    let owner = AppState::live_player();
    let session = Arc::new(Session::new(owner.clone(), "test-input".into()));
    session.output.lock().unwrap().haru = true;
    let api = api(root.path(), Sessions(Arc::new(Mutex::new(Some(session.clone())))));
    let info = send(&api, external("/speech/listen",json!({"profile":HARU}),true), StatusCode::OK).await;
    assert_eq!(info["input_rate"],24000);
    assert_eq!(info["output_rate"],24000);
    assert_eq!(info["session_id"],session.id);
    assert_eq!(info["epoch"],session.epoch);
    let uri = format!("/speech/live?profile={HARU}&session_id={}&epoch={}",session.id,session.epoch);
    let open = |player: &LivePlayer| player.request(8797,Method::GET,&uri,None).unwrap();
    send(&api, open(&AppState::live_player()), StatusCode::FORBIDDEN).await;
    let stream = api.clone().oneshot(open(&owner)).await.unwrap();
    assert_eq!(stream.status(),StatusCode::OK);
    let block = NativeBlock {
        attempt: 1,
        reply: acpp_server::DuplexReply {
            session: acpp_server::DuplexSession { session_id:"internal".into(),epoch:9 },
            reply_id:"one".into(),
        },
    };
    {
        let mut output = session.output.lock().unwrap();
        let start = output.publish(block.clone(),NativeOutput::Start).unwrap();
        assert_eq!(start["kind"],"reply_start");
        assert!(!start.to_string().contains("internal"));
        let pcm = output.publish(block.clone(),NativeOutput::Pcm48 { from:0,samples:vec![0;480] }).unwrap();
        assert_eq!(pcm["sample_rate"],24000);
    }
    let path = "/speech/listen/playback";
    let receipt = |frames: u64| crate::app::tools::Tool::playback_body(&json!({
        "session_id":session.id,"epoch":session.epoch,"reply_id":"one","played_frames":frames
    }));
    let request = |player: &LivePlayer, body| player.request(8797,Method::POST,path,Some(body)).unwrap();
    let played = || session.output.lock().unwrap().reply.as_ref().unwrap().played;
    send(&api,external(path,receipt(20),false),StatusCode::FORBIDDEN).await;
    send(&api,request(&AppState::live_player(),receipt(20)),StatusCode::FORBIDDEN).await;
    let mut agent = request(&owner,receipt(20));
    agent.headers_mut().insert("x-speech-agent","1".parse().unwrap());
    send(&api,agent,StatusCode::FORBIDDEN).await;
    for (key,value) in [("played_frames",json!(-1)),("played_frames",json!(0.5)),("tool_result",json!("x"))] {
        let mut invalid = receipt(20);
        invalid[key] = value;
        send(&api,request(&owner,invalid),StatusCode::BAD_REQUEST).await;
    }
    for (key,value) in [("session_id",json!("other")),("epoch",json!(session.epoch+1)),
        ("reply_id",json!("other")),("played_frames",json!(481))] {
        let mut invalid = receipt(20);
        invalid[key] = value;
        send(&api,request(&owner,invalid),StatusCode::CONFLICT).await;
    }
    assert_eq!(played(),0);
    for count in [240,480] {
        send(&api,request(&owner,receipt(count)),StatusCode::OK).await;
        assert_eq!(played(),count);
        send(&api,request(&owner,receipt(count)),StatusCode::CONFLICT).await;
    }
    send(&api,request(&owner,receipt(479)),StatusCode::CONFLICT).await;
    assert_eq!(played(),480);
    let cut = session.output.lock().unwrap().publish(block.clone(),NativeOutput::Cut { played:480 }).unwrap();
    assert_eq!(cut["kind"],"yield");
    send(&api,request(&owner,receipt(480)),StatusCode::CONFLICT).await;
    let end = session.output.lock().unwrap().publish(block,NativeOutput::End { frames:480 }).unwrap();
    assert_eq!(end["kind"],"reply_end");
    drop(stream);
    send(&api,request(&owner,receipt(480)),StatusCode::CONFLICT).await;
}

#[tokio::test]
async fn owner_can_confirm_the_tail_after_producer_exit() {
    for frames in [0, 480] {
        let root = tempfile::tempdir().unwrap();
        let owner = AppState::live_player();
        let session = Arc::new(Session::new(owner.clone(), "test-input".into()));
        session.output.lock().unwrap().haru = true;
    let api = api(root.path(), Sessions(Arc::new(Mutex::new(Some(session.clone())))));
        session.native.queue_finished_reply("first", frames, true);
        let next = || session.output.lock().unwrap().next(&session.native).unwrap();
        {
            let mut output = session.output.lock().unwrap();
            output.watching = true;
            output.finished = true;
        }
        assert_eq!(next().unwrap()["kind"], "reply_start");
        assert_eq!(next().unwrap()["text"], "answer");
        if frames > 0 { assert_eq!(next().unwrap()["kind"], "pcm"); }
        assert_eq!(next().unwrap()["kind"], "reply_end");
        let request = |count: u64| owner.request(8797, Method::POST, "/speech/listen/playback", Some(json!({
            "session_id":session.id, "epoch":session.epoch, "reply_id":"first", "played_frames":count
        }))).unwrap();
        if frames > 0 {
            assert!(next().is_none());
            send(&api, request(481), StatusCode::CONFLICT).await;
            send(&api, request(240), StatusCode::OK).await;
            assert!(next().is_none());
            assert_eq!(session.output.lock().unwrap().reply.as_ref().unwrap().reported, 240);
            send(&api, request(239), StatusCode::CONFLICT).await;
            send(&api, request(480), StatusCode::OK).await;
        }
        assert_eq!(next().unwrap()["kind"], "session_end");
        send(&api, request(frames as u64), StatusCode::CONFLICT).await;
    }
}

#[tokio::test]
async fn next_reply_waits_for_the_confirmed_tail() {
    let root = tempfile::tempdir().unwrap();
    let owner = AppState::live_player();
    let session = Arc::new(Session::new(owner.clone(), "test-input".into()));
    session.output.lock().unwrap().haru = true;
    let api = api(root.path(), Sessions(Arc::new(Mutex::new(Some(session.clone())))));
    session.output.lock().unwrap().watching = true;
    let next = || session.output.lock().unwrap().next(&session.native).unwrap();
    let receipt = |id: &str, count: u64| owner.request(8797, Method::POST, "/speech/listen/playback", Some(json!({
        "session_id":session.id, "epoch":session.epoch, "reply_id":id, "played_frames":count
    }))).unwrap();
    session.native.queue_finished_reply("first", 3200, false);
    assert_eq!(next().unwrap()["kind"], "reply_start");
    assert_eq!(next().unwrap()["kind"], "text");
    assert_eq!(next().unwrap()["samples"].as_array().unwrap().len(), 3200);
    assert_eq!(next().unwrap()["kind"], "reply_end");
    session.native.queue_finished_reply("second", 100, true);
    assert!(next().is_none());
    send(&api, receipt("first", 1600), StatusCode::OK).await;
    assert!(next().is_none());
    send(&api, receipt("second", 1), StatusCode::CONFLICT).await;
    send(&api, receipt("first", 3200), StatusCode::OK).await;
    let start = next().unwrap();
    assert_eq!(start["kind"], "reply_start");
    assert_eq!(start["reply_id"], "second");
    send(&api, receipt("first", 3200), StatusCode::CONFLICT).await;
    assert_eq!(next().unwrap()["kind"], "text");
    assert_eq!(next().unwrap()["samples"].as_array().unwrap().len(), 100);
    assert_eq!(next().unwrap()["kind"], "reply_end");
    send(&api, receipt("second", 100), StatusCode::OK).await;
    assert_eq!(next().unwrap()["kind"], "session_end");
}

#[tokio::test]
async fn session_mute_and_stop() {
    let root = tempfile::tempdir().unwrap();
    let owner = AppState::live_player();
    let session = Arc::new(Session::new(owner.clone(), "test-input".into()));
    session.output.lock().unwrap().haru = true;
    let api = api(root.path(), Sessions(Arc::new(Mutex::new(Some(session.clone())))));
    let path = "/speech/listen/mute";
    let body = |muted: bool| json!({"session_id":session.id,"epoch":session.epoch,"muted":muted});
    send(&api,external(path,body(true),true),StatusCode::FORBIDDEN).await;
    assert!(!session.native.muted());
    send(&api,owner.request(8797,Method::POST,path,Some(body(true))).unwrap(),StatusCode::OK).await;
    for agent in [true,false] {
        send(&api,external(path,body(false),agent),StatusCode::FORBIDDEN).await;
        assert!(session.native.muted());
    }
    send(&api,owner.request(8797,Method::POST,path,Some(body(false))).unwrap(),StatusCode::OK).await;
    assert!(!session.native.muted());
    let stop = |epoch| owner.request(8797,Method::DELETE,
        &format!("/speech/listen?session_id={}&epoch={epoch}",session.id),None).unwrap();
    send(&api,stop(session.epoch+1),StatusCode::CONFLICT).await;
    let mut forged = stop(session.epoch);
    forged.extensions_mut().remove::<LivePlayer>();
    send(&api,forged,StatusCode::FORBIDDEN).await;
    let mut foreign = stop(session.epoch);
    foreign.extensions_mut().insert(AppState::live_player());
    send(&api,foreign,StatusCode::FORBIDDEN).await;
    assert!(!session.native.stop.load(std::sync::atomic::Ordering::Acquire));
    send(&api,stop(session.epoch),StatusCode::OK).await;
    assert!(session.native.stop.load(std::sync::atomic::Ordering::Acquire));
    send(&api,stop(session.epoch),StatusCode::CONFLICT).await;
}
