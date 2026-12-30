use std::collections::HashMap;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::sync::{Arc, Mutex};

use serde::Deserialize;
use serde_json::{json, Value};

use super::sp;

#[derive(Default)]
pub(in crate::speech) struct NativeFrames {
    pub issued: u64,
    pub played: u64,
    pub reported: u64,
}

impl NativeFrames {
    pub(in crate::speech) fn confirm(&mut self, cumulative: u64) -> Result<(), String> {
        if cumulative < self.played || cumulative > self.issued {
            return Err("invalid_played_frames".into());
        }
        self.played = cumulative;
        Ok(())
    }
}

#[derive(Clone, Copy, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub(super) enum End {
    Progress,
    Finished,
    Interrupted,
}

pub(super) struct Receipt {
    pub attempt: u64,
    pub from: usize,
    pub to: usize,
    pub end: End,
}

pub(in crate::speech) struct Session {
    pub(super) generation: String,
    blocks: Mutex<HashMap<String, Arc<Mutex<Playback>>>>,
}

fn fingerprint(text: &str) -> u64 {
    let mut hash = DefaultHasher::new();
    text.hash(&mut hash);
    hash.finish()
}

impl Session {
    pub(super) fn new(generation: String) -> Self {
        Self { generation, blocks: Mutex::default() }
    }

    pub(super) fn register(&self, ids: &[String], phrases: &[String]) {
        let mut blocks = self.blocks.lock().unwrap_or_else(|p| p.into_inner());
        for (id, text) in ids.iter().zip(phrases) {
            let playback = Playback { text_hash: fingerprint(text), ..Default::default() };
            blocks.insert(id.clone(), Arc::new(Mutex::new(playback)));
        }
    }

    pub(super) fn block(&self, id: &str) -> Option<Arc<Mutex<Playback>>> {
        self.blocks.lock().unwrap_or_else(|p| p.into_inner()).get(id).cloned()
    }

    pub(super) fn state(&self, block: &sp::Block) -> Option<Value> {
        let track = self.block(&block.id)?;
        let playback = track.lock().unwrap_or_else(|p| p.into_inner());
        (playback.attempt != 0 && playback.text_hash == fingerprint(&block.text)).then(|| playback.state(&block.text))
    }

    pub(super) fn confirm(&self, block: &sp::Block, player: u64, receipt: Receipt) -> Option<Value> {
        let track = self.block(&block.id)?;
        let mut playback = track.lock().unwrap_or_else(|p| p.into_inner());
        if playback.text_hash != fingerprint(&block.text) {
            return None;
        }
        playback.accept(player, receipt)?;
        Some(playback.state(&block.text))
    }
}

#[derive(Default)]
pub(in crate::speech) struct Playback {
    text_hash: u64,
    attempt: u64,
    player: Option<u64>,
    issued_from: usize,
    issued_to: usize,
    first_sound: Option<usize>,
    finished: bool,
    // A late listener can confirm a suffix, but it can never turn that suffix into a prefix.
    confirmed: Option<(usize, usize, End)>,
}

impl Playback {
    pub(in crate::speech) fn begin(&mut self, attempt: u64, player: Option<u64>) {
        if attempt > self.attempt {
            *self = Self { text_hash: self.text_hash, attempt, player, ..Default::default() };
        }
    }

    pub(in crate::speech) fn rewind(&mut self, old: u64, attempt: u64, at: usize) {
        if self.attempt != old {
            return;
        }
        self.attempt = attempt;
        self.finished = false;
        self.issued_to = self.issued_to.min(at);
        self.issued_from = self.issued_from.min(self.issued_to);
        self.first_sound = self.first_sound.filter(|&position| position < at);
        self.confirmed = self.confirmed.and_then(|(from, to, _)| {
            (from < to.min(at)).then_some((from, to.min(at), End::Progress))
        });
    }

    pub(in crate::speech) fn issued(&mut self, attempt: u64, player: u64, from: usize, samples: &[f32]) {
        if self.attempt != attempt {
            return;
        }
        if self.player != Some(player) {
            self.player = Some(player);
            self.confirmed = None;
            self.issued_from = from;
        } else if from != self.issued_to {
            self.issued_from = from;
        }
        self.issued_to = from + samples.len();
        if self.first_sound.is_none() {
            self.first_sound = samples.iter().position(|s| s.is_finite() && *s != 0.0).map(|i| from + i);
        }
    }

    pub(in crate::speech) fn finish(&mut self, attempt: u64, frames: usize, ok: bool) {
        if self.attempt == attempt {
            self.finished = ok && self.issued_to == frames && self.first_sound.is_some();
        }
    }

    fn accept(&mut self, player: u64, receipt: Receipt) -> Option<()> {
        let Receipt { attempt, from, to, end } = receipt;
        if self.attempt != attempt || self.player != Some(player) || from > to
            || from < self.issued_from || to > self.issued_to
            || (end == End::Finished && (!self.finished || to != self.issued_to))
            || (end == End::Progress && from == to)
        {
            return None;
        }
        let start = match self.confirmed {
            Some((start, cursor, previous)) => {
                if from >= start && to <= cursor {
                    if to < cursor || end == End::Progress || previous == end {
                        return Some(());
                    }
                } else if from != cursor {
                    return None;
                }
                if previous == End::Finished {
                    return None;
                }
                start
            }
            None if from == to && from != 0 => return None,
            None => from,
        };
        self.confirmed = Some((start, to, end));
        Some(())
    }

    fn state(&self, text: &str) -> Value {
        let frames = match self.confirmed {
            Some((0, to, _)) => to,
            _ => 0,
        };
        let status = match self.confirmed {
            None => "unknown",
            Some((_, _, End::Interrupted)) => "interrupted",
            Some((0, _, End::Finished)) => "complete",
            Some(_) => "partial",
        };
        // Take timings are not word boundaries on this attempt's pause-gated stream.
        let prefix = if status == "complete" { text } else { "" };
        json!({ "attempt": self.attempt, "frames": frames, "status": status, "prefix": prefix })
    }
}
