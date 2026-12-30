use super::*;
use crate::engines::{hw, models, separation_target::{Bundle, Placement}};
use dub_core::proc::target::{ChildTarget, Visibility};
use dub_sep::asset::Build;
use std::fs;

#[tokio::test]
async fn shared_lease_survives_reselection_but_restart_never_replays_a_running_plan() {
    use crate::app::component_sessions::{devices::tests as fixture, Sessions};

    let (root, app) = fixture::llama_studio();
    let first = fixture::llama_plan(&app.sessions, "cuda-a", 10).unwrap();
    let pinned = app.sessions.pin().unwrap();
    let unit = &first.request.unit;
    let planned = pinned.separation_assignment(unit).unwrap().unwrap();
    assert_eq!(planned.candidate.target_id, "cuda-a");
    let lease = fixture::llama_lease(&pinned).unwrap();
    assert!(fixture::llama_lease(&pinned).is_err());
    fixture::llama_plan(&app.sessions, "cuda-b", 10).unwrap();
    lease.check_separation().unwrap();
    assert_eq!(lease.assignment().candidate.target_id, "cuda-a");
    let next = app.sessions.pin().unwrap();
    assert_eq!(next.separation_assignment(unit).unwrap().unwrap().candidate.target_id, "cuda-b");
    assert!(fixture::llama_lease(&next).is_err());
    drop(lease);
    fixture::llama_lease(&next).unwrap().check_separation().unwrap();
    let reopened = Sessions::open(root.path()).pin().unwrap();
    assert_eq!(reopened.separation_assignment(unit).err().unwrap().to_string(), "not_planned");
}

#[test]
fn long_recording_keeps_one_child_mask_while_another_window_selects_its_card() {
    use crate::components::capabilities::targets::VisibleCard;
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let active = root.join("active.json");
    let inventory = hw::LocalInventory { host: hw::HostPackage::Cpu, cuda: hw::Availability::NoDevices,
        vulkan: hw::Availability::NoDevices };
    let select = |index: u32| {
        let cards = [0, 1].map(|slot| VisibleCard { id: format!("card-{slot}"), backend: "gpu",
            legacy: Some(slot), slot, supported: true });
        let mut sel = json!({"sep_backend":"gpu","gpu_index":index.to_string()});
        models::migrate_devices(&mut sel, &cards).unwrap();
        fs::write(&active, sel.to_string()).unwrap();
    };
    select(0);
    let first = "GPU-01234567-89ab-cdef-0123-456789abcdef";
    let second = "GPU-fedcba98-7654-3210-fedc-ba9876543210";
    let visible = Visibility { cuda: Some(format!("{first},{second}").into()), vulkan: None };
    let run = |name: &str, build: Build, uuid: &str, windows: usize| {
        let input = root.join(name);
        let sel = models::try_load_selection(root).unwrap();
        let (id, plan) = Placement::select_with(&sel, &inventory, None, &visible, |_, id| match id {
            "card-0" => Ok(Placement::Cuda(Build::Cuda12, first.into())),
            "card-1" => Ok(Placement::Cuda(Build::Cuda13, second.into())),
            _ => Err("device_missing".into()),
        }).unwrap();
        let cli = dub_sep::engine_cli_of(root, plan.address().0.name());
        let (value, event) = plan.invoke(&input, &cli, &root.join("model"), &id, None, |wav, out, program, _, target| {
            assert_eq!(wav, input);
            assert_eq!(program, dub_sep::engine_cli_of(root, build.name()));
            let mut masks = Vec::new();
            for window in 0..windows {
                if window == 1 {
                    select(1);
                }
                let mut child = std::process::Command::new(program);
                target.prepare(&mut child, &visible).unwrap();
                masks.push(child.get_envs().find(|(k, _)| *k == "CUDA_VISIBLE_DEVICES")
                    .unwrap().1.unwrap().to_owned());
            }
            assert_eq!(masks, vec![std::ffi::OsString::from(uuid); windows]);
            fs::create_dir(out).unwrap();
            let vocals = out.join("vocals.wav");
            fs::write(&vocals, name).unwrap();
            Ok(dub_sep::Observed { backend: dub_sep::Backend::Cuda,
                stems: dub_sep::SepResult { vocals, instrumental: out.join("instrumental.wav") } })
        }, || Ok(()), |res| fs::read_to_string(res.vocals).map_err(|e| e.to_string())).unwrap();
        assert_eq!(event["runningTargetId"], id);
        assert_eq!(event["actualBackend"], "gpu");
        value
    };
    assert_eq!(run("long.wav", Build::Cuda12, first, 23), "long.wav");
    assert_eq!(models::try_load_selection(root).unwrap()["gpu_index"], "1");
    assert_eq!(run("other.wav", Build::Cuda13, second, 2), "other.wav");
}

#[test]
fn cpu_selection_survives_reopen_and_explicit_gpu_is_not_auto() {
    let dir = tempfile::tempdir().unwrap();
    let inventory = hw::LocalInventory { host: hw::HostPackage::Cpu, cuda: hw::Availability::NoDevices,
        vulkan: hw::Availability::NoDevices };
    let mut sel = json!({"local_backend":"gpu","sep_backend":"cpu"});
    models::migrate_devices(&mut sel, &[]).unwrap();
    fs::write(dir.path().join("active.json"), sel.to_string()).unwrap();
    let reopened = models::try_load_selection(dir.path()).unwrap();
    let (id, cpu) = Placement::select(&reopened, &inventory, None).unwrap();
    assert_eq!(cpu.address(), (Build::Cpu, ChildTarget::Cpu));
    assert!(Placement::select(&json!({"sep_backend":"gpu"}), &inventory, Some(&id)).is_err());
    assert!(Placement::select(&json!({"sep_backend":"gpu"}), &inventory, None).is_err());
    assert_eq!(Placement::Vulkan(5).address(), (Build::Vulkan, ChildTarget::Vulkan { physical_index: 5 }));
}

#[test]
fn missing_runtime_and_changed_member_are_rejected_before_inference() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let models = root.join("models");
    fs::create_dir(&models).unwrap();
    for build in [Build::Cpu, Build::Cuda12] {
        let Some(asset) = build.engine() else { continue };
        let cli = Path::new(asset.archive).with_file_name(dub_sep::ENGINE_CLI_FILE);
        let library = cli.with_file_name("fixture.dll");
        let mut files = Vec::new();
        let mut digests = serde_json::Map::new();
        for member in [&cli, &library] {
            let path = root.join(member);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(&path, b"abc").unwrap();
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
            }
            let rel = member.to_string_lossy().replace('\\', "/");
            files.push(json!({"path":rel,"size":3}));
            digests.insert(rel, json!(speech_setup::sha256_file(&path, &|| false).unwrap().unwrap()));
        }
        let manifest = Bundle::manifest(build).unwrap();
        let Some(engine) = manifest.iter().find(|c| c.id == build.component()) else {
            assert!(Bundle::installed(root, &models, build, None).is_err());
            continue;
        };
        let pin = &engine.files[0];
        let receipt = json!({"archive":asset.archive,"url":pin.url,"sha256":pin.sha256,
            "files":files,"digests":digests});
        fs::write(root.join(format!("{}.json", asset.archive)), receipt.to_string()).unwrap();
        let installed = || Bundle::installed(root, &models, build, None);
        if build == Build::Cpu {
            assert_eq!(installed().unwrap().cli, root.join(cli));
            fs::write(root.join(library), b"bad").unwrap();
            assert!(installed().is_err());
        } else {
            assert!(installed().is_err());
        }
    }
}

#[test]
fn interrupted_pair_and_failed_recognition_restore_all_previous_tracks() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let names = ["vocals.flac", "instrumental.flac", "vocals16.wav"];
    for name in names { fs::write(root.join(name), b"before").unwrap(); }
    for count in [1, 3] {
        let stage = tempfile::tempdir_in(root).unwrap();
        for name in &names[..count] { fs::write(stage.path().join(name), b"new").unwrap(); }
        let result = publish_tracks(stage, root, &names, || Err(crate::jobs::CANCELLED.into()));
        assert!(result.is_err());
        for name in names { assert_eq!(fs::read(root.join(name)).unwrap(), b"before"); }
    }
}
