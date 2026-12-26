use super::*;
use crate::speech::storage;
use crate::app::project_revision_at;
use std::fs;

fn recording() -> SpeechProject {
    let mut project = from_lines("Book", "Hello.\nHello.", "Narrator");
    for block in &mut project.chapters[0].blocks {
        assert_eq!(approved_number(block), None);
        assert!(!active_approved(block) && !block.approved_take_inferred);
        block.takes = (1..=2).map(|n| Take {
            n, file: "same.wav".into(), key: "old".into(), duration: 1.0,
            source: "own".into(), spoken_text: Some("Hello.".into()), spoken_lang: Some("en".into()),
            ..Default::default()
        }).collect();
        block.active = Some(1);
    }
    project.chapters[0].blocks[0].review = "approved".into();
    project
}

#[test]
fn old_put_does_not_approve_the_other_take() {
    let was = recording();
    let mut next = was.clone();
    next.chapters[0].blocks[0].active = Some(2);
    reset_moved_checks(&mut next, &was);
    let block = &next.chapters[0].blocks[0];
    assert_eq!(status(block, "new"), "stale");
    assert_eq!(status_for(&next, block, "new"), "stale");
    assert_eq!(approved_number(block), Some(1));
    assert!(block.approved_take_inferred);
    assert_eq!(status(block, "old"), "ready");
    assert!(!active_approved(block));
    let block = &mut next.chapters[0].blocks[0];
    block.pinned = Some(1);
    block.error = Some(BlockError { key: "new".into(), ..Default::default() });
    assert_eq!(status(block, "new"), "failed");
    block.takes[1].key = "!dictionary-error:x".into();
    assert_eq!(status(block, "!dictionary-error:x"), "stale");
    block.active = Some(1);
    assert!(active_approved(block));
    for text in ["Changed.", "Hello."] {
        block.text = text.into();
        assert_eq!(status(block, "new"), "ready");
    }
    block.text = "(тихо)".into();
    next.settings.engine = crate::engines::models::DRAMA_TTS.into();
    for take in &mut block.takes {
        take.source = "synth".into();
    }
    let mut probe = block.clone();
    assert_eq!(status_for(&next, &probe, "new"), "ready");
    probe.active = Some(2);
    assert_eq!(status_for(&next, &probe, "new"), "skipped");
    probe.takes[1].source = "own".into();
    assert_eq!(status_for(&next, &probe, "new"), "failed");
}

#[test]
fn copied_ids_and_replaced_audio_do_not_inherit_approval() {
    let mut was = recording();
    infer_approvals(&mut was);
    for change in 0..5 {
        let mut next = was.clone();
        let block = &mut next.chapters[0].blocks[0];
        match change {
            0 => block.takes[0].file = "replacement.wav".into(),
            1 => block.takes[0].source = "ab".into(),
            2 => block.takes[0].cut = Some([0.1, 0.8]),
            3 => block.id = new_id(),
            _ => {
                block.takes.remove(0);
                block.active = Some(2);
            }
        }
        reset_moved_checks(&mut next, &was);
        infer_approvals(&mut next);
        let block = &next.chapters[0].blocks[0];
        assert_eq!((block.approved_take, block.approved_take_inferred), (None, false));
        assert_eq!(status(block, "new"), "stale");
    }
}

#[test]
fn moved_line_keeps_its_decision_not_its_neighbor() {
    let mut was = recording();
    was.settings.timeline = true;
    for block in &mut was.chapters[0].blocks {
        block.start = Some(0.0);
        block.end = Some(1.0);
    }
    infer_approvals(&mut was);
    let mut next = was.clone();
    let mut moved = next.chapters[0].blocks.remove(0);
    moved.approved_take_inferred = false;
    next.chapters.push(Chapter { id: new_id(), blocks: vec![moved], ..Default::default() });
    reset_moved_checks(&mut next, &was);
    let shown = with_status(&next, &BTreeMap::new());
    for (i, block) in next.blocks().enumerate() {
        assert_eq!(active_approved(block), i == 1);
        assert_eq!(block.approved_take_inferred, i == 1);
        let status = &shown["status"][&block.id];
        assert_eq!(status["state"], if i == 1 { "ready" } else { "stale" });
        assert_eq!(status["fit"], fit_forecast(&next, block).unwrap());
    }
    next.chapters[1].blocks[0].hidden = true;
    let id = &next.chapters[1].blocks[0].id;
    let hidden = with_status(&next, &BTreeMap::new());
    assert_eq!(hidden["status"][id]["state"], "skipped");
    assert!(hidden["status"][id].get("fit").is_none());
}

#[test]
fn historical_note_does_not_approve_future_audio_and_fix_requires_a_new_decision() {
    let mut was = recording();
    let mut next = was.clone();
    was.chapters[0].blocks[0].takes.clear();
    was.chapters[0].blocks[0].active = None;
    assert_eq!(status(&was.chapters[0].blocks[0], "new"), "pending");
    reset_moved_checks(&mut next, &was);
    assert!(!active_approved(&next.chapters[0].blocks[0]));
    for review in ["approved", "fix", "approved", ""] {
        let before = next.clone();
        let block = &mut next.chapters[0].blocks[0];
        if block.review == "fix" {
            block.active = Some(2);
        }
        block.review = review.into();
        reset_moved_checks(&mut next, &before);
        let block = &next.chapters[0].blocks[0];
        assert_eq!(block.approved_take, if review == "approved" { block.active } else { None });
        assert!(!block.approved_take_inferred);
        assert_eq!(active_approved(block), review == "approved");
        if review == "fix" {
            assert_eq!(status(block, "new"), "stale");
        }
    }
}

async fn request(router: &axum::Router, method: &str, pid: &str, body: Value) -> Value {
    use tower::ServiceExt;
    let request = axum::http::Request::builder().method(method).uri(format!("/projects/{pid}"))
        .header("content-type", "application/json")
        .body(axum::body::Body::from(body.to_string())).unwrap();
    let response = router.clone().oneshot(request).await.unwrap();
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(status, axum::http::StatusCode::OK, "{value}");
    value
}

#[tokio::test]
async fn legacy_get_put_reopens_with_one_revision_and_intact_dictionary() {
    use crate::speech::http;
    let root = tempfile::tempdir().unwrap();
    let state = crate::AppState::new(root.path());
    let workspace = state.workspace.clone();
    let router = axum::Router::new()
        .route("/projects/{pid}", axum::routing::get(http::get).put(http::put))
        .with_state(state);
    for inline in [true, false] {
        let pid = new_id();
        let dir = workspace.join(&pid);
        let file = dir.join("project.json");
        let side = dir.join("dictionary.json");
        let mut project = recording();
        project.dictionary.push(crate::text::pron_dict::Entry {
            id: "first".into(), find: "cat".into(), say: "kitten".into(), ..Default::default()
        });
        storage::save(&workspace, &pid, &project).unwrap();
        if inline {
            fs::write(&file, serde_json::to_vec(&project).unwrap()).unwrap();
            fs::remove_file(&side).unwrap();
        }
        let before = fs::read(&file).unwrap();
        let revision = project_revision_at(&dir).unwrap();
        let loaded = storage::load(&workspace, &pid).unwrap();
        let id = &loaded.chapters[0].blocks[0].id;
        assert_ne!(id, &loaded.chapters[0].blocks[1].id);
        assert!(loaded.chapters[0].blocks[0].approved_take_inferred);
        let mut body = request(&router, "GET", &pid, Value::Null).await;
        assert_eq!(body["status"][id]["state"], "ready");
        assert_eq!(fs::read(&file).unwrap(), before);
        assert_eq!(project_revision_at(&dir).unwrap(), revision);
        let block = body["chapters"][0]["blocks"][0].as_object_mut().unwrap();
        assert_eq!(block.remove("approved_take"), Some(json!(1)));
        assert_eq!(block.remove("approved_take_inferred"), Some(json!(true)));
        block.insert("active".into(), json!(2));
        let saved = request(&router, "PUT", &pid, body).await;
        assert_eq!(saved["status"][id]["state"], "stale");
        assert_eq!(request(&router, "GET", &pid, Value::Null).await, saved);
        let reopened = storage::load(&workspace, &pid).unwrap();
        assert_eq!(reopened.dictionary, project.dictionary);
        assert_eq!(approved_number(&reopened.chapters[0].blocks[1]), None);
        let block = &reopened.chapters[0].blocks[0];
        assert_eq!((block.active, block.approved_take, block.approved_take_inferred), (Some(2), Some(1), true));
        assert_eq!(block.takes, loaded.chapters[0].blocks[0].takes);
        let disk: Value = serde_json::from_slice(&fs::read(&file).unwrap()).unwrap();
        assert_eq!(disk["chapters"], saved["chapters"]);
        assert_eq!(disk["dictionary"], json!([]));
        assert_eq!(project_revision_at(&dir).unwrap(), revision + 1);

        let snapshot = || (fs::read(&file).unwrap(), fs::read(&side).unwrap(), project_revision_at(&dir).unwrap());
        let original = snapshot();
        for case in 0..4 {
            let result = storage::try_edit(&workspace, &pid, |project| {
                project.dictionary.clear();
                let block = &mut project.chapters[0].blocks[0];
                match case {
                    0 => return Err("refused".into()),
                    1 => block.approved_take = Some(99),
                    2 => block.takes.push(block.takes[0].clone()),
                    _ => block.approved_take = None,
                }
                Ok(())
            });
            assert!(result.is_err());
            assert_eq!(snapshot(), original);
        }
        assert_eq!(request(&router, "GET", &pid, Value::Null).await, saved);
        storage::edit(&workspace, &pid, |p| p.chapters[0].blocks[0].review = "fix".into()).unwrap();
        let fixed = storage::load(&workspace, &pid).unwrap();
        let block = &fixed.chapters[0].blocks[0];
        assert_eq!((block.review.as_str(), block.approved_take, block.approved_take_inferred), ("fix", None, false));
    }
}
