use super::*;
use super::tests::{historical_channel, TEST_JSON, TEST_KEYS, TEST_SIGNATURE};
use std::cell::Cell;

// RFC 8032 test vector 1 key, never accepted by the production channel.
pub(super) const UPGRADE_KEYS: &[&str] = &[PUBLIC_KEYS[0], "RWRyMzEtdGVzdNdamAGCsQq31Uv+08lkBzoO4XLz2qYjJa8CGmj3B1Ea"];
pub(super) const R3_JSON: &[u8] = br#"{"schema":1,"product":"speech-studio","revision":3,"updated_at":"2026-12-31","components":{"audiocpp-cpu@windows":{"files":{"tools/audiocpp-cpu/_server.zip":{"url":"https://example.org/audio/3.zip","size":139,"sha256":"50764fb9bf51d2a3b782c66b32dacd001227049a74dcb1a7176714dff216e9dd","mirrors":[]}}}}}"#.as_slice();
pub(super) const R3_SIGNATURE: &[u8] = b"dW50cnVzdGVkIGNvbW1lbnQ6IHRlc3QKUlVSeU16RXRkR1Z6ZEZXcXpFZ1lTdnBhMFZpdWxiQ3JaV2loYUxYN1cwS1gxVEswdnl3bkV0YnRzZThKUm5FdCs1UCt6bExabUQ1L25FenhpVDhqbHNBUFFiTmhsdUJxY2dZPQp0cnVzdGVkIGNvbW1lbnQ6IHRpbWVzdGFtcDoxNzk4NzA0NjczCk5mV2pYMWpyOWNtL2RJV1BtMlJkS1VJUTFEZUIvNXpEZGR0OGdTQmxyb2JoSzVraWJnZGpRNlh5bnFtU2oyMVUxWVJoNGpNOHI2eXQySkhQTjMzUURnPT0K".as_slice();

#[cfg(all(windows, target_arch = "x86_64"))]
#[tokio::test]
async fn signed_cpu_audio_upgrade_survives_recovery_and_rejects_substitution() {
    use base64::Engine;
    use speech_setup::{build, fetch_plan, file_identity, recover_installation, TransferPlan};
    use std::fs;

    let _history = historical_channel();


    use self::UPGRADE_KEYS as KEYS;
    let releases = [
        (
            2,
            br#"{"schema":1,"product":"speech-studio","revision":2,"updated_at":"2026-12-31","components":{"audiocpp-cpu@windows":{"files":{"tools/audiocpp-cpu/_server.zip":{"url":"https://example.org/audio/2.zip","size":139,"sha256":"533900db9952772aaf8d981c2668b698e0fcb1bb69caaa9bcdc8ba898fc5f53f","mirrors":[]}}}}}"#.as_slice(),
            b"dW50cnVzdGVkIGNvbW1lbnQ6IHRlc3QKUlVSeU16RXRkR1Z6ZEd5T2ROOXk3bDJ6V2k4VXJWd3FETVlxWm4rakxBQXRzZ0tpSUlzblZIKzA5M3pLdVF3R1dKdytrL25uc2Z6S2JUVE9HdUZ0S1Z4eTlFcWdFbHRBekEwPQp0cnVzdGVkIGNvbW1lbnQ6IHRpbWVzdGFtcDoxNzk4NzA0NjczCnhUVE1hT3hKSTNlUkZGdTh5RXVUUWR5b0I5em1OaFVNNlBKMmk4WDYra3ZHbUZrOCsycHRoOVJxQ0xVQTd1RWxQWElCVVkvblV3dnFtMU8xUjNST0JnPT0K".as_slice(),
            "UEsDBBQAAAAAAAAAIQDl1F0/AwAAAAMAAAATAAAAYXVkaW9jcHBfc2VydmVyLmV4ZW9sZFBLAQIUABQAAAAAAAAAIQDl1F0/AwAAAAMAAAATAAAAAAAAAAAAAAAAAAAAAABhdWRpb2NwcF9zZXJ2ZXIuZXhlUEsFBgAAAAABAAEAQQAAADQAAAAAAA==",
            b"old",
        ),
        (
            3,
            R3_JSON,
            R3_SIGNATURE,
            "UEsDBBQAAAAAAAAAIQBFRONrAwAAAAMAAAATAAAAYXVkaW9jcHBfc2VydmVyLmV4ZW5ld1BLAQIUABQAAAAAAAAAIQBFRONrAwAAAAMAAAATAAAAAAAAAAAAAAAAAAAAAABhdWRpb2NwcF9zZXJ2ZXIuZXhlUEsFBgAAAAABAAEAQQAAADQAAAAAAA==",
            b"new",
        ),
    ];
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let models = root.join("models");
    fs::create_dir_all(models.join(".download")).unwrap();
    let weights = models.join("unrelated.gguf");
    fs::write(&weights, b"weights").unwrap();
    let identity = || file_identity(root, &models, "models/unrelated.gguf").unwrap();
    let original = identity();
    let server = root.join("tools/audiocpp-cpu/audiocpp_server.exe");
    let receipt = server.with_file_name("_server.zip.json");
    let part = models.join(".download/tools_audiocpp-cpu__server.zip.part");
    assert!(!server.exists());

    let builds = Builds { audio: build::build(), ..variants::BUILDS };
    let cpu = build::component(Build::Cpu);
    let plan_for = |store: &channel::CatalogueStore| {
        let all = apply_to_manifest(&store.current(), builds, speech_setup::manifest());
        TransferPlan::full(root, &models, all, &[cpu.to_string()]).unwrap()
    };
    let store = channel::CatalogueStore::new(KEYS);
    for (revision, json, signature, archive, expected) in releases {
        assert!(verify(json, signature).is_err());
        let state = store.check(root, false, false, |_| async {
            Ok((json.to_vec(), signature.to_vec()))
        }).await.unwrap();
        let candidate = state.candidate.unwrap();
        assert_eq!(candidate.revision, revision);
        store.accept(root, revision, &candidate.digest).unwrap();
        let plan = plan_for(&store);
        assert_eq!(plan.pins().len(), 1);
        assert_eq!(plan.pins()[0].dest_rel, "tools/audiocpp-cpu/_server.zip");
        assert!(!plan.intact(&|| false).unwrap());
        let install = || fetch_plan(&plan, &|| false, &|_| {}, || Ok((None, ())), || Ok(()), |_| ());
        let bytes = base64::engine::general_purpose::STANDARD.decode(archive).unwrap();
        assert_eq!(bytes.len() as u64, plan.bytes());
        if revision == 3 {
            let previous = fs::read(&receipt).unwrap();
            let mut corrupt = bytes.clone();
            corrupt[0] ^= 1;
            fs::write(&part, corrupt).unwrap();
            assert_eq!(install().unwrap_err().code, "hash_mismatch");
            recover_installation(root, &models).unwrap();
            assert_eq!(fs::read(&server).unwrap(), b"old");
            assert_eq!(fs::read(&receipt).unwrap(), previous);
        }
        fs::write(&part, bytes).unwrap();
        install().unwrap();
        recover_installation(root, &models).unwrap();
        let reopened = channel::CatalogueStore::new(KEYS);
        reopened.load_cached(root);
        assert_eq!(reopened.current().catalogue.revision, revision);
        assert!(plan_for(&reopened).intact(&|| false).unwrap());
        assert_eq!(fs::read(&server).unwrap().as_slice(), expected);
        assert_eq!(identity(), original);
        assert_eq!(fs::read(&weights).unwrap(), b"weights");
    }
}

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
    let _history = historical_channel();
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
