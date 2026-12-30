//! Чистые шаги подготовки текста и трассировка замен. Вызывающий код передаёт правила,
//! результат расстановки ударений и формат адаптации; здесь нет загрузки моделей и выбора движка.

use serde::Serialize;

use crate::adapter::{Adapter, Ignored};
use crate::markup::{self, Piece};
use crate::pron_dict::{self, Entry, Scope};
use crate::stress::Stressed;

pub mod projection;
use projection::Origins;

#[derive(Serialize, Clone, Debug, PartialEq)]
pub struct Step {
    /// `ssml`, `dictionary`, `normalizer`, `stress`, `engine`.
    pub layer: &'static str,
    pub rule: String,
    pub from: String,
    pub to: String,
}

#[derive(Serialize, Clone, Debug, Default, PartialEq)]
pub struct Prepared {
    /// Текст после словаря, нормализации и ударений — с разметкой синтеза; его режет на куски `pieces`.
    pub text: String,
    /// Что увидит движок (адаптер применён к каждому куску, паузы — пробелом).
    pub engine_text: String,
    pub steps: Vec<Step>,
    pub unknown: Vec<String>,
    pub ignored: Ignored,
    pub ignored_phonemes: Vec<String>,
    pub broken: Vec<(String, String)>,
}

pub struct Opts<'a> {
    pub lang: &'a str,
    pub voice: Option<&'a str>,
    /// Идентификатор только для области действия словаря, без обращения к движку.
    pub engine: &'a str,
    /// Записи сверху вниз: проект, затем глобальные.
    pub entries: &'a [Entry],
    pub normalize: bool,
    /// Группы правил нормализации, выключенные в проекте (`normalize_ru::GROUPS`).
    pub normalize_off: &'a [String],
}

pub struct Draft {
    pub prepared: Prepared,
    pub lang: String,
    /// Предупреждение об исходных метках не учитывает метки, добавленные словарём или моделью.
    pub manual_stress: bool,
}

/// Язык блока для правил: язык проекта или, при `auto`, русский по кириллице.
pub fn block_lang(text: &str, lang: &str) -> String {
    if lang == "auto" || lang.is_empty() {
        if crate::stress::is_russian(text, "auto") {
            "ru".into()
        } else {
            String::new()
        }
    } else {
        lang.to_string()
    }
}

pub fn prepare(text: &str, o: &Opts) -> Draft {
    prepare_compiled(text, o, &pron_dict::compiled(o.entries))
}

pub fn prepare_compiled(text: &str, o: &Opts, compiled: &pron_dict::Compiled) -> Draft {
    prepare_inner(text, o, compiled, None)
}

fn prepare_inner(text: &str, o: &Opts, compiled: &pron_dict::Compiled, mut origins: Option<&mut Origins>) -> Draft {
    let lang = block_lang(text, o.lang);
    let mut p = Prepared::default();
    let scope = Scope {
        lang: &lang,
        voice: o.voice,
        engine: o.engine,
    };
    let source = text;
    let (text, ssml) = crate::ssml::to_markup(source);
    if let Some(map) = origins.as_deref_mut() {
        map.ssml(source, &text, &ssml);
    }
    let russian = lang == "ru";
    let manual_stress = markup::has_stress(&text) || (russian && markup::RU_ACUTE.is_match(&text));
    p.steps.extend(ssml.into_iter().map(|h| Step {
        layer: "ssml",
        rule: h.rule.to_string(),
        from: h.from,
        to: h.to,
    }));
    let applied = match origins.as_deref_mut() {
        Some(map) => pron_dict::apply_observed(&text, compiled, &scope, false, Some(&mut |edits, id| {
            map.replace(edits, &format!("dictionary:{id}"));
        })),
        None => pron_dict::apply_compiled(&text, compiled, &scope, false),
    };
    p.steps.extend(applied.hits.iter().map(|h| Step {
        layer: "dictionary",
        rule: h.id.clone(),
        from: h.from.clone(),
        to: h.to.clone(),
    }));
    p.ignored_phonemes = applied.ignored;
    p.broken = applied.broken;
    let mut t = applied.text;
    if russian && t.contains('\u{301}') {
        if let Some(map) = origins.as_deref_mut() {
            let edits: Vec<_> = markup::RU_ACUTE.captures_iter(&t)
                .map(|c| (c.get(0).expect("acute match").range(), 1 + c[1].len()))
                .collect();
            map.replace(&edits, "manual_stress");
        }
        t = markup::RU_ACUTE.replace_all(&t, "+$1").into_owned();
    }
    if russian && o.normalize {
        let n = crate::normalize_ru::normalize_with(&t, o.normalize_off);
        if let Some(map) = origins {
            map.normalize(&t, &n.text, &n.changes);
        }
        p.steps.extend(n.changes.into_iter().map(|c| Step {
            layer: "normalizer",
            rule: c.rule.to_string(),
            from: c.from,
            to: c.to,
        }));
        p.unknown = n.unknown;
        t = n.text;
    }
    p.text = t;
    Draft {
        prepared: p,
        lang,
        manual_stress,
    }
}

impl Draft {
    pub fn annotate_if_russian(
        mut self,
        enabled: bool,
        annotate: impl FnOnce(&str) -> Result<Stressed, String>,
    ) -> Result<Self, String> {
        if enabled && self.lang == "ru" {
            let stressed = annotate(&self.prepared.text)?;
            self.apply_stress(stressed);
        }
        Ok(self)
    }

    pub fn apply_stress(&mut self, s: Stressed) {
        for w in s
            .words
            .iter()
            .filter(|w| matches!(w.source, "omograph" | "yo" | "model") && w.word.contains(['+', 'ё', 'Ё']))
        {
            self.prepared.steps.push(Step {
                layer: "stress",
                rule: w.source.to_string(),
                from: w.word.replace('+', ""),
                to: w.word.clone(),
            });
        }
        self.prepared.text = s.text;
    }

    pub fn finish(self, adapter: Adapter) -> Prepared {
        self.finish_inner(adapter, None)
    }

    fn finish_inner(mut self, adapter: Adapter, mut projection: Option<&mut Origins>) -> Prepared {
        let p = &mut self.prepared;
        let mut engine = Vec::new();
        let mut ranges = std::collections::VecDeque::new();
        let pieces = markup::pieces_observed(&p.text, |range| {
            if projection.is_some() {
                ranges.push_back(range);
            }
        });
        for piece in pieces {
            if let Piece::Say(say) = piece {
                let (out, ig) = match projection.as_deref_mut() {
                    Some(map) => map.say(adapter, &say, &self.lang, ranges.pop_front().expect("spoken piece")),
                    None => adapter.apply(&say, &self.lang),
                };
                p.ignored.accent |= ig.accent;
                p.ignored.phonemes |= ig.phonemes;
                p.ignored.unknown_tags.extend(ig.unknown_tags);
                for remark in &ig.remarks {
                    p.steps.push(Step { layer: "engine", rule: "remark".into(), from: remark.clone(), to: String::new() });
                }
                p.ignored.remarks.extend(ig.remarks);
                if !out.is_empty() {
                    engine.push(out);
                }
            }
        }
        p.engine_text = engine.join(" ");
        self.prepared
    }
}

/// Отпечаток того, что подготовка сделает с блоком помимо самого текста: записи словаря, которые в нём срабатывают,
/// и включённые слои. Пустой — подготовка текст не трогает (ключ дубля остаётся прежним).
pub fn fingerprint(text: &str, o: &Opts, stress_model: Option<&str>) -> String {
    fingerprint_compiled(text, o, stress_model, &pron_dict::compiled(o.entries))
}

pub fn fingerprint_compiled(text: &str, o: &Opts, stress_model: Option<&str>, compiled: &pron_dict::Compiled) -> String {
    let lang = block_lang(text, o.lang);
    let scope = Scope {
        lang: &lang,
        voice: o.voice,
        engine: o.engine,
    };
    let mut h = blake3::Hasher::new();
    let mut any = false;
    for index in compiled.candidates(text) {
        let slot = &compiled.slots[index];
        if !slot.entry.applies(&scope) {
            continue;
        }
        let Ok(re) = slot.regex() else { continue };
        if re.is_match(text).unwrap_or(false) {
            any = true;
            for part in [&slot.entry.kind, &slot.entry.find, &slot.entry.say] {
                h.update(part.as_bytes());
                h.update(b"\x1f");
            }
            h.update(&[slot.entry.case_sensitive as u8, slot.entry.whole_word as u8]);
        }
    }
    if lang == "ru" && o.normalize && text.chars().any(|c| c.is_ascii_digit() || matches!(c, '$' | '€' | '£' | '₽' | '%')) {
        any = true;
        h.update(b"normalize-v1");
    }
    if let Some(model) = stress_model.filter(|_| lang == "ru") {
        any = true;
        h.update(b"stress-");
        h.update(model.as_bytes());
    }
    if any {
        h.finalize().to_hex()[..12].to_string()
    } else {
        String::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn opts<'a>(entries: &'a [Entry]) -> Opts<'a> {
        Opts {
            lang: "auto",
            voice: None,
            engine: "higgs",
            entries,
            normalize: true,
            normalize_off: &[],
        }
    }

    #[test]
    fn repeated_matches_keep_capture_positions_and_atomic_numbers() {
        let entries = [
            Entry { id: "last".into(), kind: "regex".into(), find: "кот(?=!)".into(), say: "тигр".into(), ..Default::default() },
            Entry { id: "first".into(), find: "кот".into(), say: "лев".into(), ..Default::default() },
        ];
        let source = "\u{1f600}кот  \r\nкот! [pause 42] ещё 42.";
        let rules = opts(&entries);
        let trace = projection::prepare(source, &rules, &pron_dict::compiled(&entries), Adapter::Higgs, false, |_| panic!()).unwrap();
        assert_eq!(trace.sn.input, source);
        assert_eq!(trace.sn.output, "\u{1f600}лев  \r\nтигр! [pause 42] ещё сорок два.");
        assert_eq!(trace.nu.input, trace.nu.output);
        assert_eq!(trace.nu.output, trace.ue.input);
        assert_eq!(trace.ue.output, "\u{1f600}лев тигр! ещё сорок два.");
        assert_eq!(trace.prepared, prepare(source, &rules).finish(Adapter::Higgs));
        let replacements: Vec<_> = trace.sn.spans.iter().filter(|s| s.rule.as_ref() != "copy").collect();
        assert_eq!(replacements[0].src, 1..4);
        assert_eq!(replacements[1].src, 8..11);
        assert_eq!(replacements[1].rule.as_ref(), "dictionary:last");
        let end = source.chars().count() - 1;
        assert_eq!(replacements[2].src, end - 2..end);
        assert_eq!(replacements[2].dst.len(), "сорок два".chars().count());
    }

    #[test]
    fn traced_ssml_and_drama_keep_only_spoken_pieces() {
        for (source, expected) in [
            ("(тихо)", ""),
            ("тихо (тихо) тихо. [pause 20] (тихо) [rate:2] 中文!", "тихо тихо. 中文!"),
            ("<speak><p><b>Да</b>.\r\n<break time='1s'/><sub alias='нет'>Да</sub>.</p></speak>", "Да. нет."),
            ("<speak><prosody rate='slow'>猫</prosody> <say-as interpret-as='characters'>AB</say-as></speak>", "猫 A B"),
        ] {
            let mut rules = opts(&[]);
            rules.normalize = false;
            let adapter = if source.contains("<b>") { Adapter::Higgs } else { Adapter::Drama };
            let trace = projection::prepare(source, &rules, &pron_dict::compiled(&[]), adapter, false, |_| panic!()).unwrap();
            assert_eq!(trace.ue.output.as_bytes(), expected.as_bytes());
            assert_eq!(trace.prepared, prepare(source, &rules).finish(adapter));
            assert_eq!(trace.sn.input, source);
            assert_eq!(trace.sn.output, trace.nu.input);
            assert_eq!(trace.nu.output, trace.ue.input);
        }
    }

    #[test]
    fn stress_is_observed_once_and_must_preserve_the_reading() {
        let mut rules = opts(&[]);
        rules.lang = "ru";
        let plain = Adapter::Plain { acute: true, own: &[] };
        let trace = projection::prepare("замок", &rules, &pron_dict::compiled(&[]), plain, true, |input| {
            assert_eq!(input, "замок");
            Ok(Stressed { text: "з+амок".into(), words: Vec::new() })
        }).unwrap();
        assert_eq!(trace.nu.output, "з+амок");
        assert_eq!(trace.nu.spans[1].owner, Some(1..2));
        assert_eq!(trace.ue.output, "за\u{301}мок");
        assert!(trace.ue.spans.iter().any(|s| s.owner == Some(2..3)));
        assert!(projection::prepare("замок", &rules, &pron_dict::compiled(&[]), plain, true, |_| {
            Ok(Stressed { text: "другое".into(), words: Vec::new() })
        }).is_err());
        let tag = projection::prepare("<а>замок", &rules, &pron_dict::compiled(&[]), plain, true, |_| {
            Ok(Stressed { text: "<+а>замок".into(), words: Vec::new() })
        }).unwrap();
        assert!(tag.nu.spans.iter().all(|span| span.owner.is_none()));
    }

    #[test]
    fn dictionary_then_normalizer_and_each_layer_is_traced() {
        let entries = [Entry {
            id: "e1".into(),
            find: "ИИ".into(),
            say: "искусственный интеллект".into(),
            case_sensitive: true,
            ..Default::default()
        }];
        let p = prepare("ИИ за 5 минут [pause 300ms] прочтёт 2 книги.", &opts(&entries)).finish(Adapter::Higgs);
        assert_eq!(p.text, "искусственный интеллект за пять минут [pause 300ms] прочтёт две книги.");
        let layers: Vec<&str> = p.steps.iter().map(|s| s.layer).collect();
        assert_eq!(layers, vec!["dictionary", "normalizer", "normalizer"]);
        assert_eq!(p.engine_text, "искусственный интеллект за пять минут прочтёт две книги.");
    }

    #[test]
    fn english_text_is_left_to_the_engine() {
        let p = prepare("I have 5 apples.", &opts(&[])).finish(Adapter::Higgs);
        assert_eq!(p.text, "I have 5 apples.");
    }

    #[test]
    fn the_fingerprint_changes_only_when_preparation_touches_the_block() {
        let entries = [Entry {
            id: "e1".into(),
            find: "кот".into(),
            say: "котик".into(),
            ..Default::default()
        }];
        assert_eq!(fingerprint("Привет, мир", &opts(&entries), None), "");
        assert_ne!(fingerprint("Привет, кот", &opts(&entries), None), "");
        assert_ne!(fingerprint("Привет, 5 мир", &opts(&entries), None), "");
        assert_ne!(fingerprint("Привет, мир", &opts(&entries), Some("tiny2")), "");
    }

    #[test]
    fn unicode_fingerprints_and_preparation_follow_the_original_text() {
        for (find, text) in [
            ("αι", "α\u{345}"),
            ("α\u{345}", "αι"),
            ("αι", "α\u{345}\u{301}"),
            ("αι", "α\u{345}β"),
            ("αι*", "α\u{345}β"),
            ("e", "e\u{301}"),
            ("İzmir", "İzmir"),
            ("ᾀ", "ᾈ"),
            ("σ", "ς"),
            ("ב", "בָ"),
            ("ёлка", "ЁЛКА"),
            ("ё", "е"),
            ("ко\u{301}т", "ко\u{301}т"),
        ] {
            let entries = [Entry { id: "rule".into(), find: find.into(), say: "ok".into(), ..Default::default() }];
            let matched = pron_dict::compile(&entries[0]).unwrap().is_match(text).unwrap();
            let compiled = pron_dict::compiled(&entries);
            let key = fingerprint(text, &opts(&entries), None);
            assert_eq!(!key.is_empty(), matched, "{find:?} {text:?}");
            assert_eq!(fingerprint_compiled(text, &opts(&[]), None, &compiled), key);
            let draft = prepare(text, &opts(&entries));
            assert_eq!(!draft.prepared.steps.is_empty(), matched, "{find:?} {text:?}");
            assert_eq!(prepare_compiled(text, &opts(&[]), &compiled).prepared, draft.prepared);
        }
    }

    #[test]
    fn a_shared_dictionary_does_not_freeze_the_stress_model_or_read_other_entries() {
        let rule = Entry { id: "project".into(), find: "кот".into(), say: "котик".into(), ..Default::default() };
        let compiled = pron_dict::compiled(std::slice::from_ref(&rule));
        let other = [Entry { say: "кошка".into(), ..rule }];
        let o = opts(&other);
        assert_eq!(prepare_compiled("кот", &o, &compiled).prepared.text, "котик");
        let key = fingerprint_compiled("кот", &o, Some("tiny2"), &compiled);
        assert_ne!(key, fingerprint("кот", &o, Some("tiny2")));
        assert_ne!(key, fingerprint_compiled("кот", &o, Some("big_poetry"), &compiled));
    }

    #[test]
    fn drama_projection_traces_only_removed_remarks_and_skips_empty_speech() {
        let mut o = opts(&[]);
        o.engine = "drama3";
        for (line, expected, remarks) in [
            ("До (громкий голос) и после", "До (громкий голос) и после", vec![]),
            ("Ну (с усмешкой), давай.", "Ну, давай.", vec!["(с усмешкой)"]),
            ("Hello (whispering)world.", "Hello world.", vec!["(whispering)"]),
            ("（小声）走", "走", vec!["（小声）"]),
            ("Hello.\n(whispering) JOHN: Go.", "Hello. Go.", vec!["(whispering)"]),
            ("(тихо)", "", vec!["(тихо)"]),
            ("[2026] Top speed: fast", "Top speed: fast", vec![]),
            ("[09.12.2026 20:11] AL: Hello: again", "Hello: again", vec![]),
            (
                "(тихо) [pause 300ms] «Да»… [pause 1s] (смеётся) [pause 1s] (тихо) Нет.",
                "\"Да\"… Нет.",
                vec!["(тихо)", "(смеётся)", "(тихо)"],
            ),
        ] {
            let p = prepare(line, &o).finish(Adapter::Drama);
            assert_eq!(p.text, line, "{line}");
            assert_eq!(p.engine_text, expected, "{line}");
            assert_eq!(p.ignored.remarks, remarks, "{line}");
            let steps: Vec<_> = remarks.into_iter().map(|remark| Step {
                layer: "engine",
                rule: "remark".into(),
                from: remark.into(),
                to: String::new(),
            }).collect();
            assert_eq!(p.steps, steps, "{line}");
        }
    }

    #[test]
    fn normalized_and_stressed_numbers_stay_spoken_in_drama() {
        let mut o = opts(&[]);
        o.engine = "drama3";
        let mut draft = prepare("Год (2020).", &o);
        assert_eq!(draft.prepared.text, "Год (две тысячи двадцать).");
        draft.apply_stress(Stressed { text: "Год (две т+ысячи дв+адцать).".into(), words: Vec::new() });
        let p = draft.finish(Adapter::Drama);
        assert_eq!(p.engine_text, "Год (две тысячи двадцать).");
        assert!(p.ignored.remarks.is_empty());
        assert_eq!(p.steps.len(), 1);
        assert_eq!(p.steps[0].layer, "normalizer");
    }

    #[test]
    fn a_bracketed_number_is_speech_through_normalization_for_drama() {
        let mut o = opts(&[]);
        o.engine = "drama3";
        let p = prepare("В 2020 (2020) году.", &o).finish(Adapter::Drama);
        assert!(p.engine_text.contains("(две тысячи двадцать)"), "the bracketed number stays speech: {}", p.engine_text);
        assert!(p.engine_text.contains("году"), "{}", p.engine_text);
    }

    #[test]
    fn a_drama_preview_shows_a_parenthetical_remark_as_removed() {
        let p = prepare("He said (with a smirk) it was fine.", &opts(&[])).finish(Adapter::Drama);
        assert_eq!(p.engine_text, "He said it was fine.");
        assert!(p.text.contains("(with a smirk)"), "the block keeps its text: {}", p.text);
        assert!(
            p.steps.iter().any(|s| s.layer == "engine" && s.from == "(with a smirk)" && s.to.is_empty()),
            "the preview names the remark it took off: {:?}",
            p.steps
        );
    }
}
