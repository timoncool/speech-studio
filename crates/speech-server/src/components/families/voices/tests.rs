use super::*;
use crate::components::packages::{Selection, Snapshot};
use crate::voices::record::{pack_files, publish_official_pack, OFFICIAL_UNIT};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{collections::BTreeMap, fs};

fn digest(bytes: &[u8]) -> String {
    Sha256::digest(bytes).iter().map(|b| format!("{b:02x}")).collect()
}

fn packages() -> Value {
    let doc: Value = serde_json::from_slice(include_bytes!(
        "../../../../tests/fixtures/components/source-roundtrip.json"
    )).unwrap();
    doc["packages"].clone()
}

fn resolve(doc: Value) -> anyhow::Result<Selection> {
    let snapshot = Snapshot::fixture(serde_json::from_value(doc)?);
    snapshot.resolve(Build::Cpu, &[OFFICIAL_UNIT.into()], &BTreeMap::new(), BTreeMap::new())
}

#[test]
fn production_registry_accepts_only_the_official_data_layout() {
    let doc = packages();
    let plan = resolve(doc.clone()).unwrap();
    assert_eq!(plan.choices().len(), 1);
    assert_eq!(plan.files().len(), 1);
    let file = &plan.files()[0];
    assert_eq!(file.root.destination(&file.path), "models/voices/voices.json");
    assert_eq!(file.marker_bytes(), Some(file.bytes));
    assert!(plan.builds()[0].needs.is_empty());
    let index = doc["units"].as_array().unwrap().iter().position(|u| u["unit_id"] == OFFICIAL_UNIT).unwrap();
    let file = doc["files"].as_array().unwrap().iter().position(|f| f["file_id"] == OFFICIAL_UNIT).unwrap();
    for change in ["abi", "backend", "needs", "marker", "contents", "owner", "path"] {
        let mut bad = doc.clone();
        let release = &mut bad["units"][index]["releases"][0];
        match change {
            "abi" => release["abi"] = json!("v2"),
            "backend" => {
                let build = &mut release["builds"][0];
                build["os"] = json!(std::env::consts::OS);
                build["arch"] = json!(std::env::consts::ARCH);
                build["backend"] = json!("cpu");
            }
            "needs" => release["builds"][0]["needs"] = json!([{
                "unit_id":"new-asr", "release_id":"v1", "abi":"gguf", "optional":true
            }]),
            "marker" => bad["files"][file]["marker"] = json!("other.json"),
            "contents" => bad["files"][file]["contents"] = json!([{
                "path":"other.wav","role":"audio","bytes":3,"sha256":digest(b"abc")
            }]),
            "owner" => bad["units"][index]["unit_id"] = json!("user"),
            "path" => {
                bad["files"][file]["path"] = json!("user/voices.json");
                bad["files"][file]["marker"] = json!("user/voices.json");
            }
            _ => unreachable!(),
        }
        assert!(resolve(bad).is_err(), "{change}");
    }
}

#[test]
fn installed_manifest_has_fifty_complete_pairs() {
    let mut pairs = BTreeMap::new();
    for (file, _, _) in pack_files().unwrap() {
        let (name, extension) = file.rsplit_once('.').unwrap();
        let pair = pairs.entry(name).or_insert([0, 0]);
        match extension.to_ascii_lowercase().as_str() {
            "mp3" | "wav" => pair[0] += 1,
            "lab" | "txt" => pair[1] += 1,
            _ => panic!("{file}"),
        }
    }
    assert_eq!(pairs.len(), 50);
    assert!(pairs.values().all(|pair| *pair == [1, 1]));
}

#[test]
fn only_missing_pairs_are_supplied_and_external_links_are_not_written() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("voices");
    fs::create_dir(&dir).unwrap();
    let external = tmp.path().join("external");
    fs::write(&external, b"old").unwrap();
    fs::hard_link(&external, dir.join("A.mp3")).unwrap();
    fs::write(dir.join("A.txt"), b"one").unwrap();
    fs::write(dir.join("personal.wav"), b"local").unwrap();
    let hashes = [b"old", b"one", b"new", b"two"].map(|bytes| digest(bytes));
    let mut files = [
        ("A.mp3", 3, hashes[0].as_str()), ("A.txt", 3, &hashes[1]),
        ("B.mp3", 3, &hashes[2]), ("B.txt", 3, &hashes[3]),
    ];
    for text in [b"bad", b"two"] {
        let result = publish_official_pack(&dir, &|_| {}, &files, |stage, missing| {
            assert_eq!(missing, ["B.mp3", "B.txt"]);
            fs::write(stage.join("B.mp3"), b"new").unwrap();
            fs::write(stage.join("B.txt"), text).unwrap();
            Ok(None)
        });
        if text == b"bad" {
            assert!(result.is_err());
            assert!(!dir.join("B.mp3").exists() && !dir.join("B.txt").exists());
        } else {
            assert_eq!(result.unwrap()["extracted"], 2);
        }
    }
    publish_official_pack(&dir, &|_| {}, &files, |_, _| panic!("redownload")).unwrap();
    files[0].2 = &hashes[2];
    assert!(publish_official_pack(&dir, &|_| {}, &files, |_, _| panic!("collision")).is_err());
    assert_eq!(fs::read(external).unwrap(), b"old");
    assert_eq!(fs::read(dir.join("A.mp3")).unwrap(), b"old");
    assert_eq!(fs::read(dir.join("B.txt")).unwrap(), b"two");
    assert_eq!(fs::read(dir.join("personal.wav")).unwrap(), b"local");
}

#[test]
fn a_user_file_is_not_an_incomplete_official_pair() {
    let audio = digest(b"old");
    let text = digest(b"one");
    let files = [("A.mp3", 3, audio.as_str()), ("A.txt", 3, text.as_str())];
    for name in ["A.mp3", "A.wav", "A.json", "A.txt"] {
        let dir = tempfile::tempdir().unwrap();
        let data = if name == "A.txt" { b"one" } else { b"old" };
        fs::write(dir.path().join(name), data).unwrap();
        assert!(publish_official_pack(dir.path(), &|_| {}, &files, |_, _| panic!("download")).is_err());
        assert_eq!(fs::read(dir.path().join(name)).unwrap(), data);
    }
}

#[tokio::test]
async fn verified_json_generations_roll_back_without_authorizing_a_voice_archive() {
    use crate::app::{component_sessions::{Action, Request, Sessions}, Downloads};
    use crate::jobs::{JobKind, JobMeta, JobQueue};

    let root = tempfile::tempdir().unwrap();
    let import = tempfile::tempdir().unwrap();
    let path = "models/voices/voices.json";
    let library = root.path().join("models/voices");
    fs::create_dir_all(&library).unwrap();
    fs::create_dir_all(import.path().join("models/voices")).unwrap();
    let external = root.path().join("external");
    fs::write(&external, b"local").unwrap();
    fs::hard_link(&external, library.join("personal.wav")).unwrap();
    fs::write(library.join("personal.lab"), b"text").unwrap();
    let sessions = Sessions::open(root.path());
    let queue = JobQueue::new().with_sessions(sessions.clone());
    let downloads = Downloads::open(root.path());
    let mut generations: Vec<String> = Vec::new();
    let mut released: Option<std::path::PathBuf> = None;
    for (action, version) in [(Action::Update, "a"), (Action::Update, "b"), (Action::Rollback, "a")] {
        let mut doc = packages();
        let mut bytes = serde_json::to_vec(&json!({"version": version})).unwrap();
        bytes.resize(22, b' ');
        let file = doc["files"].as_array_mut().unwrap().iter_mut()
            .find(|f| f["file_id"] == OFFICIAL_UNIT).unwrap();
        file["bytes"] = json!(bytes.len());
        file["sha256"] = json!(digest(&bytes));
        let unit = doc["units"].as_array_mut().unwrap().iter_mut()
            .find(|u| u["unit_id"] == OFFICIAL_UNIT).unwrap();
        unit["releases"][0]["release_id"] = json!(version);
        let snapshot = Snapshot::fixture(serde_json::from_value(doc).unwrap());
        let request = Request {
            unit_id: OFFICIAL_UNIT.into(), release_id: version.into(), variant: "official".into(),
            digest: snapshot.digest(), action, offline: true,
        };
        sessions.set_fixture(snapshot);
        let plan = sessions.prepare(request).unwrap();
        if action == Action::Rollback {
            assert!(plan.execute(&downloads).unwrap().is_none());
        } else {
            let mut empty_zip = [0u8; 22];
            empty_zip[..4].copy_from_slice(b"PK\x05\x06");
            fs::write(import.path().join(path), empty_zip).unwrap();
            assert!(plan.import_from_dir(import.path()).is_err());
            if version == "b" {
                // Неудачный импорт b не переключает активную генерацию: выбранной осталась a,
                // а файл a лежит на прежнем месте и по-прежнему содержит версию a.
                assert_eq!(plan.status().unwrap().selected.as_deref(), Some(generations[0].as_str()));
                let data = fs::read(released.as_ref().unwrap()).unwrap();
                assert_eq!(serde_json::from_slice::<Value>(&data).unwrap()["version"], "a");
            }
            fs::write(import.path().join(path), &bytes).unwrap();
            plan.import_from_dir(import.path()).unwrap();
        }
        let lease = sessions.pin().unwrap().acquire(OFFICIAL_UNIT).unwrap();
        assert_eq!(lease.generation(), plan.generation());
        assert_eq!(fs::read(lease.lookup(path).unwrap()).unwrap(), bytes);
        generations.push(lease.generation().to_owned());
        released = Some(lease.lookup(path).unwrap());
        let dir = library.clone();
        let id = queue.enqueue(JobMeta::new(JobKind::VoicesPack, None), Box::new(move |_| {
            crate::jobs::current_components().unwrap().acquire(OFFICIAL_UNIT).unwrap();
            crate::voices::record::download_pack(&dir, &|_| panic!("unexpected extraction"))
        })).await.unwrap();
        let result = queue.wait(&id, 10).await.unwrap();
        assert_eq!(result["error"], format!("archive_unverified: {OFFICIAL_UNIT} {}", lease.generation()), "{result}");
        assert_eq!(fs::read(&external).unwrap(), b"local");
        assert_eq!(fs::read(library.join("personal.wav")).unwrap(), b"local");
        assert_eq!(fs::read(library.join("personal.lab")).unwrap(), b"text");
        assert_eq!(fs::read_dir(&library).unwrap().count(), 2);
    }
    assert_ne!(generations[0], generations[1]);
    assert_eq!(generations[0], generations[2]);
}

#[tokio::test]
async fn cancellation_after_staging_does_not_publish() {
    use crate::jobs::{JobKind, JobMeta, JobQueue};
    let queue = JobQueue::new();
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().to_owned();
    let (ready, started) = tokio::sync::oneshot::channel();
    let (release, gate) = std::sync::mpsc::channel();
    let id = queue.enqueue(JobMeta::new(JobKind::VoicesPack, None), Box::new(move |_| {
        let audio = digest(b"old");
        let text = digest(b"one");
        let files = [("A.mp3", 3, audio.as_str()), ("A.txt", 3, text.as_str())];
        publish_official_pack(&dir, &|_| {}, &files, |stage, _| {
            fs::write(stage.join("A.mp3"), b"old").unwrap();
            fs::write(stage.join("A.txt"), b"one").unwrap();
            ready.send(()).unwrap();
            gate.recv_timeout(std::time::Duration::from_secs(10)).unwrap();
            Ok(None)
        })
    })).await.unwrap();
    started.await.unwrap();
    queue.cancel(&id).await.unwrap();
    release.send(()).unwrap();
    assert_eq!(queue.wait(&id, 10).await.unwrap()["status"], "cancelled");
    assert!(!tmp.path().join("A.mp3").exists() && !tmp.path().join("A.txt").exists());
}
