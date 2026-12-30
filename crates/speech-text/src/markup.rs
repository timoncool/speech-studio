//! Shared synthesis markup syntax and its visible text projection, independent of projects and engines.

use std::borrow::Cow;
use std::sync::LazyLock;

use regex::Regex;
use serde::Serialize;

pub static PAUSE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)\[\s*pause\s+(\d+(?:[.,]\d+)?)\s*(ms|s)?\s*\]|sil\s*<\[\s*(\d+)\s*\]>|<\[\s*(tiny|small|medium|large|huge)\s*\]>|\[\s*rate\s*:\s*(\d+(?:[.,]\d+)?)\s*\]").expect("pause")
});
pub static ACCENT: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\*\*([^*\n]{1,80})\*\*").expect("accent"));
pub static ACCENT_MARK: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"<\[\s*accented\s*\]>").expect("accented"));
pub static PHONEMES: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\[\[([^\[\]]{1,120})\]\]").expect("phonemes"));
pub static ANGLE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"<[^<>\n]{1,48}>").expect("angle"));
pub static STRESS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\+([АаЕеЁёИиОоУуЫыЭэЮюЯяAaEeIiOoUuYy])").expect("stress"));

pub(crate) static RU_ACUTE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)\+?([аеёиоуыэюя])\u0301+").expect("Russian acute"));

pub(crate) fn adapter_input<'a>(
    text: &'a str,
    lang: &str,
    offsets: Option<&mut Vec<usize>>,
    ignored: &mut crate::adapter::Ignored,
    acute: bool,
) -> Cow<'a, str> {
    visible_projection(text, offsets, Some(ignored), acute, lang == "ru")
}

fn visible_projection<'a>(
    text: &'a str,
    mut offsets: Option<&mut Vec<usize>>,
    mut ignored: Option<&mut crate::adapter::Ignored>,
    acute: bool,
    russian: bool,
) -> Cow<'a, str> {
    let mut projected = Cow::Borrowed(text);
    for (pattern, replacement, layer) in [
        (&*PAUSE, " ", "pause"),
        (&*ACCENT, "$1", "accent"),
        (&*ACCENT_MARK, "", "accent"),
        (&*PHONEMES, "$1", "phonemes"),
        (&*RU_ACUTE, if acute { "$1\u{E002}" } else { "$1" }, "ru_acute"),
        (&*STRESS, if acute { "$1\u{E002}" } else { "$1" }, "stress"),
        (&*ANGLE, " ", "angle"),
    ] {
        if (ignored.is_some() && replacement == " ") || (layer == "ru_acute" && !russian) {
            continue;
        }
        let Cow::Owned(next) = pattern.replace_all(&projected, replacement) else { continue };
        if let Some(flags) = ignored.as_deref_mut() {
            flags.accent |= layer == "accent";
            flags.phonemes |= layer == "phonemes";
            flags.stress |= matches!(layer, "stress" | "ru_acute") && !acute;
        }
        // Removing one layer can expose another (e.g. +**а**). Map each layer against its own input.
        if let Some(offsets) = offsets.as_deref_mut() {
            let mut kept = Vec::with_capacity(offsets.len());
            let (mut byte, mut scalar) = (0, 0);
            for captures in pattern.captures_iter(&projected) {
                let whole = captures.get(0).expect("whole match");
                let start = scalar + projected[byte..whole.start()].chars().count();
                kept.extend_from_slice(&offsets[scalar..start]);
                if replacement.starts_with("$1") {
                    let inner = captures.get(1).expect("visible content");
                    let first = start + projected[whole.start()..inner.start()].chars().count();
                    kept.extend_from_slice(&offsets[first..first + inner.as_str().chars().count()]);
                    if acute && matches!(layer, "stress" | "ru_acute") {
                        kept.push(offsets[first]);
                    }
                } else if replacement == " " {
                    kept.push(offsets[start]);
                }
                byte = whole.end();
                scalar = start + whole.as_str().chars().count();
            }
            kept.extend_from_slice(&offsets[scalar..]);
            *offsets = kept;
        }
        projected = Cow::Owned(next);
    }
    projected
}

/// Видимый текст без разметки синтеза: для субтитров, глав и поиска.
pub fn visible(text: &str) -> String {
    visible_projection(text, None, None, false, false).split_whitespace().collect::<Vec<_>>().join(" ")
}

/// The chars `visible` keeps of `text`, each with the char index it has in the source, and a space where a markup span
/// stands for one in it: a word read from this never runs through a tag, and a range widened to its words still names
/// the chars of the block the person selected.
pub fn visible_chars(text: &str) -> Vec<(char, usize)> {
    let mut offsets: Vec<usize> = (0..text.chars().count()).collect();
    let projected = visible_projection(text, Some(&mut offsets), None, false, false);
    projected.chars().zip(offsets).collect()
}

/// The tempo `[rate:x]` in force at char `at` of the text: 1 where no tag set one before it.
pub fn rate_at(text: &str, at: usize) -> f64 {
    let mut rate = 1.0;
    for c in PAUSE.captures_iter(text) {
        let Some(r) = c.get(5) else { continue };
        let end = text[..c.get(0).expect("whole match").end()].chars().count();
        if end <= at {
            rate = r.as_str().replace(',', ".").parse::<f64>().unwrap_or(1.0).clamp(RATE_RANGE.0, RATE_RANGE.1);
        }
    }
    rate
}

/// Пауза из разметки — не длиннее 10 с; SpeechKit ограничивает `sil` 7 с, наш тег — 10.
pub const MAX_PAUSE_MS: u32 = 10_000;

#[derive(Debug, Clone, PartialEq, Serialize)]
pub enum Piece {
    Say(String),
    Pause(u32),
    /// Темп следующих фраз до нового тега или конца блока.
    Rate(f64),
}

/// Темп `[rate:x]` — от четверти до учетверённого.
pub const RATE_RANGE: (f64, f64) = (0.25, 4.0);

pub static HIGGS_TAG: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^<\|(\w+):(\w+)\|>$").expect("higgs tag"));

fn context_pause(word: &str) -> u32 {
    match word.to_ascii_lowercase().as_str() {
        "tiny" => 100,
        "small" => 250,
        "medium" => 500,
        "large" => 1000,
        _ => 2000,
    }
}

/// Куски блока: фразы и паузы между ними; пустые фразы выпадают, соседние паузы складываются.
pub fn pieces(text: &str) -> Vec<Piece> {
    pieces_observed(text, |_| {})
}

pub(crate) fn pieces_observed(text: &str, mut observe: impl FnMut(std::ops::Range<usize>)) -> Vec<Piece> {
    let mut out: Vec<Piece> = Vec::new();
    let mut push_say = |out: &mut Vec<Piece>, range: std::ops::Range<usize>| {
        let raw = &text[range.clone()];
        let s = raw.trim();
        if !s.is_empty() {
            let start = range.start + raw.len() - raw.trim_start().len();
            observe(start..start + s.len());
            out.push(Piece::Say(s.to_string()));
        }
    };
    let mut last = 0;
    for c in PAUSE.captures_iter(text) {
        let m = c.get(0).expect("whole match");
        push_say(&mut out, last..m.start());
        last = m.end();
        if let Some(r) = c.get(5) {
            let rate = r
                .as_str()
                .replace(',', ".")
                .parse::<f64>()
                .unwrap_or(1.0)
                .clamp(RATE_RANGE.0, RATE_RANGE.1);
            out.push(Piece::Rate(rate));
            continue;
        }
        let ms = if let Some(v) = c.get(1) {
            let n: f64 = v.as_str().replace(',', ".").parse().unwrap_or(0.0);
            match c.get(2).map(|u| u.as_str().to_ascii_lowercase()) {
                Some(u) if u == "s" => n * 1000.0,
                _ => n,
            }
        } else if let Some(v) = c.get(3) {
            v.as_str().parse::<f64>().unwrap_or(0.0)
        } else {
            context_pause(c.get(4).map(|m| m.as_str()).unwrap_or("medium")) as f64
        };
        let ms = (ms.round() as i64).clamp(0, MAX_PAUSE_MS as i64) as u32;
        if ms == 0 {
            continue;
        }
        match out.last_mut() {
            Some(Piece::Pause(p)) => *p = (*p + ms).min(MAX_PAUSE_MS),
            _ => out.push(Piece::Pause(ms)),
        }
    }
    push_say(&mut out, last..text.len());
    out
}

/// The char index where the sentence holding the char `at` of `text` starts, by the same segmentation `sentences` uses
/// (abbreviations and decimal points do not end a sentence).
pub(crate) fn sentence_start(text: &str, at: usize) -> usize {
    let mut start = 0usize;
    for sentence in sentences(text) {
        let end = start + sentence.chars().count();
        if at < end {
            return start;
        }
        start = end;
    }
    start
}
/// Пауза, которую текст задаёт многоточием без тега: фраза с «…» или «...» кончается паузой, а не тянется.
pub const ELLIPSIS_PAUSE_MS: u32 = 800;

static ELLIPSIS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"…|\.{3,}").expect("ellipsis"));

/// Паузы, которые текст задаёт сам: размеченные (`[pause 2s]`, `sil<[500]>`, `<[large]>`) и многоточия.
#[derive(Debug, Default, Clone, Copy, PartialEq)]
pub struct WrittenPause {
    /// Самая длинная — по ней судят о паузе внутри дубля (`long_pause`) и о разрыве.
    pub max_s: f64,
    /// Все вместе, с многоточием: надбавка проверкам времени, чтобы заказанная тишина не считалась речью.
    pub total_s: f64,
    /// Те, что между фразами: тишину на краях `trim_edges` уже снимает, и вычитать её из длины слов второй раз нельзя.
    pub inner_s: f64,
    /// Размеченная тишина, которую синтез действительно вставляет в звук: только её можно вычитать из измеренной длины
    /// файла. Многоточие просит паузу, но вставляемой тишины не даёт — это надбавка проверкам, а не длине звука.
    pub inserted_s: f64,
    /// Вставленная тишина между фразами: её одну несёт оставленная при обрезке часть дубля.
    pub inserted_inner_s: f64,
    /// Размеченная тишина после последнего сказанного слова: пауза в конце — не хвост, который срезает починка.
    pub trailing_s: f64,
}

/// Сторона паузы что-то говорит, только если в ней есть слово: кавычки, тире и запятые у края паузу внутрь не делают.
fn says_word(side: &str) -> bool {
    side.chars().any(char::is_alphanumeric)
}

/// Видимый текст без того, что адаптеры движков снимают: направления в квадратных и угловых скобках не речь, и
/// многоточие в них паузы не просит.
fn spoken_projection(text: &str) -> String {
    static DIRECTIONS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\[[^\[\]]{0,300}\]|【[^【】]{0,300}】").expect("directions"));
    DIRECTIONS.replace_all(&visible(text), " ").into_owned()
}

/// Паузы, которые просит текст (см. [`WrittenPause`]).
pub fn written_pause(text: &str) -> WrittenPause {
    let mut out = WrittenPause::default();
    let piece_list = pieces(text);
    for (k, piece) in piece_list.iter().enumerate() {
        if let Piece::Pause(ms) = piece {
            let says = |s: &[Piece]| s.iter().any(|p| matches!(p, Piece::Say(_)));
            let (before, after) = (says(&piece_list[..k]), says(&piece_list[k + 1..]));
            let edge = !before || !after;
            let secs = *ms as f64 / 1000.0;
            out.max_s = out.max_s.max(secs);
            out.total_s += secs;
            out.inserted_s += secs;
            if !edge {
                out.inner_s += secs;
                out.inserted_inner_s += secs;
            }
            if before && !after {
                out.trailing_s += secs;
            }
        }
    }
    let spoken = spoken_projection(text);
    for m in ELLIPSIS.find_iter(&spoken) {
        let head = &spoken[..m.start()];
        let tail = ELLIPSIS.replace_all(&spoken[m.end()..], " ").into_owned();
        let secs = ELLIPSIS_PAUSE_MS as f64 / 1000.0;
        out.max_s = out.max_s.max(secs);
        out.total_s += secs;
        if says_word(head) && says_word(&tail) {
            out.inner_s += secs;
        }
    }
    out
}

/// Пауза, заданная в тексте явно: `[pause 2s]`, `sil<[300]>`, `**[pause]**` или пустая строка между абзацами.
/// Экспорт такие дубли не причёсывает: сокращать заказанную паузу нельзя.
pub fn has_explicit_pause(text: &str) -> bool {
    pieces(text).iter().any(|p| matches!(p, Piece::Pause(ms) if *ms > 0))
}

/// Есть ли в тексте ручные ударения `+`.
pub fn has_stress(text: &str) -> bool {
    STRESS.is_match(text)
}

/// Тишина между фразами длинного куска по типу границы: предложение — как в Supertonic `call`, запятая и слово короче.
pub const SENTENCE_GAP_MS: u32 = 300;
pub const COMMA_GAP_MS: u32 = 150;
pub const WORD_GAP_MS: u32 = 60;

/// Кусок текста фразами не длиннее `max` знаков — алгоритм Supertonic `chunk_text`: по предложениям, у слишком
/// длинного предложения по запятым, у слишком длинной части по словам. У каждой фразы — пауза перед ней в мс по типу
/// границы, на которой резали (у первой 0).
pub fn phrases(text: &str, max: usize) -> Vec<(String, u32)> {
    #[derive(Clone, Copy)]
    enum Cut {
        Sentence,
        Comma,
        Word,
    }
    let text = text.trim();
    let len = |s: &str| s.chars().count();
    if len(text) <= max {
        return vec![(text.to_string(), 0)];
    }
    let mut out: Vec<(String, Cut)> = Vec::new();
    let mut current = String::new();
    let flush = |current: &mut String, out: &mut Vec<(String, Cut)>, cut: Cut| {
        if !current.trim().is_empty() {
            out.push((current.trim().to_string(), cut));
        }
        current.clear();
    };
    for sentence in sentences(text) {
        let sentence = sentence.trim();
        if sentence.is_empty() {
            continue;
        }
        if len(sentence) > max {
            flush(&mut current, &mut out, Cut::Sentence);
            for part in sentence.split(',').map(str::trim).filter(|p| !p.is_empty()) {
                if len(part) > max {
                    flush(&mut current, &mut out, Cut::Comma);
                    let mut words = String::new();
                    for word in part.split_whitespace() {
                        if !words.is_empty() && len(&words) + len(word) + 1 > max {
                            flush(&mut words, &mut out, Cut::Word);
                        }
                        if !words.is_empty() {
                            words.push(' ');
                        }
                        words.push_str(word);
                    }
                    flush(&mut words, &mut out, Cut::Comma);
                } else {
                    if !current.is_empty() && len(&current) + len(part) + 2 > max {
                        flush(&mut current, &mut out, Cut::Comma);
                    }
                    if !current.is_empty() {
                        current.push_str(", ");
                    }
                    current.push_str(part);
                }
            }
            continue;
        }
        if !current.is_empty() && len(&current) + len(sentence) + 1 > max {
            flush(&mut current, &mut out, Cut::Sentence);
        }
        if !current.is_empty() {
            current.push(' ');
        }
        current.push_str(sentence);
    }
    flush(&mut current, &mut out, Cut::Sentence);
    let gap = |cut: Cut| match cut {
        Cut::Sentence => SENTENCE_GAP_MS,
        Cut::Comma => COMMA_GAP_MS,
        Cut::Word => WORD_GAP_MS,
    };
    out.iter()
        .enumerate()
        .map(|(k, (s, _))| (s.clone(), if k == 0 { 0 } else { gap(out[k - 1].1) }))
        .collect()
}

/// Предложения: конец — `.`, `!`, `?` или `…` вне скобок перед пробелом, возможно через кавычку, кроме сокращений.
pub fn sentences(text: &str) -> Vec<&str> {
    const ABBREVIATIONS: &[&str] = &[
        "Dr.", "Mr.", "Mrs.", "Ms.", "Prof.", "Sr.", "Jr.", "St.", "etc.", "vs.", "i.e.", "e.g.", "т.е.", "т.д.", "т.п.", "др.", "г.",
        "гг.", "им.", "ул.", "св.",
    ];
    let mut out = Vec::new();
    let mut start = 0;
    let mut closing = Vec::new();
    for (at, c) in text.char_indices() {
        match c {
            '(' => closing.push(')'),
            '（' => closing.push('）'),
            ')' | '）' if closing.last() == Some(&c) => {
                closing.pop();
            }
            _ => {}
        }
        if !closing.is_empty() || !matches!(c, '.' | '!' | '?' | '…') {
            continue;
        }
        let end = at + c.len_utf8();
        let tail = text[end..].trim_start_matches(['"', '”', '»', '’', '›', '\'']);
        if !tail.starts_with(char::is_whitespace) {
            continue;
        }
        let head = &text[start..end];
        if c == '.'
            && ABBREVIATIONS
                .iter()
                .any(|a| head.ends_with(a) && head[..head.len() - a.len()].chars().last().is_none_or(|p| !p.is_alphanumeric()))
        {
            continue;
        }
        let boundary = text.len() - tail.len();
        out.push(&text[start..boundary]);
        start = boundary;
    }
    if start < text.len() {
        out.push(&text[start..]);
    }
    out
}

static COMMAND: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)\[\s*(pause|rate)\b[^\]\n]{0,40}\]").expect("command"));
static ENGINE_TAG: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"<\|[^<>\n]{0,48}\|?>").expect("engine tag"));
static SCOPE_TAG: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"<(/?)([a-z][a-z -]{0,30})>").expect("scope tag"));

/// Markup the text means but that would not work: a pause or tempo tag that does not parse (read aloud as words) or a
/// tempo outside `RATE_RANGE` (clamped), `**` or `[[…]]` left open, a span tag opened without its close or closed
/// without its opening, an engine tag that is not `<|category:value|>`. Each as the problem and the markup.
pub fn markup_problems(text: &str) -> Vec<(&'static str, String)> {
    let mut out: Vec<(&'static str, String)> = Vec::new();
    for m in COMMAND.find_iter(text) {
        match PAUSE
            .captures(m.as_str())
            .filter(|c| c.get(0).is_some_and(|w| w.as_str() == m.as_str()))
        {
            None => out.push((
                if m.as_str().to_lowercase().contains("rate") {
                    "rate"
                } else {
                    "pause"
                },
                m.as_str().to_string(),
            )),
            Some(c) => {
                if let Some(r) = c.get(5) {
                    let rate: f64 = r.as_str().replace(',', ".").parse().unwrap_or(0.0);
                    if !(RATE_RANGE.0..=RATE_RANGE.1).contains(&rate) {
                        out.push(("rate_range", m.as_str().to_string()));
                    }
                }
            }
        }
    }
    if text.matches("**").count() % 2 == 1 {
        out.push(("accent", "**".to_string()));
    }
    if text.matches("[[").count() != text.matches("]]").count() {
        out.push(("phonemes", "[[ ]]".to_string()));
    }
    for m in ENGINE_TAG.find_iter(text) {
        if !HIGGS_TAG.is_match(m.as_str()) {
            out.push(("engine_tag", m.as_str().to_string()));
        }
    }
    let mut open: Vec<String> = Vec::new();
    for c in SCOPE_TAG.captures_iter(text) {
        let name = c[2].to_string();
        let closes = text.contains(&format!("</{name}>"));
        if c[1].is_empty() {
            if closes {
                open.push(name);
            }
        } else if let Some(at) = open.iter().rposition(|n| *n == name) {
            open.remove(at);
        } else {
            out.push(("scope", c[0].to_string()));
        }
    }
    out.extend(open.into_iter().map(|n| ("scope", format!("<{n}>"))));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sentences_keep_parentheses_and_raw_offsets() {
        let source = "Hello.(with anger. Very upset) Get out now. Good night.";
        let first = "Hello.(with anger. Very upset) Get out now.";
        assert_eq!(sentences(source), [first, " Good night."]);
        for (text, parts) in [
            (source, vec![first, " Good night."]),
            ("Тихо. （шёпотом. устало） Иди.", vec!["Тихо.", " （шёпотом. устало） Иди."]),
            ("  «Стой!»\r\n(Что? （Да! Нет…） Всё. Жди) Иду.", vec!["  «Стой!»", "\r\n(Что? （Да! Нет…） Всё. Жди) Иду."]),
            ("() （）.  )Лишняя）! Конец", vec!["() （）.", "  )Лишняя）!", " Конец"]),
            ("Раз. (Без конца. （Да!） Два. Три?", vec!["Раз.", " (Без конца. （Да!） Два. Три?"]),
            ("（Не закрыто) ещё. Слова.", vec!["（Не закрыто) ещё. Слова."]),
            ("Go. (One. Two)", vec!["Go.", " (One. Two)"]),
            ("Dr. Lee, i.e. 3.14... г. Омск и т.д. тут… Да.", vec!["Dr. Lee, i.e. 3.14...", " г. Омск и т.д. тут…", " Да."]),
            ("**Да** (тихо. [pause 50] ещё) [[тут]].\n", vec!["**Да** (тихо. [pause 50] ещё) [[тут]].", "\n"]),
            ("", vec![]),
        ] {
            let actual = sentences(text);
            assert_eq!(actual, parts, "{text}");
            assert_eq!(actual.concat(), text);
            let mut start = 0;
            for part in parts {
                let end = start + part.chars().count();
                for at in start..end {
                    assert_eq!(sentence_start(text, at), start, "{text} at {at}");
                }
                start = end;
            }
        }
    }

    #[test]
    fn visible_words_keep_their_source_scalar_indices() {
        for (source, expected, indices) in [
            ("**З+амок** [[café]] <[accented]><whisper>你好</whisper>", "Замок café 你好", vec![2, 4, 5, 6, 7, 13, 14, 15, 16, 41, 42]),
            ("\u{1f600}Я<laugh>ты", "\u{1f600}Я ты", vec![0, 1, 9, 10]),
            ("Say pause [pause 500] now", "Say pause now", vec![0, 1, 2, 4, 5, 6, 7, 8, 22, 23, 24]),
            ("+**а**[rate:1,2]б", "а б", vec![3, 16]),
        ] {
            let chars = visible_chars(source);
            let raw: String = chars.iter().map(|&(ch, _)| ch).collect();
            assert_eq!(raw.split_whitespace().collect::<Vec<_>>().join(" "), visible(source));
            assert_eq!(visible(source), expected);
            let real: Vec<_> = chars.into_iter().filter(|(ch, _)| !ch.is_whitespace()).collect();
            assert_eq!(real, expected.chars().filter(|ch| !ch.is_whitespace()).zip(indices).collect::<Vec<_>>());
            for (ch, at) in real {
                assert_eq!(source.chars().nth(at), Some(ch), "{source} at {at}");
            }
        }
    }

    #[test]
    fn only_completed_rate_tags_apply_at_a_scalar_offset() {
        let mut text = String::from("\u{1f600}Я");
        let mut previous = 1.0;
        for (tag, rate) in [("[rate:0,8]", 0.8), ("[rate:9]", 4.0), ("[rate:0.1]", 0.25), ("[rate:1]", 1.0)] {
            let start = text.chars().count();
            text.push_str(tag);
            let end = text.chars().count();
            text.push('я');
            for at in start..end {
                assert_eq!(rate_at(&text, at), previous, "{text} at {at}");
            }
            assert_eq!(rate_at(&text, end), rate);
            previous = rate;
        }
        text.push_str("[rate:2");
        assert_eq!(rate_at(&text, text.chars().count()), previous);
    }

    #[test]
    fn markup_that_would_not_work_is_named() {
        use super::markup_problems;
        assert!(markup_problems(
            "Привет [pause 500ms] мир [rate:0.8]тише[rate:1] <whisper>шёпот</whisper> <|emotion:anger|> **да** [[a b]]."
        )
        .is_empty());
        assert_eq!(
            markup_problems("Раз [pause пять] два [rate:9] три."),
            vec![("pause", "[pause пять]".to_string()), ("rate_range", "[rate:9]".to_string())]
        );
        assert_eq!(
            markup_problems("**да и <|emotion anger|> <whisper>тихо"),
            vec![("accent", "**".to_string()), ("engine_tag", "<|emotion anger|>".to_string())]
        );
        assert_eq!(
            markup_problems("громко</whisper> и <laugh> смех"),
            vec![("scope", "</whisper>".to_string())]
        );
    }

    #[test]
    fn long_text_is_cut_into_phrases_by_sentences_then_commas_then_words() {
        let texts = |t: &str, max| phrases(t, max).into_iter().map(|(s, _)| s).collect::<Vec<_>>();
        assert_eq!(phrases("Коротко.", 20), vec![("Коротко.".to_string(), 0)]);
        assert_eq!(
            phrases("Раз два три. Четыре пять! Шесть семь восемь?", 26),
            vec![
                ("Раз два три. Четыре пять!".to_string(), 0),
                ("Шесть семь восемь?".to_string(), SENTENCE_GAP_MS)
            ]
        );
        assert_eq!(
            texts("Он пришёл в т.е. другой дом. Вот так.", 30),
            vec!["Он пришёл в т.е. другой дом.", "Вот так."]
        );
        assert_eq!(
            phrases("один два три четыре, пять шесть семь восемь", 22),
            vec![
                ("один два три четыре".to_string(), 0),
                ("пять шесть семь восемь".to_string(), COMMA_GAP_MS)
            ]
        );
        let long = "слово ".repeat(40);
        let cut = phrases(&long, 50);
        assert!(cut.len() > 1 && cut.iter().all(|(p, _)| p.chars().count() <= 50), "{cut:?}");
        assert!(cut.iter().skip(1).all(|(_, gap)| *gap == WORD_GAP_MS), "{cut:?}");
        assert_eq!(cut.iter().map(|(s, _)| s.as_str()).collect::<Vec<_>>().join(" "), long.trim());
    }

    #[test]
    fn pauses_of_every_spelling_cut_the_block() {
        let p = pieces("Раз. [pause 500ms] Два, sil<[300]> три <[large]> четыре [pause 1,5s]");
        assert_eq!(
            p,
            vec![
                Piece::Say("Раз.".into()),
                Piece::Pause(500),
                Piece::Say("Два,".into()),
                Piece::Pause(300),
                Piece::Say("три".into()),
                Piece::Pause(1000),
                Piece::Say("четыре".into()),
                Piece::Pause(1500),
            ]
        );
    }

    #[test]
    fn rate_tags_split_the_block_and_are_clamped() {
        assert_eq!(
            pieces("Раз [rate:1.5] два [rate:9] три"),
            vec![
                Piece::Say("Раз".into()),
                Piece::Rate(1.5),
                Piece::Say("два".into()),
                Piece::Rate(4.0),
                Piece::Say("три".into()),
            ]
        );
        assert_eq!(visible("Раз [rate:0,8] два"), "Раз два");
    }

    #[test]
    fn neighbouring_pauses_add_up_and_stop_at_ten_seconds() {
        assert_eq!(
            pieces("[pause 6s][pause 6s] да"),
            vec![Piece::Pause(10_000), Piece::Say("да".into())]
        );
        assert_eq!(pieces("[PAUSE 200] да"), vec![Piece::Pause(200), Piece::Say("да".into())]);
        assert_eq!(pieces("просто текст"), vec![Piece::Say("просто текст".into())]);
    }

    #[test]
    fn the_visible_text_has_no_synthesis_markup() {
        assert_eq!(
            visible("Раз [pause 300ms] **два** з+амок sil<[100]> <|emotion:joy|>три"),
            "Раз два замок три"
        );
    }
}

#[cfg(test)]
mod projection_tests {
    use super::{has_explicit_pause, visible, written_pause, WrittenPause};

    #[test]
    fn pauses_and_rates_of_every_supported_spelling_leave_only_words() {
        for tag in [
            "[pause 500ms]",
            "[PAUSE 200]",
            "[pause 1.5s]",
            "[pause 1,5s]",
            "sil<[300]>",
            "<[tiny]>",
            "<[small]>",
            "<[medium]>",
            "<[large]>",
            "<[huge]>",
            "[rate:0.8]",
            "[rate:0,8]",
        ] {
            assert_eq!(visible(&format!("Раз {tag} два")), "Раз два", "{tag}");
        }
    }

    #[test]
    fn projection_keeps_unicode_words_and_punctuation_under_markup() {
        assert_eq!(
            visible("\t**З+амок**\u{a0}[[café]]\n<[accented]><whisper>你好</whisper> <|emotion:awe|>мир!"),
            "Замок café 你好 мир!"
        );
    }

    #[test]
    fn incomplete_markup_and_literal_operators_are_left_as_text() {
        for text in [
            "**открыто",
            "[[не закрыто",
            "[pause пять]",
            "<не закрыто",
            "C++ и 2+2",
            "[обычная ремарка]",
        ] {
            assert_eq!(visible(text), text, "{text}");
        }
    }

    #[test]
    fn empty_and_markup_only_text_has_no_visible_words() {
        for text in ["", " \t\n", "[pause 500ms] [rate:0.8] sil<[200]> <[accented]> <|sfx:laughter|>"] {
            assert!(visible(text).is_empty(), "{text}");
        }
    }

    #[test]
    fn a_pause_written_in_the_text_is_seen() {
        assert!(has_explicit_pause("Test [pause 2s] text"));
        assert!(has_explicit_pause("Test sil<[300]> text"));
        assert!(!has_explicit_pause("Test text"));
    }

    #[test]
    fn an_ellipsis_is_a_phrase_end_with_a_pause() {
        let p = written_pause("Ну...");
        assert_eq!((p.max_s, p.total_s, p.inner_s, p.inserted_s), (0.8, 0.8, 0.0, 0.0), "an ellipsis asks for a pause but inserts no silence");
        let p = written_pause("Ну…");
        assert_eq!((p.max_s, p.total_s, p.inner_s), (0.8, 0.8, 0.0));
        assert_eq!(written_pause("Ну."), WrittenPause::default());
        let p = written_pause("Ну [pause 2s]");
        assert_eq!((p.max_s, p.total_s, p.inner_s, p.inserted_s, p.trailing_s), (2.0, 2.0, 0.0, 2.0, 2.0), "a trailing tagged pause");
        let p = written_pause("Ну [pause 500ms] и...");
        assert_eq!((p.max_s, p.total_s, p.inner_s, p.inserted_s, p.trailing_s), (0.8, 1.3, 0.5, 0.5, 0.0), "the tag is between the phrases, the ellipsis ends the text");
        let p = written_pause("«…Ну, здравствуйте»");
        assert_eq!((p.max_s, p.total_s, p.inner_s), (0.8, 0.8, 0.0), "a quote before the ellipsis is not a word, so the pause is at the edge");
        let p = written_pause("«Ну…»");
        assert_eq!((p.max_s, p.total_s, p.inner_s), (0.8, 0.8, 0.0), "a closing quote after the ellipsis is not a word either");
        let p = written_pause("…»");
        assert_eq!((p.max_s, p.total_s, p.inner_s), (0.8, 0.8, 0.0), "punctuation alone says no word");
        // направление в скобках адаптеры снимают: многоточие в нём не речь и паузы не просит
        assert_eq!(written_pause("[Он помолчал…] Привет."), WrittenPause::default(), "an ellipsis inside a direction asks for no pause");
    }

    #[test]
    fn every_written_pause_counts_for_the_silence_the_text_asks_for() {
        let p = written_pause("Раз [pause 1s] два [pause 2s] три");
        assert_eq!(
            (p.max_s, p.total_s, p.inner_s, p.inserted_s, p.inserted_inner_s, p.trailing_s),
            (2.0, 3.0, 3.0, 3.0, 3.0, 0.0),
            "the longest is for a long pause, all of them are for the words"
        );
        let p = written_pause("[pause 1s] Раз [pause 2s] два [pause 3s]");
        assert_eq!(
            (p.max_s, p.total_s, p.inner_s, p.inserted_s, p.inserted_inner_s, p.trailing_s),
            (3.0, 6.0, 2.0, 6.0, 2.0, 3.0),
            "the edge pauses are already outside the trimmed sound, and the one after the last word is the tail's"
        );
        let p = written_pause("Раз... два... три");
        assert_eq!((p.max_s, p.total_s, p.inner_s, p.inserted_s, p.trailing_s), (0.8, 1.6, 1.6, 0.0, 0.0), "two ellipses are two pauses inside the sound, and neither inserts silence");
        let p = written_pause("Раз... два...");
        assert_eq!((p.max_s, p.total_s, p.inner_s, p.inserted_s, p.trailing_s), (0.8, 1.6, 0.8, 0.0, 0.0), "the last ellipsis ends the text");
    }
}
