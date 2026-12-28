use std::ops::Range;
use std::sync::Arc;

use super::{Adapter, Ignored, Opts, Prepared, Stressed, markup, pron_dict};

#[derive(Debug)]
pub struct Span {
    pub src: Range<usize>,
    pub dst: Range<usize>,
    pub rule: Arc<str>,
    pub owner: Option<Range<usize>>,
}

#[derive(Debug)]
pub struct Transition {
    pub input: String,
    pub output: String,
    pub spans: Vec<Span>,
}

#[derive(Debug)]
pub struct Trace {
    pub manual_stress: bool,
    pub sn: Transition,
    pub nu: Transition,
    pub ue: Transition,
    pub prepared: Prepared,
}

#[derive(Clone)]
struct Origin {
    src: Range<usize>,
    rule: Arc<str>,
    owner: Option<Range<usize>>,
}

// Regex captures and dictionary segments address bytes. Each byte carries the
// complete scalar interval that produced it, even through a second replacement.
#[derive(Default)]
pub(super) struct Origins {
    bytes: Vec<Origin>,
    error: Option<String>,
    spoken: Vec<Origin>,
}

impl Origins {
    fn new(text: &str) -> Self {
        let copy: Arc<str> = "copy".into();
        let mut map = Self::default();
        for (i, ch) in text.chars().enumerate() {
            let origin = Origin { src: i..i + 1, rule: copy.clone(), owner: None };
            map.bytes.extend(std::iter::repeat_n(origin, ch.len_utf8()));
        }
        map
    }

    pub(super) fn replace(&mut self, edits: &[(Range<usize>, usize)], rule: &str) {
        if self.error.is_some() || edits.is_empty() {
            return;
        }
        let mut next = Vec::new();
        let mut last = 0;
        let rule: Arc<str> = rule.into();
        for (range, len) in edits {
            next.extend_from_slice(&self.bytes[last..range.start]);
            let src = self.bytes[range.start].src.start..self.bytes[range.end - 1].src.end;
            next.extend(std::iter::repeat_n(Origin { src, rule: rule.clone(), owner: None }, *len));
            last = range.end;
        }
        next.extend_from_slice(&self.bytes[last..]);
        self.bytes = next;
    }

    pub(super) fn ssml(&mut self, source: &str, output: &str, hits: &[crate::ssml::Hit]) {
        if source == output {
            return;
        }
        let mut current = source.to_owned();
        for rule in ["sub", "say-as", "prosody", "break"] {
            let mut layer = hits.iter().filter(|h| h.rule == rule).peekable();
            if layer.peek().is_none() {
                continue;
            }
            let mut next = String::new();
            let mut edits = Vec::new();
            let mut cursor = 0;
            while cursor < current.len() {
                let tail = &current[cursor..];
                if let Some(hit) = layer.peek().filter(|h| tail.starts_with(&h.from)) {
                    let end = cursor + hit.from.len();
                    if rule == "break" {
                        let pause = format!(" {} ", hit.to);
                        edits.push((cursor..end, pause.len()));
                        next.push_str(&pause);
                    } else {
                        let open = hit.from.find('>').expect("SSML opening") + 1;
                        let close = hit.from.rfind('<').expect("SSML closing");
                        if rule == "prosody" {
                            let prefix = hit.to.find(']').expect("rate") + 1;
                            edits.push((cursor..cursor + open, prefix));
                            edits.push((cursor + close..end, "[rate:1]".len()));
                        } else if open < close {
                            edits.push((cursor..cursor + open, 0));
                            edits.push((cursor + open..cursor + close, hit.to.len()));
                            edits.push((cursor + close..end, 0));
                        } else {
                            edits.push((cursor..end, hit.to.len()));
                        }
                        next.push_str(&hit.to);
                    }
                    cursor = end;
                    layer.next();
                } else {
                    let ch = tail.chars().next().expect("nonempty tail");
                    next.push(ch);
                    cursor += ch.len_utf8();
                }
            }
            if layer.next().is_some() {
                self.error = Some(format!("unbound SSML {rule}"));
                return;
            }
            self.replace(&edits, rule);
            current = next;
        }
        // The wrapper pass has no hits. Only consume tags absent in the real output.
        let mut remaining = output;
        let mut cursor = 0;
        let mut kept = Vec::new();
        while cursor < current.len() {
            let tail = &current[cursor..];
            let ch = tail.chars().next().expect("nonempty tail");
            if let Some(end) = tail.strip_prefix('<').and_then(|tag| tag.find('>')).map(|i| i + 1)
                .filter(|&end| !remaining.trim_start().starts_with(&tail[..=end]))
            {
                cursor += end + 1;
                continue;
            }
            if ch.is_whitespace() {
                if let Some(rest) = remaining.strip_prefix(' ') {
                    kept.push(self.bytes[cursor].clone());
                    remaining = rest;
                }
            } else {
                if let Some(rest) = remaining.strip_prefix(' ') {
                    let at = self.bytes[cursor].src.start;
                    kept.push(Origin { src: at..at, rule: "wrapper".into(), owner: None });
                    remaining = rest;
                }
                let Some(rest) = remaining.strip_prefix(ch) else {
                    self.error = Some("SSML output differs from trace".into());
                    return;
                };
                kept.extend_from_slice(&self.bytes[cursor..cursor + ch.len_utf8()]);
                remaining = rest;
            }
            cursor += ch.len_utf8();
        }
        if !remaining.is_empty() {
            self.error = Some("unbound SSML suffix".into());
        }
        self.bytes = kept;
    }

    pub(super) fn normalize(&mut self, input: &str, output: &str, changes: &[crate::normalize_ru::Change]) {
        if self.error.is_some() || input == output {
            return;
        }
        // The normalizer reports passes, not source order. Consume both streams
        // together; a protected occurrence never consumes a later number's hit.
        let mut pending: Vec<_> = changes.iter().collect();
        let (mut a, mut b) = (0, 0);
        let mut next = Vec::new();
        while a < input.len() {
            let left = &input[a..];
            let right = &output[b..];
            let hit = pending.iter().enumerate()
                .filter(|(_, c)| left.starts_with(&c.from) && right.starts_with(&c.to) && !c.from.is_empty())
                .max_by_key(|(_, c)| c.from.len());
            if let Some((index, c)) = hit {
                let end = a + c.from.len();
                let src = self.bytes[a].src.start..self.bytes[end - 1].src.end;
                let origin = Origin { src, rule: c.rule.into(), owner: None };
                next.extend(std::iter::repeat_n(origin, c.to.len()));
                a = end;
                b += c.to.len();
                pending.swap_remove(index);
            } else {
                let ch = left.chars().next().expect("nonempty tail");
                if !right.starts_with(ch) {
                    self.error = Some("normalization output differs from trace".into());
                    return;
                }
                next.extend_from_slice(&self.bytes[a..a + ch.len_utf8()]);
                a += ch.len_utf8();
                b += ch.len_utf8();
            }
        }
        if b != output.len() || !pending.is_empty() {
            self.error = Some("unbound normalization change".into());
        }
        self.bytes = next;
    }

    pub(super) fn say(&mut self, adapter: Adapter, say: &str, lang: &str, range: Range<usize>) -> (String, Ignored) {
        let mut removed = Vec::new();
        let mut offsets: Vec<_> = say.char_indices().map(|(at, _)| at + range.start).collect();
        let (output, ignored, stripped) = adapter.apply_observed(say, lang, &mut offsets, &mut removed);
        if output.is_empty() || self.error.is_some() {
            return (output, ignored);
        }
        for pattern in [&*markup::ANGLE, &*crate::adapter::DRAMA_TAG] {
            for tag in pattern.find_iter(&stripped) {
                if ignored.unknown_tags.iter().any(|t| t == tag.as_str()) {
                    removed.push(tag.range());
                }
            }
        }
        let candidates: Vec<_> = stripped.char_indices().zip(offsets)
            .filter(|((at, _), _)| !removed.iter().any(|r| r.contains(at)))
            .map(|((_, ch), byte)| (ch, self.bytes[byte].src.start))
            .collect();
        if !self.spoken.is_empty() {
            let at = self.bytes[range.start].src.start;
            self.spoken.push(Origin { src: at..at, rule: "piece".into(), owner: None });
        }
        match engine_origins(&candidates, &output) {
            Ok(origins) => self.spoken.extend(origins),
            Err(error) => self.error = Some(error),
        }
        (output, ignored)
    }

    fn transition(self, input: &str, output: &str) -> Result<Transition, String> {
        if let Some(error) = self.error {
            return Err(error);
        }
        if self.bytes.len() != output.len() {
            return Err("projection length mismatch".into());
        }
        let mut spans: Vec<Span> = Vec::new();
        let mut cursor = 0;
        for (dst, (byte, _)) in output.char_indices().enumerate() {
            let origin = &self.bytes[byte];
            if cursor < origin.src.start {
                spans.push(Span { src: cursor..origin.src.start, dst: dst..dst, rule: "delete".into(), owner: None });
            }
            if let Some(last) = spans.last_mut().filter(|last| origin.src.start < cursor
                || (last.rule.as_ref() == "copy" && origin.rule.as_ref() == "copy" && last.src.end == origin.src.start))
            {
                last.src.end = last.src.end.max(origin.src.end);
                last.dst.end += 1;
                if origin.rule.as_ref() != "copy" {
                    last.rule = origin.rule.clone();
                }
            } else {
                spans.push(Span { src: origin.src.clone(), dst: dst..dst + 1, rule: origin.rule.clone(), owner: origin.owner.clone() });
            }
            cursor = cursor.max(origin.src.end);
        }
        let end = input.chars().count();
        if cursor < end {
            let at = output.chars().count();
            spans.push(Span { src: cursor..end, dst: at..at, rule: "delete".into(), owner: None });
        }
        if spans.iter().any(|span| span.owner.is_some()) {
            let offsets: Vec<_> = input.char_indices().map(|(byte, _)| byte).collect();
            let mut tags = vec![false; input.len()];
            for pattern in [&*markup::ANGLE, &*markup::PAUSE, &*crate::adapter::DRAMA_TAG] {
                for tag in pattern.find_iter(input) {
                    tags[tag.range()].fill(true);
                }
            }
            for span in &mut spans {
                if span.owner.as_ref().is_some_and(|owner| tags[offsets[owner.start]]) {
                    span.owner = None;
                }
            }
        }
        Ok(Transition { input: input.into(), output: output.into(), spans })
    }
}

fn stress_origins(input: &str, output: &str) -> Result<Vec<Origin>, String> {
    let mut result = Vec::new();
    let mut chars = input.chars().enumerate().peekable();
    let copy: Arc<str> = "copy".into();
    for ch in output.chars() {
        let &(at, original) = chars.peek().ok_or("unbound stress scalar")?;
        let origin = if ch == '+' && original != '+' && crate::stress::is_vowel(original) {
            Origin { src: at..at, rule: "stress".into(), owner: Some(at..at + 1) }
        } else {
            chars.next();
            if original != ch && !matches!((original, ch), ('е', 'ё') | ('Е', 'Ё')) {
                return Err("stress changed the underlying text".into());
            }
            let rule = if original == ch { copy.clone() } else { "yo".into() };
            Origin { src: at..at + 1, rule, owner: None }
        };
        result.extend(std::iter::repeat_n(origin, ch.len_utf8()));
    }
    if chars.next().is_some() {
        return Err("stress truncated the underlying text".into());
    }
    Ok(result)
}

fn engine_origins(input: &[(char, usize)], output: &str) -> Result<Vec<Origin>, String> {
    let matches = |c: char, ch: char| c == ch || (ch == '"' && "“”„‟«»″＂".contains(c))
        || (ch == '\'' && "‘’‚‛‹›".contains(c)) || (c == '\u{E002}' && ch == '\u{301}');
    // clean_text can delete labels and notes without returning their positions.
    // An ambiguous subsequence must not silently bind to the first occurrence.
    let mut right = input.iter().enumerate().rev();
    let mut latest = Vec::new();
    for ch in output.chars().rev().filter(|ch| !ch.is_whitespace()) {
        let (index, _) = right.find(|(_, (c, _))| matches(*c, ch)).ok_or("unbound engine scalar")?;
        latest.push(index);
    }
    let mut result = Vec::new();
    let mut left = input.iter().enumerate().peekable();
    let copy: Arc<str> = "copy".into();
    for ch in output.chars() {
        let origin = if ch.is_whitespace() {
            let (_, &(original, at)) = *left.peek().ok_or("unbound engine separator")?;
            if original.is_whitespace() {
                left.next();
                let rule = if original == ch { copy.clone() } else { "space".into() };
                Origin { src: at..at + 1, rule, owner: None }
            } else {
                Origin { src: at..at, rule: "separator".into(), owner: None }
            }
        } else {
            let (index, &(original, at)) = left.find(|(_, (c, _))| matches(*c, ch)).ok_or("unbound engine scalar")?;
            if Some(index) != latest.pop() {
                return Err("ambiguous engine deletion".into());
            }
            if original == '\u{E002}' && index > 0 && input[index - 1].1 == at {
                Origin { src: at + 1..at + 1, rule: "acute".into(), owner: Some(at..at + 1) }
            } else {
                let rule = if original == ch { copy.clone() } else { "adapter".into() };
                Origin { src: at..at + 1, rule, owner: None }
            }
        };
        result.extend(std::iter::repeat_n(origin, ch.len_utf8()));
    }
    Ok(result)
}

pub fn prepare(
    source: &str,
    opts: &Opts,
    compiled: &pron_dict::Compiled,
    adapter: Adapter,
    stress: bool,
    annotate: impl FnOnce(&str) -> Result<Stressed, String>,
) -> Result<Trace, String> {
    let mut map = Origins::new(source);
    let mut draft = super::prepare_inner(source, opts, compiled, Some(&mut map));
    let sn = map.transition(source, &draft.prepared.text)?;
    if draft.lang == "ru" && stress {
        draft.apply_stress(annotate(&sn.output)?);
    }
    let stress_map = Origins { bytes: stress_origins(&sn.output, &draft.prepared.text)?, ..Origins::default() };
    let nu = stress_map.transition(&sn.output, &draft.prepared.text)?;
    let mut engine = Origins::new(&nu.output);
    let manual_stress = draft.manual_stress;
    let prepared = draft.finish_inner(adapter, Some(&mut engine));
    engine.bytes = std::mem::take(&mut engine.spoken);
    let ue = engine.transition(&nu.output, &prepared.engine_text)?;
    Ok(Trace { manual_stress, sn, nu, ue, prepared })
}
