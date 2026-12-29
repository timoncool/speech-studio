use std::collections::HashMap;
use std::io::{ErrorKind, Read};
use std::path::Path;

use serde::de::{Error, MapAccess, Visitor};
use serde::Deserializer;

use super::{is_cyr, lower};

#[derive(Default)]
pub(super) struct UserYo {
    // Сравнение по содержимому замечает замену с теми же размером и временем записи.
    compressed: Option<Vec<u8>>,
    pub(super) words: HashMap<String, String>,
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
        let mut json = Vec::new();
        flate2::read::MultiGzDecoder::new(compressed.as_slice())
            .read_to_end(&mut json)
            .map_err(|e| format!("{}: {e}", path.display()))?;
        let mut reader = serde_json::Deserializer::from_slice(&json);
        let words = reader.deserialize_map(Forms)
            .and_then(|words| reader.end().map(|_| words))
            .map_err(|e| format!("{}: {e}", path.display()))?;
        Ok(Some(Self { compressed: Some(compressed), words }))
    }
}

// Дубликаты JSON-ключей нельзя терять при сборке HashMap.
struct Forms;

impl<'de> Visitor<'de> for Forms {
    type Value = HashMap<String, String>;

    fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("an object mapping Russian words to their ё forms")
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
        let mut words = HashMap::new();
        while let Some((key, value)) = map.next_entry::<String, String>()? {
            let word = lower(&key);
            let form = lower(&value);
            if !key.chars().all(is_cyr) || !value.chars().all(is_cyr)
                || !form.contains('ё') || form.replace('ё', "е") != word
            {
                return Err(A::Error::custom(format!("invalid ё form for {key:?}: expected only е → ё")));
            }
            if words.insert(word, form).is_some() {
                return Err(A::Error::custom(format!("duplicate ё entry for {key:?}")));
            }
        }
        Ok(words)
    }
}
