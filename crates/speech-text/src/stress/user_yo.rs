use std::collections::{hash_map::Entry, HashMap};
use std::io::{BufReader, ErrorKind};
use std::path::Path;

use serde::de::{Error, MapAccess, Visitor};
use serde::Deserializer;

use super::{is_cyr, lower};

#[derive(Default)]
pub(super) struct UserYo {
    // Сравнение по содержимому замечает замену с теми же размером и временем записи.
    compressed: Option<Vec<u8>>,
    pub(super) words: HashMap<Box<str>, Box<str>>,
}

impl UserYo {
    pub(super) fn refresh(&self, root: &Path) -> Result<Option<Self>, String> {
        let path = root.join("user/yo_words.json.gz");
        let compressed = match std::fs::read(&path) {
            Ok(bytes) => bytes,
            Err(e) if e.kind() == ErrorKind::NotFound => {
                return Ok(self.compressed.is_some().then(Self::default));
            }
            Err(e) => return Err(format!("{}: {e}", path.display())),
        };
        if self.compressed.as_ref() == Some(&compressed) {
            return Ok(None);
        }
        // У serde_json чтение побайтовое: буфер нужен именно после распаковки.
        // end() дочитывает все части gzip до EOF, включая проверку последнего CRC.
        let decoded = flate2::read::MultiGzDecoder::new(compressed.as_slice());
        let mut reader = serde_json::Deserializer::from_reader(BufReader::new(decoded));
        let words = reader.deserialize_map(Forms)
            .and_then(|words| reader.end().map(|_| words))
            .map_err(|e| format!("{}: {e}", path.display()))?;
        Ok(Some(Self { compressed: Some(compressed), words }))
    }
}

// Дубликаты JSON-ключей нельзя терять при сборке HashMap.
struct Forms;

fn normalized(s: String) -> Result<Box<str>, String> {
    if s.chars().all(|c| matches!(c, 'а'..='я' | 'ё')) {
        Ok(s.into_boxed_str())
    } else if s.chars().all(is_cyr) {
        Ok(lower(&s).into_boxed_str())
    } else {
        Err(s)
    }
}

impl<'de> Visitor<'de> for Forms {
    type Value = HashMap<Box<str>, Box<str>>;

    fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("an object mapping Russian words to their ё forms")
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
        let mut words = HashMap::new();
        while let Some((key, value)) = map.next_entry::<String, String>()? {
            let invalid = |key: &str| A::Error::custom(format!("invalid ё form for {key:?}: expected only е → ё"));
            let word = normalized(key).map_err(|key| invalid(&key))?;
            let form = normalized(value).map_err(|_| invalid(&word))?;
            if !form.contains('ё')
                || !form.chars().map(|c| if c == 'ё' { 'е' } else { c }).eq(word.chars())
            {
                return Err(invalid(&word));
            }
            match words.entry(word) {
                Entry::Vacant(entry) => { entry.insert(form); }
                Entry::Occupied(entry) => {
                    return Err(A::Error::custom(format!("duplicate ё entry for {:?}", entry.key())));
                }
            }
        }
        Ok(words)
    }
}
