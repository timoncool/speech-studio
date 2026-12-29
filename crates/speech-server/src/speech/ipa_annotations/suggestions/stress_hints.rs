use crate::model_storage;
use serde::de::{MapAccess, Visitor, Error as _};
use serde_json::{json, Value};
use speech_ipa_proposal::{StressRu, stress_ru::Reading};
use std::{collections::{HashSet, HashMap}, io::Read, path::Path};
use unicode_normalization::UnicodeNormalization;

mod local_file;
#[cfg(test)]
mod tests;

type Failure = &'static str;

use std::sync::{Arc, LazyLock, Mutex, Weak, atomic::{AtomicBool, Ordering}};

type Target = (std::path::PathBuf, String, String);

// A newer selection from the same author window supersedes consent for the old one.
pub(in crate::speech) fn consent(workspace: &Path, pid: &str, bid: &str, enabled: bool) -> Arc<AtomicBool> {
    static ACTIVE: LazyLock<Mutex<HashMap<Target, Weak<AtomicBool>>>> = LazyLock::new(Mutex::default);
    let mut active = ACTIVE.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    active.retain(|_, owner| owner.strong_count() != 0);
    let key = (workspace.to_owned(), pid.to_owned(), bid.to_owned());
    if let Some(previous) = active.remove(&key).and_then(|weak| weak.upgrade()) {
        previous.store(false, Ordering::Release);
    }
    let current = Arc::new(AtomicBool::new(enabled));
    if enabled { active.insert(key, Arc::downgrade(&current)); }
    current
}

#[derive(Clone, Copy)]
enum Kind { Stress, Homographs, Yo }

#[derive(Clone, Copy)]
struct Pin<'a> {
    kind: Kind,
    installation: &'static str,
    id: &'static str,
    version: &'static str,
    license: &'static str,
    path: &'static str,
    size: u64,
    sha: &'a str,
}

const RU_VERSION: &str = "b78ae5ea1e62beaf138bed1865cd8c3b0b5ca855";
const PINS: [Pin; 3] = [
    Pin {
        kind: Kind::Stress, installation: "ipa-stress-ru", id: "uccharan_stress_ru",
        version: "1.2.2", license: "CC-BY-SA-4.0", path: "uccharan/stress-ru.ucd",
        size: 5_523_390, sha: "20eb24d983ce75ffe6bef09a872d777ae74a4f3ec5987ae241e750e512530daa",
    },
    Pin {
        kind: Kind::Homographs, installation: "ipa-ruaccent-homographs", id: "ruaccent_homographs",
        version: RU_VERSION, license: "MIT", path: "ruaccent/dictionary/omographs.json.gz",
        size: 219_047, sha: "04a9e81c68d65f65ba493fe0110f99e79087548c2beeec3032e2b66e28706f36",
    },
    Pin {
        kind: Kind::Yo, installation: "ipa-ruaccent-yo-homographs", id: "ruaccent_yo_homographs",
        version: RU_VERSION, license: "MIT", path: "ruaccent/dictionary/yo_homographs.json.gz",
        size: 5747, sha: "c4ee777bbbab87f9eac838f370ad92974e079d02b21903e480c54b5f0c8c60d1",
    },
];

const VOWELS: &str = "аеёиоуыэюя";
type Matches = HashMap<String, Vec<Reading>>;

fn reading(word: &str, form: &str) -> Result<Reading, Failure> {
    let mut yo = Vec::new();
    let mut stress = None;
    let mut vowels = 0;
    let mut letters = word.chars();
    let mut plus = false;
    for c in form.chars() {
        if c == '+' {
            if plus || stress.is_some() { return Err("invalid_record"); }
            plus = true;
            continue;
        }
        if letters.next() != Some(if c == 'ё' { 'е' } else { c }) { return Err("invalid_record"); }
        if plus {
            if !VOWELS.contains(c) { return Err("invalid_record"); }
            stress = Some(vowels);
            plus = false;
        }
        if c == 'ё' { yo.push(vowels); }
        if VOWELS.contains(c) { vowels += 1; }
    }
    if plus || letters.next().is_some() { return Err("invalid_record"); }
    let vowel = stress.or_else(|| yo.first().copied()).ok_or("invalid_record")?;
    Ok(Reading { vowel, yo })
}

struct Dictionary<'a> {
    words: &'a HashSet<String>,
    kind: Kind,
}

impl<'de> Visitor<'de> for Dictionary<'_> {
    type Value = Matches;

    fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str("dictionary")
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Matches, A::Error> {
        let mut seen = HashSet::new();
        let mut matches = Matches::new();
        while let Some(key) = map.next_key::<String>()? {
            if key.is_empty() || key.len() > 256 || seen.len() >= 100_000 || !seen.insert(key.clone()) {
                return Err(A::Error::custom("invalid_key"));
            }
            let forms = match self.kind {
                Kind::Yo => vec![map.next_value::<String>()?],
                Kind::Homographs => map.next_value::<Vec<String>>()?,
                Kind::Stress => return Err(A::Error::custom("invalid_kind")),
            };
            if forms.is_empty() || forms.len() > 32 || forms.iter().any(|s| s.is_empty() || s.len() > 256) {
                return Err(A::Error::custom("invalid_forms"));
            }
            let word = key.replace('ё', "е");
            if !self.words.contains(&word) { continue; }
            let readings = matches.entry(word.clone()).or_default();
            for form in forms {
                if matches!(self.kind, Kind::Yo) && (!form.contains('ё') || form.contains('+')) {
                    return Err(A::Error::custom("invalid_yo"));
                }
                let variant = reading(&word, &form).map_err(A::Error::custom)?;
                if !readings.contains(&variant) { readings.push(variant); }
            }
        }
        if seen.is_empty() { return Err(A::Error::custom("empty_dictionary")); }
        Ok(matches)
    }
}

fn licensed(image: &[u8], license: &str) -> Option<bool> {
    let number = |bytes: &[u8]| Some(u32::from_le_bytes(bytes.try_into().ok()?) as usize);
    let count = number(image.get(4..8)?)?;
    if count > 64 { return None; }
    let meta = image.get(8..8 + count * 12)?.chunks_exact(12).find(|s| s.starts_with(b"META"))?;
    let start = number(&meta[4..8])?;
    let size = number(&meta[8..])?;
    let text = std::str::from_utf8(image.get(start..start.checked_add(size)?)?).ok()?;
    Some(text.lines().filter_map(|s| s.strip_prefix("license=")).eq([license]))
}

fn decode(pin: &Pin, bytes: Vec<u8>, words: &HashSet<String>, check: &impl Fn() -> Result<(), Failure>) -> Result<Matches, Failure> {
    if matches!(pin.kind, Kind::Stress) {
        if licensed(&bytes, pin.license) != Some(true) { return Err("contract_unverified"); }
        let data = StressRu::from_verified_image(bytes).map_err(|_| "invalid_image")?;
        let mut matches = Matches::new();
        for word in words {
            check()?;
            let variants = data.lookup(word).map_err(|_| "invalid_record")?;
            if variants.len() > 32 { return Err("invalid_record"); }
            matches.insert(word.clone(), variants);
        }
        return Ok(matches);
    }
    const LIMIT: usize = 4 << 20;
    let mut decoder = flate2::bufread::GzDecoder::new(bytes.as_slice());
    let mut plain = Vec::new();
    let mut buffer = [0u8; 32768];
    loop {
        check()?;
        let available = buffer.len().min(LIMIT + 1 - plain.len());
        let n = decoder.read(&mut buffer[..available]).map_err(|_| "invalid_gzip")?;
        if n == 0 { break; }
        if plain.len() + n > LIMIT { return Err("expanded_limit"); }
        plain.extend_from_slice(&buffer[..n]);
    }
    if !decoder.into_inner().is_empty() { return Err("trailing_data"); }
    let mut input = serde_json::Deserializer::from_slice(&plain);
    let result = serde::Deserializer::deserialize_map(&mut input, Dictionary { words, kind: pin.kind })
        .map_err(|_| "invalid_dictionary")?;
    input.end().map_err(|_| "trailing_data")?;
    Ok(result)
}

struct Occurrence {
    index: usize,
    word: String,
    marks: Vec<usize>,
    yo: Vec<usize>,
}

fn occurrence(index: usize, piece: &Value, request: &super::Request) -> Option<Occurrence> {
    if matches!(piece["class"].as_str()?, "protected" | "gap") { return None; }
    let mut word = String::new();
    let mut marks = Vec::new();
    let mut yo = Vec::new();
    let mut vowels = 0usize;
    for c in piece["source"].as_str()?.to_lowercase().nfc() {
        match c {
            '+' => marks.push(vowels),
            '\u{301}' => marks.push(vowels.checked_sub(1)?),
            'а'..='я' | 'ё' | '-' => {
                if c == 'ё' { yo.push(vowels); marks.push(vowels); }
                if VOWELS.contains(c) { vowels += 1; }
                word.push(if c == 'ё' { 'е' } else { c });
            }
            _ => return None,
        }
    }
    if vowels == 0 || word.len() > 96 { return None; }
    for choice in &request.choices {
        if piece["start"] == choice.start && piece["end"] == choice.end { marks.push(choice.vowel); }
    }
    Some(Occurrence { index, word, marks, yo })
}

pub(in crate::speech) fn attach(
    repo: &Path, models: &Path, request: &super::Request, reply: &mut Value,
    check: impl Fn() -> Result<(), Failure>,
) -> Result<(), Failure> {
    if !request.include_local_stress_hints { return Ok(()); }
    collect(repo, models, request, reply, &PINS, check)
}

fn collect(
    repo: &Path, models: &Path, request: &super::Request, reply: &mut Value, pins: &[Pin],
    check: impl Fn() -> Result<(), Failure>,
) -> Result<(), Failure> {
    let pieces = reply["pieces"].as_array_mut().ok_or("invalid_reply")?;
    let occurrences: Vec<_> = pieces.iter().enumerate().filter_map(|(i,p)| occurrence(i,p,request)).collect();
    let words = occurrences.iter().map(|o| o.word.clone()).collect::<HashSet<_>>();
    check()?;
    let root = model_storage::reading_root(repo, models).map_err(|error| {
        if error.downcast_ref::<std::io::Error>().is_some_and(|e| e.kind() == std::io::ErrorKind::NotFound) {
            "input_missing"
        } else { "input_unavailable" }
    });
    let mut sources = Vec::new();
    for pin in pins {
        check()?;
        let result = root.as_ref().map_err(|e| *e)
            .and_then(|root| local_file::read(root, pin, &check))
            .and_then(|bytes| decode(pin, bytes, &words, &check));
        if let Err(reason @ ("request_expired" | "storage_changed" | crate::app::PROJECT_CHANGED)) = result {
            return Err(reason);
        }
        check()?;
        let reason = result.as_ref().err();
        sources.push(json!({"id":pin.id,"installation":pin.installation,"version":pin.version,
            "license":pin.license,"sha256":pin.sha,"size":pin.size,"reason":reason,
            "status":if reason.is_some() {"unavailable"} else {"verified"}}));
        if let Ok(matches) = result {
            for item in &occurrences {
                let Some(variants) = matches.get(&item.word) else { continue };
                let piece = &mut pieces[item.index];
                for variant in variants {
                    let hints = piece["local_stress_hints"].as_array();
                    let conflict = piece["class"] == "conflict"
                        || item.marks.iter().any(|&m| m != variant.vowel)
                        || item.yo.iter().any(|m| !variant.yo.contains(m))
                        || hints.is_some_and(|list| list.iter().any(|r| r["vowel"] != variant.vowel || r["yo"] != json!(variant.yo)))
                        || piece["options"].as_array().is_some_and(|opts| !opts.is_empty()
                            && !opts.iter().any(|o| o["vowel"] == variant.vowel));
                    if conflict { piece["local_stress_conflict"] = json!(true); }
                    if piece["local_stress_hints"].is_null() { piece["local_stress_hints"] = json!([]); }
                    piece["local_stress_hints"].as_array_mut().ok_or("invalid_reply")?
                        .push(json!({"id":pin.id,"vowel":variant.vowel,"yo":variant.yo}));
                }
            }
        }
    }
    check()?;
    if let Ok(root) = root {
        if model_storage::reading_root(repo, models).map_err(|_| "input_changed")? != root {
            return Err("input_changed");
        }
    }
    reply["local_stress_sources"] = Value::Array(sources);
    Ok(())
}
