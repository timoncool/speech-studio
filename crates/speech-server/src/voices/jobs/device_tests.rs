use super::*;
use crate::engines::{models, separation_target::Placement};
use dub_core::proc::target::ChildTarget;
use std::{cell::Cell, fs};

#[test]
fn explicit_external_model_reaches_the_cpu_child_without_modifying_it() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let external = root.join("Моя модель.gguf");
    fs::write(&external, b"external").unwrap();
    let model = models::resolve_sep_in(root, &json!({"sep":"Q4_0"}), None,
        Some(external.clone().into_os_string())).unwrap();
    let cli = dub_sep::engine_cli_of(root, "cpu");
    let input = root.join("voice.wav");
    let (_, event) = Placement::Cpu.invoke(&input, &cli, &model, "cpu", None, |_, out, program, weights, target| {
        assert_eq!(target, ChildTarget::Cpu);
        assert_eq!(weights, external);
        assert_eq!(program, cli);
        fs::create_dir(out).unwrap();
        let vocals = out.join("vocals.wav");
        fs::write(&vocals, b"clean").unwrap();
        Ok(dub_sep::Observed { backend: dub_sep::Backend::Cpu,
            stems: dub_sep::SepResult { vocals, instrumental: out.join("instrumental.wav") } })
    }, || Ok(()), |stems| {
        assert_eq!(fs::read(stems.vocals).unwrap(), b"clean");
        Ok(())
    }).unwrap();
    assert_eq!(event["actualBackend"], "cpu");
    assert_eq!(fs::read(external).unwrap(), b"external");
}

#[test]
fn cancelled_child_cpu_fallback_and_revocation_keep_the_reference_and_transcript() {
    let (tmp, paths) = super::super::ref_selection::tests::fixture();
    let dir = tmp.path();
    let before = lib::voice_revision(dir, "A").unwrap();
    let cli = dub_sep::engine_cli_of(dir, "vulkan");
    let sibling = dir.join("stems.part");
    fs::create_dir(&sibling).unwrap();
    for failure in ["cancel", "fallback", "generation_changed", "spawn", "wrong_backend"] {
        let source = lib::Snapshot::capture(&paths.voices_dir, "A", Some(&before)).unwrap();
        let finished = Cell::new(false);
        let mut stage = PathBuf::new();
        let result = Placement::Vulkan(3).invoke(&source.audio, &cli, &dir.join("model"), "vk", None,
            |_, out, _, _, target| {
                assert_eq!(target, ChildTarget::Vulkan { physical_index: 3 });
                stage = out.parent().unwrap().to_owned();
                fs::create_dir(out).unwrap();
                let vocals = out.join("vocals.wav");
                fs::write(&vocals, b"late").unwrap();
                finished.set(true);
                match failure {
                    "fallback" => Err(dub_sep::SepError::FellBackToCpu("Using backend: CPU".into())),
                    "spawn" => Err(dub_sep::SepError::Spawn("failed".into())),
                    _ => Ok(dub_sep::Observed {
                        backend: if failure == "wrong_backend" { dub_sep::Backend::Cpu } else { dub_sep::Backend::Vulkan },
                        stems: dub_sep::SepResult { vocals, instrumental: out.join("instrumental.wav") },
                    }),
                }
            }, || match (finished.get(), failure) {
                (true, "cancel") => Err(crate::jobs::CANCELLED.into()),
                (true, "generation_changed") => Err("generation_changed".into()),
                _ => Ok(()),
            }, |_| -> Result<(), String> { panic!("published failed separation") });
        let error = result.unwrap_err();
        assert!(finished.get() && !stage.exists() && sibling.is_dir());
        if failure == "cancel" { assert_eq!(error, crate::jobs::CANCELLED); }
        if failure == "wrong_backend" { assert_eq!(error, "backend_mismatch"); }
        if failure == "fallback" { assert!(error.contains("Using backend: CPU"), "{error}"); }
        drop(source);
        assert_eq!(lib::voice_revision(dir, "A").unwrap(), before);
        assert!(lib::read_transcript(dir, "A").is_some());
        assert!(lib::read_words(dir, "A").is_some());
        assert!(!dir.join(".originals").exists());
    }
}
