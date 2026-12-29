use super::*;
use super::privacy::Client as _;
use super::reports::Client as _;
use axum::Router;
use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};
use std::sync::Mutex;
use std::time::{Duration, Instant};
use studio_hub_client::problems::{Filed, ProblemReport, ReportError};
use tower::ServiceExt;

const PATH: &str = "/hub/report-problem";
const LOCAL: &str = "http://localhost:5173";
const WINDOW: &str = "tab-1";

#[derive(Default)]
struct Fake {
    telemetry: AtomicBool,
    dnt: AtomicBool,
    language_changed: AtomicBool,
    rotated: AtomicBool,
    expired: AtomicBool,
    reads: AtomicUsize,
    prepared: AtomicUsize,
    sent: Mutex<Vec<Value>>,
    fail: Mutex<Option<ReportError>>,
}

impl privacy::Client for Arc<Fake> {
    fn routes(&self) -> Router {
        Router::new()
            .route("/v1/hub/state", axum::routing::get(|| async { Json(json!({"items": []})) }))
            .route("/v1/hub/refresh", post(|| async { StatusCode::INTERNAL_SERVER_ERROR }))
    }
    fn acknowledge(&self, enabled: bool) {
        self.telemetry.store(enabled, SeqCst);
    }
    fn telemetry_on(&self) -> bool {
        self.telemetry.load(SeqCst) && !self.dnt.load(SeqCst)
    }
    async fn refresh(&self) -> Result<(), String> { panic!("unexpected feed") }
    async fn send_reports(&self) { panic!("unexpected statistics") }
    async fn flush(&self, _: Duration) { panic!("unexpected flush") }
}

impl reports::Client for Arc<Fake> {
    fn now(&self) -> Instant {
        Instant::now() + Duration::from_secs(if self.expired.load(SeqCst) { 301 } else { 0 })
    }

    fn log_excerpt(&self) -> Option<String> {
        let read = self.reads.fetch_add(1, SeqCst);
        Some(format!("stage=tts progress={read}%"))
    }

    fn problem_body(&self, report: &ProblemReport) -> Result<Value, ReportError> {
        self.prepared.fetch_add(1, SeqCst);
        assert!(report.models.is_none());
        if report.what.trim().is_empty() {
            return Err(ReportError::Field("private text".into()));
        }
        let mut body = json!({
            "kind":report.kind, "what":report.what.trim(), "schema":1, "app":"speech",
            "ui_lang":if self.language_changed.load(SeqCst) { "fr" } else { "en" },
            "version":"1.2", "os":"windows",
            "gpu":{"vendor":"nvidia", "backend":"cuda", "vram_gb":"12", "compute":"8.9", "active":"cpu"}
        });
        for (field, value) in [("steps", &report.steps), ("expected", &report.expected), ("log", &report.log)] {
            if let Some(text) = value {
                body[field] = json!(text.trim());
            }
        }
        if self.telemetry_on() {
            body["install"] = json!(if self.rotated.load(SeqCst) { "new-id" } else { "private-install" });
            body["machine"] = json!("private-machine");
        }
        Ok(body)
    }

    async fn report_problem(&self, report: ProblemReport) -> Result<Filed, ReportError> {
        self.sent.lock().unwrap().push(self.problem_body(&report)?);
        if let Some(reason) = self.fail.lock().unwrap().take() {
            return Err(reason);
        }
        Ok(Filed { number: 7, url: "https://github.com/timoncool/speech-studio/issues/7".into() })
    }
}

fn setup() -> (tempfile::TempDir, Arc<Fake>, Router) {
    let root = tempfile::tempdir().unwrap();
    let fake = Arc::new(Fake::default());
    let controller = privacy::Controller::open(fake.clone(), root.path());
    let api = window_router(Some(controller)).layer(from_fn(crate::app::guard::origin_guard));
    (root, fake, api)
}

fn draft() -> Value {
    json!({"action":"preview","kind":"bug","what":"  Playback stops\nat once  ","steps":" play ","expected":" sound ","includeLog":true})
}

fn confirm(preview: &Value) -> Value {
    assert!(preview["token"].is_string());
    json!({"action":"confirm","token":preview["token"]})
}

fn request(path: &str, body: Option<&Value>, origins: &[&str], marks: &[&str], agent: Option<&str>) -> Request {
    let mut req = Request::builder().uri(path).header(header::HOST, "127.0.0.1:8797");
    for origin in origins {
        req = req.header(header::ORIGIN, *origin);
    }
    for mark in marks {
        req = req.header("x-speech-window", *mark);
    }
    if let Some(value) = agent {
        req = req.header("x-speech-agent", value);
    }
    let data = match body {
        Some(value) => {
            req = req.method(Method::POST).header(header::CONTENT_TYPE, "application/json");
            Body::from(value.to_string())
        }
        None => Body::empty(),
    };
    req.body(data).unwrap()
}

async fn check(api: &Router, req: Request, status: StatusCode) -> Value {
    let response = api.clone().oneshot(req).await.unwrap();
    assert_eq!(response.status(), status);
    assert_eq!(response.headers()[header::CACHE_CONTROL], "no-store");
    let bytes = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    serde_json::from_slice(&bytes).unwrap()
}

async fn report(api: &Router, body: &Value, status: StatusCode) -> Value {
    check(api, request(PATH, Some(body), &[LOCAL], &[WINDOW], None), status).await
}

async fn choose(api: &Router, telemetry: bool, news: bool) {
    let choice = json!({"telemetry":telemetry,"news":news});
    let result = check(api, request("/v1/hub/privacy", Some(&choice), &[LOCAL], &[WINDOW], None), StatusCode::OK).await;
    assert_eq!(result["news"]["enabled"], news);
}

#[tokio::test]
async fn both_actions_require_one_origin_and_one_window_before_any_side_effect() {
    let (_root, fake, api) = setup();
    let foreign = "https://example.org";
    let mut body = draft();
    for phase in 0..2 {
        let mut invalid = Vec::new();
        for origins in [
            vec![], vec![""], vec!["null"], vec![LOCAL, LOCAL], vec![LOCAL, foreign],
            vec!["http://localhost:5173, https://example.org"], vec!["http://localhost:5173 https://example.org"],
            vec![foreign], vec!["http://localhost:90000"], vec!["http://localhost:abc"], vec!["tauri://evil"],
            vec!["http://localhost:5173/path"], vec!["http://localhost:80@evil"],
        ] {
            invalid.push(request(PATH, Some(&body), &origins, &[WINDOW], None));
        }
        let too_long = "a".repeat(65);
        for marks in [vec![], vec![""], vec![WINDOW, ""], vec![WINDOW, WINDOW], vec![WINDOW, "other"],
            vec!["bad mark"], vec!["tab-1,other"], vec![too_long.as_str()]] {
            invalid.push(request(PATH, Some(&body), &[LOCAL], &marks, None));
        }
        for agent in ["", "0", "1"] {
            invalid.push(request(PATH, Some(&body), &[LOCAL], &[WINDOW], Some(agent)));
        }
        for req in invalid {
            check(&api, req, StatusCode::FORBIDDEN).await;
            assert_eq!(fake.reads.load(SeqCst), phase);
            assert_eq!(fake.prepared.load(SeqCst), phase);
            assert!(fake.sent.lock().unwrap().is_empty());
        }
        let valid = request(PATH, Some(&body), &[LOCAL], &[WINDOW], None);
        let result = check(&api, valid, StatusCode::OK).await;
        if phase == 0 {
            body = confirm(&result);
        } else {
            assert_eq!(result["number"], 7);
        }
    }
    assert_eq!(fake.reads.load(SeqCst), 1);
    assert_eq!(fake.sent.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn strict_fields_and_missing_hub_fail_closed() {
    let (_root, fake, api) = setup();
    for (key, value) in [
        ("kind", json!("unknown")), ("kind", json!("question")), ("log", json!("raw")),
        ("models", json!("bad")), ("zip", json!(true)), ("repo", json!("other")), ("url", json!("other")),
        ("includeLog", json!(1)), ("steps", Value::Null), ("expected", json!([])), ("what", json!(false)),
        ("action", json!("confirm")), ("token", json!("fake")),
    ] {
        let mut bad = draft();
        bad[key] = value;
        assert_eq!(report(&api, &bad, StatusCode::BAD_REQUEST).await, json!({"error":"report_refused"}));
    }
    for bad in [json!({"kind":"bug","what":"not a preview"}), json!({"action":"preview","kind":"bug"}),
        json!({"action":"preview","kind":"question","what":"valid question","expected":""}),
        json!({"action":"preview","what":"missing kind"}), json!({"action":"confirm","token":"fake","log":"raw"})] {
        report(&api, &bad, StatusCode::BAD_REQUEST).await;
    }
    assert_eq!(fake.reads.load(SeqCst), 0);
    assert!(fake.sent.lock().unwrap().is_empty());
    let off = window_router::<(), Arc<Fake>>(None);
    for body in [draft(), json!({"action":"confirm","token":"fake"})] {
        let denied = request(PATH, Some(&body), &[], &[WINDOW], None);
        check(&off, denied, StatusCode::FORBIDDEN).await;
        assert_eq!(report(&off, &body, StatusCode::SERVICE_UNAVAILABLE).await, json!({"error":"hub_not_configured"}));
    }
    let malformed = request(PATH, Some(&draft()), &[LOCAL], &[], None).map(|_| Body::from("{"));
    check(&off, malformed, StatusCode::FORBIDDEN).await;
}

#[tokio::test]
async fn preview_matches_sent_payload_without_disclosing_identifiers_and_preserves_controller_routes() {
    for (telemetry, news, dnt) in [(false,false,false), (false,true,false), (true,false,false), (true,true,false), (true,true,true)] {
        let (_root, fake, api) = setup();
        fake.dnt.store(dnt, SeqCst);
        choose(&api, telemetry, news).await;
        let enabled = telemetry && !dnt;
        let state = check(&api, request("/v1/hub/state", None, &[LOCAL], &[WINDOW], None), StatusCode::OK).await;
        assert!(state["busy"].is_boolean());
        assert_eq!(state["telemetry"]["enabled"], enabled);
        assert_eq!(state["news"]["enabled"], news);
        if !news {
            check(&api, request("/v1/hub/refresh", Some(&json!({})), &[LOCAL], &[WINDOW], None), StatusCode::FORBIDDEN).await;
        }
        let preview = report(&api, &draft(), StatusCode::OK).await;
        assert!(fake.sent.lock().unwrap().is_empty());
        assert_eq!(preview["public"], json!({
            "kind":"bug","what":"Playback stops\nat once","steps":"play","expected":"sound",
            "version":"1.2","os":"windows","log":"stage=tts progress=0%",
            "gpu":{"vendor":"nvidia","vram_gb":"12","backend":"cuda","compute":"8.9"}
        }));
        assert_eq!(preview["technical"], json!({
            "schema":1,"app":"speech","ui_lang":"en","gpu":{"active":"cpu"},"install":enabled,"machine":enabled
        }));
        assert!(!preview.to_string().contains("private-"));
        let send = confirm(&preview);
        let filed = report(&api, &send, StatusCode::OK).await;
        assert_eq!(filed["number"], 7);
        assert_eq!(filed["url"], "https://github.com/timoncool/speech-studio/issues/7");
        report(&api, &send, StatusCode::CONFLICT).await;
        let mut expected = preview["public"].clone();
        for field in ["schema","app","ui_lang"] {
            expected[field] = preview["technical"][field].clone();
        }
        expected["gpu"]["active"] = preview["technical"]["gpu"]["active"].clone();
        if enabled {
            expected["install"] = json!("private-install");
            expected["machine"] = json!("private-machine");
        }
        assert_eq!(*fake.sent.lock().unwrap(), vec![expected]);
        assert_eq!(fake.reads.load(SeqCst), 1);
    }
}

#[tokio::test]
async fn separate_windows_and_latest_review_only_without_log_by_default() {
    let (_root, fake, api) = setup();
    let mut body = json!({"action":"preview","kind":"idea","what":"A better idea"});
    let old = report(&api, &body, StatusCode::OK).await;
    let other = |body: &Value| request(PATH, Some(body), &["http://127.0.0.1:8797"], &["tab-2"], None);
    check(&api, other(&confirm(&old)), StatusCode::CONFLICT).await;
    let second = check(&api, other(&body), StatusCode::OK).await;
    body["kind"] = json!("question");
    body["includeLog"] = json!(false);
    report(&api, &body, StatusCode::OK).await;
    report(&api, &confirm(&old), StatusCode::CONFLICT).await;
    let preview = report(&api, &body, StatusCode::OK).await;
    let mut forged = confirm(&preview);
    forged["token"] = json!("tampered");
    report(&api, &forged, StatusCode::CONFLICT).await;
    report(&api, &confirm(&preview), StatusCode::CONFLICT).await;
    let current = report(&api, &body, StatusCode::OK).await;
    let mut injected = confirm(&current);
    injected["what"] = json!("replace the message");
    report(&api, &injected, StatusCode::BAD_REQUEST).await;
    assert!(fake.sent.lock().unwrap().is_empty());
    check(&api, other(&confirm(&second)), StatusCode::OK).await;
    report(&api, &confirm(&current), StatusCode::OK).await;
    let sent = fake.sent.lock().unwrap();
    assert_eq!(sent.len(), 2);
    assert_eq!(sent[0]["kind"], "idea");
    assert_eq!(sent[1]["kind"], "question");
    assert!(sent.iter().all(|body| body.get("log").is_none()));
    assert_eq!(fake.reads.load(SeqCst), 0);
}

#[tokio::test]
async fn changed_body_or_interrupted_grant_requires_new_review() {
    for change in ["language", "revoke", "regrant", "rotate", "opt-in", "expired"] {
        let (_root, fake, api) = setup();
        choose(&api, change != "opt-in", false).await;
        let preview = report(&api, &draft(), StatusCode::OK).await;
        match change {
            "language" => fake.language_changed.store(true, SeqCst),
            "revoke" => choose(&api, false, false).await,
            "regrant" => {
                choose(&api, false, false).await;
                choose(&api, true, false).await;
            }
            "rotate" => fake.rotated.store(true, SeqCst),
            "opt-in" => choose(&api, true, false).await,
            _ => fake.expired.store(true, SeqCst),
        }
        let send = confirm(&preview);
        assert_eq!(report(&api, &send, StatusCode::CONFLICT).await, json!({"error":"report_stale"}));
        report(&api, &send, StatusCode::CONFLICT).await;
        assert!(fake.sent.lock().unwrap().is_empty());
        assert_eq!(fake.reads.load(SeqCst), 1);
        let fresh = report(&api, &draft(), StatusCode::OK).await;
        report(&api, &confirm(&fresh), StatusCode::OK).await;
        assert_eq!(fake.sent.lock().unwrap().len(), 1);
    }
}

#[tokio::test]
async fn errors_are_codes_only_and_never_retry() {
    let (_root, fake, api) = setup();
    let mut empty = draft();
    empty["what"] = json!("");
    assert_eq!(report(&api, &empty, StatusCode::BAD_REQUEST).await, json!({"error":"report_refused"}));
    for (idx, (failure, status, code)) in [
        (ReportError::Field("proxy body".into()), 400, "report_refused"),
        (ReportError::Rate {retry_after_s: 125}, 429, "report_rate_limited"),
        (ReportError::Unreachable("https://private/secret".into()), 502, "hub_unreachable"),
        (ReportError::Busy, 503, "hub_busy"),
        (ReportError::NotConfigured, 503, "hub_not_configured"),
    ].into_iter().enumerate() {
        *fake.fail.lock().unwrap() = Some(failure);
        let preview = report(&api, &draft(), StatusCode::OK).await;
        let send = confirm(&preview);
        let answer = report(&api, &send, StatusCode::from_u16(status).unwrap()).await;
        let mut expected = json!({"error":code});
        if status == 429 {
            expected["retry_after_s"] = json!(125);
        }
        assert_eq!(answer, expected);
        report(&api, &send, StatusCode::CONFLICT).await;
        assert_eq!(fake.sent.lock().unwrap().len(), idx + 1);
    }
}
