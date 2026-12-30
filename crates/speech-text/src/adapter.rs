//! Pure synthesis format adapters; the caller chooses the format and supplies its text.

use std::sync::LazyLock;

use regex::Regex;
use serde::Serialize;

use crate::markup::{ANGLE, HIGGS_TAG};

#[derive(Clone, Copy)]
pub enum Adapter {
    Higgs,
    Drama,
    Plain { acute: bool, own: &'static [&'static str] },
}

impl Adapter {
    pub(crate) fn apply_observed(
        self,
        say: &str,
        lang: &str,
        offsets: &mut Vec<usize>,
        removed: &mut Vec<std::ops::Range<usize>>,
    ) -> (String, Ignored, String) {
        let acute = matches!(self, Self::Plain { acute: true, .. });
        let mut ignored = Ignored::default();
        let stripped = crate::markup::adapter_input(say, lang, Some(offsets), &mut ignored, acute);
        let (out, ignored) = match self {
            Self::Higgs => higgs_input(&stripped, lang, ignored),
            Self::Drama => drama_input(&stripped, lang, ignored, |range| removed.push(range)),
            Self::Plain { own, .. } => plain_input(&stripped, lang, own, ignored),
        };
        (out, ignored, stripped.into_owned())
    }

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
pub(crate) static DRAMA_TAG: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\[([\p{L}][\p{L} '-]{0,38})\]").expect("drama tag"));
/// Тег Drama 3 на отрезок: `<whisper>…</whisper>` задаёт подачу только обёрнутых слов.
static DRAMA_SCOPE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"</?[a-z][a-z -]{0,30}>").expect("drama scope"));
static DRAMA_REMARK: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(concat!(
        r"(?i)^(?:с усмешкой|тихо|ш[её]потом|сме[её]тся|вздыхает|whispering|with a smirk|",
        r"with anger(?:\. very upset)?|very upset|laughs|sighs|小声|笑|risas|soupire|risos|",
        r"say [0-9]+ (?:softly|quietly|loudly|slowly))$"
    )).expect("drama remark")
});

fn without_drama_remarks(say: &str, remarks: &mut Vec<String>, mut removed: impl FnMut(std::ops::Range<usize>)) -> String {
    let mut out = String::with_capacity(say.len());
    let mut last = 0;
    let mut start = 0;
    let mut depth = 0;
    // Вложенные скобки — часть авторского текста, даже если внутри есть точное совпадение.
    for (at, ch) in say.match_indices(['(', '（', ')', '）']) {
        if matches!(ch, "(" | "（") {
            if depth == 0 {
                start = at;
            }
            depth += 1;
        } else if depth > 0 {
            depth -= 1;
            if depth != 0 {
                continue;
            }
            let open = if ch == ")" { '(' } else { '（' };
            let Some(inner) = say[start..at].strip_prefix(open) else { continue };
            if !DRAMA_REMARK.is_match(inner.trim()) {
                continue;
            }
            out.push_str(&say[last..start]);
            last = at + ch.len();
            remarks.push(say[start..last].to_string());
            removed(start..last);
            // Перевод строки нужен правилу спикера, привязанному к началу строки.
            let tail = say[last..].trim_start_matches([' ', '\t']);
            if tail.starts_with([',', '.', ';', ':', '!', '?', '，', '。', '！', '？', '；', '：', '、', '…']) {
                out.truncate(out.trim_end_matches([' ', '\t']).len());
                last = say.len() - tail.len();
            } else {
                out.push(' ');
            }
        }
    }
    out.push_str(&say[last..]);
    out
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
            (higgs_tag_known(category, value)
                && (HIGGS_SENTENCE_TAGS.contains(&category) || HIGGS_SENTENCE_TAGS.contains(&value)))
                .then(|| tag.to_string())
        })
        .collect()
}

/// `phrase` wrapped in the Drama delivery scopes (`<whisper>…</whisper>`, `<slow>…</slow>`) open around the char `from`
/// of `text`, outermost first: a phrase voiced on its own inside them would otherwise lose the delivery the block asks.
pub fn in_scopes(phrase: &str, text: &str, from: usize) -> String {
    let mut open: Vec<String> = Vec::new();
    let end = text.char_indices().nth(from).map_or(text.len(), |(byte, _)| byte);
    for m in DRAMA_SCOPE.find_iter(&text[..end]) {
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
    let t = crate::markup::adapter_input(say, lang, None, &mut ignored, false);
    drama_input(&t, lang, ignored, |_| {})
}

fn drama_input(t: &str, lang: &str, mut ignored: Ignored, removed: impl FnMut(std::ops::Range<usize>)) -> (String, Ignored) {
    let t = without_drama_remarks(t, &mut ignored.remarks, removed);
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
    let cleaned = crate::tts::clean_text(&t, &t, lang, &[], crate::tts::Parentheses::Classified);
    let mut text = cleaned.text;
    for (i, tag) in tags.iter().enumerate() {
        text = text.replace(&format!("\u{E000}{i}\u{E001}"), tag);
    }
    (text, ignored)
}

/// Фраза для Higgs: разметка, которую он не понимает, снимается; что снято — в `Ignored`.
pub fn for_higgs(say: &str, lang: &str) -> (String, Ignored) {
    let mut ignored = Ignored::default();
    let t = crate::markup::adapter_input(say, lang, None, &mut ignored, false);
    higgs_input(&t, lang, ignored)
}

fn higgs_input(t: &str, lang: &str, mut ignored: Ignored) -> (String, Ignored) {
    let mut tags: Vec<String> = Vec::new();
    let t = ANGLE.replace_all(t, |c: &regex::Captures| {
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
    let t = crate::markup::adapter_input(say, lang, None, &mut ignored, acute);
    plain_input(&t, lang, own, ignored)
}

fn plain_input(t: &str, lang: &str, own: &[&str], mut ignored: Ignored) -> (String, Ignored) {
    let mut tags: Vec<String> = Vec::new();
    let t = ANGLE.replace_all(t, |c: &regex::Captures| {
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
    fn ru2a_literal_acute_matches_manual_plus_only_in_russian() {
        let literal = "ёлка и за\u{301}мок";
        for adapter in [
            Adapter::Higgs,
            Adapter::Drama,
            Adapter::Plain { acute: false, own: &[] },
            Adapter::Plain { acute: true, own: &[] },
        ] {
            let reads = matches!(adapter, Adapter::Plain { acute: true, .. });
            for input in [literal, "ёлка и з+амок", "ёлка и з+а\u{301}мок"] {
                let (text, ignored) = adapter.apply(input, "ru");
                assert_eq!(text, if reads { literal } else { "ёлка и замок" });
                assert_eq!(ignored.stress, !reads);
            }
            assert_eq!(adapter.apply(literal, "uk").0, literal);
            assert_eq!(adapter.apply("cafe\u{301}", "ru").0, "cafe\u{301}");
        }
    }

    #[test]
    fn drama_classifies_a_multi_sentence_remark_once_and_keeps_authored_text() {
        let text = "Hello.(with anger. Very upset) Get out now. Good night.";
        let parts = crate::markup::sentences(text);
        assert_eq!(parts, ["Hello.(with anger. Very upset) Get out now.", " Good night."]);
        let (first, ignored) = for_drama(parts[0], "en");
        assert_eq!(first, "Hello. Get out now.");
        assert_eq!(ignored.remarks, ["(with anger. Very upset)"]);
        let (second, other) = for_drama(parts[1], "en");
        assert_eq!(second, "Good night.");
        assert_eq!(other, Ignored::default());
        assert_eq!(for_drama(text, "en"), (format!("{first} {second}"), ignored));

        let authored = "Тихо. （шёпотом. устало） Иди.";
        let parts = crate::markup::sentences(authored);
        assert_eq!(parts, ["Тихо.", " （шёпотом. устало） Иди."]);
        assert_eq!(for_drama(parts[1], "ru"), (parts[1].trim().to_string(), Ignored::default()));
        assert_eq!(for_drama(authored, "ru"), (authored.to_string(), Ignored::default()));
    }

    #[test]
    fn a_repeated_word_inherits_only_scopes_open_at_its_position() {
        let text = "\u{1f600}Да <slow>Да <whisper>Да</whisper> Да</slow> Да";
        let at = |prefix: &str| in_scopes("Да", text, prefix.chars().count());
        assert_eq!(at("\u{1f600}Да <slo"), "Да");
        assert_eq!(at("\u{1f600}Да <slow>Да <whisper"), "<slow>Да</slow>");
        let words: Vec<_> = text.match_indices("Да").map(|(byte, _)| at(&text[..byte])).collect();
        assert_eq!(words, ["Да", "<slow>Да</slow>", "<slow><whisper>Да</whisper></slow>", "<slow>Да</slow>", "Да"]);
    }

    #[test]
    fn higgs_inherits_only_known_sentence_tags_after_the_last_boundary() {
        let previous = "\u{1f600}<|style:singing|>«Стой!» ";
        let lead = format!("{previous}<|emotion:anger|>");
        let first = format!(
            "{lead}<|emotion:rage|><|sfx:sigh|><|prosody:pause|><|other:speed_fast|>\
             <|prosody:speed_slow|><|style:whispering|>Да (Что? Ещё.) "
        );
        let text = format!("{first}Да. Да.");
        assert!(sentence_tags_at(&text, lead.chars().count() - 1).is_empty());
        assert_eq!(sentence_tags_at(&text, lead.chars().count()), ["<|emotion:anger|>"]);
        assert_eq!(
            sentence_tags_at(&text, first.chars().count()),
            ["<|emotion:anger|>", "<|prosody:speed_slow|>", "<|style:whispering|>"]
        );
        assert!(sentence_tags_at(&text, first.chars().count() + 4).is_empty());
    }

    #[test]
    fn drama_keeps_authored_parentheses_even_when_they_sound_like_cues() {
        for line in [
            "Это (громкий голос) важно.",
            "До (громкий голос) и после",
            "(смеётся ребёнок)",
            "(ГРОМКИЙ ГОЛОС)",
            "(тихо в лесу)",
            "(one (two) three)",
            "(one (whispering) three)",
            "（один (тихо) два）",
            "(не закрыто (тихо)",
            "（小声) и (тихо）",
            "（普通文字）",
            "I (quite honestly) agree",
            "В (2020) году.",
            "(with anger. Very upset today)",
            "(say 3 softly please)",
            "(say 3.5 softly)",
            "(тихо…) ...",
            "[laughs] <whisper>(his sighs)</whisper>",
        ] {
            let (text, ignored) = Adapter::Drama.apply(line, "auto");
            assert_eq!(text, line, "{line}");
            assert_eq!(ignored, Ignored::default(), "{line}");
        }
        assert_eq!(for_drama("Он («тихо») ждал…", "ru").0, "Он (\"тихо\") ждал…");
    }

    #[test]
    fn drama_removes_only_whole_directions_once() {
        for cue in [
            "с усмешкой", "тихо", "шёпотом", "шепотом", "смеётся", "смеется", "вздыхает",
            "whispering", "with a smirk", "with anger", "very upset", "laughs", "sighs",
            "小声", "笑", "risas", "soupire", "risos", "with anger. Very upset", "ТИХО",
            "say 3 softly", "say 20 quietly", "Say 1 loudly", "say 42 slowly",
        ] {
            let remark = format!("({cue})");
            let (text, ignored) = for_drama(&format!("Left{remark}right."), "auto");
            assert_eq!(text, "Left right.", "{cue}");
            assert_eq!(ignored.remarks, [remark]);
        }
        let (text, ignored) = for_drama("（小声）走", "zh");
        assert_eq!(text, "走");
        assert_eq!(ignored.remarks, ["（小声）"]);
    }

    #[test]
    fn non_drama_adapters_still_strip_parenthetical_sounds() {
        for adapter in [Adapter::Higgs, Adapter::Plain { acute: false, own: &[] }] {
            let (text, ignored) = adapter.apply("(laughs) Hello (DOOR SLAMS) there.", "en");
            assert_eq!(text, "Hello there.");
            assert!(ignored.remarks.is_empty());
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
