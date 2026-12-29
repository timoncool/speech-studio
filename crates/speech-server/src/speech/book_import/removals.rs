use std::ops::Range;
use std::sync::LazyLock;

use regex::Regex;
use serde::{Deserialize, Serialize};

const CONTEXT_CHARS: usize = 24;
// Structural events at the same byte boundary stay ahead of plain-text events found afterwards.
const PLAIN_SEQ_BASE: usize = usize::MAX / 2;

static NOTE_MARK: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\[\d{1,3}\]|\[\*\]|[¹²³⁴⁵⁶⁷⁸⁹⁰]+").expect("note mark"));
static LINK: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)[ \t]*\(?\b(?:https?://|www\.)[^\s<>«»]*[^\s<>«».,;:!?)]\)?")
        .expect("link")
});

const UNITS: [&str; 14] = [
    "м", "см", "мм", "км", "дм", "дюйм", "фут", "m", "cm", "mm", "km", "dm", "ft", "in",
];

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum RemovalKind {
    Note,
    Link,
}

impl RemovalKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Note => "note",
            Self::Link => "link",
        }
    }
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct Removal {
    pub id: String,
    pub kind: RemovalKind,
    pub offset: usize,
    pub order: usize,
    pub text: String,
    pub before: String,
    pub after: String,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct StoredRemoval {
    pub chapter: usize,
    #[serde(flatten)]
    pub removal: Removal,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Pending {
    pub chapter: usize,
    pub at: usize,
    pub seq: usize,
    pub kind: RemovalKind,
    pub text: String,
}

#[derive(Clone, Debug)]
struct PlainEvent {
    start: usize,
    end: usize,
    kind: RemovalKind,
    text: String,
}

#[derive(Clone, Debug)]
struct Segment {
    int_start: usize,
    int_end: usize,
    raw_start: usize,
}

#[derive(Clone, Debug)]
struct WorkingEvent {
    raw_at: usize,
    seq: usize,
    kind: RemovalKind,
    text: String,
}

enum Token {
    Ch(char),
    Mark(usize),
}

fn is_spacing(ch: char) -> bool {
    matches!(ch, ' ' | '\t' | '\u{a0}' | '\u{2009}' | '\u{202f}')
}

fn absorbable_after(text: &str, end: usize) -> bool {
    match text[end..].chars().next() {
        None | Some('\n') => true,
        Some(ch) => is_spacing(ch),
    }
}

pub(super) fn is_power_before(prefix: &str) -> bool {
    let before: String = prefix
        .chars()
        .rev()
        .take_while(|ch| ch.is_alphanumeric() || *ch == '_')
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect();
    let last = prefix.chars().next_back();
    let lower = before.to_lowercase();
    last.is_some_and(|ch| ch.is_ascii_digit() || ch == ')' || ch == ']')
        || before.chars().last().is_some_and(|ch| ch.is_ascii_digit())
        || UNITS.contains(&lower.as_str())
        || (!before.is_empty()
            && before
                .chars()
                .all(|ch| ch.is_ascii_alphabetic() || ch == '_'))
}

fn note_span(text: &str, range: Range<usize>) -> (Range<usize>, String) {
    if let Some(prev) = text[..range.start].chars().next_back() {
        if is_spacing(prev) && absorbable_after(text, range.end) {
            return (
                range.start - prev.len_utf8()..range.end,
                format!(" {}", &text[range]),
            );
        }
    }
    let line_start = range.start == 0 || text[..range.start].ends_with('\n');
    if line_start {
        if let Some(next) = text[range.end..].chars().next() {
            if is_spacing(next) {
                return (
                    range.start..range.end + next.len_utf8(),
                    format!("{} ", &text[range]),
                );
            }
        }
    }
    (range.clone(), text[range].to_string())
}

fn is_power_mark(text: &str, matched: &regex::Match<'_>) -> bool {
    matched
        .as_str()
        .starts_with(|ch: char| "¹²³⁴⁵⁶⁷⁸⁹⁰".contains(ch))
        && is_power_before(&text[..matched.start()])
}

fn map_start(pos: usize, segments: &[Segment], raw_len: usize) -> usize {
    if let Some(segment) = segments
        .iter()
        .find(|segment| pos >= segment.int_start && pos < segment.int_end)
    {
        return segment.raw_start + pos - segment.int_start;
    }
    segments
        .iter()
        .rev()
        .find(|segment| pos == segment.int_end)
        .map_or(raw_len, |segment| segment.raw_start + segment.int_end - segment.int_start)
}

fn map_end(pos: usize, segments: &[Segment], raw_len: usize) -> usize {
    if pos == 0 {
        return segments.first().map_or(0, |segment| segment.raw_start);
    }
    if let Some(segment) = segments
        .iter()
        .find(|segment| pos > segment.int_start && pos <= segment.int_end)
    {
        return segment.raw_start + pos - segment.int_start;
    }
    segments
        .iter()
        .rev()
        .find(|segment| pos == segment.int_start)
        .map_or(raw_len, |segment| segment.raw_start)
}

fn extract_plain(text: &str) -> Vec<PlainEvent> {
    let mut notes = Vec::new();
    let mut note_ranges = Vec::new();
    for matched in NOTE_MARK.find_iter(text) {
        if is_power_mark(text, &matched) {
            continue;
        }
        let (range, insert) = note_span(text, matched.range());
        notes.push(PlainEvent {
            start: range.start,
            end: range.end,
            kind: RemovalKind::Note,
            text: insert,
        });
        note_ranges.push(range);
    }

    let mut intermediate = String::with_capacity(text.len());
    let mut segments = Vec::with_capacity(note_ranges.len() + 1);
    let mut raw = 0;
    for range in note_ranges {
        if raw < range.start {
            let int_start = intermediate.len();
            intermediate.push_str(&text[raw..range.start]);
            segments.push(Segment {
                int_start,
                int_end: intermediate.len(),
                raw_start: raw,
            });
        }
        raw = range.end;
    }
    if raw < text.len() {
        let int_start = intermediate.len();
        intermediate.push_str(&text[raw..]);
        segments.push(Segment {
            int_start,
            int_end: intermediate.len(),
            raw_start: raw,
        });
    }

    let mut links = Vec::new();
    for matched in LINK.find_iter(&intermediate) {
        let mut start = map_start(matched.start(), &segments, text.len());
        let end = map_end(matched.end(), &segments, text.len());
        let leading = matched
            .as_str()
            .chars()
            .take_while(|ch| is_spacing(*ch))
            .map(char::len_utf8)
            .sum::<usize>();
        let mut insert = matched.as_str().to_string();
        if leading > 0 {
            let token_start = map_start(matched.start() + leading, &segments, text.len());
            if let Some(note) = notes
                .iter_mut()
                .find(|note| note.start >= start && note.end <= token_start)
            {
                if note.start > start {
                    note.start = start;
                    if !note.text.starts_with(' ') {
                        note.text.insert(0, ' ');
                    }
                }
                start = token_start;
                insert = insert[leading..].to_string();
            }
        }
        if start >= end {
            continue;
        }
        links.push(PlainEvent {
            start,
            end,
            kind: RemovalKind::Link,
            text: insert,
        });
    }
    let mut events = notes;
    events.extend(links);
    events
}

fn normalize_lf(raw: &str, pending: &[Pending]) -> (String, Vec<Pending>) {
    if !raw.contains('\r') {
        return (raw.to_string(), pending.to_vec());
    }
    let lf = raw.replace("\r\n", "\n").replace('\r', "\n");
    let bytes = raw.as_bytes();
    let mut out = pending.to_vec();
    for event in &mut out {
        let mut source = 0;
        let mut target = 0;
        let limit = event.at.min(raw.len());
        while source < limit {
            if bytes[source] == b'\r' {
                source += if source + 1 < bytes.len() && bytes[source + 1] == b'\n' {
                    2
                } else {
                    1
                };
                target += 1;
            } else {
                let ch = raw[source..].chars().next().expect("character at byte boundary");
                source += ch.len_utf8();
                target += ch.len_utf8();
            }
        }
        event.at = target.min(lf.len());
    }
    (lf, out)
}

fn merge_ranges(events: &[PlainEvent]) -> Vec<Range<usize>> {
    let mut ranges: Vec<Range<usize>> = events
        .iter()
        .filter(|event| event.start < event.end)
        .map(|event| event.start..event.end)
        .collect();
    ranges.sort_unstable_by_key(|range| (range.start, range.end));
    let mut merged: Vec<Range<usize>> = Vec::with_capacity(ranges.len());
    for range in ranges {
        if let Some(last) = merged.last_mut() {
            if range.start <= last.end {
                last.end = last.end.max(range.end);
                continue;
            }
        }
        merged.push(range);
    }
    merged
}

fn kept_position(raw_pos: usize, deleted: &[Range<usize>]) -> usize {
    let removed: usize = deleted
        .iter()
        .take_while(|range| range.start < raw_pos)
        .map(|range| range.end.min(raw_pos) - range.start)
        .sum();
    raw_pos.saturating_sub(removed)
}

fn build_kept(raw: &str, deleted: &[Range<usize>]) -> String {
    let mut kept = String::with_capacity(raw.len());
    let mut last = 0;
    for range in deleted {
        kept.push_str(&raw[last..range.start]);
        last = range.end;
    }
    kept.push_str(&raw[last..]);
    kept
}

fn tokens_for(raw: &str, positions: &[usize]) -> Vec<Token> {
    let mut tokens = Vec::with_capacity(raw.chars().count() + positions.len());
    let mut next = 0;
    for (at, ch) in raw.char_indices() {
        while next < positions.len() && positions[next] <= at {
            tokens.push(Token::Mark(next));
            next += 1;
        }
        tokens.push(Token::Ch(ch));
    }
    while next < positions.len() {
        tokens.push(Token::Mark(next));
        next += 1;
    }
    tokens
}

fn normalize_line(tokens: &[Token]) -> (Vec<char>, Vec<(usize, usize)>) {
    let first = tokens
        .iter()
        .position(|token| matches!(token, Token::Ch(ch) if !ch.is_whitespace()));
    let Some(first) = first else {
        return (
            Vec::new(),
            tokens
                .iter()
                .filter_map(|token| match token {
                    Token::Mark(id) => Some((*id, 0)),
                    Token::Ch(_) => None,
                })
                .collect(),
        );
    };
    let last = tokens
        .iter()
        .rposition(|token| matches!(token, Token::Ch(ch) if !ch.is_whitespace()))
        .expect("first non-whitespace token");

    let mut out = Vec::new();
    let mut marks = Vec::new();
    for token in &tokens[..first] {
        if let Token::Mark(id) = token {
            marks.push((*id, 0));
        }
    }

    let mut spacing = false;
    let mut after_spacing = Vec::new();
    for token in &tokens[first..=last] {
        match token {
            Token::Mark(id) => {
                if spacing {
                    after_spacing.push(*id);
                } else {
                    marks.push((*id, out.len()));
                }
            }
            Token::Ch(ch) if is_spacing(*ch) => {
                spacing = true;
            }
            Token::Ch(ch) => {
                if spacing {
                    out.push(' ');
                    for id in after_spacing.drain(..) {
                        marks.push((id, out.len()));
                    }
                    spacing = false;
                }
                out.push(*ch);
            }
        }
    }
    if spacing {
        out.push(' ');
        for id in after_spacing.drain(..) {
            marks.push((id, out.len()));
        }
    }

    let edge = out.len();
    for token in &tokens[last + 1..] {
        if let Token::Mark(id) = token {
            marks.push((*id, edge));
        }
    }
    (out, marks)
}

fn newline_runs(chars: &[char]) -> Vec<Range<usize>> {
    let mut runs = Vec::new();
    let mut i = 0;
    while i < chars.len() {
        if chars[i] != '\n' {
            i += 1;
            continue;
        }
        let start = i;
        while i < chars.len() && chars[i] == '\n' {
            i += 1;
        }
        if i - start >= 3 {
            runs.push(start..i);
        }
    }
    runs
}

fn tidy_with_markers(raw: &str, positions: &[usize]) -> (String, Vec<usize>) {
    let tokens = tokens_for(raw, positions);
    let mut lines = Vec::new();
    let mut line = Vec::new();
    for token in tokens {
        match token {
            Token::Ch('\n') => {
                lines.push(normalize_line(&line));
                line.clear();
            }
            token => line.push(token),
        }
    }
    if !line.is_empty() {
        lines.push(normalize_line(&line));
    }

    let mut joined = Vec::new();
    let mut marks = vec![0; positions.len()];
    for (index, (line, line_marks)) in lines.iter().enumerate() {
        let start = joined.len();
        joined.extend(line.iter().copied());
        for &(id, at) in line_marks {
            marks[id] = start + at;
        }
        if index + 1 < lines.len() {
            joined.push('\n');
        }
    }

    let lead = joined.iter().take_while(|ch| ch.is_whitespace()).count();
    let trail = joined
        .iter()
        .rev()
        .take_while(|ch| ch.is_whitespace())
        .count();
    let end = joined.len().saturating_sub(trail);
    let trimmed: Vec<char> = joined[lead..end.max(lead)].to_vec();
    for mark in &mut marks {
        *mark = mark.saturating_sub(lead).min(trimmed.len());
    }

    let runs = newline_runs(&trimmed);
    let mut out = Vec::with_capacity(trimmed.len());
    let mut i = 0;
    for run in &runs {
        out.extend_from_slice(&trimmed[i..run.start]);
        out.extend_from_slice(&trimmed[run.start..run.start + 2]);
        i = run.end;
    }
    out.extend_from_slice(&trimmed[i..]);

    for mark in &mut marks {
        let mut delta = 0;
        let mut inside = false;
        for run in &runs {
            if *mark <= run.start {
                break;
            }
            if *mark < run.end {
                *mark = run.start - delta + (*mark - run.start).min(2);
                inside = true;
                break;
            }
            delta += run.end - run.start - 2;
        }
        if !inside {
            *mark -= delta;
        }
        *mark = (*mark).min(out.len());
    }
    (out.into_iter().collect(), marks)
}

fn context(chars: &[char], offset: usize) -> (String, String) {
    let start = offset.saturating_sub(CONTEXT_CHARS);
    let end = (offset + CONTEXT_CHARS).min(chars.len());
    (
        chars[start..offset].iter().collect(),
        chars[offset..end].iter().collect(),
    )
}

pub(crate) fn clean_chapter(raw: &str, pending: &[Pending]) -> (String, Vec<Removal>) {
    let (lf, pending) = normalize_lf(raw, pending);
    let plain = extract_plain(&lf);
    let mut deleted = merge_ranges(&plain);
    let mut pending = pending.to_vec();
    pending.sort_by_key(|event| (event.at, event.seq));
    let mut adjusted = Vec::with_capacity(pending.len());
    let mut absorbed = Vec::new();
    for event in &pending {
        let mut raw_at = event.at.min(lf.len());
        let mut text = event.text.clone();
        if !text.is_empty() {
            let previous = lf[..raw_at]
                .chars()
                .next_back()
                .filter(|ch| is_spacing(*ch) && absorbable_after(&lf, raw_at))
                .map(|ch| raw_at - ch.len_utf8()..raw_at);
            let line_start = raw_at == 0 || lf[..raw_at].ends_with('\n');
            let following = line_start
                .then(|| {
                    lf[raw_at..]
                        .chars()
                        .next()
                        .filter(|ch| is_spacing(*ch))
                        .map(|ch| raw_at..raw_at + ch.len_utf8())
                })
                .flatten();
            let candidate = previous.clone().or(following);
            if let Some(range) = candidate {
                let overlaps = deleted
                    .iter()
                    .chain(absorbed.iter())
                    .any(|other| range.start < other.end && other.start < range.end);
                if !overlaps {
                    if previous.is_some() {
                        raw_at = range.start;
                        text.insert(0, ' ');
                    } else {
                        text.push(' ');
                    }
                    absorbed.push(range);
                }
            }
        }
        adjusted.push(WorkingEvent {
            raw_at,
            seq: event.seq,
            kind: event.kind,
            text,
        });
    }
    if !absorbed.is_empty() {
        deleted.extend(absorbed);
        deleted.sort_unstable_by_key(|range| (range.start, range.end));
        let mut merged: Vec<Range<usize>> = Vec::with_capacity(deleted.len());
        for range in deleted {
            if let Some(last) = merged.last_mut() {
                if range.start <= last.end {
                    last.end = last.end.max(range.end);
                    continue;
                }
            }
            merged.push(range);
        }
        deleted = merged;
    }
    let kept = build_kept(&lf, &deleted);

    let mut events = Vec::with_capacity(plain.len() + adjusted.len());
    for (index, event) in plain.into_iter().enumerate() {
        events.push(WorkingEvent {
            raw_at: event.start,
            seq: PLAIN_SEQ_BASE + index,
            kind: event.kind,
            text: event.text,
        });
    }
    events.extend(adjusted);
    events.sort_by_key(|event| (event.raw_at, event.seq));

    let positions: Vec<usize> = events
        .iter()
        .map(|event| kept_position(event.raw_at, &deleted).min(kept.len()))
        .collect();
    let (clean, offsets) = tidy_with_markers(&kept, &positions);
    let chars: Vec<char> = clean.chars().collect();

    let mut ordered: Vec<(usize, usize, &WorkingEvent)> = offsets
        .into_iter()
        .enumerate()
        .map(|(index, offset)| (offset, index, &events[index]))
        .collect();
    ordered.sort_by_key(|&(offset, index, _)| (offset, index));

    let mut removals = Vec::with_capacity(ordered.len());
    let mut previous = None;
    let mut order = 0;
    for (offset, _, event) in ordered {
        if previous == Some(offset) {
            order += 1;
        } else {
            previous = Some(offset);
            order = 0;
        }
        let (before, after) = context(&chars, offset);
        removals.push(Removal {
            id: String::new(),
            kind: event.kind,
            offset,
            order,
            text: event.text.clone(),
            before,
            after,
        });
    }
    (clean, removals)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalization_tracks_code_points_across_crlf_and_whitespace() {
        let raw = "  😀  текст\t \r\n[1]  следующий  ";
        let lf = raw.replace("\r\n", "\n");
        let markers = vec![lf.find("[1]").unwrap()];
        let (clean, offsets) = tidy_with_markers(&lf, &markers);
        assert_eq!(clean, "😀 текст\n[1] следующий");
        assert_eq!(offsets, vec![clean.chars().position(|ch| ch == '[').unwrap()]);
    }

    #[test]
    fn normalization_matches_tidy_for_markers_on_line_edges_and_blank_lines() {
        for raw in [
            "",
            "  a  b  ",
            "a\n",
            "a\n\n",
            "a\n\n\nb",
            " \na\n \n\n b ",
            "😀 café",
        ] {
            for positions in [vec![], vec![0], vec![raw.len()]] {
                let (clean, _) = tidy_with_markers(raw, &positions);
                assert_eq!(clean, super::super::tidy(raw), "{raw:?}");
            }
        }
    }

    #[test]
    fn repeated_marks_at_one_point_keep_source_order_with_exact_separators() {
        let raw = "a [1] [2] b";
        let (clean, removals) = clean_chapter(raw, &[]);
        assert_eq!(clean, "a b");
        assert_eq!(removals.len(), 2);
        assert_eq!(removals[0].offset, 1);
        assert_eq!(removals[1].offset, 1);
        assert_eq!((removals[0].order, removals[1].order), (0, 1));
        assert_eq!(insert_removals(&clean, &removals), raw);
    }

    #[test]
    fn links_and_notes_restore_exact_text_and_power_forms_stay() {
        let raw = "😀 x² + 10³ + F1 + H2O + 120 м²[1] (https://example.com/a)[2].";
        let (clean, removals) = clean_chapter(raw, &[]);
        assert_eq!(clean, "😀 x² + 10³ + F1 + H2O + 120 м².");
        assert_eq!(
            removals.iter().map(|r| r.kind).collect::<Vec<_>>(),
            [RemovalKind::Note, RemovalKind::Link, RemovalKind::Note]
        );
        assert_eq!(
            removals[0].offset,
            "😀 x² + 10³ + F1 + H2O + 120 м²".chars().count()
        );
        assert_eq!(insert_removals(&clean, &removals), raw);
    }

    #[test]
    fn marks_keep_a_single_word_separator_when_restored() {
        for (raw, clean_expected) in [
            ("a [1]b", "a b"),
            ("a [1] b", "a b"),
            ("a [1]", "a"),
            ("a[1] b", "a b"),
            ("[1] b", "b"),
            ("a [1]\nb", "a\nb"),
        ] {
            let (clean, removals) = clean_chapter(raw, &[]);
            assert_eq!(clean, clean_expected, "{raw:?}");
            assert_eq!(insert_removals(&clean, &removals), raw, "{raw:?}");
        }
    }

    #[test]
    fn structural_events_absorb_collapsed_and_trimmed_separators() {
        let raw = "До 😀  тут";
        let at = raw.find("  тут").unwrap() + 1;
        let pending = [Pending {
            chapter: 0,
            at,
            seq: 0,
            kind: RemovalKind::Note,
            text: "[1] Перевод.".into(),
        }];
        let (clean, removals) = clean_chapter(raw, &pending);
        assert_eq!(clean, "До 😀 тут");
        assert_eq!(removals[0].offset, "До 😀".chars().count());
        assert_eq!(removals[0].text, " [1] Перевод.");
        assert_eq!(
            insert_removals(&clean, &removals),
            "До 😀 [1] Перевод. тут"
        );

        let raw = " тут";
        let pending = [Pending {
            chapter: 0,
            at: 0,
            seq: 0,
            kind: RemovalKind::Note,
            text: "[2]".into(),
        }];
        let (clean, removals) = clean_chapter(raw, &pending);
        assert_eq!(clean, "тут");
        assert_eq!(removals[0].text, "[2] ");
        assert_eq!(insert_removals(&clean, &removals), "[2] тут");
    }

    #[test]
    fn adjacent_note_and_link_keep_their_source_order_and_spacing() {
        for (raw, texts) in [
            (
                "a [1](https://example.com/a).",
                [" [1]", "(https://example.com/a)"],
            ),
            (
                "a [1] (https://example.com/a).",
                [" [1]", " (https://example.com/a)"],
            ),
        ] {
            let (clean, removals) = clean_chapter(raw, &[]);
            assert_eq!(clean, "a.");
            assert_eq!(removals.len(), 2);
            assert_eq!(removals[0].kind, RemovalKind::Note);
            assert_eq!(removals[1].kind, RemovalKind::Link);
            assert_eq!((removals[0].offset, removals[1].offset), (1, 1));
            assert_eq!((removals[0].order, removals[1].order), (0, 1));
            assert_eq!([removals[0].text.as_str(), removals[1].text.as_str()], texts);
            assert_eq!(insert_removals(&clean, &removals), raw);
        }
    }

    fn insert_removals(clean: &str, removals: &[Removal]) -> String {
        let mut out = String::new();
        let chars: Vec<char> = clean.chars().collect();
        for (index, ch) in chars.iter().enumerate() {
            for removal in removals.iter().filter(|removal| removal.offset == index) {
                out.push_str(&removal.text);
            }
            out.push(*ch);
        }
        for removal in removals
            .iter()
            .filter(|removal| removal.offset == chars.len())
        {
            out.push_str(&removal.text);
        }
        out
    }
}
