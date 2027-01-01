use super::*;
use axum::body::Body;
use std::sync::atomic::Ordering;

fn fixture(root: &std::path::Path, profile: &str) -> (NativeDuplex, Arc<Session>, Value) {
    let bridge = NativeDuplex::new();
    let session = Arc::new(Session::new(bridge.owner.clone(), "fixture".into()));
    session.output.lock().unwrap().haru = profile == HARU;
    let sessions = Sessions(Arc::new(Mutex::new(Some(session.clone()))));
    bridge.owner.0.lock().unwrap().router = Some(super::super::tests::api(root, sessions));
    let key = json!({"session_id":session.id,"epoch":session.epoch});
    (bridge, session, key)
}

#[tokio::test]
async fn real_stream_and_tail() {
    fn send_sync<T: Send + Sync>() {}
    fn send<T: Send>(_: T) {}
    send_sync::<NativeDuplex>();
    for profile in [HARU] {
        let root = tempfile::tempdir().unwrap();
        let (bridge, session, key) = fixture(root.path(), profile);
        send(bridge.call("next", key.clone()));
        send(bridge.close());
        assert!(bridge.call("start", json!({"profile":profile,"engine":"haru"})).await.is_err());
        let started = bridge.call("start", json!({"profile":profile})).await.unwrap();
        assert_eq!(started["session_id"], key["session_id"]);
        let mut open = key.clone();
        open["profile"] = json!(profile);
        assert_eq!(bridge.call("open", open.clone()).await.unwrap(), json!({"ok":true}));
        assert!(bridge.call("open", open).await.is_err());
        let mut mute = key.clone();
        mute["toggle"] = json!(true);
        assert_eq!(bridge.call("mute", mute).await.unwrap()["muted"], true);
        session.native.queue_finished_reply("one", 3200, true);
        session.output.lock().unwrap().finished = true;
        for (index, kind) in ["reply_start", "text", "pcm", "reply_end"].iter().enumerate() {
            let event = bridge.call("next", key.clone()).await.unwrap();
            assert_eq!(event["kind"], *kind);
            assert_eq!(event["seq"], index + 1);
            if *kind == "pcm" {
                assert_eq!(event["samples"].as_array().unwrap().len(), 3200);
                assert_eq!(event["sample_rate"], 24000);
            }
        }
        let mut receipt = key.clone();
        receipt["reply_id"] = json!("one");
        receipt["played_frames"] = json!(3200);
        assert!(bridge.call("playback", receipt.clone()).await.is_err());
        receipt["interrupted"] = json!(false);
        assert_eq!(bridge.call("playback", receipt).await.unwrap()["played_frames"], 3200);
        assert_eq!(bridge.call("next", key.clone()).await.unwrap()["kind"], "session_end");
        assert!(bridge.call("next", key.clone()).await.is_err());
        assert_eq!(bridge.call("stop", key).await.unwrap()["stopped"], true);
    }
}

#[tokio::test]
async fn revoke_before_open_or_during_pull() {
    for action in ["before", "close", "stop"] {
        let root = tempfile::tempdir().unwrap();
        let (bridge, session, key) = fixture(root.path(), HARU);
        let start = || bridge.call("start", json!({"profile":HARU}));
        start().await.unwrap();
        if action == "before" {
            bridge.close().await;
        } else {
            let mut open = key.clone();
            open["profile"] = json!(HARU);
            bridge.call("open", open).await.unwrap();
            let mut pending = Box::pin(bridge.call("next", key.clone()));
            assert!(futures_util::poll!(&mut pending).is_pending());
            assert_eq!(bridge.call("next", key.clone()).await.unwrap_err(), "busy");
            let mut stale = key.clone();
            stale["epoch"] = json!(session.epoch + 1);
            assert!(bridge.call("stop", stale).await.is_err());
            assert!(!session.native.stop.load(Ordering::Acquire));
            if action == "stop" {
                bridge.call("stop", key).await.unwrap();
            } else {
                bridge.close().await;
            }
            assert!(tokio::time::timeout(Duration::from_secs(1), pending).await.unwrap().is_err());
        }
        assert!(session.native.stop.load(Ordering::Acquire));
        bridge.close().await;
        assert_eq!(start().await.unwrap_err(), "session_closed");
    }
}

#[tokio::test]
async fn stale_document_cannot_stop_replacement() {
    let root = tempfile::tempdir().unwrap();
    let bridge = NativeDuplex::new();
    let first = Arc::new(Session::new(bridge.owner.clone(), "first".into()));
    first.output.lock().unwrap().haru = true;
    let sessions = Sessions(Arc::new(Mutex::new(Some(first.clone()))));
    bridge.owner.0.lock().unwrap().router = Some(super::super::tests::api(root.path(), sessions.clone()));
    bridge.call("start", json!({"profile":HARU})).await.unwrap();
    first.cancel();
    let replacement = Arc::new(Session::new(AppState::live_player(), "second".into()));
    *sessions.0.lock().unwrap() = Some(replacement.clone());
    bridge.close().await;
    assert!(!replacement.native.stop.load(Ordering::Acquire));
    assert!(Arc::ptr_eq(sessions.0.lock().unwrap().as_ref().unwrap(), &replacement));
}

#[tokio::test]
async fn close_after_registration_before_start_returns() {
    let root = tempfile::tempdir().unwrap();
    let (bridge, session, _) = fixture(root.path(), HARU);
    let router = bridge.owner.0.lock().unwrap().router.take().unwrap();
    let delayed = router.layer(axum::middleware::from_fn(
        |request: axum::extract::Request, next: axum::middleware::Next| async move {
            let starting = request.method() == Method::POST;
            let response = next.run(request).await;
            if starting { std::future::pending::<()>().await; }
            response
        },
    ));
    bridge.owner.0.lock().unwrap().router = Some(delayed);
    let mut start = Box::pin(bridge.call("start", json!({"profile":HARU})));
    assert!(futures_util::poll!(&mut start).is_pending());
    assert!(bridge.session().is_some());
    let (result, ()) = tokio::time::timeout(Duration::from_secs(1), async {
        tokio::join!(start, bridge.close())
    }).await.unwrap();
    assert_eq!(result.unwrap_err(), "session_closed");
    assert!(session.native.stop.load(Ordering::Acquire));
}

#[tokio::test]
async fn fragmented_and_coalesced_events() {
    let key = json!({"session_id":"one","epoch":1});
    let event = |seq, epoch| format!("data: {}\r\n\r\n",
        json!({"kind":"text","text":"тест","seq":seq,"epoch":epoch,"session_id":"one"}));
    let first = event(1, 1);
    let split = first.find('т').unwrap() + 1;
    let chunks = vec![Bytes::from_static(b": keepalive\r\n\r"), Bytes::from_static(b"\n"),
        Bytes::copy_from_slice(&first.as_bytes()[..split]),
        Bytes::from([&first.as_bytes()[split..], event(2, 1).as_bytes()].concat())];
    let body = Body::from_stream(futures_util::stream::iter(chunks.into_iter().map(Ok::<_, Infallible>)));
    let mut reader = Reader::new(Response::new(body));
    assert_eq!(reader.next(&key).await.unwrap()["text"], "тест");
    assert_eq!(reader.next(&key).await.unwrap()["seq"], 2);
    assert_eq!(reader.next(&key).await.unwrap_err(), "stream_closed");
    for invalid in [event(1, 2), event(2, 1), "data: {".into(), "x".repeat(LIMIT + 1)] {
        let mut reader = Reader::new(Response::new(Body::from(invalid)));
        assert!(reader.next(&key).await.is_err());
    }
}
