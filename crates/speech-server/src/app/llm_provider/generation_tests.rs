use super::*;
use super::device_tests::plan;
use crate::app::component_sessions::devices::tests::{llama_lease, llama_plan, llama_studio};
use serde_json::json;
use std::fs;

fn reject(_: &ServerOpts, _: ChildTarget<'_>) -> Result<(), String> {
    panic!("unexpected start")
}

#[test]
fn vision_uses_the_jobs_exact_pair_and_prefers_an_explicit_projector() {
    for model in models::GEMMA {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let sessions = crate::model_storage::sessions(root);
        let binary = root.join(LLAMA_EXE);
        fs::write(&binary, "fixture").unwrap();
        let models = root.join("models");
        let weights = models.join(model.weights);
        let projector = models.join(model.mmproj);
        fs::create_dir_all(weights.parent().unwrap()).unwrap();
        fs::write(&weights, "manual").unwrap();
        fs::write(&projector, "manual").unwrap();
        let open = LlmOpen { llama_bin: &binary, mt_model: &weights, mmproj: &projector,
            repo_root: root, models_root: &models };
        let selection = json!({"mt": model.quant});
        let launch_vision = |snapshot: &JobSnapshot, expected: &str| {
            let request = GemmaLaunch { model: Some(model), ..plan(snapshot, &binary, &selection) };
            launch(&open, LlmMode::Vision, request, |opts, _| {
                assert_eq!(fs::read_to_string(&opts.model).unwrap(), model.unit);
                assert_eq!(fs::read_to_string(opts.mmproj.as_ref().unwrap()).unwrap(), expected);
                Ok(())
            }).unwrap();
        };
        let pair = [model.unit, model.projector];
        let old = sessions.gemma_fixture(model, &pair, &pair);
        let single = sessions.gemma_fixture(model, &pair[..1], &pair[..1]);
        if model.quant == "q4_0" {
            launch_vision(&single, model.unit);
        } else {
            let request = GemmaLaunch { model: Some(model), ..plan(&single, &binary, &selection) };
            assert_eq!(launch(&open, LlmMode::Vision, request, reject).unwrap_err(), "Gemma: missing_projector");
        }
        launch_vision(&old, model.projector);
        let only_projector = sessions.gemma_fixture(model, &pair[1..], &[]);
        let request = GemmaLaunch { model: Some(model), ..plan(&only_projector, &binary, &selection) };
        assert_eq!(launch(&open, LlmMode::Vision, request, reject).unwrap_err(), "Gemma: missing_weights");
        let damaged = sessions.gemma_fixture(model, &pair, &pair[..1]);
        let request = || GemmaLaunch { model: Some(model), ..plan(&damaged, &binary, &selection) };
        assert_eq!(launch(&open, LlmMode::Vision, request(), reject).unwrap_err(), "Gemma: pin_mismatch");
        launch(&open, LlmMode::Text, request(), |opts, _| {
            assert!(opts.mmproj.is_none());
            assert_eq!(fs::read_to_string(&opts.model).unwrap(), model.unit);
            Ok(())
        }).unwrap();
        assert_eq!(fs::read_to_string(&weights).unwrap(), "manual");
        assert_eq!(fs::read_to_string(&projector).unwrap(), "manual");
    }
}

#[test]
fn only_unselected_unplanned_binary_can_use_tools() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let snapshot = crate::model_storage::sessions(root).pin().unwrap();
    let tools = crate::setup::llama_dir(root, Build::Cpu).join(LLAMA_EXE);
    fs::create_dir_all(tools.parent().unwrap()).unwrap();
    fs::write(&tools, "original").unwrap();
    let weights = root.join("custom.gguf");
    fs::write(&weights, "fixture").unwrap();
    let open = LlmOpen { llama_bin: &tools, repo_root: root, models_root: root,
        mt_model: &weights, mmproj: root };
    let selection = json!({});
    let request = || GemmaLaunch { external: None, ..plan(&snapshot, &tools, &selection) };
    launch(&open, LlmMode::Text, request(), |opts, _| {
        assert_eq!(opts.bin, tools);
        Ok(())
    }).unwrap();
    for reason in ["incompatible_abi", "digest_changed", "missing_member"] {
        let failed = |_: &JobSnapshot, _: &str, _: &str| Err(anyhow::anyhow!("{reason}"));
        let broken = GemmaLaunch { lookup: &failed, ..request() };
        assert_eq!(launch(&open, LlmMode::Text, broken, reject).unwrap_err(), format!("llama-server: {reason}"));
    }
    let external = root.join("external");
    let explicit = || GemmaLaunch {
        lookup: &|_, _, _| panic!("external binary must not acquire a package"),
        ..plan(&snapshot, &external, &selection)
    };
    assert!(launch(&open, LlmMode::Text, explicit(), reject).unwrap_err().contains("external"));
    fs::write(&external, "external").unwrap();
    launch(&open, LlmMode::Text, explicit(), |opts, _| {
        assert_eq!(opts.bin, external);
        Ok(())
    }).unwrap();
}

#[test]
fn placement_selects_exact_generation_member_before_start() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let snapshot = crate::model_storage::sessions(root).pin().unwrap();
    let weights = root.join("custom.gguf");
    fs::write(&weights, "fixture").unwrap();
    let open = LlmOpen { llama_bin: root, repo_root: root, models_root: root,
        mt_model: &weights, mmproj: root };
    let selection = json!({});
    let uuid = "GPU-aaaaaaaa-1111-2222-3333-444444444444";
    for (placement, unit) in [
        (Placement::Cpu, "llama-cpu"),
        (Placement::Vulkan(3), "llama-vulkan"),
        (Placement::Cuda { uuid: uuid.into(), build: Build::Cuda12 }, "llama-cuda12"),
        (Placement::Cuda { uuid: uuid.into(), build: Build::Cuda13 }, "llama"),
    ] {
        let binary = root.join("generation").join(unit).join(LLAMA_EXE);
        fs::create_dir_all(binary.parent().unwrap()).unwrap();
        fs::write(&binary, "selected").unwrap();
        let lookup = |_: &JobSnapshot, id: &str, member: &str| {
            assert_eq!(id, unit);
            assert_eq!(member, format!("tools/{unit}/{LLAMA_EXE}"));
            Ok(Some(binary.clone()))
        };
        let supported = placement.address(crate::setup::glibc_version())
            .is_ok_and(|(build, _)| !crate::setup::llama_parts(build).files.is_empty());
        let request = GemmaLaunch { glibc: crate::setup::glibc_version(), placement, external: None, lookup: &lookup,
            ..plan(&snapshot, root, &selection) };
        if supported {
            launch(&open, LlmMode::Text, request, |opts, target| {
                assert_eq!(opts.bin, binary);
                assert_eq!(opts.model, weights);
                assert_eq!(opts.n_gpu_layers == 0, target == ChildTarget::Cpu);
                Ok(())
            }).unwrap();
        } else {
            assert_eq!(launch(&open, LlmMode::Text, request, reject).unwrap_err(), "backend_unavailable");
        }
    }
}

#[tokio::test]
async fn planned_launch_requires_a_verified_binary_before_confirmation() {
    let (dir, app) = llama_studio();
    let root = dir.path();
    let tools = crate::setup::llama_dir(root, Build::Cpu).join(LLAMA_EXE);
    fs::create_dir_all(tools.parent().unwrap()).unwrap();
    fs::write(&tools, "original").unwrap();
    let model = models::Gemma { unit: "primary", weights: "asr/primary/a/model.gguf", projector: "unused",
        mmproj: "unused", quant: "q8_0", abi: "gguf" };
    let open = LlmOpen { llama_bin: &tools, repo_root: root, models_root: &app.models_root,
        mt_model: Path::new(model.weights), mmproj: root };
    llama_plan(&app.sessions, "cpu", 10).unwrap();
    let snapshot = app.sessions.pin().unwrap();
    let lease = llama_lease(&snapshot).unwrap();
    let selection = json!({});
    let request = || GemmaLaunch { external: None, device: Some(&lease), model: Some(&model),
        ..plan(&snapshot, &tools, &selection) };
    assert_eq!(launch(&open, LlmMode::Text, request(), reject).unwrap_err(), "missing_release");
    let binary = root.join("selected").join(LLAMA_EXE);
    let lookup = |_: &JobSnapshot, _: &str, _: &str| Ok(Some(binary.clone()));
    let managed = || GemmaLaunch { lookup: &lookup, ..request() };
    assert!(launch(&open, LlmMode::Text, managed(), reject).unwrap_err().contains("selected"));
    assert!(app.sessions.device_status("llama").unwrap().running.is_empty());
    fs::create_dir(binary.parent().unwrap()).unwrap();
    fs::write(&binary, "selected").unwrap();
    let failed = launch::<()>(&open, LlmMode::Text, managed(), |opts, _| {
        assert_eq!(opts.bin, binary);
        Err("load_failed".into())
    });
    assert_eq!(failed.unwrap_err(), "load_failed");
    assert!(app.sessions.device_status("llama").unwrap().running.is_empty());
    launch(&open, LlmMode::Text, managed(), |opts, _| {
        assert_eq!(opts.bin, binary);
        Ok(())
    }).unwrap();
    assert_eq!(app.sessions.device_status("llama").unwrap().running.len(), 1);
    drop(lease);
    assert!(app.sessions.device_status("llama").unwrap().running.is_empty());
}
