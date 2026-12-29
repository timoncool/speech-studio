use super::*;
use crate::speech::{self, acting_api::capture, project};
use serde_json::{json, Value};
use std::fs;

fn fixture(state: &AppState) -> SpeechProject {
    let mut book = project::from_text("book", "Да.", "A");
    book.settings.auto_stress = false;
    book.settings.lang = "ru".into();
    book.settings.engine = "higgs".into();
    book.cast = BTreeMap::from([("A".into(), "shared".into()), ("B".into(), "shared".into())]);
    let mut chapter = book.chapters[0].clone();
    chapter.id = "target".into();
    chapter.blocks = ["B", "A", "B", "A", "A", "A", "A"].iter().enumerate()
        .map(|(i, speaker)| Block {
            id: format!("b{i}"), text: "Да.".into(), speaker: speaker.to_string(),
            hidden: i == 5, lang: "ru".into(), ..Default::default()
        }).collect();
    book.chapters.push(chapter);
    let example: Value = serde_json::from_str(include_str!("../../../../../contracts/performance-v1/example.json")).unwrap();
    let scene = |id, first, last| json!({
        "id":id,"chapter":"target","firstBlock":first,"lastBlock":last,"participants":["a","b"],
        "addressees":[],"intent":"ask","changes":[],"tempoMarks":[],"transitions":[],"reset":false,"origin":"user"
    });
    book.performance = Some(serde_json::from_value(json!({
        "schema":1,"characters":[example["characters"][0],{
            "id":"b","speaker":"B","traits":[],"moods":{},"locks":[],"overrides":{},"calibrations":[]
        }],"styles":example["styles"],"scenes":[scene("one","b0","b3"),scene("two","b4","b6")]
    })).unwrap());
    let mut plan = example["plans"][0]["snapshot"]["languagePlan"].clone();
    plan["segments"] = json!([]);
    for block in book.chapters[1].blocks.clone().into_iter().filter(|b| !b.hidden) {
        let revision = TextRevision { id: block.id.clone(), rev: 1, digest: digest(&block.text) };
        let choice = language::Selection {
            original: revision.clone(), selected: revision, approved: true, requires_translation: false,
            text: block.text.clone(), language_plan: serde_json::from_value(plan.clone()).unwrap(),
            language_confirmed: true, focus: None,
        };
        let reading = choice.prepare(&api::paths(state), &book, &block).unwrap().reading;
        book.replace_reading(&block, Some((&reading, &choice.language_plan, &choice.text))).unwrap();
    }
    book
}

fn manual() -> Transition<'static> {
    Transition::Manual(SceneTransition {
        id: "ask".into(), block_id: "b1".into(), steps: 2, until_block: Some("b3".into()),
        action: SceneAction::Ask, strength: 0.5, addressee: Some("b".into()),
    }, "calm".into())
}

#[tokio::test]
async fn transition_preview_apply_carry_reset_and_exact_undo() {
    crate::app::RequestContext::new("window:main".into(), None).run(async {
        let root = tempfile::tempdir().unwrap();
        let workspace = root.path().join("workspace");
        fs::create_dir(&workspace).unwrap();
        fs::write(workspace.join("acting.json"), br#"{"m1":true,"m2":false}"#).unwrap();
        let state = AppState::new(root.path());
        let mut book = fixture(&state);
        let paths = api::paths(&state);
        assert_eq!(book.chapters[0].title, book.chapters[1].title);
        let mut changed = book.clone();
        changed.chapters[1].blocks[0].text.push('!');
        assert_eq!(trajectory(&paths, &changed, "b1", 1), Err(Stale));
        book.chapters[1].blocks.swap(1, 2);
        assert_eq!(trajectory(&paths, &book, "b1", 1).unwrap().rows[2].block, "b1");
        book.chapters[1].blocks.swap(1, 2);
        book.chapters[1].blocks[2].id = "b1".into();
        assert_eq!(trajectory(&paths, &book, "b1", 1), Err(Invalid));
        book.chapters[1].blocks[2].id = "b2".into();
        speech::save(&workspace, "book", &book).unwrap();
        let mut headers = HeaderMap::new();
        headers.insert("x-speech-window", "main".parse().unwrap());
        headers.insert("x-acting-editor", "editor".parse().unwrap());
        capture::open_test(&state, &mut headers);
        let inspect = |rev, bid: &str, role: &str, edit| {
            Access::bind(&state, &headers, "book".into(), rev, bid.into(), Some(role.into())).unwrap()
                .preview_transition(&state, &headers, rev, "target", role, edit)
        };
        let disk = || (fs::read(speech::project_path(&workspace, "book")).unwrap(),
            crate::app::project_revision_at(&workspace.join("book")).unwrap());
        let before = disk();
        assert!(inspect(1, "b5", "a", Transition::Reset).is_err());
        assert!(inspect(1, "b1", "unknown", manual()).is_err());
        assert!(inspect(1, "b1", "b", manual()).is_err());
        let target = Access::bind(&state, &headers, "book".into(), 1, "b1".into(), Some("a".into())).unwrap();
        assert!(target.preview_transition(&state, &headers, 1, &book.chapters[0].id, "a", manual()).is_err());
        let Transition::Manual(mut across_hidden, mood) = manual() else { unreachable!() };
        across_hidden.block_id = "b4".into();
        across_hidden.until_block = Some("b6".into());
        assert!(inspect(1, "b4", "a", Transition::Manual(across_hidden, mood)).is_err());
        let cancelled = inspect(1, "b1", "a", manual()).unwrap();
        assert_eq!(cancelled.affected, ["b1", "b3"]);
        assert_eq!(cancelled.cue.as_ref().unwrap().previous.block, "b0");
        assert_eq!(cancelled.cue.as_ref().unwrap().previous.role, "b");
        assert_eq!(cancelled.cue.as_ref().unwrap().current.role, "a");
        drop(cancelled);
        let mut other = headers.clone();
        other.insert("x-acting-editor", "other".parse().unwrap());
        assert!(inspect(1, "b1", "a", manual()).unwrap().apply(&state, &other).is_err());
        assert_eq!(disk(), before);
        let stale = inspect(1, "b1", "a", manual()).unwrap();
        let applied = inspect(1, "b1", "a", manual()).unwrap().apply(&state, &headers).unwrap();
        let saved = disk();
        assert!(stale.apply(&state, &headers).is_err());
        assert!(inspect(2, "b1", "a", Transition::Reset).is_err());
        let reset = inspect(2, "b3", "a", Transition::Reset).unwrap();
        assert_eq!(reset.affected, ["b3"]);
        assert!(reset.losses.contains(&("b3".into(), "mood")));
        let carry = inspect(2, "b4", "a", Transition::Carry).unwrap();
        assert_eq!(carry.affected, ["b4"]);
        assert_eq!(disk(), saved);
        let carried = carry.apply(&state, &headers).unwrap();
        let current = disk();
        assert!(applied.undo(&state, &headers).is_err());
        assert!(carried.undo(&state, &other).is_err());
        assert_eq!(disk(), current);
        carried.undo(&state, &headers).unwrap();
        assert_eq!(disk().0, saved.0);
        assert_eq!(disk().1, 4);
        let mut protected = speech::load(&workspace, "book").unwrap();
        let rows = trajectory(&paths, &protected, "b3", 4).unwrap().rows;
        protected.chapters[1].blocks[3].review = "approved".into();
        assert_eq!(editable(&protected, &rows[3]), Err(Inapplicable));
        protected.chapters[1].blocks[3].review.clear();
        protected.performance.as_mut().unwrap().bindings.as_mut().unwrap().iter_mut()
            .find(|binding| binding.block_id == "b3").unwrap().locks = Some(vec!["transition".into()]);
        speech::save(&workspace, "book", &protected).unwrap();
        let saved = disk();
        assert!(inspect(5, "b3", "a", Transition::Reset).is_err());
        assert_eq!(disk(), saved);
        let mut locked_context = book;
        locked_context.performance.as_mut().unwrap().bindings.as_mut().unwrap().iter_mut()
            .find(|binding| binding.block_id == "b2").unwrap().locks = Some(vec!["transition".into()]);
        speech::save(&workspace, "book", &locked_context).unwrap();
        let saved = disk();
        assert!(matches!(inspect(saved.1, "b1", "a", manual()), Err(Inapplicable)));
        assert_eq!(disk(), saved);
    }).await;
}
