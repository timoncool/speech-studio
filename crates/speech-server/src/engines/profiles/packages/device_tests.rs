use super::*;
use std::fs;

fn cuda_route(id: &str, build: &str) -> Value {
    let mut row = tests::route();
    row["requested_backend"] = json!("gpu");
    row["planned_backend"] = json!("cuda");
    row["plannedTargetId"] = json!(id);
    row["requestedTargetId"] = json!(id);
    row["revision"] = json!(id);
    row["targets"] = json!([{"targetId":id,"backend":"cuda","state":"ready","build":build}]);
    row
}

#[test]
fn same_cuda_build_reuses_verified_model_without_sharing_target() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let models = root.join("models");
    fs::create_dir(&models).unwrap();
    let sessions = crate::model_storage::sessions(root);
    let snapshot = fixture();
    sessions.set_fixture(snapshot.clone());
    let downloads = crate::app::Downloads::open(root);
    let describe_card = |id| describe(&cuda_route(id, "cuda13"), &sessions, &snapshot, &models, &json!({}))
        .unwrap().remove(0);
    let before = describe_card("a");
    assert_eq!(before["missingRoles"], json!(["weights"]));
    assert_eq!(before["downloadBytes"], 3);
    let path = models.join("audio8").join(speech_engines::audio8::GGUF);
    fs::create_dir(path.parent().unwrap()).unwrap();
    fs::write(path, b"abc").unwrap();
    let mut request = before["package"].clone();
    request["offline"] = true.into();
    assert!(downloads.package(serde_json::from_value(request).unwrap(), None).unwrap().is_none());
    let a = describe_card("a");
    let b = describe_card("b");
    assert_ne!(a["targetId"], b["targetId"]);
    assert_eq!(a["generation"], b["generation"]);
    assert_eq!(b["downloadBytes"], 0);
    assert_eq!(b["missingRoles"], json!([]));
    assert!(b["package"].is_null());
    assert!(downloads.snapshot().unwrap().queue.items.is_empty());
}

#[test]
fn changed_cuda_build_requires_the_new_revision_and_an_available_target() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let models = root.join("models");
    fs::create_dir(&models).unwrap();
    let sessions = crate::model_storage::sessions(root);
    let snapshot = fixture();
    sessions.set_fixture(snapshot.clone());
    let downloads = crate::app::Downloads::open(root);
    let old = cuda_route("a", "cuda12");
    let mut new = cuda_route("b", "cuda13");
    let request = serde_json::from_value(json!({"route_id":old["route_id"],"release_id":"one",
        "targetId":"a","revision":old["revision"]})).unwrap();
    let select = |row| activate(&sessions, &downloads, &models, &[row], &request, &json!({}), &snapshot, None);
    assert_eq!(select(new.clone()).unwrap_err(), "selection_changed");
    new["targets"] = json!([]);
    assert_eq!(select(new).unwrap_err(), "target_missing");
    assert!(downloads.snapshot().unwrap().queue.items.is_empty());
}
