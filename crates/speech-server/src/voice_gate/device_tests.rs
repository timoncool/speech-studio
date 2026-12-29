use super::*;

fn cuda(uuid: u128) -> Provider {
    Provider::Cuda { target: target_id("cuda", uuid.to_le_bytes()), ordinal: 3 }
}

fn explicit(provider: Provider) -> VoiceTarget {
    VoiceTarget { provider, lease: None, automatic: false }
}

#[test]
fn ordinal_is_local_and_replacement_uuid_reloads_without_invalidating_print() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    std::fs::create_dir(gate_dir(root)).unwrap();
    std::fs::write(model_path(root), b"model").unwrap();
    let key = source(root).unwrap().1;
    let owner = gate_dir(root).join("owner.json");
    let bytes = serde_json::to_vec(&Print {
        model: Some(key.clone()), print: vec![0.1; EMB_DIM], speech_secs: 2.0,
    }).unwrap();
    std::fs::write(&owner, &bytes).unwrap();
    let cache = Mutex::new(None);
    for provider in [Provider::Cpu, cuda(1), cuda(2)] {
        let built = explicit(provider.clone()).run(&cache, key.clone(),
            |selected| Ok(selected.clone()), |session| Ok(session.clone())).unwrap();
        assert_eq!(built, provider);
        assert!(enrolled(root));
    }
    let result = explicit(cuda(3)).run(&cache, key.clone(), |_| Err("device_missing".into()), |_| Ok(()));
    assert_eq!(result.unwrap_err(), "device_missing");
    explicit(cuda(2)).run(&cache, key, |_| panic!("lost working session"), |_| Ok(())).unwrap();
    assert_eq!(std::fs::read(owner).unwrap(), bytes);
    assert!(enrolled(root));
}

#[test]
fn missing_target_is_rejected_and_auto_records_actual_cpu() {
    let inventory = hw::LocalInventory {
        host: hw::HostPackage::Cpu, cuda: hw::Availability::NoDevices, vulkan: hw::Availability::NoDevices,
    };
    assert!(Provider::resolve(&inventory, &target_id("cuda", [7u8; 16])).is_err());
    let cache = Mutex::new(None);
    let target = VoiceTarget { automatic: true, ..explicit(cuda(7)) };
    target.run(&cache, "model", |choice| match choice {
        Provider::Cuda { ordinal: 3, .. } => Err("registration failed".into()),
        Provider::Cpu => Ok("cpu"),
        _ => panic!("wrong ordinal"),
    }, |session| {
        assert_eq!(*session, "cpu");
        Ok(())
    }).unwrap();
    assert_eq!(cache.into_inner().unwrap().unwrap().1, Provider::Cpu);
}
