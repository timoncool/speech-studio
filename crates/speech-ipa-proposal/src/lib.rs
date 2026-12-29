pub mod drama3;
pub mod stress_ru;

use std::ops::Range;
use uccharan::cyr::{self, Kind, Style};
use unicode_normalization::UnicodeNormalization;
use unicode_segmentation::UnicodeSegmentation;

pub use stress_ru::StressRu;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Origin {
    Author,
    Lexical,
    Context,
    Acute,
    Yo,
    ParsedPlus,
}

#[derive(Clone, Debug)]
pub struct ScalarStressChoice<'a> {
    pub scalars: Range<usize>,
    pub exact: &'a str,
    pub vowel: usize,
    pub origin: Origin,
}

#[derive(Clone, Debug)]
pub struct ParsedPlus<'a> {
    pub scalars: Range<usize>,
    pub exact: &'a str,
    pub plus: usize,
}

#[derive(Clone, Debug)]
pub struct ProtectedSpan<'a> {
    pub scalars: Range<usize>,
    pub exact: &'a str,
}

#[derive(Default)]
pub struct ProposalInputs<'a> {
    pub choices: &'a [ScalarStressChoice<'a>],
    pub parsed_plus: &'a [ParsedPlus<'a>],
    pub protected: &'a [ProtectedSpan<'a>],
}

#[derive(Debug, PartialEq, Eq)]
pub struct Candidate {
    pub vowel: usize,
    pub origin: Origin,
    pub ipa: String,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Outcome {
    Gap,
    ProtectedAuthorReading,
    Proposal(Candidate),
    LexicalOption(Vec<Candidate>),
    ContextOption(Candidate),
    ConflictingReadings,
    NeedsStress,
    ReadManually,
}

#[derive(Debug, PartialEq, Eq)]
pub struct Piece<'a> {
    pub scalars: Range<usize>,
    pub bytes: Range<usize>,
    pub exact: &'a str,
    pub outcome: Outcome,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Error {
    Limit,
    Range,
    SplitWord,
    Overlap,
    Stale,
    Markup,
    InvalidPlus,
    InvalidChoice,
}

pub fn is_grapheme_boundary(source: &str, scalar: usize) -> bool {
    match source.char_indices().nth(scalar) {
        Some((byte, _)) => source.grapheme_indices(true).any(|(i, _)| i == byte),
        None => scalar == source.chars().count(),
    }
}

fn overlaps(a: &Range<usize>, b: &Range<usize>) -> bool {
    a.start < b.end && b.start < a.end
}

fn inside(inner: &Range<usize>, outer: &Range<usize>) -> bool {
    outer.start <= inner.start && inner.end <= outer.end
}

fn plus_vowel(c: char) -> bool {
    "аеёиоуыэюяАЕЁИОУЫЭЮЯ".contains(c)
}

fn stress_vowel(c: char) -> bool {
    plus_vowel(c) || "AaEeIiOoUuYy".contains(c)
}

// Long s and Kelvin sign are the non-ASCII simple folds into ASCII.
fn ascii_fold(c: char) -> char {
    match c {
        'ſ' => 's',
        'K' => 'k',
        _ => c.to_ascii_lowercase(),
    }
}

fn ssml_name(tag: &str) -> String {
    let mut chars = tag.chars().map(ascii_fold);
    if chars.by_ref().take(6).eq("say-as".chars()) && !chars.next().is_some_and(regex_word) {
        return "say-as".to_owned();
    }
    tag.chars().take_while(|&c| regex_word(c)).map(ascii_fold).collect()
}

fn drama_remark(inner: &str) -> bool {
    let cue: String = inner.trim().to_lowercase().chars().map(ascii_fold).collect();
    if let Some((digits, manner)) = cue.strip_prefix("say ").and_then(|rest| rest.split_once(' ')) {
        return !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit())
            && matches!(manner, "softly" | "quietly" | "loudly" | "slowly");
    }
    matches!(cue.as_str(),
        "с усмешкой" | "тихо" | "шепотом" | "шёпотом" | "смеется" | "смеётся" | "вздыхает"
        | "whispering" | "with a smirk" | "with anger" | "with anger. very upset"
        | "very upset" | "laughs" | "sighs" | "小声" | "笑" | "risas" | "soupire" | "risos")
}

#[derive(PartialEq)]
enum Scope<'a> {
    Element(&'a str),
    Phoneme,
    Bracket(char),
    Accent,
}

fn regex_word(c: char) -> bool {
    c.is_alphabetic() || decimal_digit(c) || unicode_normalization::char::is_combining_mark(c)
        || matches!(c, '_' | '\u{200c}' | '\u{200d}' | '\u{203f}' | '\u{2040}' | '\u{2054}'
            | '\u{fe33}' | '\u{fe34}' | '\u{fe4d}'..='\u{fe4f}' | '\u{ff3f}')
}

fn letter(c: char) -> bool {
    // Alphabetic also includes marks, letter numbers and enclosed symbols.
    c.is_alphabetic() && !c.is_numeric() && !unicode_normalization::char::is_combining_mark(c)
        && !matches!(c, 'Ⓐ'..='ⓩ' | '🄰'..='🅉' | '🅐'..='🅩' | '🅰'..='🆉')
}

fn attribute<'a>(tag: &'a str, name: &str) -> Option<&'a str> {
    tag.char_indices().find_map(|(at, _)| {
        if tag[..at].ends_with(regex_word) {
            return None;
        }
        let mut tail = tag[at..].chars();
        for expected in name.chars() {
            let actual = tail.next()?;
            if ascii_fold(actual) != expected {
                return None;
            }
        }
        let value = tail.as_str().trim_start().strip_prefix('=')?.trim_start();
        let value = value.strip_prefix(['"', '\''])?;
        let value = &value[..value.find(['"', '\''])?];
        let normalized = value.trim().to_ascii_lowercase().replace('ſ', "s");
        let valid = match name {
            "interpret-as" => matches!(normalized.as_str(), "characters" | "spell-out"),
            "strength" => !normalized.is_empty() && normalized.chars().all(|c| regex_word(c) || c == '-'),
            "time" => {
                let n = normalized.strip_suffix("ms").or_else(|| normalized.strip_suffix('s'))?.trim_end();
                n.split_once('.').map_or_else(|| decimal_digits(n), |(a, b)| decimal_digits(a) && decimal_digits(b))
            }
            "rate" => !value.is_empty(),
            _ => true,
        };
        valid.then_some(value)
    })
}

// Track the owner of every projected byte. A replacement may consume bytes
// from one protected span only, even if its delimiters look self-contained.
fn project_ssml(source: &str, owners: &mut Vec<Provenance>) -> Result<String, Error> {
    let mut text = source.to_owned();
    for element in ["sub", "say-as", "prosody", "break", "wrapper"] {
        let mut out = String::new();
        let mut mapped = Vec::new();
        let mut copied = 0;
        let mut replacement = |start: usize, end: usize, output_end: usize| -> Result<(), Error> {
            let owner = owners[start];
            require_owner(&owners[start..end])?;
            mapped.extend_from_slice(&owners[copied..start]);
            mapped.resize(output_end, owner);
            copied = end;
            Ok(())
        };
        let mut rest = text.as_str();
        while let Some((head, tail)) = rest.split_once('<') {
            out.push_str(head);
            let start = text.len() - tail.len() - 1;
            let (raw, body) = tail.split_once('>').ok_or(Error::Markup)?;
            rest = body;
            let tag = raw.trim_start_matches('/');
            let name = ssml_name(tag);
            if element == "wrapper" && matches!(name.as_str(),
                "speak" | "p" | "s" | "prosody" | "say-as" | "voice" | "lang" | "mark" | "audio")
            {
                out.push(' ');
                replacement(start, text.len() - body.len(), out.len())?;
                continue;
            }
            if !raw.starts_with('/') && name == element {
                if element == "break" {
                    let silent = attribute(tag, "time").is_none()
                        && attribute(tag, "strength").is_some_and(|s| s.trim().eq_ignore_ascii_case("none"));
                    out.push_str(if silent { " " } else { " [pause 1] " });
                    replacement(start, text.len() - body.len(), out.len())?;
                    continue;
                }
                let closing = body.match_indices("</").find_map(|(at, _)| {
                    let mut tail = body[at + 2..].chars();
                    if element.chars().all(|c| tail.next().map(ascii_fold) == Some(c)) && tail.next() == Some('>') {
                        Some((at, tail.as_str()))
                    } else {
                        None
                    }
                });
                if let Some((close, after)) = closing {
                    let inner = &body[..close];
                    let attr = match element {
                        "sub" => attribute(tag, "alias"),
                        "say-as" => attribute(tag, "interpret-as"),
                        "prosody" => attribute(tag, "rate"),
                        _ => None,
                    };
                    match (element, attr) {
                        ("sub", Some(alias)) => out.push_str(alias),
                        ("say-as", Some(_)) => {
                            let mut letters = inner.chars().filter(|c| !c.is_whitespace());
                            if let Some(first) = letters.next() {
                                out.push(first);
                            }
                            for c in letters {
                                out.push(' ');
                                out.push(c);
                            }
                        }
                        ("prosody", Some(rate)) => {
                            let rate = rate.trim().to_ascii_lowercase();
                            let value = match rate.as_str() {
                                "x-slow" => Some(0.75),
                                "slow" => Some(0.9),
                                "medium" | "default" => Some(1.0),
                                "fast" => Some(1.1),
                                "x-fast" => Some(1.25),
                                _ => match rate.strip_suffix('%') {
                                    Some(p) => p.trim().parse::<f64>().ok().map(|v| v / 100.0),
                                    None => rate.parse::<f64>().ok(),
                                },
                            };
                            if let Some(rate) = value.filter(|&v| v > 0.0) {
                                out.push_str(&format!("[rate:{rate}]{inner}[rate:1]"));
                            } else {
                                out.push_str(inner);
                            }
                        }
                        _ => {
                            out.push('<');
                            out.push_str(raw);
                            out.push('>');
                            continue;
                        }
                    }
                    rest = after;
                    replacement(start, text.len() - rest.len(), out.len())?;
                    continue;
                }
            }
            out.push('<');
            out.push_str(raw);
            out.push('>');
        }
        out.push_str(rest);
        mapped.extend_from_slice(&owners[copied..]);
        *owners = mapped;
        text = out;
    }
    let mut normalized = String::new();
    let mut mapped = Vec::new();
    for (at, ch) in text.char_indices() {
        if !ch.is_whitespace() {
            normalized.push(ch);
        } else if !normalized.is_empty() && !normalized.ends_with(' ') {
            normalized.push(' ');
        }
        mapped.resize(normalized.len(), owners[at]);
    }
    *owners = mapped;
    Ok(normalized)
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Provenance {
    Gap,
    Word { start: usize, end: usize },
    Protected(usize),
}

fn word_mask(source: &str) -> String {
    // Keep a possible plus inside its token without changing byte offsets or granting it stress.
    let mut mask = source.to_owned();
    for (at, _) in source.match_indices('\\') {
        if source[at + 1..].starts_with(['N', 'n', 'h']) {
            mask.replace_range(at..at + 2, "  ");
        }
    }
    for (at, _) in source.match_indices('+') {
        if source[at + 1..].starts_with(stress_vowel) {
            mask.replace_range(at..at + 1, "_");
        }
    }
    mask
}

fn validate_markup(source: &str, protected: &[(Range<usize>, &str)], selection: &Range<usize>) -> Result<(), Error> {
    scan_markup(source, protected)?;
    let mut owners = vec![Provenance::Gap; source.len()];
    for (start, word) in word_mask(source).unicode_word_indices() {
        let end = start + word.len();
        owners[start..end].fill(Provenance::Word { start, end });
    }
    for (i, (range, _)) in protected.iter().enumerate() {
        owners[range.clone()].fill(Provenance::Protected(i));
    }
    let ssml = source.split('<').skip(1).any(|tail| {
        matches!(ssml_name(tail).as_str(), "speak" | "break" | "prosody" | "sub" | "say-as")
    });
    let projected;
    let speech = if ssml {
        projected = project_ssml(source, &mut owners)?;
        let mut ranges = Vec::new();
        let mut at = 0;
        for run in owners.chunk_by(|a, b| a == b) {
            let end = at + run.len();
            if matches!(run[0], Provenance::Protected(_)) {
                ranges.push((at..end, &projected[at..end]));
            }
            at = end;
        }
        scan_markup(&projected, &ranges)?;
        projected.as_str()
    } else {
        source
    };
    validate_visible(speech, &owners, selection)
}

fn require_owner(ids: &[Provenance]) -> Result<(), Error> {
    if !matches!(ids.first(), Some(Provenance::Protected(_))) || ids.iter().any(|&id| id != ids[0]) {
        return Err(Error::Markup);
    }
    Ok(())
}

// Each layer sees the previous layer's output, including new matches across deletions.
struct Projection {
    text: String,
    owners: Vec<Provenance>,
}

fn drama_scope(tag: &str) -> bool {
    let name = tag.strip_prefix('/').unwrap_or(tag);
    name.len() <= 31 && name.starts_with(|c: char| c.is_ascii_lowercase())
        && name.chars().all(|c| c.is_ascii_lowercase() || matches!(c, ' ' | '-'))
}

impl Projection {
    fn substitute(&mut self, mut pattern: impl FnMut(&str) -> Option<(usize, String)>) -> Result<(), Error> {
        let mut text = String::with_capacity(self.text.len());
        let mut owners = Vec::with_capacity(self.owners.len());
        let mut copied = 0;
        for (at, _) in self.text.char_indices() {
            if at < copied {
                continue;
            }
            if let Some((len, replacement)) = pattern(&self.text[at..]) {
                let ids = &self.owners[at..at + len];
                if self.text[at..].starts_with(['<', '[']) || ids.iter().any(|id| matches!(id, Provenance::Protected(_))) {
                    require_owner(ids)?;
                }
                text.push_str(&self.text[copied..at]);
                owners.extend_from_slice(&self.owners[copied..at]);
                text.push_str(&replacement);
                owners.resize(text.len(), ids[0]);
                copied = at + len;
            }
        }
        text.push_str(&self.text[copied..]);
        owners.extend_from_slice(&self.owners[copied..]);
        self.text = text;
        self.owners = owners;
        Ok(())
    }

    fn strip(&mut self, pattern: impl Fn(&str) -> Option<(usize, Range<usize>)>) -> Result<(), Error> {
        self.rewrite(|s| pattern(s).map(|(len, keep)| (len, Some(keep))))
    }

    fn rewrite(&mut self, pattern: impl Fn(&str) -> Option<(usize, Option<Range<usize>>)>) -> Result<(), Error> {
        let mut text = String::with_capacity(self.text.len());
        let mut owners = Vec::with_capacity(self.owners.len());
        let mut copied = 0;
        for (at, _) in self.text.char_indices() {
            if at < copied {
                continue;
            }
            if let Some((len, keep)) = pattern(&self.text[at..]) {
                require_owner(&self.owners[at..at + len])?;
                text.push_str(&self.text[copied..at]);
                owners.extend_from_slice(&self.owners[copied..at]);
                if let Some(keep) = keep {
                    let range = at + keep.start..at + keep.end;
                    text.push_str(&self.text[range.clone()]);
                    owners.extend_from_slice(&self.owners[range]);
                } else {
                    text.push(' ');
                    owners.push(self.owners[at]);
                }
                copied = at + len;
            }
        }
        text.push_str(&self.text[copied..]);
        owners.extend_from_slice(&self.owners[copied..]);
        self.text = text;
        self.owners = owners;
        Ok(())
    }

    fn check_piece(&mut self, selection: &Range<usize>) -> Result<(), Error> {
        self.strip(|s| {
            let body = s.strip_prefix("**")?;
            let end = body.find(['*', '\n'])?;
            (end > 0 && body[..end].chars().count() <= 80 && body[end..].starts_with("**"))
                .then_some((end + 4, 2..end + 2))
        })?;
        self.strip(|s| {
            let tail = s.strip_prefix("<[")?.trim_start().strip_prefix("accented")?.trim_start().strip_prefix("]>")?;
            Some((s.len() - tail.len(), 0..0))
        })?;
        self.strip(|s| {
            let body = s.strip_prefix("[[")?;
            let end = body.find(['[', ']'])?;
            (end > 0 && body[..end].chars().count() <= 120 && body[end..].starts_with("]]"))
                .then_some((end + 4, 2..end + 2))
        })?;

        // A literal plus affects visible boundaries, but only ParsedPlus can grant stress.
        let mut byte = 0;
        let original = self.text.as_str();
        let mut plain = String::new();
        let mut ids = Vec::new();
        for c in original.chars() {
            let end = byte + c.len_utf8();
            if c != '+' || !original[end..].starts_with(stress_vowel) {
                plain.push(c);
                ids.extend_from_slice(&self.owners[byte..end]);
            }
            byte = end;
        }
        self.text = plain;
        self.owners = ids;

        let mut depth = 0;
        let mut outer = 0;
        let mut spoken = String::new();
        let mut mapped = Vec::new();
        let mut last = 0;
        for (at, c) in self.text.char_indices() {
            match c {
                '(' | '（' => {
                    if depth == 0 {
                        outer = at;
                    }
                    depth += 1;
                }
                ')' | '）' if depth > 0 => {
                    depth -= 1;
                    let open = if c == ')' { '(' } else { '（' };
                    if depth == 0 && self.text[outer..at].strip_prefix(open).is_some_and(drama_remark) {
                        let end = at + c.len_utf8();
                        require_owner(&self.owners[outer..end])?;
                        spoken.push_str(&self.text[last..outer]);
                        mapped.extend_from_slice(&self.owners[last..outer]);
                        last = end;
                        let tail = self.text[end..].trim_start_matches([' ', '\t']);
                        if tail.starts_with(|c: char| ",.;:!?，。！？；：、…".contains(c)) {
                            spoken.truncate(spoken.trim_end_matches([' ', '\t']).len());
                            mapped.truncate(spoken.len());
                            last = self.text.len() - tail.len();
                        } else {
                            spoken.push(' ');
                            mapped.push(self.owners[outer]);
                        }
                    }
                }
                _ => {}
            }
        }
        spoken.push_str(&self.text[last..]);
        mapped.extend_from_slice(&self.owners[last..]);
        self.text = spoken;
        self.owners = mapped;
        let mut tag_index = 0;
        let mut placeholder = |len| {
            let tag = format!("\u{e000}{tag_index}\u{e001}");
            tag_index += 1;
            (len, tag)
        };
        self.substitute(|s| {
            let body = s.strip_prefix('<')?;
            let end = body.find(['<', '>'])?;
            (body[end..].starts_with('>') && drama_scope(&body[..end])).then(|| placeholder(end + 2))
        })?;
        self.strip(|s| {
            let body = s.strip_prefix('<')?;
            let end = body.find(['<', '>', '\n'])?;
            let tag = &body[..end];
            (end > 0 && tag.chars().count() <= 48 && body[end..].starts_with('>'))
                .then_some((end + 2, 0..0))
        })?;
        self.substitute(|s| {
            let body = s.strip_prefix('[')?;
            let end = body.find(['[', ']'])?;
            let event = &body[..end];
            (body[end..].starts_with(']') && event.starts_with(letter)
                && event.chars().count() <= 39
                && event.chars().all(|c| letter(c) || " '-".contains(c)))
                .then(|| placeholder(end + 2))
        })?;
        let original = self.text.clone();
        self.check_subtitles()?;
        if self.text != original {
            let removed = loop_ranges(&self.text);
            if !removed.is_empty() && loop_ranges(&original).is_empty() {
                for range in &removed {
                    for id in &self.owners[range.clone()] {
                        if let &Provenance::Word { start, end } = id {
                            if overlaps(&(start..end), selection) {
                                return Err(Error::Markup);
                            }
                        }
                    }
                }
                self.remove_ranges(removed);
            }
        }
        self.substitute(|s| {
            let c = s.chars().next()?;
            let quote = match c {
                '“' | '”' | '„' | '‟' | '«' | '»' | '″' | '＂' => "\"",
                '‘' | '’' | '‚' | '‛' | '‹' | '›' => "'",
                _ => return None,
            };
            Some((c.len_utf8(), quote.to_owned()))
        })?;
        let mut seen = std::collections::HashSet::new();
        for (start, word) in self.text.unicode_word_indices() {
            let ids = &self.owners[start..start + word.len()];
            if let Some(&origin) = ids.iter().find(|&&id| match id {
                Provenance::Word { start, end } => overlaps(&(start..end), selection),
                _ => false,
            }) {
                if ids.iter().any(|&id| id != origin) || !seen.insert(origin) {
                    return Err(Error::SplitWord);
                }
            }
        }
        Ok(())
    }

    fn check_subtitles(&mut self) -> Result<(), Error> {
        let chat = chat_label(&self.text);
        if let Some(range) = &chat {
            require_owner(&self.owners[range.clone()])?;
            let speech = self.text[range.end..].trim_start().strip_prefix(':').ok_or(Error::Markup)?.trim_start();
            let start = self.text.len() - speech.len();
            self.text.drain(..start);
            self.owners.drain(..start);
        }
        self.strip(|s| {
            let body = s.strip_prefix("{\\")?;
            let end = body.find(['{', '}'])?;
            body[end..].starts_with('}').then_some((end + 3, 0..0))
        })?;
        self.substitute(|s| match s.as_bytes().get(..2)? {
            b"\\N" | b"\\n" => Some((2, "\n".to_owned())),
            b"\\h" => Some((2, " ".to_owned())),
            _ => None,
        })?;
        self.strip(|s| {
            let body = s.strip_prefix('<')?;
            let end = body.find(['<', '>'])?;
            let tag = &body[..end];
            let name = tag.strip_prefix('/').unwrap_or(tag);
            (body[end..].starts_with('>') && name.starts_with(|c: char| c.is_ascii_alphabetic())
                && name.chars().count() <= 201).then_some((end + 2, 0..0))
        })?;
        self.rewrite(|s| {
            let (open, close) = match s.chars().next()? {
                '[' => ('[', ']'),
                '【' => ('【', '】'),
                _ => return None,
            };
            let body = &s[open.len_utf8()..];
            let end = body.find([open, close])?;
            (body[end..].starts_with(close) && body[..end].chars().count() <= 300)
                .then_some((open.len_utf8() + end + close.len_utf8(), None))
        })?;
        self.rewrite(|s| {
            let notes = ['♪', '♫', '♬', '♩'];
            let body = s.strip_prefix(notes)?;
            let end = body.find(notes).map_or(0, |n| n + '♪'.len_utf8());
            Some(('♪'.len_utf8() + end, None))
        })?;
        self.rewrite(|s| {
            let body = s.strip_prefix('*')?;
            let n = body.find(['*', '\n'])?;
            if n == 0 || !body[n..].starts_with('*') || body[..n].chars().count() > 40 {
                return None;
            }
            Some((n + 2, (!sound_direction(&body[..n])).then_some(1..n + 1)))
        })?;
        let mut removed = Vec::new();
        let mut cursor = 0;
        let uppercase = |c: char| letter(c) && c.is_uppercase();
        while cursor < self.text.len() {
            let rest = self.text[cursor..].trim_start();
            let at = self.text.len() - rest.len();
            let line = rest.split_inclusive('\n').next().unwrap_or("");
            let mut after = None;
            if let Some(tail) = line.strip_prefix(['-', '–', '—']).filter(|t| t.starts_with(char::is_whitespace)) {
                after = Some((at + line.len() - tail.len(), true));
            } else if let Some((label, tail)) = line.split_once(':') {
                if tail.starts_with(char::is_whitespace) && label.starts_with(uppercase)
                    && (2..=31).contains(&label.chars().count())
                    && label.chars().all(|c| uppercase(c) || decimal_digit(c) || " .'#-".contains(c))
                {
                    let strip = !(chat.is_some() && cursor == 0)
                        && label.chars().filter(|c| c.is_alphabetic()).count() >= 3;
                    if strip {
                        require_owner(&self.owners[at..at + label.len()])?;
                    }
                    after = Some((at + label.len() + 1, strip));
                }
            }
            if let Some((end, strip)) = after {
                let end = self.text.len() - self.text[end..].trim_start().len();
                if strip {
                    removed.push(cursor..end);
                }
                cursor = if self.text[..end].ends_with('\n') {
                    end
                } else {
                    end + self.text[end..].split_inclusive('\n').next().map_or(0, str::len)
                };
            } else {
                cursor = at + line.len();
            }
        }
        self.remove_ranges(removed);
        Ok(())
    }

    fn remove_ranges(&mut self, ranges: Vec<Range<usize>>) {
        if ranges.is_empty() {
            return;
        }
        let mut text = String::with_capacity(self.text.len());
        let mut owners = Vec::with_capacity(self.owners.len());
        let mut copied = 0;
        for range in ranges {
            text.push_str(&self.text[copied..range.start]);
            owners.extend_from_slice(&self.owners[copied..range.start]);
            copied = range.end;
        }
        text.push_str(&self.text[copied..]);
        owners.extend_from_slice(&self.owners[copied..]);
        self.text = text;
        self.owners = owners;
    }
}

// clean_text keeps the first copy of the shortest repeated phrase and
// the separator after its last copy. Use byte ranges, not word searches.
fn loop_ranges(text: &str) -> Vec<Range<usize>> {
    let mut spans = Vec::new();
    let mut keys = Vec::new();
    let mut vocabulary = std::collections::HashMap::new();
    let mut offset = 0;
    for word in text.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()) {
        let start = offset + text[offset..].find(word).expect("source word");
        offset = start + word.len();
        spans.push(start..offset);
        keys.push(*vocabulary.entry(word.to_lowercase()).or_insert(keys.len()));
    }

    // For period p, every triple contains two equal adjacent p-blocks
    // starting at a multiple of p. Test only those anchors (O(n log n)).
    // Two overlapping power-of-two blocks identify a p-block exactly.
    let len = keys.len();
    let mut ranks = keys.clone();
    let mut width = 1;
    let mut periods = vec![0; len];
    let mut pending: std::collections::BTreeSet<_> = (0..len.saturating_sub(2)).collect();
    for p in 1..=len / 3 {
        if pending.first().is_none_or(|&i| i + 3 * p > len) {
            break;
        }
        if p == 2 * width {
            let mut pairs = std::collections::HashMap::new();
            ranks = (0..=len - p).map(|i| {
                *pairs.entry((ranks[i], ranks[i + width])).or_insert(i)
            }).collect();
            width = p;
        }
        let equal = |i: usize| {
            ranks[i] == ranks[i + p] && ranks[i + p - width] == ranks[i + 2 * p - width]
        };
        for anchor in (0..=len - 2 * p).step_by(p) {
            if !equal(anchor) {
                continue;
            }
            // Within p positions of a matching anchor, matches are contiguous:
            // overlapping comparisons cover every intermediate shift.
            let extent = |limit: usize, left: bool| {
                let mut lo = 0;
                let mut hi = limit + 1;
                while hi - lo > 1 {
                    let mid = (lo + hi) / 2;
                    if equal(if left { anchor - mid } else { anchor + mid }) {
                        lo = mid;
                    } else {
                        hi = mid;
                    }
                }
                lo
            };
            let left = extent(p.min(anchor), true);
            let right = extent(p.min(len - 2 * p - anchor), false);
            if left + right >= p {
                let starts = anchor - left..=anchor + right - p;
                while let Some(&i) = pending.range(starts.clone()).next() {
                    periods[i] = p;
                    pending.remove(&i);
                }
            }
        }
    }

    let mut removed = Vec::new();
    let mut i = 0;
    while i < len {
        let p = periods[i];
        if p == 0 {
            i += 1;
            continue;
        }
        let mut end = i + 3 * p;
        while end + p <= len && keys[i..i + p] == keys[end..end + p] {
            end += p;
        }
        removed.push(spans[i + p - 1].end..spans[end - 1].end);
        i = end;
    }
    removed
}

// Match speech-text's subtitle sound vocabulary; other asterisk spans retain their words.
fn sound_direction(text: &str) -> bool {
    const SOUND_STEMS: &[&str] = &[
        "laugh", "chuckl", "giggl", "sigh", "applau", "music", "singing", "cries", "crying", "sobs", "sobbing", "scream",
        "cough", "gasp", "groan", "whisper", "inaudib", "sniff", "grunt", "moan", "yawn", "shout", "clap", "cheer",
        "noise", "silence", "static", "beep", "ringing", "knock", "footstep", "explosion", "gunshot", "thunder",
        "bark", "growl", "sneez", "humming", "whistl", "panting", "breath", "screech", "crash",
        "смех", "смеёт", "смеет", "хохот", "вздох", "вздых", "музык", "аплодис", "плач", "крик", "кричит", "кашл",
        "шёпот", "шепот", "шепч", "стон", "тишин", "звон", "стук", "выстрел", "взрыв", "гром", "дыхан", "всхлип",
        "risa", "suspir", "música", "aplaus", "llant", "grita", "grito", "susurr",
        "rire", "rires", "soupir", "musique", "applaudi", "pleur", "touss", "chuchot",
        "riso", "risad", "choro", "tosse", "sussurr",
    ];
    const SOUND_WORDS: &[&str] = &["ríe", "ríen", "rit", "rient", "cri", "cris", "tos", "sob", "hum", "hums"];
    const SOUND_CJK: &[&str] = &["笑", "音乐", "叹", "掌声", "哭", "咳", "尖叫", "低语", "音楽", "拍手", "泣"];
    let count = text.split_whitespace().count();
    if !(1..=4).contains(&count) {
        return false;
    }
    let mut letters = text.chars().filter(|c| c.is_alphabetic());
    if count > 1 && letters.clone().count() > 1 && letters.all(char::is_uppercase) {
        return true;
    }
    let lower = text.to_lowercase();
    SOUND_CJK.iter().any(|s| lower.contains(s))
        || lower.split(|c: char| !c.is_alphanumeric()).any(|word| {
            SOUND_WORDS.contains(&word) || SOUND_STEMS.iter().any(|prefix| word.starts_with(prefix))
        })
}

fn chat_label(text: &str) -> Option<Range<usize>> {
    let leading = text.trim_start();
    let (open, close) = match leading.chars().next()? {
        '[' => ('[', ']'),
        '【' => ('【', '】'),
        _ => return None,
    };
    let body = leading.strip_prefix(open)?;
    let end = body.find([open, close])?;
    let rest = body[end..].strip_prefix(close)?;
    let note = &body[..end];
    if note.chars().count() > 300 || !chat_timestamp(note.trim_start_matches(['[', '【'])
        .trim_end_matches([']', '】']).trim()) {
        return None;
    }
    let rest = rest.trim_start_matches([' ', '\t']);
    let (label, speech) = rest.split_once(':')?;
    let label = label.trim_end_matches([' ', '\t']);
    if !speech.starts_with(char::is_whitespace) || !label.starts_with(|c: char| letter(c) || c.is_numeric()) {
        return None;
    }
    for (i, part) in label.split([' ', '\t']).filter(|s| !s.is_empty()).enumerate() {
        if i > 1 || part.chars().count() > 21 - i
            || !part.chars().all(|c| letter(c) || c.is_numeric() || "_.'#-".contains(c))
        {
            return None;
        }
    }
    let start = text.len() - rest.len();
    Some(start..start + label.len())
}

fn chat_timestamp(note: &str) -> bool {
    let time = |s: &str| {
        let mut fields = s.split(':');
        let valid = |part: &str, max: u8| part.len() == 2 && part.bytes().all(|b| b.is_ascii_digit())
            && part.parse::<u8>().is_ok_and(|n| n <= max);
        fields.next().is_some_and(|v| valid(v, 23)) && fields.next().is_some_and(|v| valid(v, 59))
            && fields.next().is_none_or(|v| valid(v, 59)) && fields.next().is_none()
    };
    if time(note) {
        return true;
    }
    let Some(sep) = note.chars().find(|c| "./-".contains(*c)) else { return false };
    let mut fields = note.splitn(3, sep).map(|s| s.trim_matches([' ', '\t']));
    let short = |s: &str| s.len() <= 2 && s.bytes().all(|b| b.is_ascii_digit());
    let Some(a) = fields.next().filter(|s| short(s)).and_then(|s| s.parse::<u32>().ok()) else { return false };
    let Some(b) = fields.next().filter(|s| short(s)).and_then(|s| s.parse::<u32>().ok()) else { return false };
    let Some(last) = fields.next() else { return false };
    let mut parts = last.splitn(2, [' ', '\t']);
    let Some(year) = parts.next() else { return false };
    if year.len() != 4 || !year.bytes().all(|b| b.is_ascii_digit())
        || parts.next().is_some_and(|s| !time(s.trim_start_matches([' ', '\t'])))
    {
        return false;
    }
    let Ok(year) = year.parse::<u32>() else { return false };
    let valid = |day, month| {
        let days = match month {
            2 if year % 4 == 0 && (year % 100 != 0 || year % 400 == 0) => 29,
            2 => 28,
            4 | 6 | 9 | 11 => 30,
            1..=12 => 31,
            _ => return false,
        };
        (1..=days).contains(&day)
    };
    year > 0 && (valid(a, b) || valid(b, a))
}

// Unicode Nd consists of consecutive sets of ten digits. is_numeric also
// accepts fractions, superscripts and Roman numerals, which PAUSE does not.
fn decimal_digit(c: char) -> bool {
    const ZEROES: &[u32] = &[
        0x30, 0x660, 0x6f0, 0x7c0, 0x966, 0x9e6, 0xa66, 0xae6, 0xb66, 0xbe6,
        0xc66, 0xce6, 0xd66, 0xde6, 0xe50, 0xed0, 0xf20, 0x1040, 0x1090, 0x17e0,
        0x1810, 0x1946, 0x19d0, 0x1a80, 0x1a90, 0x1b50, 0x1bb0, 0x1c40, 0x1c50,
        0xa620, 0xa8d0, 0xa900, 0xa9d0, 0xa9f0, 0xaa50, 0xabf0, 0xff10,
        0x104a0, 0x10d30, 0x10d40, 0x11066, 0x110f0, 0x11136, 0x111d0, 0x112f0,
        0x11450, 0x114d0, 0x11650, 0x116c0, 0x116d0, 0x116da, 0x11730, 0x118e0,
        0x11950, 0x11bf0, 0x11c50, 0x11d50, 0x11da0, 0x11f50, 0x16130,
        0x16a60, 0x16ac0, 0x16b50, 0x16d70, 0x1ccf0, 0x1d7ce, 0x1d7d8, 0x1d7e2,
        0x1d7ec, 0x1d7f6, 0x1e140, 0x1e2f0, 0x1e4f0, 0x1e5f1, 0x1e950, 0x1fbf0,
    ];
    let n = c as u32;
    let i = ZEROES.partition_point(|&zero| zero <= n);
    i > 0 && n - ZEROES[i - 1] < 10
}

fn decimal_digits(s: &str) -> bool {
    !s.is_empty() && s.chars().all(decimal_digit)
}

fn piece_command(cmd: &str) -> bool {
    let number = if let Some(tail) = cmd.strip_prefix("pause").filter(|s| s.starts_with(char::is_whitespace)) {
        let value = tail.trim_start();
        value.strip_suffix("ms").or_else(|| value.strip_suffix('s')).unwrap_or(value).trim_end()
    } else if let Some(tail) = cmd.strip_prefix("rate").and_then(|s| s.trim_start().strip_prefix(':')) {
        tail.trim_start()
    } else {
        return false;
    };
    number.split_once(['.', ',']).map_or_else(|| decimal_digits(number), |(a, b)| decimal_digits(a) && decimal_digits(b))
}

fn validate_visible(speech: &str, owners: &[Provenance], selection: &Range<usize>) -> Result<(), Error> {
    let stream = Projection { text: speech.to_owned(), owners: owners.to_vec() };
    let check = |range: Range<usize>| {
        let raw = &stream.text[range.clone()];
        let say = raw.trim();
        if say.is_empty() {
            return Ok(());
        }
        let start = range.start + raw.len() - raw.trim_start().len();
        Projection {
            text: say.to_owned(),
            owners: stream.owners[start..start + say.len()].to_vec(),
        }.check_piece(selection)
    };
    // Pause and rate tokens split Say pieces before any inline processing,
    // including when the control occurs inside a passthrough attribute.
    let mut from = 0;
    for (at, _) in stream.text.match_indices('[') {
        if at < from {
            continue;
        }
        let tail = &stream.text[at + 1..];
        let Some(n) = tail.find(['[', ']']) else { break };
        if !tail[n..].starts_with(']') {
            continue;
        }
        let cmd = tail[..n].trim().to_ascii_lowercase().replace('ſ', "s");
        let mut start = at;
        let mut end = at + n + 2;
        if !piece_command(&cmd) && stream.text[..at].ends_with('<') && stream.text[end..].starts_with('>') {
            start -= 1;
            end += 1;
            if decimal_digits(&cmd) {
                let prefix = stream.text[..start].trim_end();
                let Some((sil, _)) = prefix.char_indices().rev().nth(2) else { continue };
                if prefix[sil..].to_ascii_lowercase().replace('ſ', "s") != "sil" {
                    continue;
                }
                start = sil;
            } else if !matches!(cmd.as_str(), "tiny" | "small" | "medium" | "large" | "huge") {
                continue;
            }
        } else if !piece_command(&cmd) {
            continue;
        }
        require_owner(&stream.owners[start..end])?;
        check(from..start)?;
        from = end;
    }
    check(from..stream.text.len())
}

fn scan_markup(source: &str, protected: &[(Range<usize>, &str)]) -> Result<(), Error> {
    let covered = |start: usize, end: usize| {
        let i = protected.partition_point(|(r, _)| r.end <= start);
        if protected.get(i).is_some_and(|(r, _)| r.start <= start && end <= r.end) {
            Ok(())
        } else {
            Err(Error::Markup)
        }
    };
    let mut stack = Vec::new();
    let mut paired_events = std::collections::HashSet::new();
    let mut events = std::collections::HashMap::<String, Vec<usize>>::new();
    for (at, _) in source.match_indices('<') {
        let tail = &source[at + 1..];
        let end = tail.find(['<', '>']).ok_or(Error::Markup)?;
        if tail.as_bytes()[end] != b'>' {
            return Err(Error::Markup);
        }
        let tag = tail[..end].trim();
        let event: String = tag.trim_start_matches('/').trim().chars().map(ascii_fold).collect();
        if tag.starts_with('/') {
            if let Some(start) = events.get_mut(&event).and_then(Vec::pop) {
                paired_events.insert(start);
            }
        } else if matches!(tag, "laugh" | "breath" | "sigh") || matches!(event.as_str(), "break" | "mark") {
            events.entry(event).or_default().push(at);
        }
    }
    let mut phoneme_open = false;
    let mut at = 0;
    while at < source.len() {
        let rest = &source[at..];
        let c = rest.chars().next().expect("nonempty suffix");
        let mut end = at + c.len_utf8();
        let closing = match c {
            '<' => {
                let (raw, _) = rest[1..].split_once('>').ok_or(Error::Markup)?;
                end = at + raw.len() + 2;
                if raw.contains('<') || raw.trim().is_empty() {
                    return Err(Error::Markup);
                }
                let tag = raw.trim();
                let name = if tag.contains('=') {
                    tag.split_whitespace().next().ok_or(Error::Markup)?
                } else {
                    tag
                };
                match tag {
                    "|phoneme_start|" if phoneme_open => return Err(Error::Markup),
                    "|phoneme_start|" => {
                        phoneme_open = true;
                        stack.push((Scope::Phoneme, at));
                        None
                    }
                    "|phoneme_end|" => {
                        phoneme_open = false;
                        Some(Scope::Phoneme)
                    }
                    tag if tag.starts_with('/') => Some(Scope::Element(tag[1..].trim())),
                    tag if tag.starts_with('[') && tag.ends_with(']') => {
                        covered(at, end)?;
                        None
                    }
                    tag if tag.ends_with('/') || (tag.starts_with('|') && tag.ends_with('|'))
                        || (!paired_events.contains(&at) && (matches!(name, "laugh" | "breath" | "sigh")
                            || matches!(name.chars().map(ascii_fold).collect::<String>().as_str(), "break" | "mark"))) => {
                        covered(at, end)?;
                        None
                    }
                    _ => {
                        stack.push((Scope::Element(name), at));
                        None
                    }
                }
            }
            '>' => return Err(Error::Markup),
            '[' | '【' => {
                stack.push((Scope::Bracket(if c == '[' { ']' } else { '】' }), at));
                None
            }
            ']' | '】' => Some(Scope::Bracket(c)),
            '*' if rest.starts_with("**") => {
                end = at + 2;
                if let Some((Scope::Accent, start)) = stack.last() {
                    let content = &source[*start + 2..at];
                    if content.is_empty() || content.contains(['*', '\n']) || content.chars().count() > 80 {
                        return Err(Error::Markup);
                    }
                    Some(Scope::Accent)
                } else {
                    stack.push((Scope::Accent, at));
                    None
                }
            }
            _ => {
                if c.is_control() && !matches!(c, '\t' | '\r' | '\n') {
                    covered(at, end)?;
                }
                None
            }
        };
        if let Some(expected) = closing {
            let (actual, start) = stack.pop().ok_or(Error::Markup)?;
            let same_ssml = match (&expected, &actual) {
                (Scope::Element(a), Scope::Element(b)) => {
                    matches!(ssml_name(a).as_str(), "speak" | "p" | "s" | "prosody" | "say-as"
                        | "voice" | "lang" | "mark" | "audio" | "sub" | "break")
                        && a.chars().map(ascii_fold).eq(b.chars().map(ascii_fold))
                }
                _ => false,
            };
            if expected != actual && !same_ssml {
                return Err(Error::Markup);
            }
            covered(start, end)?;
        }
        at = end;
    }
    if !stack.is_empty() {
        return Err(Error::Markup);
    }
    Ok(())
}

pub fn suggest_with<'a>(
    source: &'a str,
    selected: Range<usize>,
    inputs: ProposalInputs<'_>,
) -> Result<Vec<Piece<'a>>, Error> {
    if source.len() > 128 * 1024 || inputs.choices.len() > 256
        || inputs.parsed_plus.len() > 256 || inputs.protected.len() > source.len()
    {
        return Err(Error::Limit);
    }
    let mut offsets: Vec<_> = source.char_indices().map(|(i, _)| i).collect();
    offsets.push(source.len());
    let mut boundaries = vec![false; source.len() + 1];
    for (i, _) in source.grapheme_indices(true) {
        boundaries[i] = true;
    }
    boundaries[source.len()] = true;
    let bytes = |r: &Range<usize>| {
        let start = *offsets.get(r.start).ok_or(Error::Range)?;
        let end = *offsets.get(r.end).ok_or(Error::Range)?;
        if start >= end || !boundaries[start] || !boundaries[end] {
            return Err(Error::Range);
        }
        Ok(start..end)
    };
    let selection = bytes(&selected)?;
    if selection.len() > 16 * 1024 {
        return Err(Error::Limit);
    }

    let mask = word_mask(source);
    let mut words = Vec::new();
    let mut interior = vec![false; source.len() + 1];
    for (at, word) in mask.unicode_word_indices() {
        let range = at..at + word.len();
        interior[at + 1..range.end].fill(true);
        if overlaps(&range, &selection) {
            if !boundaries[range.start] || !boundaries[range.end] {
                return Err(Error::Range);
            }
            if !inside(&range, &selection) {
                return Err(Error::SplitWord);
            }
            if words.len() == 256 || word.len() > 96 {
                return Err(Error::Limit);
            }
            words.push(range);
        }
    }
    let mut protected = Vec::new();
    for span in inputs.protected {
        let r = bytes(&span.scalars)?;
        if interior[r.start] || interior[r.end] {
            return Err(Error::SplitWord);
        }
        if overlaps(&r, &selection) && !inside(&r, &selection) {
            return Err(Error::Overlap);
        }
        protected.push((r, span.exact));
    }
    protected.sort_by_key(|(r, _)| r.start);
    let mut cursor = 0;
    for (r, exact) in &protected {
        if cursor > r.start {
            return Err(Error::Overlap);
        }
        if &source[r.clone()] != *exact {
            return Err(Error::Stale);
        }
        cursor = r.end;
    }
    validate_markup(source, &protected, &selection)?;
    protected.retain(|(r, _)| inside(r, &selection));
    words.retain(|word| !protected.iter().any(|(r, _)| overlaps(word, r)));

    let exact_range = |scalars: &Range<usize>, exact: &str| {
        let r = bytes(scalars)?;
        if &source[r.clone()] != exact {
            return Err(Error::Stale);
        }
        Ok(r)
    };
    for (i, choice) in inputs.choices.iter().enumerate() {
        if !words.contains(&exact_range(&choice.scalars, choice.exact)?) {
            return Err(Error::SplitWord);
        }
        if inputs.choices[..i].iter().any(|other| other.scalars == choice.scalars) {
            return Err(Error::Overlap);
        }
        if !matches!(choice.origin, Origin::Author | Origin::Lexical | Origin::Context) {
            return Err(Error::InvalidChoice);
        }
    }
    for (i, receipt) in inputs.parsed_plus.iter().enumerate() {
        let range = exact_range(&receipt.scalars, receipt.exact)?;
        let local = receipt.plus.checked_sub(receipt.scalars.start).ok_or(Error::InvalidPlus)?;
        let mut chars = receipt.exact.chars();
        if chars.by_ref().position(|c| c == '+') != Some(local)
            || !chars.next().is_some_and(plus_vowel)
            || chars.any(|c| c == '+')
        {
            return Err(Error::InvalidPlus);
        }
        if !words.contains(&range) {
            return Err(Error::SplitWord);
        }
        if inputs.parsed_plus[..i].iter().any(|other| other.scalars == receipt.scalars) {
            return Err(Error::Overlap);
        }
    }

    let mut spans: Vec<_> = words.into_iter().map(|r| (r, false)).collect();
    spans.extend(protected.into_iter().map(|(r, _)| (r, true)));
    spans.sort_by_key(|(r, _)| r.start);
    let mut pieces = Vec::new();
    let mut push = |range: Range<usize>, outcome| {
        let scalar = |byte| offsets.binary_search(&byte).expect("source character boundary");
        pieces.push(Piece {
            scalars: scalar(range.start)..scalar(range.end),
            exact: &source[range.clone()],
            bytes: range,
            outcome,
        });
    };
    cursor = selection.start;
    for (range, protected) in spans {
        if cursor < range.start {
            push(cursor..range.start, Outcome::Gap);
        }
        let outcome = if protected {
            Outcome::ProtectedAuthorReading
        } else {
            let choice = inputs.choices.iter().find(|c| offsets[c.scalars.start] == range.start);
            let plus = inputs.parsed_plus.iter().any(|p| offsets[p.scalars.start] == range.start);
            classify(&source[range.clone()], choice, plus)?
        };
        cursor = range.end;
        push(range, outcome);
    }
    if cursor < selection.end {
        push(cursor..selection.end, Outcome::Gap);
    }
    Ok(pieces)
}

fn listed_stresses(plain: &str) -> Option<&'static [usize]> {
    match plain {
        "мука" | "муку" | "замок" => Some(&[0, 1]),
        "ёлка" | "ёлки" | "чай" | "май" | "йод" | "край" | "ёж" | "мир" => Some(&[0]),
        "молоко" => Some(&[2]),
        _ => None,
    }
}

fn classify(word: &str, choice: Option<&ScalarStressChoice<'_>>, plus: bool) -> Result<Outcome, Error> {
    use Outcome::*;
    let normalized: String = word.to_lowercase().nfc().collect();
    let mut plain = String::new();
    let mut stresses = Vec::new();
    let mut vowels = 0;
    let mut previous_vowel = false;
    let mut letters = normalized.chars().peekable();
    while let Some(c) = letters.next() {
        match c {
            '+' if plus => {
                if !letters.peek().is_some_and(|&next| Kind::Ru.is_vowel(next)) {
                    return Err(Error::InvalidPlus);
                }
                stresses.push((vowels, Origin::ParsedPlus));
            }
            '\u{301}' if previous_vowel => stresses.push((vowels - 1, Origin::Acute)),
            'а'..='я' | 'ё' => {
                plain.push(c);
                if c == 'ё' {
                    stresses.push((vowels, Origin::Yo));
                }
                if Kind::Ru.is_vowel(c) {
                    vowels += 1;
                }
            }
            _ if plus => return Err(Error::InvalidPlus),
            _ if choice.is_some() => return Err(Error::InvalidChoice),
            _ => return Ok(ReadManually),
        }
        previous_vowel = Kind::Ru.is_vowel(c);
    }
    if let Some(c) = choice {
        if c.vowel >= vowels {
            return Err(Error::InvalidChoice);
        }
        stresses.push((c.vowel, c.origin));
    }
    let stress = stresses.first().copied();
    if stresses.iter().any(|&(v, _)| Some(v) != stress.map(|s| s.0)) {
        return Ok(ConflictingReadings);
    }
    let Some(allowed) = listed_stresses(&plain) else {
        return Ok(if stress.is_none() && vowels > 1 { NeedsStress } else { ReadManually });
    };
    let candidate = |vowel, origin| {
        let (at, c) = plain.char_indices().filter(|&(_, c)| Kind::Ru.is_vowel(c))
            .nth(vowel).expect("listed vowel");
        let mut marked = plain.clone();
        marked.insert(at + c.len_utf8(), '\u{301}');
        Candidate { vowel, origin, ipa: cyr::read(Kind::Ru, &marked, Style::Improved) }
    };
    Ok(match stress {
        Some((v, _)) if !allowed.contains(&v) => ConflictingReadings,
        Some((v, Origin::Context)) => ContextOption(candidate(v, Origin::Context)),
        Some((v, Origin::Lexical)) => LexicalOption(vec![candidate(v, Origin::Lexical)]),
        Some((v, origin)) => Proposal(candidate(v, origin)),
        None => LexicalOption(allowed.iter().map(|&v| candidate(v, Origin::Lexical)).collect()),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shortest_repeated_phrase_matches_direct_search() {
        for bits in 0..1024 {
            let words: Vec<_> = (0..10).map(|i| if bits & (1 << i) == 0 { "a" } else { "b" }).collect();
            let mut expected = Vec::new();
            let mut start = 0;
            while start < words.len() {
                let remaining = &words[start..];
                let repeat = (1..=remaining.len() / 3).find_map(|width| {
                    let copies = remaining.chunks_exact(width)
                        .take_while(|chunk| *chunk == &remaining[..width]).count();
                    (copies >= 3).then_some((width, copies))
                });
                if let Some((width, copies)) = repeat {
                    let end = start + width * copies;
                    expected.push(2 * (start + width) - 1..2 * end - 1);
                    start = end;
                } else {
                    start += 1;
                }
            }
            assert_eq!(loop_ranges(&words.join(" ")), expected, "{words:?}");
        }
    }

    #[test]
    fn no_guess() {
        assert_eq!(classify("фарала", None, false), Ok(Outcome::NeedsStress));
        assert_eq!(classify("фарала́", None, false), Ok(Outcome::ReadManually));
        assert_eq!(classify("мука", None, false).unwrap(), Outcome::LexicalOption(vec![
            Candidate { vowel: 0, origin: Origin::Lexical, ipa: "mˈukə".into() },
            Candidate { vowel: 1, origin: Origin::Lexical, ipa: "mʊkˈa".into() },
        ]));
    }

    #[test]
    fn source_marks() {
        assert_eq!(classify("ёлка́", None, false), Ok(Outcome::ConflictingReadings));
        assert_eq!(classify("му́ка́", None, false), Ok(Outcome::ConflictingReadings));
        assert_eq!(classify("м+ука", None, false), Ok(Outcome::ReadManually));
        assert_eq!(classify("м+ка", None, true), Err(Error::InvalidPlus));
    }
}
