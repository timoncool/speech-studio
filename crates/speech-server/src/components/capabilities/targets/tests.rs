use super::*;
use crate::components::capabilities::{response, route};
use acpp_server::Mode;

#[test]
fn only_qwen_server_presets_inherit_the_server_device_contract() {
    let specs = super::super::audio_specs();
    let qwen: Vec<_> = specs.iter().filter(|spec| spec.1 == "qwen3_tts").map(|spec| spec.0).collect();
    assert_eq!(qwen, [speech_engines::qwen::ENGINE, speech_engines::qwen::ENGINE_STRESS]);
    assert!(!specs.iter().any(|spec| spec.0 == "qwen-custom" || spec.1 == "fish_drama3"));
}

fn devices(host: HostPackage) -> Devices {
    Devices::from_inventory(&LocalInventory {
        host, cuda: Availability::NoDevices, vulkan: Availability::NoDevices,
    })
}

fn base(choice: &str, backend: &str) -> Value {
    let mut row = route("audio.cpp", "qwen3_tts", speech_engines::qwen::ENGINE, "tts", Mode::Streaming, false);
    row["requested_backend"] = choice.into();
    row["planned_backend"] = backend.into();
    row["installed"] = true.into();
    row["available"] = true.into();
    row["reason"] = "not_running".into();
    response(vec![row])["routes"][0].take()
}

#[test]
fn identical_labels_do_not_select_a_build_or_follow_visible_slots() {
    let cards = [("NVIDIA RTX 4000", 17, (6, 1)), ("NVIDIA RTX 4000", 29, (8, 6))];
    let scan = |order: &[usize]| {
        let mut inventory = devices(HostPackage::Cpu);
        for (slot, &index) in order.iter().enumerate() {
            let (name, key, compute) = cards[index];
            inventory.add_cuda(Some(key), slot as u32, Some(compute), Some(13000), Some(123456), Some(name), true);
        }
        let mut row = base("auto", "cuda");
        inventory.publish(&mut row, inventory.build("auto"), Ok(true), false, [1; 32]);
        row
    };
    let first = scan(&[0, 1]);
    let second = scan(&[1, 0]);
    let masked = scan(&[1]);
    let targets = &first["targets"];
    assert_eq!(targets[0]["build"], "cuda12");
    assert_eq!(targets[1]["build"], "cuda13");
    assert_eq!(targets[1]["reason"], "backend_conflict");
    assert_eq!(targets[0]["displayName"], cards[0].0);
    assert_eq!(targets[1]["displayName"], cards[0].0);
    assert_eq!(targets[1]["slot"], 1);
    assert_eq!(targets[0]["availableBytes"], 123456);
    assert_ne!(targets[0]["targetId"], targets[1]["targetId"]);
    assert_eq!(targets[1]["targetId"], second["targets"][0]["targetId"]);
    assert_eq!(second["plannedTargetId"], masked["plannedTargetId"]);
    assert_ne!(first["revision"], second["revision"]);
    assert_ne!(first["requestedTargetId"], first["plannedTargetId"]);
    assert!(!masked.to_string().contains(targets[0]["targetId"].as_str().unwrap()));
    assert_eq!(first["plannedTargetId"], targets[0]["targetId"]);
}

#[test]
fn cuda_child_selection_is_exact_and_revision_ignores_free_bytes() {
    let mut inventory = devices(HostPackage::Cpu);
    for slot in 0..2u32 {
        inventory.add_cuda(Some(10 + slot), slot, Some((8, 6)), Some(13000),
            Some(100 + u64::from(slot)), Some("NVIDIA RTX 4080"), true);
    }
    let second = target_id("cuda", 11u32);
    let publish = |devices: &Devices, requested: Option<&str>| {
        let mut row = base("auto", "cuda");
        row["requestedTargetId"] = json!(requested);
        devices.publish(&mut row, devices.build("auto"), Ok(true), false, [3; 32]);
        row
    };
    let auto = publish(&inventory, None);
    assert_eq!(auto["requestedTargetId"], target_id("auto", ()));
    assert_eq!(auto["plannedTargetId"], inventory.cards[0].id);
    assert_eq!(auto["targets"][1]["state"], "ready");
    let selected = publish(&inventory, Some(&second));
    assert_eq!(selected["plannedTargetId"], second);
    assert!(selected["runningTargetId"].is_null());
    assert_eq!(selected["targets"][1]["availableBytes"], 101);
    for (package, external, expected) in [
        (Err("incompatible_abi"), false, "incompatible_abi"),
        (Ok(false), false, "package_unknown"),
        (Ok(true), true, "external_server"),
    ] {
        let mut row = base("gpu", "cuda");
        row["requestedTargetId"] = json!(second);
        inventory.publish(&mut row, inventory.build("gpu"), package, external, [3; 32]);
        assert_eq!(row["targets"][1]["reason"], expected);
        assert_eq!(row["pendingTargetId"], second);
        assert!(row["plannedTargetId"].is_null());
    }
    inventory.cards[1].free = None;
    let refreshed = publish(&inventory, Some(&second));
    assert_eq!(selected["revision"], refreshed["revision"]);
    assert!(refreshed["targets"][1]["availableBytes"].is_null());
    inventory.cards[0].memory_known = false;
    let isolated = publish(&inventory, Some(&second));
    assert_eq!(isolated["targets"][0]["reason"], "identity_unknown");
    assert_eq!(isolated["plannedTargetId"], second);
    assert!(publish(&inventory, None)["plannedTargetId"].is_null());
    inventory.cards[0].memory_known = true;
    inventory.cards[1].memory_known = false;
    let blocked = publish(&inventory, Some(&second));
    assert_eq!(blocked["reason"], "identity_unknown");
    assert!(blocked["plannedTargetId"].is_null());
    inventory.cards.pop();
    let missing = publish(&inventory, Some(&second));
    assert_eq!(missing["pendingTargetId"], second);
    assert_eq!(missing["reason"], "device_missing");
    assert!(missing["plannedTargetId"].is_null());
    inventory.add_cuda(Some(10u32), 1, Some((8, 6)), Some(13000), None, None, true);
    let ambiguous = publish(&inventory, None);
    assert!(ambiguous["plannedTargetId"].is_null());
    assert_eq!(ambiguous["targets"][0]["reason"], "identity_unknown");
}

#[test]
fn hardware_identifiers_are_not_display_names() {
    for name in ["GPU-12345678-abcd", "NVIDIA 0000:01:00.0", "SN 1234", "serial ABC",
        "0123456789abcdef0123456789abcdef", "PCI 01", r"C:\private", "/dev/card", "RTX\nsecret"] {
        let mut inventory = devices(HostPackage::Cpu);
        inventory.add_cuda(Some(1), 0, Some((8, 6)), Some(13000), None, Some(name), true);
        let mut row = base("gpu", "cuda");
        inventory.publish(&mut row, inventory.build("gpu"), Ok(true), false, [1; 32]);
        assert!(row["targets"][0]["displayName"].is_null());
        assert_eq!(row["targets"][0]["slot"], 0);
    }
}

#[test]
fn package_and_execution_are_distinct_and_old_route_fields_survive() {
    let inventory = devices(HostPackage::Cpu);
    let original = base("cpu", "cpu");
    for (package, external, reason, state) in [
        (Ok(true), false, "artifact_missing", "missing"),
        (Ok(false), false, "package_unknown", "unknown"),
        (Ok(true), true, "external_server", "unknown"),
        (Err("incompatible_abi"), false, "incompatible_abi", "blocked"),
    ] {
        let mut row = original.clone();
        row["installed"] = false.into();
        row["reason"] = "artifact_missing".into();
        inventory.publish(&mut row, Ok(Build::Cpu), package, external, [2; 32]);
        for key in ["route_id", "release_id", "backend", "mode", "task"] {
            assert_eq!(row[key], original[key]);
        }
        assert_eq!(row["targets"][0]["state"], state);
        assert_eq!(row["targets"][0]["reason"], reason);
        assert!(row["runningTargetId"].is_null());
        assert!(row["plannedTargetId"].is_null());
    }
}

#[test]
fn apple_package_is_not_a_cpu_switch() {
    let inventory = devices(HostPackage::MetalAndCpu);
    let mut row = base("cpu", "metal");
    inventory.publish(&mut row, inventory.build("cpu"), Ok(true), false, [0; 32]);
    assert_eq!(row["targets"].as_array().unwrap().len(), 1);
    assert_eq!(row["targets"][0]["kind"], "auto");
    assert!(row["plannedTargetId"].is_null());
    row["requested_backend"] = "auto".into();
    inventory.publish(&mut row, inventory.build("auto"), Ok(true), false, [0; 32]);
    assert_eq!(row["targets"][0]["state"], "mixed");
}

#[test]
fn no_free_memory_is_inferred_from_vulkan_and_missing_choice_is_not_replaced() {
    let mut inventory = devices(HostPackage::Cpu);
    inventory.cards.push(Card {
        id: target_id("vulkan", 42), build: Build::Vulkan, slot: 0, free: None, memory_known: true, display_name: None,
    });
    let mut row = base("vulkan", "vulkan");
    let saved = target_id("vulkan", 41);
    row["requestedTargetId"] = saved.clone().into();
    inventory.publish(&mut row, Ok(Build::Vulkan), Ok(true), false, [0; 32]);
    assert!(row["targets"][0]["availableBytes"].is_null());
    assert_eq!(row["requestedTargetId"], saved);
    assert_eq!(row["targets"][2]["reason"], "device_missing");
    assert!(row["plannedTargetId"].is_null());

    inventory.cards[0].memory_known = false;
    let mut row = base("auto", "vulkan");
    inventory.publish(&mut row, Ok(Build::Vulkan), Ok(true), false, [0; 32]);
    assert!(row["plannedTargetId"].is_null());
    for target in row["targets"].as_array().unwrap() {
        assert_eq!(target["state"], "unknown");
        assert_eq!(target["reason"], "identity_unknown");
        assert!(target["requiredBytes"].is_null());
    }
    inventory.cards.push(Card {
        id: target_id("vulkan", 43), build: Build::Vulkan, slot: 1, free: None, memory_known: true, display_name: None,
    });
    let mut row = base("vulkan", "vulkan");
    row["requestedTargetId"] = inventory.cards[1].id.clone().into();
    inventory.publish(&mut row, Ok(Build::Vulkan), Ok(true), false, [0; 32]);
    assert_eq!(row["reason"], "device_selection_unsupported");
    assert!(row["plannedTargetId"].is_null());
}

#[test]
fn only_the_physical_plan_resolves_to_a_memory_group() {
    let inventory = LocalInventory {
        host: HostPackage::Cpu, cuda: Availability::NoDevices, vulkan: Availability::NoDevices,
    };
    let mut row = base("auto", "cpu");
    Devices::from_inventory(&inventory).publish(&mut row, Ok(Build::Cpu), Ok(true), false, [0; 32]);
    let resolve = |field: &str| target_device(&inventory, row[field].as_str().unwrap());
    assert!(resolve("requestedTargetId").is_err());
    let key = resolve("plannedTargetId").unwrap();
    assert!(matches!(inventory.memory_group(&key), Ok(MemoryGroup::System)));
    assert!(target_device(&inventory, &target_id("cuda", 0)).is_err());
}
