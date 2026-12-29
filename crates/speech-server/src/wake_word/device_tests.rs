use super::*;

#[test]
fn cpu_on_gpu_distribution_and_busy_session_keeps_its_files() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let library = root.join(dub_core::runtime::ORT_LIBRARY);
    std::fs::write(&library, b"runtime").unwrap();
    for name in ["onnxruntime_providers_cuda.dll", "onnxruntime_providers_shared.dll",
        "libonnxruntime_providers_cuda.so", "libonnxruntime_providers_shared.so"] {
        std::fs::write(root.join(name), b"provider").unwrap();
    }
    if cfg!(all(target_arch = "x86_64", any(windows, target_os = "linux"))) {
        assert!(speech_text::ort_runtime::cuda_provider_files(&library));
    }
    let cache = Mutex::new(None);
    for generation in ["first", "second"] {
        let folder = root.join(generation);
        std::fs::create_dir_all(folder.join("wake-word")).unwrap();
        std::fs::write(model_path(&folder), b"fixture").unwrap();
        std::fs::write(vocab_path(&folder), b"{}").unwrap();
        let key = WakeFiles::read(model_path(&folder), vocab_path(&folder)).unwrap();
        let target = VoiceTarget::start(&folder, None, "wake-word", Some(false)).unwrap();
        target.run(&cache, key, |provider| {
            assert_eq!(provider, &Provider::Cpu);
            Ok(generation)
        }, |active| {
            assert_eq!(*active, generation);
            assert!(matches!(cache.try_lock(), Err(std::sync::TryLockError::WouldBlock)));
            Ok(())
        }).unwrap();
    }
}
