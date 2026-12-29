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
    let cards = [("same", 17, (6, 1)), ("same", 29, (8, 6))];
    let scan = |order: &[usize]| {
        let mut inventory = devices(HostPackage::Cpu);
        for (slot, &index) in order.iter().enumerate() {
            let (_, key, compute) = cards[index];
            inventory.add_cuda(Some(key), slot as u32, Some(compute), Some(13000), Some(123456));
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
    assert_eq!(targets[1]["reason"], "device_selection_unsupported");
    assert_eq!(targets[0]["availableBytes"], 123456);
    assert_ne!(targets[0]["targetId"], targets[1]["targetId"]);
    assert_eq!(targets[1]["targetId"], second["targets"][0]["targetId"]);
    assert_eq!(second["plannedTargetId"], masked["plannedTargetId"]);
    assert_ne!(first["revision"], second["revision"]);
    assert_ne!(first["requestedTargetId"], first["plannedTargetId"]);
    assert!(!masked.to_string().contains(targets[0]["targetId"].as_str().unwrap()));
    assert!(!first.to_string().contains("same"));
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
        id: target_id("vulkan", 42), build: Build::Vulkan, slot: 0, free: None, memory_known: true,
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
