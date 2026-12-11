//! Shared synthesis markup syntax and its visible text projection, independent of projects and engines.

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

/// Видимый текст без разметки синтеза: для субтитров, глав и поиска.
pub fn visible(text: &str) -> String {
    let t = PAUSE.replace_all(text, " ");
    let t = ACCENT.replace_all(&t, "$1");
    let t = ACCENT_MARK.replace_all(&t, "");
    let t = PHONEMES.replace_all(&t, "$1");
    let t = STRESS.replace_all(&t, "$1");
    let t = ANGLE.replace_all(&t, " ");
    t.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// The chars `visible` keeps of `text`, each with the char index it has in the source, and a space where a markup span
/// stands for one in it: a word read from this never runs through a tag, and a range widened to its words still names
/// the chars of the block the person selected.
pub fn visible_chars(text: &str) -> Vec<(char, usize)> {
    // what `visible` does to each source char: 0 — heard, 1 — dropped, 2 — dropped as the space it puts there
    let chars: Vec<(usize, char)> = text.char_indices().collect();
    let mut state = vec![0u8; chars.len()];
    let at = |m: &std::ops::Range<usize>| {
        let start = chars.partition_point(|(b, _)| *b < m.start);
        let end = chars.partition_point(|(b, _)| *b < m.end);
        start..end
    };
    for m in PAUSE.find_iter(text) {
        for i in at(&m.range()) {
            state[i] = 2;
        }
    }
    for c in ACCENT.captures_iter(text) {
        let keep = c.get(1).map(|g| at(&g.range()));
        for i in at(&c.get(0).expect("whole match").range()) {
            if !keep.as_ref().is_some_and(|k| k.contains(&i)) && state[i] == 0 {
                state[i] = 1;
            }
        }
    }
    for m in ACCENT_MARK.find_iter(text) {
        for i in at(&m.range()) {
            if state[i] == 0 {
                state[i] = 1;
            }
        }
    }
    for c in PHONEMES.captures_iter(text) {
        let keep = c.get(1).map(|g| at(&g.range()));
        for i in at(&c.get(0).expect("whole match").range()) {
            if !keep.as_ref().is_some_and(|k| k.contains(&i)) && state[i] == 0 {
                state[i] = 1;
            }
        }
    }
    for c in STRESS.captures_iter(text) {
        let keep = c.get(1).map(|g| at(&g.range()));
        for i in at(&c.get(0).expect("whole match").range()) {
            if !keep.as_ref().is_some_and(|k| k.contains(&i)) && state[i] == 0 {
                state[i] = 1;
            }
        }
    }
    for m in ANGLE.find_iter(text) {
        for i in at(&m.range()) {
            if state[i] == 0 {
                state[i] = 2;
            }
        }
    }
    chars
        .iter()
        .enumerate()
        .filter_map(|(i, (_, c))| match state[i] {
            1 => None,
            2 => Some((' ', i)),
            _ => Some((*c, i)),
        })
        .collect()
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
    let mut out: Vec<Piece> = Vec::new();
    let push_say = |out: &mut Vec<Piece>, s: &str| {
        let s = s.trim();
        if !s.is_empty() {
            out.push(Piece::Say(s.to_string()));
        }
    };
    let mut last = 0;
    for c in PAUSE.captures_iter(text) {
        let m = c.get(0).expect("whole match");
        push_say(&mut out, &text[last..m.start()]);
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
    push_say(&mut out, &text[last..]);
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
    /// Longest inserted pause between phrases, without summing separate internal pauses.
    pub max_inner_s: f64,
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
                out.max_inner_s = out.max_inner_s.max(secs);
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

/// Предложения: конец — `.`, `!`, `?` или `…` с пробелом после, кроме сокращений.
pub fn sentences(text: &str) -> Vec<&str> {
    const ABBREVIATIONS: &[&str] = &[
        "Dr.", "Mr.", "Mrs.", "Ms.", "Prof.", "Sr.", "Jr.", "St.", "etc.", "vs.", "i.e.", "e.g.", "т.е.", "т.д.", "т.п.", "др.", "г.",
        "гг.", "им.", "ул.", "св.",
    ];
    let mut out = Vec::new();
    let mut start = 0;
    let mut depth = 0usize;
    let chars: Vec<(usize, char)> = text.char_indices().collect();
    for (i, &(at, c)) in chars.iter().enumerate() {
        match c {
            '(' | '\u{FF08}' => { depth += 1; continue; }
            ')' | '\u{FF09}' => { depth = depth.saturating_sub(1); continue; }
            _ => {}
        }
        if depth > 0 { continue; }
        if !matches!(c, '.' | '!' | '?' | '…') || !chars.get(i + 1).is_some_and(|&(_, n)| n.is_whitespace()) {
            continue;
        }
        let end = at + c.len_utf8();
        let head = &text[start..end];
        if c == '.'
            && ABBREVIATIONS
                .iter()
                .any(|a| head.ends_with(a) && head[..head.len() - a.len()].chars().last().is_none_or(|p| !p.is_alphanumeric()))
        {
            continue;
        }
        out.push(head);
        start = end;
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
    fn a_direction_in_parentheses_is_not_cut_into_sentences() {
        assert_eq!(
            sentences("Hello.(with anger. Very upset) Get out now. Good night."),
            vec!["Hello.(with anger. Very upset) Get out now.", " Good night."]
        );
        assert_eq!(sentences("A. B (q. r) C."), vec!["A.", " B (q. r) C."]);
        assert_eq!(sentences("Тихо. （шёпотом. устало） Иди."), vec!["Тихо.", " （шёпотом. устало） Иди."]);
        assert_eq!(sentences("One (unclosed. Two."), vec!["One (unclosed. Two."]);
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
    fn visible_chars_match_the_projection_and_keep_the_source_positions() {
        let text = "**З+амок** [[café]] <[accented]><whisper>你好</whisper>";
        let chars = visible_chars(text);
        let spoken: String = chars.iter().map(|(c, _)| *c).collect();
        assert_eq!(spoken.split_whitespace().collect::<Vec<_>>().join(" "), visible(text));
        assert_eq!(chars.iter().find(|(c, _)| *c == 'З').map(|(_, i)| *i), Some(2));
        assert_eq!(chars.iter().find(|(c, _)| *c == 'м').map(|(_, i)| *i), Some(5));

        let chars = visible_chars("Say pause [pause 500] now");
        let word = |w: &str| chars.iter().position(|(c, _)| c.to_string() == w);
        assert_eq!(word("S"), Some(0));
        assert_eq!(word("p"), Some(4));
        assert_eq!(word("n"), Some(22));
        let spoken: String = chars.iter().map(|(c, _)| *c).filter(|c| !c.is_whitespace()).collect();
        assert_eq!(spoken, "Saypausenow");
    }

    #[test]
    fn the_rate_in_force_is_the_last_tag_before_the_character() {
        let text = "[rate:0.5]The cat [rate:1.5]sleeps";
        assert_eq!(rate_at(text, 11), 0.5, "the first word");
        assert_eq!(rate_at(text, 15), 0.5, "a word after the first tag");
        assert_eq!(rate_at(text, 28), 1.5, "a word after the second tag");
        assert_eq!(rate_at("The cat", 4), 1.0, "no tag, no tempo");
        assert_eq!(rate_at(text, 3), 1.0, "a character inside the tag is before it ends");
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
            (p.max_s, p.total_s, p.inner_s, p.inserted_s, p.inserted_inner_s, p.max_inner_s, p.trailing_s),
            (2.0, 3.0, 3.0, 3.0, 3.0, 2.0, 0.0),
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
