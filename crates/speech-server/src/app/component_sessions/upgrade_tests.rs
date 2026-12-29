use super::*;
use crate::app::Downloads;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::fs;

fn digest(bytes: &[u8]) -> String {
    Sha256::digest(bytes).iter().map(|b| format!("{b:02x}")).collect()
}

fn write(path: &Path, bytes: &[u8]) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, bytes).unwrap();
}

#[cfg(all(windows, target_arch = "x86_64"))]
fn packages() -> Value {
    let source: Value = serde_json::from_slice(include_bytes!("../../../tests/fixtures/components/source-roundtrip.json")).unwrap();
    let mut doc = source["packages"].clone();
    for (id, family, protocol, role, path) in [
        ("audio8", "audio", "audio8", "weights", format!("audio8/{}", speech_engines::audio8::GGUF)),
        ("qwen3-tts-q8_0", "tts", "audiocpp-qwen", "base", "qwen3-tts/qwen-talker-1.7b-base-Q8_0.gguf".into()),
        ("secondary", "analysis", "parakeet-tdt-v3", "weights", "asr/secondary/v1/model.gguf".into()),
    ] {
        let mut unit = doc["units"][1].clone();
        unit["unit_id"] = json!(id);
        unit["family"] = json!(family);
        unit["releases"][0]["protocol"] = json!(protocol);
        unit["releases"][0]["builds"][0]["roles"] = json!([{"role":role,"file_id":id}]);
        doc["units"].as_array_mut().unwrap().push(unit);
        doc["files"].as_array_mut().unwrap().push(json!({"file_id":id,"path":path,"role":role,
            "root":"models","extract":"none","url":format!("https://example.org/{id}")}));
    }
    let mut next = doc["files"][1].clone();
    next["file_id"] = json!("next-asr");
    next["path"] = json!("asr/new-asr/v2/model.gguf");
    next["marker"] = next["path"].clone();
    doc["files"].as_array_mut().unwrap().push(next);
    for file in doc["files"].as_array_mut().unwrap() {
        let id = file["file_id"].as_str().unwrap().to_owned();
        file["bytes"] = json!(id.len());
        file["sha256"] = json!(digest(id.as_bytes()));
        if let Some(members) = file.get_mut("contents").and_then(Value::as_array_mut) {
            for member in members {
                let role = member["role"].as_str().unwrap().to_owned();
                member["bytes"] = json!(role.len());
                member["sha256"] = json!(digest(role.as_bytes()));
            }
        }
    }
    for unit in doc["units"].as_array_mut().unwrap() {
        if unit["unit_id"] == "ffmpeg" {
            let cpu = unit["releases"][0]["builds"][0].clone();
            for backend in ["cuda12","cuda13","vulkan"] {
                let mut build = cpu.clone();
                build["backend"] = json!(backend);
                unit["releases"][0]["builds"].as_array_mut().unwrap().push(build);
            }
        }
        if unit["unit_id"] == "secondary" { continue; }
        // Fixed destinations may only have one pin in a catalogue. ASR has versioned paths.
        let mut next = unit["releases"][0].clone();
        next["release_id"] = json!("v2");
        next["version"] = json!("2.0");
        next["order"] = json!(2);
        if unit["unit_id"] == "new-asr" {
            next["builds"][0]["roles"][0]["file_id"] = json!("next-asr");
        }
        unit["releases"].as_array_mut().unwrap().push(next);
    }
    doc
}

#[cfg(all(windows, target_arch = "x86_64"))]
#[test]
fn installed_and_portable_offline_upgrade_matrix() {
    let doc = packages();
    let snapshot = Snapshot::fixture(serde_json::from_value(doc.clone()).unwrap());
    let mut incompatible = doc.clone();
    for unit in incompatible["units"].as_array_mut().unwrap() {
        unit["releases"][0]["protocol"] = json!("unsupported");
    }
    let unsupported = Snapshot::fixture(serde_json::from_value(incompatible).unwrap());
    for portable in [false, true] {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join(if portable { "Моя студия Portable" } else { "Локальные данные/Speech Studio" });
        let models = if portable { root.join("models") } else { temp.path().join("Общие модели") };
        let mut preserved = Map::new();
        let mut seed = |path: PathBuf, bytes: &[u8]| {
            write(&path, bytes);
            assert!(preserved.insert(path, digest(bytes)).is_none());
        };
        if portable { seed(root.join("portable.flag"), b""); }
        seed(models.join("active.json"), br#"{"asr_backend":"cpu","tts_backend":"cpu","qwen_tts_quant":"Q8_0"}"#);
        seed(models.join("qwen3-tts/qwen-tokenizer-12hz-Q8_0.gguf"), b"legacy-codec");
        seed(models.join("qwen3-tts/ggml-cuda.dll"), b"legacy-module");
        seed(models.join("qwen3-tts/qwen-talker-1.7b-base-Q4_K_M.gguf"), b"inactive");
        seed(root.join("voices/voices.json"), b"user-voices");
        seed(root.join("workspace/Проект/project.json"), b"user-project");
        seed(root.join("imports/voice.wav"), b"user-clip");
        seed(temp.path().join("Внешний каталог/ffmpeg.exe"), b"external");
        seed(root.join("tools/ffmpeg/_ffmpeg.zip.json"), json!({"sha256":digest(b"ffmpeg"),
            "url":"https://example.org/ffmpeg","files":[{"path":"tools/ffmpeg/ffmpeg.exe","size":6},
            {"path":"tools/ffmpeg/ffprobe.exe","size":7}]}).to_string().as_bytes());
        let open = || {
            let owner = Sessions::open_in(&root, models.clone());
            *owner.fixture.lock().unwrap() = Some(snapshot.clone());
            owner
        };
        let downloads = Downloads::open(&root);
        let sessions = open();
        let mut requests = Vec::new();
        for unit in snapshot.units().unwrap() {
            let request = Request { unit_id: unit.unit_id.clone(), release_id: "v1".into(),
                variant: unit.releases[0].builds[0].variant.clone(), action: Action::Install,
                digest: snapshot.digest(), offline: true };
            assert!(unsupported.resolve(acpp_server::asset::Build::Cpu, &[unit.unit_id.clone()],
                &Map::from([(unit.unit_id.clone(), "v1".into())]), Map::new()).is_err());
            let plan = sessions.prepare(request.clone()).unwrap();
            let (last, others) = plan.receipt.files.split_last().unwrap();
            let input = |member: &Member| {
                let path = speech_setup::MoveWriter::generation_source(&root, &models, &member.path).unwrap();
                let bytes = [unit.unit_id.as_str(), "ffmpeg", "ffprobe", "library"].into_iter()
                    .find(|value| digest(value.as_bytes()) == member.sha256).unwrap();
                (path, bytes)
            };
            for member in others {
                let (path, bytes) = input(member);
                seed(path, bytes.as_bytes());
            }
            let (path, bytes) = input(last);
            for corrupt in [false, true] {
                if corrupt { write(&path, &vec![0; bytes.len()]); }
                assert_eq!(plan.execute(&downloads).unwrap_err().to_string(), "offline_missing");
                assert!(!plan.status().unwrap().verified);
            }
            seed(path, bytes.as_bytes());
            assert!(plan.execute(&downloads).unwrap().is_none());
            assert!(plan.status().unwrap().verified);
            assert!(plan.status().unwrap().selected.is_none());
            sessions.prepare(Request { action: Action::Select, ..request.clone() }).unwrap().execute(&downloads).unwrap();
            if unit.family == "runtime" {
                assert!(plan.status().unwrap().restart_required);
                sessions.drain(false).unwrap();
                assert!(plan.status().unwrap().selected.is_none());
                sessions.drain(true).unwrap();
            }
            requests.push(request);
        }
        assert_eq!(requests.len(), 7);
        seed(models.join("asr/new-asr/v2/model.gguf"), b"next-asr");
        assert_eq!(preserved.values().collect::<Set<_>>().len(), preserved.len());
        drop(sessions);
        for request in &requests {
            let sessions = open();
            let id = &request.unit_id;
            let old = sessions.prepare(request.clone()).unwrap();
            assert!(old.execute(&downloads).unwrap().is_none());
            let lease = sessions.pin().unwrap().acquire(id).unwrap();
            assert_eq!(lease.generation(), old.receipt.key);
            if id == "secondary" { continue; }
            sessions.prepare(Request { action: Action::Hold, ..request.clone() }).unwrap().execute(&downloads).unwrap();
            assert!(sessions.diagnostics()["generations"].as_array().unwrap().iter()
                .any(|row| row["unit"] == *id && row["held"] == true));
            sessions.prepare(Request { action: Action::Unhold, ..request.clone() }).unwrap().execute(&downloads).unwrap();
            let next = sessions.prepare(Request { action: Action::Update, release_id:"v2".into(), ..request.clone() }).unwrap();
            assert!(next.execute(&downloads).unwrap().is_none());
            assert_eq!(next.status().unwrap().pending.as_ref(), Some(&next.receipt.key));
            assert!(sessions.removal(std::slice::from_ref(id)).is_err());
            let summary = sessions.diagnostics();
            let rows = summary["generations"].as_array().unwrap();
            assert!(rows.iter().any(|r| r["unit"] == *id && r["running"] == true && r["selected"] == true
                && r["busy"] == true && r["release"] == "v1" && r["variant"] == request.variant));
            lease.confirm(lease.generation(), true).unwrap();
            drop(lease);
            if next.receipt.restart {
                assert!(next.status().unwrap().restart_required);
                assert!(sessions.diagnostics()["generations"].as_array().unwrap().iter()
                    .any(|row| row["unit"] == *id && row["restartRequired"] == true && row["action"] == "restart"));
                sessions.drain(true).unwrap();
            }
            assert_eq!(next.status().unwrap().selected.as_ref(), Some(&next.receipt.key));
            assert!(old.status().unwrap().verified);
            let rollback = sessions.prepare(Request { action: Action::Rollback, ..request.clone() }).unwrap();
            assert!(rollback.execute(&downloads).unwrap().is_none());
            sessions.drain(true).unwrap();
            assert_eq!(open().pin().unwrap().acquire(id).unwrap().generation(), old.receipt.key);
            assert!(next.status().unwrap().verified);
            assert!(downloads.snapshot().unwrap().queue.items.is_empty());
            for (path, before) in &preserved {
                assert_eq!(&digest(&fs::read(path).unwrap()), before);
            }
        }
        let sessions = open();
        let plan = sessions.prepare(requests[0].clone()).unwrap();
        let receipt = root.join(BASE).join(&plan.receipt.key).join("receipt.json");
        write(&receipt, b"SENTINEL C:/Users/private https://token");
        assert!(sessions.pin().unwrap().acquire(&requests[0].unit_id).is_err());
        assert_eq!(sessions.diagnostics()["reason"], "invalid_record");
        write(&root.join(BASE).join("index.json"), b"SENTINEL");
        assert_eq!(open().diagnostics(), json!({"reason":"invalid_record","stage":"receipt","action":"verify_installation"}));
    }
}

#[test]
fn replay_real_publication_journal_before_between_and_after_replacements() {
    for phase in ["Staging", "Applying", "Committed"] {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let models = root.join("models");
        let base = root.join(BASE);
        let journal = root.join(".speech-txn/journal.json");
        let index = base.join("index.json");
        let receipt = base.join("test/receipt.json");
        let old_receipt = root.join("saved-receipt");
        let old_index = root.join("saved-index");
        write(&index, b"old-index");
        write(&receipt, b"old-receipt");
        let mut captured = None;
        speech_setup::MoveWriter::publish_generation(root, &models, Some(b"old-index"), b"new-index",
            &[], &[(PathBuf::from("test/receipt.json"), b"new-receipt".to_vec())], || {
                let record: Value = serde_json::from_slice(&fs::read(&journal)?).unwrap();
                assert_eq!(record["phase"], "Applying");
                let work = fs::read_dir(models.join(".speech-txn"))?.map(|e| e.unwrap().path())
                    .find(|p| p.is_dir()).unwrap();
                // Recovery checks the original timestamps as well as the hashes.
                fs::rename(work.join("old-0"), &old_receipt)?;
                fs::rename(work.join("old-1"), &old_index)?;
                captured = Some((record, work));
                Ok(())
            }).unwrap();
        let (mut record, work) = captured.unwrap();
        fs::create_dir_all(&work).unwrap();
        record["phase"] = json!(phase);
        if phase == "Staging" {
            record["changes"] = json!([]);
            fs::rename(&old_receipt, &receipt).unwrap();
            write(&work.join("stage/partial"), b"partial");
        } else {
            fs::rename(&old_receipt, work.join("old-0")).unwrap();
        }
        if phase == "Committed" {
            fs::rename(&old_index, work.join("old-1")).unwrap();
        } else {
            fs::rename(&index, work.join("new-1")).unwrap();
            fs::rename(&old_index, &index).unwrap();
        }
        write(&journal, &serde_json::to_vec(&record).unwrap());
        for _ in 0..2 {
            speech_setup::recover_installation(root, &models).unwrap();
            let expected = if phase == "Committed" { "new" } else { "old" };
            assert_eq!(fs::read_to_string(&index).unwrap(), format!("{expected}-index"));
            assert_eq!(fs::read_to_string(&receipt).unwrap(), format!("{expected}-receipt"));
            assert!(!journal.exists() && !work.exists());
        }
    }
}
