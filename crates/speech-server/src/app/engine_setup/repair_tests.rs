use super::*;
use setup::{Extract, FileSpec};
use std::fs;

const HASH: &str = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
const CODEC: &str = "models/qwen3-tts/qwen-tokenizer-12hz-Q8_0.gguf";

pub(in crate::app) fn tiny(id: &'static str, dest_rel: &'static str) -> Component {
    Component {
        id, name: id.into(), purpose: String::new(), delivery: Delivery::Download, requirement: Requirement::Optional,
        files: vec![FileSpec { dest_rel, url: "fixture", sha256: HASH, size: 3, extract: Extract::None }].leak(),
        size: 3, markers: &[], external_url: None,
    }
}

#[test]
fn mat_transfer_requires_current_library_consent_even_without_activation() {
    let root = tempfile::tempdir().unwrap();
    let data = root.path();
    let models = data.join("library");
    fs::create_dir_all(models.join("mat-tts-v3")).unwrap();
    models::set_selection(&data.join("models"), "mat3_openrail", "1").unwrap();
    let active = models.join("active.json");
    let prepare = || repair::Prepared::from_components(data, &models,
        vec![tiny("mat-tts-v3", "models/mat-tts-v3/test")], &["mat-tts-v3".into()], false);
    assert_eq!(prepare().err().unwrap().code, "requirement_blocked");
    for invalid in [json!(true), json!(1), json!("0"), Value::Null] {
        fs::write(&active, json!({"mat3_openrail":invalid}).to_string()).unwrap();
        assert_eq!(prepare().err().unwrap().code, "requirement_blocked");
    }
    models::set_selection(&models, "mat3_openrail", "1").unwrap();
    let prepared = prepare().unwrap();
    prepared.check_admission().unwrap();
    let part = models.join("mat-tts-v3/test.part");
    fs::write(&part, b"abc").unwrap();
    models::set_selection(&models, "mat3_openrail", "0").unwrap();
    assert_eq!(prepared.run(&|| false, &|_| panic!("unexpected transfer")).unwrap_err().code, "requirement_blocked");
    assert_eq!(fs::read(&part).unwrap(), b"abc");
    fs::write(&active, "broken").unwrap();
    assert_eq!(prepared.check_admission().unwrap_err().code, "selection_invalid");
    fs::write(&active, "{}").unwrap();
    repair::Prepared::full(data, &models, &["mat-tts-v3-campplus".into()], true).unwrap().check_admission().unwrap();
    models::set_selection(&models, "mat3_openrail", "1").unwrap();
    prepared.run(&|| false, &|_| {}).unwrap();
    assert_eq!(fs::read(models.join("mat-tts-v3/test")).unwrap(), b"abc");
}

#[test]
fn retained_device_module_cannot_change_under_the_same_native_library() {
    use crate::engines::{qwen_tts, ready_binding_fixture};
    let root = tempfile::tempdir().unwrap();
    let mut plan = ready_binding_fixture(root.path(), "qwen-custom:Q4_K_M", "cpu");
    let loaded = std::sync::OnceLock::new();
    qwen_tts::check_library(&loaded, &plan).unwrap();
    let rel = "models/qwen3-tts/ggml-vulkan.dll";
    let mut module = plan.parts[0].clone();
    module.role = "module";
    module.dest_rel = Some(rel);
    plan.parts.push(module);
    for (name, first) in [("original", true), ("replacement", false)] {
        let path = root.path().join(name);
        fs::write(&path, b"dll").unwrap();
        let id = speech_setup::opened_identity(&fs::File::open(path).unwrap()).unwrap();
        plan.verified.push((rel.into(), id));
        let result = qwen_tts::check_library(&loaded, &plan);
        if first {
            result.unwrap();
        } else {
            assert!(result.unwrap_err().contains("restart"));
        }
        plan.verified.pop();
    }
}

#[test]
fn malformed_quant_cannot_admit_a_default_download_over_a_local_talker() {
    use crate::engines::qwen_tts::QUANTS;
    let root = tempfile::tempdir().unwrap();
    let data = root.path();
    let models = data.join("models");
    let dir = models.join("qwen3-tts");
    fs::create_dir_all(&dir).unwrap();
    let local = dir.join(QUANTS[1].2);
    fs::write(&local, b"abc").unwrap();
    let active = models.join("active.json");
    for invalid in [json!("Q8_0?"), json!(42), Value::Null] {
        let saved = json!({"tts_backend":"cpu","local_backend":"cpu","qwen_tts_quant":invalid}).to_string();
        fs::write(&active, &saved).unwrap();
        let keys = [format!("qwen-base:{}", models::qwen_quant(&models))];
        assert!(SynthesisPlan::targets(data, &models, &keys).is_err());
        let admission = repair::Prepared::requirements(data, &models, &keys)
            .and_then(|plan| plan.check_admission());
        assert_eq!(admission.unwrap_err().code, "requirement_changed");
        assert_eq!(fs::read_to_string(&active).unwrap(), saved);
        assert_eq!(fs::read(&local).unwrap(), b"abc");
    }
    models::set_selection(&models, "qwen_tts_quant", QUANTS[1].0).unwrap();
    let keys = [format!("qwen-base:{}", models::qwen_quant(&models))];
    let plan = repair::Prepared::requirements(data, &models, &keys).unwrap();
    plan.check_admission().unwrap();
    assert!(plan.transfer.pins().iter().any(|pin| data.join(pin.dest_rel) == local));
}

#[test]
fn selection_errors_and_concurrent_changes_abort_before_publication() {
    let root = tempfile::tempdir().unwrap();
    let data = root.path();
    let models = data.join("library");
    fs::create_dir_all(models.join("test")).unwrap();
    let active = models.join("active.json");
    let prepare = || repair::Prepared::from_components(data, &models,
        vec![tiny("qwen3-tts-q8_0", "models/test/base")], &["qwen3-tts-q8_0".into()], true);
    fs::write(models.join("test/base.part"), b"abc").unwrap();
    for new in ["broken", "[]", r#"{"qwen_tts_quant":"Q4_K_M"}"#] {
        fs::write(&active, "{}").unwrap();
        let prepared = prepare().unwrap();
        fs::write(&active, new).unwrap();
        assert!(prepared.run(&|| false, &|_| {}).is_err());
        assert!(!models.join("test/base").exists());
        assert_eq!(fs::read_to_string(&active).unwrap(), new);
    }
    let prepared = prepare().unwrap();
    fs::write(&active, r#"{"qwen_tts_quant":"Q4_K_M","extra":1}"#).unwrap();
    assert_eq!(prepared.run(&|| true, &|_| {}).unwrap_err().code, setup::CANCELLED);
    assert_eq!(models::qwen_quant(&models), "Q4_K_M");
    prepared.run(&|| false, &|_| {}).unwrap();
    assert_eq!(models::qwen_quant(&models), "Q8_0");
    assert_eq!(models::load_selection(&models)["extra"], 1);
}

#[test]
fn all_modes_repair_one_codec_from_the_captured_pins() {
    let root = tempfile::tempdir().unwrap();
    let data = root.path();
    let models = data.join("models");
    fs::create_dir_all(models.join("qwen3-tts")).unwrap();
    let active = models.join("active.json");
    let original = r#"{"tts_backend":"cpu","local_backend":"cpu","qwen_tts_quant":"Q8_0"}"#;
    fs::write(&active, original).unwrap();
    let server = crate::engines::acpp::component(crate::engines::qwen_tts::build(&models).unwrap());
    let mut all = vec![tiny(server, "models/server.bin")];
    fs::write(models.join("server.bin"), b"abc").unwrap();
    for mut c in manifest().into_iter().filter(|c| matches!(c.id, "qwen3-tts" | "qwen3-tts-q8_0" |
        "qwen3-tts-design" | "qwen3-tts-design-q8_0" | "qwen3-tts-ru-stress" | "supertonic3")) {
        let mut pins = c.files.to_vec();
        for pin in &mut pins {
            pin.size = 3;
            pin.sha256 = HASH;
            let path = data.join(pin.dest_rel);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, b"abc").unwrap();
        }
        c.markers = &[];
        c.files = pins.leak();
        all.push(c);
    }
    let mut engine = tiny("qwen3-tts-engine", CODEC);
    let archive = "models/qwen3-tts/_test.zip";
    let member = "models/qwen3-tts/test.dll";
    engine.files = vec![engine.files[0].clone(), FileSpec {
        dest_rel: archive, url: "fixture", sha256: HASH, size: 3, extract: Extract::Flat,
    }].leak();
    fs::write(data.join(member), b"abc").unwrap();
    fs::write(data.join(format!("{archive}.json")), json!({
        "archive":archive, "url":"fixture", "sha256":HASH, "files":[{"path":member,"size":3}], "digests":{(member):HASH}
    }).to_string()).unwrap();
    all.push(engine);
    let keys: Vec<_> = ["Q4_K_M", "Q8_0"].iter().flat_map(|quant| {
        ["base", "base-ru", "custom", "design"].map(|mode| format!("qwen-{mode}:{quant}"))
    }).collect();
    let snapshot = || {
        let statuses: Vec<_> = all.iter().map(|c| setup::status_at(data, &models, c)).collect();
        requirements::plans(data, &models, &all, &statuses)
    };
    let rows = snapshot();
    assert_eq!(rows.len(), 9);
    for row in &rows[..8] {
        assert_eq!(row.download_bytes, 3, "{}", row.key);
        assert_eq!(row.parts.iter().filter(|p| p.missing).map(|p| p.role).collect::<Vec<_>>(), ["codec"]);
    }
    assert_eq!(rows[8].state, requirements::State::Ready);
    let plan = repair::Prepared::from_modes(data, &models, all.clone(), &keys).unwrap();
    assert_eq!(plan.transfer.pins().iter().filter(|f| f.dest_rel == CODEC).count(), 1);
    fs::write(data.join(format!("{CODEC}.part")), b"abc").unwrap();
    plan.transfer.check_space().unwrap();
    plan.run(&|| false, &|_| {}).unwrap();
    assert!(snapshot().iter().all(|p| p.state == requirements::State::Ready));
    let preview = || repair::ready_plans(data, &models, &["qwen-base:Q8_0".into()], all.clone());
    preview().unwrap();
    for path in [CODEC, rows[4].parts.iter().find(|p| p.role == "talker").unwrap().dest_rel.unwrap()] {
        fs::write(data.join(path), b"bad").unwrap();
        let damaged = snapshot();
        assert_eq!(damaged[4].state, requirements::State::Missing);
        assert_eq!(damaged[4].download_bytes, 3);
        assert_eq!(damaged[4].parts.iter().find(|p| p.missing).unwrap().dest_rel, Some(path));
        assert_eq!(damaged[8].state, requirements::State::Ready);
        assert_eq!(preview().unwrap_err().0, "model_missing");
        assert_eq!(fs::read(data.join(path)).unwrap(), b"bad");
        assert!(!data.join(format!("{path}.part")).exists());
        fs::write(data.join(path), b"abc").unwrap();
        assert_eq!(snapshot()[4].state, requirements::State::Ready);
    }
    preview().unwrap();
    {
        let _writer = speech_setup::try_claim_storage(data, &models).unwrap();
        for key in ["qwen-base:Q8_0", "qwen-design:Q8_0", "supertonic"] {
            let ready = repair::Prepared::from_modes(data, &models, all.clone(), &[key.into()]).unwrap();
            ready.ensure_modes(&|| false, &|_| panic!("unexpected transfer")).unwrap();
            assert_eq!(ready.ensure_modes(&|| true, &|_| {}).unwrap_err().code, setup::CANCELLED);
        }
    }
    repair::Prepared::from_modes(data, &models, all.clone(), &keys).unwrap().run(&|| false, &|_| {}).unwrap();
    assert_eq!(fs::read_to_string(&active).unwrap(), original);
    let intact = repair::Prepared::from_modes(data, &models, all.clone(), &["qwen-base:Q8_0".into()]).unwrap();
    intact.transfer.check_space().unwrap();
    models::set_selection(&models, "qwen_tts_quant", "Q4_K_M").unwrap();
    assert_eq!(intact.check_admission().unwrap_err().code, "requirement_changed");
    assert_eq!(intact.run(&|| false, &|_| panic!("obsolete transfer")).unwrap_err().code, "requirement_changed");
    fs::write(&active, original).unwrap();
    intact.check_admission().unwrap();
    let mut external = rows[4].clone();
    let executable = root.path().join("external-server");
    fs::write(&executable, b"abc").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&executable, fs::Permissions::from_mode(0o755)).unwrap();
    }
    external.external_server = Some(executable.clone());
    external.capture_files(&intact.transfer).unwrap();
    external.check_files(data, &models).unwrap();
    let replacement = root.path().join("replacement");
    fs::write(&replacement, b"xyz").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&replacement, fs::Permissions::from_mode(0o755)).unwrap();
    }
    fs::remove_file(&executable).unwrap();
    assert_eq!(external.check_files(data, &models).unwrap_err().code, "requirement_blocked");
    fs::rename(replacement, executable).unwrap();
    assert_eq!(external.check_files(data, &models).unwrap_err().code, "requirement_changed");
    assert_eq!(external.capture_files(&intact.transfer).unwrap_err().code, "requirement_changed");
    assert!(!serde_json::to_string(&external).unwrap().contains("external-server"));
    fs::write(data.join(CODEC), b"bad").unwrap();
    assert!(!intact.transfer.intact(&|| false).unwrap());
    fs::write(data.join(format!("{CODEC}.part")), b"abc").unwrap();
    intact.ensure_modes(&|| false, &|_| {}).unwrap();
    assert_eq!(fs::read(data.join(CODEC)).unwrap(), b"abc");
    let stress = rows[1].parts.iter().find(|p| p.role == "stress").unwrap().dest_rel.unwrap();
    fs::remove_file(data.join(stress)).unwrap();
    fs::remove_file(data.join(member)).unwrap();
    let after = snapshot();
    assert_eq!(after[4].state, requirements::State::Ready);
    assert_eq!(after[5].download_bytes, 3);
    assert_eq!(after[6].download_bytes, 3);
    let base = repair::Prepared::from_modes(data, &models, all.clone(), &["qwen-base:Q8_0".into()]).unwrap();
    fs::write(&active, r#"{"tts_backend":"cpu","local_backend":"vulkan","qwen_tts_quant":"Q8_0"}"#).unwrap();
    base.run(&|| false, &|_| {}).unwrap();
    assert_eq!(models::load_selection(&models)["local_backend"], "vulkan");
    fs::write(&active, r#"{"tts_backend":"cpu","qwen_tts_quant":"Q4_K_M"}"#).unwrap();
    assert_eq!(base.run(&|| false, &|_| {}).unwrap_err().code, "requirement_changed");
}
