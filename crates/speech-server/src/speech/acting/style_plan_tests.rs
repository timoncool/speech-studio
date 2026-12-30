use super::style::{self, Change, Proposal, Target};
use crate::performance::{features, types::*};
use crate::speech::project;
use serde_json::json;

#[test]
fn replacing_a_style_cannot_remove_a_locked_axis() {
    let mut book = project::from_text("Book", "Hello.", "A");
    book.chapters[0].blocks[0].id = "line".into();
    book.performance = Some(serde_json::from_value(json!({
        "schema":1, "characters":[{"id":"first","speaker":"A","traits":[],"moods":{},
            "defaultStyleRev":"old@1","locks":[],"overrides":{},"calibrations":[]}],
        "styles":[{"id":"old","rev":1,"name":"Old","sampleLang":"en","purpose":"style",
            "analyzerVersion":features::VERSION,"features":{"pace":{"low":1,"high":1,
            "confidence":0,"origin":"user","observations":[]}}}],
        "bindings":[{"schema":1,"blockId":"line","mode":"inherit","locks":["pace"]}]
    })).unwrap());
    let proposal = Proposal {
        character_id:"first".into(), target:Target::Default, style_rev:"new@1".into(), change:Change::Bind,
    };
    let mut selected = style::revision(book.performance.as_ref().unwrap(), "old@1").unwrap().clone();
    selected.id = "new".into();
    let point = selected.features.remove("pace").unwrap();
    selected.features.insert("span_st".into(), point);
    let (scope, delta) = style::scope(&book, &proposal, &selected, &[]).unwrap();
    assert_eq!(scope.constraints, ["line:locked"]);
    assert!(delta.frozen.is_empty());
    book.performance.as_mut().unwrap().bindings.as_mut().unwrap()[0].locks = None;
    let (scope, delta) = style::scope(&book, &proposal, &selected, &[]).unwrap();
    assert_eq!(scope.reasons["line"], "missing_language");
    assert_eq!(delta.frozen, ["line"]);
}

#[test]
fn same_voice_and_text_do_not_expand_character_scope() {
    let mut book = project::from_text("Book", "Hello.\n\nHello.\n\nHello.", "A");
    let lines = &mut book.chapters[0].blocks;
    lines[0].id = "one".into();
    lines[1].id = "two".into();
    lines[2].id = "three".into();
    lines[2].speaker = "B".into();
    lines[0].pinned = Some(1);
    book.cast.insert("A".into(), "shared".into());
    book.cast.insert("B".into(), "shared".into());
    book.performance = Some(serde_json::from_value(json!({
        "schema":1, "characters":[
            {"id":"first","speaker":"A","traits":[],"moods":{},"locks":[],"overrides":{},"calibrations":[]},
            {"id":"second","speaker":"B","traits":[],"moods":{},"locks":[],"overrides":{},"calibrations":[]}
        ], "bindings":[
            {"schema":1,"blockId":"one","mode":"inherit"},
            {"schema":1,"blockId":"two","mode":"explicit","styleRev":"old@1"}
        ]
    })).unwrap());
    let mut proposal = Proposal {
        character_id:"first".into(), target:Target::Default, style_rev:"new@1".into(), change:Change::Bind,
    };
    let selected = StyleRevision {
        id:"new".into(), rev:1, name:"new".into(), sample_lang:"en".into(),
        purpose:Purpose::Style, features:Default::default(), analyzer_version:features::VERSION.into(),
    };
    let (scope, _) = style::scope(&book, &proposal, &selected, &[]).unwrap();
    assert_eq!(scope.protected, ["one"]);
    assert_eq!(scope.skipped, ["one", "two"]);
    assert_eq!(scope.reasons["two"], "manual");
    assert_eq!(scope.constraints, ["one:protected"]);
    proposal.target = Target::Block { block_id:"three".into() };
    assert!(matches!(style::scope(&book, &proposal, &selected, &[]), Err(e) if e == "role_mismatch"));
}

#[test]
fn copy_detaches_evidence_and_mood_undo_keeps_both_names() {
    let mut doc: Performance = serde_json::from_value(json!({
        "schema":1, "characters":[{"id":"first","speaker":"A","traits":[],"moods":{"quiet":"old@1"},
            "locks":[],"overrides":{},"calibrations":[]}],
        "styles":[{"id":"old","rev":1,"name":"old","sampleLang":"en","purpose":"style",
            "analyzerVersion":features::VERSION,"features":{"pace":{"low":1,"high":1,
            "confidence":0.8,"origin":"measured","observations":["private"]}}}],
        "scenes":[{"id":"scene","chapter":"chapter","firstBlock":"one","lastBlock":"one",
            "participants":["first"],"addressees":[],"intent":"speak","changes":[
                {"characterId":"first","blockId":"one","moodId":"quiet","reset":false,"origin":"user"}],
            "tempoMarks":[],"transitions":[],"reset":false,"origin":"user"}]
    })).unwrap();
    let proposal = Proposal {
        character_id:"first".into(), target:Target::Mood { mood_id:"quiet".into(), name:"slow".into() },
        style_rev:"old@1".into(), change:Change::Copy {
            name:"Slow".into(), axes:[("pace".into(), 0.8)].into(),
        },
    };
    let before = doc.clone();
    assert_eq!(proposal.draft(&doc, "old").unwrap_err(), "invalid_style");
    let copy = proposal.draft(&doc, "new").unwrap();
    assert_eq!(doc, before);
    assert!(style::manual(&copy));
    assert_eq!(copy.features["pace"].low, 0.8);
    assert_eq!(copy.id, "new");
    doc.styles.as_mut().unwrap().push(copy);
    let delta = style::Delta {
        role:"first".into(), target:proposal.target, previous:Some("old@1".into()),
        selected:"new@1".into(), frozen:Vec::new(),
    };
    delta.update(&mut doc, false).unwrap();
    assert_eq!(doc.scenes.as_ref().unwrap()[0].changes[0].mood_id.as_deref(), Some("slow"));
    delta.update(&mut doc, true).unwrap();
    assert_eq!(doc.scenes, before.scenes);
    let moods = &doc.characters.as_ref().unwrap()[0].moods;
    assert_eq!(moods["quiet"], "old@1");
    assert_eq!(moods["slow"], "new@1");
    assert_eq!(doc.samples, before.samples);
}
