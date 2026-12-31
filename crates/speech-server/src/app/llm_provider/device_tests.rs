use super::*;
use crate::app::component_sessions::devices::tests::{llama_lease, llama_plan, llama_studio};
use serde_json::json;
use std::fs;

const A: &str = "GPU-aaaaaaaa-1111-2222-3333-444444444444";
const B: &str = "GPU-bbbbbbbb-1111-2222-3333-444444444444";

pub(super) fn plan<'a>(snapshot: &'a JobSnapshot, external: &Path, selection: &'a Value) -> GemmaLaunch<'a> {
    GemmaLaunch {
        glibc: Some((2, 38)), snapshot, external: Some(external.into()), selection, device: None, model: None, lookup: &selected_binary,
        placement: Placement::Cpu, visibility: Visibility { cuda: None, vulkan: None },
    }
}

#[test]
fn cpu_only_preserves_context_and_only_vision_requires_the_matching_projector() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let models = root.join("models");
    let model = &models::GEMMA[0];
    let weights = models.join(model.weights);
    let projector = models.join(model.mmproj);
    let binary = root.join("external");
    fs::create_dir_all(weights.parent().unwrap()).unwrap();
    fs::write(&weights, "fixture").unwrap();
    let snapshot = crate::model_storage::sessions(root).pin().unwrap();
    let selection = json!({"local_backend":"cpu","llama_ubatch":"64"});
    let open = LlmOpen { llama_bin: &binary, repo_root: root, models_root: &models, mt_model: &weights, mmproj: &projector };
    let cpu = || GemmaLaunch {
        model: Some(model), placement: local_placement(&selection).unwrap(),
        ..plan(&snapshot, &binary, &selection)
    };
    let reject = |_: &ServerOpts, _: ChildTarget<'_>| -> Result<(), String> { panic!("unexpected start") };
    assert!(launch(&open, LlmMode::Text, cpu(), reject).unwrap_err().contains("external"));
    fs::write(&binary, "fixture").unwrap();
    launch(&open, LlmMode::Text, cpu(), |opts, target| {
        assert_eq!(target, ChildTarget::Cpu);
        assert_eq!(opts.n_gpu_layers, 0);
        assert_eq!(opts.ctx_size, 12288);
        assert_eq!(opts.ubatch, Some(64));
        assert_eq!(opts.log_file, Some(llama_log_path(root)));
        assert_eq!(opts.bin, binary);
        assert_eq!(opts.model, weights);
        assert!(opts.mmproj.is_none());
        Ok(())
    }).unwrap();
    assert!(launch(&open, LlmMode::Vision, cpu(), reject).is_err());
    fs::write(&projector, "fixture").unwrap();
    launch(&open, LlmMode::Vision, cpu(), |opts, _| {
        assert_eq!(opts.mmproj.as_ref(), Some(&projector));
        Ok(())
    }).unwrap();
    let wrong = LlmOpen { mmproj: &weights, ..open };
    assert_eq!(launch(&wrong, LlmMode::Vision, cpu(), reject).unwrap_err(), "Gemma: incompatible mmproj");
}

#[test]
fn distinct_singleton_masks_and_nonzero_vulkan_are_not_visible_ordinals() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let path = root.join("fixture");
    fs::write(&path, "fixture").unwrap();
    let snapshot = crate::model_storage::sessions(root).pin().unwrap();
    let open = LlmOpen { llama_bin: &path, repo_root: root, models_root: root, mt_model: &path, mmproj: &path };
    let selection = json!({});
    for (uuid, build) in [(A, Build::Cuda12), (B, Build::Cuda13), (A, Build::Cuda12)] {
        let mut request = plan(&snapshot, &path, &selection);
        request.placement = Placement::Cuda { uuid: uuid.into(), build };
        request.visibility.cuda = Some(uuid.into());
        assert!(request.placement.address(Some((2, 37))).is_err());
        assert!(request.placement.address(Some((2, 38))).unwrap().0 == build);
        launch(&open, LlmMode::Text, request, |opts, target| {
            assert_eq!(target, ChildTarget::Cuda { uuid });
            assert_ne!(opts.n_gpu_layers, 0);
            Ok(())
        }).unwrap();
    }
    let mut request = plan(&snapshot, &path, &selection);
    request.placement = Placement::Cuda { uuid: A.into(), build: Build::Cuda13 };
    request.visibility.cuda = Some(B.into());
    assert_eq!(launch::<()>(&open, LlmMode::Text, request, |_, _| panic!("excluded")).unwrap_err(), "visibility_changed");
    assert!(Placement::Cuda { uuid: A.into(), build: Build::Cpu }.address(None).is_err());
    let mut request = plan(&snapshot, &path, &selection);
    request.placement = Placement::Vulkan(3);
    request.visibility.vulkan = Some("3".into());
    launch(&open, LlmMode::Text, request, |_, target| {
        assert_eq!(target, ChildTarget::Vulkan { physical_index: 3 });
        Ok(())
    }).unwrap();
}

#[tokio::test]
async fn busy_dialog_keeps_its_generation_and_failed_start_does_not_confirm_a_switch() {
    let (dir, app) = llama_studio();
    let sessions = &app.sessions;
    let binary = dir.path().join("external");
    fs::write(&binary, "fixture").unwrap();
    let model = models::Gemma { unit: "primary", weights: "asr/primary/a/model.gguf", projector: "unused",
        mmproj: "unused", quant: "q8_0", abi: "gguf" };
    let open = LlmOpen { llama_bin: &binary, repo_root: dir.path(), models_root: &app.models_root,
        mt_model: Path::new(model.weights), mmproj: Path::new(model.mmproj) };
    let selection = json!({});
    let first = llama_plan(sessions, "cuda-a", 10).unwrap();
    let pinned = sessions.pin().unwrap();
    let dialog = llama_lease(&pinned).unwrap();
    let request = GemmaLaunch { device: Some(&dialog), model: Some(&model),
        placement: Placement::Cuda { uuid: A.into(), build: Build::Cuda13 }, ..plan(&pinned, &binary, &selection) };
    launch(&open, LlmMode::Text, request, |opts, _| {
        assert_eq!(opts.model, dialog.component().lookup("models/asr/primary/a/model.gguf").unwrap());
        Ok(())
    }).unwrap();
    assert_eq!(llama_plan(sessions, "cuda-b", 101).err().unwrap().to_string(), "insufficient_ram");
    llama_plan(sessions, "cuda-b", 10).unwrap();
    let next = sessions.pin().unwrap();
    assert_eq!(llama_lease(&next).err().unwrap().to_string(), "busy");
    assert_eq!(sessions.device_status("llama").unwrap().running[0].generation, first.generation);
    drop(dialog);
    let pending = llama_lease(&next).unwrap();
    let request = GemmaLaunch { device: Some(&pending), model: Some(&model),
        placement: Placement::Cuda { uuid: B.into(), build: Build::Cuda13 }, ..plan(&next, &binary, &selection) };
    assert_eq!(launch::<()>(&open, LlmMode::Text, request, |_, _| Err("load_failed".into())).unwrap_err(), "load_failed");
    drop(pending);
    let status = sessions.device_status("llama").unwrap();
    assert_eq!(status.requested.confirmed.unwrap().requested_target_id, "cuda-a");
    assert!(status.running.is_empty());
}

#[test]
fn unconfirmed_packages_have_no_planned_target_and_remote_routes_skip_local_selection() {
    let text = gemma_route(&models::GEMMA[0], "llm", true);
    let vision = gemma_route(&models::GEMMA[0], "vision", true);
    assert_ne!(profiles::route_id(&text), profiles::route_id(&vision));
    for row in [text, vision] {
        assert!(row["plannedTargetId"].is_null() && row["release_id"].is_null());
        assert!(matches!(row["reason"].as_str(), Some("missing_release" | "missing_contract")));
    }
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let open_args = LlmOpen { llama_bin: root, repo_root: root, models_root: root, mt_model: root, mmproj: root };
    for provider in ["server", "agent", "openrouter"] {
        let selection = json!({"vision_provider":provider, "local_backend":"invalid"});
        let path = root.join("active.json");
        fs::write(&path, selection.to_string()).unwrap();
        assert_eq!(models::llm_backend(root, "vision").as_str(), provider);
        if provider != "openrouter" {
            let error = open(&open_args, LlmMode::Vision).err().unwrap();
            assert!(!error.contains("llama-server") && !error.contains("invalid_backend"));
        }
        assert_eq!(fs::read_to_string(path).unwrap(), selection.to_string());
    }
}
