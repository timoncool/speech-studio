use super::*;
use crate::performance::types::digest;
use crate::speech::{jobs, storage, SpeechPaths};
use std::fs;

const TEXT: &str = "Да 😀\r\n中文 Да e\u{301}";
const EXAMPLE: &str = include_str!("../../../../../contracts/performance-v1/example.json");
const LEGACY: &str = include_str!("../../../../../contracts/performance-v1/legacy.json");

fn history() -> Value {
    let mut doc: Value = serde_json::from_str(EXAMPLE).unwrap();
    let scene = &mut doc["scenes"][0];
    scene["participants"] = json!(["a"]);
    scene["addressees"] = json!(["a"]);
    scene["firstBlock"] = json!("b17");
    scene["lastBlock"] = json!("b17");
    scene["transitionDetails"][0]["untilBlock"] = json!("b17");
    scene["transitionDetails"][0]["addressee"] = json!("a");
    let hash = digest(TEXT);
    doc["samples"][0]["reading"]["digest"] = json!(hash);
    doc["bindings"][0]["focus"] = json!([{"from":9,"to":11,"expected":"Да"}]);
    let plan = &mut doc["plans"][0];
    plan["snapshot"]["projectId"] = json!("book");
    for field in ["original", "selected"] {
        plan["snapshot"]["reading"][field]["digest"] = json!(hash);
    }
    plan["snapshot"]["reading"]["preparedDigest"] = json!(hash);
    plan["snapshot"]["selected"]["approved"] = json!(1);
    for stage in ["sn", "nu", "ue"] {
        let map = &mut plan["rangeMap"][stage];
        map["srcHash"] = json!(hash);
        map["dstHash"] = json!(hash);
        for side in ["src", "dst"] {
            map["steps"][0][side] = json!([0, TEXT.chars().count()]);
        }
    }
    doc["bindings"][0]["reading"] = doc["plans"][0]["snapshot"]["reading"].clone();
    json!({
        "kind":"speech", "performance":doc, "reading_revisions":{"b17@1":TEXT},
        "chapters":[{"id":"chapter-1","blocks":[{
            "id":"b17","speaker":"A","text":TEXT,"active":2,"approved_take":1,"review":"approved",
            "takes":[{"n":1},{"n":2,"source":"own","pending_recording":"pending"}]
        }]}]
    })
}

#[test]
fn clearing_reading_keeps_recorded_plan_and_sample_revisions() {
    let mut book: SpeechProject = serde_json::from_value(history()).unwrap();
    let block = book.chapters[0].blocks[0].clone();
    let original = book.performance.clone().unwrap();
    book.replace_reading(&block, None).unwrap();
    book.validate_performance().unwrap();
    let current = book.performance.as_ref().unwrap();
    assert_eq!(current.plans, original.plans);
    assert_eq!(current.samples, original.samples);
    assert_eq!(current.takes, original.takes);
    assert_eq!(book.reading_revisions["b17@1"], TEXT);
    assert!(current.bindings.as_ref().unwrap()[0].reading.is_none());
    book.reading_revisions.insert("orphan@1".into(), TEXT.into());
    assert!(book.validate_performance().unwrap_err().contains("unreferenced reading revision"));
}

#[test]
fn recovery_checks_semantics_of_both_publications() {
    for (path, value, error) in [
        ("/performance/bindings/0/blockId", json!("missing"), "missing block"),
        ("/reading_revisions/b17@1", json!("other"), "reading digest mismatch"),
        ("/performance/plans/0/snapshot/projectId", json!("foreign"), "different project"),
    ] {
        let mut input = history();
        *input.pointer_mut(path).unwrap() = value;
        storage::tests::assert_recovery_preserves_participants(&serde_json::to_vec(&input).unwrap(), error);
    }
}

#[test]
fn rejected_writes_preserve_the_interrupted_pair_and_revision() {
    for (path, value, reason) in [
        ("/reading_revisions/b17@1", json!("other"), "reading digest mismatch"),
        ("/performance/plans/0/snapshot/projectId", json!("foreign"), "different project"),
    ] {
        let mut input = history();
        *input.pointer_mut(path).unwrap() = value;
        let invalid: SpeechProject = serde_json::from_value(input).unwrap();
        storage::tests::assert_rejected_writes_preserve_pair(&invalid, reason);
    }
}

#[test]
fn foreign_snapshot() {
    reject("/performance/plans/0/snapshot/projectId", json!("another"));
}

#[test]
fn unretained_reading() {
    let mut doc = history()["performance"].clone();
    doc["takes"] = json!([]);
    let mut input = history();
    input["performance"] = doc;
    let current: SpeechProject = serde_json::from_value(input.clone()).unwrap();
    current.validate_performance().unwrap();
    let private = "private transcript";
    input["reading_revisions"]["engine_text@1"] = json!(private);
    input["performance"]["plans"][0]["snapshot"]["reading"]["original"] =
        json!({"id":"engine_text","rev":1,"digest":digest(private)});
    let invalid: SpeechProject = serde_json::from_value(input.clone()).unwrap();
    let root = tempfile::tempdir().unwrap();
    storage::save(root.path(), "book", &current).unwrap();
    let file = root.path().join("book/project.json");
    let before = fs::read(&file).unwrap();
    assert!(storage::save(root.path(), "book", &invalid).is_err());
    assert_eq!(fs::read(&file).unwrap(), before);
    let bytes = serde_json::to_vec(&input).unwrap();
    fs::write(&file, &bytes).unwrap();
    assert!(storage::load(root.path(), "book").unwrap_err().contains("current reading"));
    assert_eq!(fs::read(file).unwrap(), bytes);
}

#[test]
fn retained_reading_provenance() {
    let mut input = history();
    let private = "private transcript";
    input["reading_revisions"]["engine_text@1"] = json!(private);
    input["performance"]["plans"][0]["snapshot"]["reading"]["original"] =
        json!({"id":"engine_text","rev":1,"digest":digest(private)});
    let root = tempfile::tempdir().unwrap();
    let book: SpeechProject = serde_json::from_value(input.clone()).unwrap();
    assert!(storage::save(root.path(), "book", &book).unwrap_err().contains("historical original"));
    let file = root.path().join("book/project.json");
    fs::create_dir_all(file.parent().unwrap()).unwrap();
    let bytes = serde_json::to_vec(&input).unwrap();
    fs::write(&file, &bytes).unwrap();
    assert!(storage::load(root.path(), "book").unwrap_err().contains("historical original"));
    assert_eq!(fs::read(&file).unwrap(), bytes);

    input["reading_revisions"] = json!({"b17@1":TEXT, "b17@2":"old text"});
    input["performance"]["plans"][0]["snapshot"]["reading"]["original"] =
        json!({"id":"b17","rev":2,"digest":digest("old text")});
    let mut book: SpeechProject = serde_json::from_value(input).unwrap();
    assert!(book.validate_performance().is_err());
    book.block_mut("b17").unwrap().takes[0].text = "old text".into();
    book.validate_performance().unwrap();
}

#[test]
fn each_take_has_its_own_source() {
    let mut input = history();
    input["chapters"][0]["blocks"][0]["takes"][0]["text"] = json!("different");
    let single: SpeechProject = serde_json::from_value(input.clone()).unwrap();
    assert!(single.validate_performance().unwrap_err().contains("historical original"));
    let mut second = input["performance"]["takes"][0].clone();
    second["take"] = json!(2);
    input["chapters"][0]["blocks"][0]["takes"][1].as_object_mut().unwrap().remove("pending_recording");
    input["performance"]["takes"].as_array_mut().unwrap().push(second);
    let mut book: SpeechProject = serde_json::from_value(input).unwrap();
    assert!(book.validate_performance().is_err());
    book.block_mut("b17").unwrap().takes[0].text = TEXT.into();
    book.validate_performance().unwrap();
    book.block_mut("b17").unwrap().takes[1].text = TEXT.replace("\r\n", "\n");
    assert!(book.validate_performance().is_err());
}

#[test]
fn current_original_owner() {
    let mut input = history();
    input["performance"]["takes"] = json!([]);
    input["reading_revisions"]["translation@1"] = json!(TEXT);
    let other = json!({"id":"translation","rev":1,"digest":digest(TEXT)});
    let doc = &mut input["performance"];
    doc["bindings"][0]["reading"]["original"] = other.clone();
    doc["plans"][0]["snapshot"]["reading"]["original"] = other.clone();
    let invalid: SpeechProject = serde_json::from_value(input.clone()).unwrap();
    assert!(invalid.validate_performance().unwrap_err().contains("invalid reading"));
    let doc = &mut input["performance"];
    let original = doc["samples"][0]["reading"].clone();
    doc["samples"][0]["reading"] = other.clone();
    for path in ["/bindings/0/reading", "/plans/0/snapshot/reading"] {
        let reading = doc.pointer_mut(path).unwrap();
        reading["original"] = original.clone();
        reading["selected"] = other.clone();
    }
    serde_json::from_value::<SpeechProject>(input).unwrap().validate_performance().unwrap();
}

#[test]
fn explicit_projections() {
    let book: SpeechProject = serde_json::from_value(history()).unwrap();
    for audio in [true, false] {
        let mut copy = book.clone();
        copy.remove_private_performance();
        if !audio {
            let line = copy.block_mut("b17").unwrap();
            line.takes.clear();
            line.active = None;
            line.approved_take = None;
            line.review.clear();
        }
        crate::speech::validate(&copy).unwrap();
        let wire = json!(copy);
        assert!(wire.get("performance").is_none() && wire.get("reading_revisions").is_none());
    }
    let mut replacement = book.clone();
    replacement.replace_text_chapters(chapters_from_text("New text.", "paragraphs", "A"));
    crate::speech::validate(&replacement).unwrap();
    let doc = replacement.performance.as_ref().unwrap();
    assert!(doc.scenes.is_none() && doc.bindings.is_none() && doc.plans.is_none() && doc.takes.is_none());
    assert!(doc.samples.iter().flatten().next().is_none());
    assert!(replacement.reading_revisions.is_empty());
    assert_eq!(doc.styles, book.performance.as_ref().unwrap().styles);
    assert_eq!(json!(book)["performance"], history()["performance"]);
}

#[test]
fn rebuilt_scene_intervals_cannot_cross_or_run_backwards() {
    let mut book: SpeechProject = serde_json::from_value(history()).unwrap();
    let lines = &mut book.chapters[0].blocks;
    for id in ["b18", "b19", "b20"] {
        lines.push(Block { id: id.into(), speaker: "A".into(), text: "Line".into(), ..Default::default() });
    }
    let scenes = book.performance.as_mut().unwrap().scenes.as_mut().unwrap();
    scenes[0].last_block = "b18".into();
    let mut second = scenes[0].clone();
    second.id = "other".into();
    second.first_block = "b19".into();
    second.last_block = "b20".into();
    second.changes.clear();
    second.transitions.clear();
    second.transition_details = None;
    scenes.push(second);
    book.validate_performance().unwrap();
    let mut crossed = book.clone();
    crossed.chapters[0].blocks.swap(1, 2);
    assert!(crossed.validate_performance().is_err());
    crossed.reconcile_rebuilt_chapters();
    crossed.validate_performance().unwrap();
    assert_eq!(crossed.performance.unwrap().scenes.unwrap().len(), 1);

    let scenes = book.performance.as_mut().unwrap().scenes.as_mut().unwrap();
    scenes.truncate(1);
    scenes[0].last_block = "b20".into();
    scenes[0].changes[0].block_id = "b18".into();
    let detail = &mut scenes[0].transition_details.as_mut().unwrap()[0];
    detail.block_id = "b18".into();
    detail.until_block = Some("b19".into());
    book.validate_performance().unwrap();
    book.chapters[0].blocks.swap(1, 2);
    assert!(book.validate_performance().is_err());
    book.reconcile_rebuilt_chapters();
    book.validate_performance().unwrap();
    assert!(book.performance.unwrap().scenes.is_none());
}

#[test]
fn rebuild_drops_line_sample_without_historical_evidence() {
    let mut book: SpeechProject = serde_json::from_value(history()).unwrap();
    let block = book.block_mut("b17").unwrap();
    block.takes[0].text = TEXT.into();
    block.text = "Rewritten".into();
    book.performance.as_mut().unwrap().bindings = None;
    book.validate_performance().unwrap();
    book.reconcile_rebuilt_chapters();
    assert!(book.reading_revisions.contains_key("b17@1"));
    let doc = book.performance.as_mut().unwrap();
    doc.plans = None;
    doc.takes = None;
    book.reconcile_rebuilt_chapters();
    book.validate_performance().unwrap();
    assert!(book.reading_revisions.is_empty());
    assert!(book.performance.unwrap().samples.iter().flatten().all(|s| s.reading.is_none()));
}

#[test]
fn rebuilt_scene_requires_all_visible_speakers() {
    for hidden in [false, true] {
        let mut book: SpeechProject = serde_json::from_value(valid_link("explicit")).unwrap();
        let history = book.performance.as_ref().unwrap().takes.clone();
        book.chapters[0].blocks.insert(1, Block {
            id: "introduced".into(), text: "New line".into(), speaker: "B".into(), hidden,
            ..Default::default()
        });
        book.reconcile_rebuilt_chapters();
        book.validate_performance().unwrap();
        let doc = book.performance.as_ref().unwrap();
        assert_eq!(doc.scenes.is_some(), hidden);
        assert_eq!(doc.takes, history);
    }
}

#[test]
fn rebuild_prunes_only_current_stale_predecessors() {
    for mode in ["automatic", "live"] {
        for retained in [false, true] {
            let mut input = valid_link(mode);
            if retained {
                input["chapters"][0]["blocks"][1]["takes"] = json!([{"n":1,"text":TEXT}]);
                let doc = &mut input["performance"];
                let mut entry = doc["takes"][0].clone();
                entry["blockId"] = json!("b18");
                entry["planId"] = json!("next");
                doc["takes"].as_array_mut().unwrap().push(entry);
            }
            let mut book: SpeechProject = serde_json::from_value(input).unwrap();
            book.validate_performance().unwrap();
            let history = book.performance.as_ref().unwrap().takes.clone();
            book.chapters[0].blocks.insert(1, Block {
                id: "new".into(), text: "Between".into(), speaker: "A".into(), ..Default::default()
            });
            book.reconcile_rebuilt_chapters();
            book.validate_performance().unwrap();
            let doc = book.performance.as_ref().unwrap();
            assert_eq!(doc.takes, history);
            assert_eq!(doc.plans.as_ref().unwrap().len(), if retained { 2 } else { 1 });
        }
    }
}

#[test]
fn rebuild_retains_surviving_history() {
    let mut book: SpeechProject = serde_json::from_value(valid_link("explicit")).unwrap();
    book.chapters.push(Chapter { id: "empty".into(), ..Default::default() });
    book.validate_performance().unwrap();
    let before = book.performance.clone();
    let mut chapters = book.chapters.clone();
    chapters.reverse();
    book.replace_text_chapters(chapters);
    assert_eq!(book.performance, before);
    book.chapters[1].blocks.pop();
    book.reconcile_rebuilt_chapters();
    book.validate_performance().unwrap();
    let doc = book.performance.as_ref().unwrap();
    assert_eq!(doc.takes, before.as_ref().unwrap().takes);
    assert_eq!(doc.bindings, before.as_ref().unwrap().bindings);
    assert_eq!(doc.plans.as_ref().unwrap().len(), 1);
    assert!(doc.scenes.is_none());
    assert_eq!(book.reading_revisions.len(), 1);
    assert_eq!(book.reading_revisions["b17@1"], TEXT);
    book.replace_text_chapters(Vec::new());
    book.validate_performance().unwrap();
    assert!(book.reading_revisions.is_empty());
}

#[test]
fn path_revision_ids() {
    for id in [r"C:\private\recording.wav", "/tmp/audio", "../private", r"\\host\share", "file:clip"] {
        let mut input = history();
        input["reading_revisions"][format!("{id}@1")] = json!(TEXT);
        let selected = json!({"id":id,"rev":1,"digest":digest(TEXT)});
        for path in ["/performance/bindings/0/reading/selected",
                     "/performance/plans/0/snapshot/reading/selected", "/performance/samples/0/reading"] {
            *input.pointer_mut(path).unwrap() = selected.clone();
        }
        let book: SpeechProject = serde_json::from_value(input).unwrap();
        let error = book.validate_performance().unwrap_err();
        assert!(error.contains("revision identifier") && !error.contains(id), "{error}");
    }
}

#[tokio::test]
async fn invalid_performance_is_not_a_dictionary_error() {
    use axum::extract::{Query, State};
    let root = tempfile::tempdir().unwrap();
    let state = crate::AppState::new(root.path());
    let dir = state.workspace.join("book");
    fs::create_dir_all(&dir).unwrap();
    let mut input = history();
    input["performance"]["bindings"][0]["blockId"] = json!("missing");
    fs::write(dir.join("project.json"), input.to_string()).unwrap();
    fs::write(dir.join("dictionary.json"), "[]").unwrap();
    let response = crate::speech::http::list(State(state), Query(vec![])).await;
    assert!(response.status().is_success());
    let body = axum::body::to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let result: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(result["projects"], json!([]));
    assert_eq!(result["errors"][0]["pid"], "book");
    assert!(result["errors"][0]["detail"].as_str().unwrap().contains("performance"));
}

#[test]
fn tempo_references() {
    reject("/performance/scenes/0/tempoMarks", json!(["unresolved"]));
    reject("/performance/scenes/0/tempoMarks", json!(["same", "same"]));
}

#[test]
fn repeated_stage_digest() {
    let mut plan = history()["performance"]["plans"][0].clone();
    let other = digest("intermediate");
    plan["rangeMap"]["sn"]["dstHash"] = json!(other);
    plan["rangeMap"]["sn"]["steps"] = json!([{"src":[0,14],"dst":[0,12],"kind":"replace","rule":"norm"}]);
    plan["rangeMap"]["nu"]["srcHash"] = json!(other);
    plan["rangeMap"]["nu"]["dstHash"] = json!(other);
    plan["rangeMap"]["nu"]["steps"] = json!([{"src":[0,12],"dst":[0,13],"kind":"replace","rule":"stress"}]);
    plan["rangeMap"]["ue"]["srcHash"] = json!(other);
    plan["rangeMap"]["ue"]["steps"] = json!([{"src":[0,13],"dst":[0,14],"kind":"replace","rule":"render"}]);
    reject("/performance/plans/0", plan);
}

#[test]
fn hangul_boundaries() {
    for (text, expected, valid) in [
        ("가나", "가", true), ("가", "ᄀ", false),
        ("क्ष", "क्", false), ("क्ष्म", "क्ष्", false),
        ("क्\u{200c}ष", "क्\u{200c}", true), ("कष", "क", true),
        ("ب\u{200d}中", "ب\u{200d}", true),
        ("ب\u{200d}\u{1f4bb}", "ب\u{200d}", true),
        ("\u{1f469}\u{200d}中", "\u{1f469}\u{200d}", true),
        ("\u{1f469}\u{200d}\u{1f4bb}", "\u{1f469}\u{200d}", false),
        ("\u{1f469}\u{1f3fd}\u{200d}\u{1f4bb}", "\u{1f469}\u{1f3fd}\u{200d}", false),
    ] {
        let mut input = history();
        let mut language = input["performance"]["plans"][0]["snapshot"]["languagePlan"].clone();
        language["segments"] = json!([{
            "from":0, "to":expected.chars().count(), "expected":expected, "textLang":language["textLang"],
            "speechLang":language["speechLang"], "profile":language["profile"]
        }]);
        let revision = json!({"id":"b17","rev":1,"digest":digest(text)});
        input["performance"] = json!({"schema":1,"bindings":[{
            "schema":1,"blockId":"b17","mode":"explicit","languagePlan":language,
            "reading":{"original":revision,"selected":revision,"approved":true,
                "requiresTranslation":false,"preparedDigest":digest(text)}
        }]});
        input["reading_revisions"]["b17@1"] = json!(text);
        input["chapters"][0]["blocks"][0]["text"] = json!(text);
        let book: SpeechProject = serde_json::from_value(input).unwrap();
        assert_eq!(book.validate_performance().is_ok(), valid, "{text}");
    }
}

#[test]
fn director_and_performance_survive_each_others_edits() {
    let root = tempfile::tempdir().unwrap();
    let ws = root.path();
    let mut book: SpeechProject = serde_json::from_value(history()).unwrap();
    assert!(json!(book).get("director").is_none());
    let without_director = book.clone();
    book.director = serde_json::from_value(json!({"annotations":[{
        "id":"note", "chapter":"chapter-1", "start_id":"b17", "end_id":"b17",
        "intent":{"kind":"note", "text":"Keep this pause"}
    }]})).unwrap();
    assert_ne!(book, without_director);
    storage::save(ws, "book", &book).unwrap();
    assert_eq!(storage::load(ws, "book").unwrap(), book);
    let mut projected = without_director;
    projected.remove_private_performance();
    projected.name = "Edited".into();
    storage::edit(ws, "book", |fresh| {
        reset_moved_checks(&mut projected, fresh);
        *fresh = projected;
    }).unwrap();
    book.name = "Edited".into();
    assert_eq!(storage::load(ws, "book").unwrap(), book);

    let dir = ws.join("book");
    let file = dir.join("project.json");
    let bytes = fs::read(&file).unwrap();
    let revision = crate::app::project_revision_at(&dir).unwrap();
    for field in ["/director/annotations/0/intent/text", "/reading_revisions/b17@1"] {
        let mut bad = json!(book);
        *bad.pointer_mut(field).unwrap() = json!("");
        let invalid: SpeechProject = serde_json::from_value(bad).unwrap();
        assert!(storage::save(ws, "book", &invalid).is_err());
        assert_eq!(fs::read(&file).unwrap(), bytes);
        assert_eq!(crate::app::project_revision_at(&dir).unwrap(), revision);
    }
}

#[test]
fn history_roundtrip() {
    let input = history();
    let book: SpeechProject = serde_json::from_value(input.clone()).unwrap();
    assert_eq!(json!(book)["performance"], input["performance"]);
    let root = tempfile::tempdir().unwrap();
    storage::save(root.path(), "book", &book).unwrap();
    let reopened = storage::load(root.path(), "book").unwrap();
    assert_eq!(book, reopened);
    assert_eq!(reopened.reading_revisions["b17@1"].as_bytes(), TEXT.as_bytes());
    assert_eq!(json!(reopened)["performance"]["takes"][0]["seed"], u64::MAX.to_string());
    let b = reopened.blocks().next().unwrap();
    assert_eq!((approved_number(b), b.active), (Some(1), Some(2)));
    assert_eq!(status_for(&reopened, b, ""), "pending");
}

#[test]
fn inferred_text_never_authorizes_legacy_key_reuse() {
    for genuine in [false, true] {
        let root = tempfile::tempdir().unwrap();
        let paths = SpeechPaths {
            repo_root: root.path().into(), workspace: root.path().join("workspace"),
            voices_dir: root.path().join("voices"), models_root: root.path().join("models"),
        };
        let mut book: SpeechProject = serde_json::from_value(history()).unwrap();
        book.performance.as_mut().unwrap().bindings = None;
        book.settings.auto_stress = false;
        let engine = jobs::engine_tag(&paths, &book, "higgs");
        let key = indexed_key_v1(&book, &book.chapters[0].blocks[0], "base", &engine, 12.0, "", None);
        let b = book.block_mut("b17").unwrap();
        b.review.clear();
        b.approved_take = None;
        b.active = Some(1);
        b.takes[0] = Take {
            n: 1, file: "selected.wav".into(), engine, key: key.clone(),
            text: if genuine { TEXT.into() } else { String::new() },
            temperature: 1.0, top_k: 50, top_p: 0.95, ..Default::default()
        };
        let check = |project: &SpeechProject| {
            let block = &project.chapters[0].blocks[0];
            // key_for_text deliberately clears active, so it always reports the new synthesis key.
            let current = jobs::key_for_text(&paths, project, block, &block.text);
            assert_ne!(current, key);
            let selected = if genuine { &key } else { &current };
            assert_eq!(&jobs::keys_checked(&paths, project).unwrap()["b17"], selected);
            assert_eq!(&jobs::keys_cached(&paths, project)["b17"], selected);
            assert_eq!(status_for(project, block, selected), if genuine { "ready" } else { "stale" });
        };
        let mut plain = book.clone();
        plain.remove_private_performance();
        check(&plain);
        storage::save(&paths.workspace, "book", &plain).unwrap();
        for text in [TEXT, "Changed", TEXT, TEXT] {
            let mut update = book.clone();
            update.block_mut("b17").unwrap().text = text.into();
            let response = storage::edit(&paths.workspace, "book", |was| {
                reset_moved_checks(&mut update, was);
                *was = update;
                was.clone()
            }).unwrap();
            let saved = storage::load(&paths.workspace, "book").unwrap();
            assert_eq!(response, saved);
            let take = &saved.chapters[0].blocks[0].takes[0];
            assert_eq!(take.text, TEXT);
            assert_eq!(take.text_inferred, !genuine);
            if text == TEXT {
                check(&response);
                check(&saved);
            }
        }
    }
}

#[test]
fn legacy_keys() {
    let root = tempfile::tempdir().unwrap();
    let paths = SpeechPaths {
        repo_root: root.path().into(),
        workspace: root.path().join("workspace"),
        voices_dir: root.path().join("voices"),
        models_root: root.path().join("models"),
    };
    let mut book: SpeechProject = serde_json::from_str(LEGACY).unwrap();
    book.dictionary.push(crate::text::pron_dict::Entry {
        id: "rule".into(), find: "there".into(), say: "here".into(), ..Default::default()
    });
    let keys = jobs::keys_checked(&paths, &book).unwrap();
    storage::save(&paths.workspace, "book", &book).unwrap();
    let file = paths.workspace.join("book/project.json");
    let plain: Value = serde_json::from_slice(&fs::read(&file).unwrap()).unwrap();
    assert!(plain.get("performance").is_none() && plain.get("reading_revisions").is_none());
    let mut empty = plain.clone();
    empty["performance"] = json!({"schema":1,"bindings":[]});
    empty["reading_revisions"] = json!({});
    for input in [&plain, &empty] {
        let bytes = serde_json::to_vec(input).unwrap();
        fs::write(&file, &bytes).unwrap();
        let loaded = storage::load(&paths.workspace, "book").unwrap();
        assert_eq!(fs::read(&file).unwrap(), bytes);
        assert_eq!(json!(loaded), json!(book));
        assert_eq!(jobs::keys_checked(&paths, &loaded).unwrap(), keys);
        let b = &loaded.chapters[1].blocks[0];
        assert_eq!(continuation_source(&loaded, b).unwrap().0.id, "b1");
        assert_eq!(jobs::key_for_text(&paths, &loaded, b, &b.text), keys[&b.id]);
        storage::save(&paths.workspace, "book", &loaded).unwrap();
        assert_eq!(serde_json::from_slice::<Value>(&fs::read(&file).unwrap()).unwrap(), plain);
    }
    let mut old = plain;
    old["settings"]["max_stretch"] = json!(3);
    fs::write(&file, serde_json::to_vec(&old).unwrap()).unwrap();
    let loaded = storage::load(&paths.workspace, "book").unwrap();
    assert!(crate::speech::validate(&loaded).is_err());
}

fn reject(pointer: &str, value: Value) {
    let mut input = history();
    *input.pointer_mut(pointer).unwrap() = value;
    let root = tempfile::tempdir().unwrap();
    let file = root.path().join("book/project.json");
    fs::create_dir(file.parent().unwrap()).unwrap();
    let bytes = serde_json::to_vec(&input).unwrap();
    fs::write(&file, &bytes).unwrap();
    assert!(storage::load(root.path(), "book").is_err(), "{pointer}");
    assert_eq!(fs::read(&file).unwrap(), bytes);
    if let Ok(book) = serde_json::from_value::<SpeechProject>(input) {
        let valid = serde_json::to_vec(&history()).unwrap();
        fs::write(&file, &valid).unwrap();
        storage::load(root.path(), "book").unwrap();
        assert!(storage::save(root.path(), "book", &book).is_err(), "{pointer}");
        assert_eq!(fs::read(&file).unwrap(), valid);
    }
}

#[test]
fn nulls() {
    reject("/performance", Value::Null);
    reject("/performance/bindings/0/focus", Value::Null);
    reject("/reading_revisions", Value::Null);
}

#[test]
fn wire_shape() {
    reject("/performance/bindings/0/focus/0", json!([9,11,"Да"]));
    reject("/performance/schema", json!(2));
    reject("/performance/bindings/0/mode", json!("new"));
    reject("/performance/takes/0/take", json!(1.5));
    reject("/performance", json!({"schema":1,"extra":true}));
}

#[test]
fn broken_links() {
    reject("/performance/takes/0/planId", json!("missing"));
    reject("/performance/bindings/0/styleRev", json!("contained@2"));
    reject("/performance/plans/0/snapshot/selected/approved", json!(3));
    reject("/performance/characters/0/speaker", json!("B"));
    reject("/performance/scenes/0/changes/0/moodId", json!("missing"));
    reject("/performance/scenes/0/chapter", json!("unknown"));
}

#[test]
fn exact_digest() {
    reject("/reading_revisions/b17@1", json!(TEXT.replace("e\u{301}", "é")));
    reject("/reading_revisions/b17@1", json!(TEXT.replace("\r\n", "\n")));
    reject("/performance/samples/0/reading/digest", json!(digest("中文")));
}

#[test]
fn revision_keys() {
    reject("/performance/samples/0/reading/rev", json!(0));
    reject("/reading_revisions", json!({"b17@1":TEXT,"b17@0":TEXT}));
    reject("/reading_revisions", json!({"b17@1":TEXT,"engine_text@1":"private"}));
}

#[test]
fn duplicate_ids() {
    let role = history()["performance"]["characters"][0].clone();
    reject("/performance/characters", json!([role,role]));
}

#[test]
fn boundaries() {
    reject("/performance/bindings/0/focus/0/from", json!(10));
    reject("/performance/bindings/0/pauses/0/after", json!(15));
    reject("/performance/samples/0/audio/to", json!(48));
    reject("/performance/plans/0/rangeMap/nu/steps/0/src", json!([1,0]));
}

#[test]
fn nonfinite_edit() {
    let mut book: SpeechProject = serde_json::from_value(history()).unwrap();
    let doc = book.performance.as_mut().unwrap();
    doc.bindings.as_mut().unwrap()[0].intensity = Some(f64::NAN);
    assert!(crate::speech::validate(&book).is_err());
}

#[test]
fn direct_save_preserves_incompatible_disk_document() {
    let root = tempfile::tempdir().unwrap();
    let book: SpeechProject = serde_json::from_value(history()).unwrap();
    storage::save(root.path(), "book", &book).unwrap();
    let stale = storage::load(root.path(), "book").unwrap();
    let file = root.path().join("book/project.json");
    let mut incompatible = history();
    incompatible["performance"]["schema"] = json!(2);
    incompatible["performance"]["unknown"] = json!("preserve");
    let bytes = serde_json::to_vec(&incompatible).unwrap();
    fs::write(&file, &bytes).unwrap();
    for incoming in [&stale, &SpeechProject::default()] {
        assert!(storage::save(root.path(), "book", incoming).is_err());
        assert_eq!(fs::read(&file).unwrap(), bytes);
    }
}

#[test]
fn bound_preparation() {
    let mut input = history();
    input["performance"]["bindings"][0]["reading"]["preparedDigest"] = json!(digest("new preparation"));
    let mut book: SpeechProject = serde_json::from_value(input).unwrap();
    let root = tempfile::tempdir().unwrap();
    storage::save(root.path(), "book", &book).unwrap();
    let before = storage::load(root.path(), "book").unwrap();
    book.performance.as_mut().unwrap().takes = None;
    assert!(storage::save(root.path(), "book", &book).unwrap_err().contains("current reading"));
    assert_eq!(storage::load(root.path(), "book").unwrap(), before);
}

#[test]
fn projected_own_reference() {
    let mut input = history();
    input["settings"] = json!({"engine":"qwen3-tts", "voice":"voice-1"});
    input["chapters"][0]["blocks"][0]["own_ref"] = json!({"file":"private.wav","text":"private"});
    input["performance"]["takes"] = json!([]);
    let plan = &mut input["performance"]["plans"][0];
    plan["snapshot"]["transition"]["source"] = json!("own_ref");
    plan["referencePolicy"]["source"] = json!("own_ref");
    let prior: SpeechProject = serde_json::from_value(input.clone()).unwrap();
    let root = tempfile::tempdir().unwrap();
    storage::save(root.path(), "book", &prior).unwrap();
    input.as_object_mut().unwrap().remove("performance");
    input.as_object_mut().unwrap().remove("reading_revisions");
    input["chapters"][0]["blocks"][0].as_object_mut().unwrap().remove("own_ref");
    input["name"] = json!("renamed");
    let mut edited: SpeechProject = serde_json::from_value(input).unwrap();
    storage::edit(root.path(), "book", |was| {
        reset_moved_checks(&mut edited, was);
        *was = edited;
    }).unwrap();
    let mut expected = prior;
    expected.name = "renamed".into();
    assert_eq!(storage::load(root.path(), "book").unwrap(), expected);
}

#[test]
fn replaced_recording_cannot_inherit_history() {
    let root = tempfile::tempdir().unwrap();
    let file = root.path().join("book/project.json");
    let mut prior: SpeechProject = serde_json::from_value(history()).unwrap();
    prior.block_mut("b17").unwrap().takes[0].file = "original.wav".into();
    let take = &mut prior.block_mut("b17").unwrap().takes[0];
    take.text = TEXT.into();
    take.spoken_text = Some("original words".into());
    take.spoken_lang = Some("ru".into());
    storage::save(root.path(), "book", &prior).unwrap();
    let before = fs::read(&file).unwrap();
    for field in ["file", "source", "created", "bytes", "text", "spoken_text", "spoken_lang", "words", "language"] {
        let mut edited = prior.clone();
        let take = &mut edited.block_mut("b17").unwrap().takes[0];
        match field {
            "file" => take.file = "replacement.wav".into(),
            "source" => take.source = "own".into(),
            "created" => take.created += 1,
            "bytes" => take.bytes += 1,
            "text" => take.text.clear(),
            "spoken_text" => take.spoken_text = None,
            "spoken_lang" => take.spoken_lang = None,
            "words" => take.spoken_text = Some("different".into()),
            "language" => take.spoken_lang = Some("zh".into()),
            _ => unreachable!(),
        }
        assert!(storage::save(root.path(), "book", &edited).unwrap_err().contains("replaced recording"));
        edited.performance = None;
        edited.reading_revisions.clear();
        let result = storage::edit(root.path(), "book", |was| {
            reset_moved_checks(&mut edited, was);
            *was = edited;
        });
        assert!(result.unwrap_err().contains("replaced recording"), "{field}");
        assert_eq!(fs::read(&file).unwrap(), before);
    }
    storage::edit(root.path(), "book", |book| {
        book.block_mut("b17").unwrap().takes[1].file = "unrelated.wav".into();
    }).unwrap();
}

#[test]
fn voice_rename_updates_pending_import_without_rekeying_the_check() {
    for with_history in [false, true] {
        let root = tempfile::tempdir().unwrap();
        let ws = root.path();
        let mut book: SpeechProject = serde_json::from_value(history()).unwrap();
        if !with_history { book.remove_private_performance(); }
        let block = book.block_mut("b17").unwrap();
        block.voice = Some("Old".into());
        let take = &mut block.takes[1];
        take.voice = "Old".into();
        take.file = "import.flac".into();
        take.key = "original".into();
        storage::save(ws, "book", &book).unwrap();
        let mut forged = book.clone();
        forged.block_mut("b17").unwrap().takes[1].voice = "New".into();
        assert!(storage::save(ws, "book", &forged).is_err());
        storage::edit(ws, "book", |fresh| {
            assert!(fresh.rename_voice("Old", "New"));
            fresh.block_mut("b17").unwrap().takes[1].key = "new-key".into();
        }).unwrap();
        let saved = storage::load(ws, "book").unwrap();
        let line = saved.blocks().next().unwrap();
        assert_eq!(line.voice.as_deref(), Some("New"));
        assert_eq!(line.takes[1].voice, "New");
        assert_eq!(line.takes[1].key, "original");
        assert_eq!(line.takes[1].pending_recording.as_deref(), Some("pending"));
        assert_eq!(saved.performance, book.performance);
    }
}

#[test]
fn pending_recording_keeps_its_job_key_until_confirmation_or_rollback() {
    for with_performance in [false, true] {
        for confirm in [false, true] {
            let root = tempfile::tempdir().unwrap();
            let ws = root.path();
            let mut book: SpeechProject = serde_json::from_value(history()).unwrap();
            if !with_performance {
                book.performance = None;
                book.reading_revisions.clear();
            }
            storage::save(ws, "book", &book).unwrap();
            let (original, queued) = storage::edit(ws, "book", |fresh| {
                let block = fresh.block_mut("b17").unwrap();
                let original = block.clone();
                block.text = "New recording".into();
                let queued = Take {
                    n: 3, file: "b17-3.flac".into(), source: "own".into(), key: "verified-key".into(),
                    pending_recording: Some("digest".into()), text: block.text.clone(),
                    duration: 2.0, native_speed: 1.0, ..Default::default()
                };
                block.takes.push(queued.clone());
                block.active = Some(3);
                jobs::clear_review(block);
                (original, queued)
            }).unwrap();
            for key in ["verified-key", "changed", ""] {
                storage::edit(ws, "book", |fresh| {
                    let mut incoming = fresh.clone();
                    incoming.block_mut("b17").unwrap().takes[2].key = key.into();
                    reset_moved_checks(&mut incoming, fresh);
                    *fresh = incoming;
                }).unwrap();
                let saved = storage::load(ws, "book").unwrap();
                let block = saved.blocks().next().unwrap();
                assert!(block.takes.contains(&queued));
                assert_eq!(status(block, &queued.key), "pending");
            }
            let dir = ws.join("book");
            let path = dir.join("project.json");
            let before = fs::read(&path).unwrap();
            let revision = crate::app::project_revision_at(&dir).unwrap();
            let pending = storage::load(ws, "book").unwrap();
            let mut trimmed = pending.clone();
            trimmed.block_mut("b17").unwrap().takes[2].cut = Some([0.1, 1.9]);
            assert!(storage::save(ws, "book", &trimmed).unwrap_err().contains("pending recording identity"));
            let error = storage::edit(ws, "book", |fresh| {
                reset_moved_checks(&mut trimmed, fresh);
                *fresh = trimmed;
            }).unwrap_err();
            assert!(error.contains("pending recording identity"), "{error}");
            assert_eq!(fs::read(&path).unwrap(), before);
            assert_eq!(crate::app::project_revision_at(&dir).unwrap(), revision);
            for (clear, verdict) in [(true, None), (true, Some(true)), (false, Some(false))] {
                let mut submitted = pending.clone();
                let take = &mut submitted.block_mut("b17").unwrap().takes[2];
                if clear {
                    take.pending_recording = None;
                }
                take.qc = verdict.map(|passed| crate::audio::qc::Check {
                    text_checked: true, passed, heard: queued.text.clone(), ..Default::default()
                });
                let error = storage::save(ws, "book", &submitted).unwrap_err();
                assert!(error.contains("recording verdict changed"), "{error}");
                assert_eq!(fs::read(&path).unwrap(), before);
                assert_eq!(crate::app::project_revision_at(&dir).unwrap(), revision);
            }
            let mut altered = storage::load(ws, "book").unwrap();
            altered.block_mut("b17").unwrap().takes[2].key = "changed".into();
            assert!(storage::save(ws, "book", &altered).unwrap_err().contains("pending recording identity"));
            let error = storage::edit(ws, "book", |fresh| *fresh = altered).unwrap_err();
            assert!(error.contains("pending recording identity"), "{error}");
            assert_eq!(fs::read(path).unwrap(), before);
            assert_eq!(crate::app::project_revision_at(&dir).unwrap(), revision);
            storage::edit(ws, "book", |fresh| {
                let block = fresh.block_mut("b17").unwrap();
                assert!(block.takes.contains(&queued));
                if confirm {
                    block.takes[2].pending_recording = None;
                    block.takes[2].qc = Some(crate::audio::qc::Check {
                        text_checked: true, passed: true, heard: block.text.clone(), ..Default::default()
                    });
                } else {
                    *block = original;
                }
            }).unwrap();
            let saved = storage::load(ws, "book").unwrap();
            let block = saved.blocks().next().unwrap();
            if confirm {
                assert_eq!(status(block, &queued.key), "ready");
                let revision = crate::app::project_revision_at(&dir).unwrap();
                let accepted = fs::read(dir.join("project.json")).unwrap();
                let error = storage::save(ws, "book", &pending).unwrap_err();
                assert!(error.contains("recording verdict changed"), "{error}");
                assert_eq!(fs::read(dir.join("project.json")).unwrap(), accepted);
                assert_eq!(crate::app::project_revision_at(&dir).unwrap(), revision);
                let mut trimmed = saved.clone();
                let take = &mut trimmed.block_mut("b17").unwrap().takes[2];
                take.cut = Some([0.1, 1.9]);
                take.qc = None;
                storage::save(ws, "book", &trimmed).unwrap();
                let loaded = storage::load(ws, "book").unwrap();
                let take = &loaded.blocks().next().unwrap().takes[2];
                assert_eq!(take.cut, Some([0.1, 1.9]));
                assert!(take.qc.is_none());
            } else {
                assert_eq!(approved_number(block), Some(1));
                assert_eq!(block.takes.len(), 2);
                assert_eq!(saved.performance, book.performance);
                assert_eq!(saved.reading_revisions, book.reading_revisions);
            }
        }
    }
}

#[test]
fn only_internal_replacement_can_reuse_an_unreferenced_import_slot() {
    for pending in [true, false] {
        for historical in [true, false] {
            let root = tempfile::tempdir().unwrap();
            let ws = root.path();
            let mut book: SpeechProject = serde_json::from_value(history()).unwrap();
            if !historical {
                book.performance = None;
                book.reading_revisions.clear();
            }
            let block = book.block_mut("b17").unwrap();
            block.active = Some(1);
            let take = &mut block.takes[0];
            take.source = "own".into();
            take.file = "b17-1.flac".into();
            take.duration = 2.0;
            take.text = TEXT.into();
            if pending {
                take.pending_recording = Some("digest".into());
            } else {
                take.qc = Some(crate::audio::qc::Check { passed: false, ..Default::default() });
            }
            if pending && historical {
                let error = storage::save(ws, "book", &book).unwrap_err();
                assert!(error.contains("pending recording"), "{error}");
                assert!(!ws.join("book/project.json").exists());
                continue;
            }
            storage::save(ws, "book", &book).unwrap();
            let dir = ws.join("book");
            let file = dir.join("project.json");
            let before = fs::read(&file).unwrap();
            let revision = crate::app::project_revision_at(&dir).unwrap();
            let mut relabeled = storage::load(ws, "book").unwrap();
            relabeled.block_mut("b17").unwrap().takes[0].source = "ab".into();
            assert!(storage::save(ws, "book", &relabeled).is_err());
            let error = storage::edit(ws, "book", |fresh| {
                reset_moved_checks(&mut relabeled, fresh);
                *fresh = relabeled;
            }).unwrap_err();
            assert!(error.contains("inconsistent metadata"), "{error}");
            assert_eq!(fs::read(&file).unwrap(), before);
            assert_eq!(crate::app::project_revision_at(&dir).unwrap(), revision);
            for source in ["own", "ab"] {
                let mut replacement = storage::load(ws, "book").unwrap();
                replacement.block_mut("b17").unwrap().takes[0] = Take {
                    n: 1, file: "new.flac".into(), source: source.into(), duration: 1.0,
                    ..Default::default()
                };
                let error = storage::save(ws, "book", &replacement).unwrap_err();
                assert!(error.contains("approval refers to a replaced recording"), "{error}");
                assert_eq!(fs::read(&file).unwrap(), before);
                assert_eq!(crate::app::project_revision_at(&dir).unwrap(), revision);
                for editor in [true, false] {
                    let other = tempfile::tempdir().unwrap();
                    let workspace = other.path();
                    storage::save(workspace, "book", &book).unwrap();
                    let directory = workspace.join("book");
                    let path = directory.join("project.json");
                    let bytes = fs::read(&path).unwrap();
                    let prior = crate::app::project_revision_at(&directory).unwrap();
                    let result = storage::edit(workspace, "book", |fresh| {
                        let mut next = replacement.clone();
                        if editor {
                            reset_moved_checks(&mut next, fresh);
                            assert_eq!(approved_number(next.blocks().next().unwrap()), None);
                        }
                        *fresh = next;
                    });
                    if historical {
                        assert!(result.unwrap_err().contains("replaced recording"));
                        assert_eq!(fs::read(&path).unwrap(), bytes);
                        assert_eq!(crate::app::project_revision_at(&directory).unwrap(), prior);
                    } else {
                        result.unwrap();
                        let saved = storage::load(workspace, "book").unwrap();
                        let block = saved.blocks().next().unwrap();
                        assert_eq!(block.takes[0].file, "new.flac");
                        assert_eq!(block.active, Some(1));
                        assert_eq!(approved_number(block), None);
                        assert!(block.review.is_empty() && !block.approved_take_inferred);
                        assert_eq!(status(block, "unmatched"), "stale");
                    }
                }
            }
            let result = storage::edit(ws, "book", |fresh| {
                fresh.block_mut("b17").unwrap().takes[0] = Take {
                    n: 1, file: "b17-1.flac".into(), source: "ab".into(), duration: 1.0,
                    ..Default::default()
                };
            });
            if historical {
                assert!(result.unwrap_err().contains("replaced recording"));
                assert_eq!(fs::read(&file).unwrap(), before);
                assert_eq!(crate::app::project_revision_at(&dir).unwrap(), revision);
            } else {
                result.unwrap();
                let saved = storage::load(ws, "book").unwrap();
                let block = saved.blocks().next().unwrap();
                assert_eq!(block.takes[0].source, "ab");
                assert_eq!(block.active, Some(1));
                assert_eq!(approved_number(block), None);
                assert!(block.takes[0].pending_recording.is_none());
                assert!(block.takes[0].qc.is_none());
            }
        }
    }
}

#[test]
fn full_editor_updates_cannot_complete_or_reset_recording_checks() {
    for pending in [true, false] {
        let mut prior: SpeechProject = serde_json::from_value(history()).unwrap();
        let take = &mut prior.block_mut("b17").unwrap().takes[1];
        take.file = "import.wav".into();
        take.key = "recorded".into();
        take.duration = 2.0;
        take.bytes = 400;
        if !pending {
            take.pending_recording = None;
        }
        take.qc = Some(crate::audio::qc::Check { passed: false, ..Default::default() });
        let expected = take.clone();
        let mut trimmed = prior.clone();
        let take = &mut trimmed.block_mut("b17").unwrap().takes[1];
        take.cut = Some([0.2, 1.8]);
        take.pending_recording = None;
        reset_moved_checks(&mut trimmed, &prior);
        let take = &trimmed.blocks().next().unwrap().takes[1];
        assert_eq!(take.cut, Some([0.2, 1.8]));
        assert_eq!(take.pending_recording, expected.pending_recording);
        assert!(take.qc.is_none());
        for with_performance in [true, false] {
            let root = tempfile::tempdir().unwrap();
            let mut stored = prior.clone();
            if !with_performance {
                stored.performance = None;
                stored.reading_revisions.clear();
            }
            storage::save(root.path(), "book", &stored).unwrap();
            let dir = root.path().join("book");
            let file = dir.join("project.json");
            let before = fs::read(&file).unwrap();
            let revision = crate::app::project_revision_at(&dir).unwrap();
            for field in ["bytes", "duration", "created", "source"] {
                let error = storage::edit(root.path(), "book", |fresh| {
                    let mut incoming = fresh.clone();
                    let take = &mut incoming.block_mut("b17").unwrap().takes[1];
                    take.pending_recording = None;
                    take.qc = None;
                    match field {
                        "bytes" => take.bytes += 1,
                        "duration" => take.duration += 1.0,
                        "created" => take.created += 1,
                        "source" => take.source.clear(),
                        _ => unreachable!(),
                    }
                    reset_moved_checks(&mut incoming, fresh);
                    *fresh = incoming;
                }).unwrap_err();
                assert!(error.contains("inconsistent metadata"), "{error}");
                assert_eq!(fs::read(&file).unwrap(), before);
                assert_eq!(crate::app::project_revision_at(&dir).unwrap(), revision);
            }
            for another_block in [false, true] {
                let error = storage::edit(root.path(), "book", |fresh| {
                    let mut incoming = fresh.clone();
                    let mut copy = expected.clone();
                    copy.pending_recording = None;
                    copy.qc = None;
                    copy.file = copy.file.to_uppercase();
                    if another_block {
                        incoming.chapters[0].blocks.push(Block {
                            id: "copy".into(), text: TEXT.into(), active: Some(copy.n),
                            takes: vec![copy], ..Default::default()
                        });
                    } else {
                        let block = incoming.block_mut("b17").unwrap();
                        copy.n = 3;
                        block.active = Some(copy.n);
                        block.takes[1] = copy;
                    }
                    reset_moved_checks(&mut incoming, fresh);
                    *fresh = incoming;
                }).unwrap_err();
                assert!(error.contains("renumbered unverified recording"), "{error}");
                assert_eq!(fs::read(&file).unwrap(), before);
                assert_eq!(crate::app::project_revision_at(&dir).unwrap(), revision);
            }
        }
        for replaced in [false, true] {
            let mut incoming = prior.clone();
            let take = &mut incoming.block_mut("b17").unwrap().takes[1];
            take.pending_recording = None;
            take.qc = None;
            if replaced {
                take.file = "replacement.wav".into();
                take.key = "new-key".into();
            }
            reset_moved_checks(&mut incoming, &prior);
            let block = incoming.blocks().next().unwrap();
            assert_eq!(approved_number(block), Some(1));
            if replaced {
                assert_eq!(block.takes[1].key, "new-key");
                assert!(block.takes[1].pending_recording.is_none());
                assert!(block.takes[1].qc.is_none());
            } else {
                assert_eq!(block.takes[1].pending_recording, expected.pending_recording);
                assert_eq!(block.takes[1].qc, expected.qc);
                assert_eq!(status(block, "recorded"), if pending { "pending" } else { "failed" });
            }
        }
    }
}

#[test]
fn projected_private_recordings() {
    for (pending, section) in [true, false].into_iter().flat_map(|pending| {
        ["omitted", "empty", "populated"].map(|section| (pending, section))
    }) {
        let root = tempfile::tempdir().unwrap();
        let mut prior: SpeechProject = serde_json::from_value(history()).unwrap();
        let block = prior.block_mut("b17").unwrap();
        for take in &mut block.takes {
            take.source = "own".into();
            take.file = format!("private-{}.wav", take.n);
            take.duration = 2.0;
            take.cut = Some([0.1, 1.8]);
            take.created = 31;
            take.bytes = 400;
            take.text = TEXT.into();
            take.key = "recorded".into();
            take.qc = Some(crate::audio::qc::Check { passed: false, ..Default::default() });
        }
        if !pending {
            block.takes[1].pending_recording = None;
        }
        storage::save(root.path(), "book", &prior).unwrap();
        let mut public = prior.clone().agent_package_copy().unwrap();
        assert!(public.performance.is_none());
        assert!(public.blocks().next().unwrap().takes.iter().all(|t| {
            t.file.is_empty() && t.key.is_empty() && t.qc.is_none() && t.pending_recording.is_none()
        }));
        public.name = "renamed".into();
        match section {
            "omitted" => {}
            "empty" => public.performance = Some(serde_json::from_value(json!({"schema":1})).unwrap()),
            "populated" => {
                public.performance.clone_from(&prior.performance);
                public.reading_revisions.clone_from(&prior.reading_revisions);
            }
            _ => unreachable!(),
        }
        storage::edit(root.path(), "book", |was| {
            reset_moved_checks(&mut public, was);
            *was = public;
        }).unwrap();
        let saved = storage::load(root.path(), "book").unwrap();
        assert_eq!(saved.performance.is_some(), section != "empty");
        let block = saved.blocks().next().unwrap();
        assert_eq!(block.takes, prior.blocks().next().unwrap().takes);
        assert_eq!(approved_number(block), Some(1));
        assert_eq!(status(block, "recorded"), if pending { "pending" } else { "failed" });
    }
}

#[test]
fn undo_explicit_replacement_requires_the_original_legacy_audio() {
    for history_enabled in [false, true] {
        let root = tempfile::tempdir().unwrap();
        let ws = root.path();
        let mut book: SpeechProject = serde_json::from_value(history()).unwrap();
        if !history_enabled { book.remove_private_performance(); }
        let line = book.block_mut("b17").unwrap();
        line.active = Some(1);
        line.approved_take = None;
        line.takes[0].file = "one.wav".into();
        line.takes[1].pending_recording = None;
        line.takes[1].file = "two.wav".into();
        storage::save(ws, "book", &book).unwrap();
        let legacy = storage::load(ws, "book").unwrap();
        let submit = |mut incoming: SpeechProject| storage::edit(ws, "book", |fresh| {
            reset_moved_checks(&mut incoming, fresh);
            *fresh = incoming;
        });
        let mut replacement = legacy.clone();
        let line = replacement.block_mut("b17").unwrap();
        line.active = Some(2);
        line.approved_take = Some(2);
        line.approved_take_inferred = false;
        submit(replacement).unwrap();
        let saved = storage::load(ws, "book").unwrap();
        assert_eq!(approved_number(&saved.chapters[0].blocks[0]), Some(2));
        let file = ws.join("book/project.json");
        let before = fs::read(&file).unwrap();
        let mut forged = legacy.clone();
        forged.block_mut("b17").unwrap().takes[0].file = "different.wav".into();
        assert!(submit(forged).is_err());
        assert!(storage::save(ws, "book", &legacy).is_err());
        assert_eq!(fs::read(&file).unwrap(), before);
        submit(legacy).unwrap();
        let restored = storage::load(ws, "book").unwrap();
        let line = &restored.chapters[0].blocks[0];
        assert_eq!(approved_number(line), Some(1));
        assert!(line.approved_take_inferred);
    }
}

#[test]
fn undo_correction_restores_only_the_same_inferred_recording() {
    for (with_history, review, trim) in [false, true].into_iter().flat_map(|history| {
        [(history, "fix", false), (history, "", false), (history, "", true)]
    }) {
        let root = tempfile::tempdir().unwrap();
        let ws = root.path();
        let mut book: SpeechProject = serde_json::from_value(history()).unwrap();
        if !with_history { book.remove_private_performance(); }
        let b = book.block_mut("b17").unwrap();
        b.active = Some(1);
        b.approved_take = None;
        if trim { b.takes[0].duration = 2.0; }
        storage::save(ws, "book", &book).unwrap();
        let legacy = storage::load(ws, "book").unwrap();
        assert!(legacy.blocks().next().unwrap().approved_take_inferred);
        let submit = |mut incoming: SpeechProject| storage::edit(ws, "book", |fresh| {
            reset_moved_checks(&mut incoming, fresh);
            *fresh = incoming;
        });
        let mut fix = legacy.clone();
        fix.block_mut("b17").unwrap().review = review.into();
        if trim { fix.block_mut("b17").unwrap().takes[0].cut = Some([0.1, 1.8]); }
        submit(fix).unwrap();
        let file = ws.join("book/project.json");
        let before = fs::read(&file).unwrap();
        if trim {
            let mut wrong_cut = legacy.clone();
            wrong_cut.block_mut("b17").unwrap().takes[0].cut = Some([0.2, 1.8]);
            assert!(submit(wrong_cut).is_err());
            assert_eq!(fs::read(&file).unwrap(), before);
        }
        for replacement in [false, true] {
            let mut invalid = legacy.clone();
            let b = invalid.block_mut("b17").unwrap();
            if replacement {
                b.takes[0].file = "other.wav".into();
            } else {
                b.active = Some(2);
                b.approved_take = Some(2);
            }
            assert!(submit(invalid).is_err());
            assert_eq!(fs::read(&file).unwrap(), before);
        }
        submit(legacy).unwrap();
        let saved = storage::load(ws, "book").unwrap();
        let block = saved.blocks().next().unwrap();
        assert_eq!(approved_number(block), Some(1));
        assert!(block.approved_take_inferred);
        assert_eq!(block.takes[0].cut, None);
    }
}

#[test]
fn snapshots_preserve_omitted_approval_without_overriding_explicit_decisions() {
    for section in ["absent", "empty", "history"] {
        for (pending, inferred) in [(false, false), (false, true), (true, false), (true, true)] {
            let root = tempfile::tempdir().unwrap();
            let ws = root.path();
            let mut book: SpeechProject = serde_json::from_value(history()).unwrap();
            if section != "history" {
                book.performance = None;
                book.reading_revisions.clear();
            }
            let block = book.block_mut("b17").unwrap();
            if inferred {
                block.approved_take = None;
                block.active = Some(1);
            }
            let second = &mut block.takes[1];
            second.file = "second.flac".into();
            second.key = "key".into();
            if !pending {
                second.pending_recording = None;
                second.qc = Some(crate::audio::qc::Check { passed: false, ..Default::default() });
            }
            storage::save(ws, "book", &book).unwrap();
            let mut legacy = storage::load(ws, "book").unwrap();
            if section == "empty" {
                legacy.performance = Some(serde_json::from_value(json!({"schema":1})).unwrap());
            }
            let submit = |mut incoming: SpeechProject| storage::edit(ws, "book", |fresh| {
                reset_moved_checks(&mut incoming, fresh);
                *fresh = incoming;
            });
            let block = legacy.block_mut("b17").unwrap();
            block.active = Some(2);
            block.approved_take = None;
            block.approved_take_inferred = false;
            storage::save(ws, "book", &legacy).unwrap();
            assert_eq!(storage::load(ws, "book").unwrap().blocks().next().unwrap().approved_take, Some(1));
            submit(legacy.clone()).unwrap();
            let saved = storage::load(ws, "book").unwrap();
            let block = saved.blocks().next().unwrap();
            assert_eq!(block.approved_take, Some(1));
            assert_eq!(block.approved_take_inferred, inferred);
            assert_eq!(status(block, "key"), if pending { "pending" } else { "failed" });

            let dir = ws.join("book");
            let file = dir.join("project.json");
            let before = fs::read(&file).unwrap();
            let revision = crate::app::project_revision_at(&dir).unwrap();
            for change in ["removed", "replaced", "misattributed"] {
                let mut invalid = legacy.clone();
                let block = invalid.block_mut("b17").unwrap();
                match change {
                    "removed" => { block.takes.remove(0); }
                    "replaced" => block.takes[0].file = "replacement.wav".into(),
                    "misattributed" => {
                        block.approved_take = Some(2);
                        block.approved_take_inferred = true;
                        assert!(submit(invalid.clone()).unwrap_err().contains("inconsistent inferred approval"));
                        assert_eq!(fs::read(&file).unwrap(), before);
                        assert_eq!(crate::app::project_revision_at(&dir).unwrap(), revision);
                    }
                    _ => unreachable!(),
                }
                assert!(storage::save(ws, "book", &invalid).is_err());
                assert_eq!(fs::read(&file).unwrap(), before);
                assert_eq!(crate::app::project_revision_at(&dir).unwrap(), revision);
            }
            if !pending {
                legacy.block_mut("b17").unwrap().approved_take = Some(2);
                storage::save(ws, "book", &legacy).unwrap();
                let explicit = storage::load(ws, "book").unwrap();
                assert_eq!(approved_number(explicit.blocks().next().unwrap()), Some(2));
                let mut first = saved;
                let block = first.block_mut("b17").unwrap();
                block.active = Some(1);
                block.approved_take_inferred = false;
                storage::save(ws, "book", &first).unwrap();
                submit(legacy).unwrap();
                let explicit = storage::load(ws, "book").unwrap();
                assert_eq!(approved_number(explicit.blocks().next().unwrap()), Some(2));
            }
        }
    }
}

#[test]
fn empty_performance_does_not_freeze_unreferenced_transcripts() {
    let root = tempfile::tempdir().unwrap();
    let paths = SpeechPaths {
        repo_root: root.path().into(), workspace: root.path().join("workspace"),
        voices_dir: root.path().join("voices"), models_root: root.path().join("models"),
    };
    let mut plain = from_lines("Book", "First.\nSecond.", "Narrator");
    plain.settings.continuation = true;
    let line = &mut plain.chapters[0].blocks[0];
    line.active = Some(1);
    line.takes.push(Take {
        n: 1, file: "first.wav".into(), duration: 2.0, native_speed: 1.0,
        text: line.text.clone(), text_inferred: true, ..Default::default()
    });
    let expected = serde_json::to_value(&plain).unwrap();
    let keys = jobs::keys_checked(&paths, &plain).unwrap();
    for pid in ["absent", "empty"] {
        let dir = paths.workspace.join(pid);
        fs::create_dir_all(&dir).unwrap();
        let mut input = expected.clone();
        if pid == "empty" {
            input["performance"] = json!({"schema":1,"bindings":[]});
        }
        fs::write(dir.join("project.json"), serde_json::to_vec(&input).unwrap()).unwrap();
        let loaded = storage::load(&paths.workspace, pid).unwrap();
        assert_eq!(serde_json::to_value(&loaded).unwrap(), expected);
        assert_eq!(jobs::keys_checked(&paths, &loaded).unwrap(), keys);
        storage::save(&paths.workspace, pid, &loaded).unwrap();
        let reopened = storage::load(&paths.workspace, pid).unwrap();
        assert_eq!(serde_json::to_value(&reopened).unwrap(), expected);
        assert_eq!(jobs::keys_checked(&paths, &reopened).unwrap(), keys);
    }
    let mut populated: SpeechProject = serde_json::from_value(history()).unwrap();
    let unrelated = plain.chapters.remove(0);
    let id = unrelated.blocks[0].id.clone();
    populated.chapters.push(unrelated);
    freeze_selected_sources(&mut populated);
    assert!(populated.block_mut(&id).unwrap().takes[0].spoken_text.is_none());
}

#[test]
fn empty_section_allows_reference_removal() {
    let root = tempfile::tempdir().unwrap();
    let dir = root.path().join("book");
    fs::create_dir(&dir).unwrap();
    let input = json!({"kind":"speech","performance":{"schema":1},
        "chapters":[{"id":"c","blocks":[{"id":"b","text":"Text","own_ref":{"file":"original.wav"}}]}]});
    fs::write(dir.join("project.json"), input.to_string()).unwrap();
    storage::edit(root.path(), "book", |was| {
        assert!(was.performance.is_some());
        let mut body = json!(was);
        assert!(body.get("performance").is_none());
        body["chapters"][0]["blocks"][0]["own_ref"] = Value::Null;
        let mut edited = serde_json::from_value(body).unwrap();
        reset_moved_checks(&mut edited, was);
        *was = edited;
    }).unwrap();
    assert!(storage::load(root.path(), "book").unwrap().blocks().next().unwrap().own_ref.is_none());
}

#[test]
fn reference_presence_on_update() {
    for section in ["absent", "empty", "populated"] {
        let mut input = history();
        if section != "populated" {
            input.as_object_mut().unwrap().remove("reading_revisions");
            input.as_object_mut().unwrap().remove("performance");
            if section == "empty" {
                input["performance"] = json!({"schema":1});
            }
        }
        input["chapters"][0]["blocks"][0]["own_ref"] = json!({"file":"original.wav"});
        let prior: SpeechProject = serde_json::from_value(input).unwrap();
        let mut projected = prior.clone().agent_package_copy().unwrap();
        assert!(projected.blocks().next().unwrap().own_ref.is_none());
        projected.name = "renamed".into();
        reset_moved_checks(&mut projected, &prior);
        assert_eq!(projected.blocks().next().unwrap().own_ref, prior.blocks().next().unwrap().own_ref);
        let mut body = json!(prior);
        body["chapters"][0]["blocks"][0]["own_ref"] = Value::Null;
        for omit in [false, true] {
            if omit {
                body.as_object_mut().unwrap().remove("performance");
                body.as_object_mut().unwrap().remove("reading_revisions");
            }
            let mut cleared = serde_json::from_value(body.clone()).unwrap();
            reset_moved_checks(&mut cleared, &prior);
            assert!(cleared.blocks().next().unwrap().own_ref.is_none(), "{section}");
            cleared.validate_performance().unwrap();
        }
    }
}

#[test]
fn redo_reference_removal() {
    for with_performance in [false, true] {
        let root = tempfile::tempdir().unwrap();
        let mut original: SpeechProject = serde_json::from_value(history()).unwrap();
        if !with_performance {
            original.remove_private_performance();
        }
        original.block_mut("b17").unwrap().own_ref = Some(OwnRef {
            file: "original.wav".into(), ..Default::default()
        });
        storage::save(root.path(), "book", &original).unwrap();
        let update = |body: Value| {
            let mut edited: SpeechProject = serde_json::from_value(body).unwrap();
            let saved = storage::edit(root.path(), "book", |was| {
                reset_moved_checks(&mut edited, was);
                *was = edited;
                was.clone()
            }).unwrap();
            with_status(&saved, &BTreeMap::new())
        };
        let undo = with_status(&original, &BTreeMap::new());
        let mut clear = undo.clone();
        clear["chapters"][0]["blocks"][0]["own_ref"] = Value::Null;
        let redo = update(clear);
        let cleared = storage::load(root.path(), "book").unwrap();
        let key = |book: &SpeechProject| synth_key(book, book.blocks().next().unwrap(), "v", "higgs", 12.0, "");
        assert_ne!(key(&cleared), key(&original));
        assert!(json!(cleared)["chapters"][0]["blocks"][0].get("own_ref").is_none());
        update(undo);
        assert_eq!(key(&storage::load(root.path(), "book").unwrap()), key(&original));
        update(redo);
        assert_eq!(storage::load(root.path(), "book").unwrap(), cleared);
    }
}

#[test]
fn historical_selections_cannot_pin_an_unverified_import() {
    for (field, file) in ["active", "approved", "pinned"].into_iter()
        .flat_map(|field| ["", "pending.wav"].map(|file| (field, file)))
    {
        let root = tempfile::tempdir().unwrap();
        let mut input = history();
        input["chapters"][0]["blocks"][0]["takes"][1]["file"] = json!(file);
        let book: SpeechProject = serde_json::from_value(input.clone()).unwrap();
        storage::save(root.path(), "book", &book).unwrap();
        let path = root.path().join("book/project.json");
        let before = fs::read(&path).unwrap();
        input["performance"]["plans"][0]["snapshot"]["selected"][field] = json!(2);
        let mut submitted: SpeechProject = serde_json::from_value(input).unwrap();
        assert!(storage::save(root.path(), "book", &submitted).is_err());
        assert!(storage::edit(root.path(), "book", |fresh| {
            reset_moved_checks(&mut submitted, fresh);
            *fresh = submitted;
        }).is_err());
        assert_eq!(fs::read(&path).unwrap(), before);
    }
}

#[test]
fn selection_only_recording_identity() {
    for selection in ["active", "approved", "pinned"] {
        let root = tempfile::tempdir().unwrap();
        let mut input = history();
        input["performance"]["plans"][0]["snapshot"]["selected"][selection] = json!(2);
        input["chapters"][0]["blocks"][0]["takes"][1].as_object_mut().unwrap().remove("pending_recording");
        let book: SpeechProject = serde_json::from_value(input).unwrap();
        storage::save(root.path(), "book", &book).unwrap();
        let file = root.path().join("book/project.json");
        let before = fs::read(&file).unwrap();
        let result = storage::edit(root.path(), "book", |project| {
            project.block_mut("b17").unwrap().takes[1].file = "different.wav".into();
        });
        assert!(result.unwrap_err().contains("replaced recording"), "{selection}");
        assert_eq!(fs::read(&file).unwrap(), before);
    }
}

#[test]
fn projected_update() {
    let prior: SpeechProject = serde_json::from_value(history()).unwrap();
    let mut public = json!(prior);
    for field in ["performance", "reading_revisions"] {
        public.as_object_mut().unwrap().remove(field);
    }
    public["name"] = json!("new");
    let mut edited: SpeechProject = serde_json::from_value(public).unwrap();
    reset_moved_checks(&mut edited, &prior);
    assert_eq!(edited.performance, prior.performance);
    assert_eq!(edited.reading_revisions, prior.reading_revisions);
    assert_eq!(edited.name, "new");
    crate::speech::validate(&edited).unwrap();
}

#[test]
fn duplicate_properties() {
    let root = tempfile::tempdir().unwrap();
    let file = root.path().join("book/project.json");
    fs::create_dir(file.parent().unwrap()).unwrap();
    let raw = history().to_string();
    for (key, wrong) in [("schema", "2"), ("b17@1", "\"private\""), ("pace", "1")] {
        let field = format!("\"{key}\":");
        let bad = raw.replacen(&field, &format!("{field}{wrong},{field}"), 1);
        fs::write(&file, &bad).unwrap();
        let error = storage::load(root.path(), "book").unwrap_err();
        assert!(error.contains("duplicate performance field"), "{error}");
        assert!(serde_json::from_str::<SpeechProject>(&bad).is_err());
        let collapsed: Value = serde_json::from_str(&bad).unwrap();
        assert_eq!(collapsed, history());
        let mut project = serde_json::from_value(collapsed).unwrap();
        let error = storage::attach_dictionary(root.path(), "book", &mut project).unwrap_err();
        assert!(error.contains("duplicate performance field"), "{error}");
        assert_eq!(fs::read_to_string(&file).unwrap(), bad);
    }
}

#[test]
fn stored_null_reference_does_not_make_a_plain_line_special() {
    let root = tempfile::tempdir().unwrap();
    let dir = root.path().join("book");
    fs::create_dir(&dir).unwrap();
    let raw = json!({"kind":"speech","chapters":[{"id":"c","blocks":[
        {"id":"b","speaker":"A","text":"Hello","own_ref":null}
    ]}]});
    fs::write(dir.join("project.json"), raw.to_string()).unwrap();
    let stored = storage::load(root.path(), "book").unwrap();
    let plain = Block { id: "b".into(), speaker: "A".into(), text: "Hello".into(), ..Default::default() };
    assert_eq!(stored.chapters[0].blocks[0], plain);
    let request: SpeechProject = serde_json::from_value(raw).unwrap();
    assert_eq!(request.chapters[0].blocks[0], plain);
    assert!(request.chapters[0].blocks[0].own_ref_cleared);
    assert!(!stored.chapters[0].blocks[0].own_ref_cleared);
}

#[test]
fn restored_duplicate_schema() {
    let root = tempfile::tempdir().unwrap();
    let dir = root.path().join("book");
    let file = dir.join("project.json");
    let bytes = br#"{"kind":"speech","chapters":[],"performance":{"schema":2,"schema":1}}"#;
    let error = crate::AppState::restore_with_revision(&dir, || {
        fs::create_dir(&dir).unwrap();
        fs::write(&file, bytes).unwrap();
        Ok(())
    }).unwrap_err();
    assert!(error.contains("duplicate performance field"), "{error}");
    assert_eq!(fs::read(file).unwrap(), bytes.as_slice());
}

#[tokio::test]
async fn snapshot_duplicate_schema() {
    use axum::extract::{Path, State};
    let root = tempfile::tempdir().unwrap();
    let state = crate::AppState::new(root.path());
    let dir = state.workspace.join("book");
    fs::create_dir_all(&dir).unwrap();
    let file = dir.join("project.json");
    let bytes = br#"{"kind":"speech","chapters":[],"performance":{"schema":2,"schema":1}}"#;
    fs::write(&file, bytes).unwrap();
    let response = crate::speech::http::get(State(state), Path("book".into())).await;
    assert!(response.status().is_server_error());
    let body = axum::body::to_bytes(response.into_body(), 16384).await.unwrap();
    assert!(std::str::from_utf8(&body).unwrap().contains("duplicate performance field"));
    assert_eq!(fs::read(file).unwrap(), bytes.as_slice());
}

#[test]
fn restore_duplicate_empty_revisions() {
    let root = tempfile::tempdir().unwrap();
    let dir = root.path().join("book");
    let file = dir.join("project.json");
    let bytes = br#"{"kind":"speech","chapters":[],"reading_revisions":{"b@1":"text"},"reading_revisions":{}}"#;
    let error = crate::AppState::restore_with_revision(&dir, || {
        fs::create_dir(&dir).unwrap();
        fs::write(&file, bytes).unwrap();
        Ok(())
    }).unwrap_err();
    assert!(error.contains("duplicate field") && error.contains("reading_revisions"), "{error}");
    assert_eq!(fs::read(file).unwrap(), bytes.as_slice());
}

#[tokio::test]
async fn snapshot_empty_revisions() {
    use axum::extract::{Path, State};
    let root = tempfile::tempdir().unwrap();
    let state = crate::AppState::new(root.path());
    let dir = state.workspace.join("book");
    fs::create_dir_all(&dir).unwrap();
    let file = dir.join("project.json");
    for (raw, valid) in [
        (r#"{"kind":"speech","chapters":[]}"#, true),
        (r#"{"kind":"speech","chapters":[],"reading_revisions":{}}"#, true),
        (r#"{"kind":"speech","chapters":[],"reading_revisions":{"b@1":"text"},"reading_revisions":{}}"#, false),
    ] {
        fs::write(&file, raw).unwrap();
        assert_eq!(storage::load(&state.workspace, "book").is_ok(), valid);
        let response = crate::speech::http::get(State(state.clone()), Path("book".into())).await;
        assert_eq!(response.status().is_success(), valid, "{raw}");
        assert_eq!(fs::read_to_string(&file).unwrap(), raw);
    }
}

#[test]
fn positional_project() {
    let root = tempfile::tempdir().unwrap();
    let file = root.path().join("book/project.json");
    fs::create_dir(file.parent().unwrap()).unwrap();
    fs::write(&file, r#"["speech"]"#).unwrap();
    assert!(storage::edit(root.path(), "book", |book| book.name = "new".into()).is_err());
    assert_eq!(fs::read_to_string(file).unwrap(), r#"["speech"]"#);
}

#[test]
fn private_error() {
    let mut input = history();
    input["performance"]["samples"][0]["transcript"] = json!("private recording content");
    let error = serde_json::from_value::<SpeechProject>(input.clone()).unwrap_err().to_string();
    assert!(error.contains("performance") && !error.contains("private recording content"));
    let root = tempfile::tempdir().unwrap();
    fs::create_dir(root.path().join("book")).unwrap();
    fs::write(root.path().join("book/project.json"), input.to_string()).unwrap();
    let error = storage::load(root.path(), "book").unwrap_err();
    assert!(error.contains("performance") && !error.contains("private recording content"));
}

#[test]
fn sample_provenance() {
    let mut input = history();
    let mut sample = input["performance"]["samples"][0].clone();
    sample["reading"] = json!({"id":"engine_text","rev":1,"digest":digest("private")});
    input["performance"] = json!({"schema":1,"samples":[sample]});
    input["reading_revisions"] = json!({"engine_text@1":"private"});
    let book: SpeechProject = serde_json::from_value(input).unwrap();
    assert!(book.validate_performance().unwrap_err().contains("unverified sample"));
}

#[test]
fn copied_hash() {
    let mut plan = history()["performance"]["plans"][0].clone();
    plan["rangeMap"]["ue"]["dstHash"] = json!(digest("other"));
    plan["snapshot"]["reading"]["preparedDigest"] = json!(digest("other"));
    reject("/performance/plans/0", plan);
}

#[test]
fn insertion_owner() {
    let mut input = history();
    let plan = &mut input["performance"]["plans"][0];
    let hash = digest(&TEXT.replacen("Да", "Да!", 1));
    plan["snapshot"]["reading"]["preparedDigest"] = json!(hash);
    plan["rangeMap"]["ue"]["dstHash"] = json!(hash);
    plan["rangeMap"]["ue"]["steps"] = json!([
        {"src":[0,2],"dst":[0,2],"kind":"copy","rule":"identity"},
        {"src":[2,2],"dst":[2,3],"kind":"insert","rule":"mark","owner":[2,3]},
        {"src":[2,14],"dst":[3,15],"kind":"copy","rule":"identity"}
    ]);
    reject("/performance/plans/0", plan.clone());
    plan["rangeMap"]["ue"]["steps"][1]["owner"] = json!([0,2]);
    let language = &mut plan["snapshot"]["languagePlan"];
    language["segments"] = json!([{
        "from":0, "to":1, "expected":"Д", "textLang":language["textLang"],
        "speechLang":language["speechLang"], "profile":language["profile"]
    }]);
    reject("/performance/plans/0", plan.clone());
    plan["snapshot"]["languagePlan"]["segments"][0]["to"] = json!(2);
    plan["snapshot"]["languagePlan"]["segments"][0]["expected"] = json!("Да");
    serde_json::from_value::<SpeechProject>(input).unwrap().validate_performance().unwrap();
}

#[test]
fn grouped_copy_interiors_are_not_language_boundaries() {
    for stage in ["sn", "nu", "ue"] {
        let mut input = history();
        let plan = &mut input["performance"]["plans"][0];
        plan["rangeMap"][stage]["steps"] = json!([
            {"src":[0,2],"dst":[0,2],"kind":"copy","rule":"word","group":"unit"},
            {"src":[2,3],"dst":[2,3],"kind":"copy","rule":"space","group":"unit"},
            {"src":[3,14],"dst":[3,14],"kind":"copy","rule":"rest"}
        ]);
        let language = &mut plan["snapshot"]["languagePlan"];
        language["segments"] = json!([{
            "from":0, "to":1, "expected":"Д", "textLang":language["textLang"],
            "speechLang":language["speechLang"], "profile":language["profile"]
        }]);
        let split: SpeechProject = serde_json::from_value(input.clone()).unwrap();
        assert!(split.validate_performance().unwrap_err().contains("pronunciation group"), "{stage}");
        let steps = &mut input["performance"]["plans"][0]["rangeMap"][stage]["steps"];
        for i in 0..2 {
            steps[i].as_object_mut().unwrap().remove("group");
        }
        serde_json::from_value::<SpeechProject>(input).unwrap().validate_performance().unwrap();
    }
}

#[test]
fn grouped_owned_insertions() {
    let mut input = history();
    let plan = &mut input["performance"]["plans"][0];
    let language = &mut plan["snapshot"]["languagePlan"];
    language["segments"] = json!([{
        "from":0, "to":1, "expected":"Д", "textLang":language["textLang"],
        "speechLang":language["speechLang"], "profile":language["profile"]
    }]);
    let hash = digest(&TEXT.replacen("Д", "[Д]", 1));
    plan["snapshot"]["reading"]["preparedDigest"] = json!(hash);
    plan["rangeMap"]["ue"]["dstHash"] = json!(hash);
    plan["rangeMap"]["ue"]["steps"] = json!([
        {"src":[0,0],"dst":[0,1],"kind":"insert","rule":"prefix","owner":[0,1],"group":"unit"},
        {"src":[0,1],"dst":[1,2],"kind":"copy","rule":"letter","group":"unit"},
        {"src":[1,1],"dst":[2,3],"kind":"insert","rule":"suffix","owner":[0,1],"group":"unit"},
        {"src":[1,14],"dst":[3,16],"kind":"copy","rule":"rest"}
    ]);
    let valid: SpeechProject = serde_json::from_value(input.clone()).unwrap();
    valid.validate_performance().unwrap();
    let steps = &mut input["performance"]["plans"][0]["rangeMap"]["ue"]["steps"];
    steps[3]["group"] = json!("unit");
    let split: SpeechProject = serde_json::from_value(input).unwrap();
    assert!(split.validate_performance().unwrap_err().contains("pronunciation group"));
}

#[test]
fn ssml_boundaries_include_long_and_multiline_attributes() {
    for text in [
        "<speak xml:lang=\"en-US\" data-description=\"a long attribute before York\">Hello</speak>",
        "<prosody\n rate=\"slow\" title=\"York\">Hello</prosody>",
        "<break\n time=\"1s\" title=\"York\"/>Hello",
    ] {
        let mut input = history();
        let mut language = input["performance"]["plans"][0]["snapshot"]["languagePlan"].clone();
        let start = text.find("York").unwrap();
        language["segments"] = json!([{
            "from":start,"to":start+4,"expected":"York","textLang":language["textLang"],
            "speechLang":language["speechLang"],"profile":language["profile"]
        }]);
        let revision = json!({"id":"b17","rev":1,"digest":digest(text)});
        input["performance"] = json!({"schema":1,"bindings":[{
            "schema":1,"blockId":"b17","mode":"explicit","languagePlan":language,
            "reading":{"original":revision,"selected":revision,"approved":true,
                "requiresTranslation":false,"preparedDigest":digest(text)}
        }]});
        input["chapters"][0]["blocks"][0]["text"] = json!(text);
        input["reading_revisions"]["b17@1"] = json!(text);
        let book: SpeechProject = serde_json::from_value(input).unwrap();
        assert!(book.validate_performance().unwrap_err().contains("language plan"), "{text}");
    }
}

#[test]
fn ssml_pronunciation_groups_use_source_offsets() {
    for text in [
        "<speak>New  York</speak>",
        "<speak>😀 New\t<s>York</s></speak>",
        "<speak>York <sub alias=\"New\">N</sub> York</speak>",
        "<prosody rate=\"slow\">New  York</prosody>",
    ] {
        let mut input = history();
        let mut language = input["performance"]["plans"][0]["snapshot"]["languagePlan"].clone();
        let from = text[..text.rfind("York").unwrap()].chars().count();
        language["segments"] = json!([{
            "from":from, "to":from+4, "expected":"York", "textLang":language["textLang"],
            "speechLang":language["speechLang"], "profile":language["profile"]
        }]);
        let revision = json!({"id":"b17","rev":1,"digest":digest(text)});
        input["performance"] = json!({"schema":1,"bindings":[{
            "schema":1,"blockId":"b17","mode":"explicit","languagePlan":language,
            "reading":{"original":revision,"selected":revision,"approved":true,
                "requiresTranslation":false,"preparedDigest":digest(text)}
        }]});
        input["chapters"][0]["blocks"][0]["text"] = json!(text);
        input["reading_revisions"]["b17@1"] = json!(text);
        let mut book: SpeechProject = serde_json::from_value(input).unwrap();
        book.validate_performance().unwrap();
        book.dictionary.push(crate::text::pron_dict::Entry {
            id: "city".into(), find: "New York".into(), say: "city".into(), ..Default::default()
        });
        assert!(book.validate_performance().unwrap_err().contains("language plan"), "{text}");
        book.dictionary[0].find = "York".into();
        book.validate_performance().unwrap();
    }
}

fn dictionary_dependent_book() -> SpeechProject {
    let mut input = history();
    let mut language = input["performance"]["plans"][0]["snapshot"]["languagePlan"].clone();
    language["segments"] = json!([{
        "from":4, "to":8, "expected":"York", "textLang":language["textLang"],
        "speechLang":language["speechLang"], "profile":language["profile"]
    }]);
    let revision = json!({"id":"b17","rev":1,"digest":digest("New York")});
    input["performance"] = json!({"schema":1,"bindings":[{
        "schema":1,"blockId":"b17","mode":"explicit","languagePlan":language,
        "reading":{"original":revision,"selected":revision,"approved":true,
            "requiresTranslation":false,"preparedDigest":digest("New York")}
    }]});
    input["chapters"][0]["blocks"][0]["text"] = json!("New York");
    input["reading_revisions"]["b17@1"] = json!("New York");
    let mut book: SpeechProject = serde_json::from_value(input).unwrap();
    for find in ["New", "New York"] {
        book.dictionary.push(crate::text::pron_dict::Entry {
            id: find.into(), find: find.into(), say: "replacement".into(), ..Default::default()
        });
    }
    book
}

#[test]
fn plain_bound_line_requires_stable_identity_during_casting() {
    let root = tempfile::tempdir().unwrap();
    let ws = root.path();
    let mut book = dictionary_dependent_book();
    book.dictionary.clear();
    let plain = Block {
        id: "b17".into(), speaker: "A".into(), text: "New York".into(), ..Default::default()
    };
    book.chapters[0].blocks = vec![plain.clone()];
    storage::save(ws, "book", &book).unwrap();
    let dir = ws.join("book");
    let file = dir.join("project.json");
    let bytes = fs::read(&file).unwrap();
    let revision = crate::app::project_revision_at(&dir).unwrap();
    let cast = |id: &str| storage::edit(ws, "book", |fresh| {
        fresh.chapters[0].blocks = vec![Block {
            id: id.into(), direction: "Softly".into(), ..plain.clone()
        }];
    });
    assert!(cast("new-id").unwrap_err().contains("missing block"));
    assert_eq!(fs::read(&file).unwrap(), bytes);
    assert_eq!(crate::app::project_revision_at(&dir).unwrap(), revision);
    cast("b17").unwrap();
    let saved = storage::load(ws, "book").unwrap();
    assert_eq!(saved.performance, book.performance);
    assert_eq!(saved.reading_revisions, book.reading_revisions);
    assert_eq!(saved.chapters[0].blocks[0].direction, "Softly");
}

#[test]
fn interrupted_v1_recovery_revalidates_the_staged_dictionary() {
    let mut book = dictionary_dependent_book();
    book.validate_performance().unwrap();
    let rules = std::mem::take(&mut book.dictionary);
    storage::tests::check_interrupted_rollback(
        &serde_json::to_vec(&book).unwrap(), &serde_json::to_vec(&rules).unwrap(),
    );
}

#[test]
fn dictionary_precedence() {
    let mut book = dictionary_dependent_book();
    book.validate_performance().unwrap();
    book.dictionary.reverse();
    assert!(book.validate_performance().unwrap_err().contains("language plan"));

    let root = tempfile::tempdir().unwrap();
    let workspace = root.path().join("workspace");
    let mut global = book.dictionary.remove(0);
    global.id.clone_from(&book.dictionary[0].id);
    storage::save(&workspace, "book", &book).unwrap();
    book.dictionary.clear();
    storage::save(&workspace, "other", &book).unwrap();
    crate::text::pron_dict::save_global(root.path(), &[global]).unwrap();
    let local = storage::load(&workspace, "book").unwrap();
    assert!(local.performance.unwrap().bindings.unwrap()[0].language_plan.is_some());
    let file = workspace.join("other/project.json");
    let before = fs::read(&file).unwrap();
    assert!(book.validate_performance_in(Some(root.path()), None).unwrap_err().contains("language plan"));
    let reopened = storage::load(&workspace, "other").unwrap();
    book.performance.as_mut().unwrap().bindings.as_mut().unwrap()[0].language_plan = None;
    assert_eq!(reopened, book);
    assert_eq!(fs::read(&file).unwrap(), before);
    let book: SpeechProject = serde_json::from_slice(&before).unwrap();
    assert!(storage::save(&workspace, "new", &book).unwrap_err().contains("language plan"));
    storage::edit(&workspace, "other", |fresh| fresh.name = "Renamed".into()).unwrap();
    let stored: SpeechProject = serde_json::from_slice(&fs::read(&file).unwrap()).unwrap();
    assert_eq!(stored.performance, book.performance);
    let view = storage::load(&workspace, "other").unwrap();
    assert!(view.performance.as_ref().unwrap().bindings.as_ref().unwrap()[0].language_plan.is_none());
    storage::save(&workspace, "other", &view).unwrap();
    let wire = serde_json::to_vec(&view).unwrap();
    crate::text::pron_dict::save_global(root.path(), &[]).unwrap();
    storage::save(&workspace, "other", &view).unwrap();
    assert_eq!(storage::load(&workspace, "other").unwrap().performance, book.performance);
    storage::edit(&workspace, "other", |fresh| *fresh = view).unwrap();
    storage::edit(&workspace, "other", |fresh| {
        let mut submitted: SpeechProject = serde_json::from_slice(&wire).unwrap();
        reset_moved_checks(&mut submitted, fresh);
        *fresh = submitted;
    }).unwrap();
    assert!(!fs::read_to_string(&file).unwrap().contains("suspended_language_blocks"));
    let restored = storage::load(&workspace, "other").unwrap();
    assert_eq!(restored.name, "Renamed");
    assert_eq!(restored.performance, book.performance);
}

#[test]
fn frozen_dictionary() {
    let mut input = history();
    let language = &mut input["performance"]["plans"][0]["snapshot"]["languagePlan"];
    language["segments"] = json!([{
        "from":6, "to":8, "expected":"中文", "textLang":language["textLang"],
        "speechLang":language["speechLang"], "profile":language["profile"]
    }]);
    let current = language.clone();
    let mut book: SpeechProject = serde_json::from_value(input).unwrap();
    let mut bound = book.clone();
    bound.performance.as_mut().unwrap().bindings.as_mut().unwrap()[0].language_plan =
        Some(serde_json::from_value(current.clone()).unwrap());
    let separate = tempfile::tempdir().unwrap();
    let ws = separate.path().join("workspace");
    storage::save(&ws, "book", &bound).unwrap();
    book.dictionary.push(crate::text::pron_dict::Entry {
        id: "new".into(), find: "中文 Да".into(), say: "phrase".into(), ..Default::default()
    });
    crate::text::pron_dict::save_global(separate.path(), &book.dictionary).unwrap();
    bound.performance.as_mut().unwrap().bindings.as_mut().unwrap()[0].language_plan = None;
    assert_eq!(storage::load(&ws, "book").unwrap(), bound);
    let root = tempfile::tempdir().unwrap();
    crate::text::pron_dict::save_global(root.path(), &book.dictionary).unwrap();
    let workspace = root.path().join("workspace");
    storage::save(&workspace, "book", &book).unwrap();
    assert_eq!(storage::load(&workspace, "book").unwrap(), book);
    storage::save(root.path(), "book", &book).unwrap();
    assert_eq!(storage::load(root.path(), "book").unwrap(), book);
    book.performance.as_mut().unwrap().bindings.as_mut().unwrap()[0].language_plan =
        Some(serde_json::from_value(current).unwrap());
    assert!(book.validate_performance().unwrap_err().contains("language plan"));
}

#[test]
fn language_units() {
    let mut input = history();
    let language = &mut input["performance"]["plans"][0]["snapshot"]["languagePlan"];
    let segment = json!({
        "from":12, "to":13, "expected":"e", "textLang":language["textLang"],
        "speechLang":language["speechLang"], "profile":language["profile"]
    });
    language["segments"] = json!([segment]);
    reject("/performance/plans/0/snapshot/languagePlan", language.clone());
    language["segments"][0]["to"] = json!(14);
    language["segments"][0]["expected"] = json!("e\u{301}");
    let book: SpeechProject = serde_json::from_value(input).unwrap();
    book.validate_performance().unwrap();
}

#[test]
fn scene_integrity() {
    reject("/performance/scenes/0/changes/0/reset", json!(true));
    reject("/performance/scenes/0/changes", json!([]));
    let mut input = history();
    let mut second = input["performance"]["scenes"][0].clone();
    second["id"] = json!("next");
    second["transitions"] = json!([]);
    second["transitionDetails"] = json!([]);
    input["performance"]["scenes"].as_array_mut().unwrap().push(second);
    let book: SpeechProject = serde_json::from_value(input.clone()).unwrap();
    assert!(book.validate_performance().unwrap_err().contains("overlapping"));
    input["chapters"][0]["blocks"].as_array_mut().unwrap().push(json!({"id":"b18","speaker":"A","text":"Next"}));
    let scene = &mut input["performance"]["scenes"][1];
    scene["firstBlock"] = json!("b18");
    scene["lastBlock"] = json!("b18");
    scene["changes"] = json!([]);
    scene["transitions"] = json!(["change-1"]);
    let book: SpeechProject = serde_json::from_value(input).unwrap();
    assert!(book.validate_performance().unwrap_err().contains("duplicate transition"));
}

#[test]
fn scene_speakers() {
    let mut input = history();
    input["chapters"][0]["blocks"].as_array_mut().unwrap().push(json!({"id":"b18","speaker":"B","text":"Next"}));
    let scene = &mut input["performance"]["scenes"][0];
    scene["lastBlock"] = json!("b18");
    scene["transitionDetails"] = json!([]);
    let mut book: SpeechProject = serde_json::from_value(input).unwrap();
    assert!(book.validate_performance().unwrap_err().contains("not a participant"));
    book.block_mut("b18").unwrap().hidden = true;
    assert!(book.validate_performance().unwrap_err().contains("hidden scene endpoint"));
    book.block_mut("b18").unwrap().hidden = false;
    book.block_mut("b18").unwrap().speaker = "A".into();
    book.validate_performance().unwrap();
}

#[test]
fn deleted_conversion() {
    let mut book: SpeechProject = serde_json::from_value(history()).unwrap();
    let doc = book.performance.as_mut().unwrap();
    let sample = &mut doc.samples.as_mut().unwrap()[0];
    let available = sample.clone();
    sample.availability = types::Availability::Deleted;
    sample.asset_id = None;
    sample.transcript = None;
    sample.consent = false;
    let plan = &mut doc.plans.as_mut().unwrap()[0];
    plan.route = types::Route::VoiceConversion;
    plan.engine = "fixture-converter".into();
    plan.snapshot.reference_mode = types::Requested::Auto;
    plan.conversion = Some(types::Conversion {
        sample_id: sample.id.clone(), sample_rev: sample.rev, input: sample.audio.clone(),
        target: plan.reference_policy.take().unwrap().audio, voice_rev: 1,
        consent: true, storage: sample.storage, full_line: true, transcript_confirmed: true,
        graph_version: "1".into(), preparation_version: "1".into(), postprocess_version: "1".into(),
    });
    assert!(plan.check(Some(sample)).is_err());
    let mut unavailable = book.clone();
    unavailable.performance.as_mut().unwrap().plans.as_mut().unwrap()[0]
        .snapshot.transition.unavailable = Some(types::Reason::MissingVoice);
    assert!(unavailable.validate_performance().unwrap_err().contains("Inapplicable"));
    let root = tempfile::tempdir().unwrap();
    storage::save(root.path(), "book", &book).unwrap();
    assert_eq!(storage::load(root.path(), "book").unwrap(), book);
    book.performance.as_mut().unwrap().takes = None;
    assert!(book.validate_performance().is_err());
    let mut source = available;
    source.consent = false;
    book.performance.as_mut().unwrap().samples = Some(vec![source.clone()]);
    assert!(book.validate_performance().is_err());
    source.consent = true;
    source.transcript.as_mut().unwrap().confirmed = false;
    book.performance.as_mut().unwrap().samples = Some(vec![source.clone()]);
    assert!(book.validate_performance().is_err());
    source.transcript.as_mut().unwrap().confirmed = true;
    book.performance.as_mut().unwrap().samples = Some(vec![source]);
    book.validate_performance().unwrap();
}

fn linked_book() -> Value {
    let mut input = history();
    input["chapters"][0]["blocks"].as_array_mut().unwrap().push(json!({"id":"b18","speaker":"A","text":TEXT}));
    input["reading_revisions"]["b18@1"] = json!(TEXT);
    let doc = &mut input["performance"];
    let mut plan = doc["plans"][0].clone();
    plan["id"] = json!("next");
    plan["route"] = json!("tts_style");
    plan.as_object_mut().unwrap().remove("sample");
    plan["snapshot"]["blockId"] = json!("b18");
    plan["snapshot"]["reading"]["original"]["id"] = json!("b18");
    plan["snapshot"]["reading"]["selected"]["id"] = json!("b18");
    plan["snapshot"]["selected"].as_object_mut().unwrap().remove("approved");
    plan["snapshot"]["transition"] = json!({
        "mode":"explicit","source":"match_previous","previous":{
            "block":"b17","take":1,"audio":plan["referencePolicy"]["audio"],
            "recipeHash":digest("different"),"voiceFingerprint":plan["snapshot"]["voiceFingerprint"],
            "speechLang":"ru","profile":"ru","characterId":"a"
        }
    });
    plan["referencePolicy"]["source"] = json!("match_previous");
    doc["plans"].as_array_mut().unwrap().push(plan);
    input
}

fn valid_link(mode: &str) -> Value {
    let mut input = linked_book();
    input["settings"] = json!({"continuation":true});
    input["chapters"][0]["blocks"][0]["active"] = json!(1);
    let hash = input["performance"]["takes"][0]["recipeHash"].clone();
    input["performance"]["scenes"][0]["lastBlock"] = json!("b18");
    let plan = &mut input["performance"]["plans"][1];
    let link = &mut plan["snapshot"]["transition"];
    link["mode"] = json!(mode);
    link["previous"]["recipeHash"] = hash;
    match mode {
        "explicit" => {}
        "live" => {
            link["previous"]["sceneId"] = json!("opening");
            link["previous"]["moodId"] = json!("calm");
            link["previous"]["styleRev"] = json!("contained@3");
        }
        "automatic" => {
            link["source"] = json!("continuation");
            plan["engine"] = json!("higgs");
            plan["snapshot"]["referenceMode"] = json!("auto");
            plan.as_object_mut().unwrap().remove("referencePolicy");
            input["chapters"][0]["blocks"][0]["takes"][0]["duration"] = json!(2.0);
        }
        _ => unreachable!(),
    }
    input
}

#[test]
fn scene_speech_languages_must_resolve() {
    let mut input = history();
    let doc = &mut input["performance"];
    let mut language = doc["plans"][0]["snapshot"]["languagePlan"].clone();
    language["segments"] = json!([{
        "from":9, "to":11, "expected":"Да", "textLang":language["textLang"],
        "speechLang":language["speechLang"], "profile":language["profile"]
    }]);
    doc["bindings"][0]["languagePlan"] = language;
    serde_json::from_value::<SpeechProject>(input.clone()).unwrap().validate_performance().unwrap();
    for path in ["/speechLang", "/segments/0/speechLang"] {
        for (field, value) in [("source","unknown"), ("effective","UnD"), ("effective","auto"), ("effective","ru--RU")] {
            let mut bad = input.clone();
            bad["performance"]["bindings"][0]["languagePlan"].pointer_mut(path).unwrap()[field] = json!(value);
            let book: SpeechProject = serde_json::from_value(bad).unwrap();
            assert!(book.validate_performance().unwrap_err().contains("unresolved speech language"));
        }
    }
}

#[test]
fn block_override_and_recast_drop_only_current_dependencies() {
    for change in ["override", "previous", "speaker"] {
        let root = tempfile::tempdir().unwrap();
        let mut input = valid_link("automatic");
        let language = input["performance"]["plans"][0]["snapshot"]["languagePlan"].clone();
        input["performance"]["bindings"][0]["languagePlan"] = language;
        let mut book: SpeechProject = serde_json::from_value(input).unwrap();
        storage::save(root.path(), "book", &book).unwrap();
        let recorded = book.performance.as_ref().unwrap().takes.clone();
        match change {
            "override" => book.block_mut("b18").unwrap().lang = "en".into(),
            "previous" => book.block_mut("b17").unwrap().lang = "en".into(),
            _ => book.block_mut("b17").unwrap().speaker = "B".into(),
        }
        storage::edit(root.path(), "book", |fresh| {
            reset_moved_checks(&mut book, fresh);
            *fresh = book;
        }).unwrap();
        let doc = storage::load(root.path(), "book").unwrap().performance.unwrap();
        assert_eq!(doc.takes, recorded);
        assert_eq!(doc.plans.unwrap().len(), 1);
        if change == "previous" {
            assert!(doc.bindings.unwrap()[0].language_plan.is_none());
        }
    }
}

#[test]
fn inherited_language_edit_preserves_recorded_language() {
    let mut input = history();
    input["settings"] = json!({"lang":"ru"});
    let doc = &mut input["performance"];
    doc["characters"][0].as_object_mut().unwrap().remove("speechLang");
    let mut language = doc["plans"][0]["snapshot"]["languagePlan"].clone();
    language["speechLang"]["source"] = json!("project");
    doc["bindings"][0]["languagePlan"] = language;
    let book: SpeechProject = serde_json::from_value(input).unwrap();
    let root = tempfile::tempdir().unwrap();
    storage::save(root.path(), "book", &book).unwrap();
    let mut request = book.clone();
    request.settings.lang = "fr".into();
    let response = storage::edit(root.path(), "book", |was| {
        reset_moved_checks(&mut request, was);
        *was = request;
        was.clone()
    }).unwrap();
    assert_eq!(response, storage::load(root.path(), "book").unwrap());
    let doc = response.performance.unwrap();
    assert!(doc.bindings.unwrap()[0].language_plan.is_none());
    assert_eq!(doc.plans, book.performance.unwrap().plans);
}

#[test]
fn current_language_uses_project_then_legacy() {
    let mut input = history();
    let doc = &mut input["performance"];
    doc["characters"][0].as_object_mut().unwrap().remove("speechLang");
    let mut language = doc["plans"][0]["snapshot"]["languagePlan"].clone();
    language["speechLang"]["source"] = json!("project");
    doc["bindings"][0]["languagePlan"] = language;
    let mut book: SpeechProject = serde_json::from_value(input).unwrap();
    book.settings.lang = "ru".into();
    book.validate_performance().unwrap();
    book.settings.lang = "fr".into();
    assert!(book.validate_performance().unwrap_err().contains("inherited"));
    book.settings.lang = "auto".into();
    let plan = book.performance.as_mut().unwrap().bindings.as_mut().unwrap()[0].language_plan.as_mut().unwrap();
    plan.speech_lang.source = types::LanguageSource::Legacy;
    book.validate_performance().unwrap();
    let plan = book.performance.as_mut().unwrap().bindings.as_mut().unwrap()[0].language_plan.as_mut().unwrap();
    plan.source_lang.effective = "fr".into();
    assert!(book.validate_performance().unwrap_err().contains("inherited"));
}

#[test]
fn speaker_change_invalidates_character_language_and_undo_restores_scene() {
    let mut input = history();
    let doc = &mut input["performance"];
    let mut language = doc["plans"][0]["snapshot"]["languagePlan"].clone();
    language["speechLang"]["source"] = json!("character");
    doc["bindings"][0]["languagePlan"] = language;
    let initial: SpeechProject = serde_json::from_value(input).unwrap();
    let root = tempfile::tempdir().unwrap();
    storage::save(root.path(), "book", &initial).unwrap();
    let submit = |mut incoming: SpeechProject| {
        storage::edit(root.path(), "book", |current| {
            reset_moved_checks(&mut incoming, current);
            *current = incoming;
            current.clone()
        }).unwrap()
    };
    let mut edit = initial.clone();
    edit.block_mut("b17").unwrap().speaker = "B".into();
    let changed = submit(edit);
    let doc = changed.performance.unwrap();
    assert!(doc.scenes.is_none());
    assert!(doc.bindings.unwrap()[0].language_plan.is_none());
    assert_eq!(doc.takes, initial.performance.as_ref().unwrap().takes);
    assert_eq!(submit(initial.clone()), initial);
    assert_eq!(storage::load(root.path(), "book").unwrap(), initial);
}

#[test]
fn character_language() {
    let mut input = history();
    let doc = &mut input["performance"];
    let mut language = doc["plans"][0]["snapshot"]["languagePlan"].clone();
    language["speechLang"]["source"] = json!("character");
    doc["bindings"][0]["languagePlan"] = language.clone();
    doc["plans"][0]["snapshot"]["languagePlan"] = language;
    let mut book: SpeechProject = serde_json::from_value(input.clone()).unwrap();
    book.validate_performance().unwrap();
    book.performance.as_mut().unwrap().characters.as_mut().unwrap()[0].speech_lang = Some("zh".into());
    assert!(book.validate_performance().unwrap_err().contains("character"));
    let doc = book.performance.as_mut().unwrap();
    doc.bindings.as_mut().unwrap()[0].language_plan.as_mut().unwrap().speech_lang.source =
        types::LanguageSource::Block;
    book.validate_performance().unwrap();
    book.performance.as_mut().unwrap().takes = None;
    assert!(book.validate_performance().unwrap_err().contains("character"));
    input["performance"]["characters"] = json!([]);
    input["performance"]["scenes"] = json!([]);
    let missing: SpeechProject = serde_json::from_value(input).unwrap();
    assert!(missing.validate_performance().unwrap_err().contains("character"));
}

#[test]
fn own_reference_transcript_matches_synthesis() {
    let mut input = history();
    input["settings"] = json!({"engine":"qwen3-tts", "voice":"voice-1"});
    let plan = &mut input["performance"]["plans"][0];
    plan["snapshot"]["transition"]["source"] = json!("own_ref");
    plan["snapshot"]["referenceMode"] = json!("in_context");
    let policy = &mut plan["referencePolicy"];
    policy["source"] = json!("own_ref");
    policy["requested"] = json!("in_context");
    policy["effective"] = json!("in_context");
    policy["transcriptHash"] = json!(digest("recorded words"));
    let mut book: SpeechProject = serde_json::from_value(input).unwrap();
    book.validate_performance().unwrap();
    book.performance.as_mut().unwrap().takes = None;
    for whole in [true, false] {
        for text in ["", "  ", "different", " recorded words "] {
            book.block_mut("b17").unwrap().own_ref = Some(OwnRef {
                file: "ref.wav".into(), text: text.into(), whole,
            });
            assert_eq!(book.validate_performance().is_ok(), text.trim() == "recorded words");
        }
    }
}

#[test]
fn current_own_reference_rejects_presets() {
    let mut input = history();
    input["settings"] = json!({"engine":"qwen3-tts", "voice":"voice-1"});
    input["chapters"][0]["blocks"][0]["own_ref"] = json!({"file":"clip.wav"});
    let plan = &mut input["performance"]["plans"][0];
    plan["snapshot"]["transition"]["source"] = json!("own_ref");
    plan["snapshot"]["referenceMode"] = json!("auto");
    plan["voiceKind"] = json!("preset");
    plan.as_object_mut().unwrap().remove("referencePolicy");
    let mut book: SpeechProject = serde_json::from_value(input).unwrap();
    book.performance.as_mut().unwrap().takes = None;
    assert!(book.validate_performance().is_err());
}

#[test]
fn own_recording_source() {
    let mut input = history();
    input["settings"] = json!({"engine":"qwen3-tts", "voice":"voice-1"});
    let plan = &mut input["performance"]["plans"][0];
    plan["snapshot"]["transition"]["source"] = json!("own_ref");
    plan["referencePolicy"]["source"] = json!("own_ref");
    let mut book: SpeechProject = serde_json::from_value(input).unwrap();
    book.validate_performance().unwrap();
    book.performance.as_mut().unwrap().takes = None;
    assert!(book.validate_performance().unwrap_err().contains("own recording"));
    for file in ["", " ", "../outside.wav", "refs/clip.wav", "clip.wav"] {
        book.block_mut("b17").unwrap().own_ref = Some(OwnRef { file: file.into(), ..Default::default() });
        assert_eq!(book.validate_performance().is_ok(), file == "clip.wav", "{file}");
    }
    for voice in [None, Some("vivian".into())] {
        book.settings.voice = voice;
        assert!(book.validate_performance().unwrap_err().contains("clone voice"));
    }
    book.block_mut("b17").unwrap().voice = Some("voice-1".into());
    book.validate_performance().unwrap();
    book.settings.one_voice = true;
    assert!(book.validate_performance().is_err());
    book.settings.voice = Some("voice-1".into());
    book.settings.engine = "higgs".into();
    assert!(book.validate_performance().is_err());
}

#[test]
fn known_map_endpoints() {
    let mut input = history();
    let old = "old text";
    input["chapters"][0]["blocks"][0]["takes"][0]["text"] = json!(old);
    input["reading_revisions"]["b17@2"] = json!(old);
    input["performance"]["plans"][0]["snapshot"]["reading"]["original"] =
        json!({"id":"b17","rev":2,"digest":digest(old)});
    for (output, size, valid) in [
        ("", 0, true), ("nonempty", 0, false), ("", 1, false),
        (old, 7, false), (old, 8, true),
    ] {
        let plan = &mut input["performance"]["plans"][0];
        plan["snapshot"]["reading"]["preparedDigest"] = json!(digest(output));
        let stage = &mut plan["rangeMap"]["ue"];
        stage["dstHash"] = json!(digest(output));
        let kind = if size == 0 { "delete" } else { "replace" };
        stage["steps"] = json!([{"src":[0,TEXT.chars().count()],"dst":[0,size],"kind":kind,"rule":"render"}]);
        let book: SpeechProject = serde_json::from_value(input.clone()).unwrap();
        let result = book.validate_performance();
        assert_eq!(result.is_ok(), valid, "{output:?} {size}: {result:?}");
    }
}

#[test]
fn current_reference_mode() {
    let mut input = history();
    input["performance"]["takes"] = json!([]);
    for mode in [None, Some("x_vector_only"), Some("in_context"), Some("auto")] {
        if let Some(mode) = mode {
            input["performance"]["bindings"][0]["referenceMode"] = json!(mode);
        }
        let book: SpeechProject = serde_json::from_value(input.clone()).unwrap();
        if matches!(mode, None | Some("x_vector_only")) {
            book.validate_performance().unwrap();
        } else {
            assert!(book.validate_performance().unwrap_err().contains("current reference mode"));
        }
    }
    input["performance"]["takes"] = history()["performance"]["takes"].clone();
    serde_json::from_value::<SpeechProject>(input).unwrap().validate_performance().unwrap();
}

#[test]
fn current_language_binding() {
    let mut input = history();
    let doc = &mut input["performance"];
    let mut language = doc["plans"][0]["snapshot"]["languagePlan"].clone();
    doc["bindings"][0]["languagePlan"] = language.clone();
    doc["takes"] = json!([]);
    let current: SpeechProject = serde_json::from_value(input.clone()).unwrap();
    current.validate_performance().unwrap();
    language["speechLang"] = json!({"source":"block","selected":"zh","effective":"zh","engineCode":"zh"});
    input["performance"]["bindings"][0]["languagePlan"] = language;
    let root = tempfile::tempdir().unwrap();
    let invalid: SpeechProject = serde_json::from_value(input.clone()).unwrap();
    assert!(storage::save(root.path(), "book", &invalid).unwrap_err().contains("current language binding"));
    input["performance"]["takes"] = history()["performance"]["takes"].clone();
    let retained: SpeechProject = serde_json::from_value(input).unwrap();
    storage::save(root.path(), "book", &retained).unwrap();
    assert_eq!(storage::load(root.path(), "book").unwrap(), retained);
}

#[test]
fn recorded_predecessor_metadata() {
    for mode in ["explicit", "live", "automatic"] {
        let mut input = valid_link(mode);
        input["performance"]["plans"].as_array_mut().unwrap().reverse();
        serde_json::from_value::<SpeechProject>(input.clone()).unwrap().validate_performance().unwrap();
        for (path, value) in [
            ("/voiceFingerprint", json!(digest("different voice"))),
            ("/languagePlan/speechLang/effective", json!("zh")),
            ("/languagePlan/profile/id", json!("another")),
        ] {
            let mut bad = input.clone();
            let recorded = &mut bad["performance"]["plans"][1]["snapshot"];
            *recorded.pointer_mut(path).unwrap() = value;
            let book: SpeechProject = serde_json::from_value(bad).unwrap();
            let error = book.validate_performance().unwrap_err();
            assert!(error.contains("previous metadata"), "{mode} {path}: {error}");
        }
    }
}

#[test]
fn first_reference_uses_stored_duration() {
    let mut input = valid_link("explicit");
    input["chapters"][0]["blocks"][0]["takes"][0]["duration"] = json!(1.0);
    let mut prior: SpeechProject = serde_json::from_value(input.clone()).unwrap();
    prior.remove_private_performance();
    let root = tempfile::tempdir().unwrap();
    storage::save(root.path(), "book", &prior).unwrap();
    let file = root.path().join("book/project.json");
    let before = fs::read(&file).unwrap();
    for duration in [0.0, 10.0] {
        input["chapters"][0]["blocks"][0]["takes"][0]["duration"] = json!(duration);
        let next: SpeechProject = serde_json::from_value(input.clone()).unwrap();
        next.validate_performance().unwrap();
        assert!(storage::save(root.path(), "book", &next).unwrap_err().contains("replaced recording"));
        assert!(storage::edit(root.path(), "book", |old| *old = next).is_err());
        assert_eq!(fs::read(&file).unwrap(), before);
    }
    input["chapters"][0]["blocks"][0]["takes"][0]["duration"] = json!(1.0);
    let plan = &mut input["performance"]["plans"][1];
    plan["snapshot"]["transition"]["previous"]["audio"]["to"] = json!(24000);
    plan["referencePolicy"]["audio"]["to"] = json!(24000);
    storage::save(root.path(), "book", &serde_json::from_value(input).unwrap()).unwrap();
}

#[test]
fn renumbered_predecessor_cannot_extend_recording() {
    let root = tempfile::tempdir().unwrap();
    let mut input = valid_link("explicit");
    input["chapters"][0]["blocks"][0]["takes"][0] = json!({"n":1,"file":"one.wav","duration":1.0});
    let mut prior: SpeechProject = serde_json::from_value(input.clone()).unwrap();
    prior.remove_private_performance();
    storage::save(root.path(), "book", &prior).unwrap();
    let block = &mut input["chapters"][0]["blocks"][0];
    block["takes"][0] = json!({"n":3,"file":"one.wav","duration":10.0});
    block["active"] = json!(3);
    block["approved_take"] = json!(3);
    let doc = &mut input["performance"];
    doc["takes"][0]["take"] = json!(3);
    doc["plans"][0]["snapshot"]["selected"]["approved"] = json!(3);
    doc["plans"][1]["snapshot"]["transition"]["previous"]["take"] = json!(3);
    let next: SpeechProject = serde_json::from_value(input).unwrap();
    next.validate_performance().unwrap();
    assert!(storage::save(root.path(), "book", &next).unwrap_err().contains("renumbered"));
    assert!(storage::edit(root.path(), "book", |old| *old = next).is_err());
    assert_eq!(storage::load(root.path(), "book").unwrap(), prior);
}

#[test]
fn historical_translation_is_immutable() {
    let mut input = history();
    input["reading_revisions"]["b17@2"] = json!("old text");
    input["performance"]["plans"][0]["snapshot"]["reading"]["original"] =
        json!({"id":"b17","rev":2,"digest":digest("old text")});
    input["chapters"][0]["blocks"][0]["takes"][0]["text"] = json!("old text");
    let prior: SpeechProject = serde_json::from_value(input.clone()).unwrap();
    let root = tempfile::tempdir().unwrap();
    storage::save(root.path(), "book", &prior).unwrap();
    let changed = TEXT.replacen("Да", "На", 1);
    input["reading_revisions"]["b17@1"] = json!(changed);
    input["chapters"][0]["blocks"][0]["text"] = json!(changed);
    let rewritten = input.to_string().replace(&digest(TEXT), &digest(&changed));
    let next: SpeechProject = serde_json::from_str(&rewritten).unwrap();
    next.validate_performance().unwrap();
    assert!(storage::save(root.path(), "book", &next).unwrap_err().contains("historical selected"));
    assert!(storage::edit(root.path(), "book", |old| *old = next).is_err());
    assert_eq!(storage::load(root.path(), "book").unwrap(), prior);
}

#[test]
fn recording_rollbacks_merge_independent_binding_edits() {
    for (order, confirm_second) in [
        (["b17", "b18"], false), (["b17", "b18"], true),
        (["b18", "b17"], false), (["b18", "b17"], true),
    ] {
        let root = tempfile::tempdir().unwrap();
        let mut input = valid_link("automatic");
        let reading = input["performance"]["plans"][1]["snapshot"]["reading"].clone();
        input["performance"]["bindings"].as_array_mut().unwrap().push(json!({
            "schema":1,"blockId":"b18","mode":"explicit","reading":reading
        }));
        let book: SpeechProject = serde_json::from_value(input).unwrap();
        storage::save(root.path(), "book", &book).unwrap();
        for id in ["b17", "b18"] {
            storage::edit(root.path(), "book", |fresh| {
                let b = fresh.block_mut(id).unwrap();
                b.text = format!("Pending {id}");
                b.takes.push(Take {
                    n:3, file:format!("{id}-3.flac"), source:"own".into(), text:b.text.clone(), duration:2.0,
                    pending_recording:Some("same-audio".into()), ..Default::default()
                });
                b.active = Some(3);
                jobs::clear_review(b);
            }).unwrap();
        }
        storage::edit(root.path(), "book", |fresh| {
            let bindings = fresh.performance.as_mut().unwrap().bindings.as_mut().unwrap();
            bindings[0].intensity = Some(0.23);
            bindings[1].intensity = Some(0.47);
        }).unwrap();
        for id in order {
            storage::edit(&root.path().join("."), "book", |fresh| {
                let b = fresh.block_mut(id).unwrap();
                if id == "b18" && confirm_second {
                    b.takes.last_mut().unwrap().pending_recording = None;
                } else {
                    b.takes.pop();
                    b.text = TEXT.into();
                    b.active = (id == "b17").then_some(1);
                }
            }).unwrap();
        }
        let saved = storage::load(root.path(), "book").unwrap();
        let doc = saved.performance.unwrap();
        let bindings = doc.bindings.unwrap();
        assert_eq!(bindings[0].intensity, Some(0.23));
        assert_eq!(bindings[1].intensity, Some(0.47));
        assert!(bindings[0].reading.is_some());
        assert!(bindings[0].focus.is_some());
        assert_eq!(bindings[1].reading.is_some(), !confirm_second);
        assert_eq!(saved.reading_revisions.contains_key("b18@1"), !confirm_second);
        let plans = doc.plans.unwrap();
        assert_eq!(plans.len(), if confirm_second { 1 } else { 2 });
        if !confirm_second {
            assert_eq!(&plans, book.performance.as_ref().unwrap().plans.as_ref().unwrap());
        }
    }
}

#[test]
fn rollback_checks_surviving_line_and_style_audio_independently() {
    for change in ["none", "line", "style", "revision"] {
        let root = tempfile::tempdir().unwrap();
        let mut input = history();
        let doc = &mut input["performance"];
        doc.as_object_mut().unwrap().remove("takes");
        let mut style = doc["samples"][0].clone();
        style["id"] = json!("style-only");
        style["purpose"] = json!("style");
        style.as_object_mut().unwrap().remove("reading");
        doc["samples"].as_array_mut().unwrap().push(style);
        doc["plans"][0]["snapshot"]["transition"]["styleSource"] = json!("style-only");
        let initial: SpeechProject = serde_json::from_value(input).unwrap();
        storage::save(root.path(), "book", &initial).unwrap();
        let original = storage::edit(root.path(), "book", |fresh| {
            let b = fresh.block_mut("b17").unwrap();
            let old = b.clone();
            b.own_ref = Some(OwnRef { file:"new.wav".into(), text:b.text.clone(), whole:true });
            b.takes.push(Take {
                n:3, source:"own".into(), file:"b17-3.flac".into(), text:b.text.clone(),
                pending_recording:Some("recording".into()), ..Default::default()
            });
            b.active = Some(3);
            jobs::clear_review(b);
            old
        }).unwrap();
        let expected = storage::edit(root.path(), "book", |fresh| {
            let doc = fresh.performance.as_mut().unwrap();
            assert!(doc.plans.iter().flatten().next().is_none());
            let samples = doc.samples.as_mut().unwrap();
            assert_eq!(samples.len(), 2);
            let sample = &mut samples[usize::from(change == "style")];
            if matches!(change, "line" | "revision") {
                sample.rev += 1;
            }
            if matches!(change, "line" | "style") {
                sample.audio.hash = digest("replacement audio");
            }
            samples.clone()
        }).unwrap();
        storage::edit(root.path(), "book", |fresh| *fresh.block_mut("b17").unwrap() = original).unwrap();
        let saved = storage::load(root.path(), "book").unwrap();
        let doc = saved.performance.as_ref().unwrap();
        assert_eq!(doc.samples.as_ref().unwrap(), &expected);
        assert_eq!(doc.bindings, initial.performance.as_ref().unwrap().bindings);
        assert_eq!(saved.reading_revisions, initial.reading_revisions);
        if change == "none" {
            assert_eq!(doc.plans, initial.performance.as_ref().unwrap().plans);
        } else {
            assert!(doc.plans.iter().flatten().next().is_none());
        }
    }
}

#[test]
fn recording_rollback_never_rebinds_replaced_sample_ids() {
    for (replace, confirm) in [(false, false), (true, false), (true, true)] {
        let root = tempfile::tempdir().unwrap();
        let mut input = history();
        input["performance"].as_object_mut().unwrap().remove("takes");
        let initial: SpeechProject = serde_json::from_value(input).unwrap();
        let before = initial.performance.as_ref().unwrap();
        let mut newer = before.samples.as_ref().unwrap()[0].clone();
        newer.rev += 1;
        newer.purpose = types::Purpose::Style;
        newer.reading = None;
        newer.asset_id = Some("new-asset".into());
        if !replace {
            newer.id = "unrelated".into();
        }
        storage::save(root.path(), "book", &initial).unwrap();
        let original = storage::edit(root.path(), "book", |fresh| {
            let b = fresh.block_mut("b17").unwrap();
            let old = b.clone();
            b.text = "Pending".into();
            b.takes.push(Take {
                n:3, source:"own".into(), file:"b17-3.flac".into(), text:b.text.clone(),
                pending_recording:Some("recording".into()), ..Default::default()
            });
            b.active = Some(3);
            jobs::clear_review(b);
            old
        }).unwrap();
        storage::edit(root.path(), "book", |fresh| {
            let doc = fresh.performance.as_mut().unwrap();
            let samples = doc.samples.get_or_insert_with(Vec::new);
            assert!(samples.is_empty());
            samples.push(newer.clone());
            doc.bindings.as_mut().unwrap()[0].intensity = Some(0.75);
        }).unwrap();
        storage::edit(root.path(), "book", |fresh| {
            let b = fresh.block_mut("b17").unwrap();
            if confirm {
                b.takes.last_mut().unwrap().pending_recording = None;
            } else {
                *b = original;
            }
        }).unwrap();
        let saved = storage::load(root.path(), "book").unwrap();
        let doc = saved.performance.as_ref().unwrap();
        let samples = doc.samples.as_ref().unwrap();
        assert_eq!(samples[0], newer);
        assert_eq!(samples.len(), if replace { 1 } else { 2 });
        let binding = &doc.bindings.as_ref().unwrap()[0];
        assert_eq!(binding.intensity, Some(0.75));
        assert_eq!(binding.reading.is_some(), !confirm);
        assert_eq!(binding.focus.is_some(), !confirm);
        assert_eq!(binding.sample.is_some(), !replace);
        if !confirm {
            assert_eq!(saved.reading_revisions, initial.reading_revisions);
        }
        if replace {
            assert!(doc.plans.iter().flatten().next().is_none());
        } else {
            assert_eq!(doc.plans, before.plans);
        }
    }
}

#[test]
fn rollback_rechecks_segment_boundaries_after_dictionary_changes() {
    for global in [false, true] {
        let root = tempfile::tempdir().unwrap();
        let ws = root.path().join("workspace");
        let mut book = dictionary_dependent_book();
        let rule = book.dictionary.pop().unwrap();
        book.dictionary.clear();
        storage::save(&ws, "book", &book).unwrap();
        let original = storage::edit(&ws, "book", |fresh| {
            let line = fresh.block_mut("b17").unwrap();
            let old = line.clone();
            line.text = "Pending".into();
            line.active = Some(3);
            jobs::clear_review(line);
            line.takes.push(Take {
                n: 3, file: "pending.wav".into(), source: "own".into(),
                text: line.text.clone(), pending_recording: Some("check".into()), ..Default::default()
            });
            old
        }).unwrap();
        if global {
            crate::text::pron_dict::save_global(root.path(), &[rule]).unwrap();
        } else {
            storage::edit(&ws, "book", |fresh| fresh.dictionary.push(rule)).unwrap();
        }
        storage::edit(&ws, "book", |fresh| *fresh.block_mut("b17").unwrap() = original).unwrap();
        let saved = storage::load(&ws, "book").unwrap();
        let line = saved.blocks().next().unwrap();
        assert_eq!(line.text, "New York");
        assert_eq!(line.takes.len(), 2);
        assert_eq!(saved.reading_revisions, book.reading_revisions);
        let binding = &saved.performance.as_ref().unwrap().bindings.as_ref().unwrap()[0];
        assert!(binding.reading.is_some() && binding.language_plan.is_none());
        if global {
            crate::text::pron_dict::save_global(root.path(), &[]).unwrap();
            assert_eq!(storage::load(&ws, "book").unwrap().performance, book.performance);
        }
    }
}

#[test]
fn provisional_recording_rechecks_current_language_but_keeps_recorded_evidence() {
    for (historical, change, confirm) in [
        (false, "none", false), (false, "language", false), (false, "override", false),
        (false, "cast", false), (false, "none", true), (false, "language", true),
        (true, "language", false), (true, "cast", false), (true, "language", true),
    ] {
        let root = tempfile::tempdir().unwrap();
        let mut input = history();
        input["settings"] = json!({"lang":"ru"});
        let doc = &mut input["performance"];
        if !historical {
            doc.as_object_mut().unwrap().remove("takes");
        }
        doc["characters"][0].as_object_mut().unwrap().remove("speechLang");
        let mut language = doc["plans"][0]["snapshot"]["languagePlan"].clone();
        language["speechLang"]["source"] = if change == "override" { json!("block") } else { json!("project") };
        doc["bindings"][0]["languagePlan"] = language.clone();
        doc["plans"][0]["snapshot"]["languagePlan"] = language;
        let initial: SpeechProject = serde_json::from_value(input).unwrap();
        storage::save(root.path(), "book", &initial).unwrap();
        let original = storage::edit(root.path(), "book", |fresh| {
            let b = fresh.block_mut("b17").unwrap();
            let old = b.clone();
            b.text = "Pending".into();
            b.takes.push(Take {
                n:3, source:"own".into(), file:"b17-3.flac".into(), text:b.text.clone(),
                pending_recording:Some("recording".into()), ..Default::default()
            });
            b.active = Some(3);
            jobs::clear_review(b);
            old
        }).unwrap();
        storage::edit(root.path(), "book", |fresh| match change {
            "language" | "override" => fresh.settings.lang = "fr".into(),
            "cast" => fresh.block_mut("b17").unwrap().voice = Some("other".into()),
            _ => {}
        }).unwrap();
        storage::edit(root.path(), "book", |fresh| {
            let b = fresh.block_mut("b17").unwrap();
            if confirm {
                b.takes.last_mut().unwrap().pending_recording = None;
            } else {
                b.takes.pop();
                b.active = original.active;
                b.text.clone_from(&original.text);
                jobs::restore_review(b, &original);
            }
        }).unwrap();
        let saved = storage::load(root.path(), "book").unwrap();
        let doc = saved.performance.as_ref().unwrap();
        let binding = &doc.bindings.as_ref().unwrap()[0];
        assert_eq!(binding.language_plan.is_some(), !confirm && change != "language");
        assert_eq!(binding.reading.is_some(), !confirm);
        assert_eq!(binding.focus.is_some(), !confirm);
        if !confirm || historical {
            assert_eq!(saved.reading_revisions, initial.reading_revisions);
        }
        assert_eq!(doc.takes, initial.performance.as_ref().unwrap().takes);
        if historical || (!confirm && matches!(change, "none" | "override")) {
            assert_eq!(doc.plans, initial.performance.as_ref().unwrap().plans);
        } else {
            assert!(doc.plans.iter().flatten().next().is_none());
        }
    }
}

#[test]
fn provisional_recording_keeps_new_reference_mode_without_reviving_stale_plans() {
    for (historical, change_mode, confirm) in [
        (false, false, false), (false, true, false), (true, true, false), (false, true, true),
    ] {
        let root = tempfile::tempdir().unwrap();
        let mut input = history();
        if !historical {
            input["performance"].as_object_mut().unwrap().remove("takes");
        }
        input["performance"]["bindings"][0]["referenceMode"] = json!("x_vector_only");
        let initial: SpeechProject = serde_json::from_value(input).unwrap();
        storage::save(root.path(), "book", &initial).unwrap();
        let original = storage::edit(root.path(), "book", |fresh| {
            let b = fresh.block_mut("b17").unwrap();
            let old = b.clone();
            b.text = "Pending".into();
            b.own_ref = Some(OwnRef { file:"new.wav".into(), text:b.text.clone(), whole:true });
            b.takes.push(Take {
                n:3, file:"b17-3.flac".into(), source:"own".into(), text:b.text.clone(),
                pending_recording:Some("recording".into()), ..Default::default()
            });
            b.active = Some(3);
            jobs::clear_review(b);
            old
        }).unwrap();
        storage::edit(root.path(), "book", |fresh| {
            let binding = &mut fresh.performance.as_mut().unwrap().bindings.as_mut().unwrap()[0];
            binding.intensity = Some(0.32);
            if change_mode {
                binding.reference_mode = Some(types::Requested::InContext);
            }
        }).unwrap();
        storage::edit(root.path(), "book", |fresh| {
            let b = fresh.block_mut("b17").unwrap();
            if confirm {
                b.takes.last_mut().unwrap().pending_recording = None;
            } else {
                *b = original;
            }
        }).unwrap();
        let saved = storage::load(root.path(), "book").unwrap();
        let doc = saved.performance.unwrap();
        let binding = &doc.bindings.as_ref().unwrap()[0];
        assert_eq!(binding.intensity, Some(0.32));
        assert_eq!(binding.reference_mode == Some(types::Requested::InContext), change_mode);
        assert_eq!(binding.reading.is_some(), !confirm);
        assert_eq!(binding.focus.is_some(), !confirm);
        assert_eq!(doc.takes, initial.performance.as_ref().unwrap().takes);
        if historical || (!confirm && !change_mode) {
            assert_eq!(doc.plans, initial.performance.as_ref().unwrap().plans);
        } else {
            assert!(doc.plans.iter().flatten().next().is_none());
        }
    }
}

#[test]
fn historical_sample_identity_controls_only_the_restored_binding_reference() {
    for change in ["unchanged", "replaced", "deleted"] {
        for confirm in [false, true] {
            let root = tempfile::tempdir().unwrap();
            let initial: SpeechProject = serde_json::from_value(history()).unwrap();
            let before = initial.performance.as_ref().unwrap();
            let old_binding = &before.bindings.as_ref().unwrap()[0];
            assert!(old_binding.sample.is_some());
            storage::save(root.path(), "book", &initial).unwrap();
            let original = storage::edit(root.path(), "book", |fresh| {
                let b = fresh.block_mut("b17").unwrap();
                let old = b.clone();
                b.text = "Pending".into();
                b.own_ref = Some(OwnRef { file:"new.wav".into(), text:b.text.clone(), whole:true });
                b.takes.push(Take {
                    n:3, file:"b17-3.flac".into(), source:"own".into(), text:b.text.clone(),
                    pending_recording:Some("recording".into()), ..Default::default()
                });
                b.active = Some(3);
                jobs::clear_review(b);
                old
            }).unwrap();
            let expected = storage::edit(root.path(), "book", |fresh| {
                let doc = fresh.performance.as_mut().unwrap();
                assert!(doc.bindings.as_ref().unwrap()[0].sample.is_none());
                let sample = &mut doc.samples.as_mut().unwrap()[0];
                match change {
                    "unchanged" => {}
                    "replaced" => {
                        sample.rev += 1;
                        sample.audio.hash = digest("replacement audio");
                    }
                    "deleted" => {
                        sample.availability = types::Availability::Deleted;
                        sample.asset_id = None;
                        sample.transcript = None;
                        sample.consent = false;
                    }
                    _ => unreachable!(),
                }
                sample.clone()
            }).unwrap();
            storage::edit(root.path(), "book", |fresh| {
                let mut incoming = fresh.clone();
                incoming.block_mut("b17").unwrap().takes.last_mut().unwrap().pending_recording = None;
                reset_moved_checks(&mut incoming, fresh);
                *fresh = incoming;
            }).unwrap();
            let pending = storage::load(root.path(), "book").unwrap();
            assert_eq!(pending.blocks().next().unwrap().takes.last().unwrap().pending_recording.as_deref(), Some("recording"));
            storage::edit(root.path(), "book", |fresh| {
                let b = fresh.block_mut("b17").unwrap();
                if confirm {
                    b.takes.last_mut().unwrap().pending_recording = None;
                } else {
                    *b = original;
                }
            }).unwrap();
            let doc = storage::load(root.path(), "book").unwrap().performance.unwrap();
            assert_eq!(doc.samples.as_ref().unwrap()[0], expected);
            assert_eq!(doc.takes, before.takes);
            assert_eq!(doc.plans, before.plans);
            let binding = &doc.bindings.as_ref().unwrap()[0];
            assert_eq!(binding.sample.is_some(), !confirm && change == "unchanged");
            if confirm {
                assert!(binding.reading.is_none() && binding.focus.is_none() && binding.pauses.is_none());
            } else {
                assert_eq!(binding.reading, old_binding.reading);
                assert_eq!(binding.focus, old_binding.focus);
                assert_eq!(binding.pauses, old_binding.pauses);
            }
        }
    }
}

#[test]
fn completed_fragment_stays_historical_after_trim_and_reselection() {
    let root = tempfile::tempdir().unwrap();
    let mut book: SpeechProject = serde_json::from_value(history()).unwrap();
    let line = book.block_mut("b17").unwrap();
    line.active = Some(1);
    line.takes[1].pending_recording = None;
    let fragment = &mut line.takes[0];
    fragment.source = "fragment".into();
    fragment.file = "completed.wav".into();
    fragment.duration = 2.0;
    fragment.qc = Some(Default::default());
    storage::save(root.path(), "book", &book).unwrap();
    for active in [1, 2, 2, 1] {
        storage::edit(root.path(), "book", |fresh| {
            let mut incoming = fresh.clone();
            let line = incoming.block_mut("b17").unwrap();
            line.takes[0].cut = Some([0.1, 1.8]);
            line.active = Some(active);
            jobs::clear_review(line);
            reset_moved_checks(&mut incoming, fresh);
            *fresh = incoming;
        }).unwrap();
        let saved = storage::load(root.path(), "book").unwrap();
        let line = &saved.chapters[0].blocks[0];
        assert!(line.takes[0].qc.is_none());
        assert_eq!(line.active, Some(active));
        assert_eq!(saved.performance, book.performance);
    }
}

#[test]
fn reverted_fragments_restore_author_edits_even_when_retained() {
    for outcome in ["error", "rank", "pin", "adopt"] {
        let root = tempfile::tempdir().unwrap();
        let ws = root.path();
        let mut book: SpeechProject = serde_json::from_value(history()).unwrap();
        let line = book.block_mut("b17").unwrap();
        line.active = Some(1);
        if outcome == "pin" { line.pinned = Some(1); }
        storage::save(ws, "book", &book).unwrap();
        storage::edit(ws, "book", |fresh| {
            let b = fresh.block_mut("b17").unwrap();
            b.text = "Corrected.".into();
            b.takes.push(Take {
                n: 3, source: "fragment".into(), file: "piece.wav".into(),
                text: b.text.clone(), ..Default::default()
            });
        }).unwrap();
        let path = ws.join("book/project.json");
        let bytes = fs::read(&path).unwrap();
        let error = storage::edit(ws, "book", |fresh| {
            let mut submitted = fresh.clone();
            submitted.performance.as_mut().unwrap().plans.as_mut().unwrap()[0]
                .snapshot.selected.active = Some(3);
            reset_moved_checks(&mut submitted, fresh);
            *fresh = submitted;
        }).unwrap_err();
        assert!(error.contains("pending recording"), "{error}");
        assert_eq!(fs::read(&path).unwrap(), bytes);
        storage::edit(ws, "book", |fresh| {
            fresh.name = "Unrelated".into();
            if outcome != "error" {
                fresh.block_mut("b17").unwrap().takes[2].qc = Some(Default::default());
            }
        }).unwrap();
        storage::edit(ws, "book", |fresh| {
            let b = fresh.block_mut("b17").unwrap();
            if outcome == "adopt" {
                b.active = Some(3);
                jobs::clear_review(b);
            } else {
                b.text = TEXT.into();
                if outcome == "error" { b.takes.pop(); }
            }
        }).unwrap();
        let saved = storage::load(ws, "book").unwrap();
        assert_eq!(saved.name, "Unrelated");
        if outcome == "adopt" {
            assert!(saved.performance.unwrap().bindings.unwrap()[0].reading.is_none());
        } else {
            assert_eq!(saved.performance, book.performance);
            assert_eq!(saved.reading_revisions, book.reading_revisions);
        }
    }
}

#[test]
fn failed_recording_restores_binding_and_reading_revisions() {
    let root = tempfile::tempdir().unwrap();
    let initial: SpeechProject = serde_json::from_value(history()).unwrap();
    storage::save(root.path(), "book", &initial).unwrap();
    let original = storage::try_edit(root.path(), "book", |fresh| {
        let b = fresh.block_mut("b17").unwrap();
        let old = b.clone();
        b.text = "Pending".into();
        b.own_ref = Some(OwnRef { file:"new.wav".into(), text:b.text.clone(), whole:true });
        b.takes.push(Take {
            n:3, file:"b17-3.flac".into(), source:"own".into(), text:b.text.clone(),
            pending_recording:Some("recording".into()), ..Default::default()
        });
        b.active = Some(3);
        jobs::clear_review(b);
        Ok(old)
    }).unwrap();
    let pending = storage::load(root.path(), "book").unwrap();
    assert!(pending.performance.unwrap().bindings.unwrap()[0].reading.is_none());
    storage::edit(root.path(), "book", |fresh| fresh.name = "Unrelated".into()).unwrap();
    storage::edit(root.path(), "book", |fresh| {
        let b = fresh.block_mut("b17").unwrap();
        b.takes.retain(|take| take.n != 3);
        b.text = original.text.clone();
        b.own_ref = original.own_ref.clone();
        b.active = original.active;
        jobs::restore_review(b, &original);
    }).unwrap();
    let restored = storage::load(root.path(), "book").unwrap();
    assert_eq!(restored.name, "Unrelated");
    assert_eq!(restored.performance, initial.performance);
    assert_eq!(restored.reading_revisions, initial.reading_revisions);
}

#[test]
fn direct_recording_and_repair_edits_invalidate_current_readings() {
    for recording in [false, true] {
        let root = tempfile::tempdir().unwrap();
        let book: SpeechProject = serde_json::from_value(history()).unwrap();
        storage::save(root.path(), "book", &book).unwrap();
        storage::try_edit(root.path(), "book", |fresh| {
            let block = fresh.block_mut("b17").unwrap();
            block.text = "Corrected".into();
            if recording {
                block.own_ref = Some(OwnRef { file:"clip.flac".into(), text:block.text.clone(), whole:true });
                block.takes.push(Take {
                    n:3, file:"b17-3.flac".into(), source:"own".into(), text:block.text.clone(),
                    pending_recording:Some("digest".into()), ..Default::default()
                });
                block.active = Some(3);
                jobs::clear_review(block);
            }
            Ok(())
        }).unwrap();
        let loaded = storage::load(root.path(), "book").unwrap();
        assert_eq!(loaded.chapters[0].blocks[0].takes[0].text, TEXT);
        let doc = loaded.performance.unwrap();
        assert!(doc.bindings.unwrap()[0].reading.is_none());
        assert_eq!(doc.plans, book.performance.unwrap().plans);
    }
}

#[test]
fn reference_changes_invalidate_current_but_not_recorded_recipes() {
    for clearing in [false, true] {
        let root = tempfile::tempdir().unwrap();
        let mut input = valid_link("automatic");
        input["settings"]["continuation"] = json!(false);
        let source = if clearing { "own_ref" } else { "library" };
        input["performance"]["plans"][1]["snapshot"]["transition"] = json!({"mode":"off","source":source});
        let mut book: SpeechProject = serde_json::from_value(input).unwrap();
        let reference = OwnRef { file:"clip.wav".into(), text:TEXT.into(), whole:true };
        book.block_mut("b18").unwrap().own_ref = clearing.then(|| reference.clone());
        storage::save(root.path(), "book", &book).unwrap();
        storage::edit(root.path(), "book", |fresh| {
            fresh.block_mut("b18").unwrap().own_ref = (!clearing).then_some(reference);
        }).unwrap();
        let loaded = storage::load(root.path(), "book").unwrap();
        assert_eq!(loaded.chapters[0].blocks[1].own_ref.is_some(), !clearing);
        let doc = loaded.performance.unwrap();
        assert_eq!(doc.plans.unwrap().len(), 1);
        assert_eq!(doc.takes, book.performance.unwrap().takes);
    }
}

#[test]
fn editing_bound_text_preserves_the_recorded_reading() {
    for projected in [false, true] {
        let root = tempfile::tempdir().unwrap();
        let initial: SpeechProject = serde_json::from_value(history()).unwrap();
        storage::save(root.path(), "book", &initial).unwrap();
        let mut edited = initial.clone();
        if projected { edited.remove_private_performance(); }
        edited.block_mut("b17").unwrap().text = "Edited".into();
        let saved = storage::edit(root.path(), "book", |was| {
            reset_moved_checks(&mut edited, was);
            *was = edited;
            was.clone()
        }).unwrap();
        assert_eq!(saved, storage::load(root.path(), "book").unwrap());
        assert_eq!(saved.reading_revisions, initial.reading_revisions);
        let doc = saved.performance.as_ref().unwrap();
        assert_eq!(doc.takes, initial.performance.as_ref().unwrap().takes);
        assert_eq!(doc.plans, initial.performance.as_ref().unwrap().plans);
        let binding = &doc.bindings.as_ref().unwrap()[0];
        assert!(binding.reading.is_none() && binding.focus.is_none());
    }
}

#[test]
fn update_response_freezes_legacy_text_before_save() {
    let root = tempfile::tempdir().unwrap();
    let mut book: SpeechProject = serde_json::from_value(history()).unwrap();
    storage::save(root.path(), "book", &book).unwrap();
    book.performance.as_mut().unwrap().bindings = None;
    book.block_mut("b17").unwrap().text = "Another line".into();
    let response = storage::edit(root.path(), "book", |was| {
        reset_moved_checks(&mut book, was);
        *was = book;
        was.clone()
    }).unwrap();
    response.validate_performance().unwrap();
    assert_eq!(response, storage::load(root.path(), "book").unwrap());
}

#[test]
fn recorded_original_is_immutable() {
    for source in ["", TEXT] {
        let root = tempfile::tempdir().unwrap();
        let mut input = history();
        input["chapters"][0]["blocks"][0]["takes"][0]["text"] = json!(source);
        let prior: SpeechProject = serde_json::from_value(input.clone()).unwrap();
        storage::save(root.path(), "book", &prior).unwrap();
        let file = root.path().join("book/project.json");
        let before = fs::read(&file).unwrap();
        let forged = "private transcript";
        input["chapters"][0]["blocks"][0]["takes"][0]["text"] = json!(forged);
        input["reading_revisions"]["b17@2"] = json!(forged);
        input["performance"]["plans"][0]["snapshot"]["reading"]["original"] =
            json!({"id":"b17","rev":2,"digest":digest(forged)});
        let edited: SpeechProject = serde_json::from_value(input).unwrap();
        edited.validate_performance().unwrap();
        assert!(storage::save(root.path(), "book", &edited).unwrap_err().contains("replaced recording"));
        assert!(storage::edit(root.path(), "book", |old| *old = edited).is_err());
        assert_eq!(fs::read(file).unwrap(), before);
    }
}

#[test]
fn queued_text_can_change_cast_or_selection_in_the_next_save() {
    for change in ["voice", "selection", "engine", "speaker", "insert", "remove", "move"] {
        let root = tempfile::tempdir().unwrap();
        let mut local: SpeechProject = serde_json::from_value(history()).unwrap();
        let extra = || Block {
            id: "other".into(), text: "Other".into(), speaker: "A".into(), ..Default::default()
        };
        if matches!(change, "remove" | "move") {
            local.chapters[0].blocks.push(extra());
        }
        storage::save(root.path(), "book", &local).unwrap();
        for text in ["First", "Second"] {
            let b = local.block_mut("b17").unwrap();
            b.text = text.into();
            if text == "Second" {
                match change {
                    "selection" => b.active = Some(1),
                    "voice" => b.voice = Some("different".into()),
                    "speaker" => b.speaker = "B".into(),
                    "insert" => local.chapters[0].blocks.push(extra()),
                    "remove" => { local.chapters[0].blocks.pop(); }
                    "move" => local.chapters[0].blocks.swap(0, 1),
                    _ => b.engine = Some("qwen3-tts".into()),
                }
            }
            let mut request = local.clone();
            storage::edit(root.path(), "book", |current| {
                reset_moved_checks(&mut request, current);
                *current = request;
            }).unwrap();
        }
        let saved = storage::load(root.path(), "book").unwrap();
        assert_eq!(saved.blocks().find(|b| b.id == "b17").unwrap().text, "Second");
        assert!(saved.blocks().map(|b| &b.id).eq(local.blocks().map(|b| &b.id)));
        assert!(saved.performance.unwrap().bindings.unwrap()[0].reading.is_none());
        if change == "speaker" {
            let file = root.path().join("book/project.json");
            let before = fs::read(&file).unwrap();
            local.reading_revisions.insert("b17@1".into(), "forged".into());
            assert!(storage::edit(root.path(), "book", |current| {
                reset_moved_checks(&mut local, current);
                *current = local;
            }).is_err());
            assert_eq!(fs::read(file).unwrap(), before);
        }
    }
}

#[test]
fn deleting_the_last_binding_allows_queued_insertions_and_undo() {
    let root = tempfile::tempdir().unwrap();
    let ws = root.path();
    let mut local = dictionary_dependent_book();
    local.dictionary.clear();
    local.chapters[0].blocks.push(Block {
        id: "other".into(), text: "Other".into(), speaker: "A".into(), ..Default::default()
    });
    storage::save(ws, "book", &local).unwrap();
    let submit = |mut incoming: SpeechProject| {
        storage::edit(ws, "book", |fresh| {
            reset_moved_checks(&mut incoming, fresh);
            *fresh = incoming;
        }).unwrap();
        storage::load(ws, "book").unwrap()
    };
    let removed = local.chapters[0].blocks.remove(0);
    assert!(submit(local.clone()).performance.is_none());
    local.chapters[0].blocks.push(Block {
        id: "added".into(), text: "Added".into(), speaker: "A".into(), ..Default::default()
    });
    let queued = submit(local.clone());
    assert!(queued.performance.is_none() && queued.reading_revisions.is_empty());
    local.chapters[0].blocks.insert(0, removed);
    let restored = submit(local.clone());
    assert_eq!(restored.performance, local.performance);
    assert_eq!(restored.reading_revisions, local.reading_revisions);
}

#[test]
fn queued_structural_edits_use_the_matching_predecessor_layout() {
    for change in ["insert", "reorder", "text_then_delete"] {
        let root = tempfile::tempdir().unwrap();
        let ws = root.path();
        let mut input = valid_link("automatic");
        let reading = input["performance"]["plans"][1]["snapshot"]["reading"].clone();
        input["performance"]["bindings"].as_array_mut().unwrap().push(json!({
            "schema":1, "blockId":"b18", "mode":"explicit", "reading":reading
        }));
        let mut local: SpeechProject = serde_json::from_value(input).unwrap();
        let extra = |id: &str| Block {
            id: id.into(), text: "Extra".into(), speaker: "A".into(), ..Default::default()
        };
        local.chapters[0].blocks.push(extra("other"));
        storage::save(ws, "book", &local).unwrap();
        let submit = |mut request: SpeechProject| storage::edit(ws, "book", |fresh| {
            reset_moved_checks(&mut request, fresh);
            *fresh = request;
            fresh.clone()
        });
        let original = local.clone();
        if change == "text_then_delete" {
            local.block_mut("b17").unwrap().text = "Edited".into();
            submit(local.clone()).unwrap();
        }
        let removed = local.chapters[0].blocks.remove(1);
        let deleted = submit(local.clone()).unwrap();
        assert!(!deleted.reading_revisions.contains_key("b18@1"));
        if change == "insert" {
            local.chapters[0].blocks.push(extra("added"));
        } else {
            local.chapters[0].blocks.swap(0, 1);
        }
        let file = ws.join("book/project.json");
        let before = fs::read(&file).unwrap();
        let revision = crate::app::project_revision_at(&ws.join("book")).unwrap();
        let mut forged = local.clone();
        forged.reading_revisions.insert("b18@1".into(), "forged".into());
        assert!(submit(forged).is_err());
        let mut lost_history = local.clone();
        lost_history.chapters[0].blocks.retain(|b| b.id != "b17");
        assert!(submit(lost_history).is_err());
        assert_eq!(fs::read(&file).unwrap(), before);
        assert_eq!(crate::app::project_revision_at(&ws.join("book")).unwrap(), revision);
        let saved = submit(local.clone()).unwrap();
        assert_eq!(saved, storage::load(ws, "book").unwrap());
        assert_eq!(saved.performance, deleted.performance);
        assert!(saved.blocks().map(|b| &b.id).eq(local.blocks().map(|b| &b.id)));
        local.chapters[0].blocks = original.chapters[0].blocks.clone();
        if change == "text_then_delete" {
            local.block_mut("b17").unwrap().text = "Edited".into();
        }
        let partial = submit(local).unwrap();
        let doc = partial.performance.as_ref().unwrap();
        assert_eq!(doc.takes, original.performance.as_ref().unwrap().takes);
        let bindings = doc.bindings.as_ref().unwrap();
        assert_eq!(bindings[0].reading.is_some(), change != "text_then_delete");
        assert_eq!(bindings[1].block_id, removed.id);
        assert!(bindings[1].reading.is_some());
        assert_eq!(partial, storage::load(ws, "book").unwrap());
    }
}

#[test]
fn queued_generations_evict_old_book_inputs() {
    let book: SpeechProject = serde_json::from_value(history()).unwrap();
    let mut previous = None;
    for generation in 0..32u8 {
        let mut next = QueuedPerformance::new([generation; 32]);
        next.record(previous, BookInputs::capture(&book), [generation + 1; 32]);
        assert!(next.predecessors.len() <= 4);
        previous = Some(next);
    }
    let replay = previous.unwrap();
    assert_eq!(replay.predecessors.iter().map(|(id, _)| id[0]).collect::<Vec<_>>(), [31, 30, 29, 28]);
    let mut next = QueuedPerformance::new([32; 32]);
    next.replayed = Some([28; 32]);
    next.record(Some(replay), BookInputs::capture(&book), [33; 32]);
    assert_eq!(next.predecessors.iter().map(|(id, _)| id[0]).collect::<Vec<_>>(), [32, 28, 31, 30]);
}

#[test]
fn queued_edits_can_span_two_different_binding_invalidations() {
    let root = tempfile::tempdir().unwrap();
    let mut input = valid_link("automatic");
    let reading = input["performance"]["plans"][1]["snapshot"]["reading"].clone();
    input["performance"]["bindings"].as_array_mut().unwrap().push(json!({
        "schema":1,"blockId":"b18","mode":"explicit","reading":reading
    }));
    let book: SpeechProject = serde_json::from_value(input).unwrap();
    storage::save(root.path(), "book", &book).unwrap();
    let mut local = book.clone();
    for (id, text) in [("b17","First"), ("b18","Second"), ("b17","Third")] {
        local.block_mut(id).unwrap().text = text.into();
        let mut request = local.clone();
        storage::edit(root.path(), "book", |was| {
            reset_moved_checks(&mut request, was);
            *was = request;
        }).unwrap();
    }
    let loaded = storage::load(root.path(), "book").unwrap();
    assert_eq!(loaded.chapters[0].blocks[0].text, "Third");
    assert_eq!(loaded.chapters[0].blocks[1].text, "Second");
    let doc = loaded.performance.unwrap();
    assert!(doc.bindings.unwrap().iter().all(|b| b.reading.is_none()));
    assert_eq!(doc.takes, book.performance.as_ref().unwrap().takes);
    let submit = |mut incoming: SpeechProject| {
        storage::edit(root.path(), "book", |was| {
            reset_moved_checks(&mut incoming, was);
            *was = incoming;
            was.clone()
        })
    };
    local.block_mut("b17").unwrap().text = TEXT.into();
    let file = root.path().join("book/project.json");
    let before = fs::read(&file).unwrap();
    let mut forged = local.clone();
    forged.reading_revisions.insert("b18@1".into(), "forged".into());
    assert!(submit(forged).is_err());
    assert_eq!(fs::read(&file).unwrap(), before);
    let partial = submit(local).unwrap();
    assert_eq!(partial, storage::load(root.path(), "book").unwrap());
    let bindings = partial.performance.unwrap().bindings.unwrap();
    assert!(bindings[0].reading.is_some());
    assert!(bindings[1].reading.is_none());
    assert!(!partial.reading_revisions.contains_key("b18@1"));
    assert_eq!(submit(book.clone()).unwrap().performance, book.performance);
}

#[test]
fn queued_bound_text_edits_preserve_history_and_allow_undo() {
    for projected in [false, true] {
        let root = tempfile::tempdir().unwrap();
        let initial: SpeechProject = serde_json::from_value(history()).unwrap();
        storage::save(root.path(), "book", &initial).unwrap();
        let submit = |mut incoming: SpeechProject| {
            storage::edit(root.path(), "book", |current| {
                reset_moved_checks(&mut incoming, current);
                *current = incoming;
                current.clone()
            })
        };
        for text in ["First", "Queued", "Third"] {
            let mut next = initial.clone();
            if projected { next.remove_private_performance(); }
            next.block_mut("b17").unwrap().text = text.into();
            let saved = submit(next).unwrap();
            assert_eq!(saved, storage::load(root.path(), "book").unwrap());
            assert_eq!(saved.chapters[0].blocks[0].text, text);
            let doc = saved.performance.as_ref().unwrap();
            assert!(doc.bindings.as_ref().unwrap()[0].reading.is_none());
            assert_eq!(doc.takes, initial.performance.as_ref().unwrap().takes);
            assert_eq!(saved.reading_revisions, initial.reading_revisions);
        }
        let file = root.path().join("book/project.json");
        let before = fs::read(&file).unwrap();
        let mut forged = initial.clone();
        forged.block_mut("b17").unwrap().text = "Fourth".into();
        forged.reading_revisions.insert("b17@1".into(), "forged".into());
        assert!(submit(forged).is_err());
        assert_eq!(fs::read(file).unwrap(), before);
        let undo = submit(initial.clone()).unwrap();
        assert_eq!(undo.performance, initial.performance);
        assert_eq!(undo.chapters[0].blocks[0].text, TEXT);
        assert_eq!(storage::load(root.path(), "book").unwrap(), undo);
    }
}

#[test]
fn queued_legacy_updates_and_undo_keep_frozen_text() {
    let root = tempfile::tempdir().unwrap();
    let mut initial: SpeechProject = serde_json::from_value(history()).unwrap();
    initial.performance.as_mut().unwrap().bindings = None;
    storage::save(root.path(), "book", &initial).unwrap();
    for text in ["Edit", "Queued", TEXT, TEXT, "Redo"] {
        let mut next = initial.clone();
        next.block_mut("b17").unwrap().text = text.into();
        let response = storage::edit(root.path(), "book", |current| {
            reset_moved_checks(&mut next, current);
            *current = next;
            current.clone()
        }).unwrap();
        let actual = storage::load(root.path(), "book").unwrap();
        assert_eq!(response, actual);
        assert_eq!(actual.chapters[0].blocks[0].takes[0].text, TEXT);
        assert_eq!(actual.chapters[0].blocks[0].text, text);
    }
}

#[test]
fn unpinned_import_preserves_rollback_identity() {
    let root = tempfile::tempdir().unwrap();
    let mut book: SpeechProject = serde_json::from_value(history()).unwrap();
    book.performance.as_mut().unwrap().bindings = None;
    let block = book.block_mut("b17").unwrap();
    block.active = Some(1);
    block.takes[0].file = "original.flac".into();
    storage::save(root.path(), "book", &book).unwrap();
    let before = storage::try_edit(root.path(), "book", |current| {
        let block = current.block_mut("b17").unwrap();
        let before = block.clone();
        block.text = "Import".into();
        block.takes.push(Take { n: 3, text: "Import".into(), ..Default::default() });
        block.active = Some(3);
        jobs::clear_review(block);
        Ok(before)
    }).unwrap();
    storage::edit(root.path(), "book", |current| {
        let block = current.block_mut("b17").unwrap();
        block.takes.pop();
        block.text.clone_from(&before.text);
        assert!(jobs::same_recording(block, &before.takes[0]));
        block.active = before.active;
        jobs::restore_review(block, &before);
        assert!(jobs::same_selection(block, &before));
    }).unwrap();
    let restored = storage::load(root.path(), "book").unwrap();
    assert!(active_approved(&restored.chapters[0].blocks[0]));
}

#[test]
fn pinned_legacy_import_keeps_the_pending_selection() {
    let root = tempfile::tempdir().unwrap();
    let mut book: SpeechProject = serde_json::from_value(history()).unwrap();
    book.performance.as_mut().unwrap().bindings = None;
    book.block_mut("b17").unwrap().pinned = Some(1);
    storage::save(root.path(), "book", &book).unwrap();
    let file = root.path().join("book/project.json");
    let bytes = fs::read(&file).unwrap();
    storage::save(root.path(), "book", &book).unwrap();
    assert_eq!(fs::read(file).unwrap(), bytes);
    let pending = storage::try_edit(root.path(), "book", |current| {
        let block = current.block_mut("b17").unwrap();
        block.text = "New recording".into();
        block.takes.push(Take {
            n: 3, source: "own".into(), pending_recording: Some("digest".into()),
            text: block.text.clone(), ..Default::default()
        });
        Ok(block.clone())
    }).unwrap();
    let loaded = storage::load(root.path(), "book").unwrap();
    assert!(jobs::same_selection(&loaded.chapters[0].blocks[0], &pending));
    assert_eq!(pending.takes[0].text, TEXT);
}

#[test]
fn legacy_source_survives_author_edits() {
    for direct in [false, true] {
        let root = tempfile::tempdir().unwrap();
        let mut book: SpeechProject = serde_json::from_value(history()).unwrap();
        storage::save(root.path(), "book", &book).unwrap();
        book.performance.as_mut().unwrap().bindings = None;
        book.block_mut("b17").unwrap().text = "Another line".into();
        if direct {
            storage::save(root.path(), "book", &book).unwrap();
        } else {
            storage::edit(root.path(), "book", |old| *old = book).unwrap();
        }
        let mut loaded = storage::load(root.path(), "book").unwrap();
        let block = loaded.block_mut("b17").unwrap();
        assert_eq!(block.text, "Another line");
        assert_eq!(block.takes[0].text.as_bytes(), TEXT.as_bytes());
        assert!(block.takes[1].text.is_empty());
        assert_eq!(loaded.reading_revisions["b17@1"], TEXT);
        storage::save(root.path(), "book", &loaded).unwrap();
    }
}

#[test]
fn measured_recording_duration_is_preserved() {
    let root = tempfile::tempdir().unwrap();
    let mut input = valid_link("explicit");
    input["chapters"][0]["blocks"][0]["takes"][0]["duration"] = json!(1.0);
    let plan = &mut input["performance"]["plans"][1];
    plan["snapshot"]["transition"]["previous"]["audio"]["to"] = json!(24000);
    plan["referencePolicy"]["audio"]["to"] = json!(24000);
    let book: SpeechProject = serde_json::from_value(input).unwrap();
    storage::save(root.path(), "book", &book).unwrap();
    let file = root.path().join("book/project.json");
    let before = fs::read(&file).unwrap();
    for duration in [0.0, 10.0] {
        let mut invalid = book.clone();
        invalid.block_mut("b17").unwrap().takes[0].duration = duration;
        let plan = &mut invalid.performance.as_mut().unwrap().plans.as_mut().unwrap()[1];
        plan.snapshot.transition.previous.as_mut().unwrap().audio.to = 48000;
        plan.reference_policy.as_mut().unwrap().audio.to = 48000;
        assert!(storage::save(root.path(), "book", &invalid).unwrap_err().contains("replaced recording"));
        let error = storage::edit(root.path(), "book", |current| *current = invalid).unwrap_err();
        assert!(error.contains("replaced recording"));
        assert_eq!(fs::read(&file).unwrap(), before);
    }
}

#[test]
fn predecessor_duration() {
    for mode in ["explicit", "live", "automatic"] {
        let mut input = valid_link(mode);
        input["chapters"][0]["blocks"][0]["takes"][0]["duration"] = json!(1.0);
        for end in [24000, 24001, 240000] {
            let plan = &mut input["performance"]["plans"][1];
            plan["snapshot"]["transition"]["previous"]["audio"]["to"] = json!(end);
            if let Some(policy) = plan.get_mut("referencePolicy") {
                policy["audio"]["to"] = json!(end);
            }
            let book: SpeechProject = serde_json::from_value(input.clone()).unwrap();
            let result = book.validate_performance();
            if end == 24000 {
                result.unwrap();
            } else {
                assert!(result.unwrap_err().contains("exceeds the recorded take"), "{mode}: {end}");
            }
        }
        let plan = &mut input["performance"]["plans"][1];
        plan["engine"] = json!("drama");
        plan["snapshot"]["referenceMode"] = json!("auto");
        plan.as_object_mut().unwrap().remove("referencePolicy");
        let book: SpeechProject = serde_json::from_value(input).unwrap();
        assert!(book.validate_performance().unwrap_err().contains("exceeds the recorded take"));
    }
}

#[test]
fn current_sample_selection() {
    let mut input = history();
    let doc = &mut input["performance"];
    let mut second = doc["samples"][0].clone();
    second["id"] = json!("another");
    doc["samples"].as_array_mut().unwrap().push(second);
    doc["bindings"][0]["sample"]["id"] = json!("another");
    let mut book: SpeechProject = serde_json::from_value(input).unwrap();
    book.validate_performance().unwrap();
    book.performance.as_mut().unwrap().takes = None;
    assert!(book.validate_performance().unwrap_err().contains("current sample binding"));
    let plan = &mut book.performance.as_mut().unwrap().plans.as_mut().unwrap()[0];
    plan.sample.as_mut().unwrap().id = "another".into();
    book.validate_performance().unwrap();
}

#[test]
fn current_clone_prefers_own_reference() {
    let mut book: SpeechProject = serde_json::from_value(history()).unwrap();
    book.block_mut("b17").unwrap().own_ref = Some(OwnRef { file: "original.wav".into(), ..Default::default() });
    book.validate_performance().unwrap();
    book.performance.as_mut().unwrap().takes = None;
    assert!(book.validate_performance().unwrap_err().contains("bypasses"));
    book.block_mut("b17").unwrap().own_ref = None;
    book.validate_performance().unwrap();
    for mode in ["explicit", "live"] {
        let mut linked: SpeechProject = serde_json::from_value(valid_link(mode)).unwrap();
        linked.block_mut("b18").unwrap().own_ref = Some(OwnRef { file: "original.wav".into(), ..Default::default() });
        linked.validate_performance().unwrap();
    }
}

#[test]
fn predecessor_slice_identity() {
    for mode in ["explicit", "live", "automatic"] {
        let mut input = valid_link(mode);
        if mode == "automatic" {
            // A frozen Qwen policy still has to describe the same slice even though
            // the current engine catalog no longer authorizes this continuation.
            input["chapters"][0]["blocks"][1]["takes"] = json!([{"n":1,"text":TEXT}]);
            let doc = &mut input["performance"];
            let mut entry = doc["takes"][0].clone();
            entry["blockId"] = json!("b18");
            entry["planId"] = json!("next");
            doc["takes"].as_array_mut().unwrap().push(entry);
            let mut policy = doc["plans"][0]["referencePolicy"].clone();
            policy["source"] = json!("continuation");
            let plan = &mut doc["plans"][1];
            plan["engine"] = json!("qwen3-tts");
            plan["snapshot"]["referenceMode"] = json!("x_vector_only");
            plan["referencePolicy"] = policy;
        }
        serde_json::from_value::<SpeechProject>(input.clone()).unwrap().validate_performance().unwrap();
        for (field, value) in [
            ("hash", json!(digest("other PCM"))),
            ("format", json!("pcm_f32le_mono")),
            ("from", json!(49)),
            ("to", json!(24047)),
            ("sampleRate", json!(48000)),
        ] {
            let mut bad = input.clone();
            bad["performance"]["plans"][1]["snapshot"]["transition"]["previous"]["audio"][field] = value;
            let book: SpeechProject = serde_json::from_value(bad).unwrap();
            let error = book.validate_performance().unwrap_err();
            assert!(error.contains("previous audio"), "{mode} {field}: {error}");
        }
    }
}

#[test]
fn live_predecessor_requires_recorded_recipe() {
    for retained in [false, true] {
        let mut input = valid_link("live");
        if retained {
            input["chapters"][0]["blocks"][1]["takes"] = json!([{"n":1,"text":TEXT}]);
            let mut entry = input["performance"]["takes"][0].clone();
            entry["blockId"] = json!("b18");
            entry["planId"] = json!("next");
            entry["recipeHash"] = json!(digest("next recipe"));
            input["performance"]["takes"].as_array_mut().unwrap().push(entry);
        }
        let root = tempfile::tempdir().unwrap();
        let file = root.path().join("book/project.json");
        let valid: SpeechProject = serde_json::from_value(input.clone()).unwrap();
        storage::save(root.path(), "book", &valid).unwrap();
        let before = fs::read(&file).unwrap();
        input["performance"]["takes"].as_array_mut().unwrap().remove(0);
        for forged in [false, true] {
            if forged {
                input["performance"]["plans"][1]["snapshot"]["transition"]["previous"]["recipeHash"] =
                    json!(digest("unverified"));
            }
            let invalid: SpeechProject = serde_json::from_value(input.clone()).unwrap();
            let error = storage::save(root.path(), "book", &invalid).unwrap_err();
            assert!(error.contains("no recorded recipe"), "{error}");
            assert_eq!(fs::read(&file).unwrap(), before);
        }
        let bytes = serde_json::to_vec(&input).unwrap();
        fs::write(&file, &bytes).unwrap();
        assert!(storage::load(root.path(), "book").unwrap_err().contains("no recorded recipe"));
        assert_eq!(fs::read(file).unwrap(), bytes);
    }
}

#[test]
fn live_profile_evidence() {
    for (key, value) in [
        ("version", json!("2")),
        ("rules", json!(["changed"])),
        ("pronunciation", json!(["changed"])),
    ] {
        let mut input = valid_link("live");
        let doc = &mut input["performance"];
        doc["plans"][0]["snapshot"]["languagePlan"]["profile"][key] = value.clone();
        for _ in 0..2 {
            let book: SpeechProject = serde_json::from_value(input.clone()).unwrap();
            assert!(book.validate_performance().unwrap_err().contains("previous metadata"), "{key}");
            input["performance"]["plans"].as_array_mut().unwrap().reverse();
        }
        let doc = &mut input["performance"];
        doc["plans"][1]["snapshot"]["languagePlan"]["profile"][key] = value;
        let matched: SpeechProject = serde_json::from_value(input).unwrap();
        matched.validate_performance().unwrap();
    }
}

#[test]
fn retained_predecessor_casting() {
    for mode in ["live", "automatic", "explicit"] {
        let mut input = valid_link(mode);
        input["chapters"][0]["blocks"][1]["takes"] = json!([{"n":1,"text":TEXT}]);
        let doc = &mut input["performance"];
        let mut entry = doc["takes"][0].clone();
        entry["blockId"] = json!("b18");
        entry["planId"] = json!("next");
        entry["recipeHash"] = json!(digest("next recipe"));
        doc["takes"].as_array_mut().unwrap().push(entry);
        doc["plans"][1]["snapshot"]["transition"]["previous"]["sceneId"] = json!("opening");
        let mut book: SpeechProject = serde_json::from_value(input).unwrap();
        book.validate_performance().unwrap();
        let scene = &mut book.performance.as_mut().unwrap().scenes.as_mut().unwrap()[0];
        scene.first_block = "b18".into();
        scene.changes.clear();
        scene.transition_details = None;
        for recast in [false, true] {
            if recast {
                book.block_mut("b17").unwrap().speaker = "B".into();
            }
            let root = tempfile::tempdir().unwrap();
            storage::save(root.path(), "book", &book).unwrap();
            assert_eq!(storage::load(root.path(), "book").unwrap(), book);
            let mut current = book.clone();
            current.performance.as_mut().unwrap().takes.as_mut().unwrap().pop();
            assert!(current.validate_performance().is_err(), "{mode}");
        }
        let previous = book.performance.as_mut().unwrap().plans.as_mut().unwrap()[1]
            .snapshot.transition.previous.as_mut().unwrap();
        previous.recipe_hash = digest("not the recorded recipe");
        assert!(book.validate_performance().unwrap_err().contains("previous recipe"));
    }
}

#[test]
fn retained_predecessors_must_be_acyclic() {
    let mut input = valid_link("live");
    input["chapters"][0]["blocks"][1]["takes"] = json!([{"n":1,"text":TEXT}]);
    let doc = &mut input["performance"];
    let mut entry = doc["takes"][0].clone();
    entry["blockId"] = json!("b18");
    entry["planId"] = json!("next");
    entry["recipeHash"] = json!(digest("next recipe"));
    doc["takes"].as_array_mut().unwrap().push(entry);
    let mut reverse = doc["plans"][1]["snapshot"]["transition"].clone();
    reverse["previous"]["block"] = json!("b18");
    reverse["previous"]["recipeHash"] = json!(digest("next recipe"));
    doc["plans"][0]["snapshot"]["transition"] = reverse;
    doc["plans"][0]["referencePolicy"]["source"] = json!("match_previous");
    let book: SpeechProject = serde_json::from_value(input).unwrap();
    assert!(book.validate_performance().unwrap_err().contains("cyclic recording history"));
}

fn recorded_live_book() -> SpeechProject {
    let mut input = valid_link("live");
    input["chapters"][0]["blocks"][1]["takes"] = json!([{"n":1,"text":TEXT}]);
    let mut entry = input["performance"]["takes"][0].clone();
    entry["blockId"] = json!("b18");
    entry["planId"] = json!("next");
    entry["recipeHash"] = json!(digest("next recipe"));
    input["performance"]["takes"].as_array_mut().unwrap().push(entry);
    serde_json::from_value(input).unwrap()
}

#[test]
fn scene_edits_cannot_erase_recorded_live_dependencies() {
    let root = tempfile::tempdir().unwrap();
    let original = recorded_live_book();
    storage::save(root.path(), "book", &original).unwrap();
    let file = root.path().join("book/project.json");
    let before = fs::read(&file).unwrap();
    for editor in [false, true] {
        let result = storage::edit(root.path(), "book", |was| {
            if editor {
                let mut request = was.clone();
                request.block_mut("b18").unwrap().hidden = true;
                reset_moved_checks(&mut request, was);
                *was = request;
            } else {
                was.block_mut("b18").unwrap().hidden = true;
            }
        });
        assert!(result.is_err());
        assert_eq!(fs::read(&file).unwrap(), before);
        assert_eq!(storage::load(root.path(), "book").unwrap(), original);
    }
}

#[test]
fn live_source_override_is_checked_without_a_binding_language() {
    let mut book: SpeechProject = serde_json::from_value(valid_link("live")).unwrap();
    book.performance.as_mut().unwrap().bindings.as_mut().unwrap()[0].language_plan = None;
    book.block_mut("b17").unwrap().lang = "ru".into();
    book.validate_performance().unwrap();
    book.block_mut("b17").unwrap().lang = "en".into();
    assert!(book.validate_performance().unwrap_err().contains("incompatible live scene state"));
    let mut historical = recorded_live_book();
    historical.block_mut("b17").unwrap().lang = "en".into();
    historical.validate_performance().unwrap();
}

#[test]
fn live_recipes_follow_effective_casting_only_until_recorded() {
    for recorded in [false, true] {
        for change in ["voice", "cast", "engine", "target"] {
            let root = tempfile::tempdir().unwrap();
            let original = if recorded { recorded_live_book() } else {
                serde_json::from_value(valid_link("live")).unwrap()
            };
            storage::save(root.path(), "book", &original).unwrap();
            let mut request = original.clone();
            match change {
                "voice" => request.block_mut("b17").unwrap().voice = Some("another".into()),
                "cast" => { request.cast.insert("A".into(), "new".into()); }
                "engine" => request.block_mut("b17").unwrap().engine = Some("qwen3-tts".into()),
                _ => request.block_mut("b18").unwrap().voice = Some("another".into()),
            }
            let saved = storage::edit(root.path(), "book", |was| {
                reset_moved_checks(&mut request, was);
                *was = request;
                was.clone()
            }).unwrap();
            assert_eq!(saved, storage::load(root.path(), "book").unwrap());
            let doc = saved.performance.as_ref().unwrap();
            assert_eq!(doc.takes, original.performance.as_ref().unwrap().takes);
            if recorded {
                assert_eq!(saved.performance, original.performance);
            } else {
                assert_eq!(doc.plans.as_ref().unwrap().len(), 1, "{change}");
                assert!(!saved.reading_revisions.contains_key("b18@1"));
            }
        }
    }
}

#[test]
fn retained_live_link() {
    let original = recorded_live_book();
    original.validate_performance().unwrap();
    let root = tempfile::tempdir().unwrap();
    for change in ["voice", "mood", "style", "profile", "adjacency"] {
        let mut book = original.clone();
        match change {
            "voice" => book.block_mut("b17").unwrap().voice = Some("another".into()),
            "mood" => {
                let scene = &mut book.performance.as_mut().unwrap().scenes.as_mut().unwrap()[0];
                scene.changes.clear();
                scene.transition_details = None;
            }
            "style" => {
                book.performance.as_mut().unwrap().bindings.as_mut().unwrap()[0].mode = types::Mode::Off;
            }
            "profile" => {
                let doc = book.performance.as_mut().unwrap();
                let mut language = doc.plans.as_ref().unwrap()[0].snapshot.language_plan.clone();
                language.profile.version = "2".into();
                doc.bindings.as_mut().unwrap()[0].language_plan = Some(language);
            }
            "adjacency" => book.chapters[0].blocks.insert(1, Block {
                id: "gap".into(), speaker: "A".into(), text: "Gap".into(), ..Default::default()
            }),
            _ => unreachable!(),
        }
        storage::save(root.path(), "book", &book).unwrap();
        assert_eq!(storage::load(root.path(), "book").unwrap(), book);
        let removed = book.performance.as_mut().unwrap().takes.as_mut().unwrap().pop().unwrap();
        assert_eq!(removed.plan_id, "next");
        assert!(book.validate_performance().unwrap_err().contains("live"), "{change}");
    }
    let mut bad = original.clone();
    let prev = bad.performance.as_mut().unwrap().plans.as_mut().unwrap()[1]
        .snapshot.transition.previous.as_mut().unwrap();
    prev.audio.from += 1;
    assert!(bad.validate_performance().unwrap_err().contains("previous audio"));
    let mut bad = original;
    bad.performance.as_mut().unwrap().plans.as_mut().unwrap()[1]
        .snapshot.transition.previous.as_mut().unwrap().recipe_hash = digest("wrong recipe");
    assert!(bad.validate_performance().unwrap_err().contains("previous recipe"));
}

#[test]
fn independently_decoded_qc_target_matches_loaded_legacy_take() {
    let root = tempfile::tempdir().unwrap();
    let mut input = valid_link("automatic");
    input["chapters"][0]["blocks"][0]["takes"][0]["file"] = json!("legacy.flac");
    let bytes = serde_json::to_vec(&input).unwrap();
    let dir = root.path().join("book");
    fs::create_dir(&dir).unwrap();
    fs::write(dir.join("project.json"), &bytes).unwrap();
    let planned = storage::load(root.path(), "book").unwrap();
    let mut current: SpeechProject = serde_json::from_slice(&bytes).unwrap();
    infer_approvals(&mut current);
    assert!(current.chapters[0].blocks[0].takes[0].text_inferred);
    assert_eq!(planned.chapters, current.chapters);
    assert_eq!(fs::read(dir.join("project.json")).unwrap(), bytes);
}

#[test]
fn inferred_history_never_supplies_continuation_words() {
    for spoken in [None, Some("Actual words".to_string())] {
        let root = tempfile::tempdir().unwrap();
        let mut book: SpeechProject = serde_json::from_value(valid_link("automatic")).unwrap();
        let take = &mut book.block_mut("b17").unwrap().takes[0];
        take.file = "old.flac".into();
        take.spoken_text = spoken.clone();
        let mut plain = book.clone();
        plain.remove_private_performance();
        let words = |project: &SpeechProject| {
            let line = &project.chapters[0].blocks[1];
            let (_, take) = continuation_source(project, line).unwrap();
            take.spoken_text.as_ref().unwrap_or(&take.text).clone()
        };
        let key = |project: &SpeechProject| {
            synth_key(project, &project.chapters[0].blocks[1], "base", "higgs", 12.0, "")
        };
        storage::save(root.path(), "book", &plain).unwrap();
        storage::save(root.path(), "book", &book).unwrap();
        let saved = storage::load(root.path(), "book").unwrap();
        assert_eq!(words(&saved), words(&plain));
        assert_eq!(key(&saved), key(&plain));
        assert!(saved.chapters[0].blocks[0].takes[0].text_inferred);
        storage::save(root.path(), "book", &book).unwrap();
        assert_eq!(storage::load(root.path(), "book").unwrap(), saved);
    }
}

#[test]
fn attached_validation_keeps_the_workspace_limit() {
    let root = tempfile::tempdir().unwrap();
    let models = root.path().join("models");
    fs::create_dir(&models).unwrap();
    fs::write(models.join("active.json"), br#"{"higgs_ref_secs":"4"}"#).unwrap();
    let mut input = valid_link("automatic");
    input["chapters"][0]["blocks"][0]["takes"][0]["duration"] = json!(6.0);
    input["performance"]["plans"][1]["snapshot"]["transition"] = json!({"mode":"off","source":"library"});
    let ws = root.path().join("workspace");
    let dir = ws.join("book");
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join("project.json"), input.to_string()).unwrap();
    let mut book: SpeechProject = serde_json::from_value(input).unwrap();
    assert!(book.validate_performance().is_err());
    storage::attach_dictionary(&ws, "book", &mut book).unwrap();
    crate::speech::validate(&book).unwrap();
    assert!(json!(book).get("attached_root").is_none());
    let loaded = storage::load(&ws, "book").unwrap();
    crate::speech::validate(&loaded).unwrap();
    assert_eq!(loaded, book);
    assert_eq!(loaded, serde_json::from_value::<SpeechProject>(json!(loaded)).unwrap());
    let mut rebuilt = loaded.clone();
    rebuilt.reconcile_rebuilt_chapters();
    assert_eq!(rebuilt, loaded);
}

#[test]
fn library_plan_must_not_bypass_an_eligible_continuation() {
    let mut input = valid_link("automatic");
    let plan = &mut input["performance"]["plans"][1];
    plan["snapshot"]["transition"] = json!({"mode":"off","source":"library"});
    let mut book: SpeechProject = serde_json::from_value(input.clone()).unwrap();
    assert!(book.validate_performance().unwrap_err().contains("bypasses automatic continuation"));
    book.settings.continuation = false;
    book.validate_performance().unwrap();
    book.settings.continuation = true;
    book.block_mut("b17").unwrap().takes[0].duration = 6.0;
    let models = tempfile::tempdir().unwrap();
    fs::write(models.path().join("active.json"), br#"{"higgs_ref_secs":"4"}"#).unwrap();
    book.validate_performance_in(None, Some(models.path())).unwrap();
    book.block_mut("b17").unwrap().takes[0].duration = 4.5;
    assert!(book.validate_performance_in(None, Some(models.path())).is_err());
    input["chapters"][0]["blocks"][1]["takes"] = json!([{"n":1,"text":TEXT}]);
    let doc = &mut input["performance"];
    let mut entry = doc["takes"][0].clone();
    entry["blockId"] = json!("b18");
    entry["planId"] = json!("next");
    doc["takes"].as_array_mut().unwrap().push(entry);
    serde_json::from_value::<SpeechProject>(input).unwrap().validate_performance().unwrap();
}

#[test]
fn reopening_evicts_only_recipes_invalidated_by_external_settings() {
    let root = tempfile::tempdir().unwrap();
    let ws = root.path().join("workspace");
    let models = root.path().join("models");
    fs::create_dir(&models).unwrap();
    let mut input = valid_link("automatic");
    input["chapters"][0]["blocks"][0]["takes"][0]["duration"] = json!(6.0);
    let language = &mut input["performance"]["plans"][1]["snapshot"]["languagePlan"];
    language["segments"] = json!([{
        "from":6, "to":8, "expected":"中文", "textLang":language["textLang"],
        "speechLang":language["speechLang"], "profile":language["profile"]
    }]);
    let book: SpeechProject = serde_json::from_value(input).unwrap();
    storage::save(&ws, "book", &book).unwrap();
    let file = ws.join("book/project.json");
    let original = fs::read(&file).unwrap();
    for limit in [4, 12] {
        fs::write(models.join("active.json"), json!({"higgs_ref_secs":limit.to_string()}).to_string()).unwrap();
        if limit == 12 {
            crate::text::pron_dict::save_global(root.path(), &[crate::text::pron_dict::Entry {
                id:"group".into(), find:"中文 Да".into(), say:"phrase".into(), ..Default::default()
            }]).unwrap();
        }
        let loaded = storage::load(&ws, "book").unwrap();
        crate::speech::validate(&loaded).unwrap();
        let doc = loaded.performance.unwrap();
        assert_eq!(doc.plans.unwrap().len(), 1);
        assert_eq!(doc.takes, book.performance.as_ref().unwrap().takes);
        assert_eq!(fs::read(&file).unwrap(), original);
    }
}

#[test]
fn configured_continuation_limit_only_applies_to_current_plans() {
    let models = tempfile::tempdir().unwrap();
    fs::write(models.path().join("active.json"), br#"{"higgs_ref_secs":"4"}"#).unwrap();
    let mut input = valid_link("automatic");
    for duration in [4.5, 4.501, 6.0] {
        input["chapters"][0]["blocks"][0]["takes"][0]["duration"] = json!(duration);
        let book: SpeechProject = serde_json::from_value(input.clone()).unwrap();
        book.validate_performance().unwrap();
        assert_eq!(book.validate_performance_in(None, Some(models.path())).is_ok(), duration <= 4.5);
    }
    input["chapters"][0]["blocks"][1]["takes"] = json!([{"n":1,"text":TEXT}]);
    let doc = &mut input["performance"];
    let mut entry = doc["takes"][0].clone();
    entry["blockId"] = json!("b18");
    entry["planId"] = json!("next");
    doc["takes"].as_array_mut().unwrap().push(entry);
    let book: SpeechProject = serde_json::from_value(input).unwrap();
    book.validate_performance().unwrap();
    book.validate_performance_in(None, Some(models.path())).unwrap();
}

#[test]
fn automatic_reference_requires_an_eligible_clone_take() {
    let mut input = valid_link("automatic");
    let plan = &mut input["performance"]["plans"][1];
    plan["snapshot"]["transition"]["previous"]["audio"]["to"] = json!(9000);
    for duration in [0.0, 0.4, 0.5, 0.51, 12.5, 12.501, 20.0] {
        input["chapters"][0]["blocks"][0]["takes"][0]["duration"] = json!(duration);
        let book: SpeechProject = serde_json::from_value(input.clone()).unwrap();
        assert_eq!(book.validate_performance().is_ok(), duration > 0.5 && duration <= 12.5);
    }
    let plan = &mut input["performance"]["plans"][1];
    plan["voiceKind"] = json!("preset");
    plan["snapshot"]["referenceMode"] = json!("auto");
    plan.as_object_mut().unwrap().remove("referencePolicy");
    let book: SpeechProject = serde_json::from_value(input).unwrap();
    assert!(book.validate_performance().is_err());
}

#[test]
fn automatic_requires_engine_support() {
    let mut input = valid_link("automatic");
    input["settings"]["engine"] = json!("qwen3-tts");
    let stale: SpeechProject = serde_json::from_value(input.clone()).unwrap();
    assert!(stale.validate_performance().unwrap_err().contains("automatic continuation"));
    let doc = &mut input["performance"];
    let mut policy = doc["plans"][0]["referencePolicy"].clone();
    policy["source"] = json!("continuation");
    let plan = &mut doc["plans"][1];
    plan["engine"] = json!("qwen3-tts");
    plan["snapshot"]["referenceMode"] = json!("x_vector_only");
    plan["referencePolicy"] = policy;
    let book: SpeechProject = serde_json::from_value(input).unwrap();
    assert!(book.validate_performance().unwrap_err().contains("automatic continuation"));
}

#[test]
fn changing_selection_cannot_hide_invalid_plan_input() {
    let root = tempfile::tempdir().unwrap();
    let book: SpeechProject = serde_json::from_value(valid_link("automatic")).unwrap();
    storage::save(root.path(), "book", &book).unwrap();
    let file = root.path().join("book/project.json");
    let original = fs::read(&file).unwrap();
    for case in ["duplicate", "foreign_duplicate", "foreign_first", "foreign", "revision"] {
        let mut submitted = book.clone();
        submitted.block_mut("b17").unwrap().active = Some(2);
        let plans = submitted.performance.as_mut().unwrap().plans.as_mut().unwrap();
        let mut foreign = plans[1].clone();
        foreign.snapshot.project_id = "other".into();
        match case {
            "duplicate" => plans.push(plans[1].clone()),
            "foreign_duplicate" => plans.push(foreign),
            "foreign_first" => plans.insert(0, foreign),
            "foreign" => plans[1] = foreign,
            "revision" => {
                submitted.reading_revisions.insert("b18@1".into(), "different".into());
            }
            _ => unreachable!(),
        }
        let result = storage::try_edit(root.path(), "book", |current| {
            let document = submitted.performance.clone();
            reset_moved_checks(&mut submitted, current);
            assert_eq!(submitted.performance, document, "{case}");
            *current = submitted;
            Ok(())
        });
        assert!(result.is_err(), "{case}");
        assert_eq!(fs::read(&file).unwrap(), original, "{case}");
    }
}

#[test]
fn synthesis_edits_drop_only_current_recipes() {
    for change in ["direction", "params", "defaults"] {
        let root = tempfile::tempdir().unwrap();
        let book: SpeechProject = serde_json::from_value(valid_link("automatic")).unwrap();
        storage::save(root.path(), "book", &book).unwrap();
        storage::edit(root.path(), "book", |fresh| {
            let mut edited = fresh.clone();
            match change {
                "direction" => edited.block_mut("b18").unwrap().direction = "Whisper".into(),
                "params" => {
                    let mut params = edited.settings.params.clone();
                    params.temperature = 0.37;
                    edited.block_mut("b18").unwrap().params = Some(params);
                }
                _ => edited.settings.params.temperature = 0.37,
            }
            reset_moved_checks(&mut edited, fresh);
            *fresh = edited;
        }).unwrap();
        let doc = storage::load(root.path(), "book").unwrap().performance.unwrap();
        let before = book.performance.unwrap();
        assert_eq!(doc.plans.unwrap(), before.plans.unwrap()[..1]);
        assert_eq!(doc.takes, before.takes);
        assert_eq!(doc.bindings, before.bindings);
    }
}

#[test]
fn moving_explicit_source_out_of_scene_retires_the_link() {
    let root = tempfile::tempdir().unwrap();
    let mut input = valid_link("explicit");
    input["performance"]["plans"][1]["snapshot"]["transition"]["previous"]["sceneId"] = json!("opening");
    let scene = &mut input["performance"]["scenes"][0];
    scene["firstBlock"] = json!("start");
    scene["changes"][0]["blockId"] = json!("start");
    scene["transitionDetails"][0]["blockId"] = json!("start");
    scene["transitionDetails"][0]["untilBlock"] = json!("start");
    let mut book: SpeechProject = serde_json::from_value(input).unwrap();
    book.chapters[0].blocks.insert(0, Block {
        id: "start".into(), speaker: "A".into(), text: "Earlier.".into(), ..Default::default()
    });
    storage::save(root.path(), "book", &book).unwrap();
    let before = book.performance.clone().unwrap();
    book.chapters[0].blocks.swap(0, 1);
    assert!(book.validate_performance().is_err());
    storage::edit(root.path(), "book", |fresh| {
        reset_moved_checks(&mut book, fresh);
        *fresh = book;
    }).unwrap();
    let doc = storage::load(root.path(), "book").unwrap().performance.unwrap();
    assert_eq!(doc.scenes, before.scenes);
    assert_eq!(doc.takes, before.takes);
    assert_eq!(doc.plans.unwrap(), before.plans.unwrap()[..1]);
}

#[test]
fn hidden_scene_boundary_invalidates_inherited_live_mood() {
    let root = tempfile::tempdir().unwrap();
    let mut input = valid_link("live");
    let scene = &mut input["performance"]["scenes"][0];
    scene["firstBlock"] = json!("start");
    scene["changes"][0]["blockId"] = json!("start");
    scene["transitionDetails"][0]["blockId"] = json!("start");
    scene["transitionDetails"][0]["untilBlock"] = json!("start");
    let mut book: SpeechProject = serde_json::from_value(input).unwrap();
    for id in ["middle", "start"] {
        book.chapters[0].blocks.insert(0, Block {
            id: id.into(), speaker: "A".into(), text: "Earlier.".into(), ..Default::default()
        });
    }
    storage::save(root.path(), "book", &book).unwrap();
    let before = book.performance.clone().unwrap();
    book.block_mut("middle").unwrap().hidden = true;
    assert!(book.validate_performance().unwrap_err().contains("incompatible live scene state"));
    storage::edit(root.path(), "book", |fresh| {
        reset_moved_checks(&mut book, fresh);
        *fresh = book;
    }).unwrap();
    let doc = storage::load(root.path(), "book").unwrap().performance.unwrap();
    assert_eq!(doc.scenes, before.scenes);
    assert_eq!(doc.takes, before.takes);
    assert_eq!(doc.plans.unwrap(), before.plans.unwrap()[..1]);
}

#[test]
fn editor_reconciles_scene_and_live_links_without_text_changes() {
    for action in ["hide", "reverse", "insert"] {
        let root = tempfile::tempdir().unwrap();
        let book: SpeechProject = serde_json::from_value(valid_link("live")).unwrap();
        storage::save(root.path(), "book", &book).unwrap();
        let mut edit = book.clone();
        let blocks = &mut edit.chapters[0].blocks;
        match action {
            "hide" => blocks[1].hidden = true,
            "reverse" => blocks.reverse(),
            _ => blocks.insert(1, Block {
                id:"middle".into(), speaker:"A".into(), text:"Between".into(), ..Default::default()
            }),
        }
        let saved = storage::edit(root.path(), "book", |was| {
            reset_moved_checks(&mut edit, was);
            *was = edit;
            was.clone()
        }).unwrap();
        assert_eq!(saved, storage::load(root.path(), "book").unwrap());
        let doc = saved.performance.unwrap();
        assert_eq!(doc.scenes.is_some(), action == "insert");
        assert_eq!(doc.plans.unwrap().len(), 1);
        assert_eq!(doc.takes, book.performance.unwrap().takes);
    }
}

#[test]
fn structural_edits_recompute_the_effective_continuation() {
    for action in ["insert", "reorder", "reveal", "remove", "hide", "disabled", "other_voice"] {
        let mut input = valid_link("automatic");
        input["performance"]["scenes"][0]["lastBlock"] = json!("b17");
        let library = matches!(action, "remove" | "hide" | "disabled");
        if library {
            input["performance"]["plans"][1]["snapshot"]["transition"] = json!({"mode":"off","source":"library"});
        }
        let mut book: SpeechProject = serde_json::from_value(input).unwrap();
        book.settings.continuation = action != "disabled";
        let line = Block {
            id: "intervening".into(), text: "Between".into(), speaker: "A".into(),
            hidden: action == "reveal",
            voice: (action == "other_voice").then(|| "other".into()),
            ..Default::default()
        };
        match action {
            "reorder" => book.chapters[0].blocks.push(line.clone()),
            "remove" | "hide" | "reveal" => book.chapters[0].blocks.insert(1, line.clone()),
            _ => {}
        }
        let root = tempfile::tempdir().unwrap();
        storage::save(root.path(), "book", &book).unwrap();
        let mut edited = book.clone();
        let blocks = &mut edited.chapters[0].blocks;
        match action {
            "reorder" => blocks.swap(1, 2),
            "remove" => { blocks.remove(1); }
            "hide" | "reveal" => blocks[1].hidden = !blocks[1].hidden,
            _ => blocks.insert(1, line),
        }
        let response = storage::edit(root.path(), "book", |was| {
            reset_moved_checks(&mut edited, was);
            *was = edited;
            was.clone()
        }).unwrap();
        assert_eq!(response, storage::load(root.path(), "book").unwrap(), "{action}");
        let doc = response.performance.as_ref().unwrap();
        let unchanged = matches!(action, "disabled" | "other_voice");
        assert_eq!(doc.plans.as_ref().unwrap().len(), if unchanged { 2 } else { 1 }, "{action}");
        assert_eq!(doc.takes, book.performance.as_ref().unwrap().takes);
    }
}

#[test]
fn recording_rollback_rechecks_continuation_before_restoring_current_plans() {
    for enabled in [false, true] {
        for change in ["unchanged", "toggle", "confirm", "selection", "direction", "params", "defaults", "intensity"] {
            let root = tempfile::tempdir().unwrap();
            let mut input = valid_link("automatic");
            if !enabled {
                input["settings"]["continuation"] = json!(false);
                input["performance"]["plans"][1]["snapshot"]["transition"] = json!({"mode":"off","source":"library"});
            }
            let reading = input["performance"]["plans"][1]["snapshot"]["reading"].clone();
            input["performance"]["bindings"].as_array_mut().unwrap().push(json!({
                "schema":1,"blockId":"b18","mode":"explicit","reading":reading
            }));
            let initial: SpeechProject = serde_json::from_value(input).unwrap();
            storage::save(root.path(), "book", &initial).unwrap();
            let original = storage::edit(root.path(), "book", |fresh| {
                let b = fresh.block_mut("b18").unwrap();
                let old = b.clone();
                b.text = "Pending".into();
                b.own_ref = Some(OwnRef { file:"new.wav".into(), text:b.text.clone(), whole:true });
                b.takes.push(Take {
                    n:1, file:"b18-1.flac".into(), source:"own".into(), text:b.text.clone(),
                    pending_recording:Some("recording".into()), ..Default::default()
                });
                b.active = Some(1);
                old
            }).unwrap();
            storage::edit(root.path(), "book", |fresh| match change {
                "toggle" => fresh.settings.continuation = !enabled,
                "direction" => fresh.block_mut("b18").unwrap().direction = "Whisper".into(),
                "params" => {
                    let mut params = fresh.settings.params.clone();
                    params.temperature = 0.37;
                    fresh.block_mut("b18").unwrap().params = Some(params);
                }
                "defaults" => fresh.settings.params.temperature = 0.37,
                "intensity" => fresh.performance.as_mut().unwrap().bindings.as_mut().unwrap()[1]
                    .intensity = Some(0.47),
                "selection" => {
                    let source = fresh.block_mut("b17").unwrap();
                    jobs::clear_review(source);
                    source.active = None;
                }
                _ => {}
            }).unwrap();
            storage::edit(root.path(), "book", |fresh| {
                let b = fresh.block_mut("b18").unwrap();
                if change == "confirm" {
                    b.takes[0].pending_recording = None;
                } else {
                    b.text = original.text;
                    b.own_ref = original.own_ref;
                    b.active = original.active;
                    b.takes = original.takes;
                }
            }).unwrap();
            let saved = storage::load(root.path(), "book").unwrap();
            let doc = saved.performance.as_ref().unwrap();
            let before = initial.performance.as_ref().unwrap();
            assert_eq!(doc.takes, before.takes);
            assert_eq!(doc.plans.as_ref().unwrap()[0], before.plans.as_ref().unwrap()[0]);
            let compatible = matches!(change, "unchanged" | "intensity") || (change == "selection" && !enabled);
            assert_eq!(doc.plans.as_ref().unwrap().len(), if compatible { 2 } else { 1 });
            if change == "intensity" {
                assert_eq!(doc.bindings.as_ref().unwrap()[1].intensity, Some(0.47));
            }
            assert_eq!(doc.bindings.as_ref().unwrap()[1].reading.is_some(), change != "confirm");
            assert_eq!(saved.reading_revisions.contains_key("b18@1"), change != "confirm");
        }
    }
}

#[test]
fn toggling_continuation_and_queued_edits_do_not_restore_stale_plans() {
    for enabled in [false, true] {
        let root = tempfile::tempdir().unwrap();
        let mut input = valid_link("automatic");
        if !enabled {
            input["settings"]["continuation"] = json!(false);
            input["performance"]["plans"][1]["snapshot"]["transition"] = json!({"mode":"off","source":"library"});
        }
        let book: SpeechProject = serde_json::from_value(input).unwrap();
        storage::save(root.path(), "book", &book).unwrap();
        for name in ["First", "Queued"] {
            let mut edit = book.clone();
            edit.settings.continuation = !enabled;
            edit.name = name.into();
            storage::edit(root.path(), "book", |was| {
                reset_moved_checks(&mut edit, was);
                *was = edit;
            }).unwrap();
            let loaded = storage::load(root.path(), "book").unwrap();
            assert_eq!(loaded.name, name);
            assert_eq!(loaded.performance.unwrap().plans.unwrap().len(), 1);
        }
    }
}

#[test]
fn queued_selection_replays_only_an_exact_previously_saved_document() {
    let root = tempfile::tempdir().unwrap();
    let mut initial: SpeechProject = serde_json::from_value(valid_link("automatic")).unwrap();
    let block = initial.block_mut("b17").unwrap();
    block.review.clear();
    block.approved_take = None;
    storage::save(root.path(), "book", &initial).unwrap();
    let submit = |mut incoming: SpeechProject| {
        storage::edit(root.path(), "book", |was| {
            reset_moved_checks(&mut incoming, was);
            *was = incoming;
            was.clone()
        })
    };
    let mut local = initial.clone();
    local.block_mut("b17").unwrap().active = None;
    let first = submit(local.clone()).unwrap();
    assert_eq!(first.performance.as_ref().unwrap().plans.as_ref().unwrap().len(), 1);
    let mut bad = local.clone();
    bad.reading_revisions.insert("b18@1".into(), "forged".into());
    assert!(submit(bad).is_err());
    assert_eq!(storage::load(root.path(), "book").unwrap(), first);
    local.name = "Queued".into();
    let queued = submit(local).unwrap();
    assert_eq!(queued.performance, first.performance);
    assert_eq!(queued.reading_revisions, first.reading_revisions);
    assert_eq!(queued.name, "Queued");
    assert_eq!(submit(initial.clone()).unwrap(), initial);
}

#[test]
fn overlapping_gap_imports_restore_continuation_only_after_both_roll_back() {
    for order in [["left", "right"], ["right", "left"]] {
        for confirmed in [None, Some("left"), Some("right")] {
            let root = tempfile::tempdir().unwrap();
            let ws = root.path();
            let mut book: SpeechProject = serde_json::from_value(valid_link("automatic")).unwrap();
            for (index, id) in ["left", "right"].into_iter().enumerate() {
                book.chapters[0].blocks.insert(index + 1, Block {
                    id: id.into(), speaker: "A".into(), text: "—".into(), ..Default::default()
                });
            }
            storage::save(ws, "book", &book).unwrap();
            for id in ["left", "right"] {
                storage::edit(ws, "book", |fresh| {
                    let gap = fresh.block_mut(id).unwrap();
                    gap.text = "Now speaking.".into();
                    gap.takes.push(Take {
                        n: 1, file: format!("{id}-1.flac"), source: "own".into(), text: gap.text.clone(),
                        duration: 2.0, pending_recording: Some(id.into()), ..Default::default()
                    });
                    gap.active = Some(1);
                }).unwrap();
            }
            for (index, id) in order.into_iter().enumerate() {
                if index == 1 {
                    storage::edit(ws, "book", |fresh| {
                        fresh.performance.as_mut().unwrap().bindings.as_mut().unwrap()[0].intensity = Some(0.33);
                    }).unwrap();
                }
                storage::edit(ws, "book", |fresh| {
                    let gap = fresh.block_mut(id).unwrap();
                    if confirmed == Some(id) {
                        gap.takes[0].pending_recording = None;
                    } else {
                        gap.text = "—".into();
                        gap.active = None;
                        gap.takes.clear();
                    }
                }).unwrap();
                let saved = storage::load(ws, "book").unwrap();
                let doc = saved.performance.as_ref().unwrap();
                let before = book.performance.as_ref().unwrap();
                assert_eq!(doc.takes, before.takes);
                if index == 1 && confirmed.is_none() {
                    assert_eq!(doc.bindings.as_ref().unwrap()[0].intensity, Some(0.33));
                    assert_eq!(doc.plans, before.plans);
                    assert_eq!(saved.reading_revisions, book.reading_revisions);
                } else {
                    assert_eq!(doc.plans.as_ref().unwrap().len(), 1);
                    assert!(!saved.reading_revisions.contains_key("b18@1"));
                }
            }
        }
    }
}

#[test]
fn provisional_speech_in_a_gap_restores_only_compatible_downstream_plans() {
    for change in ["rollback", "confirm", "predecessor", "target"] {
        let root = tempfile::tempdir().unwrap();
        let ws = root.path();
        let mut book: SpeechProject = serde_json::from_value(valid_link("automatic")).unwrap();
        book.chapters[0].blocks.insert(1, Block {
            id: "gap".into(), speaker: "A".into(), text: "—".into(), ..Default::default()
        });
        storage::save(ws, "book", &book).unwrap();
        let original = storage::edit(ws, "book", |fresh| {
            let gap = fresh.block_mut("gap").unwrap();
            let old = gap.clone();
            gap.text = "Now speaking.".into();
            gap.takes.push(Take {
                n: 1, file: "gap-1.flac".into(), source: "own".into(), text: gap.text.clone(),
                duration: 2.0, pending_recording: Some("recording".into()), ..Default::default()
            });
            gap.active = Some(1);
            old
        }).unwrap();
        let pending = storage::load(ws, "book").unwrap();
        assert_eq!(pending.performance.unwrap().plans.unwrap().len(), 1);
        assert!(!pending.reading_revisions.contains_key("b18@1"));
        storage::edit(ws, "book", |fresh| {
            fresh.name = "Unrelated".into();
            match change {
                "predecessor" => {
                    let source = fresh.block_mut("b17").unwrap();
                    jobs::clear_review(source);
                    source.active = None;
                }
                "target" => fresh.block_mut("b18").unwrap().direction = "Whisper".into(),
                _ => {}
            }
        }).unwrap();
        storage::edit(ws, "book", |fresh| {
            let gap = fresh.block_mut("gap").unwrap();
            if change == "confirm" {
                gap.takes[0].pending_recording = None;
            } else {
                *gap = original;
            }
        }).unwrap();
        let saved = storage::load(ws, "book").unwrap();
        let doc = saved.performance.as_ref().unwrap();
        let before = book.performance.as_ref().unwrap();
        assert_eq!(saved.name, "Unrelated");
        assert_eq!(doc.takes, before.takes);
        assert_eq!(doc.plans.as_ref().unwrap()[0], before.plans.as_ref().unwrap()[0]);
        if change == "rollback" {
            assert_eq!(doc.plans, before.plans);
            assert_eq!(saved.reading_revisions, book.reading_revisions);
        } else {
            assert_eq!(doc.plans.as_ref().unwrap().len(), 1, "{change}");
            assert!(!saved.reading_revisions.contains_key("b18@1"));
        }
    }
}

#[test]
fn provisional_predecessor_only_invalidates_plans_on_confirmation() {
    for confirm in [false, true] {
        let root = tempfile::tempdir().unwrap();
        let mut book: SpeechProject = serde_json::from_value(valid_link("automatic")).unwrap();
        let block = book.block_mut("b17").unwrap();
        block.review.clear();
        block.approved_take = None;
        block.takes[1].duration = 2.0;
        storage::save(root.path(), "book", &book).unwrap();
        storage::edit(root.path(), "book", |fresh| {
            let block = fresh.block_mut("b17").unwrap();
            block.takes.push(Take {
                n:3, file:"b17-3.flac".into(), source:"own".into(), duration:2.0,
                pending_recording: Some("digest".into()), ..Default::default()
            });
            block.active = Some(3);
        }).unwrap();
        assert_eq!(storage::load(root.path(), "book").unwrap().performance, book.performance);
        book.name = "Unrelated".into();
        storage::edit(root.path(), "book", |fresh| fresh.name.clone_from(&book.name)).unwrap();
        let dir = root.path().join("book");
        let file = dir.join("project.json");
        let before = fs::read(&file).unwrap();
        let revision = crate::app::project_revision_at(&dir).unwrap();
        for number in [2, 3] {
            let mut redirected = storage::load(root.path(), "book").unwrap();
            let plan = &mut redirected.performance.as_mut().unwrap().plans.as_mut().unwrap()[1];
            plan.snapshot.transition.previous.as_mut().unwrap().take = number;
            let error = storage::save(root.path(), "book", &redirected).unwrap_err();
            assert!(error.contains("invalid automatic continuation source"), "{error}");
            let error = storage::edit(root.path(), "book", |fresh| {
                reset_moved_checks(&mut redirected, fresh);
                *fresh = redirected;
            }).unwrap_err();
            assert!(error.contains("invalid automatic continuation source"), "{error}");
            assert_eq!(fs::read(&file).unwrap(), before);
            assert_eq!(crate::app::project_revision_at(&dir).unwrap(), revision);
        }
        storage::edit(root.path(), "book", |fresh| {
            let block = fresh.block_mut("b17").unwrap();
            if confirm {
                block.takes[2].pending_recording = None;
            } else {
                block.takes.pop();
                block.active = Some(1);
            }
        }).unwrap();
        let loaded = storage::load(root.path(), "book").unwrap();
        if confirm {
            assert_eq!(loaded.performance.unwrap().plans.unwrap().len(), 1);
        } else {
            assert_eq!(loaded, book);
        }
    }
}

#[test]
fn rendering_a_new_predecessor_invalidates_only_current_recipes() {
    for mode in ["automatic", "library", "retained"] {
        let mut input = valid_link("automatic");
        if mode == "library" {
            input["chapters"][0]["blocks"][0]["takes"][0]["duration"] = json!(0.4);
            input["performance"]["plans"][1]["snapshot"]["transition"] = json!({"mode":"off","source":"library"});
        } else if mode == "retained" {
            input["chapters"][0]["blocks"][1]["takes"] = json!([{"n":1,"text":TEXT}]);
            let doc = &mut input["performance"];
            let mut entry = doc["takes"][0].clone();
            entry["blockId"] = json!("b18");
            entry["planId"] = json!("next");
            doc["takes"].as_array_mut().unwrap().push(entry);
        }
        let mut book: SpeechProject = serde_json::from_value(input).unwrap();
        let first = book.block_mut("b17").unwrap();
        first.review.clear();
        first.approved_take = None;
        let root = tempfile::tempdir().unwrap();
        storage::save(root.path(), "book", &book).unwrap();
        let select_new = |project: &mut SpeechProject| {
            let block = project.block_mut("b17").unwrap();
            block.takes.push(Take {
                n: 3, duration: 2.0, file: "new.wav".into(), text: TEXT.into(), ..Default::default()
            });
            block.active = Some(3);
        };
        storage::try_edit(root.path(), "book", |fresh| {
            select_new(fresh);
            Ok(())
        }).unwrap();
        let loaded = storage::load(root.path(), "book").unwrap();
        let mut put = book.clone();
        select_new(&mut put);
        reset_moved_checks(&mut put, &book);
        assert_eq!(loaded, put);
        let doc = loaded.performance.as_ref().unwrap();
        assert_eq!(doc.takes, book.performance.as_ref().unwrap().takes);
        assert_eq!(doc.plans.as_ref().unwrap().len(), if mode == "retained" { 2 } else { 1 });
        assert_eq!(loaded.reading_revisions.contains_key("b18@1"), mode == "retained");
    }
}

#[test]
fn predecessor_hash_must_be_a_snapshot_reference_without_a_policy() {
    for mode in ["automatic", "live"] {
        let mut input = valid_link(mode);
        let plan = &mut input["performance"]["plans"][1];
        plan["engine"] = json!("higgs");
        plan["snapshot"]["referenceMode"] = json!("auto");
        plan.as_object_mut().unwrap().remove("referencePolicy");
        let mut book: SpeechProject = serde_json::from_value(input).unwrap();
        book.validate_performance().unwrap();
        let snap = &mut book.performance.as_mut().unwrap().plans.as_mut().unwrap()[1].snapshot;
        snap.transition.previous.as_mut().unwrap().audio.hash = digest("unrelated");
        assert!(book.validate_performance().unwrap_err().contains("snapshot references"));
    }
}

#[test]
fn automatic_continuation() {
    let mut input = valid_link("automatic");
    input["performance"]["scenes"][0]["lastBlock"] = json!("b17");
    let mut book: SpeechProject = serde_json::from_value(input).unwrap();
    let next = book.chapters[0].blocks.pop().unwrap();
    book.chapters.push(Chapter { id: "next".into(), blocks: vec![next], ..Default::default() });
    book.validate_performance().unwrap();
    for change in ["later", "hidden", "voice", "selection", "disabled", "intervening"] {
        let mut bad = book.clone();
        match change {
            "later" => bad.chapters.reverse(),
            "hidden" => {
                bad.performance.as_mut().unwrap().scenes = None;
                bad.block_mut("b17").unwrap().hidden = true;
            }
            "voice" => bad.block_mut("b17").unwrap().voice = Some("other".into()),
            "selection" => bad.block_mut("b17").unwrap().active = Some(2),
            "disabled" => bad.settings.continuation = false,
            "intervening" => bad.chapters[0].blocks.push(Block {
                id: "between".into(), speaker: "A".into(), text: "Between".into(), ..Default::default()
            }),
            _ => unreachable!(),
        }
        assert!(bad.validate_performance().unwrap_err().contains("automatic continuation"), "{change}");
    }
}

#[test]
fn frozen_recipe() {
    let mut input = linked_book();
    let book: SpeechProject = serde_json::from_value(input.clone()).unwrap();
    let error = book.validate_performance().unwrap_err();
    assert!(error.contains("previous recipe mismatch"), "{error}");
    input["performance"]["plans"][1]["snapshot"]["transition"]["previous"]["recipeHash"] =
        input["performance"]["takes"][0]["recipeHash"].clone();
    serde_json::from_value::<SpeechProject>(input.clone()).unwrap().validate_performance().unwrap();
    let doc = &mut input["performance"];
    doc["scenes"][0]["lastBlock"] = json!("b18");
    let link = &mut doc["plans"][1]["snapshot"]["transition"];
    link["mode"] = json!("live");
    link["previous"]["sceneId"] = json!("opening");
    link["previous"]["moodId"] = json!("calm");
    link["previous"]["styleRev"] = json!("contained@3");
    let live: SpeechProject = serde_json::from_value(input).unwrap();
    live.validate_performance().unwrap();
    for lock in ["mood", "style", "hidden"] {
        let mut changed = live.clone();
        let doc = changed.performance.as_mut().unwrap();
        if lock == "hidden" {
            let scene = &mut doc.scenes.as_mut().unwrap()[0];
            scene.first_block = "first".into();
            scene.changes[0].block_id = "first".into();
            scene.transition_details = None;
            changed.chapters[0].blocks.insert(0, Block {
                id: "break".into(), speaker: "A".into(), hidden: true, ..Default::default()
            });
            changed.chapters[0].blocks.insert(0, Block {
                id: "first".into(), speaker: "A".into(), text: "First".into(), ..Default::default()
            });
        } else {
            doc.characters.as_mut().unwrap()[0].locks.push(lock.into());
        }
        assert!(changed.validate_performance().unwrap_err().contains("live scene state"));
        changed.performance.as_mut().unwrap().plans.as_mut().unwrap()[1]
            .snapshot.transition.previous.as_mut().unwrap().mood_id = None;
        changed.validate_performance().unwrap();
    }
    let mut changed = live.clone();
    changed.chapters[0].blocks.insert(1, Block {
        id: "gap".into(), speaker: "A".into(), text: "Gap".into(), ..Default::default()
    });
    assert!(changed.validate_performance().unwrap_err().contains("live predecessor"));
    let mut changed = live.clone();
    changed.performance.as_mut().unwrap().scenes = None;
    changed.chapters[0].blocks.reverse();
    assert!(changed.validate_performance().unwrap_err().contains("live predecessor"));
    let mut changed = live.clone();
    changed.performance.as_mut().unwrap().scenes = None;
    let next = changed.chapters[0].blocks.pop().unwrap();
    changed.chapters.push(Chapter { id: "other".into(), blocks: vec![next], ..Default::default() });
    assert!(changed.validate_performance().unwrap_err().contains("live predecessor"));
    let mut changed = live;
    changed.performance.as_mut().unwrap().plans.as_mut().unwrap()[1]
        .snapshot.transition.previous.as_mut().unwrap().mood_id = None;
    assert!(changed.validate_performance().unwrap_err().contains("live scene state"));
}
