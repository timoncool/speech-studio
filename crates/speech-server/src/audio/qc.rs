//! Обратная проверка озвучки: задуманный текст против услышанного распознаванием. Оба приводятся к одному виду
//! (нижний регистр, ё → е, без пунктуации и разметки, числа как есть), WER — по словам с разбивкой на вставки,
//! пропуски и замены; порог зависит от длины блока и строгости: в коротком блоке одно слово — уже много.

use serde::{Deserialize, Serialize};

#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
#[serde(default)]
pub struct Check {
    /// Текст сверен распознаванием (иначе — только похожесть голоса).
    pub text_checked: bool,
    pub wer: f64,
    pub words: usize,
    pub inserted: usize,
    pub deleted: usize,
    pub substituted: usize,
    pub heard: String,
    pub passed: bool,
    /// Косинус голоса дубля и рефа (WeSpeaker); `similar` — не ниже порога «тот же голос».
    pub similarity: Option<f64>,
    pub similar: Option<bool>,
    /// Дефекты по словам распознавания: `tail` (звук после последнего слова), `stretched` (затянутое слово), `gap`
    /// (разрыв внутри фразы); по звуку (`audio_flags`): дефект синтеза, клиппинг, свист, и подозрение, которое
    /// подтвердило распознавание (`repeat`, `garbled`).
    pub issues: Vec<String>,
    /// What does not redo the take: loudness off the voice's usual, noise in the pauses, `listen` (only a person can
    /// tell), and suspects recognition cleared.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub notes: Vec<String>,
    /// The take's speech without the silence at its edges and its loudness, for the usual of its voice.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub speech_secs: Option<f64>,
    /// Part of speech_secs occupied by inserted silence in the measured range, after fitting.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub inserted_inner_s: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub lufs: Option<f64>,
    /// Syllables of the take's text as it was said, which `speech_secs` is divided by for the voice's pace.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub syllables: Option<usize>,
    /// The words recognition heard with their start and end in the take, seconds: the export's word timings.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub timed: Vec<(String, f64, f64)>,
    /// The words the check found said otherwise, as it compared them: numbers and the like read out on both sides.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub off: Vec<WordOp>,
}

/// Every defect a check can find in a take, each named by `qc-issue-<code>` in the catalogues.
#[cfg(test)]
pub const ISSUES: [&str; 13] = ["tail", "stretched", "gap", "repeat", "noise", "garbled", "runaway", "cutoff", "silence", "hum", "click", "clipping", "whistle"];

/// The defects in the interface's language, for a message.
pub fn issue_names(issues: &[String]) -> String {
    issues.iter().map(|i| crate::i18n::tr(&format!("qc-issue-{i}"), Vec::new())).collect::<Vec<_>>().join(", ")
}

impl Check {
    /// Прошёл всё, что проверялось.
    pub fn ok(&self) -> bool {
        self.passed && self.similar != Some(false) && self.issues.is_empty()
    }
}

/// A combining mark: a diacritic written apart from its letter. Not a word of its own, but a letter of the word it sits on.
fn is_combining(c: char) -> bool {
    ('\u{0300}'..='\u{036f}').contains(&c)
}

/// The words of a text for counting: the stress mark the engine was given is left out.
pub fn normalize(text: &str) -> Vec<String> {
    words(text, true)
}

/// The words two texts are compared by; `lang` is how they are read. U+0301 is the stress mark the engine was given for
/// Russian, and recognition does not hear it; in a script that writes a lexical acute apart from its letter (Vietnamese
/// `bán` in decomposed form) the mark is part of the word, and dropping it would make different words look alike.
pub fn normalize_in(text: &str, lang: &str) -> Vec<String> {
    words(text, lang == "ru")
}

fn words(text: &str, drop_stress: bool) -> Vec<String> {
    // A typographic apostrophe is the same mark an engine projection writes as an ASCII one: canonicalise both sides
    // before splitting, so «We’re» and «We're» are one word and an inner apostrophe stays part of it.
    let visible = crate::text::markup::visible(text).to_lowercase().replace('ё', "е").replace('\u{2019}', "'").replace('\u{2018}', "'");
    let mut words = Vec::new();
    let mut word = String::new();
    for c in visible.chars() {
        // Ударение, которое движок получил (U+0301 после гласной), — не часть слова: распознавание его не слышит. Прочие
        // диакритики (вьетнамские, разложенные) остаются в слове: сняв их, сверка потеряла бы разницу между словами.
        if c == '\u{0301}' && drop_stress {
            continue;
        }
        if crate::audio::flags::is_cjk(c) {
            if !word.is_empty() {
                words.push(std::mem::take(&mut word));
            }
            words.push(c.to_string());
        } else if c.is_alphanumeric() || c == '\'' || is_combining(c) {
            word.push(c);
        } else if !word.is_empty() {
            words.push(std::mem::take(&mut word));
        }
    }
    if !word.is_empty() {
        words.push(word);
    }
    // A quotation delimiter is not a word: the engine's projection turns typographic quotes into ASCII apostrophes, and
    // recognition writes the words without them, so «'good'» and «good» must compare equal (an inner apostrophe stays).
    let words: Vec<String> = words
        .into_iter()
        .filter_map(|word| {
            let word = word.trim_matches(|c: char| matches!(c, '\'' | '\u{2019}' | '\u{2018}' | '"' | '\u{201C}' | '\u{201D}' | '«' | '»'));
            (!word.is_empty()).then(|| word.to_string())
        })
        .collect();
    // A number is one word however it was written or heard: "18th" and "1er" are 18 and 1, "10:30", "10 30" and
    // "1030" are one 1030.
    let mut out: Vec<String> = Vec::with_capacity(words.len());
    for w in words {
        let lead: String = w.chars().take_while(char::is_ascii_digit).collect();
        let w = if !lead.is_empty() && w[lead.len()..].chars().all(char::is_alphabetic) { lead } else { w };
        match out.last_mut() {
            Some(last) if last.chars().all(|c| c.is_ascii_digit()) && w.chars().all(|c| c.is_ascii_digit()) => last.push_str(&w),
            _ => out.push(w),
        }
    }
    out
}

pub fn word_ops(expected: &[String], heard: &[String]) -> (usize, usize, usize) {
    word_diff(expected, heard).iter().fold((0, 0, 0), |(i, d, s), op| match op.op.as_str() {
        "inserted" => (i + 1, d, s),
        "deleted" => (i, d + 1, s),
        "substituted" => (i, d, s + 1),
        _ => (i, d, s),
    })
}

/// Шаг выравнивания слов: `same`, `inserted` (лишнее услышанное), `deleted` (пропущенное), `substituted`.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct WordOp {
    pub op: String,
    pub expected: Option<String>,
    pub heard: Option<String>,
}

/// Выравнивание задуманных и услышанных слов по Левенштейну, в порядке текста.
pub fn word_diff(expected: &[String], heard: &[String]) -> Vec<WordOp> {
    let (n, m) = (expected.len(), heard.len());
    let mut d = vec![vec![0usize; m + 1]; n + 1];
    for (i, row) in d.iter_mut().enumerate() {
        row[0] = i;
    }
    for j in 0..=m {
        d[0][j] = j;
    }
    for i in 1..=n {
        for j in 1..=m {
            let cost = usize::from(expected[i - 1] != heard[j - 1]);
            d[i][j] = (d[i - 1][j] + 1).min(d[i][j - 1] + 1).min(d[i - 1][j - 1] + cost);
        }
    }
    let (mut i, mut j) = (n, m);
    let mut ops = Vec::with_capacity(n.max(m));
    while i > 0 || j > 0 {
        if i > 0 && j > 0 && d[i][j] == d[i - 1][j - 1] + usize::from(expected[i - 1] != heard[j - 1]) {
            let op = if expected[i - 1] == heard[j - 1] { "same" } else { "substituted" };
            ops.push(WordOp { op: op.into(), expected: Some(expected[i - 1].clone()), heard: Some(heard[j - 1].clone()) });
            i -= 1;
            j -= 1;
        } else if i > 0 && d[i][j] == d[i - 1][j] + 1 {
            ops.push(WordOp { op: "deleted".into(), expected: Some(expected[i - 1].clone()), heard: None });
            i -= 1;
        } else {
            ops.push(WordOp { op: "inserted".into(), expected: None, heard: Some(heard[j - 1].clone()) });
            j -= 1;
        }
    }
    ops.reverse();
    ops
}

/// Звука после последнего распознанного слова больше этого — хвост (бормотание, шум, повтор без слов).
pub(crate) const TAIL_SECS: f64 = 1.0;
/// Слово звучит дольше этого и дольше `STRETCH_PER_LETTER` на букву — затянуто.
pub(crate) const STRETCH_SECS: f64 = 1.2;
pub(crate) const STRETCH_PER_LETTER: f64 = 0.3;
/// Тишина между словами длиннее этого (сверх пауз, заданных в тексте) — разрыв.
pub(crate) const GAP_SECS: f64 = 1.5;

/// Модель повторила кусок: два–четыре слова услышаны дважды подряд, а в тексте блока они подряд не повторяются.
pub fn repeated(expected: &[String], heard: &[String]) -> bool {
    let doubled = |words: &[String], n: usize| -> Vec<Vec<String>> {
        (0..words.len().saturating_sub(2 * n - 1)).filter(|&i| words[i..i + n] == words[i + n..i + 2 * n]).map(|i| words[i..i + n].to_vec()).collect()
    };
    (2..=4).any(|n| {
        let written = doubled(expected, n);
        doubled(heard, n).iter().any(|run| !written.contains(run))
    })
}

/// Дефекты дубля по таймингам слов распознавания; `speech_end` — где в дубле кончается звук (а не файл), `pause_secs`
/// — самая длинная пауза, заданная в тексте блока (разметкой или многоточием).
pub fn timing_issues(words: &[crate::voices::ref_pick::Word], speech_end: f64, pause_secs: f64) -> Vec<String> {
    timing_at(words, speech_end, |_| pause_secs)
}

pub(crate) fn timing_at(words: &[crate::voices::ref_pick::Word], speech_end: f64, pause_after: impl Fn(usize) -> f64) -> Vec<String> {
    let mut issues = Vec::new();
    let Some(last) = words.last() else { return issues };
    if speech_end - last.end > TAIL_SECS {
        issues.push("tail".to_string());
    }
    // a number heard in digits stands for several spoken words, so its length says nothing of stretching
    if words.iter().enumerate().filter(|(_, w)| !w.word.chars().any(|c| c.is_ascii_digit())).any(|(i, w)| {
        let letters = w.word.chars().filter(|c| c.is_alphabetic()).count().max(1) as f64;
        let d = w.end - w.start;
        // a pause written in the text (an ellipsis is 0.8 s, a [pause 3s] is longer) lets a word beside it sound longer:
        // recognition gives the pause to the word before it, so the word may carry it whole
        d > STRETCH_SECS + pause_after(i).min(3.0) && d > letters * STRETCH_PER_LETTER
    }) {
        issues.push("stretched".to_string());
    }
    if words.windows(2).enumerate().any(|(i, w)| w[1].start - w[0].end > GAP_SECS + pause_after(i)) {
        issues.push("gap".to_string());
    }
    issues
}

/// A pause belongs to the preceding word. Align tokens rather than indexing the ASR result by
/// written word count: one ASR word may cover several tokens, or a word may be missing altogether.
pub(crate) fn pauses_after(
    text: &str,
    lang: &str,
    words: &[crate::voices::ref_pick::Word],
    pace: f64,
    pauses: &mut crate::text::markup::WrittenPause,
    quiet: &[(f64, f64)],
) -> Vec<f64> {
    use crate::text::markup::{pieces, Piece, ELLIPSIS_PAUSE_MS};
    let mut after = vec![0.0f64; words.len()];
    if words.is_empty() || (pauses.inserted_s == 0.0 && !text.contains("...") && !text.contains('…')) {
        return after;
    }
    let mut expected = Vec::new();
    let mut marks = Vec::new();
    for piece in pieces(text) {
        match piece {
            Piece::Say(s) => {
                let visible = crate::text::markup::visible(&s);
                for (i, part) in visible.replace('…', "...").split("...").enumerate() {
                    if i > 0 {
                        marks.push((expected.len(), None));
                    }
                    expected.extend(normalize_in(part, lang));
                }
            }
            Piece::Pause(ms) => marks.push((expected.len(), Some(ms as f64 / 1000.0 / pace))),
            Piece::Rate(_) => {}
        }
    }
    let mut heard = Vec::new();
    let mut owner = Vec::new();
    for (i, word) in words.iter().enumerate() {
        heard.extend(normalize_in(&word.word, lang));
        owner.resize(heard.len(), i);
    }
    let mut aligned = Vec::new();
    let mut j = 0;
    for op in word_diff(&expected, &heard) {
        if op.expected.is_some() {
            aligned.push((op.op == "same").then(|| owner[j]));
        }
        j += usize::from(op.heard.is_some());
    }
    let mut room = vec![0.0f64; words.len()];
    for &(a, z) in quiet {
        let i = words.partition_point(|w| w.start <= (a + z) / 2.0);
        if i > 0 && i < words.len() {
            room[i - 1] = room[i - 1].max(z - a);
        }
    }
    let mut remaining = pauses.inserted_inner_s;
    for (boundary, inserted) in marks {
        let Some(i) = boundary.checked_sub(1).and_then(|k| aligned[k]) else { continue };
        let allowance = match inserted {
            None => ELLIPSIS_PAUSE_MS as f64 / 1000.0 / pace,
            Some(s) if boundary == expected.len() && i + 1 == words.len() => s.min(pauses.trailing_s),
            Some(s) if boundary < expected.len() && i + 1 < words.len() => {
                // A repair records only a total. A missing gap must not consume another boundary's share.
                let kept = s.min(remaining).min(room[i]);
                remaining -= kept;
                room[i] -= kept;
                kept
            }
            Some(_) => 0.0,
        };
        after[i] = after[i].max(allowance);
    }
    pauses.inserted_inner_s -= remaining;
    pauses.inserted_s -= remaining;
    after
}

/// Сколько бы ни было слов, больше половины с лишним ошибок — уже не та фраза.
const MAX_THRESHOLD: f64 = 0.6;

/// Порог WER по строгости (`strict`, `normal`, `lenient`): в коротком блоке допускается слово-другое.
/// Музыка или шум вместо речи (open-tts-eval): в громкой части клипа (кадры VAD не тише −30 дБ от пика) речь по
/// Silero VAD — меньше половины. Меньше трети секунды громкого звука — судить не по чему.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SpeechEvidence {
    Speech,
    Noise,
    Inconclusive,
}

pub(crate) fn speech_evidence(samples: &[f32], probs: &[f32], frame: usize) -> SpeechEvidence {
    if frame == 0 || samples.is_empty() || probs.len() != samples.len().div_ceil(frame)
        || probs.iter().any(|p| !(0.0..=1.0).contains(p))
        || samples.iter().any(|x| !x.is_finite()) || !samples.iter().any(|x| *x != 0.0)
    {
        return SpeechEvidence::Inconclusive;
    }
    classify_speech(samples, probs, frame)
}

pub fn non_speech(samples: &[f32], probs: &[f32], frame: usize) -> bool {
    classify_speech(samples, probs, frame) == SpeechEvidence::Noise
}

fn classify_speech(samples: &[f32], probs: &[f32], frame: usize) -> SpeechEvidence {
    let rms: Vec<f32> = samples.chunks(frame).map(|c| (c.iter().map(|v| v * v).sum::<f32>() / c.len().max(1) as f32).sqrt()).collect();
    let peak = rms.iter().cloned().fold(0.0f32, f32::max);
    let loud: Vec<usize> = (0..rms.len().min(probs.len())).filter(|&i| rms[i] >= peak * 0.0316).collect();
    if loud.len() < 10 {
        return SpeechEvidence::Inconclusive;
    }
    let speech = loud.iter().filter(|&&i| probs[i] >= 0.5).count();
    if (speech as f64) < loud.len() as f64 * 0.5 { SpeechEvidence::Noise } else { SpeechEvidence::Speech }
}

pub fn threshold(words: usize, strictness: &str) -> f64 {
    let (base, slack): (f64, f64) = match strictness {
        "strict" => (0.10, 1.0),
        "lenient" => (0.35, 3.0),
        _ => (0.20, 2.0),
    };
    base.max(slack / words.max(1) as f64).min(MAX_THRESHOLD)
}

/// The text that should be said and the text heard, numbers written alike on both sides: Russian in words as the
/// voicing says them, a language `itn` reads in digits, any other as it is.
pub fn said_alike(expected: &str, heard: &str, lang: &str) -> Result<(String, String), String> {
    if lang == "ru" {
        Ok((crate::text::normalize_ru::normalize(expected).text, crate::text::normalize_ru::normalize(heard).text))
    } else if crate::text::itn::knows(lang) {
        Ok((crate::text::itn::digits(expected, lang)?, crate::text::itn::digits(heard, lang)?))
    } else {
        Ok((expected.to_string(), heard.to_string()))
    }
}

pub fn check(expected: &str, heard: &str, strictness: &str, lang: &str) -> Check {
    let e = normalize_in(expected, lang);
    let h = normalize_in(heard, lang);
    let off: Vec<WordOp> = word_diff(&e, &h).into_iter().filter(|o| o.op != "same").collect();
    let (inserted, deleted, substituted) = word_ops(&e, &h);
    let wer = if e.is_empty() { if h.is_empty() { 0.0 } else { 1.0 } } else { (inserted + deleted + substituted) as f64 / e.len() as f64 };
    Check { text_checked: true, wer, words: e.len(), inserted, deleted, substituted, heard: heard.to_string(), passed: wer <= threshold(e.len(), strictness), similarity: None, similar: None, issues: Vec::new(), timed: Vec::new(), off, ..Default::default() }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_verdict_is_built_from_the_words_that_are_said_not_from_the_notes_beside_them() {
        let written = "[speaking very slowly, softly, with heartfelt gratitude, with standard Russian pronunciation] Он поблагодарил Обезьянку. [pause 3s] [09. 12. 2026 20:11] [speaking very slowly, softly, warmly and thoughtfully, with standard Russian pronunciation] В жизни нам предстоит пройти много дорог.";
        let said = "Он поблагодарил Обезьянку. В жизни нам предстоит пройти много дорог.";
        let from_written = check(written, said, "normal", "ru");
        assert!(!from_written.passed && from_written.deleted >= 20, "the written form counts the notes as words: {from_written:?}");
        let opts = crate::text::prep::Opts { lang: "ru", voice: None, engine: "higgs", entries: &[], normalize: true, normalize_off: &[] };
        let spoken = crate::text::prep::prepare(written, &opts).finish(crate::text::adapter::Adapter::Higgs).engine_text;
        assert!(!spoken.contains("speaking"), "even a long direction is not spoken: {spoken}");
        let from_spoken = check(&spoken, said, "normal", "ru");
        assert!(from_spoken.passed && from_spoken.deleted == 0 && from_spoken.wer == 0.0, "the engine says {spoken:?}: {from_spoken:?}");
    }

    #[test]
    fn an_ellipsis_only_relaxes_its_own_word_and_gap() {
        let words = [("ну", 0.0, 1.4), ("да", 3.4, 3.7), ("нет", 3.7, 4.0)]
            .map(|(word, start, end)| crate::voices::ref_pick::Word { word: word.into(), start, end });
        let issues = |text: &str| {
            let mut pauses = crate::text::markup::written_pause(text);
            let after = pauses_after(text, "ru", &words, 1.0, &mut pauses, &[(1.4, 3.4)]);
            timing_at(&words, 4.0, |i| after[i])
        };
        assert!(issues("Ну… да нет.").is_empty());
        assert!(issues("Ну... да нет.").is_empty());
        assert_eq!(issues("…Ну да нет."), ["stretched", "gap"]);
        assert_eq!(issues("Ну да... нет."), ["stretched", "gap"]);
        assert_eq!(issues("Ну да нет [pause 4s]"), ["stretched", "gap"]);
        assert_eq!(issues("Ну да [pause 4s] нет"), ["stretched", "gap"]);
    }

    #[test]
    fn a_repaired_pause_budget_is_spent_at_the_surviving_boundary() {
        let words = [("one", 0.0, 0.3), ("two", 0.3, 2.6), ("three", 2.6, 3.0)]
            .map(|(word, start, end)| crate::voices::ref_pick::Word { word: word.into(), start, end });
        let text = "missing one [pause 3s] two [pause 3s] three";
        let mut pauses = crate::text::markup::WrittenPause { inserted_inner_s: 2.0, inserted_s: 2.0, ..Default::default() };
        let after = pauses_after(text, "en", &words, 1.5, &mut pauses, &[(0.6, 2.6)]);
        assert_eq!(after, [0.0, 2.0, 0.0]);
        assert!(timing_at(&words, 3.0, |i| after[i]).is_empty());
        let removed = pauses_after(text, "en", &words, 1.5, &mut Default::default(), &[(0.6, 2.6)]);
        assert_eq!(timing_at(&words, 3.0, |i| removed[i]), ["stretched"]);
    }

    #[test]
    fn a_pause_written_between_phrases_is_no_stretched_word() {
        let word = |w: &str, a: f64, z: f64| crate::voices::ref_pick::Word { word: w.to_string(), start: a, end: z };
        // recognition heard the 3 s pause after «конца.» as the tail of that word
        let words = vec![word("Он", 0.0, 0.3), word("конца", 0.5, 3.8), word("В", 3.8, 4.1)];
        assert!(!timing_issues(&words, 4.1, 3.0).contains(&"stretched".to_string()), "the written pause explains the length");
        assert!(timing_issues(&words, 4.1, 0.0).contains(&"stretched".to_string()), "without the pause the word is stretched");
    }

    #[test]
    fn the_stress_mark_an_engine_adds_is_not_a_word_separator() {
        assert_eq!(normalize("Это з\u{301}амок."), vec!["это".to_string(), "замок".to_string()]);
        let c = check("Это з\u{301}амок.", "Это замок.", "normal", "ru");
        assert_eq!((c.wer, c.passed), (0.0, true), "{:?}", c.off);
    }

    #[test]
    fn quotation_delimiters_are_not_words_to_hear() {
        assert_eq!(normalize("‘Good morning.’"), vec!["good".to_string(), "morning".to_string()]);
        let c = check("‘Good morning.’", "Good morning.", "normal", "en");
        assert_eq!((c.wer, c.passed), (0.0, true), "{:?}", c.off);
        // an apostrophe inside a word is part of it
        assert_eq!(normalize("Don't stop."), vec!["don't".to_string(), "stop".to_string()]);
        // a typographic apostrophe is the same mark on both sides of the comparison
        assert_eq!(normalize("We\u{2019}re ready."), vec!["we're".to_string(), "ready".to_string()]);
        let c = check("We’re ready.", "We're ready.", "normal", "en");
        assert_eq!((c.wer, c.passed), (0.0, true), "{:?}", c.off);
    }

    #[test]
    fn numbers_match_however_recognition_writes_them() {
        let said = crate::text::itn::digits("Deal. Let's meet at the entrance on October 18 at 10:30.", "en").unwrap();
        for heard in ["Deal. Let's meet at the entrance on october eighteenth, at ten thirty.", "Deal. Let's meet at the entrance on October 18th at 1030."] {
            let c = check(&said, &crate::text::itn::digits(heard, "en").unwrap(), "normal", "en");
            assert_eq!(c.wer, 0.0, "{heard} -> {:?}", c.off);
        }
        assert_eq!(normalize("le 1er mai à 10 h 30"), ["le", "1", "mai", "à", "10", "h", "30"]);
    }

    #[test]
    fn chinese_is_compared_character_by_character() {
        let c = check("床前明月光，疑是地上霜。", "床 前 明 月 光, 仪 式 地 上 霜", "normal", "zh");
        assert_eq!((c.words, c.substituted, c.inserted, c.deleted), (10, 2, 0, 0));
        assert!((c.wer - 0.2).abs() < 1e-9);
        assert_eq!(normalize("Qwen3 说：你好"), ["qwen3", "说", "你", "好"]);
    }

    #[test]
    fn a_number_in_digits_is_not_a_stretched_word() {
        let w = |word: &str, start: f64, end: f64| crate::voices::ref_pick::Word { word: word.into(), start, end };
        assert!(timing_issues(&[w("встреча", 0.0, 0.6), w("18.30.", 1.84, 3.12)], 3.12, 0.0).is_empty());
        assert_eq!(timing_issues(&[w("встреча", 0.0, 0.6), w("да", 1.0, 3.0)], 3.0, 0.0), vec!["stretched".to_string()]);
    }

    #[test]
    fn every_defect_has_a_name_in_every_catalogue() {
        let root = std::path::Path::new(speech_i18n::CATALOGUES);
        for lang in crate::i18n::LANGUAGES {
            let ftl = std::fs::read_to_string(root.join(lang).join("server.ftl")).unwrap();
            for code in ISSUES {
                assert!(ftl.lines().any(|l| l.starts_with(&format!("qc-issue-{code} ="))), "{lang}: qc-issue-{code}");
            }
        }
        for flag in ["runaway", "cutoff", "silence", "hum", "click", "clipping", "whistle"] {
            assert!(crate::audio::flags::role(flag) != crate::audio::flags::Role::Defect || ISSUES.contains(&flag), "{flag}");
        }
    }

    #[test]
    fn a_tail_a_stretched_word_and_a_gap_are_named() {
        let w = |word: &str, start: f64, end: f64| crate::voices::ref_pick::Word { word: word.into(), start, end };
        assert!(timing_issues(&[w("да", 0.0, 0.3), w("нет", 0.4, 0.8)], 1.0, 0.0).is_empty());
        assert_eq!(timing_issues(&[w("да", 0.0, 0.3)], 2.0, 0.0), vec!["tail"]);
        assert_eq!(timing_issues(&[w("да", 0.0, 1.5)], 1.6, 0.0), vec!["stretched"]);
        assert_eq!(timing_issues(&[w("да", 0.0, 0.3), w("нет", 2.2, 2.5)], 2.6, 0.0), vec!["gap"]);
        assert!(timing_issues(&[w("да", 0.0, 0.3), w("нет", 2.2, 2.5)], 2.6, 1.0).is_empty(), "a written pause is no gap");
        let words = |t: &str| normalize(t);
        assert!(repeated(&words("Он пришёл домой и лёг спать."), &words("Он пришёл домой домой и лёг спать пришёл домой пришёл домой.")));
        assert!(!repeated(&words("Он пришёл домой и лёг спать."), &words("Он пришёл домой и лёг спать.")));
        assert!(!repeated(&words("Ну и ну, ну и ну!"), &words("Ну и ну ну и ну")), "a repeat the text has is no defect");
    }

    fn w(s: &str) -> Vec<String> {
        normalize(s)
    }

    #[test]
    fn the_same_words_pass_whatever_the_case_punctuation_and_yo() {
        let c = check("Ёлка, ЗЕЛЁНАЯ! <|emotion:awe|> [pause 300ms] стоит.", "елка зеленая стоит", "normal", "ru");
        assert_eq!((c.wer, c.passed), (0.0, true));
        let loud = vec![0.3f32; 512 * 20];
        assert!(non_speech(&loud, &[0.1; 20], 512), "loud and not speech");
        assert!(!non_speech(&loud, &[0.9; 20], 512));
        assert!(!non_speech(&loud[..512 * 5], &[0.1; 5], 512), "too short to judge");
    }

    #[test]
    fn markup_is_not_counted_as_words_in_recognition_checks() {
        let text = "М+ама [rate:0,8] **мыла** sil<[200]> [[раму]] <|emotion:awe|> [pause 300ms]";
        let checked = check(text, "Мама мыла раму", "strict", "ru");
        assert_eq!(normalize(text), ["мама", "мыла", "раму"]);
        assert!(checked.passed);
        assert_eq!((checked.wer, checked.inserted, checked.deleted, checked.substituted), (0.0, 0, 0, 0));
    }

    #[test]
    fn only_the_engine_stress_mark_leaves_the_words() {
        // the stress the engine was given (U+0301 after the vowel) is not heard by recognition
        assert_eq!(normalize("за\u{301}мок"), ["замок"]);
        // other diacritics written apart are letters of their word: dropping them would lose the difference between words
        assert_eq!(normalize("tie\u{0302}ng"), ["tie\u{0302}ng"]);
        assert_eq!(normalize("e\u{0300}"), ["e\u{0300}"]);
    }

    #[test]
    fn a_lexical_acute_is_not_the_engine_stress_mark() {
        // Vietnamese bán written decomposed: the acute is the tone of the word, not the studio's Russian stress annotation
        assert_eq!(normalize_in("ba\u{301}n", "vi"), ["ba\u{301}n"]);
        assert_eq!(check("ba\u{301}n", "ban", "normal", "vi").wer, 1.0, "different words are a difference");
        // the same mark on Russian text is the stress the engine was given, and recognition does not hear it
        assert_eq!(normalize_in("за\u{301}мок", "ru"), ["замок"]);
        assert_eq!(check("за\u{301}мок", "замок", "normal", "ru").wer, 0.0);
    }

    #[test]
    fn insertions_deletions_and_substitutions_are_counted_apart() {
        assert_eq!(word_ops(&w("раз два три четыре"), &w("раз два пять четыре шесть")), (1, 0, 1));
        assert_eq!(word_ops(&w("раз два три"), &w("раз три")), (0, 1, 0));
    }

    #[test]
    fn a_short_block_allows_a_word_and_a_long_one_a_share() {
        assert!(check("Да, конечно.", "да конечно нет", "normal", "ru").passed, "one extra word in two is within slack");
        let long = "раз два три четыре пять шесть семь восемь девять десять";
        assert!(!check(long, "раз два три четыре пять", "normal", "ru").passed);
        assert!(check(long, "раз два три четыре пять шесть семь восемь девять", "normal", "ru").passed);
        assert!(!check(long, "раз два три четыре пять шесть семь восемь", "strict", "ru").passed);
    }

    #[test]
    fn nothing_heard_from_a_text_fails() {
        let c = check("Привет всем.", "", "lenient", "ru");
        assert!(!c.passed && c.deleted == 2);
    }

    #[test]
    fn a_pause_the_text_asks_for_is_no_tail_and_no_stretch() {
        let w = |word: &str, start: f64, end: f64| crate::voices::ref_pick::Word { word: word.into(), start, end };
        // «Ну...»: движок протянул слог до 1.4 с; пауза 0.8 с заказана многоточием
        assert!(timing_issues(&[w("ну", 0.0, 1.4)], 1.4, 0.8).is_empty(), "выразительная фраза с многоточием — не дефект");
        // а настоящее затягивание остаётся
        assert_eq!(timing_issues(&[w("да", 0.0, 3.0)], 3.0, 0.8), ["stretched"]);
        // хвост считается по концу звука: тишина после слова звуком не является
        assert!(timing_issues(&[w("да", 0.0, 0.8)], 0.8, 0.0).is_empty(), "тишина в файле — не хвост");
    }
}
