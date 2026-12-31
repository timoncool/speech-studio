use super::*;
use crate::components::packages::{Selection, Snapshot};
use crate::engines::{models, qwen_tts, supertonic};
use serde_json::{json, Value};
use std::{fs, path::Path};

#[test]
fn mat3_pack_only_ru_int8_and_separate_clone() {
    let doc = source();
    let base = resolve(&doc, &["mat-tts-v3"]).unwrap();
    assert_eq!(base.files().len(), 4);
    assert_eq!(base.bytes(), 481_522_800);
    assert_eq!(base.choices().len(), 1);
    assert_eq!(base.choices()[0].variant, "int8");
    let clone = resolve(&doc, &["mat-tts-v3-campplus"]).unwrap();
    assert_eq!(clone.files().len(), 1);
    assert_eq!(clone.bytes(), 29_292_449);
    assert_eq!(clone.files()[0].sha256, "1068e4ac3a76bb9c769e6816ef30bf89363f6e966f1d938210cb8ed4038f8e93");
    let manifest = speech_setup::manifest();
    for selection in [&base, &clone] {
        let choice = &selection.choices()[0];
        let component = manifest.iter().find(|c| c.id == choice.unit_id).unwrap();
        assert_eq!(component.requirement, speech_setup::Requirement::Optional);
        assert_eq!(component.size, selection.bytes());
        assert_eq!(component.files.len(), selection.files().len());
        let (name, purpose, descriptions) = if choice.unit_id == "mat-tts-v3" {
            ("Mat-TTS v3 RU INT8", "Russian speech synthesis", ["Russian speech synthesis", "Синтез русской речи", "俄语语音合成", "Síntesis de voz en ruso", "Síntese de fala em russo", "Synthèse vocale en russe"])
        } else {
            ("Mat-TTS v3 RU · WeSpeaker CAM++ LM", "Optional voice cloning for Mat-TTS v3", ["Voice cloning", "Клонирование голоса", "声音克隆", "Clonación de voz", "Clonagem de voz", "Clonage vocal"])
        };
        assert_eq!(component.name, name);
        assert_eq!(component.purpose, purpose);
        let unit = doc["units"].as_array().unwrap().iter()
            .find(|unit| unit["unit_id"] == choice.unit_id).unwrap();
        let labels = unit["label"].as_object().unwrap();
        assert_eq!(labels.len(), 6);
        for (language, description) in ["en", "ru", "zh", "es", "pt", "fr"].into_iter().zip(descriptions) {
            assert_eq!(labels[language].as_str().unwrap(), format!("{name} · {description}"));
        }
        for file in selection.files() {
            let pin = component.files.iter().find(|p| p.dest_rel == format!("models/{}", file.path)).unwrap();
            assert_eq!(pin.url, file.url);
            assert!(pin.url.contains(&format!("/resolve/{}/", choice.release_id)));
            assert_eq!(pin.sha256, file.sha256);
            assert_eq!(Some(pin.size), file.marker_bytes());
        }
    }
}

#[test]
fn multi_role_generation_downloads_only_missing_validated_files() {
    let temp = tempfile::tempdir().unwrap();
    let data = temp.path();
    let models = data.join("external");
    let doc = source();
    for (unit, count) in [("mat-tts-v3", 4), ("ruaccent-omograph-big", 11)] {
        let selected = resolve(&doc, &[unit]).unwrap();
        let key = "d".repeat(64);
        let plan = selected.staged_transfer(data, &models, &key).unwrap();
        assert_eq!(plan.pins().len(), count);
        assert_eq!(plan.bytes(), selected.bytes());
        for file in selected.files() {
            let dest = format!("models/runtime/.speech-incoming/{key}/{}", file.root.destination(&file.path));
            let pin = plan.pins().iter().find(|pin| pin.dest_rel == dest).unwrap();
            assert_eq!((pin.sha256, pin.size, pin.url), (file.sha256.as_str(), file.bytes, file.url.as_str()));
        }
        let reuse = &selected.files()[0];
        let sources = [(reuse.root.destination(&reuse.path), models.join(&reuse.path))].into();
        let remaining = selected.staged_missing(data, &models, &key, &sources).unwrap();
        assert_eq!(remaining.pins().len(), count - 1);
        assert_eq!(remaining.bytes(), selected.bytes() - reuse.bytes);
        assert!(remaining.pins().iter().all(|pin| pin.url != reuse.url));
    }
}

#[test]
fn mat3_pack_rejects_other_precisions_missing_prior_and_resnet() {
    for (id, variant) in [("mat-tts-v3", "bf16"), ("mat-tts-v3", "fp32"),
        ("mat-tts-v3-campplus", "resnet34")] {
        let mut doc = source();
        let unit = doc["units"].as_array_mut().unwrap().iter_mut().find(|u| u["unit_id"] == id).unwrap();
        unit["releases"][0]["builds"][0]["variant"] = json!(variant);
        assert!(resolve(&doc, &[id]).is_err());
    }
    let mut doc = source();
    let unit = doc["units"].as_array_mut().unwrap().iter_mut()
        .find(|u| u["unit_id"] == "mat-tts-v3").unwrap();
    unit["releases"][0]["builds"][0]["roles"].as_array_mut().unwrap()
        .retain(|role| role["role"] != "prior");
    assert!(resolve(&doc, &["mat-tts-v3"]).is_err());
}

#[test]
fn mat3_pack_cancel_corruption_lease_and_offline_rollback() {
    use crate::app::{component_sessions::{Action, Request, Sessions}, Downloads};
    use sha2::{Digest, Sha256};

    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let models = root.join("models");
    let id = "mat-tts-v3";
    let mut doc = source();
    let unit = doc["units"].as_array_mut().unwrap().iter_mut()
        .find(|unit| unit["unit_id"] == id).unwrap();
    let releases = unit["releases"].as_array_mut().unwrap();
    let first = releases[0]["release_id"].as_str().unwrap().to_owned();
    let mut next = releases[0].clone();
    next["release_id"] = json!("next");
    next["version"] = json!("next");
    next["order"] = json!(2);
    releases.push(next);
    for file in doc["files"].as_array_mut().unwrap() {
        let name = file["path"].as_str().unwrap().to_owned();
        if !name.starts_with("mat-tts-v3/") { continue; }
        let path = models.join(&name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, name.as_bytes()).unwrap();
        file["bytes"] = json!(name.len());
        file["sha256"] = json!(Sha256::digest(name.as_bytes()).iter()
            .map(|byte| format!("{byte:02x}")).collect::<String>());
    }
    let active = models.join("active.json");
    let settings = br#"{"tts_backend":"cpu","qwen_tts_quant":"Q8_0"}"#;
    fs::write(&active, settings).unwrap();
    let snapshot = Snapshot::fixture(serde_json::from_value(doc).unwrap());
    let sessions = Sessions::open(root);
    sessions.set_fixture(snapshot.clone());
    let downloads = Downloads::open(root);
    let plan = |release: &str, action| sessions.prepare(Request {
        unit_id: id.into(), release_id: release.into(), variant: "int8".into(),
        digest: snapshot.digest(), action, offline: true,
    }).unwrap();
    let consume = || sessions.pin().unwrap().acquire(id).unwrap();
    let initial = plan(&first, Action::Update);
    assert!(initial.execute(&downloads).unwrap().is_none());
    let held = consume();
    drop(plan("next", Action::Update));
    assert_eq!(consume().generation(), initial.generation());
    let update = plan("next", Action::Update);
    let weights = models.join("mat-tts-v3/weights/int8.safetensors");
    let original = fs::read(&weights).unwrap();
    fs::write(&weights, vec![0; original.len()]).unwrap();
    // The broken legacy file is not the only copy: the verified generation
    // contains the exact pinned bytes. Corrupt both to exercise rejection.
    let donor = held.lookup("models/mat-tts-v3/weights/int8.safetensors").unwrap();
    fs::write(&donor, vec![0; original.len()]).unwrap();
    assert!(update.execute(&downloads).is_err());
    fs::write(&donor, &original).unwrap();
    assert_eq!(consume().generation(), initial.generation());
    assert_ne!(initial.generation(), update.generation());
    assert!(update.execute(&downloads).unwrap().is_none());
    assert_eq!(fs::read(&weights).unwrap(), vec![0; original.len()]);
    fs::write(weights, original).unwrap();
    assert_eq!(consume().generation(), initial.generation());
    drop(held);
    assert_eq!(consume().generation(), update.generation());
    assert!(plan(&first, Action::Rollback).execute(&downloads).unwrap().is_none());
    assert_eq!(consume().generation(), initial.generation());
    assert_eq!(fs::read(active).unwrap(), settings.as_slice());
    assert!(downloads.snapshot().unwrap().queue.items.is_empty());
}

#[test]
fn ru2_pack_manifest_matches_staged_pins() {
    let doc = source();
    let selection = resolve(&doc, &["ruaccent2-small", "ruaccent2-medium",
        "ruaccent2-large", "ruaccent2-dictionary"]).unwrap();
    let temp = tempfile::tempdir().unwrap();
    let plan = selection.staged_transfer(temp.path(), &temp.path().join("models"), &"a".repeat(64)).unwrap();
    assert_eq!(plan.pins().len(), 36);
    let manifest = speech_setup::manifest();
    let pins: Vec<_> = manifest.iter().filter(|c| c.id.starts_with("ruaccent2-"))
        .flat_map(|c| c.files.iter()).collect();
    assert_eq!(pins.len(), 36);
    for file in selection.files() {
        let relative = file.path.strip_prefix("ruaccent2/").unwrap();
        assert_eq!(file.url, format!("https://huggingface.co/ruaccent/accentuator-v2/resolve/570b67d7dd5f76feeccaee992aada4b3cd7aac3a/{relative}"));
        let pin = pins.iter().find(|p| p.dest_rel == format!("models/{}", file.path)).unwrap();
        assert_eq!(pin.url, file.url);
        assert_eq!(Some(pin.size), file.marker_bytes());
        assert_eq!(pin.sha256, file.sha256);
    }
}

#[test]
fn ru2_pack_missing_dependency_is_rejected() {
    let mut doc = source();
    let unit = doc["units"].as_array_mut().unwrap().iter_mut()
        .find(|unit| unit["unit_id"] == "ruaccent2-medium").unwrap();
    unit["releases"][0]["builds"][0]["needs"][0]["release_id"] = json!("missing");
    assert!(resolve(&doc, &["ruaccent2-medium"]).is_err());
}

#[test]
fn ru2_pack_offline_integrity_lease_and_rollback() {
    use crate::app::{component_sessions::{Action, Request, Sessions}, Downloads};
    use sha2::{Digest, Sha256};

    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let models = root.join("models");
    let mut doc = source();
    let id = "ruaccent2-small";
    let unit = doc["units"].as_array_mut().unwrap().iter_mut()
        .find(|unit| unit["unit_id"] == id).unwrap();
    let releases = unit["releases"].as_array_mut().unwrap();
    let first = releases[0]["release_id"].as_str().unwrap().to_owned();
    let mut next = releases[0].clone();
    next["release_id"] = json!("next");
    next["version"] = json!("next");
    next["order"] = json!(2);
    releases.push(next);
    for file in doc["files"].as_array_mut().unwrap() {
        let name = file["path"].as_str().unwrap().to_owned();
        if !name.starts_with("ruaccent2/") { continue; }
        let path = models.join(&name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, name.as_bytes()).unwrap();
        file["bytes"] = json!(name.len());
        file["sha256"] = json!(Sha256::digest(name.as_bytes()).iter()
            .map(|byte| format!("{byte:02x}")).collect::<String>());
    }
    let snapshot = Snapshot::fixture(serde_json::from_value(doc).unwrap());
    let sessions = Sessions::open(root);
    sessions.set_fixture(snapshot.clone());
    let downloads = Downloads::open(root);
    let plan = |release: &str, action| sessions.prepare(Request {
        unit_id: id.into(), release_id: release.into(), variant: "small".into(),
        digest: snapshot.digest(), action, offline: true,
    }).unwrap();
    let consume = || sessions.pin().unwrap().acquire(id).unwrap();
    let a = plan(&first, Action::Update);
    let tokenizer = models.join("ruaccent2/homograph_small/tokenizer/tokenizer.json");
    let original = fs::read(&tokenizer).unwrap();
    fs::remove_file(&tokenizer).unwrap();
    assert!(a.execute(&downloads).is_err());
    assert!(sessions.pin().unwrap().acquire(id).is_err());
    fs::write(&tokenizer, vec![0; original.len()]).unwrap();
    assert!(a.execute(&downloads).is_err());
    fs::write(tokenizer, original).unwrap();
    assert!(a.execute(&downloads).unwrap().is_none());
    let held = consume();
    assert_eq!(held.generation(), a.generation());
    let b = plan("next", Action::Update);
    assert_ne!(a.generation(), b.generation());
    assert!(b.execute(&downloads).unwrap().is_none());
    assert_eq!(consume().generation(), a.generation());
    drop(held);
    assert_eq!(consume().generation(), b.generation());
    assert!(plan(&first, Action::Rollback).execute(&downloads).unwrap().is_none());
    assert_eq!(consume().generation(), a.generation());
    assert!(downloads.snapshot().unwrap().queue.items.is_empty());
}

#[test]
fn ru2_pack_tier_closure() {
    let doc = source();
    for (tier, stress) in [("small", "small"), ("medium", "small"), ("large", "big")] {
        let id = format!("ruaccent2-{tier}");
        let selected = resolve(&doc, &[&id]).unwrap();
        assert_eq!(selected.files().len(), 13);
        for file in selected.files() {
            assert!(file.path.starts_with(&format!("ruaccent2/homograph_{tier}/"))
                || file.path.starts_with(&format!("ruaccent2/stress_{stress}/"))
                || file.path == "ruaccent2/stress_patch.json.gz");
        }
        assert_eq!(resolve(&doc, &[&id, "ruaccent2-dictionary"]).unwrap().files().len(), 14);
    }
    assert_eq!(resolve(&doc, &["ruaccent2-small", "ruaccent2-medium",
        "ruaccent2-large", "ruaccent2-dictionary"]).unwrap().files().len(), 36);
}

fn source() -> Value {
    let mut doc: Value = serde_json::from_str(include_str!(
        "../../../../../../distribution/components-src/tts.json"
    )).unwrap();
    doc.as_object_mut().unwrap().remove("bindings");
    doc.as_object_mut().unwrap().remove("extensions");
    doc.as_object_mut().unwrap().remove("proofs");
    doc
}

fn resolve(doc: &Value, ids: &[&str]) -> anyhow::Result<Selection> {
    let catalogue = speech_setup::package_catalogue::parse(&serde_json::to_vec(doc)?)?;
    Snapshot::fixture(catalogue).resolve(
        if cfg!(target_os = "macos") { Build::Metal } else { Build::Cpu },
        &ids.iter().map(|s| s.to_string()).collect::<Vec<_>>(),
        &Default::default(), Default::default(),
    )
}

#[test]
fn voxcpm_q8() {
    let doc = source();
    let check = |doc: Value| -> anyhow::Result<_> {
        Snapshot::fixture(serde_json::from_value(doc)?).voxcpm_model_revision()
    };
    if !voxcpm_runner::SUPPORTED {
        assert!(resolve(&doc, &[MODEL_ID]).is_err());
        return;
    }
    assert_eq!(check(doc.clone()).unwrap(), MODEL_REVISION);
    let selected = resolve(&doc, &[MODEL_ID]).unwrap();
    assert_eq!(selected.files().len(), 1);
    let temp = tempfile::tempdir().unwrap();
    let plan = selected.staged_transfer(temp.path(), &temp.path().join("external"), &"a".repeat(64)).unwrap();
    assert_eq!(plan.pins().len(), 1);
    for (field, value) in [("sha256", json!("f".repeat(64))), ("bytes", json!(2955007488u64)),
        ("url", json!("ssh://example.org/model")), ("url", json!("https://example.org/model")),
        ("marker", Value::Null), ("mirrors", json!(["https://example.org/model"]))] {
        let mut changed = doc.clone();
        let file = changed["files"].as_array_mut().unwrap().iter_mut()
            .find(|file| file["path"] == MODEL.dest_rel.strip_prefix("models/").unwrap()).unwrap();
        file[field] = value;
        assert!(check(changed).is_err(), "{field}");
    }
}

#[test]
fn three_talkers_share_one_codec_per_quant() {
    let doc = source();
    for suffix in ["", "-q8_0"] {
        let selected = resolve(&doc, &[&format!("qwen3-tts{suffix}"),
            &format!("qwen3-tts-customvoice{suffix}"), &format!("qwen3-tts-design{suffix}")]).unwrap();
        assert_eq!(selected.files().len(), 4);
        for role in ["codec", "base", "customvoice", "voicedesign"] {
            assert_eq!(selected.files().iter().filter(|f| f.role == role).count(), 1);
        }
        assert_eq!(selected.choices().iter().filter(|c| c.abi == "7").count(), 2);
        let tmp = tempfile::tempdir().unwrap();
        let transfer = selected.staged_transfer(tmp.path(), &tmp.path().join("models"), &"a".repeat(64)).unwrap();
        assert_eq!(transfer.pins().len(), 4);
    }
}

#[test]
fn incompatible_or_incomplete_catalogue_is_refused() {
    let mut doc = source();
    let index = doc["units"].as_array().unwrap().iter().position(|u| u["unit_id"] == "supertonic3").unwrap();
    let ids = ["supertonic3"];
    assert_eq!(resolve(&doc, &ids).unwrap().files().len(), 17);
    doc["units"][index]["releases"][0]["abi"] = json!("wrong");
    assert!(resolve(&doc, &ids).is_err());
    doc = source();
    doc["units"][index]["releases"][0]["builds"][0]["roles"].as_array_mut().unwrap().pop();
    assert!(resolve(&doc, &ids).is_err());
    doc = source();
    doc["files"][0]["marker"] = json!("other.gguf");
    assert!(resolve(&doc, &["qwen3-tts"]).is_err());
    doc = source();
    doc["units"][0]["releases"][0]["builds"].as_array_mut().unwrap().iter_mut()
        .for_each(|b| b["backend"] = json!("cuda13"));
    assert!(resolve(&doc, &["qwen3-tts"]).is_err());
}

#[test]
fn big_omograph_requires_matching_dictionaries() {
    let mut doc = source();
    let ids = ["ruaccent-omograph-big"];
    assert_eq!(resolve(&doc, &ids).unwrap().files().len(), 11);
    let unit = doc["units"].as_array_mut().unwrap().iter_mut().find(|u| u["unit_id"] == ids[0]).unwrap();
    unit["releases"][0]["builds"][0]["needs"][0]["release_id"] = json!("wrong");
    assert!(resolve(&doc, &ids).is_err());
}

#[cfg(all(target_arch = "x86_64", any(windows, target_os = "linux")))]
#[test]
fn vulkan_module_is_bound_to_its_device_and_platform() {
    let mut doc = source();
    let unit = doc["units"].as_array_mut().unwrap().iter_mut()
        .find(|u| u["unit_id"] == "qwen3-tts-vulkan").unwrap();
    let builds = unit["releases"][0]["builds"].as_array_mut().unwrap();
    if !builds.iter().any(|b| b["variant"] == "vulkan") {
        for build in builds {
            assert_eq!(build["variant"], "bundle-vulkan");
            build["variant"] = json!("vulkan");
            build["needs"] = json!([]);
        }
    }
    let snapshot = Snapshot::fixture(serde_json::from_value(doc).unwrap());
    let resolve_module = |build| snapshot.resolve(build, &["qwen3-tts-vulkan".into()],
        &Default::default(), [("qwen3-tts-vulkan".into(), "vulkan".into())].into());
    let selected = resolve_module(Build::Vulkan).unwrap();
    let [file] = selected.files() else { panic!("expected one Vulkan module") };
    assert_eq!(file.marker_bytes(), Some(if cfg!(windows) { 41_529_856 } else { 42_242_640 }));
    assert_eq!(selected.builds()[0].os, std::env::consts::OS);
    for build in [Build::Cpu, Build::Cuda12, Build::Cuda13, Build::Metal] {
        assert!(resolve_module(build).is_err());
    }
}

#[test]
fn offline_omograph_switch_waits_for_the_consumer_and_rolls_back_without_downloads() {
    use crate::app::{component_sessions::{Action, Request, Sessions}, Downloads};
    use crate::engines::stress;
    use sha2::{Digest, Sha256};

    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let models = root.join("models");
    let mut doc = source();
    let unit_id = "ruaccent-omograph-big";
    let big = doc["units"].as_array_mut().unwrap().iter_mut()
        .find(|unit| unit["unit_id"] == unit_id).unwrap();
    let releases = big["releases"].as_array_mut().unwrap();
    let first = releases[0]["release_id"].as_str().unwrap().to_owned();
    let mut second = releases[0].clone();
    second["release_id"] = json!("next");
    second["version"] = json!("next");
    second["order"] = json!(2);
    releases.push(second);
    for file in doc["files"].as_array_mut().unwrap() {
        let name = file["path"].as_str().unwrap().to_owned();
        if !name.starts_with("ruaccent/") { continue; }
        let path = models.join(&name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, name.as_bytes()).unwrap();
        file["bytes"] = json!(name.len());
        file["sha256"] = json!(Sha256::digest(name.as_bytes()).iter()
            .map(|byte| format!("{byte:02x}")).collect::<String>());
    }
    let active = models.join("active.json");
    let settings = br#"{"qwen_tts_quant":"Q8_0","tts_backend":"cpu"}"#;
    fs::write(&active, settings).unwrap();
    let snapshot = Snapshot::fixture(serde_json::from_value(doc).unwrap());
    let sessions = Sessions::open(root);
    sessions.set_fixture(snapshot.clone());
    let downloads = Downloads::open(root);
    let plan = |release: &str, action| sessions.prepare(Request {
        unit_id: unit_id.into(), release_id: release.into(), variant: "big-poetry".into(),
        digest: snapshot.digest(), action, offline: true,
    }).unwrap();
    let consume = || {
        let job = sessions.pin().unwrap();
        let (weights, lease) = stress::pinned_weights(&job).unwrap().unwrap();
        assert_eq!(stress::omograph_model(&weights), "big_poetry");
        for name in ["ruaccent/dictionary/accents.json.gz", "ruaccent/nn/nn_omograph/big_poetry/tokenizer.json"] {
            assert_eq!(fs::read(weights.join(name)).unwrap(), name.as_bytes());
        }
        lease
    };
    assert!(stress::pinned_weights(&sessions.pin().unwrap()).unwrap().is_none());
    let a = plan(&first, Action::Update);
    assert!(a.execute(&downloads).unwrap().is_none());
    let held = consume();
    assert_eq!(held.generation(), a.generation());
    let b = plan("next", Action::Update);
    assert_ne!(a.generation(), b.generation());
    let tokenizer = models.join("ruaccent/nn/nn_omograph/big_poetry/tokenizer.json");
    let original = fs::read(&tokenizer).unwrap();
    fs::write(&tokenizer, vec![0; original.len()]).unwrap();
    let donor = held.lookup("models/ruaccent/nn/nn_omograph/big_poetry/tokenizer.json").unwrap();
    fs::write(&donor, vec![0; original.len()]).unwrap();
    assert!(b.execute(&downloads).is_err());
    fs::write(&donor, &original).unwrap();
    assert_eq!(consume().generation(), a.generation());
    drop(plan("next", Action::Update));
    assert_eq!(consume().generation(), a.generation());
    assert!(b.execute(&downloads).unwrap().is_none());
    assert_eq!(fs::read(&tokenizer).unwrap(), vec![0; original.len()]);
    fs::write(tokenizer, original).unwrap();
    assert_eq!(consume().generation(), a.generation());
    drop(held);
    assert_eq!(consume().generation(), b.generation());
    assert!(plan(&first, Action::Rollback).execute(&downloads).unwrap().is_none());
    assert_eq!(consume().generation(), a.generation());
    assert_eq!(fs::read(active).unwrap(), settings.as_slice());
    assert!(downloads.snapshot().unwrap().queue.items.is_empty());
}

fn touch(path: &Path) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, b"fixture").unwrap();
}

#[test]
fn unmanaged_layout_requires_every_graph_config_style_and_drama_layer() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let files = resolve(&source(), &["supertonic3"]).unwrap();
    for file in files.files() { touch(&root.join(&file.path)); }
    assert!(supertonic::installed(root));
    for file in files.files().iter().filter(|f| f.role != "license") {
        let path = root.join(&file.path);
        fs::remove_file(&path).unwrap();
        assert!(!supertonic::installed(root));
        touch(&path);
    }
    touch(&models::drama_dll(root));
    let weights = root.join(models::DRAMA_TTS);
    for layer in 0..40 { touch(&weights.join(format!("layer{layer:02}.safetensors"))); }
    assert!(!models::drama_installed(root));
    for name in [".gitattributes", "LICENSE", "NOTICE", "README.md", "codec.safetensors",
        "drama.json", "globals.safetensors", "tokenizer.json", "tower.safetensors"] {
        touch(&weights.join(name));
    }
    assert!(models::drama_installed(root));
    fs::remove_file(weights.join("layer01.safetensors")).unwrap();
    assert!(!models::drama_installed(root));
    for file in [qwen_tts::CODEC, qwen_tts::QUANTS[0].2] { touch(&qwen_tts::dir(root).join(file)); }
    assert!(qwen_tts::installed(root, "Q4_K_M", true, false));
    assert!(!qwen_tts::installed(root, "Q4_K_M", true, true));
    assert!(qwen_tts::verify_codec(&qwen_tts::dir(root).join(qwen_tts::CODEC))
        .unwrap_err().contains("incompatible 12 Hz codec"));
}
