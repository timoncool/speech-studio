use super::*;
use super::tests::paths;
use crate::speech::{load, save, storage};
use crate::performance::types::Availability;
use std::{fs, io::Cursor};

const PRIVATE: &str = "personal-transcript-571";
const TAKE: &[u8] = b"approved audio";

fn fixture(p: &SpeechPaths) -> (SpeechProject, Vec<u8>) {
    let ws = &p.workspace;
    let (mut book, wav, _) = storage::performance_tests::recording(ws, "book");
    let dir = ws.join("book");
    fs::create_dir(dir.join("takes")).unwrap();
    fs::write(dir.join("takes/one.wav"), TAKE).unwrap();
    fs::write(dir.join("private.tmp"), PRIVATE).unwrap();
    let mut old = load(ws, "book").unwrap();
    old.dictionary.push(crate::text::pron_dict::Entry {
        id: "rule".into(), find: "cat".into(), say: "then".into(), ..Default::default()
    });
    save(ws, "book", &old).unwrap();
    book.dictionary = old.dictionary;
    book.dictionary[0].say = "now".into();
    let sample = &mut book.performance.as_mut().unwrap().samples.as_mut().unwrap()[0];
    sample.transcript.as_mut().unwrap().text = PRIVATE.into();
    let sample = &book.performance.as_ref().unwrap().samples.as_ref().unwrap()[0];
    storage::with_writer(ws, "book", 2, |_| storage::save_samples(ws, "book", &book, &[(sample, &wav)])).unwrap();
    (load(ws, "book").unwrap(), wav)
}

fn ids() -> BTreeSet<String> {
    BTreeSet::from(["demo-17".into()])
}

fn package(p: &SpeechPaths, reviewed: bool) -> Vec<u8> {
    let (name, _) = if reviewed {
        pack_reviewed(p, "book", true, Some((3, &ids())))
    } else {
        pack(p, "book", true)
    }.unwrap();
    fs::read(p.workspace.join("book/exports").join(name)).unwrap()
}

fn entries(bytes: &[u8]) -> BTreeMap<String, Vec<u8>> {
    let mut zip = zip::ZipArchive::new(Cursor::new(bytes)).unwrap();
    (0..zip.len()).map(|i| {
        let mut file = zip.by_index(i).unwrap();
        let mut data = Vec::new();
        file.read_to_end(&mut data).unwrap();
        (file.name().unwrap().into_owned(), data)
    }).collect()
}

#[test]
fn private_by_default() {
    let root = tempfile::tempdir().unwrap();
    let p = paths(root.path());
    let (original, wav) = fixture(&p);
    assert!(serde_json::to_string(&original).unwrap().contains(PRIVATE));
    for reviewed in [false, true] {
        let bytes = package(&p, reviewed);
        let files = entries(&bytes);
        let mut hits = 0;
        for (name, data) in &files {
            assert!(!name.contains(PRIVATE) && !name.contains("private.tmp"));
            assert!(!String::from_utf8_lossy(data).contains("line-asset"));
            hits += data.windows(PRIVATE.len()).filter(|w| *w == PRIVATE.as_bytes()).count();
        }
        assert_eq!(hits, usize::from(reviewed));
        assert_eq!(files.values().filter(|v| **v == wav).count(), usize::from(reviewed));
        assert_eq!(files["audio/one.wav"], TAKE);
        let (pid, _) = unpack(&p, &bytes).unwrap();
        let copy = load(&p.workspace, &pid).unwrap();
        let (take, plan) = copy.acting_history("b17", 1).unwrap();
        assert!(!take.reproducible);
        assert_eq!(plan, original.acting_history("b17", 1).unwrap().1);
        assert!(copy.validate_performance_pid(&pid).is_err());
        assert!(sp::active_approved(copy.blocks().next().unwrap()));
        assert_eq!(copy.reading_revisions, original.reading_revisions);
        assert!(!serde_json::to_string(&copy).unwrap().contains(PRIVATE));
        assert!(!fs::read_dir(p.workspace.join(&pid)).unwrap().any(|e| e.unwrap().path().extension().is_some_and(|x| x == "wav")));
        save(&p.workspace, &pid, &copy).unwrap();
        let mut altered = copy.clone();
        altered.performance.as_mut().unwrap().plans.as_mut().unwrap()[0].id.push('x');
        altered.performance.as_mut().unwrap().takes.as_mut().unwrap()[0].plan_id.push('x');
        assert!(save(&p.workspace, &pid, &altered).is_err());
    }
    assert_eq!(load(&p.workspace, "book").unwrap(), original);
}

#[test]
fn imported_history_requires_its_own_local_receipt() {
    let root = tempfile::tempdir().unwrap();
    let p = paths(root.path());
    fixture(&p);
    let bytes = package(&p, false);
    let (first, _) = unpack(&p, &bytes).unwrap();
    let (second, _) = unpack(&p, &bytes).unwrap();
    let dir = p.workspace.join(&first);
    let receipt = dir.join("performance-history.sha256");
    let evidence = fs::read(&receipt).unwrap();
    let other = fs::read(p.workspace.join(&second).join("performance-history.sha256")).unwrap();
    assert_ne!(evidence, other);
    let mut copy = load(&p.workspace, &first).unwrap();
    copy.name = "Retitled".into();
    save(&p.workspace, &first, &copy).unwrap();
    let (name, _) = pack(&p, &first, true).unwrap();
    let repacked = entries(&fs::read(dir.join("exports").join(name)).unwrap());
    assert!(!repacked.keys().any(|key| key.contains("performance-history")));
    assert!(!repacked.values().any(|bytes| bytes.windows(evidence.len()).any(|v| v == evidence)));
    let project = fs::read(dir.join("project.json")).unwrap();
    fs::write(&receipt, other).unwrap();
    assert!(load(&p.workspace, &first).is_err());
    assert!(save(&p.workspace, &first, &copy).is_err());
    fs::remove_file(&receipt).unwrap();
    assert!(load(&p.workspace, &first).is_err());
    assert_eq!(fs::read(dir.join("project.json")).unwrap(), project);
    fs::write(&receipt, evidence).unwrap();
    assert_eq!(load(&p.workspace, &first).unwrap().name, "Retitled");
}

#[test]
fn reviewed_snapshot_and_conflicts() {
    let root = tempfile::tempdir().unwrap();
    let p = paths(root.path());
    let (book, wav) = fixture(&p);
    let bytes = package(&p, true);
    let digest = sha(&bytes);
    let invalid = BTreeSet::from(["demo-17".into(), "unknown".into()]);
    let dst = paths(&root.path().join("dst"));
    for (revision, names, hash) in [(2, ids(), "wrong"), (3, invalid, digest.as_str())] {
        assert!(pack_reviewed(&p, "book", true, Some((revision, &names))).unwrap_err().starts_with(crate::app::PROJECT_CHANGED));
        assert!(unpack_reviewed(&dst, Cursor::new(&bytes), Some((hash, &names))).unwrap_err().starts_with(crate::app::PROJECT_CHANGED));
        assert!(!dst.workspace.exists());
    }
    let (pid, _) = unpack_reviewed(&dst, Cursor::new(&bytes), Some((&digest, &ids()))).unwrap();
    let copy = load(&dst.workspace, &pid).unwrap();
    let sample = &copy.performance.as_ref().unwrap().samples.as_ref().unwrap()[0];
    assert_eq!(sample.transcript.as_ref().unwrap().text, PRIVATE);
    assert!(!sample.consent);
    assert!(pack_reviewed(&dst, &pid, true, Some((1, &ids()))).unwrap_err()
        .starts_with(crate::app::PROJECT_CHANGED));
    let dir = dst.workspace.join(&pid);
    let op = storage::operation_id(&dir, sample).unwrap();
    assert_eq!(fs::read(dir.join(format!("performance-{op}.wav"))).unwrap(), wav);
    assert_eq!(copy.acting_history("b17", 1).unwrap(), book.acting_history("b17", 1).unwrap());
    storage::delete_sample(&dst.workspace, &pid, "demo-17", 1).unwrap();
    let deleted = load(&dst.workspace, &pid).unwrap();
    assert_eq!(deleted.performance.unwrap().samples.unwrap()[0].availability, Availability::Deleted);
    assert!(pack_reviewed(&dst, &pid, true, Some((2, &ids()))).is_err());
    let (file, _) = pack(&dst, &pid, true).unwrap();
    let (other, _) = unpack(&p, &fs::read(dir.join("exports").join(file)).unwrap()).unwrap();
    let back = load(&p.workspace, &other).unwrap();
    assert!(!back.acting_history("b17", 1).unwrap().0.reproducible);
    assert_eq!(back.performance.unwrap().samples.unwrap()[0].availability, Availability::Deleted);
}

#[test]
fn migration_and_rollback_on_copies() {
    let root = tempfile::tempdir().unwrap();
    let p = paths(root.path());
    let (book, _) = fixture(&p);
    let dir = p.workspace.join("book");
    let before = fs::read(dir.join("project.json")).unwrap();
    let old = p.workspace.join("restored");
    fs::create_dir_all(old.join("takes")).unwrap();
    fs::copy(dir.join("project.before-performance-v1.json"), old.join("project.json")).unwrap();
    fs::copy(dir.join("takes/one.wav"), old.join("takes/one.wav")).unwrap();
    let restored = load(&p.workspace, "restored").unwrap();
    assert_eq!(restored.dictionary[0].say, "then");
    assert!(restored.performance.is_none() && !old.join("dictionary.json").exists());
    assert_eq!(fs::read(old.join("takes/one.wav")).unwrap(), TAKE);

    let mut clean = book.clone();
    clean.remove_private_performance();
    let (file, _) = pack_project(&p, "book", clean, true, false).unwrap();
    let bytes = fs::read(dir.join("exports").join(file)).unwrap();
    let wire: serde_json::Value = serde_json::from_slice(&entries(&bytes)["project.json"]).unwrap();
    assert!(wire.get("performance").is_none() && wire.get("reading_revisions").is_none());
    let (pid, _) = unpack(&p, &bytes).unwrap();
    let copy = load(&p.workspace, &pid).unwrap();
    assert_eq!(copy.dictionary[0].say, "now");
    assert!(sp::active_approved(copy.blocks().next().unwrap()));
    assert_eq!(fs::read(p.workspace.join(pid).join("takes/one.wav")).unwrap(), TAKE);
    let (file, _) = pack(&p, "book", false).unwrap();
    let (pid, _) = unpack(&p, &fs::read(dir.join("exports").join(file)).unwrap()).unwrap();
    let copy = load(&p.workspace, &pid).unwrap();
    assert!(copy.blocks().all(|b| b.takes.is_empty() && b.active.is_none()));
    assert!(copy.performance.unwrap().takes.is_none());
    assert_eq!(fs::read(dir.join("project.json")).unwrap(), before);
}

#[test]
fn exact_reading_bytes() {
    let root = tempfile::tempdir().unwrap();
    let p = paths(root.path());
    let mut book = sp::from_text("Book", "Line", "A");
    let text = "One\r\ne\u{301} два";
    let selected = "One\nдва";
    let block = &mut book.chapters[0].blocks[0];
    block.text = text.into();
    block.id = "block".into();
    book.performance = Some(serde_json::from_value(serde_json::json!({
        "schema":1, "bindings":[{"schema":1,"blockId":"block","mode":"inherit",
            "focus":[],"pauses":[],"locks":[], "reading":{
                "original":{"id":"block","rev":1,"digest":sha(text.as_bytes())},
                "selected":{"id":"reading","rev":2,"digest":sha(selected.as_bytes())},
                "approved":true,"requiresTranslation":false,"preparedDigest":sha(selected.as_bytes())
            }
        }]
    })).unwrap());
    book.reading_revisions.insert("block@1".into(), text.into());
    book.reading_revisions.insert("reading@2".into(), selected.into());
    save(&p.workspace, "book", &book).unwrap();
    let (pid, _) = unpack(&p, &package(&p, false)).unwrap();
    assert_eq!(load(&p.workspace, &pid).unwrap().reading_revisions, book.reading_revisions);
    book.reading_revisions.insert("block@1".into(), text.replace("\r\n", "\n"));
    assert!(pack_project(&p, "book", book, true, false).is_err());
}

#[test]
fn private_budget() {
    let mut left = performance::LIMIT;
    performance::charge(&mut left, 1).unwrap();
    assert!(performance::charge(&mut left, u64::MAX).is_err());
    performance::charge(&mut left, (128 << 20) - 1).unwrap();
    assert!(performance::charge(&mut left, 1).is_err());
}

#[test]
fn corrupt_recordings_never_publish() {
    let root = tempfile::tempdir().unwrap();
    let p = paths(root.path());
    fixture(&p);
    fs::create_dir_all(&p.voices_dir).unwrap();
    fs::write(p.voices_dir.join("shared.wav"), b"voice").unwrap();
    let bytes = package(&p, true);
    let dst = paths(&root.path().join("destination"));
    fs::create_dir_all(&dst.voices_dir).unwrap();
    fs::write(dst.voices_dir.join("shared.wav"), b"neighbor").unwrap();
    for case in ["byte", "range", "missing", "unconfirmed", "reading", "schema", "last"] {
        let mut files = entries(&bytes);
        let name = files.keys().find(|k| k.starts_with("performance/")).unwrap().clone();
        let mut book: serde_json::Value = serde_json::from_slice(&files["project.json"]).unwrap();
        let sample = &mut book["performance"]["samples"][0];
        match case {
            "byte" => files.get_mut(&name).unwrap()[44] ^= 1,
            "range" => sample["audio"]["to"] = 24049.into(),
            "missing" => { files.remove(&name); }
            "unconfirmed" => sample["transcript"]["confirmed"] = false.into(),
            "reading" => book["reading_revisions"]["b17@1"] = "other".into(),
            "schema" => book["performance"]["schema"] = 2.into(),
            _ => crate::voices::checked_zip::inject_failure("project-last-file"),
        }
        files.insert("project.json".into(), serde_json::to_vec(&book).unwrap());
        let mut manifest: Manifest = serde_json::from_slice(&files["manifest.json"]).unwrap();
        for asset in &mut manifest.assets {
            if let Some(data) = files.get(&asset.path) {
                asset.size = data.len() as u64;
                asset.sha256 = sha(data);
            }
        }
        files.insert("manifest.json".into(), serde_json::to_vec(&manifest).unwrap());
        let mut output = zip::ZipWriter::new(Cursor::new(Vec::new()));
        for (name, data) in files {
            output.start_file(name, zip::write::SimpleFileOptions::default()).unwrap();
            output.write_all(&data).unwrap();
        }
        let bad = output.finish().unwrap().into_inner();
        let error = unpack_reviewed(&dst, Cursor::new(&bad), Some((&sha(&bad), &ids()))).unwrap_err();
        if case == "last" { assert!(error.contains("project-last-file"), "{error}"); }
        assert!(!dst.workspace.exists() || fs::read_dir(&dst.workspace).unwrap().count() == 0);
        assert_eq!(fs::read(dst.voices_dir.join("shared.wav")).unwrap(), b"neighbor");
        assert!(!dst.voices_dir.join("shared 2.wav").exists());
    }
    let (pid, added) = unpack(&dst, &bytes).unwrap();
    assert_eq!(added, ["shared 2"]);
    let copy = load(&dst.workspace, &pid).unwrap();
    assert_eq!(copy.cast["A"], "shared 2");
    assert_eq!(copy.acting_history("b17", 1).unwrap().1.voice_id, "voice-1");
}
