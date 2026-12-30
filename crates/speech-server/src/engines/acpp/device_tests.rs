use super::*;
use crate::engines::hw::{cards, MemoryGroup};
use acpp_server::DeviceIntent;
use serde_json::json;
use std::cell::Cell;
use std::process::Command;

#[test]
fn audio8_reads_the_attempt_port_without_changing_the_reuse_key() {
    let root = tempfile::tempdir().unwrap();
    let logical = config(root.path(), vec![ModelEntry::audio8_tts(AUDIO8, Path::new("voice"))], Build::Cpu);
    std::fs::create_dir_all(&logical.data_dir).unwrap();
    std::fs::write(logical.config_path(), br#"{"port":1000}"#).unwrap();
    for port in [2000, 3000] {
        let dir = logical.data_dir.join(format!("attempt-{port}"));
        std::fs::create_dir(&dir).unwrap();
        let path = dir.join("audiocpp_server.json");
        std::fs::write(&path, json!({"port":port}).to_string()).unwrap();
        let mut command = Command::new("fixture");
        command.arg("--config").arg(&path);
        let actual = placement::at_instance(logical.clone(), &placement::instance_path(&command).unwrap()).unwrap();
        let data: Value = serde_json::from_slice(&std::fs::read(actual.config_path()).unwrap()).unwrap();
        assert_eq!(data["port"], port);
        assert_ne!(logical.config_path(), actual.config_path());
        assert_eq!(logical.models, actual.models);
    }
    assert!(placement::at_instance(logical, Path::new("attempt/other.json")).is_err());
}

#[test]
fn qwen_and_supertonic_pin_only_the_catalogued_weight_generation() {
    use speech_engines::{qwen, supertonic};
    let root = tempfile::tempdir().unwrap();
    let models = root.path().join("models");
    let dir = qwen::dir(&models);
    std::fs::create_dir_all(&dir).unwrap();
    for file in [qwen::CODEC, qwen::STRESS_LORA] {
        std::fs::write(dir.join(file), b"fixture").unwrap();
    }
    let pin = |entry: &ModelEntry, unit: &str| {
        let owner = Arc::new(root.path().to_owned());
        let lease = voice_lease(entry, |id| {
            assert_eq!(id, unit);
            Ok(Some(owner.clone()))
        }, |lease, member| Ok(lease.join(member))).unwrap().unwrap();
        assert!(Arc::ptr_eq(&lease, &owner));
        assert_eq!(voice_lease(entry, |_| Ok(Some(())), |_, member| Ok(Path::new("other").join(member))),
            Err("generation_changed".into()));
    };
    for (quant, unit) in [("Q4_K_M", qwen::ENGINE), ("Q8_0", "qwen3-tts-q8_0")] {
        std::fs::write(qwen::talker(&models, quant, true).unwrap(), b"fixture").unwrap();
        for stress in [false, true] {
            let entry = qwen::server_model(&models, quant, stress).unwrap();
            pin(&entry, unit);
            let result = voice_lease(&entry, |_| Ok(Some(())), |_, member| {
                if member.ends_with(qwen::STRESS_LORA) { return Err("unknown_member".into()); }
                Ok(root.path().join(member))
            });
            assert_eq!(result.is_err(), stress);
        }
    }
    pin(&ModelEntry::supertonic(SUPERTONIC, &supertonic::dir(&models)), supertonic::DIR);
}

#[test]
fn same_name_and_local_zero_do_not_alias_different_child_masks() {
    let parent = std::env::var_os("CUDA_VISIBLE_DEVICES");
    let command = |mask: &str| {
        let mut cmd = Command::new("fixture");
        cmd.args(["--config", "attempt/server.json", "--no-ui"]);
        let intent = DeviceIntent::default();
        placement::prepare(&mut cmd, &intent, |child| {
            child.env("CUDA_VISIBLE_DEVICES", mask);
            Ok(())
        });
        assert!(!intent.cancelled.load(Ordering::Acquire));
        assert_eq!(placement::instance_path(&cmd).unwrap(), Path::new("attempt/server.json"));
        cmd
    };
    let local = config(Path::new("fixture"), vec![], Build::Cuda12);
    assert_eq!(local.device, 0);
    let a = command("GPU-a");
    let b = command("GPU-b");
    assert_ne!(a.get_envs().collect::<Vec<_>>(), b.get_envs().collect::<Vec<_>>());
    assert_eq!(std::env::var_os("CUDA_VISIBLE_DEVICES"), parent);
    let mut invalid = Command::new("fixture");
    let intent = DeviceIntent::default();
    placement::prepare(&mut invalid, &intent, |_| Err(cards::Error::Ambiguous));
    assert!(intent.cancelled.load(Ordering::Acquire));
    assert_eq!(invalid.get_envs().count(), 0);
}

#[test]
fn busy_a_does_not_block_b_and_cancelled_waiter_leaves_a_alive() {
    let a = placement::slot("test-device-a", &MemoryGroup::System).unwrap();
    let b = placement::slot("test-device-b", &MemoryGroup::Unknown).unwrap();
    assert_ne!(a.physical, b.physical);
    let _active = one_at_a_time("test-device-a");
    let stop = AtomicBool::new(false);
    let _other = one_at_a_time_or_cancel("test-device-b", &stop).unwrap();
    stop.store(true, Ordering::Release);
    assert!(one_at_a_time_or_cancel("test-device-a", &stop).is_err());
    assert!(try_one_at_a_time("test-device-a").is_none());
    assert_eq!(placement::slot("test-device-a", &MemoryGroup::System).unwrap().physical, a.physical);
}

#[test]
fn failed_start_expired_lease_and_cancel_during_load_do_not_publish_b() {
    let confirmed = Cell::new("a");
    let rejected = Cell::new(0);
    let calls = Cell::new(0);
    for failure in ["start", "confirmation_expired", "cancelled"] {
        let stop = AtomicBool::new(false);
        let result = placement::activate(
            || {
                calls.set(calls.get() + 1);
                if failure == "start" { return Err("start".into()); }
                Ok("b")
            },
            |server| {
                assert_eq!(*server, "b");
                stop.store(failure == "cancelled", Ordering::Release);
                Ok(())
            },
            || {
                if stop.load(Ordering::Acquire) { return Err("cancelled".into()); }
                if failure == "confirmation_expired" { return Err("confirmation_expired".into()); }
                confirmed.set("b");
                Ok(())
            },
            |server| {
                assert_eq!(*server, "b");
                rejected.set(rejected.get() + 1);
            },
        );
        assert_eq!(result.unwrap_err(), failure);
        assert_eq!(confirmed.get(), "a");
    }
    assert_eq!((calls.get(), rejected.get()), (3, 2));
}

#[test]
fn probe_requires_the_right_model_backend_and_device_before_confirmation() {
    let entry = ModelEntry::audio8_tts(AUDIO8, Path::new("fixture"));
    let config = config(Path::new("fixture"), vec![entry], Build::Cuda13);
    let healthy = json!({"status":"ok","backend":"cuda","device":0});
    let valid = json!({"data":[{"id":AUDIO8,"backend":"cuda","device":0}]});
    for health in [json!({}), json!({"backend":"cpu"}), json!({"backend":"cuda","device":1}),
        json!({"backend":"cuda","status":"error"})] {
        assert!(placement::verify(&config, AUDIO8, &health, &valid).is_err());
    }
    for model in [json!({"id":HIGGS}), json!({"id":AUDIO8,"device":1}),
        json!({"id":AUDIO8,"backend":"cpu"}), json!({"id":AUDIO8,"mode":"offline"})] {
        assert!(placement::verify(&config, AUDIO8, &healthy, &json!({"data":[model]})).is_err());
    }
    placement::verify(&config, AUDIO8, &healthy, &valid).unwrap();
}

#[test]
fn external_executable_is_not_a_remappable_device() {
    placement::check_external(true, false).unwrap();
    assert_eq!(placement::check_external(true, true).unwrap_err(), "external_server");
    placement::check_external(false, true).unwrap();
}

#[test]
fn pending_unloads_follow_physical_memory_not_backend() {
    let a = placement::slot("test-memory-a", &MemoryGroup::System).unwrap();
    let alias = placement::slot("test-memory-alias", &MemoryGroup::System).unwrap();
    let b = placement::slot("test-memory-b", &MemoryGroup::Unknown).unwrap();
    let pending = a.pending.register();
    assert!(!alias.pending.is_idle());
    assert!(b.pending.is_idle());
    b.pending.wait(|| Ok(())).unwrap();
    drop(pending);
    assert!(alias.pending.is_idle());
}

#[test]
fn model_change_and_return_never_unload_a_replacement() {
    let first = Arc::new(AUDIO8);
    let other = Arc::new(HIGGS);
    let replacement = Arc::new(AUDIO8);
    let count = Cell::new(0);
    let unload = |server: &Arc<&str>, ids: &[&str]| {
        assert_eq!(ids, &[*server.as_ref()]);
        count.set(count.get() + 1);
        Ok(())
    };
    assert!(!placement::unload_exact(&other, &first, &[AUDIO8], unload).unwrap());
    assert!(!placement::unload_exact(&replacement, &first, &[AUDIO8], unload).unwrap());
    assert!(placement::unload_exact(&replacement, &replacement, &[AUDIO8], unload).unwrap());
    assert_eq!(count.get(), 1);
}
