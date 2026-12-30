use crate::text::stress::is_vowel;
use regex::Regex;
use serde::{Deserialize, Serialize};
use std::sync::LazyLock;
use unicode_normalization::UnicodeNormalization;

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Selection {
    pub start: usize,
    pub end: usize,
    pub literal: String,
    pub vowel: usize,
    pub ipa: Option<String>,
}

#[derive(Serialize)]
pub(super) struct Word {
    pub start: usize,
    pub end: usize,
    pub literal: String,
    pub vowels: Vec<usize>,
    pub reason: Option<&'static str>,
}

fn parse(literal: &str, start: usize) -> Result<Vec<usize>, &'static str> {
    let mut vowels = Vec::new();
    let mut marked = false;
    let mut letters = false;
    let mut chars = literal.chars().enumerate().peekable();
    while let Some((mut index, mut c)) = chars.next() {
        if c == '-' && letters {
            letters = false;
            continue;
        }
        let plus = c == '+';
        if plus {
            (index, c) = chars.next().ok_or("invalid_stress")?;
            if !is_vowel(c) { return Err("invalid_stress"); }
        }
        if !matches!(c, 'А'..='я' | 'Ё' | 'ё') { return Err("invalid_grapheme"); }
        letters = true;
        if matches!(c, 'е' | 'Е') {
            chars.next_if(|&(_, ch)| ch == '\u{308}');
        }
        if matches!(c, 'и' | 'И') && chars.next_if(|&(_, ch)| ch == '\u{306}').is_some() {
            if plus { return Err("invalid_stress"); }
            continue;
        }
        if is_vowel(c) {
            vowels.push(start + index);
            let acute = chars.next_if(|&(_, ch)| ch == '\u{301}').is_some();
            if plus || acute {
                if marked || (plus && acute) { return Err("invalid_stress"); }
                marked = true;
            }
        }
    }
    if !letters { return Err("invalid_grapheme"); }
    if vowels.is_empty() { return Err("no_vowels"); }
    Ok(vowels)
}

pub(super) fn scan(text: &str) -> Vec<Word> {
    static RUN: LazyLock<Regex> = LazyLock::new(|| Regex::new(
        r"[\w+\p{gcb=Extend}\p{gcb=SpacingMark}\p{gcb=Prepend}\p{gcb=ZWJ}-]+"
    ).expect("word runs"));
    let mut words = Vec::new();
    let (mut byte, mut scalar) = (0, 0);
    for found in RUN.find_iter(text) {
        let literal = found.as_str();
        let start = scalar + text[byte..found.start()].chars().count();
        scalar = start + literal.chars().count();
        byte = found.end();
        let (vowels, reason) = match parse(literal, start) {
            Ok(vowels) => (vowels, None),
            Err(reason) => (Vec::new(), Some(reason)),
        };
        words.push(Word { start, end: scalar, literal: literal.into(), vowels, reason });
    }
    words
}

pub(super) fn selected(words: &[Word], selection: &Selection) -> Result<usize, &'static str> {
    let index = words.iter().position(|word| word.start == selection.start && word.end == selection.end
        && word.literal == selection.literal).ok_or("invalid_occurrence")?;
    let word = &words[index];
    if let Some(reason) = word.reason { return Err(reason); }
    if selection.vowel >= word.vowels.len() { return Err("invalid_vowel"); }
    Ok(index)
}

fn unmarked(text: &str) -> String {
    text.chars().filter(|c| !matches!(c, '+' | '\u{301}')).nfc().collect()
}

pub(super) fn mapped(source: &str, prepared: &str) -> bool {
    // Equality of the entire stream preserves occurrence order even for homographs.
    unmarked(source).split_whitespace().eq(unmarked(prepared).split_whitespace())
        && scan(prepared).iter().all(|w| matches!(w.reason, None | Some("no_vowels")))
}

pub(super) fn mark(source: &str, prepared: &str, index: usize, vowel: usize) -> Result<String, &'static str> {
    if !mapped(source, prepared) { return Err("unmapped_text"); }
    let words = scan(prepared);
    let word = words.get(index).ok_or("unmapped_text")?;
    let position = *word.vowels.get(vowel).ok_or("unmapped_text")?;
    let mut result: String = prepared.chars().take(word.start).collect();
    let offset = position - word.start;
    result.push_str(&unmarked(&word.literal.chars().take(offset).collect::<String>()));
    result.push('+');
    result.push_str(&unmarked(&word.literal.chars().skip(offset).collect::<String>()));
    result.extend(prepared.chars().skip(word.end));
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scalar_occurrences_and_clusters() {
        let words = scan("🗣\r\nёлка е\u{308}лка й и\u{306} за́мок з+амок кое-как");
        assert_eq!(words[0].vowels, [3, 6]);
        assert_eq!(words[1].vowels, [8, 12]);
        assert_eq!(words[2].reason, Some("no_vowels"));
        assert_eq!(words[3].reason, Some("no_vowels"));
        assert_eq!(words[4].literal, "за́мок");
        assert_eq!(words[5].literal, "з+амок");
        assert_eq!(words[6].vowels.len(), 3);
        assert_eq!(mark("е\u{308}лка", "е\u{308}лка", 0, 0).unwrap(), "+ёлка");
        assert_eq!(mark("ёлка", "ёлка", 0, 1).unwrap(), "ёлк+а");
        assert_eq!(mark("з+амок", "з+амок", 0, 1).unwrap(), "зам+ок");
    }

    #[test]
    fn no_partial_or_malformed_words() {
        for text in ["замок\u{200d}а", "з+ам+ок", "замок+", "за́́мок", "замок\u{fe0f}", "за+мок", "aзамок"] {
            assert!(scan(text)[0].reason.is_some(), "{text}");
        }
        assert!(mark("замок замок", "дом замок", 1, 0).is_err());
    }
}
