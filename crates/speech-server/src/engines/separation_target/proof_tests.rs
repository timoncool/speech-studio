use super::*;
use crate::app::component_sessions::devices::tests as fixture;

fn observed(out: &Path, backend: Backend) -> dub_sep::Observed {
    dub_sep::Observed {
        backend,
        stems: dub_sep::SepResult {
            vocals: out.join("vocals.wav"),
            instrumental: out.join("instrumental.wav"),
        },
    }
}

#[tokio::test]
async fn only_verified_execution_confirms_the_lease_before_consumption() {
    let (root, app) = fixture::llama_studio();
    let plan = fixture::llama_plan(&app.sessions, "cuda-a", 10).unwrap();
    let snapshot = app.sessions.pin().unwrap();
    let lease = fixture::llama_lease(&snapshot).unwrap();
    let running = || app.sessions.device_status(&plan.request.route_id).unwrap().running;
    let placement = Placement::Cuda(Build::Cuda12, "GPU-01234567-89ab-cdef-0123-456789abcdef".into());
    let input = root.path().join("input.wav");
    let cli = dub_sep::engine_cli_of(root.path(), "cuda12");
    let model = root.path().join("model");
    let check = || lease.check_separation().map_err(|e| e.to_string());
    for (id, backend) in [("cuda-a", Backend::Cpu), ("cuda-b", Backend::Cuda)] {
        let result = placement.invoke(&input, &cli, &model, id, Some(&lease),
            |_, out, _, _, _| Ok(observed(out, backend)), check,
            |_| -> Result<(), String> { panic!("unconfirmed publication") });
        assert!(result.is_err());
        assert!(running().is_empty());
    }
    let (_, event) = placement.invoke(&input, &cli, &model, "cuda-a", Some(&lease),
        |_, out, _, _, target| {
            assert_eq!(target, placement.address().1);
            assert!(running().is_empty());
            Ok(observed(out, Backend::Cuda))
        }, check, |_| {
            let active = running();
            assert_eq!(active.len(), 1);
            assert_eq!(active[0].plan_id(), plan.plan_id());
            Ok(())
        }).unwrap();
    assert_eq!(event["runningTargetId"], "cuda-a");
    assert_eq!(event["actualBackend"], "gpu");
    assert!(event.get("reason").is_none());
    drop(lease);
    assert!(running().is_empty());
}

#[test]
fn shared_mac_slot_reports_the_observed_backend_and_vulkan_requires_vulkan() {
    let dir = tempfile::tempdir().unwrap();
    let input = dir.path().join("input.wav");
    for (placement, backend, expected) in [
        (Placement::MetalAndCpu, Backend::Metal, "metal"),
        (Placement::MetalAndCpu, Backend::Cpu, "cpu"),
        (Placement::Vulkan(3), Backend::Vulkan, "vulkan"),
    ] {
        let cli = dub_sep::engine_cli_of(dir.path(), placement.address().0.name());
        let (_, event) = placement.invoke(&input, &cli, Path::new("model"), "slot", None,
            |_, out, _, _, _| Ok(observed(out, backend)), || Ok(()), |_| Ok(())).unwrap();
        assert_eq!(event["actualBackend"], expected);
        assert_eq!(event["runningTargetId"], "slot");
    }
}
