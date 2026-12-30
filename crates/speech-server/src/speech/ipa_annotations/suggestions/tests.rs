use super::*;

pub(super) fn book(text: &str) -> SpeechProject {
    let mut book = crate::speech::from_text("Book", "текст", "Reader");
    book.settings.lang = "en".into();
    book.settings.engine = "higgs".into();
    let block = &mut book.chapters[0].blocks[0];
    block.text = text.into();
    block.lang = "ru".into();
    block.id = "line".into();
    book
}

fn query(book: &SpeechProject, start: usize, source: &str, choices: Value) -> Result<Value, String> {
    let body = json!({"selection":{"start":start,"end":start+source.chars().count(),"source":source},"choices":choices});
    propose("book", book, "line", 1, &parse(body.to_string().as_bytes())?)
}

#[test]
fn absolute_scalars_and_verbatim_gaps() {
    let book = book("мука\u{1f600}\r\nмука, мир");
    let result = query(&book, 7, "мука, мир", json!([])).unwrap();
    let pieces = &result["pieces"];
    assert_eq!(pieces[0]["start"], 7);
    assert_eq!(pieces[0]["options"].as_array().unwrap().len(), 2);
    assert_eq!(pieces[0]["vowels"][1]["start"], 10);
    assert_eq!(pieces[1]["source"], ", ");
    assert_eq!(pieces[2]["end"], 16);
    assert!(query(&book, 8, "мука", json!([])).is_err());
    let choice = json!({"start":7,"end":11,"source":"мука","vowel":1});
    assert_eq!(query(&book, 7, "мука", json!([choice])).unwrap()["pieces"][0]["options"][0]["origin"], "author");
    assert!(query(&book, 7, "мука", json!([choice,choice])).is_err());
    assert!(query(&book, 0, "мука", json!([choice])).is_err());
    assert!(query(&book, 7, "мука, мир", json!([{"start":13,"end":16,"source":"мир","vowel":1}])).is_err());
}

#[test]
fn decomposed_short_i_does_not_shift_stress_choices() {
    let source = "и\u{306}од";
    let project = book(source);
    let result = query(&project, 0, source, json!([])).unwrap();
    assert_eq!(result["pieces"][0]["source"], source);
    assert_eq!(result["pieces"][0]["vowels"], json!([{"vowel":0,"start":2}]));
    let choose = |vowel: usize| query(&project, 0, source, json!([
        {"start":0,"end":4,"source":source,"vowel":vowel}
    ]));
    assert_eq!(choose(0).unwrap()["pieces"][0]["options"][0]["origin"], "author");
    assert_eq!(choose(1).unwrap_err(), "invalid_stress");
}

#[test]
fn author_marks_and_unknowns() {
    let text = "м+ука му\u{301}ка молоко фывар";
    let pieces = &query(&book(text), 0, text, json!([{"start":12,"end":18,"source":"молоко","vowel":0}])).unwrap()["pieces"];
    assert_eq!(pieces[0]["options"][0]["origin"], "parsed_plus");
    assert_eq!(pieces[2]["options"][0]["origin"], "acute");
    assert_eq!(pieces[4]["class"], "conflict");
    assert_eq!(pieces[6]["class"], "needs_stress");
    assert!(query(&book(text), 0, text, json!([{"start":0,"end":5,"source":"м+ука","vowel":1}])).is_err());
    let mut project = book("тихо");
    let choice = json!([{"start":0,"end":4,"source":"тихо","vowel":0}]);
    assert_eq!(query(&project, 0, "тихо", choice.clone()).unwrap()["pieces"][0]["options"], json!([]));
    project.settings.engine = crate::engines::models::DRAMA_TTS.into();
    assert_eq!(query(&project, 0, "тихо", choice).unwrap()["pieces"][0]["options"][0]["draft"], true);
    project.settings.lang = "ru".into();
    project.chapters[0].blocks[0].lang = "en".into();
    assert_eq!(query(&project, 0, "тихо", json!([])).unwrap_err(), "unsupported_language");
}

#[test]
fn protected_occurrence_and_markup_are_not_candidates() {
    let paused = "мир [pause 1s] мука";
    let result = query(&book(paused), 0, paused, json!([])).unwrap();
    assert_eq!(result["pieces"][2]["class"], "protected");
    let private = query(&book("[[private]] мир"), 12, "мир", json!([])).unwrap();
    assert!(!private.to_string().contains("private"));
    for prefix in ["[[", "**", "<lang xml:lang=\"en\">", "[pause "] {
        let suffix = match prefix { "[[" => "]]", "**" => "**", "[pause " => "]", _ => "</lang>" };
        assert!(query(&book(&format!("{prefix}мука{suffix}")), prefix.chars().count(), "мука", json!([])).is_err());
    }
    let mut project = book("мука мука");
    project.ipa_annotations = Some(super::super::Notes {
        version: 1, pid: "book".into(), entries: vec![super::super::Note {
            id: "note".into(), ipa: "private".into(), stale: false,
            source: super::super::Occurrence {
                block_id: "line".into(), digest: super::super::digest("мука мука"),
                from: 5, to: 9, expected: "мука".into(),
            },
        }],
    });
    let reply = query(&project, 0, "мука мука", json!([])).unwrap();
    assert!(!reply.to_string().contains("private"));
    assert_eq!(reply["pieces"][2]["class"], "protected");
    assert!(query(&project, 5, "мука", json!([{"start":5,"end":9,"source":"мука","vowel":0}])).is_err());
}

#[test]
fn strict_and_bounded() {
    let selection = json!({"start":0,"end":1,"source":"я"});
    for body in [
        json!({"selection":selection,"extra":true}),
        json!({"selection":selection,"include_local_stress_hints":true,"path":"other"}),
        json!({"selection":[0,1,"я"]}),
        json!({"selection":selection,"choices":[[0,1,"я",0]]}),
        json!({"selection":selection,"choices":vec![json!({"start":0,"end":1,"source":"я","vowel":0});257]}),
    ] {
        assert!(parse(body.to_string().as_bytes()).is_err());
    }
    let long = "я ".repeat(257);
    assert_eq!(query(&book(&long), 0, &long, json!([])).unwrap_err(), "limit");
}
