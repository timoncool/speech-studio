use super::*;
use axum::{body::{Body, to_bytes}, http::Request as HttpRequest, Router};
use tower::ServiceExt;

fn window(method: &str, path: &str) -> axum::http::request::Builder {
    let request = HttpRequest::builder().method(method).uri(path)
        .header("host", "127.0.0.1").header("x-speech-window", "author-1");
    if method == "POST" { request.header("origin", "http://127.0.0.1") } else { request }
}

async fn send(api: &Router, request: Request, expected: u16) -> Vec<u8> {
    let response = api.clone().oneshot(request).await.unwrap();
    let status = response.status();
    let bytes = to_bytes(response.into_body(), 8 << 20).await.unwrap();
    assert_eq!(status.as_u16(), expected, "{}", String::from_utf8_lossy(&bytes));
    if expected >= 400 {
        let text = String::from_utf8_lossy(&bytes);
        assert!(!text.contains("private words") && !text.contains("Секрет") && !text.contains("private.wav"));
    }
    bytes.to_vec()
}

async fn call(api: &Router, path: &str, input: Value, expected: u16) -> Value {
    let method = if input.is_null() { "GET" } else { "POST" };
    let request = window(method, path).header("content-type","application/json")
        .body(Body::from(input.to_string())).unwrap();
    serde_json::from_slice(&send(api, request, expected).await).unwrap()
}

fn multipart(boundary: &str, manifest: Value, files: &[(&str, &[u8])]) -> Request {
    let mut bytes = Vec::new();
    for (id, wav) in files {
        write!(bytes, "--{boundary}\r\nContent-Disposition: form-data; name=\"{id}\"; filename=\"private.wav\"\r\nContent-Type: audio/wav\r\n\r\n").unwrap();
        bytes.extend_from_slice(wav);
        bytes.extend_from_slice(b"\r\n");
    }
    write!(bytes, "--{boundary}\r\nContent-Disposition: form-data; name=\"manifest\"\r\n\r\n{manifest}\r\n--{boundary}--\r\n").unwrap();
    window("POST", "/voices/voxcpm/datasets").header("content-type", format!("multipart/form-data; boundary={boundary}"))
        .body(Body::from(bytes)).unwrap()
}

#[tokio::test]
async fn material() {
    let temp = tempfile::tempdir().unwrap();
    let api = app::build_router(AppState::new(temp.path()));
    let mut samples = vec![0.; 8000];
    samples[500..2000].fill(0.25);
    let a = crate::audio::wavio::encode_wav(&samples, 16000, 1);
    samples[500..2000].fill(0.5);
    let b = crate::audio::wavio::encode_wav(&samples, 16000, 1);
    let mut manifest = json!({"request_id":"upload","consent":true,"clips":[
        {"clip_id":"a","enabled":true,"split":"train","text":"Секрет"},
        {"clip_id":"b","enabled":true,"split":"holdout","text":"Проверка"}
    ]});
    let files = [("b", b.as_slice()), ("a", a.as_slice())];
    for bad in [json!(false), json!("auto"), json!("../a")] {
        let mut invalid = manifest.clone();
        if bad == false { invalid["consent"] = bad; }
        else if bad == "auto" { invalid["clips"][0]["split"] = bad; }
        else { invalid["clips"][0]["clip_id"] = bad; }
        send(&api, multipart("bad", invalid, &files), 400).await;
    }
    for wrong in [
        vec![files[0], files[0]], vec![files[0]], vec![files[0], ("a", b"broken".as_slice())],
        vec![files[0], files[1], ("extra", a.as_slice())], vec![files[0], ("a", b.as_slice())],
    ] {
        send(&api, multipart("bad", manifest.clone(), &wrong), 400).await;
    }
    let first = send(&api, multipart("first", manifest.clone(), &files), 200).await;
    let saved: Value = serde_json::from_slice(&first).unwrap();
    assert_eq!(saved["clips"][0]["text"], "Секрет");
    assert_eq!(saved["clips"][0]["patches"], 4);
    assert_eq!(saved["holdout_count"], 1);
    assert_eq!(send(&api, multipart("again", manifest.clone(), &[files[1],files[0]]), 200).await, first);
    let mut changed = a.clone();
    *changed.last_mut().unwrap() ^= 1;
    send(&api, multipart("changed", manifest.clone(), &[files[0],("a",&changed)]), 409).await;
    let path = format!("/voices/voxcpm/datasets/{}", saved["dataset_id"].as_str().unwrap());
    let audio = format!("{path}/clips/a?revision=1");
    let response = api.clone().oneshot(window("GET",&audio).header("range","bytes=0-3").body(Body::empty()).unwrap()).await.unwrap();
    assert_eq!(response.status(), 206);
    assert_eq!(response.headers()["content-type"], "audio/wav");
    assert_eq!(&to_bytes(response.into_body(), 4).await.unwrap()[..], b"RIFF");
    send(&api, window("GET",&audio).header("range","bytes=999999-").body(Body::empty()).unwrap(), 416).await;
    for url in [format!("{path}/clips/foreign?revision=1"), format!("{path}/clips/%2E%2E%2Fa?revision=1"),
        format!("{path}/clips/a?revision=2")] {
        send(&api, window("GET",&url).body(Body::empty()).unwrap(), 404).await;
    }
    manifest["request_id"] = json!("edit");
    manifest["expected_revision"] = json!(1);
    manifest["clips"][0]["text"] = json!("Исправленный текст");
    manifest["consent"] = json!(false);
    let updated = call(&api,&path,manifest.clone(),200).await;
    assert_eq!(updated["revision"],2);
    assert_eq!(updated["clips"][0]["text"],"Исправленный текст");
    assert_eq!(updated,call(&api,&path,manifest.clone(),200).await);
    assert_eq!(saved,call(&api,&format!("{path}?revision=1"),Value::Null,200).await);
    manifest["request_id"] = json!("stale");
    assert_eq!(call(&api,&path,manifest,409).await["current_revision"],2);
    let start = json!({"request_id":"run","dataset_id":saved["dataset_id"],"revision":1,"profile_id":"vox",
        "device_id":"cpu","epochs":3,"rank":16,"alpha":32,"lr":0.0001,"seed":0,"max_patches":38,"activation_checkpointing":false});
    assert_eq!(call(&api,"/voices/voxcpm/runs",start,400).await["error"],"consent_required");
}

#[tokio::test]
async fn window_only() {
    let temp = tempfile::tempdir().unwrap();
    let api = app::build_router(AppState::new(temp.path()));
    for (method, path) in [
        ("GET","status"),("POST","datasets"),("GET","datasets/a"),("POST","datasets/a"),
        ("GET","datasets/a/clips/a?revision=1"),("POST","runs"),("GET","runs"),("GET","runs/a"),
        ("POST","runs/a/cancel"),("GET","adapters"),
    ] {
        for (header,value) in [("host","foreign.invalid"),("origin","https://foreign.invalid"),
            ("x-speech-window",""),("x-speech-window","bad mark"),("x-speech-agent","0"),("x-speech-agent","1")] {
            let mut request = window(method,&format!("/voices/voxcpm/{path}"))
                .header("content-type",if path=="datasets" { "multipart/form-data" } else { "application/json" })
                .body(Body::from("private words")).unwrap();
            request.headers_mut().insert(header,value.parse().unwrap());
            send(&api,request,403).await;
        }
        let mut request = window(method,&format!("/voices/voxcpm/{path}")).body(Body::empty()).unwrap();
        request.headers_mut().remove(if method=="POST" { "origin" } else { "x-speech-window" });
        send(&api,request,403).await;
    }
    assert!(!temp.path().join("training").exists());
}

#[tokio::test]
async fn mcp_denied() {
    let temp = tempfile::tempdir().unwrap();
    let api = app::build_router(AppState::new(temp.path()));
    let rpc = |method: &str, params: Value| json!({"jsonrpc":"2.0","id":1,"method":method,"params":params});
    let list = call(&api,"/mcp",rpc("tools/list",json!({})),200).await;
    let tools = list["result"]["tools"].as_array().unwrap();
    assert!(!tools.is_empty() && tools.iter().all(|t| !t["name"].as_str().unwrap().contains("voxcpm")));
    let denied = json!({"name":"voices_voxcpm_runs","arguments":{}});
    let direct = call(&api,"/mcp",rpc("tools/call",denied.clone()),200).await;
    assert_eq!(direct["error"]["code"],-32602);
    let batch = json!({"name":"studio_batch","arguments":{"calls":[denied]}});
    let reply = call(&api,"/mcp",rpc("tools/call",batch),200).await;
    assert!(reply["result"]["structuredContent"]["calls"][0]["error"].is_string()
        || reply["result"]["isError"] == true || reply["error"]["code"] == -32602, "{reply}");
    assert!(!temp.path().join("training").exists());
}

#[tokio::test]
async fn unavailable() {
    let (temp, _service, request) = training::tests::setup(false);
    let state = AppState::new(temp.path());
    let api = app::build_router(state);
    let status = call(&api,"/voices/voxcpm/status",Value::Null,200).await;
    let profile = &status["profiles"][0];
    assert_eq!(profile["can_train"],false);
    assert_eq!(profile["can_render"],false);
    assert!(profile["reason"].is_string());
    assert_eq!(status["datasets"][0]["train_count"],1);
    assert!(!status.to_string().contains("private words"));
    let mut input = json!(request);
    call(&api,"/voices/voxcpm/runs",input.clone(),503).await;
    input["path"] = json!("private.wav");
    call(&api,"/voices/voxcpm/runs",input,400).await;
    assert_eq!(call(&api,"/jobs",Value::Null,200).await["jobs"],json!([]));
    assert_eq!(call(&api,"/voices/voxcpm/runs",Value::Null,200).await["runs"],json!([]));
    call(&api,"/voices/voxcpm/runs/unknown",Value::Null,404).await;
}

#[cfg(any(windows, target_os = "linux"))]
#[tokio::test]
async fn replay_and_events() {
    let (temp, service, request) = training::tests::setup(false);
    let mut state = AppState::new(temp.path());
    service.attach_fixture(&mut state, false);
    let api = app::build_router(state);
    let path = "/voices/voxcpm/runs";
    let (a,b) = tokio::join!(call(&api,path,json!(request),200),call(&api,path,json!(request),200));
    assert_eq!(a["job_id"],b["job_id"]);
    let mut other = json!(request);
    other["seed"] = json!(7);
    call(&api,path,other,409).await;
    let events = format!("/jobs/{}/events",a["job_id"].as_str().unwrap());
    for _ in 0..2 {
        let stream = send(&api,window("GET",&events).body(Body::empty()).unwrap(),200).await;
        let text = String::from_utf8(stream).unwrap();
        assert!(text.contains("done"),"{text}");
        assert!(!text.contains("private words") && !text.contains("dataset_id"));
    }
    let url = format!("{path}/{}",a["run_id"].as_str().unwrap());
    let saved = call(&api,&url,Value::Null,200).await;
    assert_eq!(saved["status"],"completed");
    assert_eq!(saved["metrics"]["row"],1);
    assert_eq!(saved["can_resume"],false);
    let versions = call(&api,"/voices/voxcpm/adapters",Value::Null,200).await;
    assert_eq!(versions["adapters"][0]["can_render"],false);
    let mut warm = json!(request);
    warm["request_id"] = json!("warm");
    warm["warm_start_adapter_id"] = saved["adapter_ids"][0].clone();
    let next = call(&api,path,warm,200).await;
    assert_ne!(next["attempt"],saved["attempt"]);
    let job = format!("/jobs/{}?wait=10",next["job_id"].as_str().unwrap());
    assert_eq!(call(&api,&job,Value::Null,200).await["status"],"done");
    let jobs = call(&api,"/jobs",Value::Null,200).await.to_string();
    assert!(!jobs.contains("private words") && !jobs.contains("dataset_id"));
    let reopened = app::build_router(AppState::new(temp.path()));
    assert_eq!(call(&reopened,&url,Value::Null,200).await["status"],"completed");
    assert_eq!(call(&reopened,path,json!(request),200).await["job_id"],a["job_id"]);
    assert_eq!(call(&reopened,"/jobs",Value::Null,200).await["jobs"],json!([]));
}

#[cfg(any(windows, target_os = "linux"))]
#[tokio::test]
async fn recovery() {
    let (temp, service, request) = training::tests::setup(false);
    let orphan = service.abandon(request.clone());
    let url = format!("/voices/voxcpm/runs/{}", orphan.run_id);
    for _ in 0..2 {
        let api = app::build_router(AppState::new(temp.path()));
        let saved = call(&api, &url, Value::Null, 200).await;
        assert_eq!(saved["status"], "interrupted");
        assert_eq!(call(&api, "/voices/voxcpm/runs", json!(request), 200).await, saved);
        assert_eq!(call(&api, "/jobs", Value::Null, 200).await["jobs"], json!([]));
    }
}

#[cfg(any(windows, target_os = "linux"))]
#[tokio::test]
async fn owner_changed() {
    let (temp, service, request) = training::tests::setup(false);
    let mut state = AppState::new(temp.path());
    service.attach_fixture(&mut state,false);
    training::Runs::replace_owner_during_challenge(&mut state);
    let queue = state.jobs.clone();
    let api = app::build_router(state);
    let run = call(&api,"/voices/voxcpm/runs",json!(request),200).await;
    let entries = queue.list(None).await;
    let job = entries[0]["id"].as_str().unwrap();
    assert_eq!(queue.wait(job,10).await.unwrap()["status"],"error");
    let url = format!("/voices/voxcpm/runs/{}",run["run_id"].as_str().unwrap());
    let saved = call(&api,&url,Value::Null,200).await;
    assert_eq!(saved["adapter_ids"],json!([]));
    assert_eq!(saved["metrics"],json!({}));
}

#[cfg(any(windows, target_os = "linux"))]
#[tokio::test]
async fn cancellation() {
    let (temp, service, request) = training::tests::setup(false);
    let mut state = AppState::new(temp.path());
    service.attach_fixture(&mut state,true);
    let api = app::build_router(state);
    let run = call(&api,"/voices/voxcpm/runs",json!(request),200).await;
    service.started().await;
    let url = format!("/voices/voxcpm/runs/{}",run["run_id"].as_str().unwrap());
    let cancel = format!("{url}/cancel");
    call(&api,&cancel,json!({"request_id":"wrong","attempt":0}),409).await;
    assert_eq!(call(&api,&url,Value::Null,200).await["status"],"running");
    call(&api,&cancel,json!({"request_id":"stop","attempt":run["attempt"]}),200).await;
    let job = format!("/jobs/{}?wait=10",run["job_id"].as_str().unwrap());
    assert_eq!(call(&api,&job,Value::Null,200).await["status"],"cancelled");
    let reopened = app::build_router(AppState::new(temp.path()));
    assert_eq!(call(&reopened,&url,Value::Null,200).await["status"],"cancelled");
    call(&reopened,&cancel,json!({"request_id":"stop","attempt":run["attempt"]}),200).await;
}
