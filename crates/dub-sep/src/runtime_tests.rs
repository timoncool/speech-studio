use super::*;
use std::env;

const UUID: &str = "GPU-01234567-89ab-cdef-0123-456789abcdef";
const CUDA: ChildTarget<'static> = ChildTarget::Cuda { uuid: UUID };
const VK: ChildTarget<'static> = ChildTarget::Vulkan { physical_index: 2 };

fn engine<'a>(cli: &'a Path, target: ChildTarget<'a>) -> Separation<'a> {
    Separation::new(cli, Path::new("model.gguf"), target, Visibility { cuda: None, vulkan: None }).unwrap()
}

#[test]
fn non_cuda_builds_keep_their_library_environment_and_reject_cuda_dirs() {
    let root = env::current_dir().unwrap();
    for (build, target, log) in [
        ("cpu", ChildTarget::Cpu, "Using backend: CPU"),
        ("vulkan", VK, "Using backend: Vulkan0"),
    ] {
        let cli = engine_cli_of(&root, build);
        let dirs = std::slice::from_ref(&root);
        for selection in [target, ChildTarget::Inherit] {
            assert!(matches!(engine(&cli, selection).with_runtime(dirs), Err(SepError::Spawn(_))));
        }
        let plain = engine(&cli, target).with_runtime(&[]).unwrap();
        run_cli(&plain, Path::new("mix.wav"), Path::new("vocals.wav"), &mut |cmd| {
            let mut expected = Command::new(&cli);
            target.prepare(&mut expected, &plain.visibility).unwrap();
            dub_core::proc::libraries_beside(&mut expected, cli.parent().unwrap());
            assert!(cmd.get_envs().eq(expected.get_envs()));
            Ok(Output { status: Default::default(), stdout: log.as_bytes().to_vec(), stderr: vec![] })
        }).unwrap();
    }
}

#[test]
fn invalid_runtime_is_rejected_before_publication() {
    let root = env::current_dir().unwrap();
    let cli = root.join("bsroformer").join(ENGINE_CLI_FILE);
    for bad in [PathBuf::from("."), env::current_exe().unwrap(), env::current_exe().unwrap().join("missing")] {
        let dirs = [root.clone(), bad];
        assert!(matches!(engine(&cli, CUDA).with_runtime(&dirs), Err(SepError::Spawn(_))));
    }
    #[cfg(target_os = "macos")]
    assert!(matches!(engine(&cli, CUDA).with_runtime(&[root]), Err(SepError::Spawn(_))));
}

#[cfg(any(windows, target_os = "linux"))]
mod cuda {
    use super::*;
    use std::ffi::OsStr;

    const KEY: &str = if cfg!(windows) { "PATH" } else { "LD_LIBRARY_PATH" };

    fn paths(cmd: &Command) -> Vec<PathBuf> {
        let (_, value) = cmd.get_envs().find(|(key, _)| *key == KEY).unwrap();
        env::split_paths(value.unwrap()).collect()
    }

    #[test]
    fn prepared_paths_and_explicit_removal_take_priority_over_parent() {
        let root = env::current_dir().unwrap();
        let cli = root.join("bsroformer").join(ENGINE_CLI_FILE);
        let dir = cli.parent().unwrap();
        let engine = engine(&cli, CUDA).with_runtime(std::slice::from_ref(&root)).unwrap();
        let mut cmd = Command::new(&cli);
        let mut expected = Vec::new();
        if !cfg!(windows) {
            expected.push(dir.to_path_buf());
        }
        expected.push(root.clone());
        cmd.env_remove(KEY);
        engine.prepare_libraries(&mut cmd, dir).unwrap();
        assert_eq!(paths(&cmd), expected);
        let custom = root.join("prepared");
        cmd.env(KEY, &custom);
        engine.prepare_libraries(&mut cmd, dir).unwrap();
        expected.push(custom);
        assert_eq!(paths(&cmd), expected);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn unjoinable_directory_prevents_execution() {
        let root = env::temp_dir().join(format!("sep:runtime-{}", std::process::id()));
        std::fs::create_dir(&root).unwrap();
        let cli = Path::new("bsroformer").join(ENGINE_CLI_FILE);
        let engine = engine(&cli, CUDA).with_runtime(std::slice::from_ref(&root)).unwrap();
        let result = run_cli(&engine, Path::new("mix.wav"), Path::new("vocals.wav"), &mut |_| panic!("spawn"));
        assert!(matches!(result, Err(SepError::Spawn(message)) if message.contains(KEY)));
        std::fs::remove_dir(root).unwrap();
    }

    #[test]
    fn parallel_builds_keep_their_runtime_on_every_window() {
        let parent = || ["PATH", "LD_LIBRARY_PATH", "CUDA_VISIBLE_DEVICES", "GGML_VK_VISIBLE_DEVICES"].map(env::var_os);
        let before = parent();
        std::thread::scope(|scope| {
            for build in ["bsroformer", "bsroformer-cuda12"] {
                scope.spawn(move || {
                    let root = env::temp_dir().join(format!("sep-{}-{build}", std::process::id()));
                    std::fs::create_dir(&root).unwrap();
                    let dirs = [root.join("Библиотеки CUDA"), root.join("Второй каталог")];
                    for dir in &dirs {
                        std::fs::create_dir_all(dir).unwrap();
                    }
                    let cli = root.join(build).join(ENGINE_CLI_FILE);
                    let engine = engine(&cli, CUDA).with_runtime(&dirs).unwrap();
                    let mut expected = Vec::new();
                    if !cfg!(windows) {
                        expected.push(cli.parent().unwrap().to_path_buf());
                    }
                    expected.extend_from_slice(&dirs);
                    let mut host = Command::new(&cli);
                    dub_core::proc::outside_appimage(&mut host);
                    let inherited = match host.get_envs().find(|(name, _)| *name == KEY) {
                        Some((_, value)) => value.map(|v| v.to_os_string()),
                        None => env::var_os(KEY),
                    };
                    if let Some(value) = inherited.filter(|v| !v.is_empty()) {
                        expected.extend(env::split_paths(&value));
                    }
                    let mix = root.join("mix.wav");
                    for (frames, count) in [(10, 1), (2500, 3)] {
                        wav::write_f32(&mix, &wav::Audio { sample_rate: 1, channels: 1, data: vec![0.25; frames] }).unwrap();
                        let mut calls = 0;
                        let result = publish(&mix, &root.join("stems"), &engine, &mut |cmd| {
                            calls += 1;
                            assert_eq!(paths(cmd), expected);
                            assert_eq!(cmd.get_program(), cli.as_os_str());
                            assert_eq!(cmd.get_current_dir(), cli.parent());
                            assert!(cmd.get_envs().any(|(k, v)| k == "CUDA_VISIBLE_DEVICES" && v == Some(OsStr::new(UUID))));
                            assert!(!cmd.get_envs().any(|(k, _)| k == "GGML_VK_VISIBLE_DEVICES"));
                            let args: Vec<_> = cmd.get_args().collect();
                            assert_eq!(args.len(), 3);
                            std::fs::copy(args[1], args[2])?;
                            Ok(Output { status: Default::default(), stdout: b"Using backend: CUDA0".to_vec(), stderr: vec![] })
                        }).unwrap();
                        assert_eq!(result.backend, Backend::Cuda);
                        assert_eq!(calls, count);
                    }
                    std::fs::remove_dir_all(root).unwrap();
                });
            }
        });
        assert_eq!(parent(), before);
    }
}
