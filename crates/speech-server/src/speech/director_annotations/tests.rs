use super::*;
use crate::speech::{http::{self, director}, jobs, load, review_montage, save};
use axum::{body::{to_bytes, Body}, http::Request, routing::{delete, get, post}, Router};
use tower::ServiceExt;

fn router(root: &std::path::Path) -> (Router, SpeechPaths) {
    let state = AppState::new(root);
    let p = paths(&state);
    let app = Router::new()
        .route("/projects/{pid}", axum::routing::put(http::put))
        .route("/projects/{pid}/director/review", post(director::review))
        .route("/projects/{pid}/director/annotations", get(director::annotations).post(director::save_annotation))
        .route("/projects/{pid}/director/annotations/{id}", delete(director::delete_annotation))
        .route("/projects/{pid}/director/decisions", post(director::decision))
        .with_state(state);
    (app, p)
}

async fn send(app: &Router, pid: &str, method: &str, route: &str, body: Value, status: u16) -> Value {
    let mut uri = format!("/projects/{pid}");
    if !route.is_empty() { uri.push_str(&format!("/director/{route}")); }
    let req = Request::builder().method(method).uri(uri).header("content-type", "application/json")
        .body(Body::from(body.to_string())).unwrap();
    let response = app.clone().oneshot(req).await.unwrap();
    let code = response.status();
    let bytes = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    assert_eq!(code, status, "{}", String::from_utf8_lossy(&bytes));
    if code == StatusCode::UNPROCESSABLE_ENTITY { Value::Null } else { serde_json::from_slice(&bytes).unwrap() }
}

fn snapshot(p: &SpeechPaths, pid: &str) -> (u64, Vec<u8>) {
    let dir = p.workspace.join(pid);
    (project_revision_at(&dir).unwrap(), std::fs::read(dir.join("project.json")).unwrap())
}

#[tokio::test]
async fn plan_before_recording_survives_put_update_delete_reopen() {
    let root = tempfile::tempdir().unwrap();
    let (app, p) = router(root.path());
    let pid = &project::new_id();
    let mut book = project::from_lines("Book", "One\nTwo\nThree", "A");
    save(&p.workspace, pid, &book).unwrap();
    let chapter = &book.chapters[0];
    let mut body = json!({"chapter":chapter.id,"start_id":chapter.blocks[0].id,"end_id":chapter.blocks[1].id,
        "plan":{"kind":"note","text":"quieter"}});
    let created = send(&app,pid,"POST","annotations",body.clone(),200).await;
    let id = created["annotation"]["id"].as_str().unwrap();
    book.name = "ordinary edit".into();
    send(&app,pid,"PUT","",json!(book),200).await;
    let list = send(&app,pid,"GET","annotations",Value::Null,200).await;
    assert_eq!(list["annotations"],json!([created["annotation"]]));
    body["id"] = json!(id);
    body["revision"] = list["revision"].clone();
    body["plan"] = json!({"kind":"tempo","target_wpm":140});
    let saved = send(&app,pid,"POST","annotations",body.clone(),200).await;
    assert_eq!(saved["annotation"]["id"],id);
    let loaded = load(&p.workspace,pid).unwrap();
    assert_eq!(loaded.chapters,book.chapters);
    let annotations: Vec<_> = loaded.director.annotations.iter().map(Annotation::response).collect();
    assert_eq!(json!(annotations),json!([saved["annotation"]]));
    let copy = loaded.clone().agent_package_copy().unwrap();
    assert!(copy.director.is_empty());
    assert_eq!(load(&p.workspace,pid).unwrap().director,loaded.director);
    for id in ["", "  ", id] {
        let mut invalid = loaded.clone();
        let mut duplicate = invalid.director.annotations[0].clone();
        duplicate.id = id.into();
        invalid.director.annotations.push(duplicate);
        assert!(crate::speech::validate(&invalid).unwrap_err().contains("annotation id"));
    }
    let before = snapshot(&p,pid);
    send(&app,pid,"POST","annotations",body,409).await;
    assert_eq!(snapshot(&p,pid),before);
    send(&app,pid,"DELETE",&format!("annotations/{id}?revision={}",before.0),Value::Null,200).await;
    assert_eq!(load(&p.workspace,pid).unwrap(),book);
    assert!(serde_json::from_slice::<Value>(&snapshot(&p,pid).1).unwrap().get("director").is_none());
}

#[tokio::test]
async fn invalid_spans_references_and_orphan_do_not_expand() {
    let root = tempfile::tempdir().unwrap();
    let (app,p) = router(root.path());
    let pid = &project::new_id();
    let book = project::from_lines("Book","A\nB\nC","Reader");
    save(&p.workspace,pid,&book).unwrap();
    let c = &book.chapters[0];
    let ids: Vec<_> = book.blocks().map(|b| &b.id).collect();
    let pause = json!({"kind":"pause","pause_ms":500});
    let plan = |chapter: &str, start: usize, end: usize, plan: Value|
        json!({"chapter":chapter,"start_id":ids[start],"end_id":ids[end],"plan":plan});
    let before = snapshot(&p,pid);
    for bad in [
        plan("wrong",0,1,pause.clone()), plan(&c.id,0,2,pause.clone()),
        plan(&c.id,1,0,json!({"kind":"tempo","target_wpm":100})),
        plan(&c.id,0,1,json!({"kind":"tempo","target_wpm":0})),
        plan(&c.id,0,1,json!({"kind":"note","text":" "})),
        plan(&c.id,0,1,json!({"kind":"reference","block_id":"unknown"})),
        plan(&c.id,0,1,json!({"kind":"reference","block_id":ids[2],"take":1})),
    ] { send(&app,pid,"POST","annotations",bad,400).await; }
    let path = plan(&c.id,0,1,json!({"kind":"reference","block_id":ids[2],"path":"x.wav"}));
    send(&app,pid,"POST","annotations",path,422).await;
    assert_eq!(snapshot(&p,pid),before);
    let body = plan(&c.id,0,1,pause);
    let saved = send(&app,pid,"POST","annotations",body.clone(),200).await;
    crate::speech::edit(&p.workspace,pid,|b| { b.chapters[0].blocks.remove(1); }).unwrap();
    let list = send(&app,pid,"GET","annotations",Value::Null,200).await;
    assert_eq!(list["invalid_ids"],json!([saved["annotation"]["id"]]));
    let input = review_montage::Inputs::read(&p, pid).unwrap();
    let rows = review_montage::build(&p, pid, &input).unwrap();
    assert!(contexts(&input.project, &rows, &[true, true], &p, pid).unwrap().is_empty());
    send(&app,pid,"POST","annotations",body,400).await;
}

fn signal<'a>(report: &'a Value, id: &str, kind: &str) -> &'a Value {
    report["signals"].as_array().unwrap().iter().find(|s| s["id"] == id && s["kind"] == kind)
        .unwrap_or_else(|| panic!("missing {kind} signal for {id}: {}", report["blocks"]))
}

#[tokio::test]
async fn decision_handler_distinguishes_deletion_restore_unknown_and_io_failure() {
    let root = tempfile::tempdir().unwrap();
    let (app, p) = router(root.path());
    let pid = &project::new_id();
    let mut book = review_montage::fixture(&p,pid,2);
    book.chapters[0].blocks[1].takes[0].qc.as_mut().unwrap().timed.push(("third".into(),0.85,0.95));
    save(&p.workspace,pid,&book).unwrap();
    let report = send(&app,pid,"POST","review",json!({}),200).await;
    let mut body = json!({"revision":report["revision"],"snapshot":report["snapshot"],
        "fingerprint":report["signals"][0]["fingerprint"].as_str().unwrap(),"decision":"accept"});
    let dir = p.workspace.join(pid);
    let archived = root.path().join("archived");
    let (base, bytes) = snapshot(&p,pid);
    AppState::delete_with_revision(&dir, || std::fs::rename(&dir,&archived).map_err(|e| e.to_string())).unwrap();
    let mut events = crate::app::subscribe_project_events();
    let rejected = send(&app,pid,"POST","decisions",body.clone(),409).await;
    assert_eq!(rejected["error"],PROJECT_CHANGED);
    assert_eq!(send(&app,pid,"GET","annotations",Value::Null,409).await["error"],PROJECT_CHANGED);
    assert_eq!(std::fs::read(archived.join("project.json")).unwrap(),bytes);
    assert_eq!(std::fs::read_to_string(archived.join(".project.rev")).unwrap(),base.to_string());
    assert!(!dir.try_exists().unwrap());
    let unknown = project::new_id();
    assert_eq!(send(&app,&unknown,"POST","decisions",body.clone(),404).await["error"],"project_missing");
    assert!(!p.workspace.join(&unknown).try_exists().unwrap());
    AppState::restore_with_revision(&dir, || std::fs::rename(&archived,&dir).map_err(|e| e.to_string())).unwrap();
    let restored = snapshot(&p,pid);
    assert!(restored.0 > base);
    assert_eq!(send(&app,pid,"POST","decisions",body.clone(),409).await["error"],PROJECT_CHANGED);
    assert_eq!(snapshot(&p,pid),restored);
    body["revision"] = json!(restored.0);
    let document = dir.join("project.json");
    let backup = dir.join("held.json");
    std::fs::rename(&document,&backup).unwrap();
    std::fs::create_dir(&document).unwrap();
    assert_eq!(send(&app,pid,"POST","decisions",body.clone(),500).await["error"],"director_failed");
    std::fs::remove_dir(&document).unwrap();
    std::fs::rename(&backup,&document).unwrap();
    assert_eq!(snapshot(&p,pid),restored);
    while !events.is_empty() {
        let event: Value = serde_json::from_str(&events.try_recv().unwrap()).unwrap();
        assert_ne!(event["pid"],pid.as_str());
    }
    let saved = send(&app,pid,"POST","decisions",body,200).await;
    assert_eq!(saved["revision"],restored.0 + 1);
}

#[tokio::test]
async fn block_reference_ignores_provisional_audio_until_qc_commits() {
    let root = tempfile::tempdir().unwrap();
    let (app,p) = router(root.path());
    let pid = &project::new_id();
    let mut book = review_montage::fixture(&p,pid,3);
    let blocks = &mut book.chapters[0].blocks;
    blocks[1].takes[0].qc.as_mut().unwrap().timed.push(("third".into(),0.85,0.95));
    let reference = &mut blocks[2];
    reference.speaker = "Other".into();
    reference.review.clear();
    reference.approved_take = None;
    reference.active = None;
    let mut pending = reference.takes.pop().unwrap();
    pending.pending_recording = Some("provisional".into());
    pending.spoken_lang = Some("fr".into());
    pending.source = "own".into();
    let ids: Vec<_> = book.blocks().map(|b| &b.id).collect();
    save(&p.workspace,pid,&book).unwrap();
    let mut annotation = json!({"chapter":book.chapters[0].id,"start_id":ids[0],"end_id":ids[0],
        "plan":{"kind":"reference","block_id":ids[2]}});
    send(&app,pid,"POST","annotations",annotation.clone(),200).await;
    let review = || send(&app,pid,"POST","review",json!({}),200);
    let absent = review().await;
    let activate = || crate::speech::edit(&p.workspace,pid,|b| {
        let block = &mut b.chapters[0].blocks[2];
        block.takes.push(pending.clone());
        block.active = Some(pending.n);
    }).unwrap();
    activate();
    annotation["plan"]["take"] = json!(pending.n);
    let before = snapshot(&p,pid);
    send(&app,pid,"POST","annotations",annotation.clone(),400).await;
    assert_eq!(snapshot(&p,pid),before);
    let first = review().await;
    assert_eq!(first["blocks"][2]["take"],Value::Null);
    assert_eq!(first["blocks"][2]["approved"],false);
    assert_eq!(first["blocks"][2]["lang"],book.settings.lang);
    assert_eq!(first["blocks"][2]["words"],json!([]));
    assert_eq!(signal(&first,ids[0],"next"),signal(&absent,ids[0],"next"));
    let body = json!({"revision":first["revision"],"snapshot":first["snapshot"],
        "fingerprint":signal(&first,ids[0],"next")["fingerprint"],"decision":"accept"});
    let saved = send(&app,pid,"POST","decisions",body.clone(),200).await;
    std::fs::write(jobs::takes_dir(&p,pid).join(&pending.file),
        crate::audio::wavio::encode_wav(&vec![0.2; jobs::SR as usize],jobs::SR as i32,1)).unwrap();
    let changed = review().await;
    assert_ne!(first["snapshot"],changed["snapshot"]);
    let mut stale = body;
    stale["revision"] = saved["revision"].clone();
    let before = snapshot(&p,pid);
    send(&app,pid,"POST","decisions",stale,409).await;
    assert_eq!(snapshot(&p,pid),before);
    crate::speech::edit(&p.workspace,pid,|b| {
        let block = &mut b.chapters[0].blocks[2];
        block.active = None;
        block.takes.clear();
    }).unwrap();
    let rollback = review().await;
    for report in [&changed,&rollback] {
        assert_eq!(signal(report,ids[0],"next")["decision"]["decision"],"accept");
        assert_eq!(signal(report,ids[1],"previous"),signal(&absent,ids[1],"previous"));
    }
    activate();
    crate::speech::edit(&p.workspace,pid,|b| {
        let block = &mut b.chapters[0].blocks[2];
        block.takes[0].pending_recording = None;
        block.takes[0].qc.as_mut().unwrap().text_checked = true;
        block.review = "approved".into();
        block.approved_take = block.active;
    }).unwrap();
    let committed = review().await;
    assert_eq!(committed["blocks"][2]["take"],pending.n);
    assert_ne!(signal(&committed,ids[0],"next")["fingerprint"],signal(&first,ids[0],"next")["fingerprint"]);
    assert!(signal(&committed,ids[0],"next").get("decision").is_none());
    assert_eq!(signal(&committed,ids[1],"previous"),signal(&absent,ids[1],"previous"));
    send(&app,pid,"POST","annotations",annotation,200).await;
}

#[tokio::test]
async fn inactive_reference_uses_playback_effects_only_in_selected_range() {
    let root = tempfile::tempdir().unwrap();
    let (app, p) = router(root.path());
    let pid = &project::new_id();
    let mut book = review_montage::fixture(&p, pid, 3);
    let blocks = &mut book.chapters[0].blocks;
    blocks[1].takes[0].qc.as_mut().unwrap().timed.push(("third".into(),0.85,0.95));
    blocks[2].speaker = "Reference".into();
    blocks[2].active = None;
    blocks[2].approved_take = None;
    blocks[2].review.clear();
    let ids: Vec<_> = book.blocks().map(|b| &b.id).collect();
    save(&p.workspace, pid, &book).unwrap();
    let body = json!({"chapter":book.chapters[0].id,"start_id":ids[0],"end_id":ids[0],
        "plan":{"kind":"reference","block_id":ids[2],"take":1}});
    send(&app,pid,"POST","annotations",body,200).await;
    let review = || send(&app,pid,"POST","review",json!({"ids":[ids[0]]}),200);
    let first = review().await;
    crate::speech::edit(&p.workspace,pid,|b| b.chapters[0].blocks[2].mix.fade_in = 0.2).unwrap();
    let mixed = review().await;
    assert_ne!(signal(&first,ids[0],"next")["fingerprint"],signal(&mixed,ids[0],"next")["fingerprint"]);
    crate::speech::edit(&p.workspace,pid,|b| {
        b.cast_fx.insert("Reference".into(), "phone".into());
    }).unwrap();
    let effected = review().await;
    assert_ne!(signal(&mixed,ids[0],"next")["fingerprint"],signal(&effected,ids[0],"next")["fingerprint"]);
    let file = jobs::takes_dir(&p,pid).join("2.wav");
    std::fs::rename(&file,file.with_extension("bak")).unwrap();
    std::fs::create_dir(&file).unwrap();
    send(&app,pid,"POST","review",json!({"ids":[ids[0]]}),500).await;
    let partial = send(&app,pid,"POST","review",json!({"ids":[ids[1]]}),200).await;
    assert_eq!(partial["coverage"]["measured"],1);
    let mut body = json!({"revision":partial["revision"],"snapshot":partial["snapshot"],
        "fingerprint":signal(&partial,ids[1],"previous")["fingerprint"],"decision":"accept"});
    let before = snapshot(&p,pid);
    let mut forged = body.clone();
    forged["fingerprint"] = json!(format!("{}{}", &body["fingerprint"].as_str().unwrap()[..16], "0".repeat(48)));
    send(&app,pid,"POST","decisions",forged,409).await;
    assert_eq!(snapshot(&p,pid),before);
    let saved = send(&app,pid,"POST","decisions",body.clone(),200).await;
    body["revision"] = saved["revision"].clone();
    let again = send(&app,pid,"POST","review",json!({"ids":[ids[1]]}),200).await;
    assert_eq!(again["revision"],body["revision"]);
    assert_eq!(signal(&again,ids[1],"previous")["decision"]["decision"],"accept");
}

#[tokio::test]
async fn reused_take_number_stays_invalid_until_explicit_rebinding() {
    let root = tempfile::tempdir().unwrap();
    let (app, p) = router(root.path());
    let pid = &project::new_id();
    let book = review_montage::fixture(&p,pid,2);
    save(&p.workspace,pid,&book).unwrap();
    let chapter = &book.chapters[0];
    let mut body = json!({"chapter":chapter.id,"start_id":chapter.blocks[0].id,"end_id":chapter.blocks[0].id,
        "plan":{"kind":"reference","block_id":chapter.blocks[1].id,"take":1}});
    let saved = send(&app,pid,"POST","annotations",body.clone(),200).await;
    let id = &saved["annotation"]["id"];
    let list = || send(&app,pid,"GET","annotations",Value::Null,200);
    assert_eq!(list().await["invalid_ids"],json!([]));
    crate::speech::edit(&p.workspace,pid,|b| {
        b.chapters[0].blocks[1].takes[0].key = "migrated".into();
    }).unwrap();
    assert_eq!(list().await["invalid_ids"],json!([]));
    let mut stripped = load(&p.workspace,pid).unwrap();
    let mut replacement = stripped.chapters[0].blocks[1].takes[0].clone();
    assert_eq!(replacement.key,"migrated");
    for block in &mut stripped.chapters[0].blocks {
        block.takes.clear();
        block.active = None;
        block.approved_take = None;
        block.review.clear();
    }
    save(&p.workspace,pid,&stripped).unwrap();
    assert_eq!(list().await["invalid_ids"],json!([id]));
    replacement.created += 1;
    crate::speech::edit(&p.workspace,pid,|b| b.chapters[0].blocks[1].takes.push(replacement)).unwrap();
    assert_eq!(list().await["invalid_ids"],json!([id]));
    body["id"] = id.clone();
    send(&app,pid,"POST","annotations",body,200).await;
    assert_eq!(list().await["invalid_ids"],json!([]));
    crate::speech::edit(&p.workspace,pid,|b| {
        b.chapters[0].blocks[1].takes[0].file = "different.wav".into();
    }).unwrap();
    assert_eq!(list().await["invalid_ids"],json!([id]));
}

#[test]
fn persisted_plans_validate_values_even_when_their_endpoints_are_gone() {
    let root = tempfile::tempdir().unwrap();
    let pid = &project::new_id();
    let mut book = project::from_lines("Book", "One\nTwo", "A");
    book.director.annotations.push(Annotation {
        id: "mark".into(), chapter: book.chapters[0].id.clone(),
        start_id: book.chapters[0].blocks[0].id.clone(), end_id: "removed".into(),
        plan: Plan::Pause { pause_ms: 10_000 }, take_binding: None,
    });
    save(root.path(),pid,&book).unwrap();
    let loaded = load(root.path(),pid).unwrap();
    assert_eq!(loaded,book);
    assert!(loaded.director.annotations[0].span(&loaded).is_err());
    let dir = root.path().join(pid);
    let before = std::fs::read(dir.join("project.json")).unwrap();
    let revision = project_revision_at(&dir).unwrap();
    for (intent, field) in [
        (json!({"kind":"tempo","target_wpm":0}),"target_wpm"),
        (json!({"kind":"pause","pause_ms":10001}),"pause_ms"),
        (json!({"kind":"note","text":" \t\n"}),"text"),
        (json!({"kind":"reference","block_id":" "}),"block_id"),
    ] {
        let mut document = json!(loaded);
        document["director"]["annotations"][0]["intent"] = intent;
        let imported: SpeechProject = serde_json::from_value(document).unwrap();
        assert!(crate::speech::validate(&imported).unwrap_err().contains(field));
        assert!(save(root.path(),pid,&imported).is_err());
        assert_eq!(std::fs::read(dir.join("project.json")).unwrap(),before);
        assert_eq!(project_revision_at(&dir).unwrap(),revision);
    }
}

#[tokio::test]
async fn fractional_gaps_use_the_one_second_cutoff_before_sample_rounding() {
    let root = tempfile::tempdir().unwrap();
    let (app,p) = router(root.path());
    let pid = &project::new_id();
    let mut book = review_montage::fixture(&p,pid,2);
    book.settings.timeline = true;
    book.settings.tidy_pauses = false;
    let block = &mut book.chapters[0].blocks[0];
    block.start = Some(100.0);
    block.end = Some(102.0);
    let take = &mut block.takes[0];
    take.duration = 2.0;
    std::fs::write(jobs::takes_dir(&p,pid).join(&take.file),
        crate::audio::wavio::encode_wav(&vec![0.25; 2 * jobs::SR as usize],jobs::SR as i32,1)).unwrap();
    let id = block.id.clone();
    for (gap, active) in [(0.99999,2.0),(1.0,1.0),(1.00001,0.99999)] {
        book.chapters[0].blocks[0].takes[0].qc.as_mut().unwrap().timed[1] =
            ("words".into(),0.3 + gap,1.8);
        save(&p.workspace,pid,&book).unwrap();
        let report = send(&app,pid,"POST","review",json!({"ids":[id]}),200).await;
        let measured = &report["blocks"][0];
        assert!((measured["active_seconds"].as_f64().unwrap() - active).abs() < 1e-10);
        assert!((measured["active_wpm"].as_f64().unwrap() - 120.0 / active).abs() < 1e-8);
        if gap < 1.0 {
            assert_eq!(signal(&report,&id,"next")["delta_pct"],-50.0);
        } else {
            assert_eq!(report["signals"],json!([]));
        }
    }
}

#[tokio::test]
async fn sample_exact_pause_keeps_the_twenty_percent_signal() {
    let root = tempfile::tempdir().unwrap();
    let (app, p) = router(root.path());
    let pid = &project::new_id();
    let mut book = review_montage::fixture(&p, pid, 2);
    book.settings.lang = "en".into();
    book.settings.tidy_pauses = false;
    let blocks = &mut book.chapters[0].blocks;
    let sr = jobs::SR as usize;
    for (block, len) in blocks.iter_mut().zip([sr * 5 / 2 + 1, sr * 6 / 5]) {
        let take = &mut block.takes[0];
        take.duration = len as f64 / sr as f64;
        std::fs::write(jobs::takes_dir(&p,pid).join(&take.file),
            crate::audio::wavio::encode_wav(&vec![0.25; len],jobs::SR as i32,1)).unwrap();
    }
    let timed = &mut blocks[0].takes[0].qc.as_mut().unwrap().timed;
    timed[1] = ("words".into(),1.3 + 1.0 / sr as f64,1.8);
    let id = blocks[0].id.clone();
    save(&p.workspace,pid,&book).unwrap();
    let report = send(&app,pid,"POST","review",json!({}),200).await;
    assert_eq!(report["blocks"][0]["active_seconds"],1.5);
    assert_eq!(report["blocks"][0]["active_wpm"],80.0);
    assert_eq!(report["blocks"][1]["active_wpm"],100.0);
    for kind in ["next","approved"] {
        let delta = signal(&report,&id,kind)["delta_pct"].as_f64().unwrap();
        assert!((delta + 20.0).abs() < 1e-10);
    }
}

#[tokio::test]
async fn overlapping_ranges_keep_one_digest_per_measurable_block() {
    let root = tempfile::tempdir().unwrap();
    let (_, p) = router(root.path());
    let pid = &project::new_id();
    let mut book = review_montage::fixture(&p, pid, 3);
    book.chapters[0].blocks[1].takes[0].qc = None;
    let chapter = &book.chapters[0];
    for i in 0..5000 {
        book.director.annotations.push(Annotation {
            id: i.to_string(), chapter: chapter.id.clone(),
            start_id: chapter.blocks[0].id.clone(), end_id: chapter.blocks[2].id.clone(),
            plan: Plan::Tempo { target_wpm: 120 }, take_binding: None,
        });
    }
    save(&p.workspace,pid,&book).unwrap();
    let input = review_montage::Inputs::read(&p,pid).unwrap();
    let rows = review_montage::build(&p,pid,&input).unwrap();
    let before = contexts(&book,&rows,&[true;3],&p,pid).unwrap();
    assert_eq!(before.len(),2);
    assert!(before.values().all(|digest| digest.len() == 32));
    assert!(contexts(&book,&rows,&[false,true,false],&p,pid).unwrap().is_empty());
    let original = before[&(chapter.blocks[0].id.as_str(),"")];
    book.director.annotations[0].plan = Plan::Tempo { target_wpm: 121 };
    let changed = contexts(&book,&rows,&[true,false,false],&p,pid).unwrap();
    assert_ne!(changed[&(chapter.blocks[0].id.as_str(),"")],original);
}

async fn reject_obsolete_signal(app: &Router, p: &SpeechPaths, pid: &str, report: &Value, old: &Value) {
    let stale = json!({"snapshot":report["snapshot"],"revision":report["revision"],
        "fingerprint":old["fingerprint"],"decision":"dismiss"});
    let before = snapshot(p,pid);
    let mut events = crate::app::subscribe_project_events();
    let error = send(app,pid,"POST","decisions",stale,409).await;
    assert_eq!(error["error"],"snapshot_changed");
    assert_eq!(snapshot(p,pid),before);
    while !events.is_empty() {
        let event: Value = serde_json::from_str(&events.try_recv().unwrap()).unwrap();
        assert_ne!(event["pid"],pid);
    }
}

#[tokio::test]
async fn decisions_follow_deducted_pauses_not_the_absolute_montage_offset() {
    let root = tempfile::tempdir().unwrap();
    let (app,p) = router(root.path());
    for (start, expected_wpm) in [
        (1.29999, 60.0),
        (1.299999999999, 60.0),
        (1.2999999999999, 60.0),
        (1.3, 120.0),
        (1.300000000001, 120.0),
    ] {
        let pid = &project::new_id();
        let mut book = review_montage::fixture(&p,pid,3);
        book.settings.lang = "en".into();
        book.settings.timeline = true;
        book.settings.tidy_pauses = false;
        let blocks = &mut book.chapters[0].blocks;
        blocks[0].speaker = "Intro".into();
        blocks[0].hidden = true;
        blocks[0].start = Some(3599.0);
        blocks[0].end = Some(3600.0);
        blocks[0].pause_ms = Some(0);
        let sr = jobs::SR as usize;
        for (block, len) in blocks[1..].iter_mut().zip([2 * sr, 4 * sr / 3]) {
            let take = &mut block.takes[0];
            take.duration = len as f64 / sr as f64;
            std::fs::write(jobs::takes_dir(&p,pid).join(&take.file),
                crate::audio::wavio::encode_wav(&vec![0.25; len],jobs::SR as i32,1)).unwrap();
        }
        blocks[1].takes[0].qc.as_mut().unwrap().timed[1] = ("words".into(),start,1.8);
        let left = blocks[1].id.clone();
        let right = blocks[2].id.clone();
        save(&p.workspace,pid,&book).unwrap();
        let review = || send(&app,pid,"POST","review",json!({"ids":[left,right]}),200);
        let first = review().await;
        assert_eq!(first["blocks"][0]["start"],0);
        assert!((first["blocks"][0]["active_wpm"].as_f64().unwrap() - expected_wpm).abs() < 1e-8);
        assert_eq!(first["blocks"][1]["active_wpm"],90.0);
        let comparisons = [(&left,"next"),(&right,"previous"),(&left,"approved"),(&right,"approved")];
        let mut revision = first["revision"].clone();
        for (id,kind) in comparisons {
            let body = json!({"snapshot":first["snapshot"],"revision":revision,
                "fingerprint":signal(&first,id,kind)["fingerprint"],"decision":"accept"});
            revision = send(&app,pid,"POST","decisions",body,200).await["revision"].clone();
        }
        let saved = review().await;
        crate::speech::edit(&p.workspace,pid,|b| b.chapters[0].blocks[0].hidden = false).unwrap();
        let shifted = review().await;
        assert_eq!(shifted["blocks"][0]["start"],3600 * sr);
        assert_eq!(shifted["blocks"][0]["word_count"],2);
        assert_eq!(shifted["blocks"][0]["active_seconds"],first["blocks"][0]["active_seconds"]);
        assert_eq!(shifted["blocks"][0]["active_wpm"],first["blocks"][0]["active_wpm"]);
        for (id,kind) in comparisons {
            let old = signal(&saved,id,kind);
            let new = signal(&shifted,id,kind);
            assert_eq!(old["decision"]["decision"],"accept");
            assert_eq!(old["delta_pct"],new["delta_pct"]);
            assert_eq!(old["fingerprint"],new["fingerprint"]);
            assert_eq!(old["decision"],new["decision"]);
        }
        crate::speech::edit(&p.workspace,pid,|b| {
            let qc = b.chapters[0].blocks[1].takes[0].qc.as_mut().unwrap();
            qc.timed[1].1 = if expected_wpm == 60.0 { 1.3 } else { 1.299999999999 };
        }).unwrap();
        let changed = review().await;
        for (id,kind) in comparisons {
            let old = signal(&shifted,id,kind);
            let new = signal(&changed,id,kind);
            assert!(old["delta_pct"].as_f64().unwrap() * new["delta_pct"].as_f64().unwrap() < 0.0);
            assert_ne!(old["fingerprint"],new["fingerprint"]);
            assert!(new.get("decision").is_none());
            reject_obsolete_signal(&app,&p,pid,&changed,old).await;
        }
    }
}

#[tokio::test]
async fn retained_word_count_binds_both_sides_and_approved_references() {
    let root = tempfile::tempdir().unwrap();
    let (app,p) = router(root.path());
    let pid = &project::new_id();
    let mut book = review_montage::fixture(&p,pid,3);
    book.settings.lang = "en".into();
    book.settings.tidy_pauses = false;
    let blocks = &mut book.chapters[0].blocks;
    blocks[0].hidden = true;
    blocks[0].speaker = "Intro".into();
    blocks[0].pause_ms = Some(0);
    blocks[0].takes[0].duration = 0.4;
    let intro = vec![0.25; jobs::SR as usize * 2 / 5];
    std::fs::write(jobs::takes_dir(&p,pid).join("0.wav"),
        crate::audio::wavio::encode_wav(&intro,jobs::SR as i32,1)).unwrap();
    blocks[1].pause_ms = Some(-200);
    blocks[1].takes[0].qc.as_mut().unwrap().timed = vec![
        ("One".into(),0.05,0.2), ("two".into(),0.3,0.5), ("three".into(),0.6,0.8),
    ];
    blocks[2].cut_previous = true;
    let left = blocks[1].id.clone();
    let right = blocks[2].id.clone();
    save(&p.workspace,pid,&book).unwrap();
    let review = || send(&app,pid,"POST","review",json!({"ids":[left,right]}),200);
    let first = review().await;
    assert_eq!(first["blocks"][0]["word_count"],3);
    let comparisons = [(&left,"next"),(&right,"previous"),(&left,"approved"),(&right,"approved")];
    let mut revision = first["revision"].clone();
    for (id,kind) in comparisons {
        let body = json!({"snapshot":first["snapshot"],"revision":revision,
            "fingerprint":signal(&first,id,kind)["fingerprint"],"decision":"accept"});
        revision = send(&app,pid,"POST","decisions",body,200).await["revision"].clone();
    }
    let unchanged = review().await;
    crate::speech::edit(&p.workspace,pid,|b| b.chapters[0].blocks[0].hidden = false).unwrap();
    let shifted = review().await;
    assert_eq!(shifted["blocks"][0]["seconds"],first["blocks"][0]["seconds"]);
    assert_eq!(shifted["blocks"][0]["word_count"],3);
    for (id,kind) in comparisons {
        let old = signal(&unchanged,id,kind);
        let moved = signal(&shifted,id,kind);
        assert_eq!(old["fingerprint"],moved["fingerprint"]);
        assert_eq!(old["decision"],moved["decision"]);
    }
    // A word ending on the cut survives any absolute offset. Move it one frame beyond the cut.
    crate::speech::edit(&p.workspace,pid,|b| {
        b.chapters[0].blocks[1].takes[0].qc.as_mut().unwrap().timed[2].2 = 0.8 + 1.0 / jobs::SR as f64;
    }).unwrap();
    let shifted = review().await;
    assert_eq!(shifted["blocks"][0]["seconds"],first["blocks"][0]["seconds"]);
    assert_eq!(shifted["blocks"][0]["word_count"],2);
    for (id,kind) in comparisons {
        let old = signal(&unchanged,id,kind);
        let new = signal(&shifted,id,kind);
        assert_eq!(old["decision"]["decision"],"accept");
        assert_ne!(old["fingerprint"],new["fingerprint"]);
        assert!(new.get("decision").is_none());
        reject_obsolete_signal(&app,&p,pid,&shifted,old).await;
    }
}

#[tokio::test]
async fn decisions_survive_an_earlier_offset_but_not_a_local_pause_change() {
    let root = tempfile::tempdir().unwrap();
    let (app, p) = router(root.path());
    let pid = &project::new_id();
    let mut book = review_montage::fixture(&p, pid, 3);
    book.settings.lang = "en".into();
    book.settings.tidy_pauses = false;
    book.settings.timeline = true;
    let blocks = &mut book.chapters[0].blocks;
    blocks[0].speaker = "Intro".into();
    blocks[0].start = Some(0.0);
    blocks[0].end = Some(1.0);
    let take = &mut blocks[1].takes[0];
    take.duration = 3.0;
    take.qc.as_mut().unwrap().timed = vec![("Two".into(),0.1,0.3),("words".into(),1.4,1.8)];
    let write_clip = |file: &str, seconds: usize| {
        let samples = vec![0.25; jobs::SR as usize * seconds];
        std::fs::write(jobs::takes_dir(&p,pid).join(file),
            crate::audio::wavio::encode_wav(&samples,jobs::SR as i32,1)).unwrap();
    };
    write_clip("1.wav",3);
    save(&p.workspace,pid,&book).unwrap();
    let a = &book.chapters[0].blocks[1].id;
    let b = &book.chapters[0].blocks[2].id;
    let review = || send(&app,pid,"POST","review",json!({"ids":[a,b]}),200);
    let first = review().await;
    let comparisons = [(a,"next"),(b,"previous"),(a,"approved"),(b,"approved")];
    let mut revision = first["revision"].clone();
    for (id,kind) in comparisons {
        let body = json!({"revision":revision,"snapshot":first["snapshot"],
            "fingerprint":signal(&first,id,kind)["fingerprint"],"decision":"accept"});
        revision = send(&app,pid,"POST","decisions",body,200).await["revision"].clone();
    }
    crate::speech::edit(&p.workspace,pid,|b| {
        let intro = &mut b.chapters[0].blocks[0];
        intro.start = Some(100.0);
        intro.end = Some(101.0);
    }).unwrap();
    let shifted = review().await;
    assert_ne!(first["snapshot"],shifted["snapshot"]);
    assert_eq!(shifted["blocks"][0]["start"].as_u64().unwrap(),
        first["blocks"][0]["start"].as_u64().unwrap() + 100 * jobs::SR as u64);
    crate::speech::edit(&p.workspace,pid,|b| {
        b.chapters[0].blocks[1].takes[0].qc.as_mut().unwrap().timed[1].1 = 1.5;
    }).unwrap();
    let changed = review().await;
    for (id,kind) in comparisons {
        let original = signal(&first,id,kind);
        let restored = signal(&shifted,id,kind);
        assert_eq!(original["fingerprint"],restored["fingerprint"]);
        assert_eq!(restored["decision"]["decision"],"accept");
        let local = signal(&changed,id,kind);
        assert_ne!(original["fingerprint"],local["fingerprint"]);
        assert!(local.get("decision").is_none());
    }
}

#[tokio::test]
async fn natural_boundary_has_no_tail_but_an_actual_cut_does() {
    let root = tempfile::tempdir().unwrap();
    let (app, p) = router(root.path());
    let pid = &project::new_id();
    let mut book = review_montage::fixture(&p, pid, 3);
    book.settings.timeline = true;
    book.settings.tidy_pauses = false;
    for (i, block) in book.chapters[0].blocks.iter_mut().enumerate() {
        block.start = Some(i as f64);
        block.end = Some(i as f64 + 1.0);
    }
    let middle = &mut book.chapters[0].blocks[1];
    middle.cut_previous = true;
    middle.takes[0].qc.as_mut().unwrap().timed.push(("third".into(),0.85,0.95));
    let id = middle.id.clone();
    save(&p.workspace,pid,&book).unwrap();
    let review = || send(&app,pid,"POST","review",json!({"ids":[id]}),200);
    let first = review().await;
    let replace = |samples: usize| {
        std::fs::write(jobs::takes_dir(&p,pid).join("0.wav"),
            crate::audio::wavio::encode_wav(&vec![0.2; samples],jobs::SR as i32,1)).unwrap();
    };
    replace(jobs::SR as usize);
    let natural = review().await;
    assert_eq!(signal(&first,&id,"next"),signal(&natural,&id,"next"));
    replace(jobs::SR as usize + 240);
    let cut = review().await;
    assert_ne!(signal(&natural,&id,"next")["fingerprint"],signal(&cut,&id,"next")["fingerprint"]);
}

#[tokio::test]
async fn alternating_missing_audio_never_builds_join_scopes() {
    let root = tempfile::tempdir().unwrap();
    let (app, p) = router(root.path());
    let pid = &project::new_id();
    let mut book = review_montage::fixture(&p, pid, 8);
    for block in book.chapters[0].blocks.iter_mut().step_by(2) {
        block.active = None;
        block.approved_take = None;
        block.review.clear();
        block.takes.clear();
    }
    save(&p.workspace,pid,&book).unwrap();
    let report = send(&app,pid,"POST","review",json!({}),200).await;
    assert_eq!(report["coverage"]["measured"],4);
    assert_eq!(report["signals"],json!([]));
    assert_eq!(report["joins"].as_array().unwrap().len(),7);
}

#[tokio::test]
async fn join_tracks_render_settings_and_only_intersecting_voices() {
    let root = tempfile::tempdir().unwrap();
    let (app, p) = router(root.path());
    let pid = &project::new_id();
    let mut book = review_montage::fixture(&p, pid, 4);
    book.settings.lang = "en".into();
    book.settings.timeline = true;
    for (block, start) in book.chapters[0].blocks.iter_mut().zip([0.0, 1.0, 0.5, 5.0]) {
        block.start = Some(start);
        block.end = Some(start + 1.0);
    }
    book.chapters[0].blocks[1].takes[0].qc.as_mut().unwrap().timed.push(("third".into(),0.85,0.95));
    save(&p.workspace,pid,&book).unwrap();
    let id = &book.chapters[0].blocks[0].id;
    let review = || send(&app,pid,"POST","review",json!({"ids":[id],"threshold_pct":10}),200);
    let first = review().await;
    let body = json!({"revision":first["revision"],"snapshot":first["snapshot"],
        "fingerprint":signal(&first,id,"next")["fingerprint"],"decision":"accept"});
    send(&app,pid,"POST","decisions",body,200).await;
    for (file, retained) in [("3.wav",true),("2.wav",false)] {
        std::fs::write(jobs::takes_dir(&p,pid).join(file),
            crate::audio::wavio::encode_wav(&vec![0.2; jobs::SR as usize],jobs::SR as i32,1)).unwrap();
        assert_eq!(signal(&review().await,id,"next").get("decision").is_some(),retained);
    }
    let before = review().await;
    crate::speech::edit(&p.workspace,pid,|b| b.settings.level_pieces = true).unwrap();
    let after = review().await;
    for kind in ["next","approved"] {
        assert_ne!(signal(&before,id,kind)["fingerprint"],signal(&after,id,kind)["fingerprint"]);
    }
}

#[tokio::test]
async fn membership_changes_and_unusable_inactive_reference() {
    let root = tempfile::tempdir().unwrap();
    let (app, p) = router(root.path());
    let pid = &project::new_id();
    let mut book = review_montage::fixture(&p, pid, 3);
    let blocks = &mut book.chapters[0].blocks;
    blocks[1].takes[0].qc.as_mut().unwrap().timed.push(("third".into(),0.85,0.95));
    blocks[2].takes.push(project::Take { n: 2, ..Default::default() });
    save(&p.workspace,pid,&book).unwrap();
    let ids: Vec<_> = book.blocks().map(|b| &b.id).collect();
    let mut body = json!({"chapter":book.chapters[0].id,"start_id":ids[0],"end_id":ids[2],
        "plan":{"kind":"reference","block_id":ids[2],"take":2}});
    let before = snapshot(&p,pid);
    send(&app,pid,"POST","annotations",body.clone(),400).await;
    assert_eq!(snapshot(&p,pid),before);
    body["plan"] = json!({"kind":"tempo","target_wpm":140});
    send(&app,pid,"POST","annotations",body,200).await;
    let review = || send(&app,pid,"POST","review",json!({}),200);
    let first = review().await;
    crate::speech::edit(&p.workspace,pid,|b| {
        b.chapters[0].blocks.insert(2, project::Block {
            id: project::new_id(), text: "New".into(), ..Default::default()
        });
    }).unwrap();
    let changed = review().await;
    assert_ne!(signal(&first,ids[0],"next")["fingerprint"],signal(&changed,ids[0],"next")["fingerprint"]);
}

#[tokio::test]
async fn low_threshold_decision_expires_when_rendered_gap_changes() {
    let root = tempfile::tempdir().unwrap();
    let (app, p) = router(root.path());
    let pid = &project::new_id();
    let book = review_montage::fixture(&p, pid, 2);
    let id = &book.chapters[0].blocks[0].id;
    let samples = vec![0.25; jobs::SR as usize * 115 / 100];
    std::fs::write(jobs::takes_dir(&p,pid).join("1.wav"),
        crate::audio::wavio::encode_wav(&samples,jobs::SR as i32,1)).unwrap();
    save(&p.workspace,pid,&book).unwrap();
    let review = || send(&app,pid,"POST","review",json!({"threshold_pct":10}),200);
    let first = review().await;
    let join = signal(&first,id,"next");
    assert!(join["delta_pct"].as_f64().unwrap() < 20.0);
    let body = json!({"revision":first["revision"],"snapshot":first["snapshot"],
        "fingerprint":join["fingerprint"],"decision":"accept"});
    send(&app,pid,"POST","decisions",body,200).await;
    assert_eq!(signal(&review().await,id,"next")["decision"]["decision"],"accept");
    crate::speech::edit(&p.workspace,pid,|b| b.settings.pause_same_ms += 100).unwrap();
    let changed = review().await;
    assert_ne!(first["joins"][0]["gap_samples"],changed["joins"][0]["gap_samples"]);
    assert!(signal(&changed,id,"next").get("decision").is_none());
}

#[tokio::test]
async fn reference_text_and_active_or_inactive_audio_bind_only_the_marked_range() {
    let root = tempfile::tempdir().unwrap();
    let (app, p) = router(root.path());
    let pid = &project::new_id();
    let mut book = review_montage::fixture(&p, pid, 3);
    let blocks = &mut book.chapters[0].blocks;
    blocks[1].takes[0].qc.as_mut().unwrap().timed.push(("third".into(),0.85,0.95));
    let mut alternate = blocks[2].takes[0].clone();
    alternate.n = 2;
    alternate.file = "alternate.wav".into();
    blocks[2].takes.push(alternate);
    save(&p.workspace,pid,&book).unwrap();
    let ids: Vec<_> = book.blocks().map(|b| &b.id).collect();
    let review = || send(&app,pid,"POST","review",json!({}),200);
    for (n, file) in [(1,"2.wav"),(2,"alternate.wav")] {
        let body = json!({"chapter":book.chapters[0].id,"start_id":ids[0],"end_id":ids[0],
            "plan":{"kind":"reference","block_id":ids[2],"take":n}});
        let saved = send(&app,pid,"POST","annotations",body,200).await;
        let annotation_id = saved["annotation"]["id"].as_str().unwrap();
        let first = review().await;
        let body = json!({"revision":first["revision"],"snapshot":first["snapshot"],
            "fingerprint":signal(&first,ids[0],"next")["fingerprint"],"decision":"accept"});
        send(&app,pid,"POST","decisions",body,200).await;
        assert_eq!(signal(&review().await,ids[0],"next")["decision"]["decision"],"accept");
        std::fs::write(jobs::takes_dir(&p,pid).join(file),
            crate::audio::wavio::encode_wav(&vec![0.2; jobs::SR as usize],jobs::SR as i32,1)).unwrap();
        let changed = review().await;
        assert!(signal(&changed,ids[0],"next").get("decision").is_none());
        assert_eq!(signal(&first,ids[1],"previous"),signal(&changed,ids[1],"previous"));
        crate::speech::edit(&p.workspace,pid,|b| b.chapters[0].blocks[2].text.push('!')).unwrap();
        assert_ne!(signal(&changed,ids[0],"next"),signal(&review().await,ids[0],"next"));
        send(&app,pid,"DELETE",&format!("annotations/{annotation_id}"),Value::Null,200).await;
    }
}

#[tokio::test]
async fn decisions_follow_only_their_join_and_current_signal() {
    let root = tempfile::tempdir().unwrap();
    let (app,p) = router(root.path());
    let pid = &project::new_id();
    let mut book = review_montage::fixture(&p,pid,4);
    book.chapters[0].blocks[1].takes[0].qc.as_mut().unwrap().timed.push(("third".into(),0.85,0.95));
    save(&p.workspace,pid,&book).unwrap();
    let ids: Vec<_> = book.blocks().map(|b| &b.id).collect();
    let review = || send(&app,pid,"POST","review",json!({}),200);
    let first = review().await;
    let mut decision = json!({"revision":first["revision"],"snapshot":first["snapshot"],
        "fingerprint":signal(&first,ids[1],"previous")["fingerprint"],"decision":"fix","remark":"slow down"});
    let saved = send(&app,pid,"POST","decisions",decision.clone(),200).await;
    let before = snapshot(&p,pid);
    send(&app,pid,"POST","decisions",decision.clone(),409).await;
    decision["revision"] = saved["revision"].clone();
    let mut fake = decision.clone();
    fake["fingerprint"] = json!("unknown");
    send(&app,pid,"POST","decisions",fake,409).await;
    let partial = send(&app,pid,"POST","review",json!({"ids":[ids[3]]}),200).await;
    assert_eq!(partial["signals"],json!([]));
    let again = review().await;
    assert_eq!(snapshot(&p,pid),before);
    assert_eq!(signal(&again,ids[1],"previous")["decision"],json!({"decision":"fix","remark":"slow down"}));
    assert!(signal(&again,ids[1],"next").get("decision").is_none());
    for i in [1,0] {
        let body = json!({"chapter":book.chapters[0].id,"start_id":ids[i],"end_id":ids[i+1],
            "plan":{"kind":"pause","pause_ms":400}});
        send(&app,pid,"POST","annotations",body,200).await;
        let report = review().await;
        assert_eq!(report["snapshot"],first["snapshot"]);
        assert_ne!(signal(&report,ids[1],"next")["fingerprint"],signal(&first,ids[1],"next")["fingerprint"]);
        assert_eq!(signal(&report,ids[1],"previous").get("decision").is_some(),i == 1);
    }
    let changed = review().await;
    decision["revision"] = changed["revision"].clone();
    let before = snapshot(&p,pid);
    send(&app,pid,"POST","decisions",decision.clone(),409).await;
    assert_eq!(snapshot(&p,pid),before);
    decision["fingerprint"] = signal(&changed,ids[1],"previous")["fingerprint"].clone();
    decision["decision"] = json!("accept");
    let saved = send(&app,pid,"POST","decisions",decision.clone(),200).await;
    assert_eq!(signal(&review().await,ids[1],"previous")["decision"]["decision"],"accept");
    assert_eq!(load(&p.workspace,pid).unwrap().chapters,book.chapters);
    decision["revision"] = saved["revision"].clone();
    let samples = vec![0.15; jobs::SR as usize];
    std::fs::write(jobs::takes_dir(&p,pid).join("0.wav"),
        crate::audio::wavio::encode_wav(&samples,jobs::SR as i32,1)).unwrap();
    let before = snapshot(&p,pid);
    send(&app,pid,"POST","decisions",decision,409).await;
    assert_eq!(snapshot(&p,pid),before);
    assert!(signal(&review().await,ids[1],"previous").get("decision").is_none());
}
