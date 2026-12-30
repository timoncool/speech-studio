//! API 10 dictation keeps the re-decoded phrase and the greedy tail distinct.
use super::native::{text, words, Event, Word};
use serde_json::Value;

#[derive(Default)]
pub(crate) struct Parts {
    pub(crate) committed: String,
    pub(crate) open: String,
    pub(crate) tail: String,
}

// Separators belong to the incoming fragment. Respect native continuations
// and use the same punctuation and script rules as file recognition.
fn fragment(previous: &str, raw: Vec<Word>, samples: u64) -> Result<String, &'static str> {
    let join = raw.first().is_some_and(|w| w.join);
    let mut part = text(&words(raw, 0..samples)?);
    if !join && !previous.is_empty()
        && dub_asr::join_text([previous, &part]).len() > previous.len() + part.len()
    {
        part.insert(0, ' ');
    }
    Ok(part)
}

impl Parts {
    pub(crate) fn apply(&mut self, events: Vec<Value>, samples: u64) -> Result<(), &'static str> {
        for value in events {
            match serde_json::from_value(value).map_err(|_| "invalid_event")? {
                Event::Partial { open, tail } => {
                    self.open = fragment(&self.committed, open, samples)?;
                    let before = if self.open.is_empty() { &self.committed } else { self.open.trim_start() };
                    self.tail = fragment(before, tail, samples)?;
                }
                Event::Commit { words } => {
                    let next = fragment(&self.committed, words, samples)?;
                    self.committed.push_str(&next);
                    self.open.clear();
                    self.tail.clear();
                }
                Event::Replace { words } => {
                    self.committed = fragment("", words, samples)?;
                    self.open.clear();
                    self.tail.clear();
                }
                Event::Eou { at, p } if at.is_finite() && at >= 0.0 && (0.0..=1.0).contains(&p) => {}
                Event::Eou { .. } => return Err("invalid_event"),
            }
        }
        Ok(())
    }
}
