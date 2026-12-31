use super::*;
use crate::{app, voices::voxcpm_runs};
use axum::{body::{Body, to_bytes}, http::Request as HttpRequest, Router};
use std::{ffi::OsString, sync::atomic::{AtomicBool, Ordering}};
use tower::ServiceExt;

const URL: &str = "/voices/voxcpm/comparisons";

#[derive(Clone)]
pub(crate) struct Driver {
    pub(super) model: PathBuf,
    mode: &'static str,
    calls: Arc<Mutex<Vec<Vec<OsString>>>>,
    active: Arc<AtomicBool>,
    waiting: Arc<tokio::sync::Notify>,
}

impl Driver {
    pub(super) fn check(&self, input: &Inputs) -> Result<()> {
        if self.mode == "card" && !self.calls.lock().unwrap().is_empty() { return Err("device_missing".into()); }
        if input.device_id != "cpu" || !self.model.is_file() { return Err("device_missing".into()); }
        if bytes(&self.model)? != b"fixture" { return Err(CHANGED.into()); }
        Ok(())
    }

    pub(super) fn run(&self, plan: train::Plan, op: train::Operation<'_>,
        capture: impl FnOnce(process::Artifact, &mut File) -> std::result::Result<(), process::Error>,
    ) -> std::result::Result<(), process::Error> {
        assert!(!self.active.swap(true, Ordering::SeqCst));
        let train::Operation::Clone { out, adapter, .. } = op else { panic!() };
        let dir = out.parent().unwrap();
        fs::create_dir(dir).unwrap();
        let side = dir.file_name().unwrap().to_str().unwrap();
        self.calls.lock().unwrap().push(plan.args.clone());
        let mut lines = vec![];
        if (adapter.is_some() && self.mode != "missing") || self.mode == "dirty" {
            let count = if self.mode == "partial" { 239 } else { 240 };
            lines.push((train::Stream::Stderr, format!(
                "LoRA: targets=[\"q_proj\", \"v_proj\"] rank=1 alpha=2 -> 120 projection(s) adapted, {count} tensor(s) loaded")));
        }
        let level = if adapter.is_some() && self.mode != "same" { 0.2 } else { 0.1 };
        fs::write(out, crate::audio::wavio::encode_wav(&[level;480], 48000, 1)).unwrap();
        if self.mode == "corrupt" && side == "stage-a2" { fs::write(out, b"bad").unwrap(); }
        if self.mode == "publish" { fs::create_dir(dir.parent().unwrap().join("a.wav")).unwrap(); }
        if self.mode == "cancel" && side == "stage-a2" {
            self.waiting.notify_one();
            while !jobs::cancelled() { std::thread::sleep(std::time::Duration::from_millis(5)); }
        }
        self.active.store(false, Ordering::SeqCst);
        process::simulated_exit(&plan, op, &lines, |_| Ok(()))?;
        capture(process::Artifact::Wav, &mut File::open(out).unwrap())
    }
}

fn window(method: &str, path: &str) -> axum::http::request::Builder {
    let request = HttpRequest::builder().method(method).uri(path)
        .header("host","127.0.0.1").header("x-speech-window","author-1");
    if method == "POST" { request.header("origin","http://127.0.0.1") } else { request }
}

async fn send(api: &Router, request: HttpRequest<Body>, expected: u16) -> Vec<u8> {
    let response = api.clone().oneshot(request).await.unwrap();
    let status = response.status().as_u16();
    let bytes = to_bytes(response.into_body(), 8<<20).await.unwrap();
    assert_eq!(status, expected, "{}", String::from_utf8_lossy(&bytes));
    let text = String::from_utf8_lossy(&bytes);
    assert!(!text.contains("private line") && !text.contains("private words") && !text.contains("--lora"));
    bytes.to_vec()
}

async fn call(api: &Router, path: &str, input: Value, expected: u16) -> Value {
    let method = if input.is_null() { "GET" } else { "POST" };
    let request = window(method,path).header("content-type","application/json")
        .body(Body::from(input.to_string())).unwrap();
    serde_json::from_slice(&send(api, request, expected).await).unwrap()
}

fn attach(root: &Path, service: &Arc<Runs>, driver: &Driver) -> AppState {
    let mut state = AppState::new(root);
    service.attach_fixture(&mut state, false);
    let runs = Arc::get_mut(state.voxcpm.as_mut().unwrap()).unwrap();
    runs.release.can_compare = true;
    runs.release.programs[1].name = "voxcpm_clone.exe";
    runs.comparison = Some(driver.clone());
    state
}

async fn setup(mode: &'static str) -> (tempfile::TempDir, Arc<Runs>, Driver, AppState, Value) {
    let (temp, service, request) = voxcpm_runs::tests::setup(false);
    let driver = Driver { model:temp.path().join("model.gguf"), mode, calls:Default::default(),
        active:Default::default(), waiting:Default::default() };
    fs::write(&driver.model, b"fixture").unwrap();
    let state = attach(temp.path(), &service, &driver);
    let runs = state.voxcpm.as_ref().unwrap();
    let run = runs.create(request).await.unwrap();
    assert_eq!(state.jobs.wait(&run.job_id, 15).await.unwrap()["status"], "done");
    let saved = runs.read(&run.run_id).unwrap();
    let body = json!({"request_id":"compare","adapter_id":saved.adapter_ids[0],"text":"private line",
        "seed":77,"dataset_id":saved.dataset_id,"revision":1,"ref_clip_id":"sample0",
        "device_id":"cpu","profile_id":"vox"});
    (temp,service,driver,state,body)
}

async fn finish(api: &Router, record: &Value) -> Value {
    let events = format!("/jobs/{}/events", record["job_id"].as_str().unwrap());
    let stream = send(api,window("GET",&events).body(Body::empty()).unwrap(),200).await;
    assert!(!String::from_utf8(stream).unwrap().contains("dataset_id"));
    call(api,&format!("{URL}/{}",record["comparison_id"].as_str().unwrap()),Value::Null,200).await
}

#[cfg(any(windows, target_os = "linux"))]
#[tokio::test]
async fn replay_range() {
    let (temp,service,driver,state,body) = setup("same").await;
    let project = state.workspace.join("book");
    fs::create_dir_all(&project).unwrap();
    fs::write(project.join("project.json"), b"unchanged").unwrap();
    let api = app::build_router(state);
    let versions = call(&api,"/voices/voxcpm/adapters",Value::Null,200).await;
    assert_eq!(versions["adapters"][0]["can_compare"],true);
    assert_eq!(versions["adapters"][0]["can_render"],false);
    let first = call(&api,URL,body.clone(),200).await;
    let saved = finish(&api,&first).await;
    assert_eq!(saved["status"],"completed","{saved}");
    assert_eq!(saved["diagnostic"],"adapter_effect_unconfirmed");
    assert_eq!(saved["available_sides"],json!(SIDES));
    assert_eq!(call(&api,URL,body.clone(),200).await,saved);
    let mut other = body.clone();
    other["seed"] = json!(3);
    call(&api,URL,other,409).await;
    let calls = driver.calls.lock().unwrap().clone();
    assert_eq!(calls.len(),3);
    let mut clean = calls[0].clone();
    let out = clean.iter().position(|v| v == "--out").unwrap()+1;
    for (i, args) in calls.iter().enumerate() {
        clean[out] = args[out].clone();
        assert_eq!(&args[..clean.len()], clean.as_slice());
        if i == 1 {
            let tail = &args[clean.len()..];
            assert_eq!(tail[0],"--lora");
            assert_eq!(tail[2..],["--lora-rank","1","--lora-alpha","2","--lora-targets","q_proj,v_proj"].map(OsString::from));
        } else { assert_eq!(args,&clean); }
    }
    let api = app::build_router(attach(temp.path(), &service, &driver));
    let id = saved["comparison_id"].as_str().unwrap();
    for side in SIDES {
        let path = format!("{URL}/{id}/audio/{side}");
        let range = |value| window("GET",&path).header("range",value).body(Body::empty()).unwrap();
        assert_eq!(send(&api,range("bytes=0-3"),206).await,b"RIFF");
        send(&api,range("bytes=999999-"),416).await;
    }
    send(&api,window("GET",&format!("{URL}/{id}/audio/c")).body(Body::empty()).unwrap(),404).await;
    call(&api,URL,json!({"request_id":"repeat","repeat_of":id,"seed":77}),400).await;
    assert_eq!(driver.calls.lock().unwrap().len(),3);
    let next = call(&api,URL,json!({"request_id":"repeat","repeat_of":id}),200).await;
    assert_ne!(first["comparison_id"],next["comparison_id"]);
    assert_eq!(finish(&api,&next).await["status"],"completed");
    let repeated = driver.calls.lock().unwrap().clone();
    assert_eq!(repeated.len(),6);
    for i in 0..3 {
        assert_eq!(calls[i][..out],repeated[i+3][..out]);
        assert_eq!(bytes(Path::new(&calls[i][out+2])).unwrap(),bytes(Path::new(&repeated[i+3][out+2])).unwrap());
    }
    assert_eq!(fs::read(project.join("project.json")).unwrap(), b"unchanged");
    fs::write(&driver.model,b"replaced").unwrap();
    call(&api,URL,json!({"request_id":"changed","repeat_of":id}),409).await;
    fs::remove_file(&driver.model).unwrap();
    call(&api,URL,json!({"request_id":"gone","repeat_of":id}),503).await;
    assert_eq!(driver.calls.lock().unwrap().len(),6);
}

#[cfg(any(windows, target_os = "linux"))]
#[tokio::test]
async fn revoked() {
    let (temp,_service,driver,state,body) = setup("ok").await;
    let api = app::build_router(state);
    let first = call(&api,URL,body.clone(),200).await;
    assert_eq!(finish(&api,&first).await["status"],"completed");
    let store = data::Store::new(temp.path());
    let id = body["dataset_id"].as_str().unwrap();
    let dataset = store.read(id,None).unwrap();
    store.revise(id,data::Edit { request_id:"withdraw".into(),expected_revision:1,consent:false,
        clips:dataset.clips.into_iter().map(|c| c.clip).collect() }).unwrap();
    call(&api,URL,json!({"request_id":"again","repeat_of":first["comparison_id"]}),400).await;
    assert_eq!(driver.calls.lock().unwrap().len(),3);
}

#[cfg(any(windows, target_os = "linux"))]
#[tokio::test]
async fn invalid_sides() {
    for (mode,count,reason) in [("partial",1,"adapter_load_failed"),("missing",1,"adapter_load_failed"),
        ("dirty",0,"adapter_load_failed"),("corrupt",2,WAV),("publish",0,"publication_failed"),
        ("card",0,"device_missing")] {
        let (_temp,_service,_driver,state,body) = setup(mode).await;
        let api = app::build_router(state);
        let first = call(&api,URL,body,200).await;
        let saved = finish(&api,&first).await;
        assert_eq!(saved["status"],"failed","{mode}: {saved}");
        assert_eq!(saved["reason"],reason);
        assert_eq!(saved["available_sides"],json!(&SIDES[..count]));
    }
}

#[cfg(any(windows, target_os = "linux"))]
#[tokio::test]
async fn cancel() {
    let (_temp,_service,driver,state,body) = setup("cancel").await;
    let api = app::build_router(state);
    let first = call(&api,URL,body,200).await;
    tokio::time::timeout(std::time::Duration::from_secs(15),driver.waiting.notified()).await.unwrap();
    let path = format!("/jobs/{}/cancel",first["job_id"].as_str().unwrap());
    call(&api,&path,json!({}),200).await;
    let saved = finish(&api,&first).await;
    assert_eq!(saved["status"],"cancelled");
    assert_eq!(saved["available_sides"],json!(["a","b"]));
}

#[cfg(any(windows, target_os = "linux"))]
#[tokio::test]
async fn recovery() {
    let (temp,service,driver,mut state,body) = setup("ok").await;
    Arc::get_mut(state.voxcpm.as_mut().unwrap()).unwrap().release.can_compare = false;
    call(&app::build_router(state),URL,body.clone(),503).await;
    let state = attach(temp.path(),&service,&driver);
    let (record,pending) = admit(&state,serde_json::from_value(body.clone()).unwrap()).unwrap();
    drop(pending.unwrap());
    let api = app::build_router(attach(temp.path(),&service,&driver));
    assert_eq!(call(&api,URL,Value::Null,200).await["comparisons"][0]["status"],"interrupted");
    let mut changed = body;
    changed["request_id"] = json!("other");
    changed["device_id"] = json!("changed-card");
    call(&api,URL,changed,503).await;
    fs::write(root(temp.path()).join(&record.id).join("inputs.json"),b"{}").unwrap();
    call(&api,URL,json!({"request_id":"again","repeat_of":record.id}),409).await;
    assert!(driver.calls.lock().unwrap().is_empty());
}

#[tokio::test]
async fn private_routes() {
    let temp = tempfile::tempdir().unwrap();
    let api = app::build_router(AppState::new(temp.path()));
    for (method,suffix) in [("GET",""),("POST",""),("GET","/id"),("GET","/id/audio/b")] {
        for (key,value) in [("host","foreign.invalid"),("origin","https://foreign.invalid"),
            ("x-speech-window",""),("x-speech-window","bad mark"),("x-speech-agent","0"),("x-speech-agent","1")] {
            for mime in ["application/json","multipart/form-data"] {
                let mut request = window(method,&format!("{URL}{suffix}")).header("content-type",mime)
                    .body(Body::from("private line")).unwrap();
                request.headers_mut().insert(key,value.parse().unwrap());
                send(&api,request,403).await;
            }
        }
        let mut request = window(method,&format!("{URL}{suffix}")).body(Body::empty()).unwrap();
        request.headers_mut().remove(if method=="POST" { "origin" } else { "x-speech-window" });
        send(&api,request,403).await;
    }
    assert!(!root(temp.path()).exists());
}

#[tokio::test]
async fn mcp() {
    let temp = tempfile::tempdir().unwrap();
    let api = app::build_router(AppState::new(temp.path()));
    let rpc = |method: &str, params: Value| json!({"jsonrpc":"2.0","id":1,"method":method,"params":params});
    let list = call(&api,"/mcp",rpc("tools/list",json!({})),200).await;
    let tools = list["result"]["tools"].as_array().unwrap();
    assert!(!tools.is_empty() && tools.iter().all(|t| !t["name"].as_str().unwrap().contains("voxcpm")));
    for name in ["voices_voxcpm_comparisons","voices_voxcpm_comparison","voices_voxcpm_comparison_audio"] {
        let denied = json!({"name":name,"arguments":{}});
        let direct = call(&api,"/mcp",rpc("tools/call",denied.clone()),200).await;
        assert_eq!(direct["error"]["code"],-32602);
        let batch = json!({"name":"studio_batch","arguments":{"calls":[denied]}});
        let reply = call(&api,"/mcp",rpc("tools/call",batch),200).await;
        assert!(reply["result"]["structuredContent"]["calls"][0]["error"].is_string()
            || reply["result"]["isError"] == true || reply["error"]["code"] == -32602, "{reply}");
    }
    assert!(!root(temp.path()).exists());
}
