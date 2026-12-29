use super::*;
use crate::app::component_sessions::{devices, Action, Request};
use crate::components::capabilities::{route, targets::target_id};
use crate::engines::{acpp, profiles};

fn host(host: hw::HostPackage) -> hw::LocalInventory {
    hw::LocalInventory { host, cuda: hw::Availability::Unsupported, vulkan: hw::Availability::Unsupported }
}

#[tokio::test]
async fn only_a_confirmed_live_lease_counts_and_a_missing_target_is_unknown() {
    let root = tempfile::tempdir().unwrap();
    let app = AppState::new(root.path());
    let sessions = crate::model_storage::sessions(root.path());
    sessions.set_fixture(profiles::packages::fixture());
    let dir = app.models_root.join("audio8");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join(speech_engines::audio8::GGUF), b"abc").unwrap();
    let digest = sessions.catalogue().digest();
    sessions.prepare(Request {
        unit_id: "audio8".into(), release_id: "one".into(), variant: "q8_0".into(),
        digest, action: Action::Update, offline: true,
    }).unwrap().execute(&app.downloads).unwrap();

    let cpu = host(hw::HostPackage::Cpu);
    let sample = |inventory: &hw::LocalInventory| {
        let snapshot = hw::HardwareSnapshot { total_ram: 100, used_ram: 60, process_ram: 4, ..Default::default() };
        let devices = hw::observations(&snapshot, inventory, None);
        monitor_snapshot(snapshot, devices, &sessions).unwrap()
    };
    let mut spec = route("audio.cpp", "audio8_tts", acpp::AUDIO8, "tts", acpp_server::Mode::Streaming, false);
    spec["planned_backend"] = json!("cpu");
    let id = profiles::route_id(&spec);
    let target = target_id("cpu", ());
    let revision = sessions.request_device(devices::Request {
        route_id: id.clone(), unit: "audio8".into(), requested_target_id: target.clone(), automatic: false,
    }).unwrap();
    let probe = |target: &str| devices::Resources::read(&cpu, target, Some(40));
    let plan = sessions.prepare_device(&id, revision, devices::Candidate {
        target_id: target.clone(), release_id: "one".into(), abi: "gguf".into(), digest,
        expires: std::time::Instant::now() + std::time::Duration::from_secs(60),
        requirements: Default::default(), process_slot: None, fixed_dll: false,
    }, probe).unwrap();
    let lease = sessions.pin().unwrap().start_device(&id, probe).unwrap();
    let before = sample(&cpu);
    assert_eq!(before["assignments"][0]["planned"], 0);
    assert_eq!(before["assignments"][0]["pending"], 0);
    assert!(before["assignments"][0].get("running").is_none());
    lease.confirm(&target, &plan.generation).unwrap();
    let active = sample(&cpu);
    assert_eq!(active["assignments"][0]["running"], 0);
    assert_eq!(active["assignments"][0]["task"], "tts");
    assert_eq!(active["devices"][0]["processBytes"], 4);
    assert_eq!(active["devices"][0]["freeBytes"], 40);
    assert!(!active.to_string().contains(&target));
    let changed = sample(&host(hw::HostPackage::MetalAndCpu));
    assert_eq!(changed["devices"][0]["kind"], "mixed");
    assert_eq!(changed["assignments"][0].get("running"), Some(&Value::Null));
    drop(lease);
    assert!(sample(&cpu)["assignments"][0].get("running").is_none());
}

#[test]
fn legacy_fields_are_preserved_without_disclosing_unknown_routes() {
    let root = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(root.path().join("models")).unwrap();
    let sessions = crate::model_storage::sessions(root.path());
    sessions.request_device(devices::Request {
        route_id: "private".into(), unit: "private".into(), requested_target_id: "private".into(), automatic: false,
    }).unwrap();
    let snapshot = hw::HardwareSnapshot { used_vram: 72, ..Default::default() };
    let old = json!(snapshot);
    let rows = hw::observations(&snapshot, &host(hw::HostPackage::Cpu), None);
    let wire = monitor_snapshot(snapshot, rows, &sessions).unwrap();
    for (field, value) in old.as_object().unwrap() {
        assert_eq!(&wire[field], value);
    }
    assert_eq!(wire["assignments"][0]["task"], "unknown");
    assert!(wire["devices"][0]["processBytes"].is_null());
    assert!(!wire.to_string().contains("private"));
}
