use super::*;
use std::{cell::Cell, fs};

#[test]
fn stress_ru_is_addressed_only_by_consent_on_a_clean_installation() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let models = root.join("models");
    let id = Dictionary::IpaStressRu;
    let consent = id.consent();
    assert_eq!(Consent::parse(&consent.token().unwrap()).unwrap(), consent);
    assert_eq!(consent.version, "1.2.2");
    let catalog = setup::manifest();
    assert!(catalog.iter().flat_map(|c| c.files).all(|f| f.dest_rel != id.metadata().2));
    let general = TransferPlan::full(root, &models, catalog, &["ipa-stress-ru".into()]);
    assert_eq!(general.err().unwrap().code, "unknown_component");

    let plan = id.plan(root, &models, setup::manifest()).unwrap();
    assert_eq!(plan.ids(), ["ipa-stress-ru"]);
    assert_eq!(plan.pins().len(), 1);
    let pin = plan.pins()[0];
    assert_eq!(pin.dest_rel, "models/uccharan/stress-ru.ucd");
    assert_eq!(pin.size, 5_523_390);
    assert_eq!(pin.sha256, consent.sha256);
    assert!(!plan.intact(&|| false).unwrap());
    let rows = status(root, &models, setup::manifest);
    assert_eq!(rows[0]["installed"], false);
    assert!(rows[0]["reason"].is_null());
    assert_eq!(rows[0]["license"], "CC-BY-SA-4.0");
    assert_eq!(rows[0]["attribution"], "Wiktionary contributors via kaikki.org");
    assert!(!models.exists());
}

#[test]
fn stress_ru_rejects_catalog_substitution_and_stale_consent() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let models = root.join("models");
    let id = Dictionary::IpaStressRu;
    let mut consent = id.consent();
    consent.version = "1.2.1".into();
    assert_eq!(consent.token().unwrap_err().code, "requirement_changed");
    consent = id.consent();
    consent.sha256.clear();
    assert_eq!(consent.token().unwrap_err().code, "requirement_changed");

    let mut catalog = setup::manifest();
    let owner = catalog.iter_mut().find(|c| c.id == "ruaccent").unwrap();
    let mut pin = owner.files[0].clone();
    pin.dest_rel = id.metadata().2;
    owner.files = vec![pin].leak();
    assert_eq!(id.plan(root, &models, catalog).err().unwrap().code, "requirement_changed");
    let mut catalog = setup::manifest();
    catalog[0].id = "ipa-stress-ru";
    assert_eq!(id.plan(root, &models, catalog).err().unwrap().code, "requirement_changed");
    assert!(!models.exists());
}

#[test]
fn consent_is_exact_and_each_shared_plan_has_only_one_pin() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let models = root.join("models");
    for id in [Dictionary::IpaRuaccentHomographs, Dictionary::IpaRuaccentYoHomographs] {
        let plan = id.plan(root, &models, setup::manifest()).unwrap();
        assert_eq!(plan.ids(), ["ruaccent"]);
        assert_eq!(plan.pins().len(), 1);
        assert_eq!(plan.pins()[0].dest_rel, id.metadata().2);
        let mut consent = id.consent();
        assert_eq!(Consent::parse(&consent.token().unwrap()).unwrap(), consent);
        consent.sha256.clear();
        assert_eq!(consent.token().unwrap_err().code, "requirement_changed");
        let mut value = json!(id.consent());
        value["url"] = json!("https://example.invalid");
        assert!(serde_json::from_value::<Consent>(value).is_err());
    }
    let rows = status(root, &models, setup::manifest);
    assert_eq!(rows.as_array().unwrap().len(), 3);
    assert_eq!(rows[0]["source"], "uccharan_stress_ru");
    assert_eq!(rows[2]["sharedComponent"], "ruaccent");
    assert!(!models.exists());
}

fn fixture(root: &Path) -> TransferPlan {
    let mut owner = setup::manifest().into_iter().find(|c| c.id == "ruaccent").unwrap();
    let rel = Dictionary::IpaRuaccentHomographs.metadata().2;
    let mut pin = owner.files.iter().find(|f| f.dest_rel == rel).unwrap().clone();
    pin.size = 3;
    pin.sha256 = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
    owner.files = vec![pin].leak();
    owner.size = 3;
    owner.markers = &[];
    let plan = TransferPlan::addressed(root, &root.join("models"), vec![owner], &[("ruaccent", rel)]).unwrap();
    plan.reserve().unwrap();
    plan
}

#[test]
fn verified_part_survives_restart_and_an_unrelated_partial_is_not_overwritten() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let models = root.join("models");
    let dest = root.join(Dictionary::IpaRuaccentHomographs.metadata().2);
    fs::create_dir_all(dest.parent().unwrap()).unwrap();
    let part = dest.with_extension("gz.part");
    fs::write(&part, b"ab").unwrap();
    let install_cached = || install_with(root, &models, &fixture(root), &|| false, &|_| {}, || Ok(()),
        || Ok(()), |_| -> Result<&[u8], DlError> { panic!("cache must not start transport") });
    assert_eq!(install_cached().unwrap_err().code, "busy");
    assert_eq!(fs::read(&part).unwrap(), b"ab");
    assert!(!dest.exists());
    fs::write(&part, b"abc").unwrap();
    install_cached().unwrap();
    assert_eq!(fs::read(&dest).unwrap(), b"abc");
    assert!(!part.exists());
}

#[test]
fn cancellation_with_changed_cache_reports_cleanup_failure_and_rolls_back() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let models = root.join("models");
    let dest = root.join(Dictionary::IpaRuaccentHomographs.metadata().2);
    fs::create_dir_all(dest.parent().unwrap()).unwrap();
    fs::write(&dest, b"old").unwrap();
    let part = dest.with_extension("gz.part");
    let result = install_with(root, &models, &fixture(root), &|| false, &|_| {}, || Ok(()), || {
        fs::write(&part, b"other").unwrap();
        Err(DlError::new(setup::CANCELLED, "cancel"))
    }, |_| Ok(&b"abc"[..]));
    assert_eq!(result.unwrap_err().code, "cleanup_failed");
    assert_eq!(fs::read(&dest).unwrap(), b"old");
    assert_eq!(fs::read(&part).unwrap(), b"other");
}

#[test]
fn bounded_transport_and_final_verification_preserve_the_previous_file() {
    for (bytes, reason) in [
        ("ab", "size_mismatch"), ("abcd", "size_mismatch"), ("bad", "hash_mismatch"),
        ("abc", "late"), ("abc", "cancel"), ("abc", "generation"), ("abc", "disk_space"), ("abc", "success"),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let models = root.join("models");
        let dest = root.join(Dictionary::IpaRuaccentHomographs.metadata().2);
        fs::create_dir_all(dest.parent().unwrap()).unwrap();
        fs::write(&dest, b"old").unwrap();
        let plan = fixture(root);
        let stopped = Cell::new(false);
        let result = install_with(root, &models, &plan, &|| stopped.get(), &|_| {}, || Ok(()), || {
            assert_eq!(fs::read(&dest).unwrap(), b"abc");
            if reason == "cancel" { return Err(DlError::new(setup::CANCELLED, "cancel")); }
            Ok(())
        }, |_| {
            if reason == "disk_space" { return Err(std::io::Error::from(std::io::ErrorKind::StorageFull).into()); }
            if reason == "generation" { fs::write(&dest, b"newer").unwrap(); }
            stopped.set(reason == "late");
            Ok(bytes.as_bytes())
        });
        match reason {
            "success" => {
                result.unwrap();
                assert_eq!(fs::read(&dest).unwrap(), b"abc");
                let again = fixture(root);
                install_with(root, &models, &again, &|| false, &|_| {}, || Ok(()), || Ok(()),
                    |_| -> Result<&[u8], DlError> { panic!("already installed") }).unwrap();
            }
            "generation" => {
                assert_eq!(result.unwrap_err().code, "requirement_changed");
                assert_eq!(fs::read(&dest).unwrap(), b"newer");
            }
            other => {
                let code = if matches!(other, "cancel" | "late") { setup::CANCELLED } else { other };
                assert_eq!(result.unwrap_err().code, code);
                assert_eq!(fs::read(&dest).unwrap(), b"old");
            }
        }
        assert_eq!(fs::read_dir(dest.parent().unwrap()).unwrap().count(), 1);
    }
}
