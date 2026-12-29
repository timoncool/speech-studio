use super::project::SpeechProject;
use crate::performance::types::{digest, scalar_slice};
use crate::platform::workspace::is_pid;
use regex::Regex;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::sync::LazyLock;

#[cfg(test)]
mod tests;

#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Notes {
    version: u8,
    pid: String,
    entries: Vec<Note>,
}

impl std::fmt::Debug for Notes {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Notes(<private>)")
    }
}

pub(super) fn deserialize<'de, D: serde::Deserializer<'de>>(input: D) -> Result<Option<Notes>, D::Error> {
    Notes::deserialize(input).map(Some).map_err(|_| serde::de::Error::custom("invalid ipa_annotations"))
}

#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Note {
    pub id: String,
    pub source: Occurrence,
    pub ipa: String,
    pub stale: bool,
}

#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Occurrence {
    pub block_id: String,
    pub digest: String,
    pub from: u32,
    pub to: u32,
    pub expected: String,
}

fn boundary(left: &str, right: &str) -> bool {
    if left.is_empty() || right.is_empty() { return true; }
    static JOIN: LazyLock<Regex> = LazyLock::new(|| Regex::new(concat!(
        r"(?s:\r\n|.[\p{gcb=Extend}\p{gcb=SpacingMark}\p{gcb=ZWJ}]|[\p{gcb=Prepend}\p{gcb=ZWJ}].|",
        r"\p{gcb=L}[\p{gcb=L}\p{gcb=V}\p{gcb=LV}\p{gcb=LVT}]|",
        r"[\p{gcb=LV}\p{gcb=V}][\p{gcb=V}\p{gcb=T}]|[\p{gcb=LVT}\p{gcb=T}]\p{gcb=T})"
    )).expect("grapheme continuation"));
    static LINKER: LazyLock<Regex> = LazyLock::new(|| Regex::new(
        r"[\u094D\u09CD\u0ACD\u0B4D\u0C4D\u0D4D]\p{gcb=Extend}*\z"
    ).expect("Indic linker"));
    let before = left.chars().next_back().unwrap();
    let after = right.chars().next().unwrap();
    let pair = format!("{before}{after}");
    if JOIN.is_match(&pair) || crate::text::markup::STRESS.is_match(&pair)
        || (after.is_alphabetic() && LINKER.is_match(left))
    {
        return false;
    }
    let regional = '\u{1f1e6}'..='\u{1f1ff}';
    !regional.contains(&after) || left.chars().rev().take_while(|c| regional.contains(c)).count() % 2 == 0
}

impl Occurrence {
    fn check_shape(&self) -> Result<(), String> {
        if self.block_id.trim().is_empty() || self.digest.len() != 64
            || !self.digest.bytes().all(|b| b.is_ascii_digit() || matches!(b, b'a'..=b'f'))
            || self.expected.trim().is_empty() || self.from >= self.to
            || self.expected.chars().count() != (self.to - self.from) as usize
        {
            return Err("invalid IPA occurrence".into());
        }
        Ok(())
    }

    fn check_text(&self, text: &str) -> Result<(), String> {
        let selected = scalar_slice(text, [self.from, self.to]).map_err(|_| "invalid IPA range")?;
        if selected != self.expected { return Err("IPA occurrence mismatch".into()); }
        let start = scalar_slice(text, [0, self.from]).map_err(|_| "invalid IPA start")?.len();
        let end = start + selected.len();
        if !boundary(&text[..start], &text[start..]) || !boundary(&text[..end], &text[end..]) {
            return Err("IPA range splits a grapheme".into());
        }
        Ok(())
    }

    pub(super) fn check(&self, book: &SpeechProject) -> Result<(), String> {
        self.check_shape()?;
        let mut blocks = book.blocks().filter(|b| b.id == self.block_id);
        let block = blocks.next().ok_or("missing IPA block")?;
        if blocks.next().is_some() || digest(&block.text) != self.digest {
            return Err("ambiguous or stale IPA source".into());
        }
        self.check_text(&block.text)
    }
}

impl Notes {
    pub(super) fn check_document(&self, book: &SpeechProject) -> Result<(), String> {
        if self.version != 1 || !is_pid(&self.pid) || self.entries.is_empty() {
            return Err("invalid ipa_annotations identity or version".into());
        }
        let mut ids = HashSet::new();
        let mut ranges = HashSet::new();
        for note in &self.entries {
            if !is_pid(&note.id) || !ids.insert(&note.id) || note.ipa.trim().is_empty() {
                return Err("invalid IPA note".into());
            }
            let source = &note.source;
            if note.stale {
                source.check_shape()?;
            } else {
                source.check(book)?;
                if !ranges.insert((&source.block_id, source.from, source.to)) {
                    return Err("duplicate IPA occurrence".into());
                }
            }
        }
        Ok(())
    }

    // Only already validated, locked entries can become stale. Returning to
    // the same bytes later must not silently authorize the old binding.
    pub(super) fn reconcile(&mut self, book: &SpeechProject) {
        let blocks: HashMap<_, _> = book.blocks().map(|b| (&b.id, &b.text)).collect();
        for note in self.entries.iter_mut().filter(|n| !n.stale) {
            note.stale = blocks.get(&note.source.block_id).is_none_or(|text| digest(text) != note.source.digest);
        }
    }
}

pub(super) fn validate(pid: &str, book: &SpeechProject) -> Result<(), String> {
    if let Some(notes) = &book.ipa_annotations {
        if notes.pid != pid { return Err("foreign IPA project".into()); }
        notes.check_document(book)?;
    }
    Ok(())
}

pub(super) fn current<'a>(pid: &str, book: &'a SpeechProject, block: &str) -> Result<Vec<&'a Note>, String> {
    validate(pid, book)?;
    Ok(book.ipa_annotations.iter().flat_map(|notes| &notes.entries)
        .filter(|note| !note.stale && note.source.block_id == block).collect())
}

pub(super) enum Change {
    Create { source: Occurrence, ipa: String },
    Rebind { id: String, source: Occurrence, ipa: String },
    Remove { id: String },
}

impl Change {
    pub(super) fn apply(self, pid: &str, book: &mut SpeechProject) -> Result<String, String> {
        validate(pid, book)?;
        let mut notes = book.ipa_annotations.clone().unwrap_or_else(|| Notes {
            version: 1, pid: pid.into(), entries: Vec::new(),
        });
        let id = match self {
            Self::Create { source, ipa } => {
                let id = crate::platform::ids::new_id();
                notes.entries.push(Note { id: id.clone(), source, ipa, stale: false });
                id
            }
            Self::Rebind { id, source, ipa } => {
                let note = notes.entries.iter_mut().find(|n| n.id == id).ok_or("missing IPA note")?;
                if note.source.block_id != source.block_id { return Err("wrong IPA block".into()); }
                *note = Note { id: id.clone(), source, ipa, stale: false };
                id
            }
            Self::Remove { id } => {
                let index = notes.entries.iter().position(|n| n.id == id).ok_or("missing IPA note")?;
                notes.entries.remove(index);
                id
            }
        };
        if notes.entries.is_empty() {
            book.ipa_annotations = None;
        } else {
            notes.check_document(book)?;
            book.ipa_annotations = Some(notes);
        }
        Ok(id)
    }
}
