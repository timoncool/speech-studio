use super::*;
use crate::speech::{jobs, save, http::director};
use axum::{body::{Body, to_bytes}, routing::{get, post}, Router};
use tower::ServiceExt;

fn router(root: &std::path::Path) -> (Router, SpeechPaths) {
    let state = AppState::new(root);
    let p = paths(&state);
    let app = Router::new()
        .route("/projects/{pid}/director/review", post(director::review))
        .route("/projects/{pid}/director/previews", post(director::previews))
        .route("/projects/{pid}/director/previews/{token}", get(director::preview_audio))
        .with_state(state);
    (app, p)
}

async fn send(app: &Router, pid: &str, method: &str, body: Value, expected: u16) -> Value {
    let req = Request::post(format!("/projects/{pid}/director/{method}"))
        .header("content-type", "application/json").body(Body::from(body.to_string())).unwrap();
    let response = app.clone().oneshot(req).await.unwrap();
    let status = response.status();
    let bytes = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    assert_eq!(status, expected, "{}", String::from_utf8_lossy(&bytes));
    if status.is_success() { serde_json::from_slice(&bytes).unwrap() } else { Value::Null }
}

async fn range(app: &Router, url: &str, range: &str, expected: u16) {
    let request = Request::get(url).header("range", range).body(Body::empty()).unwrap();
    let response = app.clone().oneshot(request).await.unwrap();
    assert_eq!(response.status(), expected);
    if expected == 206 {
        assert_eq!(to_bytes(response.into_body(), 4).await.unwrap().as_ref(), b"RIFF");
    }
}

#[tokio::test]
async fn selection_pace_coverage_and_note_independent_snapshot() {
    let root = tempfile::tempdir().unwrap();
    let (app, p) = router(root.path());
    let pid = project::new_id();
    let mut book = review_montage::fixture(&p, &pid, 6);
    book.settings.lang = "en".into();
    let blocks = &mut book.chapters[0].blocks;
    let ids: Vec<_> = blocks.iter().map(|b| b.id.clone()).collect();
    blocks[1].takes[0].qc.as_mut().unwrap().timed.push(("third".into(),0.85,0.95));
    blocks[3].takes[0].qc = None;
    blocks[4].takes[0].qc.as_mut().unwrap().timed.truncate(1);
    blocks[5].takes.clear();
    blocks[5].active = None;
    blocks[5].approved_take = None;
    blocks[5].review.clear();
    save(&p.workspace, &pid, &book).unwrap();
    for bad in [json!({"ids":[]}),json!({"ids":["unknown"]}),json!({"ids":[ids[0],ids[0]]}),
        json!({"chapter":"bad"}),json!({"chapter":book.chapters[0].id,"ids":[ids[0]]}),json!({"threshold_pct":0})] {
        send(&app,&pid,"review",bad,400).await;
    }
    send(&app,&pid,"review",json!({"threshold_pct":"bad"}),422).await;
    let report = send(&app,&pid,"review",json!({}),200).await;
    assert_eq!(report["coverage"]["measured"],3);
    assert_eq!(report["blocks"][1]["wpm"],180.0);
    for kind in ["previous","next","approved"] {
        assert_eq!(report["blocks"][1]["comparisons"][kind]["wpm"],120.0);
    }
    assert_eq!(report["blocks"][3]["reason"],"no_timings");
    assert_eq!(report["blocks"][4]["reason"],"too_few_words");
    assert!(report["blocks"][4]["wpm"].is_null());
    assert!(!report["signals"].as_array().unwrap().is_empty());
    let unavailable = send(&app,&pid,"previews",json!({"snapshot":report["snapshot"],"join_ids":[report["joins"][4]["join_id"]]}),200).await;
    assert_eq!(unavailable["previews"][0]["reason"],"no_audio");
    let subset = send(&app,&pid,"review",json!({"ids":[ids[2],ids[0]]}),200).await;
    assert_eq!(subset["joins"],json!([]));
    assert_eq!(subset["blocks"][1]["start"],report["blocks"][2]["start"]);
    book.chapters[0].blocks[0].note = "note".into();
    save(&p.workspace, &pid, &book).unwrap();
    let changed = send(&app,&pid,"review",json!({"chapter":book.chapters[0].id,"threshold_pct":60}),200).await;
    assert_eq!(changed["signals"],json!([]));
    assert_eq!(report["snapshot"],changed["snapshot"]);
    assert_ne!(report["revision"],changed["revision"]);
}

#[tokio::test]
async fn ambiguous_recordings_do_not_form_an_approved_reference() {
    let root = tempfile::tempdir().unwrap();
    let (app, p) = router(root.path());
    let pid = project::new_id();
    let mut book = review_montage::fixture(&p, &pid, 4);
    for (block, text) in book.chapters[0].blocks.iter_mut().zip(["Hello", "Bonjour", "Україна", "Їхати"]) {
        block.takes[0].spoken_lang = Some("auto".into());
        block.takes[0].spoken_text = Some(text.into());
    }
    save(&p.workspace, &pid, &book).unwrap();
    let report = send(&app, &pid, "review", json!({}), 200).await;
    for (i, count) in [0, 0, 1, 1].into_iter().enumerate() {
        assert_eq!(report["blocks"][i]["comparisons"]["approved"]["n"], count);
    }
}

#[tokio::test]
async fn batches_ranges_project_binding_and_staleness() {
    let root = tempfile::tempdir().unwrap();
    let (app, p) = router(root.path());
    let pid = project::new_id();
    let mut book = review_montage::fixture(&p, &pid, 18);
    save(&p.workspace,&pid,&book).unwrap();
    let report = send(&app,&pid,"review",json!({}),200).await;
    let joins: Vec<_> = report["joins"].as_array().unwrap().iter().map(|j| &j["join_id"]).collect();
    let batch = |ids: &[&Value]| json!({"snapshot":report["snapshot"],"join_ids":ids});
    send(&app,&pid,"previews",batch(&joins),400).await;
    send(&app,&pid,"previews",batch(&[&json!("../")]),400).await;
    let first = send(&app,&pid,"previews",batch(&joins[..16]),200).await;
    let last = send(&app,&pid,"previews",batch(&joins[16..]),200).await;
    assert_eq!(first["previews"].as_array().unwrap().len(),16);
    assert_eq!(last["previews"][0]["join_id"],*joins[16]);
    let url = first["previews"][0]["url"].as_str().unwrap();
    range(&app,url,"bytes=0-3",206).await;
    range(&app,url,"bytes=999999999-",416).await;
    let other = project::new_id();
    let copy = review_montage::fixture(&p,&other,2);
    save(&p.workspace,&other,&copy).unwrap();
    range(&app,&url.replace(&pid,&other),"bytes=0-3",404).await;
    let path = jobs::takes_dir(&p,&pid).join("0.wav");
    let mut bytes = std::fs::read(&path).unwrap();
    bytes[100] ^= 1;
    std::fs::write(&path,&bytes).unwrap();
    range(&app,url,"bytes=0-3",409).await;
    send(&app,&pid,"previews",batch(&joins[..1]),409).await;
    bytes[100] ^= 1;
    std::fs::write(&path,&bytes).unwrap();
    let b = &mut book.chapters[0].blocks[0];
    b.takes.push(project::Take { n:2, ..b.takes[0].clone() });
    b.active = Some(2);
    save(&p.workspace,&pid,&book).unwrap();
    send(&app,&pid,"previews",batch(&joins[..1]),409).await;
}
