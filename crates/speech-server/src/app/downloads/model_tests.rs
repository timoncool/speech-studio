use super::*;
use super::model_events::Delivery;
use crate::app::component_sessions::{Action, Request};
use serde_json::json;
use std::fs;

#[test]
fn only_addressed_weights_count_in_a_mixed_legacy_component() {
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path();
    let models = data.join("models");
    fs::create_dir(&models).unwrap();
    let catalog = setup::manifest();
    let component = catalog.iter().find(|c| c.id == "sortformer").unwrap();
    let weights = component.files[0].dest_rel;
    let license = component.files[1].dest_rel;
    let transfer = setup::TransferPlan::addressed(data, &models, catalog.clone(), &[("sortformer", license)]).unwrap();
    let delivery = Delivery::new(&transfer, None, data, &models);
    delivery.observe(&json!({"phase":"download"}));
    delivery.observe(&json!({"phase":"verify","file":license}));
    assert!(!delivery.counts(true, None));
    assert!(!delivery.counts(false, None));

    let transfer = setup::TransferPlan::full(data, &models, catalog, &["sortformer".into()]).unwrap();
    let delivery = Delivery::new(&transfer, None, data, &models);
    delivery.observe(&json!({"phase":"verify","file":weights}));
    delivery.observe(&json!({"phase":"download","parts":[{"component":"sortformer","total":2660}]}));
    delivery.observe(&json!({"phase":"verify","file":license}));
    assert!(!delivery.counts(true, None));
    assert!(!delivery.counts(false, None));
}

pub(in crate::app) fn exercise(parent: &Path) {
    let dir = tempfile::tempdir_in(parent).unwrap();
    let root = dir.path();
    let models = root.join("models");
    fs::create_dir(&models).unwrap();
    let downloads = Downloads::open(root);
    let sessions = crate::model_storage::sessions(root);
    let snapshot = crate::engines::profiles::packages::fixture();
    sessions.set_fixture(snapshot.clone());
    let plan = sessions.prepare(Request {
        unit_id: "audio8".into(), release_id: "one".into(), variant: "q8_0".into(),
        digest: snapshot.digest(), action: Action::Install, offline: false,
    }).unwrap();
    let transfer = plan.transfer().unwrap();
    let pin = transfer.pins()[0];
    let mut held = None;
    let job = downloads.enqueue(vec![], None, None, None, Some(plan.token().unwrap()), |run| {
        held = Some(run);
        Ok(())
    }).unwrap();
    let delivery = Delivery::new(&transfer, Some(&plan), root, &models);
    delivery.observe(&json!({"phase":"download"}));
    assert!(!delivery.counts(false, None));
    assert!(delivery.counts(false, Some(pin.dest_rel)));
    assert!(!delivery.counts(true, None));
    delivery.observe(&json!({"phase":"verify","file":pin.dest_rel}));
    assert!(!delivery.counts(true, None));
    delivery.observe(&json!({"phase":"verify","file":pin.dest_rel,"from_network":true}));
    assert!(delivery.counts(true, None));

    let part = speech_setup::part_path(root, pin);
    fs::create_dir_all(part.parent().unwrap()).unwrap();
    fs::write(part, b"abc").unwrap();
    held.unwrap()();
    let completed = downloads.active().unwrap();
    assert_eq!(completed.id, job.id);
    assert_eq!(completed.status, DownloadStatus::Completed, "{:?}", completed.error);

    let ids = vec!["langid".into(), "wespeaker".into(), "ffmpeg".into()];
    let prepared = downloads.prepare(&ids, None).unwrap();
    let mut paused = None;
    let first = downloads.start_with(ids.clone(), None, |run| {
        paused = Some(run);
        Ok(())
    }).unwrap();
    assert!(downloads.pause());
    paused.unwrap()();
    let mut retry = None;
    let next = downloads.start_with(ids, None, |run| {
        retry = Some(run);
        Ok(())
    }).unwrap();
    assert_eq!(next.id, first.id);
    assert_eq!(next.attempt, first.attempt + 1);
    let mut state = lock(&downloads.inner.state).clone();
    let tools = Delivery::new(&prepared.transfer, None, root, &models);
    let failure = || Err(DlError::new("network", "https://example.invalid/PrivatePath"));
    tools.observe(&json!({"phase":"download","parts":[{"component":"ffmpeg","total":3}]}));
    let dest = |id: &str| prepared.transfer.components().iter().find(|c| c.id == id).unwrap().files[0].dest_rel;
    let (model, tool_pin) = (dest("langid"), dest("ffmpeg"));
    tools.observe(&json!({"phase":"verify","from_network":true,"file":tool_pin}));
    tools.observe(&json!({"phase":"verify","file":model}));
    assert!(!tools.counts(true, None));
    assert!(!tools.counts(false, Some(tool_pin)));
    let mut tool = state.clone();
    downloads.finish(&mut tool, &next.id, next.attempt, failure(), tools.counts(false, Some(tool_pin)));
    assert_eq!(tool.active.unwrap().error_code.as_deref(), Some("network"));
    let mixed = Delivery::new(&prepared.transfer, None, root, &models);
    mixed.observe(&json!({"phase":"download","parts":[{"component":"langid"},{"component":"wespeaker"},{"component":"ffmpeg"}]}));
    let mut failed = state.clone();
    downloads.finish(&mut failed, &next.id, next.attempt, failure(), mixed.counts(false, Some(model)));
    for pin in prepared.transfer.pins() {
        mixed.observe(&json!({"phase":"verify","file":pin.dest_rel,"from_network":true}));
        assert!(!mixed.counts(false, Some(tool_pin)));
    }
    let mut cancelled = state.clone();
    downloads.finish(&mut cancelled, &next.id, next.attempt, Err(DlError::new(setup::CANCELLED, "stop")), mixed.counts(false, Some(model)));
    downloads.finish(&mut state, &next.id, first.attempt, failure(), mixed.counts(false, Some(model)));
    for _ in 0..2 {
        downloads.finish(&mut state, &next.id, next.attempt, Ok(Value::Null), mixed.counts(true, None));
    }
    assert_eq!(state.active.unwrap().status, DownloadStatus::Completed);
    downloads.control(&next.id, next.attempt, "cancel").unwrap();
    retry.unwrap()();
}
