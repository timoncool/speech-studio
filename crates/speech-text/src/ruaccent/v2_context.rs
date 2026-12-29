use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::path::Path;
use std::sync::{LazyLock, Mutex};

use ort::session::Session;
use ort::value::TensorRef;
use regex::Regex;
use serde::Deserialize;
use tokenizers::Tokenizer;

use super::v2_morph::{self, Dictionary};
use super::v2_table::{json, read, Table};
use super::softmax;

const CONTENT: usize = 510;
static WORD: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[А-Яа-яЁё]+(?:-[А-Яа-яЁё]+)*").unwrap());

#[derive(Deserialize)]
struct Gate {
    tag_min_prob: f32,
    max_calibrated_conf: f32,
}

#[derive(Deserialize)]
struct Meta {
    scale: f32,
    max_word: usize,
    n_variants: usize,
    temperature: f32,
    temperature_majority: f32,
    temperature_minority: f32,
    normalize_input: Option<bool>,
    morph_tags: Vec<String>,
    morph_gate: Gate,
}

impl Meta {
    fn validate(&self) -> Result<(), String> {
        let positive = [self.scale, self.temperature, self.temperature_majority, self.temperature_minority];
        if positive.iter().any(|v| !v.is_finite() || *v <= 0.0)
            || !(1..=CONTENT).contains(&self.max_word)
            || !(1..=500_000).contains(&self.n_variants)
            || !(1..=4096).contains(&self.morph_tags.len())
            || !(0.0..=1.0).contains(&self.morph_gate.tag_min_prob)
            || !(0.0..=1.0).contains(&self.morph_gate.max_calibrated_conf)
        {
            return Err("invalid homograph metadata".into());
        }
        Ok(())
    }
}

/// Offsets count Unicode characters in the original sentence, not token or UTF-8 indices.
#[derive(Debug)]
pub struct Reading {
    pub start: usize,
    pub end: usize,
    pub word: String,
    pub candidates: Vec<String>,
    pub probabilities: Option<Vec<f32>>,
    pub pick: Option<String>,
    pub morph_tag: Option<String>,
}

pub struct OnePass {
    tokenizer: Tokenizer,
    cls: i64,
    sep: i64,
    scorer: Scorer,
    session: Mutex<Session>,
}

struct Scorer {
    meta: Meta,
    table: Table,
    indices: HashMap<String, usize>,
    candidates: HashMap<String, Vec<String>>,
    majority: HashMap<String, String>,
    dictionary: Dictionary,
    by_tag: HashMap<String, HashMap<String, String>>,
}

fn normalize(text: &str, enabled: bool) -> (String, Vec<usize>) {
    let mut clean = String::new();
    let mut offsets = Vec::new();
    for (index, mut ch) in text.chars().enumerate() {
        if enabled {
            match ch {
                '\u{ad}' => continue,
                '\u{a0}' | '\u{202f}' => ch = ' ',
                _ => {}
            }
            if ch == ' ' && clean.ends_with(' ') {
                continue;
            }
        }
        offsets.push(index);
        clean.push(ch);
    }
    (clean, offsets)
}

fn strip_yo(s: &str) -> String {
    s.replace('ё', "е").replace('Ё', "Е")
}

struct Window {
    tokens: Range<usize>,
    targets: Range<usize>,
}

impl Window {
    fn mask(&self, ranges: &[Range<usize>], max_word: usize) -> Vec<i64> {
        let width = self.tokens.len() + 2;
        let mut mask = vec![0; width * self.targets.len()];
        for (i, span) in ranges[self.targets.clone()].iter().enumerate() {
            let start = i * width + 1 + span.start - self.tokens.start;
            mask[start..start + span.len().min(max_word)].fill(1);
        }
        mask
    }
}

// Keep whole target words in one window each; only surrounding context can overlap.
fn windows(count: usize, ranges: &[Range<usize>]) -> Result<Vec<Window>, String> {
    let mut result = Vec::new();
    let mut first = 0;
    while first < ranges.len() {
        let left = ranges[first].start;
        let mut next = first;
        while next < ranges.len() {
            let span = &ranges[next];
            if span.is_empty() || span.len() > CONTENT || span.end > count
                || (next > 0 && span.start < ranges[next - 1].end)
            {
                return Err(format!("invalid target token range {span:?}"));
            }
            if span.end - left > CONTENT {
                break;
            }
            next += 1;
        }
        let spare = CONTENT - (ranges[next - 1].end - left);
        let start = left.saturating_sub(spare / 2).min(count.saturating_sub(CONTENT));
        result.push(Window { tokens: start..count.min(start + CONTENT), targets: first..next });
        first = next;
    }
    Ok(result)
}

fn tokenizer(dir: &Path) -> Result<(Tokenizer, i64, i64), String> {
    let config: serde_json::Value = json(&dir.join("tokenizer_config.json"))?;
    let bytes = read(&dir.join("tokenizer.json"), 32 << 20)?;
    let pipeline: serde_json::Value = serde_json::from_slice(&bytes).map_err(|e| e.to_string())?;
    let pre = &pipeline["pre_tokenizer"];
    let model = &pipeline["model"];
    if pipeline["normalizer"]["type"] != "NFC" || pre["type"] != "ByteLevel"
        || pre["add_prefix_space"] != false || pre["use_regex"] != true
        || model["type"] != "BPE" || !model["dropout"].is_null()
    {
        return Err("unsupported homograph tokenizer pipeline".into());
    }
    let mut tok = Tokenizer::from_bytes(bytes).map_err(|e| format!("homograph tokenizer: {e}"))?;
    tok.with_padding(None);
    tok.with_truncation(None).map_err(|e| e.to_string())?;
    let special = |name: &str| config[name].as_str().and_then(|s| tok.token_to_id(s)).map(i64::from)
        .ok_or_else(|| format!("missing {name}"));
    let cls = special("cls_token")?;
    let sep = special("sep_token")?;
    Ok((tok, cls, sep))
}

impl OnePass {
    /// Load the v2 homograph_small directory independently of the v1 model selector.
    pub fn load(dir: &Path) -> Result<Self, String> {
        let meta: Meta = json(&dir.join("meta.json"))?;
        meta.validate()?;
        let variants: Vec<String> = json(&dir.join("variants.json"))?;
        let indices: HashMap<_, _> = variants.into_iter().enumerate().map(|(i, v)| (v, i)).collect();
        if indices.len() != meta.n_variants || indices.values().any(|i| *i >= meta.n_variants) {
            return Err("invalid variant count or duplicate index".into());
        }
        let candidates: HashMap<String, Vec<String>> = json(&dir.join("cands.json"))?;
        if candidates.is_empty() || candidates.values().any(|cs| cs.is_empty() || cs.len() > 128
            || cs.iter().any(|v| !indices.contains_key(v))
            || cs.iter().collect::<HashSet<_>>().len() != cs.len())
        {
            return Err("invalid homograph candidate indices".into());
        }
        let majority: HashMap<String, String> = json(&dir.join("majority.json"))?;
        if majority.iter().any(|(key, value)| candidates.get(key).is_some_and(|cs| !cs.contains(value))) {
            return Err("invalid homograph majority reading".into());
        }
        let table = Table::load(&dir.join("var_table.npy"), meta.n_variants)?;
        let dictionary = json(&dir.join("morphdict.json.gz"))?;
        let by_tag = json(&dir.join("morph_pick.json.gz"))?;
        let (tokenizer, cls, sep) = tokenizer(&dir.join("tokenizer"))?;
        let path = dir.join("ctx_multi.onnx");
        if path.metadata().map_err(|e| format!("{}: {e}", path.display()))?.len() > 512 << 20 {
            return Err("oversized ctx_multi.onnx".into());
        }
        let session = std::panic::catch_unwind(|| super::session(&path, 1, &|| {
            let env = dub_core::runtime::ort_env()?;
            Session::builder(&env).map_err(|e| e.to_string())?
                .with_execution_providers([ort::ep::CPU::default().build()]).map_err(|e| e.to_string())
        })).map_err(|p| {
            let message = p.downcast_ref::<String>().map(String::as_str).or_else(|| p.downcast_ref::<&str>().copied());
            format!("ctx_multi.onnx: {}", message.unwrap_or("ORT panic"))
        })??;
        let scorer = Scorer { meta, table, indices, candidates, majority, dictionary, by_tag };
        Ok(Self { tokenizer, cls, sep, scorer, session: Mutex::new(session) })
    }

    fn encode(&self, text: &str, ids: &mut Vec<i64>) -> Result<(), String> {
        if !text.is_empty() {
            let encoding = self.tokenizer.encode(strip_yo(text), false).map_err(|e| format!("homograph encoding: {e}"))?;
            ids.extend(encoding.get_ids().iter().copied().map(i64::from));
        }
        Ok(())
    }

    pub fn resolve(&self, sentence: &str) -> Result<Vec<Reading>, String> {
        if sentence.len() > 64 << 10 {
            return Err("homograph sentence exceeds 64 KiB".into());
        }
        let scorer = &self.scorer;
        let (text, offsets) = normalize(sentence, scorer.meta.normalize_input.unwrap_or(true));
        let boundaries: Vec<_> = text.char_indices().map(|(b, _)| b).collect();
        let mut ids = Vec::new();
        let mut ranges = Vec::new();
        let mut targets = Vec::new();
        let mut pos = 0;
        for m in WORD.find_iter(&text) {
            let word = m.as_str();
            let key = strip_yo(&word.to_lowercase());
            if !scorer.candidates.get(&key).is_some_and(|cs| cs.len() > 1) && !scorer.by_tag.contains_key(&key) {
                continue;
            }
            let chunk = &text[pos..m.start()];
            self.encode(chunk.trim_end_matches(' '), &mut ids)?;
            let start = ids.len();
            let prefix = usize::from(chunk.ends_with(' '));
            self.encode(&text[m.start() - prefix..m.end()], &mut ids)?;
            ranges.push(start..ids.len());
            let index = boundaries.partition_point(|b| *b < m.start());
            targets.push((key, word, offsets[index], offsets[index + word.chars().count() - 1] + 1));
            pos = m.end();
        }
        if targets.is_empty() {
            return Ok(Vec::new());
        }
        self.encode(&text[pos..], &mut ids)?;
        let mut readings = Vec::new();
        for window in windows(ids.len(), &ranges)? {
            let mut input = vec![self.cls];
            input.extend_from_slice(&ids[window.tokens.clone()]);
            input.push(self.sep);
            let attention = vec![1i64; input.len()];
            let mask = window.mask(&ranges, scorer.meta.max_word);
            let n = window.targets.len();
            let width = input.len() as i64;
            fn tensor(shape: [i64; 2], data: &[i64]) -> Result<TensorRef<'_, i64>, String> {
                TensorRef::from_array_view((shape, data)).map_err(|e| e.to_string())
            }
            let mut session = self.session.lock().map_err(|_| "ctx_multi session lock")?;
            let outputs = session.run(ort::inputs![
                "input_ids" => tensor([1, width], input.as_slice())?,
                "attention_mask" => tensor([1, width], attention.as_slice())?,
                "word_mask" => tensor([n as i64, width], mask.as_slice())?,
            ]).map_err(|e| format!("ctx_multi: {e}"))?;
            if outputs.len() != 2 {
                return Err("ctx_multi: expected two outputs".into());
            }
            let (shape, context) = outputs[0].try_extract_tensor::<f32>().map_err(|e| e.to_string())?;
            let (mshape, morph) = outputs[1].try_extract_tensor::<f32>().map_err(|e| e.to_string())?;
            let tags = scorer.meta.morph_tags.len();
            let dimension = scorer.table.width;
            validate_output(shape, context, n, dimension)?;
            validate_output(mshape, morph, n, tags)?;
            for (i, (key, word, start, end)) in targets[window.targets].iter().enumerate() {
                let embedding = &context[i * dimension..(i + 1) * dimension];
                let logits = &morph[i * tags..(i + 1) * tags];
                readings.push(scorer.score(key, word, *start..*end, embedding, logits)?);
            }
        }
        Ok(readings)
    }
}

impl Scorer {
    fn score(&self, key: &str, word: &str, span: Range<usize>, embedding: &[f32], logits: &[f32]) -> Result<Reading, String> {
        let tags = softmax(logits, "ctx_multi morphology")?;
        let top = argmax(&tags);
        let tag = &self.meta.morph_tags[top];
        let confident = tags[top] >= self.meta.morph_gate.tag_min_prob;
        let mut result = Reading {
            start: span.start, end: span.end, word: word.into(), candidates: Vec::new(),
            probabilities: None, pick: None, morph_tag: None,
        };
        let Some(cs) = self.candidates.get(key).filter(|cs| cs.len() > 1) else {
            let choices = &self.by_tag[key];
            result.candidates.extend(choices.values().cloned());
            result.candidates.sort();
            result.candidates.dedup();
            result.morph_tag = Some(tag.clone());
            if confident {
                result.pick = choices.get(tag).cloned();
            }
            return Ok(result);
        };
        let raw: Vec<f32> = cs.iter().map(|v| {
            let row = self.table.row(self.indices[v]);
            row.iter().zip(embedding).map(|(a, b)| a * b).sum::<f32>() * self.meta.scale
        }).collect();
        let temperature = if self.majority.is_empty() {
            self.meta.temperature
        } else if self.majority.get(key) == Some(&cs[argmax(&raw)]) {
            self.meta.temperature_majority
        } else {
            self.meta.temperature_minority
        };
        let probabilities = calibrated(&raw, temperature, word, cs)?;
        let mut best = argmax(&probabilities);
        if confident && probabilities[best] < self.meta.morph_gate.max_calibrated_conf {
            result.morph_tag = Some(tag.clone());
            best = v2_morph::correct(&self.dictionary, key, tag, cs, &probabilities, best);
        }
        result.pick = Some(cs[best].clone());
        result.candidates = cs.clone();
        result.probabilities = Some(probabilities);
        Ok(result)
    }
}

fn validate_output(shape: &[i64], data: &[f32], rows: usize, width: usize) -> Result<(), String> {
    if shape != [rows as i64, width as i64] || rows.checked_mul(width) != Some(data.len())
        || data.iter().any(|v| !v.is_finite())
    {
        return Err(format!("ctx_multi invalid output {shape:?}, expected [{rows}, {width}] finite values"));
    }
    Ok(())
}

fn argmax(values: &[f32]) -> usize {
    (1..values.len()).fold(0, |best, i| if values[i] > values[best] { i } else { best })
}

fn calibrated(raw: &[f32], temperature: f32, word: &str, candidates: &[String]) -> Result<Vec<f32>, String> {
    let mut logits: Vec<_> = raw.iter().map(|v| v / temperature).collect();
    if logits.iter().any(|x| !x.is_finite()) {
        return Err("ctx_multi non-finite score".into());
    }
    if word.contains(['ё', 'Ё']) {
        let surface = word.to_lowercase();
        let allowed: Vec<_> = candidates.iter().map(|v| v.replace('+', "") == surface).collect();
        if allowed.iter().any(|ok| *ok) {
            for (logit, ok) in logits.iter_mut().zip(allowed) {
                if !ok {
                    *logit = f32::MIN;
                }
            }
        }
    }
    softmax(&logits, "ctx_multi")
}

#[cfg(test)]
mod ru2_context {
    use super::*;

    #[test]
    fn scores_preserve_written_yo_and_reject_invalid_outputs() {
        let candidates = ["вс+е".into(), "вс+ё".into()];
        assert_eq!(calibrated(&[500., -500.], 2., "ВСЁ", &candidates).unwrap(), [0., 1.]);
        let p = calibrated(&[0., 2.], 2., "Все", &candidates).unwrap();
        assert!((p[1] - 0.7310586).abs() < 1e-6);
        assert!(calibrated(&[f32::NAN, 1.], 2., "Всё", &candidates).is_err());
        assert!(validate_output(&[1, 2], &[1.], 1, 2).is_err());
        assert!(validate_output(&[2, 1], &[1., 1.], 1, 2).is_err());
        assert!(validate_output(&[1, 2], &[1., f32::INFINITY], 1, 2).is_err());
        assert!(windows(511, &[0..511]).is_err());
        assert!(windows(510, &[0..2, 509..510]).unwrap().len() == 1);
    }

    #[test]
    fn original_offsets_and_distinct_masks_across_limit() {
        let (clean, offsets) = normalize("Я\u{a0}  за\u{ad}мок и замок", true);
        assert_eq!(clean, "Я замок и замок");
        assert_eq!((offsets[2], offsets[6] + 1), (4, 10));
        let windows = windows(520, &[0..2, 509..512, 518..520]).unwrap();
        assert_eq!(windows.len(), 2);
        assert_eq!(windows[0].targets, 0..1);
        assert_eq!(windows[1].targets, 1..3);
        let mask = windows[1].mask(&[0..2, 509..512, 518..520], 12);
        let width = windows[1].tokens.len() + 2;
        assert_eq!(mask.len(), width * 2);
        assert_eq!(mask.iter().sum::<i64>(), 5);
        assert_eq!(&mask[2 * width - 3..], &[1, 1, 0]);
    }

    #[test]
    fn variant_rows_temperatures_and_tag_only_readings() {
        let mut bytes = b"\x93NUMPY\x01\x00\0\0{'descr': '<f4', 'fortran_order': False, 'shape': (4, 1), }\n".to_vec();
        let length = (bytes.len() - 10) as u16;
        bytes[8..10].copy_from_slice(&length.to_le_bytes());
        for value in [1f32, -1., 2., -2.] {
            bytes.extend(value.to_le_bytes());
        }
        let scorer = Scorer {
            meta: Meta {
                scale: 1., max_word: 12, n_variants: 4, temperature: 1.,
                temperature_majority: 2., temperature_minority: 1., normalize_input: None,
                morph_tags: vec!["NOUN".into(), "VERB".into()],
                morph_gate: Gate { tag_min_prob: 0.9, max_calibrated_conf: 0.85 },
            },
            table: Table::parse(&bytes, 4).unwrap(),
            indices: serde_json::from_str(r#"{"з+амок":0,"зам+ок":1,"кр+аны":2,"кран+ы":3}"#).unwrap(),
            candidates: serde_json::from_str(r#"{"замок":["з+амок","зам+ок"],"краны":["кр+аны","кран+ы"]}"#).unwrap(),
            majority: HashMap::from([("замок".into(), "з+амок".into())]),
            dictionary: HashMap::new(),
            by_tag: serde_json::from_str(r#"{"ели":{"VERB":"+ели","NOUN":"ел+и"}}"#).unwrap(),
        };
        let first = scorer.score("замок", "Замок", 0..5, &[1.], &[1., 0.]).unwrap();
        let second = scorer.score("замок", "замок", 8..13, &[-1.], &[1., 0.]).unwrap();
        assert_eq!(first.pick.as_deref(), Some("з+амок"));
        assert_eq!(second.pick.as_deref(), Some("зам+ок"));
        assert!((first.probabilities.unwrap()[0] - 0.7310586).abs() < 1e-6);
        assert!((second.probabilities.unwrap()[1] - 0.880797).abs() < 1e-6);
        let cranes = scorer.score("краны", "краны", 0..5, &[1.], &[0., 0.]).unwrap();
        assert_eq!(cranes.pick.as_deref(), Some("кр+аны"));
        let ate = scorer.score("ели", "ели", 6..9, &[1.], &[0., 5.]).unwrap();
        assert_eq!(ate.pick.as_deref(), Some("+ели"));
        assert!(ate.probabilities.is_none());
        assert!(scorer.score("ели", "ели", 6..9, &[1.], &[0., 0.]).unwrap().pick.is_none());

        if let Some(path) = std::env::var_os("RUACCENT_V2_SMALL") {
            real_small(Path::new(&path));
        } else {
            eprintln!("RUACCENT_V2_SMALL not set: fixture scores only, no real ORT run");
        }
    }

    fn real_small(dir: &Path) {
        let model = OnePass::load(dir).unwrap();
        let sentence = "Старинный замок на холме и дверной замок на калитке.";
        let readings = model.resolve(sentence).unwrap();
        let locks: Vec<_> = readings.iter().filter(|r| r.word == "замок").map(|r| r.pick.as_deref()).collect();
        assert_eq!(locks, [Some("з+амок"), Some("зам+ок")]);
        let long = format!("{}На стройке работали краны, а мы ели суп.", "дом ".repeat(600));
        let readings = model.resolve(&long).unwrap();
        assert!(readings.iter().any(|r| r.word == "краны" && r.pick.as_deref() == Some("кр+аны")));
        let yo = model.resolve("Всё было хорошо.").unwrap();
        assert!(yo.iter().any(|r| r.word == "Всё" && r.pick.as_deref() == Some("вс+ё")));
        eprintln!("real ctx_multi.onnx: {readings:?}");
    }
}
