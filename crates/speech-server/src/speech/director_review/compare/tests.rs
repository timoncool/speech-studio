use super::*;
use crate::speech::{http::director, save};
use axum::{body::{Body, to_bytes}, routing::{get, post}, Router};
use tower::ServiceExt;

fn router(root: &std::path::Path) -> (Router, SpeechPaths) {
    let state = AppState::new(root);
    let p = paths(&state);
    let app = Router::new()
        .route("/projects/{pid}/director/pronunciation", post(director::pronunciation))
        .route("/projects/{pid}/director/candidates", post(director::candidate))
        .route("/projects/{pid}/director/compare", post(director::compare))
        .route("/projects/{pid}/director/compare/decision", post(director::compare_decision))
        .route("/projects/{pid}/director/previews/{token}", get(director::preview_audio))
        .route("/projects/{pid}/director/baselines", post(director::create_baseline))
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

fn fixture(p: &SpeechPaths, pid: &str, frames: usize) -> project::SpeechProject {
    let mut book = review_montage::fixture(p,pid,3);
    book.settings.tidy_pauses = false;
    let b = &mut book.chapters[0].blocks[1];
    let mut take = b.takes[0].clone();
    take.n = 2;
    take.duration = frames as f64 / SR as f64;
    take.file = "alt.wav".into();
    crate::audio::wavio::write_mono_f32(&jobs::takes_dir(p,pid).join(&take.file), &vec![0.1;frames], SR).unwrap();
    b.takes.push(take);
    book
}

#[tokio::test]
async fn pronunciation_is_saved_evidence_not_the_current_script() {
    let root = tempfile::tempdir().unwrap();
    let (app,p) = router(root.path());
    let pid = project::new_id();
    let mut book = fixture(&p,&pid,24000);
    for (mode, status) in [("full","checked"),("trim","partial"),("missing","partial"),("unchecked","listen"),("none","listen")] {
        let b = &mut book.chapters[0].blocks[1];
        let id = b.id.clone();
        let t = &mut b.takes[1];
        t.spoken_text = Some("Ten words.".into());
        t.cut = (mode == "trim").then_some([0.4,0.95]);
        if mode == "none" {
            t.qc = None;
        } else {
            let q = t.qc.as_mut().unwrap();
            q.text_checked = mode != "unchecked";
            q.heard = "Two words".into();
            if mode == "missing" { q.timed.truncate(1); }
        }
        save(&p.workspace,&pid,&book).unwrap();
        let snapshot = Inputs::read(&p,&pid).unwrap().snapshot;
        let reply = send(&app,&pid,"pronunciation",json!({"snapshot":snapshot,"block_id":id,"take":2}),200).await;
        assert_eq!(reply["status"],status);
        if mode == "full" {
            assert_eq!(reply["diff"][0]["expected"],"ten");
            assert_eq!(reply["diff"][0]["heard"],"two");
        } else {
            assert!(reply["passed"].is_null());
        }
        if mode == "trim" {
            assert_eq!(reply["timed"].as_array().unwrap().len(),1);
            assert_eq!(reply["end"].as_u64().unwrap()-reply["start"].as_u64().unwrap(),13200);
        }
        if status == "listen" { assert!(reply["heard"].is_null()); }
    }
}

#[tokio::test]
async fn blind_sides_share_the_shorter_window_and_only_explicit_choice_writes() {
    let root = tempfile::tempdir().unwrap();
    let (app,p) = router(root.path());
    for frames in [12000,48000] {
        let pid = project::new_id();
        let book = fixture(&p,&pid,frames);
        save(&p.workspace,&pid,&book).unwrap();
        let snapshot = Inputs::read(&p,&pid).unwrap().snapshot;
        let chapter = &book.chapters[0];
        let id = &chapter.blocks[1].id;
        let revision = project_revision_at(&p.workspace.join(&pid)).unwrap();
        let baseline = send(&app,&pid,"baselines",json!({"snapshot":snapshot,"chapter":chapter.id,"name":"test","revision":revision}),200).await;
        send(&app,&pid,"candidates",json!({"snapshot":snapshot,"block_id":id,"rate":8}),400).await;
        for (against, action) in [("current","close"),("approved","tie"),("baseline","select")] {
            let mut request = json!({"snapshot":snapshot,"block_id":id,"candidate":2,"against":against});
            if against == "baseline" { request["baseline_id"] = baseline["baseline"]["id"].clone(); }
            let reply = send(&app,&pid,"compare",request,200).await;
            let lead = reply["lead_in"].as_u64().unwrap();
            assert!(lead > 0);
            assert_eq!(reply["interval"][1],lead+frames.min(24000) as u64);
            let mut choice = action;
            for name in ["a","b"] {
                let side = &reply[name];
                assert_eq!(side["anchor"],lead);
                assert_eq!(side["neighbors"].as_array().unwrap().len(),2);
                assert!(side.get("take").is_none());
                let req = Request::get(side["url"].as_str().unwrap()).body(Body::empty()).unwrap();
                assert_eq!(app.clone().oneshot(req).await.unwrap().status(),200);
                if action == "select" && side["end"].as_u64().unwrap()-side["start"].as_u64().unwrap() == frames as u64 {
                    choice = name;
                }
            }
            let decision = json!({"comparison_token":reply["comparison_token"],"choice":choice});
            send(&app,&project::new_id(),"compare/decision",decision.clone(),409).await;
            let answer = send(&app,&pid,"compare/decision",decision.clone(),200).await;
            assert_eq!(answer["changed"],action=="select");
            send(&app,&pid,"compare/decision",decision,409).await;
        }
        assert_eq!(crate::speech::load(&p.workspace,&pid).unwrap().chapters[0].blocks[1].active,Some(2));
        assert_eq!(project_revision_at(&p.workspace.join(&pid)).unwrap(),revision+2);
    }
}

#[tokio::test]
async fn baseline_keeps_its_recording_across_selection_and_cannot_cross_chapters() {
    let root = tempfile::tempdir().unwrap();
    let (app,p) = router(root.path());
    let pid = project::new_id();
    let mut book = fixture(&p,&pid,12000);
    let first = &mut book.chapters[0].blocks[0].takes[0];
    first.cut = Some([0.05002, 0.95]);
    first.qc.as_mut().unwrap().timed[0].1 = 0.10003;
    let last = book.chapters[0].blocks.pop().unwrap();
    let other = last.id.clone();
    book.chapters.push(project::Chapter { id:project::new_id(), blocks:vec![last], ..Default::default() });
    let id = book.chapters[0].blocks[1].id.clone();
    save(&p.workspace,&pid,&book).unwrap();
    let snapshot = Inputs::read(&p,&pid).unwrap().snapshot;
    let revision = project_revision_at(&p.workspace.join(&pid)).unwrap();
    let baseline = send(&app,&pid,"baselines",json!({"snapshot":snapshot,"chapter":book.chapters[0].id,
        "name":"original","revision":revision}),200).await;
    crate::speech::edit(&p.workspace,&pid,|book| book.block_mut(&id).unwrap().active = Some(2)).unwrap();
    let snapshot = Inputs::read(&p,&pid).unwrap().snapshot;
    let mut request = json!({"snapshot":snapshot,"block_id":id,"candidate":2,"against":"baseline",
        "baseline_id":baseline["baseline"]["id"]});
    let reply = send(&app,&pid,"compare",request.clone(),200).await;
    for name in ["a","b"] {
        assert_eq!(reply[name]["neighbors"].as_array().unwrap().len(),1);
    }
    send(&app,&pid,"compare/decision",json!({"comparison_token":reply["comparison_token"],"choice":"a","take":9}),422).await;
    request["block_id"] = json!(other);
    send(&app,&pid,"compare",request.clone(),409).await;
    request["block_id"] = json!(id);
    let takes = jobs::takes_dir(&p,&pid);
    std::fs::copy(takes.join("alt.wav"),takes.join("1.wav")).unwrap();
    send(&app,&pid,"compare",request,409).await;
}

#[tokio::test]
async fn changed_audio_reference_and_neighbors_invalidate_both_attempts_without_save() {
    let root = tempfile::tempdir().unwrap();
    let (app,p) = router(root.path());
    for change in ["missing","take","reference","neighbor"] {
        let pid = project::new_id();
        let mut book = fixture(&p,&pid,12000);
        let dir = p.workspace.join(&pid);
        let takes = jobs::takes_dir(&p,&pid);
        let refs = dir.join("refs");
        std::fs::create_dir_all(&refs).unwrap();
        std::fs::copy(takes.join("1.wav"),refs.join("ref.wav")).unwrap();
        let b = &mut book.chapters[0].blocks[1];
        b.own_ref = Some(project::OwnRef { file:"ref.wav".into(),text:"Two words".into(),whole:true });
        let id = b.id.clone();
        save(&p.workspace,&pid,&book).unwrap();
        let snapshot = Inputs::read(&p,&pid).unwrap().snapshot;
        let request = json!({"snapshot":snapshot,"block_id":id,"candidate":2,"against":"current"});
        let reply = send(&app,&pid,"compare",request.clone(),200).await;
        let revision = project_revision_at(&dir).unwrap();
        match change {
            "missing" => std::fs::remove_file(takes.join("alt.wav")).unwrap(),
            "take" => std::fs::write(takes.join("alt.wav"),b"changed").unwrap(),
            "reference" => std::fs::write(refs.join("ref.wav"),b"changed").unwrap(),
            _ => std::fs::write(takes.join("0.wav"),b"changed").unwrap(),
        }
        for _ in 0..2 {
            send(&app,&pid,"compare/decision",json!({"comparison_token":reply["comparison_token"],"choice":"a"}),409).await;
        }
        if change == "missing" { send(&app,&pid,"compare",request,409).await; }
        assert_eq!(project_revision_at(&dir).unwrap(),revision);
    }
}
