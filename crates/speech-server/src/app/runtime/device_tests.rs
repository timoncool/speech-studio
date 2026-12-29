use super::*;
use crate::components::capabilities::targets::{target_id, VisibleCard};
use serde_json::json;

fn card(identity: u32, slot: u32, legacy: u32) -> VisibleCard {
    VisibleCard {
        id: target_id("cuda", identity), slot, legacy: Some(legacy), backend: "gpu", supported: true,
    }
}

fn launch(root: &Path, mask: Option<&str>) -> models::Launch {
    models::Launch {
        root: root.into(), library: root.join("models"), mask: mask.map(Into::into),
        order: Some("PCI_BUS_ID".into()),
    }
}

#[test]
fn pci_choice_survives_reordering_replacement_and_restart() {
    let dir = tempfile::tempdir().unwrap();
    let startup = launch(dir.path(), None);
    let root = &startup.library;
    models::write_selection(root, &json!({
        "gpu_index":"1", "local_backend":"gpu", "asr_backend":"cpu", "tts_backend":"auto"
    })).unwrap();
    migrate_startup(&startup, || vec![card(11, 0, 1), card(22, 1, 0)]).unwrap();
    let saved = models::try_load_selection(root).unwrap();
    let devices = &saved["device_selection"];
    assert_eq!(devices["diar_backend"]["target"], target_id("cuda", 11u32));
    assert_eq!(devices["asr_backend"]["target"], target_id("cpu", ()));
    assert_eq!(models::server_choice(root, "tts_backend"), "auto");
    for (cards, expected) in [
        (vec![card(22, 0, 1), card(11, 1, 0)], Err("device_selection_unsupported")),
        (vec![card(33, 0, 1)], Err("device_missing")),
        (vec![], Err("device_missing")),
        (vec![card(11, 0, 0)], Ok(())),
    ] {
        assert_eq!(models::check_target(&devices["diar_backend"], &cards), expected);
        migrate_startup(&startup, || cards).unwrap();
        assert_eq!(models::try_load_selection(root).unwrap(), saved);
    }
}

#[test]
fn external_cpu_mask_conflict_unknown_or_ambiguous_index_never_rewrites_selection() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("models");
    let original = json!({"gpu_index":1, "local_backend":"gpu"});
    models::write_selection(&root, &original).unwrap();
    for (mask, cards) in [
        (Some(""), vec![card(1, 0, 1)]),
        (Some("-1"), vec![card(1, 0, 1)]),
        (Some("0"), vec![card(1, 0, 0)]),
        (None, vec![card(1, 0, 1), card(2, 1, 1)]),
        (None, vec![VisibleCard { supported: false, ..card(1, 0, 1) }]),
    ] {
        let startup = launch(dir.path(), mask);
        assert!(migrate_startup(&startup, || cards).is_err());
        assert_eq!(startup.mask.as_deref(), mask.map(std::ffi::OsStr::new));
        assert_eq!(models::try_load_selection(&root).unwrap(), original);
    }
}
