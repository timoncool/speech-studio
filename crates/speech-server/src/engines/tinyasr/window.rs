use dub_asr::{join_text, Segment, Word};
use serde_json::{json, Value};

const RATE: usize = 16_000;
const SPAN: usize = 20 * RATE;
const STEP: usize = RATE / 5;
const OPENING: &[char] = &['«', '“', '(', '[', '「', '‘', '‹', '"'];

#[derive(Default)]
pub(super) struct Turn {
    pcm: Vec<f32>,
    offset: u64,
    pending: usize,
    words: Vec<Word>,
    confirmed: usize,
    boundary: Vec<Word>,
}

impl Turn {
    pub(super) fn live(
        &mut self,
        pcm: &[f32],
        seal: bool,
        cancelled: &dyn Fn() -> bool,
        decode: impl FnMut(&[f32]) -> Result<Vec<Segment>, String>,
    ) -> Result<(String, Vec<Word>), String> {
        self.advance(pcm, seal, cancelled, decode)?;
        let text = join_text(self.words.iter().map(|word| word.word.as_str()));
        let words = if seal {
            std::mem::take(self).words
        } else {
            Vec::new()
        };
        Ok((text, words))
    }

    pub(super) fn dictate(
        &mut self,
        pcm: &[f32],
        seal: bool,
        cancelled: &dyn Fn() -> bool,
        decode: impl FnMut(&[f32]) -> Result<Vec<Segment>, String>,
    ) -> Result<Vec<Value>, String> {
        let previous = self.confirmed;
        let changed = self.advance(pcm, seal, cancelled, decode)?;
        if seal {
            let turn = std::mem::take(self);
            let words = &turn.words[previous..];
            return Ok(vec![json!({"type":"commit","words":words})]);
        }
        let mut events = Vec::new();
        if self.confirmed > previous {
            let words = &self.words[previous..self.confirmed];
            events.push(json!({"type":"commit","words":words}));
        }
        if changed {
            let open = &self.words[self.confirmed..];
            events.push(json!({"type":"partial","open":open,"tail":[]}));
        }
        Ok(events)
    }

    fn advance(
        &mut self,
        mut input: &[f32],
        seal: bool,
        cancelled: &dyn Fn() -> bool,
        mut decode: impl FnMut(&[f32]) -> Result<Vec<Segment>, String>,
    ) -> Result<bool, String> {
        let result = (|| {
            if cancelled() {
                return Err("cancelled".into());
            }
            if !input.iter().all(|x| (-1.0..=1.0).contains(x)) {
                return Err("invalid_audio".into());
            }
            let mut changed = false;
            loop {
                let count = input.len().min(SPAN - self.pcm.len());
                self.pcm.extend_from_slice(&input[..count]);
                input = &input[count..];
                self.pending += count;
                if self.pending >= STEP || (seal && self.pending > 0) {
                    if cancelled() {
                        return Err("cancelled".into());
                    }
                    let segments = decode(&self.pcm)?;
                    if cancelled() {
                        return Err("cancelled".into());
                    }
                    self.revise(segments)?;
                    self.pending = 0;
                    changed = true;
                }
                if input.is_empty() {
                    return Ok(changed);
                }
            }
        })();
        if result.is_err() {
            *self = Self::default();
        }
        result
    }

    fn revise(&mut self, segments: Vec<Segment>) -> Result<(), String> {
        self.words.truncate(self.confirmed);
        let limit = self.pcm.len() as f64 / RATE as f64;
        let offset = self.offset;
        let seconds = |samples: usize| (offset + samples as u64) as f64 / RATE as f64;
        let mut current: Vec<Word> = Vec::new();
        let mut last_phrase = 0;
        let mut previous = 0.0;
        let mut leading = String::new();
        let mut segments = segments.into_iter().peekable();
        while let Some(segment) = segments.next() {
            if !segment.start.is_finite()
                || !segment.end.is_finite()
                || segment.start < 0.0
                || segment.end < segment.start
                || segment.end > limit
            {
                return Err("invalid_segment".into());
            }
            let first = current.len();
            let mut opener = String::new();
            let has_text = segment.text.chars().any(char::is_alphanumeric);
            let use_span = has_text
                && !segment
                    .words
                    .iter()
                    .any(|word| word.word.chars().any(char::is_alphanumeric));
            if use_span {
                for mark in &segment.words {
                    if mark.word.trim().is_empty()
                        || !mark.start.is_finite()
                        || !mark.end.is_finite()
                        || mark.start < 0.0
                        || mark.end < mark.start
                        || mark.end > limit
                    {
                        return Err("invalid_segment".into());
                    }
                }
            }
            let words = if use_span || segment.words.is_empty() {
                vec![Word {
                    word: segment.text.clone(),
                    start: segment.start,
                    end: segment.end,
                }]
            } else {
                segment.words
            };
            for mut word in words {
                if word.word.trim().is_empty()
                    || !word.start.is_finite()
                    || !word.end.is_finite()
                    || word.start < previous
                    || word.end < word.start
                    || word.end > limit
                {
                    return Err("invalid_segment".into());
                }
                previous = word.start;
                if word.start == word.end {
                    if word.word.chars().any(char::is_alphanumeric) {
                        return Err("invalid_segment".into());
                    }
                    if current.is_empty()
                        || (first == current.len() && has_text)
                        || (word.word != "\"" && word.word.starts_with(OPENING))
                    {
                        leading.push_str(word.word.trim());
                    } else if let Some(last) = current.last_mut() {
                        last.word.push_str(word.word.trim());
                    }
                    continue;
                }
                if !leading.is_empty() {
                    if first == current.len() {
                        opener = std::mem::take(&mut leading);
                    } else {
                        word.word.insert_str(0, &leading);
                        leading.clear();
                    }
                }
                word.start = seconds(samples(word.start));
                word.end = seconds(samples(word.end));
                if word.end <= word.start {
                    return Err("invalid_segment".into());
                }
                current.push(word);
            }
            if first < current.len() {
                last_phrase = first;
                let mut start = seconds(samples(segment.start)).min(current[first].start);
                if first > 0 {
                    start = start.max(current[first - 1].start);
                }
                let mut end = seconds(samples(segment.end));
                if let Some(next) = segments.peek() {
                    end = end.min(seconds(samples(next.start.min(limit))));
                    if let Some(anchor) = next.words.first() {
                        end = end.min(seconds(samples(anchor.start.min(limit))));
                    }
                }
                align(&segment.text, &mut current, first, start, end);
                if !opener.is_empty() && !current[first].word.starts_with(&opener) {
                    current[first].word.insert_str(0, &opener);
                }
            }
        }
        if !leading.is_empty() {
            if let Some(last) = current.last_mut() {
                if !last.word.ends_with(&leading) {
                    last.word = join_text([last.word.as_str(), leading.as_str()]);
                }
            }
        }

        // Only the prefix outside the retained PCM becomes immutable. A
        // later empty revision must clear the tail, not restore the old draft.
        let resolved = reconcile(&mut self.boundary, &mut current, seconds(0));
        if current.windows(2).any(|pair| pair[0].start > pair[1].start) {
            return Err("invalid_segment".into());
        }

        // Move the cut back to the start of an overlapping group so the
        // next decode still sees the beginning of every unconfirmed word.
        let local = |time: f64| (samples(time) as u64).saturating_sub(offset) as usize;
        let full = self.pcm.len() > SPAN - STEP;
        if !resolved && !full {
            self.words.extend_from_slice(&self.boundary);
            self.words.extend(current);
            return Ok(());
        }
        self.words.append(&mut self.boundary);
        let target = SPAN - 4 * RATE;
        let mut keep = last_phrase;
        if full {
            keep = keep.max(current.partition_point(|word| local(word.start) < target));
            let trailing = self.pcm.len() - STEP;
            if let Some(edge) = current.iter().position(|word| local(word.end) >= trailing) {
                keep = keep.min(edge);
            }
        }
        let mut cut = current[..keep]
            .iter()
            .map(|w| local(w.end))
            .max()
            .unwrap_or(0);
        if full {
            cut = cut.max(target);
        }
        if let Some(next) = current.get(keep) {
            cut = cut.min(local(next.start));
            for (index, word) in current[..keep].iter().enumerate().rev() {
                if local(word.end) > cut {
                    keep = index;
                    cut = local(word.start);
                }
            }
        }
        if full && cut < STEP {
            // No gap in the entire chain. Keep every word audible on both
            // sides of the seam provisional until the next request.
            cut = target;
            if let Some(edge) = current.iter().find(|w| local(w.end) >= target) {
                let start = local(edge.start);
                if (STEP..target).contains(&start) {
                    cut = start;
                }
            }
            let replay = current.partition_point(|w| local(w.start) < cut);
            keep = current[..replay]
                .iter()
                .position(|w| local(w.end) > cut)
                .unwrap_or(replay);
            self.boundary.extend_from_slice(&current[keep..replay]);
        } else if cut == 0 {
            // A replayed word can still be revised on another poll of the
            // same PCM. Its original onset precedes this window's origin.
            self.boundary.extend(
                current
                    .iter()
                    .take_while(|word| word.start < seconds(0))
                    .cloned(),
            );
        }
        self.confirmed = self.words.len() + keep;
        self.words.extend(current);
        self.pcm.drain(..cut);
        self.offset += cut as u64;
        Ok(())
    }
}

fn samples(seconds: f64) -> usize {
    (seconds * RATE as f64).round() as usize
}

fn lexical(text: &str) -> String {
    text.chars()
        .filter(|ch| ch.is_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect()
}

// Written units own their opening and closing punctuation. Keep continuations
// such as contractions together, but retain script-specific word boundaries.
fn units(text: &str) -> Vec<&str> {
    let text = text.trim();
    let mut spans = Vec::new();
    let mut start = 0;
    let mut token = 0;
    let mut seen = false;
    for (index, ch) in text.char_indices() {
        if ch.is_whitespace() {
            token = index + ch.len_utf8();
            continue;
        }
        if !ch.is_alphanumeric() {
            continue;
        }
        if seen {
            let split = if token > start {
                token
            } else {
                let (left, right) = text.split_at(index);
                if join_text([left, right]) != text {
                    continue;
                }
                index
            };
            spans.push(text[start..split].trim());
            start = split;
        }
        seen = true;
    }
    if seen {
        spans.push(text[start..].trim());
    }
    spans
}

fn reconcile(boundary: &mut Vec<Word>, current: &mut [Word], cut: f64) -> bool {
    if boundary.iter().all(|word| word.end <= cut) {
        return true;
    }
    // Match only tokens audible in both requests. The suffix after the
    // anchor is replaceable even when the decoder changed its spelling.
    let mut best = None;
    for (index, old) in boundary.iter().enumerate() {
        let shared = current.iter().take_while(|word| word.start < old.end);
        let incoming = join_text(shared.map(|word| word.word.as_str()));
        let new: Vec<_> = units(&incoming).into_iter().map(lexical).collect();
        if new.is_empty() {
            continue;
        }
        let fields = units(&old.word);
        let mut prior: Vec<_> = fields.iter().map(|field| lexical(field)).collect();
        for next in &boundary[index + 1..] {
            prior.extend(units(&next.word).into_iter().map(lexical));
        }
        for at in 0..fields.len() {
            let suffix = &prior[at..];
            let common = suffix
                .iter()
                .zip(&new)
                .take_while(|(a, b)| a == b)
                .count();
            let completed = common + 1 == suffix.len()
                && new
                    .get(common)
                    .is_some_and(|key| key.starts_with(&suffix[common]));
            if common == 0 && !completed {
                continue;
            }
            let full = common == suffix.len() || completed;
            let rank = (common + usize::from(completed), full, index, at);
            if best.as_ref().is_none_or(|(score, _, _)| rank > *score) {
                let prefix = join_text(fields[..at].iter().copied());
                best = Some((rank, prefix, full || common < new.len()));
            }
        }
    }
    let Some(((_, _, index, _), prefix, resolved)) = best else {
        return false;
    };
    if prefix.is_empty() {
        for (prior, replay) in boundary[index..].iter().zip(current.iter_mut()) {
            if replay.start >= prior.end
                || !lexical(&replay.word).starts_with(&lexical(&prior.word))
            {
                break;
            }
            replay.start = prior.start;
        }
        boundary.truncate(index);
    } else {
        boundary[index].word = prefix;
        boundary[index].end = cut;
        boundary.truncate(index + 1);
    }
    resolved
}

fn align(text: &str, words: &mut Vec<Word>, first: usize, start: f64, end: f64) {
    let text = text.trim();
    let raw = join_text(words[first..].iter().map(|w| w.word.as_str()));
    if text.is_empty() || raw == text {
        return;
    }
    let written = lexical(text);
    let timed = lexical(&raw);
    let marks = |ch: char| !ch.is_alphanumeric() && !ch.is_whitespace();
    if written.chars().count() < timed.chars().count()
        || (written == timed && raw.chars().any(marks) && !text.chars().any(marks))
    {
        return;
    }

    let fields = units(text);
    let mut offsets = vec![0usize];
    for field in &fields {
        offsets.push(offsets.last().unwrap() + lexical(field).len());
    }
    let measured_end = words[first..].iter().map(|w| w.end).fold(end, f64::max);
    // Reserve the suffix for later measured anchors before choosing between
    // repeated occurrences using their positions in the segment.
    let mut right = written.len();
    let mut anchors = Vec::new();
    for word in words[first..].iter().rev() {
        let key = lexical(&word.word);
        if key.is_empty() {
            continue;
        }
        let Some(latest) = written[..right].rfind(key.as_str()) else {
            if written.len() > timed.len() {
                words.truncate(first);
                words.push(Word {
                    word: text.to_owned(),
                    start,
                    end: measured_end,
                });
            }
            return;
        };
        anchors.push((key, latest, word.start, word.end));
        right = latest;
    }

    let mut left = 0;
    let mut aligned: Vec<Word> = Vec::new();
    let mut field = 0;
    let mut cursor = start;
    for (key, latest, onset, finish) in anchors.into_iter().rev() {
        let expected = (onset - start) / (measured_end - start) * written.len() as f64;
        let at = written[left..latest + key.len()]
            .match_indices(key.as_str())
            .map(|(pos, _)| left + pos)
            .min_by_key(|pos| {
                let inside = offsets.binary_search(pos).is_err();
                let no_gap = *pos > left && onset <= cursor;
                (
                    inside,
                    no_gap,
                    ((*pos as f64 - expected).abs() * 1000.0) as u64,
                )
            })
            .unwrap();
        left = at + key.len();
        let begin = offsets.partition_point(|&pos| pos <= at) - 1;
        let through = offsets.partition_point(|&pos| pos < left);
        if begin < field {
            // Several timed pieces belong to one written word.
            let last = aligned.last_mut().unwrap();
            last.end = last.end.max(finish);
            if field < through {
                let extra = join_text(fields[field..through].iter().copied());
                last.word = join_text([last.word.as_str(), &extra]);
            }
        } else {
            let mut from = begin;
            if field < begin {
                if cursor < onset {
                    aligned.push(Word {
                        word: join_text(fields[field..begin].iter().copied()),
                        start: cursor,
                        end: onset,
                    });
                } else {
                    from = field;
                }
            }
            aligned.push(Word {
                word: join_text(fields[from..through].iter().copied()),
                start: onset,
                end: finish,
            });
        }
        field = through;
        cursor = cursor.max(finish);
    }
    if field < fields.len() {
        let tail = join_text(fields[field..].iter().copied());
        if cursor < end {
            aligned.push(Word {
                word: tail,
                start: cursor,
                end,
            });
        } else if let Some(last) = aligned.last_mut() {
            last.word = join_text([last.word.as_str(), &tail]);
        }
    }
    if !aligned.is_empty() {
        words.truncate(first);
        words.extend(aligned);
    }
}
