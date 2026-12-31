use super::*;
use crate::components::packages::{Selection, Snapshot};
use crate::engines::{acpp, asr, recognition};
use crate::app::component_sessions::Sessions;
use serde_json::{json, Value};
use std::{fs, path::Path, sync::Arc};

pub(super) fn catalogue() -> Value {
    let mut source: Value = serde_json::from_str(include_str!(
        "../../../../../../distribution/components-src/audio.json"
    )).unwrap();
    let bindings = source.as_object_mut().unwrap().remove("bindings").unwrap();
    let proofs = source.as_object_mut().unwrap().remove("proofs").unwrap();
    let extensions = source.as_object_mut().unwrap().remove("extensions").unwrap();
    let mut external = std::collections::BTreeSet::new();
    for id in extensions.as_array().unwrap() {
        let unit = source["units"].as_array().unwrap().iter().find(|u| u["unit_id"] == *id).unwrap();
        for release in unit["releases"].as_array().unwrap() {
            for build in release["builds"].as_array().unwrap() {
                for role in build["roles"].as_array().unwrap() {
                    external.insert(role["file_id"].as_str().unwrap());
                }
            }
        }
    }
    let files = source["files"].as_array().unwrap();
    assert_eq!(proofs.as_array().unwrap().len(), files.len());
    assert_eq!(bindings.as_array().unwrap().len(), 38, "retain all original model bindings");
    assert_eq!(bindings.as_array().unwrap().len() + external.len(), files.len());
    for file in files {
        let proof = proofs.as_array().unwrap().iter().find(|p| p["file_id"] == file["file_id"]).unwrap();
        for field in ["url", "bytes", "sha256", "marker", "contents"] {
            assert_eq!(proof[field], file[field]);
        }
        let binding = bindings.as_array().unwrap().iter().find(|b| b["file_id"] == file["file_id"]);
        if external.remove(file["file_id"].as_str().unwrap()) {
            assert!(binding.is_none(), "a new module cannot replace a legacy file");
            continue;
        }
        let binding = binding.unwrap();
        assert_eq!(binding["dest_rel"], format!("models/{}", file["path"].as_str().unwrap()));
    }
    assert!(external.is_empty(), "every extension role must point to a verified file");
    source
}

fn resolve(doc: Value, ids: &[&str]) -> anyhow::Result<Selection> {
    let snapshot = Snapshot::fixture(serde_json::from_value(doc)?);
    let build = if cfg!(target_os = "macos") { Build::Metal } else { Build::Cpu };
    snapshot.resolve(build, &ids.iter().map(|id| id.to_string()).collect::<Vec<_>>(),
        &Default::default(), Default::default())
}

#[test]
fn eng_remove_source_has_only_shared_weights_for_server_asr() {
    let doc = catalogue();
    let manifest = crate::setup::manifest();
    for old in release_transcribe::RETIRED {
        assert!(!doc["units"].as_array().unwrap().iter().any(|unit| unit["unit_id"] == old));
        assert!(!manifest.iter().any(|component| component.id == old));
        assert!(resolve(doc.clone(), &[old]).is_err());
    }
    assert!(!doc["files"].as_array().unwrap().iter().any(|file|
        file["url"].as_str().unwrap().contains("/transcribe.cpp/")));
    assert!(!manifest.iter().flat_map(|component| component.files.iter())
        .any(|file| file.url.contains("/transcribe.cpp/")));
    for model in recognition::MODELS {
        assert!(speech_engines::acpp::SERVER_ASR.contains(&model.id));
        let selection = resolve(doc.clone(), &[model.component]).unwrap();
        assert_eq!(selection.files().len(), 1, "{}", model.id);
        let file = &selection.files()[0];
        assert_eq!(file.sha256, model.download.sha256);
        assert_eq!(file.path, format!("{}/{}", model.dir, model.file));
    }
}

#[test]
fn a_compatible_new_provider_cannot_take_a_retired_engine_id() {
    let doc = catalogue();
    let provider = doc["units"].as_array().unwrap().iter()
        .find(|u| u["unit_id"] == "timoncool-audiocpp-cpu").unwrap();
    let mut registry = Registry::new(Build::Cpu, &[]);
    registry.register(None, Kind::Engine, "audio", "audiocpp", "v1", "bundle-cpu",
        file("server", Root::Tools, "modules/{unit_id}/{release_id}/windows-x86_64/audiocpp-cpu/_server.zip",
            Extract::Flat, &[("audiocpp_server.exe", "program")]));
    let allowed = |id: &str| {
        let mut unit: Unit = serde_json::from_value(provider.clone()).unwrap();
        unit.unit_id = id.into();
        registry.host.adapters.iter().enumerate().any(|(i, adapter)|
            adapter.protocol == "audiocpp" && adapter.variant == "bundle-cpu" && registry.accepts(i, &unit))
    };
    assert!(allowed("another-audio-provider"));
    for id in release_transcribe::RETIRED {
        assert!(!allowed(id));
        assert!(!allowed(&id.to_ascii_uppercase()));
    }
}

#[test]
fn published_models_have_one_owner_and_all_required_roles() {
    let selection = resolve(catalogue(), &[
        "higgs", "higgs-q6_k", "higgs-q4_k_m", "audio8", "parakeet", "parakeet-ultra",
        "asr-gguf-gigaam-v4", "asr-gguf-gigaam-multilingual", "asr-gguf-nemotron",
        "crisperwhisper-turbo", "langid",
    ]).unwrap();
    assert_eq!(selection.choices().len(), 11);
    assert_eq!(selection.files().len(), 38);
    assert!(selection.files().iter().all(|f| f.extract == Extract::None));
}

#[test]
fn rejects_wrong_abi_backend_layout_marker_and_incomplete_higgs() {
    for (pointer, value) in [
        ("/units/1/releases/0/abi", "future"),
        ("/units/1/releases/0/builds/0/backend", "cuda12"),
        ("/files/1/path", "higgs-q6_k/other.jinja"),
        ("/files/1/marker", "higgs-q8_0/q8_0.gguf"),
    ] {
        let mut doc = catalogue();
        *doc.pointer_mut(pointer).unwrap() = json!(value);
        assert!(resolve(doc, &["higgs"]).is_err(), "{pointer}");
    }
    let mut doc = catalogue();
    doc["units"][1]["releases"][0]["builds"][0]["roles"].as_array_mut().unwrap().pop();
    assert!(resolve(doc, &["higgs"]).is_err());
}

fn weights(root: &Path, unit: &str) -> std::path::PathBuf {
    let selection = resolve(catalogue(), &[unit]).unwrap();
    for file in selection.files() {
        let path = root.join(file.root.destination(&file.path));
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, b"fixture").unwrap();
    }
    let file = selection.files().iter().find(|file| file.role == "weights").unwrap();
    root.join(file.root.destination(&file.path))
}

#[test]
fn quant_and_engine_change_independently_and_live_uses_the_same_gguf() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let mut config = acpp::config(root, Vec::new(), Build::Cpu);
    let exe = config.exe.clone();
    let giga = weights(root, "asr-gguf-gigaam-v4");
    acpp::bind_model(&mut config, "gigaam-v4-live", &giga).unwrap();
    acpp::bind_model(&mut config, acpp::HIGGS, &weights(root, "higgs")).unwrap();
    let a = config.clone();
    let q6 = weights(root, "higgs-q6_k");
    acpp::bind_model(&mut config, acpp::HIGGS, &q6).unwrap();
    assert_eq!(config.exe, exe);
    assert_eq!(config.models.len(), 3);
    assert_eq!(config.models[2].path, q6);
    assert_ne!(a.models[2].path, q6);
    for entry in &config.models[..2] { assert_eq!(entry.path, giga); }
    let old = Arc::new(config.clone());
    config.exe = root.join("other-engine");
    let changed = acpp::shared_or_start(config.clone(), acpp::HIGGS, Some(old.clone()),
        |s| s, |_| true, |new| Ok(Arc::new(new))).unwrap();
    assert_eq!(changed.models, old.models);
    assert_ne!(changed.exe, old.exe);
    for error in ["health", crate::jobs::CANCELLED] {
        let failure = acpp::shared_or_start(config.clone(), acpp::HIGGS, Some(old.clone()),
            |s| s, |_| true, |_| Err(error.into()));
        assert_eq!(failure.unwrap_err(), error);
        assert_eq!(old.exe, exe);
    }
}

#[test]
fn managed_process_requires_restart_before_destructive_replacement() {
    let dir = tempfile::tempdir().unwrap();
    let mut a = acpp::config(dir.path(), Vec::new(), Build::Cpu);
    a.exe = dir.path().join(".speech-generations/a/server");
    let mut b = a.clone();
    b.exe = dir.path().join(".speech-generations/b/server");
    let result = acpp::shared_or_start(b, acpp::AUDIO8, Some(Arc::new(a)),
        |s| s, |_| true, |_| panic!("would kill healthy A"));
    assert_eq!(result.unwrap_err(), "audio: restart_required");
}

#[test]
fn eng_remove_original_layout_and_unmanaged_server_keep_the_selected_backend() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let models = root.join("models");
    let snapshot = Sessions::open(root).pin().unwrap();
    let model = recognition::model("parakeet-ultra").unwrap();
    let (unit, member) = recognition::recognition_member(model.id).unwrap();
    assert!(acpp::selected(&snapshot, unit).unwrap().is_none());
    let gguf = weights(root, unit);
    assert_eq!(gguf, root.join(member));
    assert_eq!(gguf, acpp_server::recognition::model_path(&models, model));
    for build in [Build::Cpu, Build::Cuda12, Build::Cuda13, Build::Vulkan, Build::Metal] {
        if build.server().is_none() { continue; }
        let mut config = acpp::config(root, Vec::new(), build);
        acpp::bind_model(&mut config, model.id, &gguf).unwrap();
        assert_eq!(config.models.iter().find(|entry| entry.id == model.id).unwrap().path, gguf);
        assert_eq!(config.exe, acpp::exe(root, build));
        assert_eq!(config.backend, build.backend());
    }
}

#[test]
fn live_cancellation_does_not_steal_the_batch_gate() {
    let key = "audio-test-live-batch";
    let stop = asr::LiveStop::default();
    let batch = asr::recognition_gate(key, None).unwrap();
    std::thread::scope(|scope| {
        let live = scope.spawn(|| asr::test_recognition(key, Some(&stop), || Ok(())));
        stop.stopped.store(true, std::sync::atomic::Ordering::Release);
        assert!(live.join().unwrap().is_err());
    });
    drop(batch);
    assert!(asr::test_recognition(key, None, || Ok(())).is_ok());
}
