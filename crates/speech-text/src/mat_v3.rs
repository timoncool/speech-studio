//! matreek/mat-tts-v3 (221edba): текстовый вход, без запуска синтеза.
//! Вместо RUNorm 2 используется normalize_ru: падежи, римские числа, единицы и
//! сокращения зависят от правил Dub, а не от контекстной модели RUNorm.
//! RUAccent проекта не подменяется FastRUAccent или его классификатором ё.

mod phonemes;

use std::sync::LazyLock;
use regex::Regex;
use crate::{markup, normalize_ru, ruaccent, stress};

pub const WB_ID: u8 = 4;
pub const CLS_ID: u8 = 60;
pub const SEP_ID: u8 = 61;
const MAX_PREV: usize = 160;
const MAX_CUR: usize = 320;
const PUNCT: &str = ",.!?—…:";

static TOKEN: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"[а-яА-ЯёЁ+]+(?:-[а-яА-ЯёЁ+]+)*|[,.!?—…:]").expect("Mat-TTS tokens")
});

#[derive(Debug, Default)]
pub struct Aligned {
    pub stressed_text: String,
    pub normalized_text: String,
    pub words: Vec<String>,
    /// Полуинтервалы символов в normalized_text без знаков ударения.
    pub word_char_spans: Vec<(usize, usize)>,
    pub phoneme_ids: Vec<u8>,
    pub word_ph_spans: Vec<(usize, usize)>,
    pub wb_positions: Vec<usize>,
}

/// Только G2P: ударения на входе уже расставлены.
pub fn phonemize_stressed(text: &str) -> Result<Aligned, String> {
    let mut line = Aligned {
        stressed_text: text.into(),
        normalized_text: text.replace('+', ""),
        ..Aligned::default()
    };
    let append = |line: &mut Aligned, word: phonemes::Word| {
        if !line.phoneme_ids.is_empty() {
            line.phoneme_ids.push(WB_ID);
        }
        let start = line.phoneme_ids.len();
        line.phoneme_ids.extend(word.ids);
        line.word_ph_spans.push((start, line.phoneme_ids.len()));
    };
    let mut tokens = TOKEN.find_iter(text).peekable();
    let mut byte = 0;
    let mut offset = 0;
    let mut previous: Option<phonemes::Word> = None;
    while let Some(token) = tokens.next() {
        let gap = &text[byte..token.start()];
        if !gap.trim().is_empty() {
            return Err(format!("Mat-TTS: не нормализовано: {gap}"));
        }
        offset += gap.chars().count();
        let raw = token.as_str();
        byte = token.end();
        if let Some(pos) = PUNCT.chars().position(|c| raw.starts_with(c)) {
            if let Some(prev) = previous.take() {
                append(&mut line, prev);
                if raw == "—" {
                    line.phoneme_ids.push(WB_ID);
                }
            }
            line.phoneme_ids.push(5 + pos as u8);
            offset += 1;
            continue;
        }
        let followed = tokens.peek().is_some_and(|t| !PUNCT.contains(t.as_str()));
        let mut word = phonemes::Word::parse(raw, followed)?;
        if let Some(mut prev) = previous.take() {
            prev.connect(&mut word);
            append(&mut line, prev);
        }
        let clean = raw.replace('+', "");
        let end = offset + clean.chars().count();
        line.words.push(clean);
        line.word_char_spans.push((offset, end));
        offset = end;
        previous = Some(word);
    }
    if let Some(prev) = previous {
        append(&mut line, prev);
    }
    if !text[byte..].trim().is_empty() || line.words.is_empty() {
        return Err(format!("Mat-TTS: нет слов или неподдерживаемый текст: {text}"));
    }
    line.wb_positions = line.word_ph_spans.iter().map(|&(_, end)| end)
        .filter(|&end| end < line.phoneme_ids.len()).collect();
    Ok(line)
}

#[derive(Debug)]
pub struct Dialog {
    pub token_ids: Vec<u8>,
    pub segment_ids: Vec<u8>,
    pub cur_start: usize,
    pub cur_end: usize,
    pub cur_words: Vec<String>,
    pub cur_word_spans_in_seq: Vec<(usize, usize)>,
    pub cur_word_char_spans: Vec<(usize, usize)>,
    pub prev_text_norm: String,
    pub cur_text_norm: String,
}

#[derive(Debug)]
pub enum Part {
    Say(Aligned),
    Pause(u32),
    Rate(f64),
}

#[derive(Debug)]
pub struct Turn {
    pub original: String,
    scene: String,
    parts: Vec<Part>,
}

impl Turn {
    pub fn parts(&self) -> &[Part] {
        &self.parts
    }

    /// Для уже подготовленного текста с +: не вызывает нормализатор и RUAccent.
    pub fn from_stressed(original: &str, stressed: &str, lang: &str, scene: &str) -> Result<Option<Self>, String> {
        if !stress::is_russian(original, lang) {
            return Ok(None);
        }
        let mut parts = Vec::new();
        for piece in markup::pieces(stressed) {
            parts.push(match piece {
                markup::Piece::Say(s) => Part::Say(phonemize_stressed(&s)?),
                markup::Piece::Pause(ms) => Part::Pause(ms),
                markup::Piece::Rate(rate) => Part::Rate(rate),
            });
        }
        if !parts.iter().any(|p| matches!(p, Part::Say(_))) {
            return Err("Mat-TTS: пустая реплика".into());
        }
        Ok(Some(Self { original: original.into(), scene: scene.into(), parts }))
    }

    /// Один вход на речевой кусок, паузы и темп применяются снаружи.
    pub fn encode_dialog(&self, part: usize, previous: Option<&Turn>) -> Result<Dialog, String> {
        let Some(Part::Say(cur)) = self.parts.get(part) else {
            return Err(format!("Mat-TTS: нет речи в позиции {part}"));
        };
        let mut token_ids = vec![CLS_ID];
        let mut prev_text_norm = String::new();
        if let Some(prev) = previous.filter(|p| !self.scene.trim().is_empty() && self.scene == p.scene) {
            for piece in &prev.parts {
                if let Part::Say(line) = piece {
                    if !prev_text_norm.is_empty() {
                        prev_text_norm.push(' ');
                        token_ids.push(WB_ID);
                    }
                    prev_text_norm.push_str(&line.normalized_text);
                    token_ids.extend(&line.phoneme_ids);
                }
            }
            if token_ids.len() > MAX_PREV + 1 {
                token_ids.drain(1..token_ids.len() - MAX_PREV);
            }
            token_ids.push(SEP_ID);
        }
        let cur_start = token_ids.len();
        let len = cur.phoneme_ids.len().min(MAX_CUR);
        token_ids.extend(&cur.phoneme_ids[..len]);
        let cur_end = token_ids.len();
        token_ids.push(SEP_ID);
        let mut segment_ids = vec![1; token_ids.len()];
        if cur_start > 1 {
            segment_ids[..cur_start].fill(0);
        }
        let count = cur.word_ph_spans.partition_point(|&(start, _)| start < len);
        Ok(Dialog {
            token_ids, segment_ids, cur_start, cur_end, prev_text_norm,
            cur_text_norm: cur.normalized_text.clone(),
            cur_words: cur.words[..count].to_vec(),
            cur_word_char_spans: cur.word_char_spans[..count].to_vec(),
            cur_word_spans_in_seq: cur.word_ph_spans[..count].iter()
                .map(|&(start, end)| (cur_start + start, cur_start + end.min(len))).collect(),
        })
    }
}

static MIXED: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[A-Za-zа-яА-ЯёЁ]+").expect("mixed word"));
static LATIN: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[A-Za-z]+(?:-[A-Za-z]+)*").expect("Latin word"));
static DOTS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\.{2,}").expect("ellipsis"));
static DASH: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\s*(?:--|—|–|\s-\s)\s*").expect("dash"));
static ABBR: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)\b(?:и\s+т\.\s*[дп]\.|т\.\s*[ек]\.|и\s+(?:др|пр)\.|mp3\b)").expect("abbreviation")
});

fn repair(text: &str) -> String {
    let mixed = MIXED.replace_all(text, |caps: &regex::Captures| {
        let word = &caps[0];
        if word.is_ascii() {
            return word.to_owned();
        }
        word.chars().map(|ch| {
            "ABCEHKMOPTXYaceopxy".chars().zip("АВСЕНКМОРТХУасеорху".chars())
                .find(|&(latin, _)| latin == ch).map_or(ch, |(_, cyr)| cyr)
        }).collect()
    });
    LATIN.replace_all(&mixed, |caps: &regex::Captures| {
        let m = caps.get(0).expect("word");
        let tail = &mixed[m.end()..];
        if m.len() == 1 && tail.starts_with(char::is_whitespace)
            && tail.trim_start().starts_with(|c| matches!(c, 'А'..='Я' | 'а'..='я' | 'ё' | 'Ё'))
        {
            if let Some((_, cyr)) = "ABCKOYabckoy".chars().zip("АВСКОУавскоу".chars())
                .find(|&(latin, _)| m.as_str().starts_with(latin))
            {
                return cyr.to_string();
            }
        }
        m.as_str().to_owned()
    }).into_owned()
}

fn latin(word: &str) -> String {
    let mut lower = word.to_ascii_lowercase().replace('-', "");
    match lower.as_str() {
        "tts" => "тэтээс",
        "asr" => "аэсэр",
        "ai" => "эйай",
        "ml" => "эмэль",
        "gpu" => "джипию",
        "cpu" => "сипию",
        "ram" => "рам",
        "vram" => "вирам",
        "api" => "эйпиай",
        "sdk" => "эсдэка",
        "cli" => "сиэлай",
        "ui" => "юай",
        "ux" => "юикс",
        "usb" => "юэсби",
        "ok" => "окей",
        "okay" => "окей",
        "python" => "пайтон",
        "pytorch" => "пайторч",
        "torch" => "торч",
        "cuda" => "куда",
        "onnx" => "онникс",
        "vocos" => "вокос",
        "google" => "гугл",
        "youtube" => "ютуб",
        "windows" => "виндоус",
        "linux" => "линукс",
        "macos" => "макос",
        "iphone" => "айфон",
        "ipad" => "айпад",
        "telegram" => "телеграм",
        "github" => "гитхаб",
        "huggingface" => "хаггингфейс",
        "colab" => "колаб",
        "wifi" => "вайфай",
        "bluetooth" => "блютуз",
        "gpt" => "джипити",
        "llm" => "элэлэм",
        "cfm" => "сиэфэм",
        "ncm" => "энсиэм",
        "vq" => "викью",
        "wav" => "вав",
        "mp3" => "эмпи три",
        "khz" => "килогерц",
        "hz" => "герц",
        "gb" => "гигабайт",
        "mb" => "мегабайт",
        "fps" => "эфпиэс",
        "rtf" => "эртээф",
        "wer" => "вэр",
        "cer" => "сэр",
        "mos" => "мос",
        "rtx" => "эртэикс",
        "nvidia" => "энвидиа",
        _ => {
            for (from, to) in [
                ("shch", "щ"), ("sch", "щ"), ("sh", "ш"), ("ch", "ч"), ("zh", "ж"),
                ("kh", "х"), ("ts", "ц"), ("th", "з"), ("ph", "ф"), ("ck", "к"),
                ("qu", "кв"), ("ee", "и"), ("oo", "у"), ("ya", "я"), ("yu", "ю"),
                ("yo", "ё"), ("ye", "е"),
            ] {
                lower = lower.replace(from, to);
            }
            let mut out = String::new();
            for ch in lower.chars() {
                match ch {
                    'j' => out.push_str("дж"),
                    'x' => out.push_str("кс"),
                    'a'..='z' => out.push("абкдефгхийклмнопкрстуввхиз".chars()
                        .nth(ch as usize - 'a' as usize).expect("Latin alphabet")),
                    _ => out.push(ch),
                }
            }
            return out;
        }
    }.to_owned()
}

fn normalize_phrase(text: &str) -> Result<String, String> {
    let text = repair(text);
    let text = markup::RU_ACUTE.replace_all(&text, "+$1");
    let text = ABBR.replace_all(&text, |caps: &regex::Captures| {
        match caps[0].to_lowercase().split_whitespace().collect::<String>().as_str() {
            "ит.д." => "и так далее",
            "ит.п." => "и тому подобное",
            "т.е." => "то есть",
            "т.к." => "так как",
            "идр." => "и другие",
            "ипр." => "и прочее",
            "mp3" => "эмпи три",
            _ => unreachable!(),
        }
    });
    let text = normalize_ru::normalize_with(&text, &[]).text;
    let text = LATIN.replace_all(&text, |caps: &regex::Captures| latin(&caps[0]));
    let text = DOTS.replace_all(&text, "…");
    let text = DASH.replace_all(&text, " — ");
    let mut out = String::new();
    let mut space = false;
    for ch in text.chars() {
        let ch = match ch {
            '"' | '«' | '»' | '„' | '“' | '”' | '\'' | '´' | '‘' | '’' | '\u{60}' |
            '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{feff}' | '\u{ad}' => continue,
            '(' | ')' | '{' | '}' | ';' => ',',
            c if c.is_whitespace() => {
                space = true;
                continue;
            }
            'а'..='я' | 'А'..='Я' | 'ё' | 'Ё' | '+' | '-' => ch,
            c if PUNCT.contains(c) => c,
            _ => return Err(format!("Mat-TTS: не нормализован символ {ch}")),
        };
        if PUNCT.contains(ch) && ch != '—' {
            if out.ends_with(ch) {
                continue;
            }
        } else if space && !out.is_empty() {
            out.push(' ');
        }
        space = false;
        out.push(ch);
    }
    Ok(out)
}

/// Только для исходного блока. Для подготовленного текста используйте Turn::from_stressed.
pub fn prepare(
    text: &str,
    lang: &str,
    scene: &str,
    stresser: &ruaccent::Stresser,
) -> Result<Option<Turn>, String> {
    prepare_with(text, lang, scene, |input| stresser.annotate(input))
}

pub fn prepare_with(
    text: &str,
    lang: &str,
    scene: &str,
    annotate: impl FnOnce(&str) -> Result<stress::Stressed, String>,
) -> Result<Option<Turn>, String> {
    if !stress::is_russian(text, lang) {
        return Ok(None);
    }
    let mut normalized = Vec::new();
    let mut cursor = 0;
    for pause in markup::PAUSE.find_iter(text) {
        normalized.push(normalize_phrase(&text[cursor..pause.start()])?);
        normalized.push(pause.as_str().to_owned());
        cursor = pause.end();
    }
    normalized.push(normalize_phrase(&text[cursor..])?);
    let joined = normalized.join(" ");
    let stressed = annotate(&joined)?;
    Turn::from_stressed(text, &stressed.text, lang, scene)
}

#[cfg(test)]
mod mat3_text {
    use super::*;

    #[test]
    fn ru2a_mat_uses_one_annotation_without_local_word_overrides() {
        let raw = "синтез дом елка замо́к";
        let prepared = "синт+ез д+ом ёлка зам+ок";
        let turn = prepare_with(raw, "ru", "1", |input| {
            assert_eq!(input, "синтез дом елка зам+ок");
            Ok(stress::Stressed { text: prepared.into(), words: Vec::new() })
        }).unwrap().unwrap();
        let reused = Turn::from_stressed(raw, prepared, "ru", "1").unwrap().unwrap();
        let [Part::Say(line)] = turn.parts() else { panic!("expected one phrase") };
        assert_eq!(line.stressed_text, prepared);
        assert_eq!(turn.encode_dialog(0, None).unwrap().token_ids, reused.encode_dialog(0, None).unwrap().token_ids);
        assert_eq!(phonemize_stressed("ёлка").unwrap().phoneme_ids, phonemize_stressed("+ёлка").unwrap().phoneme_ids);
    }

    #[test]
    fn ru2a_mat_normalizes_the_acute_before_phonemization() {
        let acute = "замо\u{301}к";
        assert!(phonemize_stressed(acute).is_err());
        let normalized = phonemize_stressed(&normalize_phrase(acute).unwrap()).unwrap();
        let marked = phonemize_stressed("зам+ок").unwrap();
        assert_eq!(normalized.phoneme_ids, marked.phoneme_ids);
        assert_ne!(marked.phoneme_ids, phonemize_stressed("з+амок").unwrap().phoneme_ids);
    }

    #[test]
    fn numbers_dates_abbreviations_and_manual_accents() {
        let text = normalize_phrase("За 42 дня, т.е. 12.03.2025, з+амок и замо́к.").unwrap();
        assert!(text.contains("сорок два дня, то есть"), "{text}");
        assert!(text.contains("марта") && text.contains("тысяч"), "{text}");
        assert!(text.ends_with("з+амок и зам+ок."), "{text}");
        assert_eq!(normalize_phrase("C Hашим GPU и т. д.").unwrap(), "С Нашим джипию и так далее");
    }

    #[test]
    fn reference_assimilation_and_hyphen() {
        let line = phonemize_stressed("в д+ом — в п+арк…").unwrap();
        assert_eq!(line.phoneme_ids, [31, 4, 27, 13, 35, 4, 9, 4, 30, 4, 24, 12, 38, 28, 10]);
        assert_eq!(line.word_ph_spans, [(0, 1), (2, 5), (8, 9), (10, 14)]);
        assert_eq!(line.wb_positions, [1, 5, 9, 14]);
        let line = phonemize_stressed("кто-то ёлка").unwrap();
        assert_eq!(line.words, ["кто-то", "ёлка"]);
        assert_eq!(line.word_char_spans, [(0, 6), (7, 11)]);
        assert_eq!(line.phoneme_ids, [28, 26, 19, 26, 19, 4, 59, 13, 37, 28, 19]);
    }

    #[test]
    fn scene_context_reuses_stress_and_preserves_pauses() {
        let raw = "Дом [pause 0.25s] замо́к!";
        let cur = prepare_with(raw, "auto", "1", |marked| {
            assert_eq!(marked, "Дом [pause 0.25s] зам+ок!");
            Ok(stress::Stressed { text: marked.replace("Дом", "Д+ом"), words: vec![] })
        }).unwrap().unwrap();
        assert_eq!(cur.original, raw);
        assert!(matches!(cur.parts(), [Part::Say(_), Part::Pause(250), Part::Say(_)]));
        assert!(cur.encode_dialog(1, None).is_err());
        let prev = Turn::from_stressed("Да", "Д+а", "ru", "1").unwrap().unwrap();
        let pair = cur.encode_dialog(2, Some(&prev)).unwrap();
        assert_eq!(pair.token_ids, [60, 27, 12, 61, 33, 18, 35, 13, 28, 7, 61]);
        assert_eq!(pair.segment_ids, [0, 0, 0, 0, 1, 1, 1, 1, 1, 1, 1]);
        assert_eq!(pair.cur_word_spans_in_seq, [(4, 9)]);
        assert_eq!(pair.cur_word_char_spans, [(0, 5)]);
        assert_eq!((pair.cur_start, pair.cur_end), (4, 10));
        assert_eq!(pair.prev_text_norm, "Да");
        let other = Turn::from_stressed("Да", "Д+а", "ru", "2").unwrap().unwrap();
        let single = cur.encode_dialog(0, Some(&other)).unwrap();
        assert_eq!(single.token_ids, [60, 27, 13, 35, 61]);
        assert_eq!(single.segment_ids, [1; 5]);
        assert!(single.prev_text_norm.is_empty());
    }

    #[test]
    fn non_russian_skips_before_annotation_and_failures_propagate() {
        for (text, lang) in [("Hello", "auto"), ("Привет", "en"), ("Bonjour", "fr")] {
            assert!(prepare_with(text, lang, "1", |_| panic!("unexpected RUAccent")).unwrap().is_none());
        }
        assert_eq!(prepare_with("замок", "ru", "", |_| Err("accent failed".into())).unwrap_err(), "accent failed");
        assert!(Turn::from_stressed("...", "[pause 1s]", "ru", "").is_err());
    }

    #[test]
    fn dialog_keeps_previous_tail_and_clips_current_spans() {
        let long = format!("{}д+ом", "м+ама ".repeat(70));
        let turn = Turn::from_stressed(&long, &long, "ru", "A").unwrap().unwrap();
        let pair = turn.encode_dialog(0, Some(&turn)).unwrap();
        assert_eq!((pair.cur_start, pair.cur_end), (162, 482));
        assert_eq!(&pair.token_ids[158..162], &[27, 13, 35, 61]);
        assert_eq!(pair.cur_words.len(), 64);
        assert_eq!(pair.cur_word_spans_in_seq.last(), Some(&(477, 481)));
        assert_eq!(pair.token_ids.len(), 483);
    }

    #[test]
    fn reference_lock_castle_and_pause_boundaries() {
        // z A m ax k , _ z a m O k !
        let line = phonemize_stressed("з+амок, зам+ок!").unwrap();
        assert_eq!(line.phoneme_ids, [33, 12, 35, 19, 28, 5, 4, 33, 18, 35, 13, 28, 7]);
        assert_eq!(line.word_ph_spans, [(0, 5), (7, 12)]);
        assert_eq!(line.word_char_spans, [(0, 5), (7, 12)]);
        assert_eq!(line.wb_positions, [5, 12]);
        assert_eq!(line.normalized_text, "замок, замок!");
    }

    #[test]
    fn invalid_inputs_are_not_silent_words() {
        for bad in ["...", "ь", "т+ст", "м+ам+а", "дом 42", "hello"] {
            assert!(phonemize_stressed(bad).is_err(), "{bad}");
        }
    }
}
