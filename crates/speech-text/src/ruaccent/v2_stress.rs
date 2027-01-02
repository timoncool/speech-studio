#[cfg(test)]
pub(super) mod ru2_text {
    use super::*;

    #[test]
    fn character_temperature_yo_and_bad_output() {
        let model = Character { temperature: 2.0, yo_threshold: 0.5 };
        assert_eq!(encode("ая-").unwrap(), [1, 4, 35, 36, 2]);
        let logits = [-100., 0., -100., -100., 2., -100.];
        let mut yo = [0.; 6];
        let plain = model.decode("елка", &logits, &yo).unwrap();
        assert_eq!(plain.form, "елк+а");
        assert!((plain.confidence.unwrap() - 0.731059).abs() < 1e-5);
        yo[1] = 1.0;
        let restored = model.decode("елка", &logits, &yo).unwrap();
        assert_eq!(restored.form, "+ёлка");
        assert_eq!(restored.confidence, Some(1.0));
        assert!(model.decode("елка", &logits[..5], &yo).is_err());
        assert!(model.decode("елка", &[f32::NAN; 6], &yo).is_err());
        assert!(variant_table(b"bad", 1).is_err());
    }

    pub(in crate::ruaccent) struct Vectors;

    impl Inference for Vectors {
        fn is_target(&self, key: &str) -> bool {
            matches!(key, "замок" | "замки")
        }

        fn character(&self, word: &str) -> Result<Reading, String> {
            panic!("unexpected character inference: {word}")
        }

        fn one_pass(&self, sentence: &str, targets: &[(Range<usize>, &str)]) -> Result<Vec<Option<Reading>>, String> {
            assert_eq!(sentence, "На воротах висел замок, замки.");
            assert_eq!(targets.len(), 2);
            let mut table = vec![0.; 4 * WIDTH];
            table[WIDTH] = 4.;
            table[2 * WIDTH + 1] = 1.;
            let model = OnePass {
                meta: Metadata {
                    max_word: 12, scale: 1., temperature_majority: 2., temperature_minority: 1.,
                    morph_tags: vec!["NOUN".into()], morph_gate: Gate { tag_min_prob: 0.9 },
                },
                table,
                rows: HashMap::from([("з+амок".into(), 0), ("зам+ок".into(), 1),
                    ("з+амки".into(), 2), ("замк+и".into(), 3)]),
                majority: HashMap::from([("замок".into(), "зам+ок".into())]),
                candidates: HashMap::from([
                    ("замок".into(), vec!["з+амок".into(), "зам+ок".into()]),
                    ("замки".into(), vec!["з+амки".into(), "замк+и".into()]),
                ]),
                morph: HashMap::new(),
            };
            targets.iter().enumerate().map(|(i, (span, key))| {
                assert_eq!(&sentence[span.clone()], *key);
                let mut vector = [0.; WIDTH];
                vector[i] = 1.;
                model.resolve(key, &vector, &[0.])
            }).collect()
        }
    }
}

use std::collections::HashMap;
use std::ops::Range;
use std::path::Path;
use std::sync::Mutex;

use ort::session::Session;
use ort::value::TensorRef;
use serde::Deserialize;

use super::v2_text::{Inference, Reading};
use super::{is_vowel, session, softmax, SessionBuilderFn};
use crate::stress::json_gz;

#[derive(Deserialize)]
struct Character {
    temperature: f32,
    yo_threshold: f32,
}

const LETTERS: &str = "абвгдежзийклмнопрстуфхцчшщъыьэюя-";

fn encode(word: &str) -> Result<Vec<i64>, String> {
    let mut ids = vec![1];
    for c in word.chars() {
        let index = LETTERS.chars().position(|v| v == c).ok_or_else(|| format!("ruaccent2 stress: unknown letter {c}"))?;
        ids.push(index as i64 + 4);
    }
    ids.push(2);
    Ok(ids)
}

fn best(scores: &[f32]) -> usize {
    (1..scores.len()).fold(0, |i, j| if scores[j] > scores[i] { j } else { i })
}

impl Character {
    fn decode(&self, word: &str, stress: &[f32], yo: &[f32]) -> Result<Reading, String> {
        let mut chars: Vec<_> = word.chars().collect();
        if stress.len() != chars.len() + 2 || yo.len() != stress.len() || yo.iter().any(|v| !v.is_finite()) {
            return Err("ruaccent2 stress: invalid stress/yo output".into());
        }
        let scores: Vec<_> = stress.iter().map(|x| x / self.temperature).collect();
        let probabilities = softmax(&scores, "ruaccent2 stress")?;
        let top = best(&probabilities);
        let mut confidence = probabilities[top];
        let mut position = top.checked_sub(1).filter(|&i| chars.get(i).is_some_and(|c| is_vowel(*c)));
        let mut restored = Vec::new();
        for (i, c) in chars.iter_mut().enumerate() {
            if *c == 'е' && 1.0 / (1.0 + (-yo[i + 1]).exp()) > self.yo_threshold {
                *c = 'ё';
                restored.push(i);
            }
        }
        if let (Some(pos), Some(&first)) = (position, restored.first()) {
            let base = word.strip_prefix("по").or_else(|| word.strip_prefix("не")).unwrap_or(word);
            let compound = word.contains('-') || base.starts_with("трех") || base.starts_with("четырех")
                || (pos > first && chars[first+1..pos].iter().copied().any(is_vowel));
            if !compound && !restored.contains(&pos) {
                let restricted: Vec<_> = restored.iter().map(|&i| scores[i+1]).collect();
                let selected = best(&restricted);
                position = Some(restored[selected]);
                confidence = softmax(&restricted, "ruaccent2 stress ё")?[selected];
            }
        }
        if let Some(pos) = position {
            chars.insert(pos, '+');
        }
        Ok(Reading {
            form: chars.into_iter().collect(),
            confidence: position.map(|_| confidence),
            source: "small",
            variants: Vec::new(),
        })
    }
}

#[derive(Deserialize)]
struct Metadata {
    max_word: usize,
    scale: f32,
    temperature_majority: f32,
    temperature_minority: f32,
    morph_tags: Vec<String>,
    morph_gate: Gate,
}

#[derive(Deserialize)]
struct Gate {
    tag_min_prob: f32,
}

struct OnePass {
    meta: Metadata,
    rows: HashMap<String, usize>,
    table: Vec<f32>,
    majority: HashMap<String, String>,
    candidates: HashMap<String, Vec<String>>,
    morph: HashMap<String, HashMap<String, String>>,
}

pub(super) struct Network {
    character: Character,
    stress: Mutex<Session>,
    one_pass: OnePass,
    context: Mutex<Session>,
    tokenizer: tokenizers::Tokenizer,
}

fn json<T: serde::de::DeserializeOwned>(path: &Path) -> Result<T, String> {
    let file = std::fs::File::open(path).map_err(|e| format!("{}: {e}", path.display()))?;
    serde_json::from_reader(std::io::BufReader::new(file)).map_err(|e| format!("{}: {e}", path.display()))
}

const WIDTH: usize = 256;

fn variant_table(data: &[u8], count: usize) -> Result<Vec<f32>, String> {
    if !data.starts_with(b"\x93NUMPY\x01\x00") || data.len() < 10 {
        return Err("var_table.npy: expected NPY v1".into());
    }
    let end = 10 + u16::from_le_bytes([data[8], data[9]]) as usize;
    let header = data.get(10..end).and_then(|s| std::str::from_utf8(s).ok()).ok_or("var_table.npy: truncated")?;
    if !header.contains("'descr': '<f4'") || !header.contains("'fortran_order': False")
        || !header.contains(&format!("'shape': ({count}, {WIDTH})")) || data.len() - end != count * WIDTH * 4
    {
        return Err(format!("var_table.npy: invalid layout {header}"));
    }
    Ok(data[end..].chunks_exact(4).map(|b| f32::from_le_bytes([b[0], b[1], b[2], b[3]])).collect())
}

impl Network {
    pub(super) fn load(root: &Path, tier: super::v2_text::Tier, builder: &SessionBuilderFn) -> Result<Self, String> {
        let stress = root.join(tier.stress());
        let dir = root.join(format!("homograph_{}", tier.name()));
        let character: Character = json(&stress.join("meta.json"))?;
        let meta: Metadata = json(&dir.join("meta.json"))?;
        if ![character.temperature, meta.temperature_majority, meta.temperature_minority, meta.scale]
            .iter().all(|v| v.is_finite() && *v > 0.0)
            || !(0.0..=1.0).contains(&character.yo_threshold) || meta.max_word == 0 || meta.morph_tags.is_empty()
        {
            return Err("RUAccent v2: invalid model metadata".into());
        }
        let variants: Vec<String> = json(&dir.join("variants.json"))?;
        let bytes = std::fs::read(dir.join("var_table.npy")).map_err(|e| format!("var_table.npy: {e}"))?;
        let table = variant_table(&bytes, variants.len())?;
        let tokenizer = tokenizers::Tokenizer::from_file(dir.join("tokenizer/tokenizer.json")).map_err(|e| e.to_string())?;
        Ok(Self {
            character,
            stress: Mutex::new(session(&stress.join("model.onnx"), 1, builder)?),
            one_pass: OnePass {
                meta,
                rows: variants.into_iter().enumerate().map(|(i, v)| (v, i)).collect(),
                table,
                majority: json(&dir.join("majority.json"))?,
                candidates: json(&dir.join("cands.json"))?,
                morph: json_gz(&dir.join("morph_pick.json.gz"))?,
            },
            context: Mutex::new(session(&dir.join("ctx_multi.onnx"), 1, builder)?),
            tokenizer,
        })
    }
}

impl OnePass {
    fn resolve(&self, key: &str, vector: &[f32], morph: &[f32]) -> Result<Option<Reading>, String> {
        let Some(candidates) = self.candidates.get(key).filter(|v| v.len() > 1) else {
            let choices = self.morph.get(key).ok_or_else(|| format!("OnePass: missing target {key}"))?;
            let scores = softmax(morph, "OnePass morph")?;
            let index = best(&scores);
            if scores[index] < self.meta.morph_gate.tag_min_prob {
                return Ok(None);
            }
            return Ok(choices.get(&self.meta.morph_tags[index]).map(|form| Reading {
                form: form.clone(),
                source: "morph",
                confidence: None,
                variants: Vec::new(),
            }));
        };
        let mut raw = Vec::with_capacity(candidates.len());
        for form in candidates {
            let row = *self.rows.get(form).ok_or_else(|| format!("OnePass: unknown variant {form}"))?;
            let embedding = &self.table[row * WIDTH..(row + 1) * WIDTH];
            raw.push(embedding.iter().zip(vector).map(|(x, y)| x * y).sum::<f32>() * self.meta.scale);
        }
        let index = best(&raw);
        let temperature = if self.majority.get(key) == Some(&candidates[index]) {
            self.meta.temperature_majority
        } else {
            self.meta.temperature_minority
        };
        let logits: Vec<_> = raw.iter().map(|v| v / temperature).collect();
        let probabilities = softmax(&logits, "OnePass")?;
        Ok(Some(Reading {
            form: candidates[index].clone(),
            source: "homograph",
            confidence: Some(probabilities[index]),
            variants: candidates.iter().cloned().zip(probabilities).collect(),
        }))
    }
}

impl Inference for Network {
    fn is_target(&self, key: &str) -> bool {
        self.one_pass.candidates.get(key).is_some_and(|v| v.len() > 1) || self.one_pass.morph.contains_key(key)
    }

    fn character(&self, word: &str) -> Result<Reading, String> {
        let ids = encode(word)?;
        let shape = [1i64, ids.len() as i64];
        let mut session = self.stress.lock().map_err(|_| "ruaccent2 stress lock")?;
        let outputs = session.run(ort::inputs![
            "ids" => TensorRef::from_array_view((shape, ids.as_slice())).map_err(|e| e.to_string())?,
        ]).map_err(|e| format!("ruaccent2 stress: {e}"))?;
        if outputs.len() != 2 {
            return Err("ruaccent2 stress: expected stress and yo".into());
        }
        let (s, stress) = outputs[0].try_extract_tensor::<f32>().map_err(|e| e.to_string())?;
        let (y, yo) = outputs[1].try_extract_tensor::<f32>().map_err(|e| e.to_string())?;
        if &s[..] != shape || &y[..] != shape {
            return Err(format!("ruaccent2 stress: invalid shapes {s:?} {y:?}"));
        }
        self.character.decode(word, stress, yo)
    }

    fn one_pass(&self, sentence: &str, targets: &[(Range<usize>, &str)]) -> Result<Vec<Option<Reading>>, String> {
        let sentence = sentence.replace('ё', "е").replace('Ё', "Е");
        let mut ids = vec![self.tokenizer.token_to_id("[CLS]").ok_or("OnePass: missing CLS")? as i64];
        let mut ranges = Vec::new();
        let mut cursor = 0;
        let append = |ids: &mut Vec<i64>, text: &str| -> Result<(), String> {
            let encoding = self.tokenizer.encode(text, false).map_err(|e| e.to_string())?;
            ids.extend(encoding.get_ids().iter().map(|&v| v as i64));
            Ok(())
        };
        for (span, _) in targets {
            let chunk = &sentence[cursor..span.start];
            append(&mut ids, chunk.trim_end_matches(' '))?;
            let start = ids.len();
            append(&mut ids, &sentence[span.start - usize::from(chunk.ends_with(' '))..span.end])?;
            ranges.push(start..ids.len().min(start + self.one_pass.meta.max_word));
            cursor = span.end;
        }
        append(&mut ids, &sentence[cursor..])?;
        ids.push(self.tokenizer.token_to_id("[SEP]").ok_or("OnePass: missing SEP")? as i64);
        let n = ids.len();
        if n > 512 {
            return Err(format!("OnePass: sentence exceeds 512 tokens ({n})"));
        }
        let count = targets.len();
        let attention = vec![1i64; n];
        let mut masks = vec![0i64; count * n];
        for (i, range) in ranges.into_iter().enumerate() {
            masks[i*n+range.start..i*n+range.end].fill(1);
        }
        let shape = [1i64, n as i64];
        let mut session = self.context.lock().map_err(|_| "OnePass lock")?;
        let outputs = session.run(ort::inputs![
            "input_ids" => TensorRef::from_array_view((shape, ids.as_slice())).map_err(|e| e.to_string())?,
            "attention_mask" => TensorRef::from_array_view((shape, attention.as_slice())).map_err(|e| e.to_string())?,
            "word_mask" => TensorRef::from_array_view(([count as i64, n as i64], masks.as_slice())).map_err(|e| e.to_string())?,
        ]).map_err(|e| format!("OnePass: {e}"))?;
        if outputs.len() != 2 {
            return Err("OnePass: expected context and morphology".into());
        }
        let (s, vectors) = outputs[0].try_extract_tensor::<f32>().map_err(|e| e.to_string())?;
        let (m, morph) = outputs[1].try_extract_tensor::<f32>().map_err(|e| e.to_string())?;
        let tags = self.one_pass.meta.morph_tags.len();
        if &s[..] != [count as i64, WIDTH as i64] || &m[..] != [count as i64, tags as i64] {
            return Err(format!("OnePass: invalid shapes {s:?} {m:?}"));
        }
        targets.iter().zip(vectors.chunks_exact(WIDTH)).zip(morph.chunks_exact(tags))
            .map(|(((_, key), vector), tag)| self.one_pass.resolve(key, vector, tag)).collect()
    }
}
