use super::*;
use crate::performance::types::{digest, Availability};
use crate::speech::{project::reset_moved_checks, storage, validate};
use serde_json::{json, Value};

fn book() -> SpeechProject {
    let mut doc: Value = serde_json::from_str(include_str!("../../../../../contracts/performance-v1/example.json")).unwrap();
    doc.as_object_mut().unwrap().remove("scenes");
    let mut second = doc["characters"][0].clone();
    second["id"] = json!("b");
    second["speaker"] = json!("B");
    doc["characters"].as_array_mut().unwrap().push(second);
    let text = "Same line twice";
    let hash = digest(text);
    let plan = &mut doc["plans"][0];
    plan["snapshot"]["projectId"] = json!("book");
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
    doc["samples"][0]["reading"]["digest"] = json!(hash);
    doc["bindings"][0]["focus"] = json!([]);
    doc["bindings"][0]["reading"] = doc["plans"][0]["snapshot"]["reading"].clone();
    let project: SpeechProject = serde_json::from_value(json!({
        "kind":"speech", "performance":doc, "reading_revisions":{"b17@1":text},
        "cast":{"A":"shared","B":"shared"},
        "chapters":[{"id":"chapter-1","blocks":[
            {"id":"b17","speaker":"A","text":text,"active":1,"pinned":1,
             "review":"approved","approved_take":1,
             "takes":[{"n":1,"file":"one.wav","text":text,"duration":1.0}]},
            {"id":"b18","speaker":"B","text":text}
        ]}]
    })).unwrap();
    validate(&project).unwrap();
    project
}

#[test]
fn copied_block_cannot_inherit_audio() {
    let original = book();
    for id in ["split", "copy", "merged"] {
        let mut next = original.clone();
        let mut copy = next.chapters[0].blocks[0].clone();
        copy.id = id.into();
        if id == "copy" {
            next.chapters[0].blocks.push(copy);
            reset_moved_checks(&mut next, &original);
        } else {
            let mut chapters = original.chapters.clone();
            if id == "split" {
                copy.text = "twice".into();
                chapters[0].blocks[1].text = "Same line".into();
            } else {
                copy.text.push_str(" and another line");
                chapters[0].blocks.pop();
            }
            chapters[0].blocks.push(copy);
            next.replace_text_chapters(chapters);
        }
        validate(&next).unwrap();
        let added = next.blocks().find(|b| b.id == id).unwrap();
        assert!(added.takes.is_empty() && added.active.is_none() && added.pinned.is_none());
        assert!(added.approved_take.is_none() && added.review.is_empty());
        assert!(next.acting_history(id, 1).is_err());
        assert!(next.acting_history("b17", 1).is_ok());
    }
}

#[test]
fn clearing_a_full_document_is_not_a_private_projection() {
    let original = book();
    let mut next = original.clone();
    next.performance = Some(serde_json::from_value(json!({"schema":1})).unwrap());
    next.reading_revisions.clear();
    reset_moved_checks(&mut next, &original);
    assert_eq!(validate(&next).unwrap_err(), "empty replacement performance");
}

#[test]
fn sanitizing_a_copy_does_not_hide_a_pending_import() {
    let mut original = book();
    let line = original.block_mut("b18").unwrap();
    line.takes.push(crate::speech::project::Take {
        n: 2, source: "own".into(), file: "import.wav".into(),
        pending_recording: Some("pending".into()), ..Default::default()
    });
    let mut next = original.clone();
    let mut copy = next.chapters[0].blocks[1].clone();
    copy.id = "new".into();
    copy.takes[0].file = "IMPORT.WAV".into();
    copy.takes[0].pending_recording = None;
    next.chapters[0].blocks.push(copy);
    reset_moved_checks(&mut next, &original);
    assert!(next.block_mut("new").unwrap().takes.is_empty());
    assert!(validate(&next).unwrap_err().contains("renumbered unverified recording"));
}

#[test]
fn rename_uses_role_not_voice_or_words() {
    let original = book();
    let mut next = original.clone();
    assert!(next.rename_role("a", "B").is_err());
    assert_eq!(next, original);
    next.performance.as_mut().unwrap().characters.as_mut().unwrap()[0].speaker = "Anna".into();
    reset_moved_checks(&mut next, &original);
    validate(&next).unwrap();
    assert_eq!(next.cast["Anna"], next.cast["B"]);
    assert!(!next.cast.contains_key("A"));
    assert_eq!(next.chapters[0].blocks[0].speaker, "Anna");
    assert_eq!(next.chapters[0].blocks[1].speaker, "B");
    let recorded = original.acting_history("b17", 1).unwrap();
    assert_eq!(next.acting_history("b17", 1).unwrap(), recorded);
    let selected = &recorded.1.snapshot.reading.selected;
    assert!(next.acting_binding("a", "b17", selected, "demo-17", 1).is_ok());
    assert!(next.acting_binding("a", "b17", selected, "demo-17", 2).is_err());
    assert!(next.acting_binding("b", "b17", selected, "demo-17", 1).is_err());
    assert!(next.acting_binding("b", "b18", selected, "demo-17", 1).is_err());
}

#[test]
fn identical_words_do_not_authorize_a_second_line() {
    let original = book();
    let mut edited = original.clone();
    let bindings = edited.performance.as_mut().unwrap().bindings.as_mut().unwrap();
    let mut copy = bindings[0].clone();
    copy.block_id = "b18".into();
    bindings.push(copy);
    reset_moved_checks(&mut edited, &original);
    assert!(validate(&edited).unwrap_err().contains("another block"));
}

#[test]
fn edited_text_retires_only_current_binding() {
    let original = book();
    let mut next = original.clone();
    next.block_mut("b17").unwrap().text = "Another line".into();
    reset_moved_checks(&mut next, &original);
    validate(&next).unwrap();
    let recorded = original.acting_history("b17", 1).unwrap();
    assert_eq!(next.acting_history("b17", 1).unwrap(), recorded);
    assert!(next.acting_binding("a", "b17", &recorded.1.snapshot.reading.selected, "demo-17", 1).is_err());
    let binding = &next.performance.as_ref().unwrap().bindings.as_ref().unwrap()[0];
    assert!(binding.sample.is_none() && binding.language_plan.is_none());
}

#[test]
fn source_revision_cannot_overwrite_recorded_words() {
    let original = book();
    let mut next = original.clone();
    let text = "Second reading";
    next.block_mut("b17").unwrap().text = text.into();
    next.reading_revisions.insert("b17@2".into(), text.into());
    let binding = &mut next.performance.as_mut().unwrap().bindings.as_mut().unwrap()[0];
    binding.sample = None;
    binding.pauses = None;
    let reading = binding.reading.as_mut().unwrap();
    reading.original.rev = 2;
    reading.original.digest = digest(text);
    reading.selected = reading.original.clone();
    reading.prepared_digest = digest(text);
    reset_moved_checks(&mut next, &original);
    validate(&next).unwrap();
    assert_eq!(next.reading_revisions["b17@1"], original.reading_revisions["b17@1"]);
    assert_eq!(next.acting_history("b17", 1).unwrap(), original.acting_history("b17", 1).unwrap());
    let mut forged = next.clone();
    forged.reading_revisions.insert("b17@2".into(), "Other".into());
    reset_moved_checks(&mut forged, &next);
    assert!(validate(&forged).unwrap_err().contains("reading revision changed"));
}

#[test]
fn undo_preserves_later_styles_and_moods() {
    let original = book();
    let mut edited = original.clone();
    let doc = edited.performance.as_mut().unwrap();
    let styles = doc.styles.as_mut().unwrap();
    let mut later = styles[0].clone();
    later.rev = 4;
    later.name = "Quiet".into();
    styles.push(later);
    let role = &mut doc.characters.as_mut().unwrap()[0];
    role.moods.insert("quiet".into(), "contained@4".into());
    role.default_style_rev = Some("contained@4".into());
    reset_moved_checks(&mut edited, &original);
    validate(&edited).unwrap();
    let mut undo = original.clone();
    reset_moved_checks(&mut undo, &edited);
    validate(&undo).unwrap();
    let doc = undo.performance.as_ref().unwrap();
    assert_eq!(doc.styles, edited.performance.as_ref().unwrap().styles);
    let role = &doc.characters.as_ref().unwrap()[0];
    assert_eq!(role.default_style_rev.as_deref(), Some("contained@3"));
    assert_eq!(role.moods["quiet"], "contained@4");
    let mut forged = undo.clone();
    forged.performance.as_mut().unwrap().styles.as_mut().unwrap()[0].name = "Changed".into();
    reset_moved_checks(&mut forged, &undo);
    assert!(validate(&forged).is_err());
}

#[test]
fn recipe_substitution_and_missing_target_are_rejected() {
    let original = book();
    let root = tempfile::tempdir().unwrap();
    storage::save(root.path(), "book", &original).unwrap();
    let stored = storage::load(root.path(), "book").unwrap();
    for change in 0..3 {
        let mut forged = stored.clone();
        let doc = forged.performance.as_mut().unwrap();
        match change {
            0 => doc.takes.as_mut().unwrap()[0].recipe_hash = digest("other"),
            1 => doc.plans.as_mut().unwrap()[0].adapter_version = "other".into(),
            _ => { forged.chapters[0].blocks.remove(0); }
        }
        assert!(storage::edit(root.path(), "book", |current| {
            reset_moved_checks(&mut forged, current);
            *current = forged;
        }).is_err());
        assert_eq!(storage::load(root.path(), "book").unwrap(), stored);
    }
}

#[test]
fn undo_cannot_revive_deleted_sample() {
    let mut undo = book();
    let mut deleted = undo.clone();
    let sample = &mut deleted.performance.as_mut().unwrap().samples.as_mut().unwrap()[0];
    sample.availability = Availability::Deleted;
    sample.asset_id = None;
    sample.transcript = None;
    sample.consent = false;
    validate(&deleted).unwrap();
    reset_moved_checks(&mut undo, &deleted);
    assert!(validate(&undo).unwrap_err().contains("deleted sample"));
}

#[test]
fn legacy_book_stays_without_performance() {
    let original: SpeechProject = serde_json::from_value(json!({
        "kind":"speech","version":1,"name":"Book","created":1700000123,
        "cast":{"A":"shared","B":"shared"},"characters":{},
        "chapters":[{"id":"chapter-old","blocks":[
            {"id":"block-old","speaker":"A","text":"Hello","active":1,
             "takes":[{"n":1,"file":"old.flac","duration":1.25,"created":1700000456,"key":"old"}]},
            {"id":"other","speaker":"B","text":"Hello"}
        ]}],"dictionary":[{"id":"old","find":"AI","say":"artificial intelligence"}]
    })).unwrap();
    let mut edited = original.clone();
    edited.chapters[0].blocks.swap(0, 1);
    reset_moved_checks(&mut edited, &original);
    validate(&edited).unwrap();
    assert_eq!(edited.chapters[0].blocks[1].takes, original.chapters[0].blocks[0].takes);
    assert!(serde_json::to_value(&edited).unwrap().get("performance").is_none());
}
