use super::*;
use crate::engines::qwen_runtime;

// The prepared qwen_tts facade delegates to the private qwen_runtime module.
#[test]
fn native_device_and_codec() {
    qwen_runtime::device_tests::masked_ordinal_and_paired_codec_reach_both_native_roles();
}

#[test]
fn native_abi_and_visibility() {
    qwen_runtime::device_tests::wrong_abi_and_unconfirmed_masks_never_enter_init();
}

fn server_key(root: &Path, target: &str) -> HostKey {
    let mut placement = acpp::VoicePlacement::capture(root, Build::Cpu, acpp::SUPERTONIC,
        super::super::supertonic::DIR).unwrap();
    placement.target = Some(target.into());
    placement.build = Build::Cuda13;
    HostKey::Supertonic { repo: root.into(), root: root.into(), build: Build::Cuda13, placement }
}

#[test]
fn same_ordinal_new_uuid_stages_without_losing_the_speaking_process() {
    let root = tempfile::tempdir().unwrap();
    let host = Mutex::new(None);
    let pending = PendingUnloads::default();
    let acquire = |key, start: fn() -> Result<u32, String>| {
        load_or_reuse(&host, key, Backend::Cuda, &pending, || Ok(()), start)
    };
    let a = server_key(root.path(), "uuid-a");
    let b = server_key(root.path(), "uuid-b");
    let speaking = acquire(a.clone(), || {
        check_destination(Some("uuid-a"), Build::Cuda13, None)?;
        Ok(1)
    }).unwrap();
    let refused = acquire(b.clone(), || {
        check_destination(Some("uuid-a"), Build::Cuda13, None)?;
        panic!("dispatched to previous card")
    });
    assert_eq!(refused.err().unwrap(), "selection_changed");
    assert!(acquire(b.clone(), || Err("startup failed".into())).is_err());
    assert!(speaking.retired.get().is_none());
    let warm = acquire(a, || panic!("label caused restart")).unwrap();
    assert!(Arc::ptr_eq(&speaking, &warm));
    let next = acquire(b, || {
        check_destination(Some("uuid-b"), Build::Cuda13, None)?;
        Ok(2)
    }).unwrap();
    assert_eq!(speaking.engine, 1);
    assert_eq!(next.engine, 2);
    retire_if_current(&host, &speaking);
    assert!(Arc::ptr_eq(&host.lock().unwrap().as_ref().unwrap().current, &next));
}

#[test]
fn cpu_with_old_driver_does_not_require_a_cuda_build() {
    let root = tempfile::tempdir().unwrap();
    acpp::tests::higgs_fixture(root.path());
    let build = speech_setup::build::choose("cpu", None, || panic!("probed display")).unwrap();
    let voice = Model::selected_higgs(root.path()).unwrap();
    let build = Build::for_this_mac().unwrap_or(build);
    assert_eq!(voice.build, build);
    let host = Mutex::new(None);
    let resident = voice.bind(&host, &PendingUnloads::default(), || {
        check_destination(None, build, None)?;
        Ok(42)
    }).unwrap();
    voice.admit(&resident).unwrap();
}

#[test]
fn drama_only_counts_the_selected_cards_free_memory_and_limits_experts() {
    let full = models::DRAMA_FULL_VRAM;
    let ram = models::DRAMA_MIN_RAM;
    assert!(drama_budget(full, full, 0, 0).is_ok());
    assert!(drama_budget(4 << 30, 4 << 30, 0, ram).is_err());
    assert!(drama_budget(full, 4 << 30, 0, ram).is_err());
    assert!(drama_budget(full, full, 8192, ram - 1).is_err());
    assert!(drama_budget(full, full, 8192, ram).is_ok());
    assert!(drama_budget(full, 8 << 30, 0, ram - 1).is_err());
}

#[test]
fn failed_drama_mode_change_preserves_the_warm_handle() {
    let root = tempfile::tempdir().unwrap();
    drama_abi::fixture(root.path());
    let host = Mutex::new(None);
    let pending = PendingUnloads::default();
    let gate = OperationGate::default();
    let plain = drama_abi::Mode::default();
    let changed = drama_abi::Mode { ru_ipa_compat: Some(true), ..plain };
    let acquire = |mode, start: fn() -> Result<u32, String>| {
        acquire_drama(&host, &pending, &gate, || Ok(NativeDevice::fixture_cuda()),
            || drama_abi::fixture_capture(root.path(), 8192, mode), |_| start())
    };
    let first = acquire(plain, || Ok(17)).unwrap();
    let old = Arc::downgrade(&first);
    drop(first);
    let failure = acquire(changed, || {
        drama_budget(24 << 30, 3 << 30, 8192, models::DRAMA_MIN_RAM)?;
        panic!("borrowed another card's memory")
    });
    assert_eq!(failure.err().unwrap(), "insufficient_vram");
    assert!(acquire(changed, || Err("load failed".into())).is_err());
    let warm = acquire(plain, || panic!("lost plain voice")).unwrap();
    assert!(Arc::ptr_eq(&old.upgrade().unwrap(), &warm));
}

#[test]
fn base_no_replay_after_transport_failure() {
    qwen_runtime::device_tests::base_never_replays_a_prefix_after_transport_failure();
}

#[test]
fn cancelled_base_does_not_publish_late_audio() {
    use std::sync::atomic::{AtomicBool, Ordering};
    let stop = AtomicBool::new(false);
    let mut calls = 0;
    let result = qwen_runtime::tests::controlled_base(&stop, || Ok(()), |_, emit| {
        calls += 1;
        stop.store(true, Ordering::SeqCst);
        assert_eq!(emit(&[0.1]), acpp_server::Flow::Stop);
        Ok(())
    });
    assert_eq!(result.unwrap_err(), crate::jobs::CANCELLED);
    assert_eq!(calls, 1);
}
