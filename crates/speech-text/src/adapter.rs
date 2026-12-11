//! Pure synthesis format adapters; the caller chooses the format and supplies its text.

use std::sync::LazyLock;

use regex::Regex;
use serde::Serialize;

use crate::markup::{ACCENT, ACCENT_MARK, ANGLE, HIGGS_TAG, PHONEMES, STRESS};

#[derive(Clone, Copy)]
pub enum Adapter {
    Higgs,
    Drama,
    Plain { acute: bool, own: &'static [&'static str] },
}

impl Adapter {
    pub fn apply(self, say: &str, lang: &str) -> (String, Ignored) {
        match self {
            Self::Higgs => for_higgs(say, lang),
            Self::Drama => for_drama(say, lang),
            Self::Plain { acute, own } => for_plain(say, lang, acute, own),
        }
    }
}

/// Теги экспрессии Higgs: категория → значения (белый список HiggsAudio-Studio `director_worker.py`).
pub const HIGGS_TAGS: [(&str, &[&str]); 4] = [
    (
        "emotion",
        &[
            "affection",
            "amusement",
            "anger",
            "arousal",
            "awe",
            "bitterness",
            "confusion",
            "contemplation",
            "contentment",
            "determination",
            "disgust",
            "elation",
            "enthusiasm",
            "fear",
            "helplessness",
            "longing",
            "pride",
            "relief",
            "sadness",
            "shame",
            "surprise",
        ],
    ),
    (
        "prosody",
        &[
            "speed_very_slow",
            "speed_slow",
            "speed_fast",
            "speed_very_fast",
            "pitch_low",
            "pitch_high",
            "expressive_high",
            "expressive_low",
            "pause",
            "long_pause",
        ],
    ),
    ("style", &["singing", "shouting", "whispering"]),
    (
        "sfx",
        &[
            "cough",
            "laughter",
            "crying",
            "screaming",
            "burping",
            "humming",
            "sigh",
            "sniff",
            "sneeze",
        ],
    ),
];

/// Теги Higgs в начало предложения (окрашивают всё предложение); остальные — по месту (`PROMPTING.md` модели).
pub const HIGGS_SENTENCE_TAGS: &[&str] = &[
    "emotion",
    "style",
    "speed_very_slow",
    "speed_slow",
    "speed_fast",
    "speed_very_fast",
    "pitch_low",
    "pitch_high",
    "expressive_high",
    "expressive_low",
];

/// Теги Supertonic 3 по карточке `Supertone/supertonic-3`: `<laugh>`, `<breath>`, `<sigh>` по месту.
pub const SUPERTONIC_TAGS: [(&str, &[&str]); 1] = [("event", &["laugh", "breath", "sigh"])];

fn higgs_tag_known(cat: &str, value: &str) -> bool {
    HIGGS_TAGS.iter().any(|(c, values)| *c == cat && values.contains(&value))
}

/// Что разметка блока просит, а движок не умеет: для честной пометки в окне.
#[derive(Debug, Default, Clone, PartialEq, Serialize)]
pub struct Ignored {
    pub accent: bool,
    pub phonemes: bool,
    pub stress: bool,
    pub unknown_tags: Vec<String>,
    /// Ремарки в скобках, снятые из фразы Drama 3 (`(с усмешкой)`): движок прочёл бы их как речь.
    #[serde(skip)]
    pub remarks: Vec<String>,
}

/// Точечный тег Drama 3: событие в квадратных скобках по месту — `[laughs]`, `[sighs]`.
static DRAMA_TAG: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\[([\p{L}][\p{L} '-]{0,38})\]").expect("drama tag"));
/// Тег Drama 3 на отрезок: `<whisper>…</whisper>` задаёт подачу только обёрнутых слов.
static DRAMA_SCOPE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"</?[a-z][a-z -]{0,30}>").expect("drama scope"));
/// Ремарка Drama 3 в скобках: `(с усмешкой)` или `（тихо）` — это указание, а не речь, и модель на нём срывается
/// в реф. Снимается только фраза с буквами: «(2020)» — это речь о числе. Перед ремаркой съедается только
/// горизонтальный пробел: перевод строки нужен правилу спикера `tts::tts_text`, которое привязано к `^`.
static DRAMA_REMARK: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[ \t]*\(([^()]{1,60})\)|[ \t]*（([^（）]{1,60})）").expect("drama remark"));
/// Пробел перед знаком препинания, оставшийся от снятой ремарки: `Ну , давай` → `Ну, давай`.
static SPACE_BEFORE_PUNCT: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\s+([,.;:!?，。！？；：、])").expect("space before punctuation"));
/// Метки вокруг скобок, чьё число нормализатор развернул в слова: Drama должна оставить их речью.
pub(crate) const NUMERIC_OPEN: &str = "\u{E010}";
pub(crate) const NUMERIC_CLOSE: &str = "\u{E011}";

/// Отметить скобку, чьё число нормализатор уже развернул в слова: `(две тысячи двадцать)` → скобка с метками,
/// чтобы Drama не приняла её за ремарку. Метки снимаются в [`for_drama`].
pub(crate) fn mark_numeric_parenthesis(say: &str, expanded: &str) -> String {
    let ascii = format!("({expanded})");
    let full = format!("（{expanded}）");
    let marked_ascii = format!("({NUMERIC_OPEN}{expanded}{NUMERIC_CLOSE})");
    let marked_full = format!("（{NUMERIC_OPEN}{expanded}{NUMERIC_CLOSE}）");
    say.replace(&ascii, &marked_ascii).replace(&full, &marked_full)
}

/// Палитра Drama 3 — примеры приложения C техотчёта (Table 10): события по месту и подача отрезка; теги — свободный текст.
pub const DRAMA_TAGS: [(&str, &[&str]); 2] = [
    ("event", &["laughs", "sighs", "gasps", "clears throat", "hesitates", "pause"]),
    ("scope", &["whisper", "slow", "emphasis"]),
];

/// The Higgs sentence tags in force at char `from` of `text`: a tag at the start of its sentence colours the whole
/// sentence, so a phrase voiced on its own inside that sentence would lose it. Tags of another sentence are not carried.
pub fn sentence_tags_at(text: &str, from: usize) -> Vec<String> {
    let chars: Vec<char> = text.chars().collect();
    let at = from.min(chars.len());
    // the block's own sentence segmentation: abbreviations and decimal points do not end a sentence
    let start = crate::markup::sentence_start(text, at);
    let lead: String = chars[start..at].iter().collect();
    ANGLE
        .find_iter(&lead)
        .filter_map(|m| {
            let tag = m.as_str();
            let h = HIGGS_TAG.captures(tag)?;
            let category = h.get(1)?.as_str();
            let value = h.get(2)?.as_str();
            (HIGGS_SENTENCE_TAGS.contains(&category) || HIGGS_SENTENCE_TAGS.contains(&value)).then(|| tag.to_string())
        })
        .collect()
}

/// `phrase` wrapped in the Drama delivery scopes (`<whisper>…</whisper>`, `<slow>…</slow>`) open around the char `from`
/// of `text`, outermost first: a phrase voiced on its own inside them would otherwise lose the delivery the block asks.
pub fn in_scopes(phrase: &str, text: &str, from: usize) -> String {
    let mut open: Vec<String> = Vec::new();
    for m in DRAMA_SCOPE.find_iter(text) {
        if text[..m.start()].chars().count() >= from {
            break;
        }
        let tag = m.as_str();
        match tag.strip_prefix("</") {
            Some(name) => {
                let name = name.trim_end_matches('>');
                if let Some(i) = open.iter().rposition(|t| t == name) {
                    open.truncate(i);
                }
            }
            None => open.push(tag.trim_matches(['<', '>']).to_string()),
        }
    }
    open.iter().rev().fold(phrase.to_string(), |out, tag| format!("<{tag}>{out}</{tag}>"))
}

/// Фраза для Drama 3: ударения, фонемы и теги Higgs снимаются (что снято — в `Ignored`), точечные теги остаются.
pub fn for_drama(say: &str, lang: &str) -> (String, Ignored) {
    let mut ignored = Ignored::default();
    let t = ACCENT.replace_all(say, |c: &regex::Captures| {
        ignored.accent = true;
        c[1].to_string()
    });
    let t = ACCENT_MARK.replace_all(&t, |_: &regex::Captures| {
        ignored.accent = true;
        String::new()
    });
    let t = PHONEMES.replace_all(&t, |c: &regex::Captures| {
        ignored.phonemes = true;
        c[1].to_string()
    });
    let t = STRESS.replace_all(&t, |c: &regex::Captures| {
        ignored.stress = true;
        c[1].to_string()
    });
    let t = DRAMA_REMARK.replace_all(&t, |c: &regex::Captures| {
        let numeric = c[0].contains(NUMERIC_OPEN);
        let inner = c[0].replace(NUMERIC_OPEN, "").replace(NUMERIC_CLOSE, "");
        if !numeric && inner.chars().any(char::is_alphabetic) {
            ignored.remarks.push(c[0].trim().to_string());
            " ".to_string()
        } else {
            inner
        }
    });
    // a removed remark leaves a space before the comma it stood before, and two words where it stood between them
    let t = SPACE_BEFORE_PUNCT.replace_all(&t, "$1");
    let mut tags: Vec<String> = Vec::new();
    let t = DRAMA_SCOPE.replace_all(&t, |c: &regex::Captures| {
        tags.push(c[0].to_string());
        format!("\u{E000}{}\u{E001}", tags.len() - 1)
    });
    let t = ANGLE.replace_all(&t, |c: &regex::Captures| {
        ignored.unknown_tags.push(c[0].to_string());
        String::new()
    });
    let t = DRAMA_TAG.replace_all(&t, |c: &regex::Captures| {
        tags.push(c[0].to_string());
        format!("\u{E000}{}\u{E001}", tags.len() - 1)
    });
    let cleaned = crate::tts::tts_text(&t, &t, lang, &[]);
    let mut text = cleaned.text;
    for (i, tag) in tags.iter().enumerate() {
        text = text.replace(&format!("\u{E000}{i}\u{E001}"), tag);
    }
    (text, ignored)
}

/// Фраза для Higgs: разметка, которую он не понимает, снимается; что снято — в `Ignored`.
pub fn for_higgs(say: &str, lang: &str) -> (String, Ignored) {
    let mut ignored = Ignored::default();
    let t = ACCENT.replace_all(say, |c: &regex::Captures| {
        ignored.accent = true;
        c[1].to_string()
    });
    let t = ACCENT_MARK.replace_all(&t, |_: &regex::Captures| {
        ignored.accent = true;
        String::new()
    });
    let t = PHONEMES.replace_all(&t, |c: &regex::Captures| {
        ignored.phonemes = true;
        c[1].to_string()
    });
    let t = STRESS.replace_all(&t, |c: &regex::Captures| {
        ignored.stress = true;
        c[1].to_string()
    });
    let mut tags: Vec<String> = Vec::new();
    let t = ANGLE.replace_all(&t, |c: &regex::Captures| {
        let whole = &c[0];
        match HIGGS_TAG.captures(whole) {
            Some(h) if higgs_tag_known(&h[1], &h[2]) => {
                tags.push(whole.to_string());
                format!("\u{E000}{}\u{E001}", tags.len() - 1)
            }
            _ => {
                ignored.unknown_tags.push(whole.to_string());
                String::new()
            }
        }
    });
    let cleaned = crate::tts::tts_text(&t, &t, lang, &[]);
    let mut text = cleaned.text;
    for (i, tag) in tags.iter().enumerate() {
        text = text.replace(&format!("\u{E000}{i}\u{E001}"), tag);
    }
    (text, ignored)
}

/// Фраза для движка без разметки Higgs и Drama (Supertonic, Qwen3-TTS): теги, фонемы и выделение снимаются, кроме
/// своих тегов движка `own` вида `<laugh>`; что снято — в `Ignored`. С `acute` ударение «+» перед гласной становится
/// знаком U+0301 после неё — так его читают Supertonic 3 и Qwen3-TTS с адаптером ударений; без него ударение снимается.
pub fn for_plain(say: &str, lang: &str, acute: bool, own: &[&str]) -> (String, Ignored) {
    let mut ignored = Ignored::default();
    let t = ACCENT.replace_all(say, |c: &regex::Captures| {
        ignored.accent = true;
        c[1].to_string()
    });
    let t = ACCENT_MARK.replace_all(&t, |_: &regex::Captures| {
        ignored.accent = true;
        String::new()
    });
    let t = PHONEMES.replace_all(&t, |c: &regex::Captures| {
        ignored.phonemes = true;
        c[1].to_string()
    });
    let t = STRESS.replace_all(&t, |c: &regex::Captures| {
        if acute {
            format!("{}\u{E002}", &c[1])
        } else {
            ignored.stress = true;
            c[1].to_string()
        }
    });
    let mut tags: Vec<String> = Vec::new();
    let t = ANGLE.replace_all(&t, |c: &regex::Captures| {
        let whole = &c[0];
        if own.iter().any(|o| whole[1..whole.len() - 1].trim() == *o) {
            tags.push(whole.to_string());
            return format!("\u{E000}{}\u{E001}", tags.len() - 1);
        }
        ignored.unknown_tags.push(whole.to_string());
        String::new()
    });
    let t = DRAMA_TAG.replace_all(&t, |c: &regex::Captures| {
        ignored.unknown_tags.push(c[0].to_string());
        String::new()
    });
    let mut text = crate::tts::tts_text(&t, &t, lang, &[]).text.replace('\u{E002}', "\u{301}");
    for (i, tag) in tags.iter().enumerate() {
        text = text.replace(&format!("\u{E000}{i}\u{E001}"), tag);
    }
    (text, ignored)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_phrase_voiced_inside_a_delivery_scope_keeps_it() {
        let text = "<slow><whisper>The cat sleeps</whisper></slow>";
        assert_eq!(in_scopes("dog", text, 19), "<slow><whisper>dog</whisper></slow>");
        assert_eq!(in_scopes("dog", "The cat sleeps", 4), "dog");
        assert_eq!(in_scopes("dog", "<whisper>a</whisper> b", 21), "dog");
    }

    #[test]
    fn higgs_sentence_tags_are_carried_only_within_their_sentence() {
        let text = "<|style:whispering|>The cat sleeps. <|emotion:awe|>A dog.";
        let at = |needle: &str| text[..text.find(needle).expect("needle")].chars().count();
        assert_eq!(sentence_tags_at(text, at("cat")), vec!["<|style:whispering|>".to_string()]);
        assert_eq!(sentence_tags_at(text, at("dog")), vec!["<|emotion:awe|>".to_string()]);
        assert!(sentence_tags_at("<|sfx:laughter|>Ha", 17).is_empty());
        assert!(sentence_tags_at("The cat", 4).is_empty());
        for text in ["<|style:whispering|>Mr. Smith likes cats.", "<|style:whispering|>At 3.5 the cat sleeps."] {
            let word = if text.contains("cats") { "cats" } else { "cat" };
            let at = text[..text.find(word).expect("the word")].chars().count();
            assert_eq!(sentence_tags_at(text, at), vec!["<|style:whispering|>".to_string()], "{text}");
        }
    }

    #[test]
    fn drama_keeps_its_point_tags_and_drops_higgs_ones() {
        let (text, ig) = for_drama(
            "[laughs] Ну д+авай <|emotion:awe|> уже [sighs] <whisper>тихо</whisper> пойдём.",
            "ru",
        );
        assert!(text.contains("[laughs]") && text.contains("[sighs]"), "{text}");
        assert!(text.contains("<whisper>тихо</whisper>"), "the scoped tag stays: {text}");
        assert!(!text.contains("<|") && !text.contains('+'), "{text}");
        assert!(ig.stress && ig.unknown_tags == vec!["<|emotion:awe|>".to_string()]);
    }

    #[test]
    fn a_higgs_sound_stays_glued_to_its_onomatopoeia() {
        let (s, _) = for_higgs("<|emotion:elation|><|sfx:laughter|>Ха-ха, привет!", "ru");
        assert!(s.contains("<|sfx:laughter|>Ха-ха"), "{s}");
    }

    #[test]
    fn markup_higgs_does_not_read_is_taken_off_and_reported() {
        let (t, ig) = for_higgs("Это **очень** важно, з+амок и [[zamok]] <[accented]>тут", "ru");
        assert_eq!(t, "Это очень важно, замок и zamok тут");
        assert_eq!(
            ig,
            Ignored {
                accent: true,
                phonemes: true,
                stress: true,
                unknown_tags: vec![],
                remarks: vec![]
            }
        );
        let (t, ig) = for_higgs("Обычная фраза.", "ru");
        assert_eq!((t.as_str(), ig), ("Обычная фраза.", Ignored::default()));
    }

    #[test]
    fn known_higgs_tags_reach_the_engine_and_made_up_ones_are_cut_and_named() {
        let (t, ig) = for_higgs(
            "<|emotion:anger|> Хватит! <|sfx:laughter|> Шучу. <|emotion:rage|> <b>жирный</b>",
            "ru",
        );
        assert_eq!(t, "<|emotion:anger|> Хватит! <|sfx:laughter|> Шучу. жирный");
        assert_eq!(
            ig.unknown_tags,
            vec!["<|emotion:rage|>".to_string(), "<b>".to_string(), "</b>".to_string()]
        );
    }

    #[test]
    fn drama_takes_a_remark_in_parentheses_off_and_names_it() {
        let (text, ig) = for_drama("Ну (с усмешкой), давай. (тихо) Пойдём.", "ru");
        assert_eq!(text, "Ну, давай. Пойдём.");
        assert_eq!(ig.remarks, vec!["(с усмешкой)".to_string(), "(тихо)".to_string()]);
        // a number in brackets is speech about a number, not a remark
        let (number, _) = for_drama("В 2020 (2020) году.", "ru");
        assert!(number.contains("(2020)"), "{number}");
        // the other engines keep the remark: it is Drama that breaks on it
        let (higgs, _) = for_higgs("Ну (с усмешкой), давай.", "ru");
        assert!(higgs.contains("(с усмешкой)"), "{higgs}");
        // a remark between two words leaves the separator, not a joined word
        let (boundary, _) = for_drama("Hello (whispering)world.", "en");
        assert_eq!(boundary, "Hello world.");
    }

    #[test]
    fn a_remark_before_a_cue_on_the_next_line_keeps_the_speaker_label_on_a_line_start() {
        // `tts::tts_text` strips a speaker label with a multiline-anchored rule: joining the cue
        // line with the previous one would leave "JOHN:" mid-line and the engine would voice it.
        let (text, ig) = for_drama("Hello.\n(whispering) JOHN: Go.", "en");
        assert_eq!(text, "Hello. Go.");
        assert_eq!(ig.remarks, vec!["(whispering)".to_string()]);
        // a remark inside a line still leaves one space, and the single-line phrase is unchanged
        let (inline, _) = for_drama("Hello. (whispering) there.", "en");
        assert_eq!(inline, "Hello. there.");
    }
}
