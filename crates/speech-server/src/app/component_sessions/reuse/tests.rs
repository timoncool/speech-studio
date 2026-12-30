use super::*;
use crate::app::{downloads::DownloadStatus, Downloads};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

fn sha(data: &[u8]) -> String {
    Sha256::digest(data).iter().map(|b| format!("{b:02x}")).collect()
}

fn write(path: &Path, data: &[u8]) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, data).unwrap();
}

fn prepare(sessions: &Arc<Sessions>, id: &str, variant: &str, offline: bool) -> Plan {
    let catalogue = sessions.catalogue();
    let unit = catalogue.units().unwrap().iter().find(|u| u.unit_id == id).unwrap();
    sessions.prepare(Request {
        unit_id: id.into(), release_id: unit.releases[0].release_id.clone(), variant: variant.into(),
        digest: catalogue.digest(), action: Action::Update, offline,
    }).unwrap()
}

fn qwen(root: &Path) -> Arc<Sessions> {
    let doc: Value = serde_json::from_str(include_str!(
        "../../../../../../distribution/components-src/tts.json")).unwrap();
    let mut files = doc["files"].as_array().unwrap().clone();
    files.retain(|f| matches!(f["file_id"].as_str(), Some("qwen3-tts-codec-codec" | "qwen3-tts-base" | "qwen3-tts-design-voicedesign")));
    for file in &mut files {
        let data = file["role"].as_str().unwrap().to_owned();
        file["bytes"] = json!(data.len());
        file["sha256"] = json!(sha(data.as_bytes()));
    }
    let mut units = doc["units"].as_array().unwrap().clone();
    units.retain(|u| matches!(u["unit_id"].as_str(), Some("qwen3-tts-codec" | "qwen3-tts" | "qwen3-tts-design")));
    let snapshot = Snapshot::fixture(serde_json::from_value(json!({"format":1, "files":files, "units":units})).unwrap());
    let sessions = model_storage::sessions(root);
    sessions.set_fixture(snapshot);
    sessions
}

fn install_base(sessions: &Arc<Sessions>, downloads: &Downloads) -> PathBuf {
    let base = prepare(sessions, "qwen3-tts", "q4_k_m", true);
    let media = tempfile::tempdir().unwrap();
    for pin in base.selection.files() {
        write(&media.path().join(pin.root.destination(&pin.path)), pin.role.as_bytes());
    }
    base.import_from_dir(media.path()).unwrap();
    assert!(downloads.snapshot().unwrap().queue.items.is_empty());
    let codec = base.selection.files().iter().find(|p| p.role == "codec").unwrap();
    base.receipt.lookup(&sessions.root, &codec.root.destination(&codec.path)).unwrap()
}

#[test]
fn one_verified_codec_serves_two_talkers_and_publication_rechecks_the_copy() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let sessions = qwen(root);
    let downloads = Downloads::open(root);
    let codec = install_base(&sessions, &downloads);
    let next = prepare(&sessions, "qwen3-tts-design", "q4_k_m", true);
    let talker = next.selection.files().iter().find(|p| p.role != "codec").unwrap();
    let common = next.selection.files().iter().find(|p| p.role == "codec").unwrap();
    assert_eq!(next.local_bytes().unwrap(), common.bytes);
    let missing = next.transfer().unwrap();
    assert_eq!(missing.pins().len(), 1);
    assert_eq!(missing.bytes(), talker.bytes);
    assert_eq!(missing.pins()[0].sha256, talker.sha256);
    assert_eq!(next.execute(&downloads).unwrap_err().to_string(), "offline_missing");
    write(&root.join(talker.root.destination(&talker.path)), talker.role.as_bytes());
    let sources = next.reusable().unwrap();
    assert_eq!(sources[&common.root.destination(&common.path)], codec);
    assert_eq!(next.local_bytes().unwrap(), next.selection.bytes());
    write(&codec, b"other");
    assert!(next.install_sources("", None, &sources).is_err());
    assert!(!next.status().unwrap().verified);
    assert!(next.status().unwrap().selected.is_none());
    write(&codec, b"codec");
    assert!(next.execute(&downloads).unwrap().is_none());
    assert_eq!(next.status().unwrap().selected.as_deref(), Some(next.generation()));
    assert!(downloads.snapshot().unwrap().queue.items.is_empty());
    let selected = sessions.pin().unwrap().acquire("qwen3-tts-design").unwrap();
    let copy = selected.lookup(&common.root.destination(&common.path)).unwrap();
    assert_ne!(copy, codec);
    assert_eq!(fs::read(copy).unwrap(), b"codec");
}

#[test]
fn queue_rechecks_the_missing_pin_set_on_resume_and_preserves_cancel() {
    for action in ["pause", "cancel"] {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let sessions = qwen(root);
        let downloads = Downloads::open(root);
        let codec = install_base(&sessions, &downloads);
        let plan = prepare(&sessions, "qwen3-tts-design", "q4_k_m", false);
        let (job, run) = downloads.enqueue_generation_held(&plan, None).unwrap();
        assert_eq!(job.ids, ["qwen3-tts-design"]);
        downloads.control(&job.id, job.attempt, action).unwrap();
        run();
        let reopened = Downloads::open(root);
        let stopped = reopened.active().unwrap();
        if action == "pause" {
            assert_eq!(stopped.status, DownloadStatus::Paused);
            write(&codec, b"other");
            assert_eq!(plan.transfer().unwrap().pins().len(), 2);
            let result = reopened.enqueue_generation_held(&plan, Some(&stopped));
            assert_eq!(result.err().unwrap().code, "requirement_changed");
            assert_eq!(reopened.active().unwrap().status, DownloadStatus::Paused);
            write(&codec, b"codec");
            let (retry, run_retry) = reopened.enqueue_generation_held(&plan, Some(&stopped)).unwrap();
            assert_eq!(retry.ids, job.ids);
            assert_eq!(retry.attempt, job.attempt + 1);
            reopened.control(&retry.id, retry.attempt, "cancel").unwrap();
            run_retry();
        }
        assert_eq!(reopened.active().unwrap().status, DownloadStatus::Cancelled);
        assert!(!plan.status().unwrap().verified);
        assert!(sessions.pin().unwrap().acquire("qwen3-tts").is_ok());
    }
}

#[test]
fn nested_link_is_not_a_source_even_when_its_bytes_match() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let sessions = qwen(root);
    let plan = prepare(&sessions, "qwen3-tts", "q4_k_m", true);
    let real = root.join("outside");
    let link = root.join("models/qwen3-tts");
    fs::create_dir_all(link.parent().unwrap()).unwrap();
    for pin in plan.selection.files() {
        write(&real.join(Path::new(&pin.path).file_name().unwrap()), pin.role.as_bytes());
    }
    crate::model_storage::make_link(&real, &link).unwrap();
    assert!(plan.reusable().is_err());
    assert!(plan.local_bytes().is_err());
    assert!(plan.transfer().is_err());
    assert!(!plan.status().unwrap().verified);
}

#[cfg(all(windows, target_arch = "x86_64"))]
#[test]
fn archive_is_one_transport_pin_and_never_combines_partial_donors() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let sessions = Sessions::open(root);
    let downloads = Downloads::open(root);
    let fixture: Value = serde_json::from_str(include_str!(
        "../../../../tests/fixtures/components/source-roundtrip.json")).unwrap();
    let mut doc = fixture["packages"].clone();
    doc["units"][1]["releases"][0]["builds"][0]["needs"] =
        json!([{"unit_id":"ffmpeg","release_id":"v1","abi":"cli"}]);
    for member in doc["files"][0]["contents"].as_array_mut().unwrap() {
        let word = member["role"].as_str().unwrap().to_owned();
        member["bytes"] = json!(word.len());
        member["sha256"] = json!(sha(word.as_bytes()));
    }
    doc["files"][1]["bytes"] = json!(3);
    doc["files"][1]["sha256"] = json!(sha(b"asr"));
    // Force both plans through the CPU transport regardless of the host GPU.
    let mut old = doc["units"][1].clone();
    old["unit_id"] = json!("old-asr");
    old["releases"][0]["builds"][0]["roles"][0]["file_id"] = json!("old-asr");
    let mut weights = doc["files"][1].clone();
    weights["file_id"] = json!("old-asr");
    weights["path"] = json!("asr/old-asr/v1/model.gguf");
    weights["marker"] = weights["path"].clone();
    weights["sha256"] = json!(sha(b"old"));
    doc["units"].as_array_mut().unwrap().push(old);
    doc["files"].as_array_mut().unwrap().push(weights);
    sessions.set_fixture(Snapshot::fixture(serde_json::from_value(doc).unwrap()));
    let plan = prepare(&sessions, "new-asr", "q8_0", true);
    let archive = plan.selection.files().iter().find(|p| p.file_id == "ffmpeg").unwrap();
    let direct = plan.selection.files().iter().find(|p| p.file_id == "new-asr").unwrap();
    let [a, b] = archive.contents.as_slice() else { panic!() };
    let name = |m| archive.root.destination(&archive.member_path(m));
    let first = root.join(name(a));
    let last = root.join(name(b));
    write(&first, a.role.as_bytes());
    let partial = Map::from([(name(a), first.clone())]);
    let missing = plan.selection.staged_missing(root, &sessions.models, plan.generation(), &partial).unwrap();
    assert_eq!(missing.pins().len(), 2);
    assert_eq!(missing.bytes(), archive.bytes + direct.bytes);
    assert_eq!(plan.local_bytes().unwrap(), 0);
    write(&last, b.role.as_bytes());
    write(&root.join("models/asr/old-asr/v1/model.gguf"), b"old");
    let donor = prepare(&sessions, "old-asr", "q8_0", true);
    donor.execute(&downloads).unwrap();
    write(&first, &vec![0; a.bytes as usize]);
    assert_eq!(plan.local_bytes().unwrap(), archive.bytes);
    let missing = plan.transfer().unwrap();
    assert_eq!(missing.pins().len(), 1);
    assert_eq!(missing.bytes(), direct.bytes);
    let second = donor.receipt.lookup(root, &name(b)).unwrap();
    write(&second, &vec![0; b.bytes as usize]);
    assert_eq!(plan.local_bytes().unwrap(), 0);
    assert!(plan.reusable().unwrap().is_empty());
    assert_eq!(plan.transfer().unwrap().pins().len(), 2);
    write(&root.join(direct.root.destination(&direct.path)), b"asr");
    let remaining = plan.transfer().unwrap();
    assert_eq!(remaining.pins().len(), 1);
    assert_eq!(remaining.bytes(), archive.bytes);
    assert_eq!(remaining.pins()[0].extract, speech_setup::Extract::Pick);
    assert_eq!(plan.execute(&downloads).unwrap_err().to_string(), "offline_missing");
    write(&second, b.role.as_bytes());
    assert!(plan.execute(&downloads).unwrap().is_none());
    assert!(plan.status().unwrap().verified);
    assert!(downloads.snapshot().unwrap().queue.items.is_empty());
}

#[cfg(all(target_arch = "x86_64", any(windows, target_os = "linux")))]
#[test]
fn qwen_native_stages_only_the_device_module_after_the_complete_cpu_archive() {
    use acpp_server::asset::Build;
    let doc: Value = serde_json::from_str(include_str!(
        "../../../../../../distribution/components-src/tts.json")).unwrap();
    let catalogue = json!({"format":1, "files":doc["files"], "units":doc["units"]});
    let snapshot = Snapshot::fixture(speech_setup::package_catalogue::parse(
        &serde_json::to_vec(&catalogue).unwrap()).unwrap());
    let resolve = |backend, id: &str, variant: &str| snapshot.resolve(backend, &[id.to_owned()],
        &Map::new(), Map::from([(id.to_owned(), variant.to_owned())])).unwrap();
    let cpu = resolve(Build::Cpu, "qwen3-tts-engine", "bundle-cpu");
    let gpu = resolve(Build::Vulkan, "qwen3-tts-vulkan", "bundle-vulkan");
    let [archive] = cpu.files() else { panic!() };
    assert!(gpu.files().contains(archive));
    let module = gpu.files().iter().find(|p| p.role == "module").unwrap();
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let mut sources = Map::new();
    for member in &archive.contents {
        let path = archive.root.destination(&archive.member_path(member));
        sources.insert(path.clone(), root.join(path));
    }
    let stage = |sources: &Map<String, PathBuf>| gpu.staged_missing(root, &root.join("models"), &"e".repeat(64), sources).unwrap();
    let missing = stage(&sources);
    assert_eq!(missing.pins().len(), 1);
    assert_eq!(missing.pins()[0].sha256, module.sha256);
    assert_eq!(missing.bytes(), module.bytes);
    sources.pop_last().unwrap();
    let partial = stage(&sources);
    assert_eq!(partial.pins().len(), 2);
    assert_eq!(partial.bytes(), archive.bytes + module.bytes);
}
