use serde::Deserialize;
use serde_json::Value;

#[derive(Default)]
pub(crate) struct Parts {
    pub(crate) committed: String,
    pub(crate) open: String,
    pub(crate) tail: String,
    confirmed: Vec<Piece>,
}

#[derive(Deserialize, PartialEq)]
struct Piece {
    #[serde(alias = "word")]
    text: String,
    start: f64,
    end: f64,
    #[serde(default)]
    join: bool,
}

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "lowercase")]
enum Event {
    Partial { open: Vec<Piece>, tail: Vec<Piece> },
    Commit { words: Vec<Piece> },
    Replace { words: Vec<Piece> },
}

fn fragment(previous: &str, words: &[Piece]) -> String {
    let mut pieces: Vec<String> = Vec::new();
    for word in words {
        if word.join {
            if let Some(last) = pieces.last_mut() {
                last.push_str(&word.text);
                continue;
            }
        }
        pieces.push(word.text.clone());
    }
    let mut part = dub_asr::join_text(pieces.iter().map(String::as_str));
    if !words.first().is_some_and(|word| word.join)
        && !previous.is_empty()
        && dub_asr::join_text([previous, &part]).len() > previous.len() + part.len()
    {
        part.insert(0, ' ');
    }
    part
}

impl Parts {
    pub(crate) fn apply(&mut self, events: Vec<Value>, samples: u64) -> Result<(), &'static str> {
        let limit = samples as f64 / 16_000.0;
        for value in events {
            let event: Event = serde_json::from_value(value).map_err(|_| "invalid_event")?;
            let (first, second): (&[Piece], &[Piece]) = match &event {
                Event::Partial { open, tail } => (open, tail),
                Event::Commit { words } | Event::Replace { words } => (words, &[]),
            };
            let mut start = 0.0;
            for word in first.iter().chain(second) {
                if word.text.trim().is_empty()
                    || !word.start.is_finite()
                    || !word.end.is_finite()
                    || word.start < start
                    || word.end < word.start
                    || word.end > limit + 1e-9
                {
                    return Err("invalid_segment");
                }
                start = word.start;
            }
            match event {
                Event::Partial { open, tail } => {
                    self.open = fragment(&self.committed, &open);
                    let before = if self.open.is_empty() {
                        &self.committed
                    } else {
                        self.open.trim_start()
                    };
                    self.tail = fragment(before, &tail);
                    continue;
                }
                Event::Commit { words } => {
                    let overlap = words.first().map_or(0, |first| {
                        if self.confirmed.last().is_some_and(|w| w.end <= first.start) {
                            return 0;
                        }
                        let index = self.confirmed.partition_point(|w| w.start < first.start);
                        self.confirmed.len() - index
                    });
                    if overlap > 0
                        && !words.starts_with(&self.confirmed[self.confirmed.len() - overlap..])
                    {
                        return Err("invalid_commit");
                    }
                    let next = fragment(&self.committed, &words[overlap..]);
                    self.committed.push_str(&next);
                    self.confirmed.extend(words.into_iter().skip(overlap));
                }
                Event::Replace { words } => {
                    self.committed = fragment("", &words);
                    self.confirmed = words;
                }
            }
            self.open.clear();
            self.tail.clear();
        }
        Ok(())
    }
}
