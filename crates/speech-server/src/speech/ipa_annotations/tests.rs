use super::*;
use crate::speech::{api, jobs, preparation, project, storage};
use serde_json::{json, Value};
use std::fs;
use std::path::Path;

const TEXT: &str = "👩‍💻\r\nза́мок за́мок";
const IPA: &str = "zɐˈmok";

fn book(text: &str) -> SpeechProject {
    let mut book = project::from_text("Book", "one", "N");
    let block = &mut book.chapters[0].blocks[0];
    block.id = "line".into();
    block.text = text.into();
    book
}

fn occurrence(text: &str, from: u32, expected: &str) -> Occurrence {
    Occurrence {
        block_id: "line".into(), digest: digest(text), from,
        to: from + expected.chars().count() as u32, expected: expected.into(),
    }
}

fn add(ws: &Path, source: Occurrence) -> Result<String, String> {
    let revision = crate::app::project_revision_at(&ws.join("book"))?;
    storage::edit_ipa(ws, "book", revision, Change::Create { source, ipa: IPA.into() })
}

#[tokio::test]
async fn second_occurrence_is_private_and_survives_put() {
    let state_root = tempfile::tempdir().unwrap();
    let state = crate::AppState::new(state_root.path());
    let paths = api::paths(&state);
    let ws = &paths.workspace;
    let file = ws.join("book/project.json");
    storage::save(ws, "book", &book(TEXT)).unwrap();
    let id = add(ws, occurrence(TEXT, 12, "за́мок")).unwrap();
    let saved = storage::load(ws, "book").unwrap();
    let visible = current("book", &saved, "line").unwrap();
    assert_eq!(visible.len(), 1);
    assert_eq!(visible[0].id, id);
    assert_eq!(visible[0].source.from, 12);
    assert_eq!(visible[0].ipa, IPA);
    assert!(current("book", &saved, "other").unwrap().is_empty());
    assert!(current("other", &saved, "line").is_err());
    let public = project::with_status(&saved, &Default::default());
    assert!(public.get("ipa_annotations").is_none());
    assert!(!public.to_string().contains(IPA));
    assert!(!format!("{saved:?}").contains(IPA));
    let mut forged: Value = serde_json::from_slice(&fs::read(&file).unwrap()).unwrap();
    assert_eq!(forged["ipa_annotations"]["entries"][0]["ipa"], IPA);
    forged["ipa_annotations"]["entries"][0]["ipa"] = json!("forged");
    let put = |body| storage::try_edit(ws, "book", |was| api::apply_put(&paths, api::parse_put(body).unwrap(), was));
    assert!(put(forged).is_err());
    put(public).unwrap();
    assert_eq!(storage::load(ws, "book").unwrap().ipa_annotations, saved.ipa_annotations);
}

#[test]
fn range_requires_exact_graphemes_and_source() {
    let root = tempfile::tempdir().unwrap();
    let ws = root.path();
    storage::save(ws, "book", &book(TEXT)).unwrap();
    let mut wrong_block = occurrence(TEXT, 5, "за́мок");
    wrong_block.block_id = "other".into();
    for source in [
        wrong_block, occurrence(TEXT, 0, "👩"), occurrence(TEXT, 2, "💻"),
        occurrence(TEXT, 3, "\r\nза"), occurrence(TEXT, 4, "\nза́мок"),
        occurrence(TEXT, 5, "за"), occurrence(TEXT, 7, "́мок"),
        occurrence(TEXT, 12, ""), occurrence(TEXT, 13, "за́мок"),
        occurrence(TEXT, 12, "за́мак"), occurrence("other", 12, "за́мок"),
        occurrence(TEXT, 50, "за́мок"),
    ] {
        assert!(add(ws, source).is_err());
    }
    assert_eq!(crate::app::project_revision_at(&ws.join("book")).unwrap(), 1);
    add(ws, occurrence(TEXT, 5, "за́мок")).unwrap();
    assert!(add(ws, occurrence(TEXT, 5, "за́мок")).is_err());
    add(ws, occurrence(TEXT, 12, "за́мок")).unwrap();
}

#[test]
fn chinese_return_rebind_and_remove_require_current_revision() {
    let root = tempfile::tempdir().unwrap();
    let ws = root.path();
    let text = "中文 中文";
    storage::save(ws, "book", &book(text)).unwrap();
    let source = occurrence(text, 3, "中文");
    let id = add(ws, source.clone()).unwrap();
    let old = storage::load(ws, "book").unwrap();
    for next in ["英文 中文", text] {
        storage::edit(ws, "book", |book| book.chapters[0].blocks[0].text = next.into()).unwrap();
        let saved = storage::load(ws, "book").unwrap();
        assert!(current("book", &saved, "line").unwrap().is_empty());
        assert!(saved.ipa_annotations.unwrap().entries[0].stale);
    }
    assert!(storage::save(ws, "book", &old).is_err());
    let rebind = |revision, source| storage::edit_ipa(ws, "book", revision, Change::Rebind {
        id: id.clone(), source, ipa: "ʈʂʊŋ".into(),
    });
    assert!(rebind(2, source.clone()).unwrap_err().starts_with(crate::app::PROJECT_CHANGED));
    assert!(rebind(4, occurrence("英文 中文", 3, "中文")).is_err());
    assert_eq!(rebind(4, source).unwrap(), id);
    let saved = storage::load(ws, "book").unwrap();
    assert_eq!(current("book", &saved, "line").unwrap()[0].ipa, "ʈʂʊŋ");
    storage::edit_ipa(ws, "book", 5, Change::Remove { id }).unwrap();
    assert!(storage::save(ws, "book", &saved).is_err());
    storage::edit(ws, "book", |book| book.name = "new".into()).unwrap();
    assert!(storage::load(ws, "book").unwrap().ipa_annotations.is_none());
}

#[test]
fn legacy_and_invalid_documents() {
    let root = tempfile::tempdir().unwrap();
    let ws = root.path();
    let file = ws.join("book/project.json");
    storage::save(ws, "book", &book(TEXT)).unwrap();
    storage::save(ws, "book", &storage::load(ws, "book").unwrap()).unwrap();
    assert!(!fs::read_to_string(&file).unwrap().contains("ipa_annotations"));
    add(ws, occurrence(TEXT, 12, "за́мок")).unwrap();
    let saved: Value = serde_json::from_slice(&fs::read(&file).unwrap()).unwrap();
    for (key, value) in [
        ("/version", json!(2)), ("/pid", json!("foreign")), ("/entries", json!([])),
        ("/entries/0/id", json!("")), ("/entries/0/ipa", json!(" ")),
        ("/entries/0/source/from", json!(11)), ("/entries/0/source/block_id", json!("other")),
        ("/entries/0/source/digest", json!(digest("other"))),
    ] {
        let mut broken = saved.clone();
        *broken["ipa_annotations"].pointer_mut(key).unwrap() = value;
        fs::write(&file, serde_json::to_vec(&broken).unwrap()).unwrap();
        assert!(storage::load(ws, "book").is_err(), "{key}");
    }
    storage::tests::assert_recovery_preserves_participants(
        br#"{"kind":"speech","ipa_annotations":null}"#, "invalid ipa_annotations",
    );
}

#[tokio::test]
async fn approved_audio_preparation_and_keys_are_unchanged() {
    let root = tempfile::tempdir().unwrap();
    let state = crate::AppState::new(root.path());
    let paths = api::paths(&state);
    let ws = &paths.workspace;
    let mut original = book(TEXT);
    let keys = jobs::keys_checked(&paths, &original).unwrap();
    let block = &mut original.chapters[0].blocks[0];
    block.active = Some(1);
    block.review = "approved".into();
    block.approved_take = Some(1);
    block.takes.push(project::Take {
        n: 1, file: "one.wav".into(), key: keys["line"].clone(), ..Default::default()
    });
    storage::save(ws, "book", &original).unwrap();
    let audio = ws.join("book/one.wav");
    fs::write(&audio, b"unchanged").unwrap();
    let prepare = |book: &SpeechProject| {
        let block = &book.chapters[0].blocks[0];
        let opts = preparation::opts(&paths, book, "ru", book.engine_of(block), None, &book.dictionary, false);
        preparation::prepare(&block.text, &opts).unwrap()
    };
    let before = storage::load(ws, "book").unwrap();
    add(ws, occurrence(TEXT, 12, "за́мок")).unwrap();
    let after = storage::load(ws, "book").unwrap();
    assert_eq!(before.chapters, after.chapters);
    assert!(project::active_approved(&after.chapters[0].blocks[0]));
    assert_eq!(fs::read(audio).unwrap(), b"unchanged");
    assert_eq!(prepare(&before), prepare(&after));
    assert_eq!(jobs::keys_checked(&paths, &before).unwrap(), jobs::keys_checked(&paths, &after).unwrap());
}
