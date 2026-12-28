use super::*;

#[test]
fn package_rejects_host_fields_and_online_import() {
    let root = tempfile::tempdir().unwrap();
    let downloads = Downloads::open(root.path());
    let mut package = serde_json::json!({"unitId":"primary","releaseId":"a","variant":"q8_0",
        "digest":"0".repeat(64),"action":"update","offline":false});
    let target = serde_json::from_value(package.clone()).unwrap();
    assert_eq!(downloads.package(target, Some(root.path())).unwrap_err().code, "invalid_request");
    package["url"] = Value::String("https://example.invalid".into());
    assert!(serde_json::from_value::<packages::Target>(package).is_err());
    assert!(downloads.snapshot().unwrap().queue.items.is_empty());
}
