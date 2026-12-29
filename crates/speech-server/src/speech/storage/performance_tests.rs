use super::*;
use crate::app::{project_revision_at, RequestContext, PROJECT_CHANGED};
use crate::performance::types::{digest as text_digest, Qc};
use serde_json::json;

#[test]
fn migration_preserves_effective_dictionary_and_prior_attempt() {
    let root = tempfile::tempdir().unwrap();
    let ws = root.path();
    let dir = ws.join("book");
    let backup = dir.join("project.before-performance-v1.json");
    let mut book = crate::speech::from_text("old", "Hello", "A");
    book.dictionary.push(Entry { id: "old".into(), find: "cat".into(), say: "dog".into(), ..Default::default() });
    save(ws, "book", &book).unwrap();
    let mut next = load(ws, "book").unwrap();
    assert!(!backup.exists());
    next.performance = Some(serde_json::from_value(json!({
        "schema":1,"bindings":[{"schema":1,"blockId":book.chapters[0].blocks[0].id,
            "mode":"inherit","focus":[],"pauses":[],"locks":[]}]
    })).unwrap());
    next.dictionary[0].say = "new".into();
    let original = fs::read(dir.join(PROJECT_FILE)).unwrap();
    fs::create_dir(&backup).unwrap();
    assert!(save(ws, "book", &next).is_err());
    assert_eq!(fs::read(dir.join(PROJECT_FILE)).unwrap(), original);
    assert_eq!(project_revision_at(&dir).unwrap(), 1);
    fs::remove_dir(&backup).unwrap();
    let obstacle = dir.join("project.json.tmp");
    fs::create_dir(&obstacle).unwrap();
    assert!(save(ws, "book", &next).is_err());
    let first = fs::read(&backup).unwrap();
    let old: SpeechProject = serde_json::from_slice(&first).unwrap();
    assert_eq!(old.dictionary, book.dictionary);
    assert!(old.performance.is_none());
    fs::remove_dir(&obstacle).unwrap();
    edit(ws, "book", |p| p.name = "second".into()).unwrap();
    save(ws, "book", &next).unwrap();
    assert_eq!(fs::read(&backup).unwrap(), first);
    let copy = fs::read_dir(&dir).unwrap().map(|item| item.unwrap().path())
        .find(|p| p != &backup && p.file_name().unwrap().to_str().unwrap().starts_with("project.before-performance-v1."))
        .unwrap();
    let data = fs::read(&copy).unwrap();
    assert_eq!(copy, dir.join(format!("project.before-performance-v1.{}.json", sha256(&data))));
    let second: SpeechProject = serde_json::from_slice(&data).unwrap();
    assert_eq!(second.name, "second");
    assert_eq!(second.dictionary, book.dictionary);
    assert_eq!(load(ws, "book").unwrap().dictionary, next.dictionary);
}

pub(in crate::speech) fn recording(ws: &Path, pid: &str) -> (SpeechProject, Vec<u8>, PathBuf) {
    let mut doc: Value = serde_json::from_str(include_str!("../../../../../contracts/performance-v1/example.json")).unwrap();
    doc.as_object_mut().unwrap().remove("scenes");
    let text = "Same line twice";
    let hash = text_digest(text);
    let plan = &mut doc["plans"][0];
    plan["snapshot"]["projectId"] = json!(pid);
    for field in ["original", "selected"] {
        plan["snapshot"]["reading"][field]["digest"] = json!(hash);
    }
    plan["snapshot"]["reading"]["preparedDigest"] = json!(hash);
    for stage in ["sn", "nu", "ue"] {
        let map = &mut plan["rangeMap"][stage];
        map["srcHash"] = json!(hash);
        map["dstHash"] = json!(hash);
        for side in ["src", "dst"] {
            map["steps"][0][side] = json!([0, text.len()]);
        }
    }
    doc["bindings"][0]["focus"] = json!([]);
    doc["bindings"][0]["reading"] = doc["plans"][0]["snapshot"]["reading"].clone();
    doc["samples"][0]["reading"]["digest"] = json!(hash);
    let mut identity = b"pcm_s16le_mono\0".to_vec();
    identity.extend(24000u32.to_le_bytes());
    identity.extend([0; 48096]);
    doc["samples"][0]["audio"]["hash"] = json!(sha256(&identity));
    let wav = crate::audio::wavio::encode_wav(&[0.0; 24048], 24000, 1);
    let mut book: SpeechProject = serde_json::from_value(json!({
        "kind":"speech","cast":{"A":"shared"},
        "chapters":[{"id":"chapter-1","blocks":[{
            "id":"b17","speaker":"A","text":text,"active":1,"pinned":1,
            "review":"approved","approved_take":1,
            "takes":[{"n":1,"file":"one.wav","text":text,"duration":1.0}]
        }]}]
    })).unwrap();
    save(ws, pid, &book).unwrap();
    book.performance = Some(serde_json::from_value(doc).unwrap());
    book.reading_revisions.insert("b17@1".into(), text.into());
    let dir = ws.join(pid);
    let op = operation_id(&dir, samples(&book).next().unwrap()).unwrap();
    (book, wav, dir.join(format!("performance-{op}.wav")))
}

fn record(ws: &Path, pid: &str, book: &SpeechProject, wav: &[u8]) -> Result<(), String> {
    with_writer(ws, pid, 1, |_| {
        save_samples(ws, pid, book, &[(samples(book).next().unwrap(), wav)])
    })
}

#[test]
fn rejected_sample_or_failed_publication_leaves_no_audio() {
    let root = tempfile::tempdir().unwrap();
    let ws = root.path();
    let dir = ws.join("book");
    let (book, mut wav, asset) = recording(ws, "book");
    let original = fs::read(dir.join(PROJECT_FILE)).unwrap();
    for case in 0..9 {
        let mut invalid = book.clone();
        let sample = &mut invalid.performance.as_mut().unwrap().samples.as_mut().unwrap()[0];
        match case {
            0 => sample.consent = false,
            1 => sample.storage = Storage::Session,
            2 => sample.asset_id = Some("../neighbor".into()),
            3 => sample.rev += 1,
            4 => sample.audio.to += 1,
            5 => sample.audio.format = "pcm_f32le_mono".into(),
            6 => sample.transcript.as_mut().unwrap().confirmed = false,
            7 => sample.asset_id = Some("session_id".into()),
            _ => invalid.performance.as_mut().unwrap().plans.as_mut().unwrap()[0]
                .snapshot.project_id = "other".into(),
        }
        assert!(record(ws, "book", &invalid, &wav).is_err());
    }
    *wav.last_mut().unwrap() = 1;
    assert!(record(ws, "book", &book, &wav).unwrap_err().contains("hash"));
    *wav.last_mut().unwrap() = 0;
    let obstacle = dir.join("project.json.tmp");
    fs::create_dir(&obstacle).unwrap();
    assert!(record(ws, "book", &book, &wav).is_err());
    assert_eq!(fs::read(dir.join(PROJECT_FILE)).unwrap(), original);
    assert_eq!(project_revision_at(&dir).unwrap(), 1);
    assert!(!asset.exists());
    fs::remove_dir(&obstacle).unwrap();
    record(ws, "book", &book, &wav).unwrap();
    assert_eq!(fs::read(asset).unwrap(), wav);
    let backup = fs::read_to_string(dir.join("project.before-performance-v1.json")).unwrap();
    assert!(!backup.contains("transcript"));
}

#[tokio::test]
async fn exact_sample_revision_publishes_once_even_for_same_window_undo() {
    let root = tempfile::tempdir().unwrap();
    let ws = root.path();
    let pid = crate::platform::ids::new_id();
    let (book, wav, asset) = recording(ws, &pid);
    let mut changes = crate::app::subscribe_project_events();
    for success in [true, false] {
        let request = RequestContext::new("window:one".into(), Some(1)).document(1, true);
        let outcome = request.outcome();
        let result = request.run(async { record(ws, &pid, &book, &wav) }).await;
        if success {
            result.unwrap();
            assert_eq!(outcome.saved_revision(), Some(2));
        } else {
            assert!(result.unwrap_err().starts_with(PROJECT_CHANGED));
            assert!(outcome.conflicted());
        }
    }
    let mut events = Vec::new();
    while let Ok(text) = changes.try_recv() {
        let event: Value = serde_json::from_str(&text).unwrap();
        if event["pid"] == pid { events.push(event); }
    }
    assert_eq!(events.len(), 1);
    assert_eq!(events[0]["by"], "window:one");
    assert_eq!(events[0]["rev"], 2);
    assert_eq!(fs::read(asset).unwrap(), wav);
}

#[test]
fn detached_parameters_need_no_session_audio() {
    let root = tempfile::tempdir().unwrap();
    let ws = root.path();
    let (mut book, wav, asset) = recording(ws, "book");
    let doc = book.performance.as_mut().unwrap();
    doc.plans = None;
    doc.takes = None;
    let sample = &mut doc.samples.as_mut().unwrap()[0];
    sample.storage = Storage::Parameters;
    sample.availability = Availability::Detached;
    sample.transcript = None;
    sample.asset_id = None;
    assert!(record(ws, "book", &book, &wav).is_err());
    with_writer(ws, "book", 1, |_| save_samples(ws, "book", &book, &[])).unwrap();
    let saved = load(ws, "book").unwrap();
    assert_eq!(samples(&saved).next().unwrap().availability, Availability::Detached);
    assert!(!asset.exists());
}

#[test]
fn revoked_consent_cannot_return_from_an_old_snapshot() {
    let root = tempfile::tempdir().unwrap();
    let ws = root.path();
    let (book, wav, asset) = recording(ws, "book");
    record(ws, "book", &book, &wav).unwrap();
    edit(ws, "book", |project| {
        project.performance.as_mut().unwrap().samples.as_mut().unwrap()[0].consent = false;
    }).unwrap();
    assert!(save(ws, "book", &book).is_err());
    assert!(with_writer(ws, "book", 3, |_| save_samples(ws, "book", &book, &[])).is_err());
    assert_eq!(project_revision_at(&ws.join("book")).unwrap(), 3);
    assert_eq!(fs::read(asset).unwrap(), wav);
}

#[cfg(windows)]
#[test]
fn busy_asset_retries_without_touching_take_or_neighbor() {
    use std::os::windows::fs::OpenOptionsExt;
    for retry in ["open", "export", "delete"] {
        let root = tempfile::tempdir().unwrap();
        let ws = root.path();
        let dir = ws.join("book");
        let (book, wav, asset) = recording(ws, "book");
        record(ws, "book", &book, &wav).unwrap();
        let neighbor = dir.join("performance-neighbor.wav");
        let take = dir.join("one.wav");
        fs::write(&neighbor, &wav).unwrap();
        fs::write(&take, &wav).unwrap();
        let lock = fs::OpenOptions::new().read(true).share_mode(1).open(&asset).unwrap();
        assert!(delete_sample(ws, "book", "demo-17", 1).is_err());
        delete_sample(ws, "book", "demo-17", 2).unwrap();
        let removed = load(ws, "book").unwrap();
        let sample = samples(&removed).next().unwrap();
        assert_eq!(sample.availability, Availability::Deleted);
        assert!(sample.transcript.is_none() && sample.asset_id.is_none() && !sample.consent);
        let (history, plan) = removed.acting_history("b17", 1).unwrap();
        assert_eq!(history.qc, Qc::Unavailable);
        assert!(!history.reproducible);
        assert_eq!(plan.id, "plan-1");
        assert!(asset.exists());
        drop(lock);
        match retry {
            "open" => { load(ws, "book").unwrap(); }
            "export" => {
                let mut snapshot = serde_json::from_slice(&fs::read(dir.join(PROJECT_FILE)).unwrap()).unwrap();
                attach_dictionary(ws, "book", &mut snapshot).unwrap();
            }
            _ => delete_sample(ws, "book", "demo-17", 2).unwrap(),
        }
        assert!(!asset.exists());
        assert_eq!(project_revision_at(&dir).unwrap(), 3);
        assert!(save(ws, "book", &book).is_err());
        assert_eq!(fs::read(take).unwrap(), wav);
        assert_eq!(fs::read(neighbor).unwrap(), wav);
    }
}
