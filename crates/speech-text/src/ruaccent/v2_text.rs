//! RUAccent v2. See LICENSE.ruaccent for the upstream rules.
use std::collections::{BTreeMap, HashMap};
use std::ops::{Deref, Range};
use std::path::Path;
use std::sync::LazyLock;

use regex::Regex;
use serde::{Deserialize, Serialize};

use super::v2_stress::Network;
use super::{Rules, SessionBuilderFn, Stressed};
use crate::stress::{is_vowel, json_gz, WordNote, MARKUP};

type Dict = HashMap<String, String>;
type Ngrams = HashMap<String, BTreeMap<String, String>>;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Tier { #[default] Small, Medium, Large }

impl Tier {
    pub fn name(self) -> &'static str {
        match self { Self::Small => "small", Self::Medium => "medium", Self::Large => "large" }
    }
    pub fn stress(self) -> &'static str {
        if self == Self::Large { "stress_big" } else { "stress_small" }
    }
}

#[derive(Default)]
pub struct Options {
    pub tier: Tier,
    pub dictionary_file: Option<std::path::PathBuf>,
    pub use_dictionary: bool,
    pub custom_dict: Dict,
    pub custom_ngrams: Ngrams,
    pub prep_shifts: bool,
}

#[derive(Deserialize)]
struct Pins {
    case_pins: HashMap<String, [String; 2]>,
    ngrams: Ngrams,
    shifts: Dict,
}

pub struct V2Rules {
    pins: Pins,
    custom: Dict,
    patch: Dict,
    dictionary: Option<Dict>,
    shifts: bool,
}

#[derive(Clone, Debug, Serialize, PartialEq)]
pub struct V2WordNote {
    /// Half-open UTF-8 byte range in the caller's string, not the normalized sentence.
    pub original_start: usize,
    pub original_end: usize,
    pub confidence: Option<f32>,
    #[serde(flatten)]
    pub note: WordNote,
}

impl Deref for V2WordNote {
    type Target = WordNote;
    fn deref(&self) -> &WordNote {
        &self.note
    }
}

pub type Analysis = Stressed<V2WordNote>;

impl Analysis {
    pub fn into_stressed(self) -> Stressed {
        Stressed { text: self.text, words: self.words.into_iter().map(|w| w.note).collect() }
    }
}

pub struct Stresser {
    rules: V2Rules,
    model: Network,
}

impl Stresser {
    pub fn load(root: &Path, options: Options, builder: &SessionBuilderFn) -> Result<Self, String> {
        let tier = options.tier;
        Ok(Self {
            rules: Rules::load_v2(root, options)?,
            model: Network::load(root, tier, builder)?,
        })
    }

    pub fn annotate(&self, text: &str) -> Result<Analysis, String> {
        self.rules.annotate(text, &self.model)
    }
}

pub(super) struct Reading {
    pub form: String,
    pub source: &'static str,
    pub confidence: Option<f32>,
    pub variants: Vec<(String, f32)>,
}

impl Reading {
    fn fixed(form: &str, source: &'static str) -> Self {
        Self {
            form: form.into(),
            source,
            confidence: matches!(source, "dictionary" | "patch" | "custom").then_some(1.0),
            variants: Vec::new(),
        }
    }
}

pub(super) trait Inference {
    fn is_target(&self, key: &str) -> bool;
    fn one_pass(&self, sentence: &str, targets: &[(Range<usize>, &str)]) -> Result<Vec<Option<Reading>>, String>;
    fn character(&self, word: &str) -> Result<Reading, String>;
}

fn key(word: &str) -> String {
    word.to_lowercase().replace('ё', "е").replace('+', "")
}

fn validate(k: &str, form: &str) -> Result<(), String> {
    if key(form) != k || form.matches('+').count() > 1
        || form.split_once('+').is_some_and(|(_, tail)| !tail.chars().next().is_some_and(is_vowel))
    {
        return Err(format!("RUAccent v2: invalid reading {form:?} for {k:?}"));
    }
    Ok(())
}

impl Rules {
    pub fn load_v2(root: &Path, options: Options) -> Result<V2Rules, String> {
        let mut pins: Pins = serde_json::from_str(include_str!("v2_rules.json")).map_err(|e| e.to_string())?;
        let mut custom = Dict::new();
        for (word, form) in options.custom_dict {
            let k = key(&word);
            validate(&k, &form)?;
            if custom.insert(k, form).is_some() {
                return Err(format!("RUAccent v2: duplicate custom key {word}"));
            }
        }
        for (word, rules) in options.custom_ngrams {
            let k = key(&word);
            let mut normalized = BTreeMap::new();
            for (phrase, form) in rules {
                validate(&k, &form)?;
                let phrase = phrase.split_whitespace().map(key).collect::<Vec<_>>().join(" ");
                if phrase != "*" && !phrase.split_whitespace().any(|w| w == k) {
                    return Err(format!("RUAccent v2: missing {word} in {phrase}"));
                }
                if normalized.insert(phrase, form).is_some() {
                    return Err(format!("RUAccent v2: duplicate phrase for {word}"));
                }
            }
            pins.ngrams.insert(k, normalized);
        }
        Ok(V2Rules {
            pins,
            custom,
            patch: json_gz(&root.join("stress_patch.json.gz"))?,
            dictionary: options.use_dictionary.then(|| json_gz(&options.dictionary_file.unwrap_or_else(|| root.join("dictionary/accents.json.gz")))).transpose()?,
            shifts: options.prep_shifts,
        })
    }
}

static JUNK: LazyLock<Regex> = LazyLock::new(|| Regex::new(
    r#"(?i)(?:https?://|www\.)[^\s<>]+|[\w.+-]+@[\w-]+\.[\w.-]+|[@#][\w./-]+|<(?:[^>"']|"[^"]*"|'[^']*')*>|&\w+;|\b[\w.-]+\.(?:ru|com|org|net|io|me|рф)\b(?:/[^\s<>]*)?"#
).expect("v2 markup and links"));
static SENTENCE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[^.!?…\r\n]+[.!?…]*").expect("sentence"));
static TOKEN: LazyLock<Regex> = LazyLock::new(|| Regex::new(
    r"[\w+\u00ad\u200b\ufeff]+(?:-[\w+\u00ad\u200b\ufeff]+)*"
).expect("v2 token"));

struct Word {
    original: Range<usize>,
    context: Range<usize>,
    surface: String,
    key: String,
    manual: bool,
}

fn invisible(c: char) -> bool {
    matches!(c, '\u{ad}' | '\u{200b}' | '\u{feff}')
}

fn sentence_words(sentence: &str, offset: usize) -> (String, Vec<Word>) {
    let mut context = String::new();
    let mut words = Vec::new();
    let mut cursor = 0;
    for token in TOKEN.find_iter(sentence) {
        for c in sentence[cursor..token.start()].chars() {
            if !c.is_whitespace() {
                context.push(c);
            } else if !context.is_empty() && !context.ends_with(' ') {
                context.push(' ');
            }
        }
        cursor = token.end();
        let surface: String = token.as_str().chars().filter(|c| !invisible(*c)).collect();
        let start = context.len();
        context.push_str(&surface.replace(['+', '\u{301}', '\u{300}'], ""));
        if !surface.chars().any(|c| matches!(c, 'А'..='я' | 'Ё' | 'ё'))
            || !surface.chars().all(|c| matches!(c, 'А'..='я' | 'Ё' | 'ё' | '+' | '-' | '\u{300}'..='\u{36f}'))
        {
            continue;
        }
        words.push(Word {
            original: offset + token.start()..offset + token.end(),
            context: start..context.len(),
            manual: surface.chars().any(|c| matches!(c, '+' | 'ё' | 'Ё' | '\u{300}'..='\u{36f}')),
            key: key(&surface),
            surface,
        });
    }
    context.push_str(sentence[cursor..].trim_end());
    (context, words)
}

impl V2Rules {
    fn pin(&self, words: &[Word], i: usize) -> Option<Reading> {
        let word = &words[i];
        let k = &word.key;
        if word.manual {
            return Some(Reading::fixed(&word.surface, "manual"));
        }
        if let Some(form) = self.custom.get(k) {
            return Some(Reading::fixed(form, "custom"));
        }
        if matches!(k.as_str(), "безо" | "из-подо" | "изо" | "обо" | "ото" | "подо" | "предо") {
            return Some(Reading::fixed(k, "clitic"));
        }
        if let Some(rules) = self.pins.ngrams.get(k) {
            let mut best = rules.get("*");
            let mut longest = 0;
            for (phrase, form) in rules {
                let keys: Vec<_> = phrase.split_whitespace().collect();
                if keys.len() > longest && keys.iter().enumerate().any(|(j, w)| {
                    *w == k && i >= j && words.get(i-j..i-j+keys.len())
                        .is_some_and(|span| span.iter().map(|w| w.key.as_str()).eq(keys.iter().copied()))
                }) {
                    best = Some(form);
                    longest = keys.len();
                }
            }
            if let Some(form) = best {
                return Some(Reading::fixed(form, "ngram"));
            }
        }
        if let Some(pair) = self.pins.case_pins.get(k) {
            let mut chars = word.surface.chars();
            if word.surface == *k {
                return Some(Reading::fixed(&pair[0], "case"));
            }
            if i > 0 && chars.next().is_some_and(char::is_uppercase) && chars.all(char::is_lowercase) {
                return Some(Reading::fixed(&pair[1], "case"));
            }
        }
        None
    }

    fn ordinary(&self, word: &str, model: &impl Inference) -> Result<Reading, String> {
        let (head, tail) = match word.rsplit_once('-') {
            Some((head, "то" | "ка" | "де" | "нибудь" | "либо" | "таки")) => (head, &word[head.len()..]),
            _ => (word, ""),
        };
        let mut reading = if let Some(form) = self.patch.get(head) {
            Reading::fixed(form, "patch")
        } else if let Some(form) = self.dictionary.as_ref().and_then(|d| d.get(head)) {
            Reading::fixed(form, "dictionary")
        } else if head.chars().count() > 38 || !head.chars().any(is_vowel) {
            Reading::fixed(head, "skip")
        } else if !head.contains('е') && head.chars().filter(|c| is_vowel(*c)).count() == 1 {
            let mut form = head.to_owned();
            form.insert(head.find(is_vowel).expect("one vowel"), '+');
            Reading::fixed(&form, "single")
        } else {
            model.character(head)?
        };
        reading.form.push_str(tail);
        if word.chars().filter(|c| is_vowel(*c)).count() < 2 {
            reading.form = reading.form.replace('+', "");
        }
        Ok(reading)
    }

    fn annotate(&self, text: &str, model: &impl Inference) -> Result<Analysis, String> {
        let mut masked = text.to_owned();
        for pattern in [&*MARKUP, &*JUNK] {
            let ranges: Vec<_> = pattern.find_iter(&masked).map(|m| m.range()).collect();
            for range in ranges {
                masked.replace_range(range.clone(), &" ".repeat(range.len()));
            }
        }
        let mut result = Stressed { text: String::new(), words: Vec::new() };
        let mut cursor = 0;
        let mut chars = 0;
        for sentence in SENTENCE.find_iter(&masked) {
            let (context, words) = sentence_words(sentence.as_str(), sentence.start());
            let mut readings: Vec<_> = (0..words.len()).map(|i| self.pin(&words, i)).collect();
            let indices: Vec<_> = (0..words.len())
                .filter(|&i| readings[i].is_none() && model.is_target(&words[i].key)).collect();
            if !indices.is_empty() {
                let targets: Vec<_> = indices.iter().map(|&i| (words[i].context.clone(), words[i].key.as_str())).collect();
                let answers = model.one_pass(&context, &targets)?;
                if answers.len() != indices.len() {
                    return Err("RUAccent v2: wrong OnePass answer count".into());
                }
                for (i, answer) in indices.into_iter().zip(answers) {
                    readings[i] = answer;
                }
            }
            for (i, (word, reading)) in words.iter().zip(readings).enumerate() {
                let mut reading = match reading {
                    Some(r) => r,
                    None => self.ordinary(&word.key, model)?,
                };
                if self.shifts && !word.manual && !self.custom.contains_key(&word.key) {
                    for len in [3, 2] {
                        let Some(span) = words.get(i..i+len) else { continue };
                        if span.iter().any(|w| w.manual) || span.windows(2).any(|pair| {
                            !text[pair[0].original.end..pair[1].original.start].chars().all(char::is_whitespace)
                        }) { continue; }
                        let phrase = span.iter().map(|w| w.key.as_str()).collect::<Vec<_>>().join(" ");
                        if let Some(form) = self.pins.shifts.get(&phrase) {
                            reading = Reading::fixed(form, "prep_shift");
                            break;
                        }
                    }
                }
                let gap = &text[cursor..word.original.start];
                result.text.push_str(gap);
                chars += gap.chars().count();
                let original = &text[word.original.clone()];
                let marked = if word.manual {
                    original.to_owned()
                } else {
                    validate(&word.key, &reading.form)?;
                    render(original, &reading.form)
                };
                let start = chars;
                chars += marked.chars().count();
                result.text.push_str(&marked);
                cursor = word.original.end;
                result.words.push(V2WordNote {
                    original_start: word.original.start,
                    original_end: cursor,
                    confidence: reading.confidence,
                    note: WordNote {
                        start,
                        end: chars,
                        word: marked,
                        source: reading.source,
                        doubt: reading.confidence.is_some_and(|p| p < 0.9),
                        variants: reading.variants,
                        yo_choice: None,
                    },
                });
            }
        }
        result.text.push_str(&text[cursor..]);
        Ok(result)
    }
}

fn render(original: &str, form: &str) -> String {
    let mut marked = String::new();
    let mut letters = form.chars().peekable();
    for c in original.chars() {
        if invisible(c) {
            marked.push(c);
            continue;
        }
        let stress = letters.next_if_eq(&'+').is_some();
        if matches!(letters.next(), Some('ё' | 'Ё')) {
            marked.push(if c.is_uppercase() { 'Ё' } else { 'ё' });
        } else {
            if stress {
                marked.push('+');
            }
            marked.push(c);
        }
    }
    marked
}

#[cfg(test)]
mod ru2_text {
    use super::*;

    struct NoModels;

    impl Inference for NoModels {
        fn is_target(&self, _: &str) -> bool { false }
        fn one_pass(&self, _: &str, _: &[(Range<usize>, &str)]) -> Result<Vec<Option<Reading>>, String> {
            panic!("unexpected OnePass")
        }
        fn character(&self, word: &str) -> Result<Reading, String> {
            panic!("unexpected character inference for {word}")
        }
    }

    fn fixture_with(options: Options) -> Result<V2Rules, String> {
        use std::io::Write;
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join("dictionary")).unwrap();
        for (path, data) in [
            ("stress_patch.json.gz", r#"{"елка":"+ёлка","замки":"замк+и","ноги":"н+оги"}"#),
            ("dictionary/accents.json.gz", r#"{"елка":"елк+а","замки":"з+амки","воротах":"вор+отах","висел":"вис+ел"}"#),
        ] {
            let file = std::fs::File::create(dir.path().join(path)).unwrap();
            let mut gz = flate2::write::GzEncoder::new(file, flate2::Compression::default());
            gz.write_all(data.as_bytes()).unwrap();
            gz.finish().unwrap();
        }
        Rules::load_v2(dir.path(), options)
    }

    fn fixture() -> V2Rules {
        fixture_with(Options { use_dictionary: true, ..Default::default() }).unwrap()
    }

    #[test]
    fn ru2a_fixed_readings_reach_mat_phonemes() {
        use crate::mat_v3::{Part, phonemize_stressed, prepare_with};

        let rules = fixture_with(Options {
            custom_dict: Dict::from([
                ("замок".into(), "зам+ок".into()),
                ("ночи".into(), "н+очи".into()),
                ("все".into(), "все".into()),
            ]),
            ..Default::default()
        }).unwrap();
        let raw = "з+амок замо́к замок ночи все всё";
        let turn = prepare_with(raw, "ru", "1", |text| {
            assert_eq!(text, "з+амок зам+ок замок ночи все всё");
            let analysis = rules.annotate(text, &NoModels)?;
            assert_eq!(analysis.words[2].source, "custom");
            assert_eq!(analysis.words[3].source, "custom");
            Ok(analysis.into_stressed())
        }).unwrap().unwrap();
        let [Part::Say(line)] = turn.parts() else { panic!("expected one phrase") };
        assert_eq!(line.stressed_text, "з+амок зам+ок зам+ок н+очи все всё");
        for (first, second) in [("н+очи", "ноч+и"), ("все", "всё")] {
            assert_ne!(phonemize_stressed(first).unwrap().phoneme_ids,
                       phonemize_stressed(second).unwrap().phoneme_ids);
        }
    }

    #[test]
    fn ru2a_manual_and_custom_stress_precede_patch_and_yo() {
        let rules = fixture_with(Options {
            custom_dict: Dict::from([("замки".into(), "з+амки".into())]),
            ..Default::default()
        }).unwrap();
        let result = rules.annotate("замки замк+и +елка ёлка елка", &NoModels).unwrap();
        assert_eq!(result.text, "з+амки замк+и +елка ёлка ёлка");
    }

    #[test]
    fn dictionary_precedence_and_pins() {
        let rules = fixture();
        let a = rules.annotate("ЕЛКА замки на ноги, юля Юля дары", &NoModels).unwrap();
        assert_eq!(a.text, "ЁЛКА замк+и на н+оги, юл+я +Юля дар+ы");
        assert_eq!(a.words[1].source, "patch");
        let options = Options {
            custom_dict: Dict::from([("ЗАМКИ".into(), "з+амки".into()), ("юля".into(), "+юля".into())]),
            prep_shifts: true,
            ..Default::default()
        };
        let rules = fixture_with(options).unwrap();
        let a = rules.annotate("замки юля на ноги на, ноги на ног+и", &NoModels).unwrap();
        assert_eq!(a.text, "з+амки +юля н+а н+оги на, н+оги на ног+и");
        assert_eq!(a.words[0].confidence, Some(1.0));
        assert!(rules.dictionary.is_none());
    }

    #[test]
    fn longest_phrase_and_invalid_overrides() {
        let mut options = Options::default();
        options.custom_ngrams.insert("замки".into(), BTreeMap::from([
            ("на замки".into(), "замк+и".into()),
            ("на замки и".into(), "з+амки".into()),
        ]));
        let rules = fixture_with(options).unwrap();
        assert_eq!(rules.annotate("На замки и на замки.", &NoModels).unwrap().text, "На з+амки и на замк+и.");
        for form in ["дверь", "+замки", "з+амк+и"] {
            let mut options = Options::default();
            options.custom_dict.insert("замки".into(), form.into());
            assert!(fixture_with(options).is_err());
        }
    }

    #[test]
    fn one_pass_before_patch_and_dictionary() {
        let result = fixture().annotate("На воротах висел замок, замки.", &super::super::v2_stress::ru2_text::Vectors).unwrap();
        assert_eq!(result.text, "На вор+отах вис+ел зам+ок, з+амки.");
        let note = &result.words[3];
        assert_eq!(note.variants.len(), 2);
        assert!((note.confidence.unwrap() - 0.880797).abs() < 1e-5);
        assert!(note.doubt);
        assert_eq!(result.into_stressed().words[4].source, "homograph");
    }

    #[test]
    fn original_bytes_and_manual_marks_survive() {
        let input = "🚪 EN\r\n<say-as alias='замок'>Елка</say-as>  https://я.рф/замок з+амок за́мок Ёлка";
        let rules = fixture();
        let result = rules.annotate(input, &NoModels).unwrap();
        assert_eq!(result.text.as_bytes(), input.replacen("Елка", "Ёлка", 1).as_bytes());
        let first = &result.words[0];
        assert_eq!(&input[first.original_start..first.original_end], "Елка");
        assert_eq!(result.text.chars().skip(first.start).take(first.end-first.start).collect::<String>(), "Ёлка");
    }
}
