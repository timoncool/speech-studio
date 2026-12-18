use super::*;
use axum::{body::Body, routing::get};
use std::sync::atomic::{AtomicUsize, Ordering};
use tower::ServiceExt;

async fn call(router: &Router, path: &str, body: Option<Value>, expected: StatusCode) -> Value {
    let request = Request::builder()
        .method(if body.is_some() { "POST" } else { "GET" })
        .uri(format!("/v1/hub/{path}"))
        .header("content-type", "application/json")
        .body(Body::from(body.unwrap_or_default().to_string()))
        .unwrap();
    let response = router.clone().oneshot(request).await.unwrap();
    assert_eq!(response.status(), expected);
    serde_json::from_slice(&to_bytes(response.into_body(), 1024 * 1024).await.unwrap()).unwrap()
}

#[tokio::test]
async fn external_news_consent() {
    // Hub::new registers installations globally. Isolate that registry and any URL overrides.
    let dir = tempfile::tempdir().unwrap();
    if std::env::var_os("SPEECH_TEST_HUB_CHILD").is_none() {
        let status = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "app::hub::privacy::tests::external_news_consent"])
            .env("SPEECH_TEST_HUB_CHILD", "1")
            .env("TIMONCOOL_SHARED_DIR", dir.path())
            .env_remove("STUDIO_HUB_URL")
            .env_remove("DO_NOT_TRACK")
            .env_remove("STUDIO_TELEMETRY")
            .status()
            .unwrap();
        assert!(status.success());
        return;
    }
    let calls = Arc::new(AtomicUsize::new(0));
    let count = calls.clone();
    let reports = Arc::new(AtomicUsize::new(0));
    let report_count = reports.clone();
    let sending_report = Arc::new(Notify::new());
    let report_seen = sending_report.clone();
    let server = Router::new().route("/v1/feed/speech", get(move || async move {
        count.fetch_add(1, Ordering::SeqCst);
        Json(json!({"schema":1,"app":"speech","generated":"2026-10-09T00:00:00.000Z","items":[]}))
    })).route("/v1/report", post(move || async move {
        report_count.fetch_add(1, Ordering::SeqCst);
        report_seen.notify_one();
        std::future::pending::<StatusCode>().await
    }));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let mock = tokio::spawn(async move { axum::serve(listener, server).await.unwrap() });
    let open = || Hub::new(studio_hub_client::HubConfig {
        app: "speech".into(),
        version: "1.0.0".into(),
        data_dir: dir.path().into(),
        http: dub_llm::net::async_builder().no_proxy().build().unwrap(),
        os_label: "windows".into(),
        ui_lang: "en".into(),
        urls: vec![url.clone()],
        gpu: studio_hub_client::Gpu {
            vendor: "none".into(),
            vram_gb: "0".into(),
            backend: "cpu".into(),
            compute: None,
            active: None,
        },
    })
    .unwrap();
    let hub = open();
    hub.acknowledge(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        let lock = std::fs::OpenOptions::new().read(true).share_mode(1)
            .open(dir.path().join("studio-hub.json")).unwrap();
        for _ in 0..2 {
            let restarted = open();
            assert!(News::open(dir.path(), &restarted).is_err());
            assert!(!dir.path().join("studio-hub-news.json").exists());
            assert!(!restarted.telemetry_on());
            restarted.send_reports().await;
        }
        drop(lock);
    }
    let news = News::open(dir.path(), &hub).unwrap();
    let router = routes(&hub, news.clone());
    let worker = tokio::spawn(poll_news(hub.clone(), news.enabled.subscribe()));
    let state = call(&router, "state", None, StatusCode::OK).await;
    assert_eq!(state["externalNews"], false);
    assert_eq!(state["telemetry"]["enabled"], false);
    call(&router, "refresh", Some(json!({})), StatusCode::FORBIDDEN).await;
    call(&router, "media/cover", None, StatusCode::FORBIDDEN).await;
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        for enabled in [true, false] {
            call(&router, "telemetry", Some(json!({"enabled": !enabled, "acknowledge": true})), StatusCode::OK).await;
            let lock = std::fs::OpenOptions::new().read(true).share_mode(1)
                .open(dir.path().join("studio-hub.json")).unwrap();
            let response = call(&router, "telemetry", Some(json!({"enabled": enabled, "acknowledge": true})),
                StatusCode::INTERNAL_SERVER_ERROR).await;
            assert!(response["error"].is_string());
            assert!(!hub.telemetry_on());
            assert!(!*news.telemetry.borrow());
            drop(lock);
            call(&router, "flush", Some(json!({})), StatusCode::OK).await;
            assert_eq!(reports.load(Ordering::SeqCst), 0);
        }
    }
    call(&router, "telemetry", Some(json!({"enabled":true, "acknowledge":true})), StatusCode::OK).await;
    assert!(hub.telemetry_on());
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(calls.load(Ordering::SeqCst), 0);
    hub.count("test_report", 1);
    let flushing = router.clone();
    let sending = tokio::spawn(async move { call(&flushing, "flush", Some(json!({})), StatusCode::OK).await });
    tokio::time::timeout(Duration::from_secs(5), sending_report.notified()).await.unwrap();
    call(&router, "telemetry", Some(json!({"enabled":false, "acknowledge":true})), StatusCode::OK).await;
    tokio::time::timeout(Duration::from_secs(2), sending).await.unwrap().unwrap();
    call(&router, "flush", Some(json!({})), StatusCode::OK).await;
    assert_eq!(reports.load(Ordering::SeqCst), 1);
    call(
        &router,
        "external-news",
        Some(json!({"enabled":true})),
        StatusCode::OK,
    )
    .await;
    assert!(*News::open(dir.path(), &hub).unwrap().enabled.borrow());
    tokio::time::timeout(Duration::from_secs(5), async {
        while call(&router, "state", None, StatusCode::OK).await["source"] != url {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    assert!(!hub.telemetry_on());
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    call(
        &router,
        "external-news",
        Some(json!({"enabled":false})),
        StatusCode::OK,
    )
    .await;
    let state = call(&router, "state", None, StatusCode::OK).await;
    assert!(state["source"].is_null());
    assert_eq!(state["items"], json!([]));
    assert!(!*News::open(dir.path(), &hub).unwrap().enabled.borrow());
    call(&router, "refresh", Some(json!({})), StatusCode::FORBIDDEN).await;
    worker.abort();
    mock.abort();
}

#[test]
fn failed_save_does_not_grant_access() {
    let dir = tempfile::tempdir().unwrap();
    let news = News {
        path: dir.path().to_owned(),
        enabled: watch::channel(false).0,
        telemetry: watch::channel(false).0,
        telemetry_write: Mutex::new(()),
    };
    assert!(news.set(true).is_err());
    assert!(!*news.enabled.borrow());
}
