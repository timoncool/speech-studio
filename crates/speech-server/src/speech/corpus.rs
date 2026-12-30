//! Hard Russian phrases kept as a regression: homographs read by their context, «ё» the text leaves out, the stress
//! people get wrong, numbers, dates, centuries and abbreviations. Each line pins how the studio's normalisation and
//! stress marking read the phrase; a project made of them, voiced with the check by recognition on, shows in the
//! quality report how an engine says them.

use std::collections::HashSet;
use std::sync::LazyLock;

use serde::Deserialize;

use crate::speech::project::{from_text, new_id, Block, SpeechProject};

/// kind, phrase, how it is read (normalised and stress-marked).
const CORPUS: &str = include_str!("../../data/ru_hard_corpus.tsv");

#[cfg(test)]
pub const KINDS: [&str; 6] = ["homograph", "yo", "stress", "number", "abbr", "mixed"];

pub struct Phrase {
    #[cfg_attr(not(test), allow(dead_code))]
    pub kind: &'static str,
    pub text: &'static str,
    #[cfg_attr(not(test), allow(dead_code))]
    pub read: &'static str,
}

pub fn phrases() -> Vec<Phrase> {
    CORPUS
        .lines()
        .filter(|l| !l.trim().is_empty())
        .map(|l| {
            let mut it = l.split('\t');
            Phrase { kind: it.next().unwrap_or_default(), text: it.next().unwrap_or_default(), read: it.next().unwrap_or_default() }
        })
        .collect()
}

/// A Speech project of the phrases, a block each, in Russian with stress marking, normalisation and the check by
/// recognition on: voiced by an engine, its quality report shows which phrases the engine says wrong.
pub fn project(name: &str, narrator: &str) -> crate::speech::project::SpeechProject {
    let mut p = crate::speech::project::from_text(name, "", narrator);
    p.chapters[0].blocks = phrases()
        .iter()
        .map(|ph| crate::speech::project::Block { id: crate::speech::project::new_id(), speaker: narrator.to_string(), text: ph.text.to_string(), ..Default::default() })
        .collect();
    p.settings.lang = "ru".into();
    p.settings.auto_stress = true;
    p.settings.normalize = true;
    p.settings.qc.asr_check = true;
    p
}

const REGISTRY: &str = include_str!("../../data/acting/speech-studio-acting-corpora.json");
const RU_ACTING: &str = include_str!("../../data/acting/speech-studio-ru-acting.json");
const ZH_ACTING: &str = include_str!("../../data/acting/speech-studio-zh-acting.json");

#[derive(Deserialize)]
struct Registry {
    schema: u32,
    spec_revision: String,
    corpora: [Entry; 2],
}

#[derive(Deserialize)]
struct Entry {
    id: String,
    lang: String,
    file: String,
    profile: String,
}

#[derive(Deserialize)]
struct Pilot {
    schema: u32,
    spec_revision: String,
    corpus: String,
    lang: String,
    profile: String,
    cases: Vec<Case>,
}

#[derive(Deserialize)]
struct Case {
    id: String,
    text: String,
    #[serde(default)]
    holdout: bool,
}

struct Corpus {
    id: &'static str,
    lang: &'static str,
    texts: Vec<String>,
}

fn load_acting(registry: &str, russian: &str, mandarin: &str) -> Result<[Corpus; 3], String> {
    let registry: Registry = serde_json::from_str(registry).map_err(|e| format!("registry: {e}"))?;
    if registry.schema != 1 || registry.spec_revision != "1.4" {
        return Err("expected acting registry schema 1, revision 1.4".into());
    }
    let mut ru = Corpus { id: "ru_acting", lang: "ru", texts: Vec::new() };
    let mut zh = Corpus { id: "zh_acting", lang: "zh", texts: Vec::new() };
    let mut holdout = Corpus { id: "zh_acting_holdout", lang: "zh", texts: Vec::new() };
    let mut seen = HashSet::new();
    for (target, source, file, profile) in [
        (&mut ru, russian, "speech-studio-ru-acting.json", "ru-pilot-1"),
        (&mut zh, mandarin, "speech-studio-zh-acting.json", "zh-mandarin-pilot-1"),
    ] {
        if !registry.corpora.iter().any(|entry| {
            entry.id == target.id && entry.lang == target.lang && entry.file == file && entry.profile == profile
        }) {
            return Err(format!("missing or invalid registry entry for {}", target.id));
        }
        let pilot: Pilot = serde_json::from_str(source).map_err(|e| format!("{file}: {e}"))?;
        if pilot.schema != registry.schema || pilot.spec_revision != registry.spec_revision
            || pilot.corpus != target.id || pilot.lang != target.lang || pilot.profile != profile
        {
            return Err(format!("{file}: pilot does not match the registry"));
        }
        for case in pilot.cases {
            if case.id.trim().is_empty() || !seen.insert(case.id.trim().to_owned()) || case.text.trim().is_empty() {
                return Err(format!("{file}: missing text or invalid case id {:?}", case.id));
            }
            if case.holdout {
                if target.lang != "zh" {
                    return Err(format!("{file}: unexpected holdout case {}", case.id));
                }
                holdout.texts.push(case.text);
            } else {
                target.texts.push(case.text);
            }
        }
    }
    if ru.texts.len() != 24 || zh.texts.len() != 32 || holdout.texts.len() != 4 {
        return Err("expected 24 Russian, 32 Mandarin practice and 4 Mandarin holdout cases for revision 1.4".into());
    }
    Ok([ru, zh, holdout])
}

fn catalog(acting: Result<[Corpus; 3], String>) -> Vec<Corpus> {
    let prosody = Corpus {
        id: "ru_prosody",
        lang: "ru",
        texts: vec![
            "Да какая разница, в общем-то, что я надену?".into(),
            "Мы всё-таки дошли до станции, хотя дождь не стихал.".into(),
            "Если кто-нибудь спросит, скажи, что я скоро вернусь.".into(),
            "Это я оставила письмо, а не ты.".into(),
            "Я оставила письмо, а не ключи.".into(),
        ],
    };
    match acting {
        Ok([ru, zh, holdout]) => vec![ru, zh, prosody, holdout],
        Err(error) => {
            eprintln!("Acting corpora disabled: {error}");
            vec![prosody]
        }
    }
}

static OPTIONAL: LazyLock<Vec<Corpus>> = LazyLock::new(|| catalog(load_acting(REGISTRY, RU_ACTING, ZH_ACTING)));

pub(crate) fn ids() -> Vec<&'static str> {
    std::iter::once("ru_hard").chain(OPTIONAL.iter().map(|corpus| corpus.id)).chain([super::drama_ipa::ID]).collect()
}

pub(super) fn optional_project(id: &str, name: &str, narrator: &str) -> Option<SpeechProject> {
    if id == super::drama_ipa::ID {
        return Some(super::drama_ipa::project(name, narrator));
    }
    let corpus = OPTIONAL.iter().find(|corpus| corpus.id == id)?;
    Some(corpus.project(name, narrator))
}

impl Corpus {
    fn project(&self, name: &str, narrator: &str) -> SpeechProject {
        let mut project = from_text(name, "", narrator);
        project.chapters[0].blocks = self.texts.iter().map(|text| Block {
            id: new_id(),
            speaker: narrator.into(),
            text: text.clone(),
            ..Default::default()
        }).collect();
        project.settings.lang = self.lang.into();
        project.settings.auto_stress = self.lang == "ru";
        project.settings.normalize = true;
        project.settings.qc.asr_check = true;
        project
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{json, Value};
    use std::path::{Path, PathBuf};

    #[test]
    fn catalog_is_ordered_and_only_exact_optional_ids_are_accepted() {
        assert_eq!(ids(), ["ru_hard", "ru_acting", "zh_acting", "ru_prosody", "zh_acting_holdout", "ru_drama_ipa"]);
        for id in ["", " ", "ru_hard", "unknown", "ru_acting ", "../ru_acting", r"..\zh_acting", "speech-studio-ru-acting.json"] {
            assert!(optional_project(id, "Corpus", "Narrator").is_none(), "{id:?}");
        }
        let disabled = catalog(load_acting(REGISTRY, RU_ACTING, "{"));
        assert_eq!(disabled.iter().map(|c| c.id).collect::<Vec<_>>(), ["ru_prosody"]);
        assert_eq!(disabled[0].project("Corpus", "Narrator").blocks().count(), 5);
    }

    fn check_project(actual: &SpeechProject, lang: &str, texts: &[&str], seen: &mut HashSet<String>) {
        let chapter = &actual.chapters[0];
        assert!(!chapter.id.is_empty() && seen.insert(chapter.id.clone()));
        assert_eq!(chapter.blocks.len(), texts.len());
        let mut expected = SpeechProject {
            name: "Corpus".into(),
            created: actual.created,
            chapters: vec![crate::speech::project::Chapter { id: chapter.id.clone(), ..Default::default() }],
            ..Default::default()
        };
        expected.settings.lang = lang.into();
        expected.settings.normalize = true;
        expected.settings.auto_stress = lang == "ru";
        expected.settings.qc.asr_check = true;
        for (block, text) in chapter.blocks.iter().zip(texts) {
            assert!(!block.id.is_empty() && seen.insert(block.id.clone()));
            expected.chapters[0].blocks.push(Block {
                id: block.id.clone(),
                speaker: "Narrator".into(),
                text: (*text).into(),
                ..Default::default()
            });
        }
        assert_eq!(actual, &expected);
    }

    #[test]
    fn projects_have_only_the_ordered_source_texts_and_fresh_ids() {
        let hard: Vec<_> = CORPUS.lines().map(|line| line.split('\t').nth(1).unwrap()).collect();
        assert_eq!(hard.len(), 31);
        let ru: Value = serde_json::from_str(RU_ACTING).unwrap();
        let zh: Value = serde_json::from_str(ZH_ACTING).unwrap();
        let mut seen = HashSet::new();
        for pilot in [&ru, &zh] {
            for case in pilot["cases"].as_array().unwrap() {
                seen.insert(case["id"].as_str().unwrap().to_owned());
            }
        }
        let russian: Vec<_> = ru["cases"].as_array().unwrap().iter().map(|case| case["text"].as_str().unwrap()).collect();
        let mut practice = Vec::new();
        let mut holdout = Vec::new();
        for case in zh["cases"].as_array().unwrap() {
            let text = case["text"].as_str().unwrap();
            if case["holdout"] == true {
                holdout.push(text);
            } else {
                practice.push(text);
            }
        }
        assert_eq!((russian.len(), practice.len(), holdout.len()), (24, 32, 4));
        assert!(holdout.iter().all(|text| !practice.contains(text)));
        let prosody = [
            "Да какая разница, в общем-то, что я надену?",
            "Мы всё-таки дошли до станции, хотя дождь не стихал.",
            "Если кто-нибудь спросит, скажи, что я скоро вернусь.",
            "Это я оставила письмо, а не ты.",
            "Я оставила письмо, а не ключи.",
        ];
        for _ in 0..2 {
            check_project(&project("Corpus", "Narrator"), "ru", &hard, &mut seen);
            for (id, lang, texts) in [
                ("ru_acting", "ru", russian.as_slice()),
                ("zh_acting", "zh", practice.as_slice()),
                ("ru_prosody", "ru", prosody.as_slice()),
                ("zh_acting_holdout", "zh", holdout.as_slice()),
            ] {
                let actual = optional_project(id, "Corpus", "Narrator").unwrap();
                check_project(&actual, lang, texts, &mut seen);
            }
        }
    }

    #[test]
    fn script_like_cases_stay_verbatim_without_roles_or_scene_pauses() {
        let texts = ["Анна: Привет.\r\n安娜：你好。", "[Борис] Привет.", "* * *", "  Следующая\nстрока.  "];
        let corpus = Corpus { id: "ru_acting", lang: "ru", texts: texts.iter().map(|s| s.to_string()).collect() };
        check_project(&corpus.project("Corpus", "Narrator"), "ru", &texts, &mut HashSet::new());
    }

    #[test]
    fn registry_requires_exactly_the_two_pinned_entries() {
        let registry: Value = serde_json::from_str(REGISTRY).unwrap();
        let ru = &registry["corpora"][0];
        let zh = &registry["corpora"][1];
        for (path, value) in [
            ("/schema", json!(2)),
            ("/spec_revision", json!("1.3")),
            ("/corpora", json!([ru])),
            ("/corpora", json!([ru, zh, ru])),
            ("/corpora", json!([zh, zh])),
            ("/corpora/0/id", json!("other")),
            ("/corpora/1/lang", json!("ru")),
            ("/corpora/0/profile", json!("ru-pilot-2")),
            ("/corpora/1/file", json!("speech-studio-ru-acting.json")),
            ("/corpora/0/file", json!("../speech-studio-ru-acting.json")),
            ("/corpora/1/file", json!(r"C:\speech-studio-zh-acting.json")),
        ] {
            let mut bad = registry.clone();
            *bad.pointer_mut(path).unwrap() = value;
            assert!(load_acting(&bad.to_string(), RU_ACTING, ZH_ACTING).is_err(), "{path}");
        }
    }

    #[test]
    fn invalid_pilot_headers_and_cases_disable_acting() {
        for (path, value) in [
            ("/schema", json!(0)),
            ("/spec_revision", json!("1.5")),
            ("/corpus", json!("zh_acting")),
            ("/lang", json!("zh")),
            ("/profile", json!("zh-mandarin-pilot-1")),
            ("/cases", json!([])),
            ("/cases/0/id", json!(" ")),
            ("/cases/0/id", json!("RU02")),
            ("/cases/0/text", json!(" \r\n")),
            ("/cases/0/text", Value::Null),
        ] {
            let mut bad: Value = serde_json::from_str(RU_ACTING).unwrap();
            *bad.pointer_mut(path).unwrap() = value;
            assert!(load_acting(REGISTRY, &bad.to_string(), ZH_ACTING).is_err(), "{path}");
        }
        assert!(load_acting(REGISTRY, ZH_ACTING, RU_ACTING).is_err());
    }

    #[test]
    fn holdout_requires_boolean_flags_and_both_mandarin_parts_only() {
        let mut ru: Value = serde_json::from_str(RU_ACTING).unwrap();
        ru["cases"][0]["holdout"] = json!(true);
        assert!(load_acting(REGISTRY, &ru.to_string(), ZH_ACTING).is_err());
        for flag in [json!(true), json!(false), json!("false"), Value::Null] {
            let mut zh: Value = serde_json::from_str(ZH_ACTING).unwrap();
            for case in zh["cases"].as_array_mut().unwrap() {
                case["holdout"] = flag.clone();
            }
            assert!(load_acting(REGISTRY, RU_ACTING, &zh.to_string()).is_err(), "{flag}");
        }
    }

    #[test]
    fn the_project_has_a_block_a_phrase_and_checks_by_recognition() {
        let p = project("Corpus", "Narrator");
        assert_eq!(p.chapters[0].blocks.len(), phrases().len());
        assert!(p.chapters[0].blocks.iter().all(|b| b.speaker == "Narrator"));
        assert!(p.settings.qc.asr_check && p.settings.auto_stress && p.settings.normalize && p.settings.lang == "ru");
    }

    #[test]
    fn every_phrase_has_a_known_kind_and_its_reading() {
        let all = phrases();
        assert!(all.len() >= 25);
        for p in &all {
            assert!(KINDS.contains(&p.kind), "{}: kind {}", p.text, p.kind);
            assert!(!p.text.trim().is_empty() && !p.read.trim().is_empty(), "{}: no reading", p.text);
        }
    }

    /// SPEECH_STUDIO_ROOT: a studio root with RUAccent and onnxruntime.
    #[test]
    #[ignore]
    fn the_hard_phrases_read_as_pinned() {
        let root = PathBuf::from(std::env::var("SPEECH_STUDIO_ROOT").expect("SPEECH_STUDIO_ROOT"));
        crate::set_ort_dylib_env(&root);
        let s = crate::engines::stress::Stresser::load(&crate::engines::stress::dir(Path::new(&root.join("models"))), &crate::app::ort_session).expect("RUAccent");
        let mut wrong = Vec::new();
        for p in phrases() {
            let got = s.annotate(&crate::text::normalize_ru::normalize(p.text).text).expect("annotate").text;
            eprintln!("{}\t{}\t{}", p.kind, p.text, got);
            if got != p.read {
                wrong.push(format!("{}\n  want: {}\n  got:  {}", p.text, p.read, got));
            }
        }
        assert!(wrong.is_empty(), "{} of {}:\n{}", wrong.len(), phrases().len(), wrong.join("\n"));
    }
}
