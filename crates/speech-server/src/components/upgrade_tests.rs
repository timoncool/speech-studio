use super::*;
use super::tests::{TEST_JSON, TEST_KEYS, TEST_SIGNATURE};
use std::cell::Cell;

#[test]
fn legacy_v1_reads_the_same_windows_pins_without_package_support() {
    let bytes = include_bytes!("../../tests/fixtures/components/source-roundtrip.json");
    let legacy: Catalogue = serde_json::from_slice(bytes).unwrap();
    let envelope = parse(bytes).unwrap();
    let packages = packages::Snapshot::fixture(envelope.packages.unwrap());
    assert_eq!(legacy.schema, 1);
    assert_eq!(legacy.product, PRODUCT);
    assert_eq!(legacy.components, envelope.catalogue.components);
    assert_eq!(legacy.components.len(), 2);
    for (unit, path) in [("ffmpeg", "tools/ffmpeg/_ffmpeg.zip"), ("onnxruntime", "models/runtime/_ort.zip")] {
        let ComponentOverride::Files { files } = &legacy.components[&format!("{unit}@windows")] else { panic!() };
        let old = &files[path];
        let selection = packages.resolve(Build::Cpu, &[unit.into()], &BTreeMap::new(), BTreeMap::new());
        #[cfg(all(windows, target_arch = "x86_64"))]
        {
            let selected = selection.unwrap();
            let pin = &selected.files()[0];
            assert_eq!(pin.root.destination(&pin.path), path);
            assert_eq!((&old.url, old.size, &old.sha256), (&pin.url, pin.bytes, &pin.sha256));
        }
        #[cfg(not(all(windows, target_arch = "x86_64")))]
        {
            assert!(selection.is_err());
            assert!(old.size > 0);
        }
    }
}

#[tokio::test]
async fn offline_reopen_and_signed_rollback_do_not_fetch_or_rewrite_the_program() {
    let root = tempfile::tempdir().unwrap();
    let root = root.path();
    let desktop: serde_json::Value = serde_json::from_str(include_str!("../../../../desktop/src-tauri/tauri.conf.json")).unwrap();
    let frontend: serde_json::Value = serde_json::from_str(include_str!("../../../../frontend/package.json")).unwrap();
    assert!(!frontend["version"].as_str().unwrap().is_empty());
    assert!(!env!("CARGO_PKG_VERSION").is_empty());
    let app_version = crate::app::service::app_version();
    assert_eq!(desktop["version"], app_version);
    let requests = Cell::new(0);
    let bytes = Cell::new(0);
    let transport = |_| {
        requests.set(requests.get() + 1);
        bytes.set(bytes.get() + TEST_JSON.len() + TEST_SIGNATURE.len());
        async { Ok((TEST_JSON.as_bytes().to_vec(), TEST_SIGNATURE.as_bytes().to_vec())) }
    };
    let store = channel::CatalogueStore::new(TEST_KEYS);
    let candidate = store.check(root, false, false, transport).await.unwrap().candidate.unwrap();
    assert_eq!(requests.get(), URLS.len());
    assert_eq!(bytes.get(), URLS.len() * (TEST_JSON.len() + TEST_SIGNATURE.len()));
    let accepted = store.accept(root, candidate.revision, &candidate.digest).unwrap();
    requests.set(0);
    bytes.set(0);
    for revision in [accepted.revision, built_in().catalogue.revision, accepted.revision] {
        let reopened = channel::CatalogueStore::new(TEST_KEYS);
        reopened.load_cached(root);
        let state = check_channel(&reopened, root, CheckMode::Candidate(None), transport).await.unwrap();
        assert_eq!(state.check_status, "offline");
        assert_eq!(state.revision, revision);
        assert_eq!(state.highest_revision, accepted.revision);
        assert_eq!((requests.get(), bytes.get()), (0, 0));
        assert_eq!(crate::app::service::app_version(), app_version);
        reopened.rollback(root).unwrap();
    }
}
