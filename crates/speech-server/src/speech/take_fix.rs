//! Where a failed take went wrong and how to mend it without voicing the whole block again. The words of the block,
//! sentence by sentence, are aligned with the words recognition heard and their times: a sentence with words missed,
//! extra, wrong or stretched is voiced again alone and put in its place; a tail after the last word is cut, a gap
//! inside is shortened. A defect of the whole sound, or a block of one sentence, is voiced again whole.

use crate::audio::qc::Check;

/// Defects of the whole sound that no piece of the take can mend.
const WHOLE: [&str; 8] = ["runaway", "cutoff", "silence", "hum", "noise", "clipping", "whistle", "click"];
/// Sound kept around a cut, so the breath and the room of the take stay.
const MARGIN: f64 = 0.08;
/// What of a gap or a tail is kept.
/// The silence a cut keeps at each of its edges, seconds.
pub const KEEP: f64 = 0.25;

#[derive(Debug, Clone, PartialEq)]
pub enum Edit {
    /// Take out `from..to` seconds. `asked` is the inserted silence the text asks for at this boundary: it is what the
    /// repair may take from the take's inserted-silence record (zero for an unannotated gap).
    Cut { from: f64, to: f64, asked: f64 },
    /// Voice sentence `sentence` alone and put it over `from..to`.
    Revoice { sentence: usize, from: f64, to: f64 },
}

impl Edit {
    pub fn from(&self) -> f64 {
        match self {
            Edit::Cut { from, .. } | Edit::Revoice { from, .. } => *from,
        }
    }
}


/// Where each expected word appears in the written source, in order, for the pauses between them. A normalized word (a
/// number spelled out, a stress mark) is not found literally: its boundary is then unknown and no silence is claimed.
fn source_positions(source: &str, words: &[(String, usize)]) -> Vec<Option<(usize, usize)>> {
    let mut out = Vec::with_capacity(words.len());
    let mut cursor = 0usize;
    for (word, _) in words {
        let word = word.trim();
        if word.is_empty() {
            out.push(None);
            continue;
        }
        match find_word_ci(source, cursor, word) {
            Some((start, end)) => {
                out.push(Some((start, end)));
                cursor = end;
            }
            None => out.push(None),
        }
    }
    out
}


/// Find a written word in the source from `cursor`, ignoring case (the expected words are normalized to lower case): its
/// start and end byte offsets, so the markup between two words can be read.
fn find_word_ci(source: &str, cursor: usize, word: &str) -> Option<(usize, usize)> {
    // the source is matched by spoken tokens, not by substrings: `a` must not be found inside `pause`, and a prepared word
    // (`c+at` -> `cat`) matches the token it was prepared from
    static TOKEN: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    let token = TOKEN.get_or_init(|| regex::Regex::new(r"[\p{L}\p{N}+]+").expect("a spoken token is a valid expression"));
    let said = |text: &str| text.chars().filter(|c| c.is_alphanumeric()).flat_map(char::to_lowercase).collect::<String>();
    let wanted = said(word);
    if wanted.is_empty() {
        return None;
    }
    token.find_iter(&source[cursor..]).find_map(|found| {
        let start = cursor + found.start();
        let before = &source[..start];
        let inside_markup = before.rfind('[').is_some_and(|open| before.rfind(']').is_none_or(|close| open > close));
        if inside_markup {
            return None;
        }
        let candidate = said(found.as_str());
        if candidate == wanted {
            return Some((start, cursor + found.end()));
        }
        let han = word.chars().any(|c| c as u32 >= 0x3400 && c as u32 <= 0x9fff);
        if han {
            found.as_str().find(word).map(|at| (start + at, start + at + word.len()))
        } else {
            None
        }
    })
}
/// The inserted silence the written text asks for between two adjacent expected words: the markup between them is read as
/// a small two-sided phrase, so an inserted `[pause 3s]` counts and text without a pause asks for nothing.
fn asked_between(source: &str, positions: &[Option<(usize, usize)>], a: usize, b: usize) -> f64 {
    let (Some((_, end)), Some((start, _))) = (positions.get(a).copied().flatten(), positions.get(b).copied().flatten()) else {
        return 0.0;
    };
    if start < end {
        return 0.0;
    }
    let between = &source[end..start];
    crate::text::markup::written_pause(&format!("a {between} b")).inserted_inner_s.max(0.0)
}

/// The pause a timing check may excuse after each recognised word, as `(inserted, timing)` seconds: the pause the written
/// text asks for after the word it stands for - recognition gives such a pause to the word before it, so only that word
/// may sound longer by it. `timing` is the whole allowance (an ellipsis asks for a pause in the timing checks but inserts
/// no silence), `inserted` the part the synthesis really puts in the sound, which a take's own record may take away. The
/// pause written after the last word belongs to the last word. A word the written text does not name maps to no boundary.
pub(crate) fn pause_after(source: &str, spoken: &str, lang: &str, timed: &[(String, f64, f64)]) -> Vec<(f64, f64)> {
    let mut out = vec![(0.0, 0.0); timed.len()];
    let e = expected(&[spoken.to_string()], lang);
    let h = heard(timed, lang);
    if e.is_empty() || h.is_empty() {
        return out;
    }
    let positions = source_positions(source, &e);
    let allow = |i: usize| -> (f64, f64) {
        let Some((_, end)) = positions.get(i).copied().flatten() else { return (0.0, 0.0) };
        match positions.get(i + 1).copied().flatten() {
            Some((next, _)) if next >= end => {
                let p = crate::text::markup::written_pause(&format!("a {} b", &source[end..next]));
                (p.inserted_inner_s.max(0.0), p.inner_s.max(0.0))
            }
            Some(_) => (0.0, 0.0),
            None => {
                let p = crate::text::markup::written_pause(&format!("a {}", &source[end..]));
                (p.inserted_s.max(0.0), p.total_s.max(0.0))
            }
        }
    };
    for (i, j, _) in align(&e, &h) {
        if let (Some(i), Some(j)) = (i, j) {
            let seen = allow(i);
            let slot = &mut out[h[j].token];
            *slot = (slot.0.max(seen.0), slot.1.max(seen.1));
        }
    }
    out
}
#[derive(Debug, Default, PartialEq)]
pub struct Plan {
    /// The block's written sentences, markup kept (a written pause stays in the sentence voiced again): the synthesis
    /// prepares each of them once, so they are not the words the check compared against.
    pub sentences: Vec<String>,
    pub edits: Vec<Edit>,
    /// Nothing to mend in place: the block is voiced again whole.
    pub whole: bool,
}

#[derive(Clone)]
struct Heard {
    word: String,
    /// Written in digits: the text reads it out, so any word of it may match.
    wild: bool,
    start: f64,
    end: f64,
    /// The recogniser's timed token this word came from: one token normalizing to several words (`你好`, `well-known`)
    /// shares one interval, and the take cannot be cut between them.
    token: usize,
}

fn heard(timed: &[(String, f64, f64)], lang: &str) -> Vec<Heard> {
    let mut out = Vec::new();
    for (token, (w, a, z)) in timed.iter().enumerate() {
        if w.chars().any(|c| c.is_ascii_digit()) {
            out.push(Heard { word: w.clone(), wild: true, start: *a, end: *z, token });
        } else {
            for t in crate::audio::qc::normalize_in(w, lang) {
                out.push(Heard { word: t, wild: false, start: *a, end: *z, token });
            }
        }
    }
    out
}

/// The words of each sentence as the check compares them, numbers read out.
fn expected(sentences: &[String], lang: &str) -> Vec<(String, usize)> {
    let mut out = Vec::new();
    for (k, s) in sentences.iter().enumerate() {
        let said = if lang == "ru" { crate::text::normalize_ru::normalize(s).text } else { s.clone() };
        out.extend(crate::audio::qc::normalize_in(&said, lang).into_iter().map(|w| (w, k)));
    }
    out
}

/// Levenshtein alignment: (expected index, heard index, whether they agree); a wild heard word agrees at half a cost.
fn align(e: &[(String, usize)], h: &[Heard]) -> Vec<(Option<usize>, Option<usize>, bool)> {
    let (n, m) = (e.len(), h.len());
    let sub = |i: usize, j: usize| if h[j].wild { 0.5 } else if e[i].0 == h[j].word { 0.0 } else { 1.0 };
    let mut d = vec![vec![0.0f64; m + 1]; n + 1];
    for (i, row) in d.iter_mut().enumerate() {
        row[0] = i as f64;
    }
    for j in 0..=m {
        d[0][j] = j as f64;
    }
    for i in 1..=n {
        for j in 1..=m {
            d[i][j] = (d[i - 1][j] + 1.0).min(d[i][j - 1] + 1.0).min(d[i - 1][j - 1] + sub(i - 1, j - 1));
        }
    }
    let (mut i, mut j) = (n, m);
    let mut out = Vec::new();
    while i > 0 || j > 0 {
        if i > 0 && j > 0 && (d[i][j] - (d[i - 1][j - 1] + sub(i - 1, j - 1))).abs() < 1e-9 {
            out.push((Some(i - 1), Some(j - 1), h[j - 1].wild || e[i - 1].0 == h[j - 1].word));
            i -= 1;
            j -= 1;
        } else if i > 0 && (d[i][j] - (d[i - 1][j] + 1.0)).abs() < 1e-9 {
            out.push((Some(i - 1), None, false));
            i -= 1;
        } else {
            out.push((None, Some(j - 1), false));
            j -= 1;
        }
    }
    out.reverse();
    out
}

/// The words of `text` with the place each covers in it as `(token, start, end)` char indices, tokenized as the check
/// normalizes them: a run of CJK characters is a word each, a number written apart (`12:00`, `10 30`) is one word, and a
/// number followed only by letters is its digits (`18th` is 18). Synthesis markup is no word of its own, as the check's
/// `normalize` drops it; the spans stay the indices of the chars in the block as written.
fn expected_spans(text: &str) -> Vec<(String, usize, usize)> {
    let mut out: Vec<(String, usize, usize)> = Vec::new();
    let mut word = String::new();
    let mut start = 0usize;
    let flush = |out: &mut Vec<(String, usize, usize)>, word: &mut String, start: usize, end: usize| {
        if word.is_empty() {
            return;
        }
        let lower = word.to_lowercase().replace('ё', "е");
        let lead: String = lower.chars().take_while(char::is_ascii_digit).collect();
        let rest = &lower[lead.len()..];
        let token = if !lead.is_empty() && rest.chars().all(char::is_alphabetic) { lead } else { lower };
        match out.last_mut() {
            Some(last) if last.0.chars().all(|c| c.is_ascii_digit()) && token.chars().all(|c| c.is_ascii_digit()) => {
                last.0.push_str(&token);
                last.2 = end;
            }
            _ => out.push((token, start, end)),
        }
        word.clear();
    };
    for (c, at) in crate::text::markup::visible_chars(text) {
        if crate::audio::flags::is_cjk(c) {
            flush(&mut out, &mut word, start, at);
            out.push((c.to_string(), at, at + 1));
        } else if c.is_alphanumeric() || c == '\'' {
            if word.is_empty() {
                start = at;
            }
            word.push(c);
        } else {
            flush(&mut out, &mut word, start, at);
        }
    }
    flush(&mut out, &mut word, start, text.chars().count());
    // a stress marker attached to a word is no word of its own, but it is part of the pronunciation instruction of that
    // word: the range and the phrase placed over it must carry the marker too
    let chars: Vec<char> = text.chars().collect();
    let vowel = |c: char| matches!(c, 'А' | 'а' | 'Е' | 'е' | 'Ё' | 'ё' | 'И' | 'и' | 'О' | 'о' | 'У' | 'у' | 'Ы' | 'ы' | 'Э' | 'э' | 'Ю' | 'ю' | 'Я' | 'я' | 'A' | 'a' | 'E' | 'e' | 'I' | 'i' | 'O' | 'o' | 'U' | 'u' | 'Y' | 'y');
    for w in &mut out {
        if w.1 > 0 && chars[w.1 - 1] == '+' && chars.get(w.1).is_some_and(|c| vowel(*c)) {
            w.1 -= 1;
        }
    }
    out
}

/// Where the selected words sound in the take and how, or why they cannot be placed.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Span {
    /// Seconds from the take's start, the margin around the words included.
    Time(f64, f64),
    /// The check gave no word times to place the words by.
    NoWords,
    /// A word of the selection shares its time with words outside it (a CJK word or a hyphenated token the recogniser
    /// timed as one): the take cannot be cut between them.
    Shared,
}

/// A word the prepared text asks for, with the chars of the source text it stands for: a pronunciation rule or the
/// number normalizer gives one source word several prepared words, and all of them keep that source word's range.
#[derive(Clone, Debug, PartialEq)]
pub struct PreparedWord {
    pub word: String,
    /// The chars of the source text this prepared word stands for.
    pub start: usize,
    pub end: usize,
    /// Where the word starts in the prepared text, chars.
    pub at: usize,
}

/// The prepared words of `prepared` (the text the check compares the take with) with the source chars each stands for:
/// aligned in order with the words of `source`. A prepared word a rule or the normalizer added takes the range of the
/// source word it expands, so a selection maps to the whole sound of the word it replaces.
pub fn prepared_words(prepared: &str, source: &str) -> Vec<PreparedWord> {
    let p = expected_spans(prepared);
    let s = expected_spans(source);
    let words: Vec<(String, usize)> = p.iter().map(|(w, _, _)| (w.clone(), 0)).collect();
    let heard_source: Vec<Heard> = s.iter().enumerate().map(|(k, (w, a, z))| Heard { word: w.clone(), wild: false, start: *a as f64, end: *z as f64, token: k }).collect();
    // read from the end: a tie between reading an added word before or after a word two rules could name goes to the
    // reading that keeps the first words in order, so a literal `new` stays before the expansion of the word after it
    let words_rev: Vec<(String, usize)> = words.iter().rev().cloned().collect();
    let source_rev: Vec<Heard> = heard_source.iter().rev().cloned().collect();
    let steps = align(&words_rev, &source_rev);
    let mut source_of: Vec<Option<usize>> = vec![None; p.len()];
    for &(i, j, _) in &steps {
        if let (Some(i), Some(j)) = (i, j) {
            source_of[words.len() - 1 - i] = Some(heard_source.len() - 1 - j);
        }
    }
    // an added word belongs to the source word its expansion came from: a run before a word read as another belongs to
    // that word, a run after an exactly matched word to the matched word before it
    let mut ok_of: Vec<Option<bool>> = vec![None; p.len()];
    for &(i, _, ok) in &steps {
        if let Some(i) = i {
            ok_of[i] = Some(ok);
        }
    }
    let mut k = 0;
    while k < p.len() {
        if source_of[k].is_some() {
            k += 1;
            continue;
        }
        let run = k;
        while k < p.len() && source_of[k].is_none() {
            k += 1;
        }
        let prev = (0..run).rev().find_map(|x| source_of[x].map(|s| (s, ok_of[x] == Some(false))));
        let next = (k..p.len()).find_map(|x| source_of[x].map(|s| (s, ok_of[x] == Some(false))));
        let span = match (prev, next) {
            (Some((_, true)), _) => prev.map(|(s, _)| s),
            (_, Some((_, true))) => next.map(|(s, _)| s),
            (Some((s, _)), _) => Some(s),
            (_, Some((s, _))) => Some(s),
            _ => None,
        };
        for x in run..k {
            source_of[x] = span;
        }
    }
    p.into_iter().enumerate().map(|(k, (word, at, _))| {
        let (start, end) = source_of[k].and_then(|j| s.get(j)).map(|(_, a, z)| (*a, *z)).unwrap_or((at, at + word.chars().count()));
        PreparedWord { word, start, end, at }
    }).collect()
}
/// Where in the take of `text` the words of the char range `from..to` sound: `(start, end)` seconds, with the margin
/// around the words and clamped by the neighbouring sounds. `NoWords` when the check gave no word times; `Shared` when
/// the selection cuts words the recogniser timed as one spoken token, which one take interval cannot split. `prepared`
/// is the block's prepared projection: alignment on the prepared words the check compares with keeps an expansion (`NYC`
/// read as `New York City`) together with the chars of the word it expands, so the selection maps to the sound it replaces.
pub fn span(text: &str, prepared: &[PreparedWord], check: &Check, duration: f64, from: usize, to: usize) -> Span {
    if check.timed.is_empty() || to <= from {
        return Span::NoWords;
    }
    let h = heard(&check.timed, &crate::text::prep::block_lang(text, "auto"));
    let words: Vec<(String, usize)> = prepared.iter().map(|w| (w.word.clone(), 0)).collect();
    let steps = align(&words, &h);
    // the prepared word, the heard word it is read as, and whether they are the same word
    let matched: Vec<(usize, usize, bool)> = steps.iter().filter_map(|&(i, j, ok)| Some((i?, j?, ok))).collect();
    let inside = |k: usize| prepared[k].end > from && prepared[k].start < to;
    let selected: Vec<usize> = (0..prepared.len()).filter(|k| inside(*k)).collect();
    // the words one timed token normalized to share its interval: the selection must take all of them or none
    let mut prepared_of: Vec<Option<usize>> = vec![None; h.len()];
    for &(k, j, _) in &matched {
        prepared_of[j] = Some(k);
    }
    for &(k, j, _) in &matched {
        if !inside(k) {
            continue;
        }
        let token = h[j].token;
        let whole = h.iter().enumerate().all(|(x, w)| w.token != token || prepared_of[x].is_some_and(|p| inside(p)));
        if !whole {
            return Span::Shared;
        }
    }
    // the interval of each timed token, in the recogniser's order
    let tokens: Vec<(f64, f64)> = (0..check.timed.len())
        .map(|t| h.iter().filter(|x| x.token == t).fold((duration, 0.0f64), |(s, z), x| (s.min(x.start), z.max(x.end))))
        .collect();
    let mut mine: Vec<(usize, usize, bool)> = matched.iter().copied().filter(|(k, _, _)| inside(*k)).collect();
    if mine.is_empty() {
        // The selection falls on words the check did not hear: keep it between the sounds around it.
        let before = matched.iter().filter(|(k, _, _)| prepared[*k].end <= from).map(|(_, j, _)| tokens[h[*j].token].1).fold(0.0, f64::max);
        let after = matched.iter().filter(|(k, _, _)| prepared[*k].start >= to).map(|(_, j, _)| tokens[h[*j].token].0).fold(duration, f64::min);
        if after - before < 0.05 {
            return Span::NoWords;
        }
        return Span::Time(before.max(0.0), after.min(duration));
    }
    mine.sort_by_key(|(k, j, _)| (prepared[*k].at, *j));
    let (first_expected, first, _) = mine[0];
    let (last_expected, last, last_said) = *mine.last().expect("not empty");
    let first_selected = *selected.first().expect("not empty");
    let last_selected = *selected.last().expect("not empty");
    // a selected edge word the check did not hear has no times of its own: the splice takes it up to the heard neighbour
    let first_unheard = first_expected != first_selected;
    let last_unheard = last_expected != last_selected;
    // a sound beside the selected words that no prepared word claims is part of that prepared word's sound when it says
    // the same word again (a repetition the script does not have) or is another token of the same number one token of the
    // text was heard as
    let mut token_matched = vec![false; tokens.len()];
    for &(_, j, _) in &matched {
        token_matched[h[j].token] = true;
    }
    let token_words = |t: usize| h.iter().filter(|x| x.token == t).map(|x| x.word.clone()).collect::<Vec<_>>().join(" ");
    let token_numeric = |t: usize| h.iter().filter(|x| x.token == t).all(|x| x.wild || x.word.chars().all(|c| c.is_ascii_digit()));
    let numeric = |k: usize| prepared[k].word.chars().all(|c| c.is_ascii_digit());
    let mut first_h = h[first].token;
    let first_words = token_words(first_h);
    while first_h > 0 && !token_matched[first_h - 1] && (token_words(first_h - 1) == first_words || (numeric(first_expected) && token_numeric(first_h - 1))) {
        first_h -= 1;
    }
    let mut last_h = h[last].token;
    let last_words = token_words(last_h);
    while last_h + 1 < tokens.len() && !token_matched[last_h + 1] && (token_words(last_h + 1) == last_words || (numeric(last_expected) && token_numeric(last_h + 1))) {
        last_h += 1;
    }
    let prev_end = tokens.iter().take(first_h).map(|(_, z)| *z).fold(0.0, f64::max);
    let next_start = tokens.iter().skip(last_h + 1).map(|(s, _)| *s).fold(duration, f64::min);
    // the selection takes the last spoken word: the tail of the take after it goes too, terminal punctuation or not - but
    // the sounds the unselected text after the selection still asks for stay: a pause, an engine sound, a word
    let suffix: String = text.chars().skip(to).collect();
    let silent_suffix = !suffix.chars().any(|c| c.is_alphanumeric() || matches!(c, '<' | '[' | '*' | '+'));
    let reaches_end = last_selected == prepared.len() - 1 && silent_suffix;
    // the selection takes the first spoken word: the lead before it goes too, terminal punctuation or not - but the sounds
    // the unselected text before the selection still asks for stay: a pause, an engine sound, a word
    let prefix: String = text.chars().take(from).collect();
    let silent_prefix = !prefix.chars().any(|c| c.is_alphanumeric() || matches!(c, '<' | '[' | '*' | '+'));
    let starts_at_zero = first_selected == 0 && silent_prefix;
    let (first_start, _) = tokens[first_h];
    let (_, last_end) = tokens[last_h];
    let from_s = if starts_at_zero {
        0.0
    } else if first_unheard {
        prev_end.max(0.0)
    } else {
        (first_start - MARGIN).max(prev_end).max(0.0)
    };
    let to_s = if reaches_end {
        duration
    } else if last_unheard {
        next_start.min(duration)
    } else if last_said {
        (last_end + MARGIN).min(next_start).min(duration)
    } else {
        next_start.min(duration)
    };
    if to_s - from_s < 0.05 {
        return Span::NoWords;
    }
    Span::Time(from_s, to_s)
}
/// What to do with a take of `text` that failed `check`; `tail_pause` is the pause the text asks for after its last
/// words, seconds. A gap is judged by the pause written at its own boundary, never by a pause elsewhere in the block.
#[cfg(test)]
pub fn plan(text: &str, lang: &str, check: &Check, duration: f64, tail_pause: f64) -> Plan {
    plan_from(text, text, lang, check, duration, tail_pause)
}

/// The same, with the words the check compared against separate from the written text: `alignment` is the engine's
/// projection (markup, cues and stresses off), while `source` keeps the written sentences a damaged one is voiced again
/// from, so the synthesis prepares a sentence once rather than over a twice-prepared one.
#[cfg(test)]
pub fn plan_from(alignment: &str, source: &str, lang: &str, check: &Check, duration: f64, tail_pause: f64) -> Plan {
    let alignment_sentences: Vec<String> = crate::speech::text::sentences(alignment).into_iter().map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect();
    plan_projected(source, &alignment_sentences, lang, check, duration, tail_pause)
}

/// The same, with the projection cut per source sentence: one entry for each source sentence, exactly the words the
/// engine was given for it. A cue dropped from one sentence cannot shift the next, and a damaged sentence is voiced
/// again from its own written sentence.
pub fn plan_projected(source: &str, alignment: &[String], lang: &str, check: &Check, duration: f64, tail_pause: f64) -> Plan {
    let sentences: Vec<String> = crate::speech::text::sentences(source).into_iter().map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect();
    let mut plan = Plan { sentences, ..Default::default() };
    // a different sentence count means the mapping is wrong: redo the whole take rather than patch another sentence
    if check.similar == Some(false) || check.issues.iter().any(|i| WHOLE.contains(&i.as_str())) || check.timed.is_empty() || alignment.len() != plan.sentences.len() {
        plan.whole = true;
        return plan;
    }
    let e = expected(alignment, lang);
    let h = heard(&check.timed, lang);
    let steps = align(&e, &h);
    let positions = source_positions(source, &e);
    let mut heard_expected: Vec<Option<usize>> = vec![None; h.len()];
    for &(i, j, _) in &steps {
        if let (Some(i), Some(j)) = (i, j) {
            heard_expected[j] = Some(i);
        }
    }
    let count = plan.sentences.len();
    let mut bad = vec![false; count];
    let mut owner: Vec<Option<usize>> = vec![None; h.len()];
    let mut last = 0usize;
    for &(i, j, ok) in &steps {
        let k = i.map(|i| e[i].1).unwrap_or(last);
        last = k;
        if let Some(j) = j {
            owner[j] = Some(k);
        }
        if !ok && check.text_checked && !check.passed {
            bad[k] = true;
        }
    }
    let stretched = |w: &Heard| {
        let d = w.end - w.start;
        if w.wild {
            return false;
        }
        d > crate::audio::qc::STRETCH_SECS && d > w.word.chars().filter(|c| c.is_alphabetic()).count().max(1) as f64 * crate::audio::qc::STRETCH_PER_LETTER
    };
    for (j, w) in h.iter().enumerate() {
        if stretched(w) {
            bad[owner[j].unwrap_or(0)] = true;
        }
    }
    if check.issues.iter().any(|i| i == "repeat" || i == "garbled") && !bad.iter().any(|b| *b) {
        plan.whole = true;
        return plan;
    }
    // a sentence the engine is given nothing for cannot be voiced again: what was heard where it says nothing is cut out
    let silent = |k: usize| !alignment[k].chars().any(char::is_alphanumeric);
    let mut revoice_edits: Vec<Edit> = Vec::new();
    for k in (0..count).filter(|&k| bad[k]) {
        let mine: Vec<usize> = (0..h.len()).filter(|&j| owner[j] == Some(k)).collect();
        let before = h.iter().enumerate().filter(|(j, _)| owner[*j].is_some_and(|o| o < k)).map(|(_, w)| w.end).fold(0.0, f64::max);
        let after = h.iter().enumerate().filter(|(j, _)| owner[*j].is_some_and(|o| o > k)).map(|(_, w)| w.start).fold(duration, f64::min);
        if silent(k) {
            if let (Some(&f), Some(&l)) = (mine.first(), mine.last()) {
                let from = (h[f].start - MARGIN).max(before).max(0.0);
                let to = (h[l].end + MARGIN).min(after).min(duration);
                if to > from {
                    plan.edits.push(Edit::Cut { from, to, asked: 0.0 });
                }
            }
            continue;
        }
        let (a, z) = match (mine.first(), mine.last()) {
            (Some(&f), Some(&l)) => (h[f].start, h[l].end),
            _ => (before, before),
        };
        let from = (a - MARGIN).max(before).max(0.0);
        let to = if k + 1 == count { duration } else { (z + MARGIN).min(after).min(duration) };
        revoice_edits.push(Edit::Revoice { sentence: k, from, to });
    }
    if revoice_edits.len() == count {
        plan.edits.clear();
        plan.whole = true;
        return plan;
    }
    let span = |e: &Edit| match e {
        Edit::Cut { from, to, .. } | Edit::Revoice { from, to, .. } => (*from, *to),
    };
    let covered = |from: f64, to: f64| plan.edits.iter().chain(revoice_edits.iter()).any(|e| {
        let (f, t) = span(e);
        f < to && from < t
    });
    let revoiced = |t: f64| revoice_edits.iter().any(|e| matches!(e, Edit::Revoice { from, to, .. } if t >= *from && t <= *to));
    let mut cuts = Vec::new();
    for (j, w) in h.windows(2).enumerate() {
        let (a, b) = (w[0].end, w[1].start);
        if b - a <= crate::audio::qc::GAP_SECS || revoiced(a) || revoiced(b) || covered(a, b) {
            continue;
        }
        // a cut takes silence; only the pause the text writes at this boundary excuses the gap, and it is the silence the
        // take record counts. A pause written elsewhere in the block is no reason to keep a gap the text does not ask for.
        let asked = match (heard_expected.get(j).copied().flatten(), heard_expected.get(j + 1).copied().flatten()) {
            (Some(i0), Some(i1)) if i1 > i0 => asked_between(source, &positions, i0, i1),
            _ => 0.0,
        };
        if b - a > crate::audio::qc::GAP_SECS + asked {
            cuts.push(Edit::Cut { from: a + KEEP / 2.0, to: b - KEEP / 2.0, asked });
        }
    }
    if let Some(l) = h.last() {
        // only silence written after the last word is the pause the text asks for; a pause earlier in the block is no
        // reason to keep a tail
        if duration - l.end > crate::audio::qc::TAIL_SECS + tail_pause && !revoiced(l.end) && !covered(l.end, duration) {
            cuts.push(Edit::Cut { from: l.end + KEEP, to: duration, asked: 0.0 });
        }
    }
    cuts.extend(plan.edits.drain(..));
    // splice applies each edit at its original offsets, so no edit may overlap another: a cut inside a revoiced span is
    // already covered by the replacement, and two voiced sentences cannot replace the same piece of audio (whole take).
    let mut bands: Vec<(f64, f64, f64)> = cuts.into_iter().filter_map(|e| match e {
        Edit::Cut { from, to, asked } => Some((from, to, asked)),
        Edit::Revoice { .. } => None,
    }).collect();
    for (from, to) in revoice_edits.iter().map(span) {
        bands = bands
            .into_iter()
            .flat_map(|(f, t, asked)| {
                if from < t && f < to {
                    [(f, from), (to, t)].into_iter().filter(|(a, z)| a < z).map(|(a, z)| (a, z, asked.min(z - a))).collect::<Vec<_>>()
                } else {
                    vec![(f, t, asked)]
                }
            })
            .collect();
    }
    bands.sort_by(|a, b| a.0.total_cmp(&b.0));
    let mut merged: Vec<(f64, f64, f64)> = Vec::new();
    for (from, to, asked) in bands {
        match merged.last_mut() {
            Some(last) if from <= last.1 => {
                last.1 = last.1.max(to);
                last.2 = last.2.max(asked);
            }
            _ => merged.push((from, to, asked)),
        }
    }
    let mut voiced: Vec<(f64, f64)> = revoice_edits.iter().map(span).collect();
    voiced.sort_by(|a, b| a.0.total_cmp(&b.0));
    if voiced.windows(2).any(|w| w[0].1 > w[1].0) {
        plan.edits.clear();
        plan.whole = true;
        return plan;
    }
    plan.edits = revoice_edits;
    plan.edits.extend(merged.into_iter().map(|(from, to, asked)| Edit::Cut { from, to, asked }));
    plan.edits.sort_by(|a, b| a.from().total_cmp(&b.from()));
    plan
}

/// The take with each edit applied: a cut joins its sides, a revoiced sentence (`pieces`, by sentence) goes over its
/// span at the take's loudness; every join is a short crossfade.
pub fn splice(x: &[f32], sr: u32, edits: &[Edit], pieces: &std::collections::BTreeMap<usize, Vec<f32>>) -> Vec<f32> {
    let take_lufs = crate::audio::loudness::integrated_lufs(x, sr);
    let at = |t: f64| ((t * sr as f64) as usize).min(x.len());
    let mut cur = x.to_vec();
    let mut order: Vec<&Edit> = edits.iter().collect();
    order.sort_by(|a, b| b.from().total_cmp(&a.from()));
    for edit in order {
        let (from, to, piece) = match edit {
            Edit::Cut { from, to, .. } => (at(*from), at(*to), Vec::new()),
            Edit::Revoice { sentence, from, to } => {
                let mut p = pieces.get(sentence).cloned().unwrap_or_default();
                if let (Some(t), Some(l)) = (take_lufs, crate::audio::loudness::integrated_lufs(&p, sr).or_else(|| crate::audio::loudness::short_lufs(&p, sr))) {
                    let g = 10f64.powf((t - l) / 20.0) as f32;
                    p.iter_mut().for_each(|s| *s *= g);
                }
                (at(*from), at(*to), p)
            }
        };
        let to = to.min(cur.len()).max(from.min(cur.len()));
        let mut out = cur[..from.min(cur.len())].to_vec();
        if !piece.is_empty() {
            crate::audio::trim::crossfade_join(&mut out, &piece, sr);
        }
        crate::audio::trim::crossfade_join(&mut out, &cur[to..], sr);
        cur = out;
    }
    cur
}

/// `text` with the chars `from..to` (Unicode scalar indices) replaced by `phrase`; `None` when the range is not in it.
pub fn replace_chars(text: &str, from: usize, to: usize, phrase: &str) -> Option<String> {
    let count = text.chars().count();
    if from > to || to > count {
        return None;
    }
    let mut out: String = text.chars().take(from).collect();
    out.push_str(phrase);
    out.extend(text.chars().skip(to));
    Some(out)
}

/// The asked char range `from..to` and the phrase that replaces it, widened to the whole words whose interval the range
/// only cuts through: the take's audio is replaced word by word, so the phrase must say whole words too (`at` in `cat`
/// replaced by `ot` gives the phrase `cot`, and the take's `cat` interval is what goes).
pub fn whole_selection(text: &str, from: usize, to: usize, phrase: &str) -> (usize, usize, String) {
    let chars: Vec<char> = text.chars().collect();
    let len = chars.len();
    let (asked_from, asked_to) = (from.min(len), to.min(len));
    let (mut start, mut end) = (asked_from, asked_to);
    if asked_from < asked_to {
        let spans = expected_spans(text);
        let inside = |t: usize| spans.iter().find(|(_, s, e)| *s < t && t < *e).map(|(_, s, e)| (*s, *e));
        if let Some((s, _)) = inside(asked_from) {
            start = s;
        }
        if let Some((_, e)) = inside(asked_to) {
            end = e;
        }
    }
    let mut wide: String = chars[start..asked_from].iter().collect();
    wide.push_str(phrase);
    wide.extend(chars[asked_to..end].iter());
    (start, end, wide)
}

/// The part of a take the project keeps (`cut`) after the seconds `from..to` of it were replaced by `piece` seconds and
/// the take's length changed by `delta`: the ends the edit did not touch keep their place, the ends inside it go to its
/// edges.
pub fn cut_after_splice(cut: Option<[f64; 2]>, from: f64, to: f64, piece: f64, delta: f64) -> Option<[f64; 2]> {
    let [a, z] = cut?;
    let kept = |t: f64, inside: f64| if t <= from { t } else if t >= to { t + delta } else { inside };
    Some([kept(a, from), kept(z, from + piece)])
}

#[cfg(test)]
mod tests {
    use super::*;

    fn check(timed: &[(&str, f64, f64)], passed: bool, issues: &[&str]) -> Check {
        Check {
            text_checked: true,
            passed,
            issues: issues.iter().map(|s| s.to_string()).collect(),
            timed: timed.iter().map(|(w, a, z)| (w.to_string(), *a, *z)).collect(),
            ..Default::default()
        }
    }

    fn time(text: &str, check: &Check, duration: f64, from: usize, to: usize) -> (f64, f64) {
        match span(text, &prepared_words(text, text), check, duration, from, to) {
            Span::Time(a, z) => (a, z),
            other => panic!("expected the words to be timed, got {other:?}"),
        }
    }

    #[test]
    fn a_range_of_words_maps_to_their_time_in_the_take() {
        let check = check(&[("привет", 0.1, 0.4), ("мир", 0.5, 0.8), ("как", 0.9, 1.1), ("дела", 1.2, 1.6)], true, &[]);
        let text = "Привет мир как дела";
        let from = 7usize; // "мир" starts at char 7
        let to = 14usize; // and "как" ends at char 14
        assert_eq!(text.chars().skip(from).take(to - from).collect::<String>(), "мир как");
        let (a, z) = time(text, &check, 2.0, from, to);
        assert!((a - 0.42).abs() < 0.02, "start before the first word, clamped by the margin: {a}");
        assert!((z - 1.18).abs() < 0.02, "end after the last word with the margin: {z}");
        let (_, z) = time(text, &check, 2.0, 15, text.chars().count());
        assert_eq!(z, 2.0, "the end of the block is the end of the take");
        assert_eq!(span(text, &prepared_words(text, text), &crate::audio::qc::Check::default(), 2.0, from, to), Span::NoWords, "no word times, no span");
    }

    #[test]
    fn a_span_is_clamped_by_the_words_heard_beside_it() {
        let check = check(&[("раз", 0.0, 0.3), ("два", 0.31, 0.6), ("три", 0.61, 0.9)], true, &[]);
        let (a, z) = time("Раз два три", &check, 1.0, 4, 7);
        assert!((a - 0.3).abs() < 1e-9, "the margin stops at the word before: {a}");
        assert!((z - 0.61).abs() < 1e-9, "the margin stops at the word after: {z}");
    }

    #[test]
    fn a_selection_the_check_did_not_hear_falls_between_the_sounds_around_it() {
        let check = check(&[("привет", 0.1, 0.4), ("дела", 1.2, 1.6)], true, &[]);
        let (a, z) = time("Привет мир как дела", &check, 2.0, 7, 14);
        assert!((a - 0.4).abs() < 1e-9, "the end of the last heard word before it: {a}");
        assert!((z - 1.2).abs() < 1e-9, "the start of the first heard word after it: {z}");
    }

    #[test]
    fn the_expected_words_carry_the_chars_they_cover() {
        assert_eq!(
            expected_spans("В 12:00 и 18th"),
            vec![("в".into(), 0, 1), ("1200".into(), 2, 7), ("и".into(), 8, 9), ("18".into(), 10, 14)]
        );
        assert_eq!(expected_spans("你好"), vec![("你".into(), 0, 1), ("好".into(), 1, 2)]);
        // the check compares the prepared text, where a Russian date is read out as words: here it stays one number
        assert_eq!(expected_spans("12:00"), vec![("1200".into(), 0, 5)]);
    }

    #[test]
    fn pause_boundaries_follow_cjk_tokens_and_skip_removed_square_notes() {
        let cjk = "你好 [pause 3s] 世界";
        let cjk_words = vec![("你".into(), 0), ("好".into(), 1), ("世".into(), 2), ("界".into(), 3)];
        let positions = source_positions(cjk, &cjk_words);
        assert_eq!(positions, vec![Some((0, 3)), Some((3, 6)), Some((18, 21)), Some((21, 24))]);
        assert_eq!(asked_between(cjk, &positions, 1, 2), 3.0);

        let annotated = "Go [south] [pause 3s] south. Turn right.";
        let words = ["Go", "south", "Turn", "right"].map(|word| (word.to_string(), 0));
        let positions = source_positions(annotated, &words);
        assert_eq!(positions[1], Some((22, 27)), "the spoken south is after the removed note");
        assert_eq!(asked_between(annotated, &positions, 0, 1), 3.0, "the pause is attached to the word after the note");
    }

    #[test]
    fn a_corrected_phrase_replaces_its_chars_and_keeps_the_rest() {
        assert_eq!(replace_chars("Привет мир как дела", 7, 10, "свет").as_deref(), Some("Привет свет как дела"));
        assert_eq!(replace_chars("Привет", 0, 6, "Пока, мир").as_deref(), Some("Пока, мир"));
        assert_eq!(replace_chars("ёжик", 1, 3, "ж").as_deref(), Some("ёжк"), "chars, not bytes, are counted");
        assert_eq!(replace_chars("Привет", 3, 3, "!").as_deref(), Some("При!вет"));
        assert!(replace_chars("Привет", 3, 99, "х").is_none(), "a range outside the text is refused");
        assert!(replace_chars("Привет", 4, 2, "х").is_none(), "a range that ends before it starts is refused");
    }

    #[test]
    fn a_source_word_read_as_several_covers_all_its_words() {
        // a pronunciation rule `NYC -> New York City`, as the check hears it: the prepared words keep NYC's chars
        let c = check(&[("visit", 0.0, 0.4), ("new", 0.4, 0.6), ("york", 0.6, 0.8), ("city", 0.8, 1.0), ("today", 1.1, 1.4)], true, &[]);
        let prepared = prepared_words("Visit New York City today.", "Visit NYC today.");
        let (a, z) = match span("Visit NYC today.", &prepared, &c, 1.6, 6, 9) {
            Span::Time(a, z) => (a, z),
            other => panic!("expected the expanded word to be timed, got {other:?}"),
        };
        assert!((a - 0.4).abs() < 0.02, "the first word NYC is read as: {a}");
        assert!((z - 1.08).abs() < 0.02, "up to the last word it is read as: {z}");
        // a number said in words is the same case
        let c = check(&[("мне", 0.0, 0.3), ("двадцать", 0.3, 0.7), ("пять", 0.7, 1.0), ("лет", 1.1, 1.4)], true, &[]);
        let prepared = prepared_words("Мне двадцать пять лет", "Мне 25 лет");
        let (a, z) = match span("Мне 25 лет", &prepared, &c, 1.6, 4, 6) {
            Span::Time(a, z) => (a, z),
            other => panic!("expected the number to be timed, got {other:?}"),
        };
        assert!((a - 0.3).abs() < 0.02 && (z - 1.08).abs() < 0.02, "the number covers twenty five: {a} {z}");
        // a literal word that a rule also expands stays its own sound
        let c = check(&[("tour", 0.0, 0.2), ("the", 0.2, 0.3), ("new", 0.3, 0.6), ("new", 0.6, 0.8), ("york", 0.8, 1.0), ("city", 1.0, 1.2), ("attraction", 1.3, 1.6)], true, &[]);
        let prepared = prepared_words("Tour the new New York City attraction.", "Tour the new NYC attraction.");
        let (a, z) = match span("Tour the new NYC attraction.", &prepared, &c, 1.8, 9, 12) {
            Span::Time(a, z) => (a, z),
            other => panic!("expected the literal word to be timed, got {other:?}"),
        };
        assert!((a - 0.3).abs() < 0.02 && (z - 0.6).abs() < 0.02, "only the literal new goes: {a} {z}");
        let (a, z) = match span("Tour the new NYC attraction.", &prepared, &c, 1.8, 13, 16) {
            Span::Time(a, z) => (a, z),
            other => panic!("expected the expanded word to be timed, got {other:?}"),
        };
        assert!((a - 0.6).abs() < 0.02 && (z - 1.28).abs() < 0.02, "NYC takes its whole expansion and the margin before the next sound: {a} {z}");
        // a rule that keeps the source word in its expansion is one word's sound
        let c = check(&[("the", 0.0, 0.3), ("new", 0.3, 0.6), ("york", 0.6, 0.9), ("plan", 1.0, 1.3)], true, &[]);
        let prepared = prepared_words("The New York plan.", "The New plan.");
        let (a, z) = match span("The New plan.", &prepared, &c, 1.5, 4, 7) {
            Span::Time(a, z) => (a, z),
            other => panic!("expected the expanded word to be timed, got {other:?}"),
        };
        assert!((a - 0.3).abs() < 0.02 && (z - 0.98).abs() < 0.02, "New and its expansion go together, the margin before the next word included: {a} {z}");
    }

    #[test]
    fn a_word_the_recogniser_timed_as_one_cannot_be_cut_inside() {
        // two Han characters heard as one timed token: half of it has no interval of its own
        let c = check(&[("你好", 0.1, 0.7), ("世界", 0.8, 1.4)], true, &[]);
        assert_eq!(span("你好世界", &prepared_words("你好世界", "你好世界"), &c, 1.6, 0, 1), Span::Shared, "half the word has no time of its own");
        let (a, z) = time("你好世界", &c, 1.6, 0, 2);
        assert_eq!(a, 0.0, "the lead before the first selected word goes too");
        assert!((z - 0.78).abs() < 1e-9, "the whole word takes the whole interval: {a} {z}");
        // a hyphenated token the recogniser wrote as one word is the same
        let c = check(&[("well-known", 0.0, 0.5), ("word", 0.6, 0.9)], true, &[]);
        assert_eq!(span("well-known word", &prepared_words("well-known word", "well-known word"), &c, 1.0, 0, 4), Span::Shared);
        let (a, z) = time("well-known word", &c, 1.0, 0, 10);
        assert!((a - 0.0).abs() < 1e-9 && (z - 0.58).abs() < 1e-9, "{a} {z}");
    }

    #[test]
    fn a_margin_is_clamped_by_the_sounds_of_a_neighbouring_expansion() {
        let c = check(&[("visit", 0.0, 0.4), ("new", 0.4, 0.6), ("york", 0.6, 0.8), ("city", 0.8, 1.0), ("today", 1.1, 1.4)], true, &[]);
        // "Visit" is followed by the spoken expansion of "NYC": the margin stops at its first sound, not at the matched word
        let (a, z) = time("Visit NYC today.", &c, 1.6, 0, 5);
        assert!((a - 0.0).abs() < 1e-9 && (z - 0.4).abs() < 1e-9, "the unselected expansion is not cut into: {a} {z}");
    }

    #[test]
    fn a_selected_word_the_check_did_not_hear_keeps_its_audio_in_the_splice() {
        // "friend" was not heard by the check: the selection takes its sound up to the next heard word
        let c = check(&[("say", 0.0, 0.2), ("hello", 0.3, 0.6), ("now", 1.3, 1.5)], true, &[]);
        let (a, z) = time("Say hello friend now.", &c, 2.0, 4, 16);
        assert!((a - 0.22).abs() < 0.01, "the margin before the first heard word: {a}");
        assert!((z - 1.3).abs() < 1e-9, "up to the next word heard, the unheard one included: {z}");
    }

    #[test]
    fn a_selection_of_the_last_spoken_word_reaches_the_end_of_the_take() {
        let c = check(&[("hi", 0.1, 0.6)], true, &[]);
        let (_, z) = time("Hi.", &c, 2.0, 0, 3);
        assert_eq!(z, 2.0, "the tail after the last word goes with it, the period is no word");
        // a pause the unselected text still asks for keeps its sound
        let (_, z) = time("Hi. [pause 500]", &c, 2.0, 0, 3);
        assert!((z - 0.68).abs() < 0.01, "the requested pause stays with the take: {z}");
        // selecting the pause too replaces its sound as well
        let (_, z) = time("Hi. [pause 500]", &c, 2.0, 0, "Hi. [pause 500]".chars().count());
        assert_eq!(z, 2.0, "the whole selection goes, the pause included: {z}");
        // a sound tag after the selection is heard and stays
        let c = check(&[("hello", 0.1, 0.6)], true, &[]);
        let (_, z) = time("Hello <|sfx:laughter|>", &c, 2.0, 0, 5);
        assert!((z - 0.68).abs() < 0.01, "the unselected laugh keeps its sound: {z}");
    }

    #[test]
    fn a_selection_that_takes_the_first_word_replaces_the_leading_sound() {
        let c = check(&[("hello", 0.9, 1.4)], true, &[]);
        let text = "<|sfx:laughter|>Hello";
        let (a, z) = time(text, &c, 1.5, 0, text.chars().count());
        assert_eq!(a, 0.0, "the selected leading laugh goes, its tag is removed from the text: {a}");
        assert_eq!(z, 1.5, "the selected tail goes: {z}");
        // a pause the unselected prefix asks for stays
        let c = check(&[("hi", 0.9, 1.4)], true, &[]);
        let prefix = "[pause 500] ";
        let (a, _) = time("[pause 500] Hi.", &c, 2.5, prefix.chars().count(), prefix.chars().count() + 2);
        assert!((a - 0.82).abs() < 0.01, "the pause before the selected word keeps its sound: {a}");
    }

    #[test]
    fn a_stress_marker_belongs_to_the_word_it_marks() {
        assert_eq!(expected_spans("Это +орган."), vec![("это".into(), 0, 3), ("орган".into(), 4, 10)]);
        let (from, to, phrase) = whole_selection("Это +орган.", 5, 10, "орган");
        assert_eq!((from, to), (4, 10), "the marker goes with the word it marks");
        assert_eq!(phrase, "+орган", "the phrase keeps the pronunciation instruction");
    }

    #[test]
    fn a_compound_number_timed_as_digits_is_taken_whole() {
        let c = check(&[("at", 0.0, 0.2), ("12", 0.4, 0.8), ("30", 0.9, 1.3), ("we", 1.5, 1.7), ("meet", 1.8, 2.0)], true, &[]);
        let (a, z) = time("At 12:30 we meet", &c, 2.2, 3, 8);
        assert!((a - 0.32).abs() < 0.02, "both digit tokens of the number go: {a}");
        assert!((z - 1.38).abs() < 0.02, "{z}");
    }

    #[test]
    fn an_unselected_leading_pause_stays_before_a_word_read_another_way() {
        let c = check(&[("two", 1.1, 1.4), ("cats", 1.5, 1.9)], true, &[]);
        let (a, _) = time("[pause 1000] 2 cats", &c, 2.0, 13, 14);
        assert!(a >= 1.0, "the asked pause is not taken with the word: {a}");
    }

    #[test]
    fn a_repeated_heard_word_is_part_of_the_selected_words_sound() {
        // the take says the selected word twice (a stutter the script does not have): both copies are that word's sound
        let c = check(&[("the", 0.0, 0.2), ("cat", 0.3, 0.6), ("cat", 0.7, 1.0), ("sleeps", 1.1, 1.4)], true, &[]);
        let (a, z) = time("The cat sleeps.", &c, 1.6, 4, 7);
        assert!((a - 0.22).abs() < 0.01, "the first copy goes with the word: {a}");
        assert!((z - 1.08).abs() < 0.01, "and so does the second: {z}");
    }

    #[test]
    fn synthesis_markup_takes_no_words_of_its_own() {
        // the tag's own `pause` is not a word the check hears: the spoken word keeps its sound
        let c = check(&[("say", 0.0, 0.2), ("pause", 0.3, 0.7), ("now", 1.2, 1.5)], true, &[]);
        let text = "Say pause [pause 500] now";
        let (a, z) = time(text, &c, 1.6, 4, 9);
        assert!((a - 0.22).abs() < 0.02, "the margin before it stops at the word said: {a}");
        assert!((z - 0.78).abs() < 0.02, "and after it: {z}");
        // the words of a tag are no words of the text, while the chars of the words around it stay theirs
        let spans = expected_spans(text);
        let words: Vec<(&str, usize, usize)> = spans.iter().map(|(w, a, z)| (w.as_str(), *a, *z)).collect();
        assert_eq!(words, vec![("say", 0, 3), ("pause", 4, 9), ("now", 22, 25)]);
        // a rate tag and a hidden tag break no word and leave no word of their own
        assert_eq!(expected_spans("[rate:0.5]cat<whisper>sleeps</whisper>"), vec![("cat".into(), 10, 13), ("sleeps".into(), 22, 28)]);
    }

    #[test]
    fn a_selection_through_a_word_is_widened_to_the_whole_word() {
        let text = "The cat sleeps";
        // "at" in "cat": the audio replaces the whole word, so the phrase says the whole word too
        let (from, to, phrase) = whole_selection(text, 5, 7, "ot");
        assert_eq!((from, to), (4, 7));
        assert_eq!(phrase, "cot", "the chars of the word around the selection stay");
        assert_eq!(replace_chars(text, from, to, &phrase).as_deref(), Some("The cot sleeps"));
        // whole words and the space between them are left as asked
        assert_eq!(whole_selection(text, 4, 7, "cot"), (4, 7, "cot".to_string()));
        assert_eq!(whole_selection(text, 3, 4, " "), (3, 4, " ".to_string()));
        // a number written with punctuation is one word, and one Han character is a word of its own
        let (from, to, phrase) = whole_selection("В 12:00 и 18th", 2, 4, "13");
        assert_eq!((from, to), (2, 7), "the whole 12:00 goes");
        assert_eq!(phrase, "13:00");
        assert_eq!(whole_selection("你好", 0, 1, "您"), (0, 1, "您".to_string()));
    }

    #[test]
    fn a_trimmed_take_keeps_its_trim_across_the_splice() {
        // an edit in the middle moves the far end by the length change
        assert_eq!(cut_after_splice(Some([0.5, 4.5]), 1.0, 2.0, 1.5, 0.5), Some([0.5, 5.0]));
        // an end the edit reached goes to its edge
        assert_eq!(cut_after_splice(Some([0.5, 1.5]), 1.0, 2.0, 1.5, 0.5), Some([0.5, 2.5]));
        assert_eq!(cut_after_splice(None, 1.0, 2.0, 1.5, 0.5), None, "no trim, no cut");
    }

    #[test]
    fn a_lexical_acute_is_aligned_like_the_expected_words() {
        // Vietnamese written decomposed: the acute is the tone of the word, so both sides must keep it and a right word
        // is not a substitution that makes the whole block be voiced again
        let text = "Ba\u{301}n ha\u{300}ng. Cho\u{301} ngu\u{0309}.";
        let c = check(
            &[("ba\u{301}n", 0.0, 0.3), ("ha\u{300}ng.", 0.3, 0.6), ("cho\u{301}", 0.9, 1.2), ("ngu", 1.2, 1.5)],
            false,
            &[],
        );
        let p = plan(text, "vi", &c, 1.6, 0.0);
        assert!(!p.whole, "only the second sentence was heard wrong: {:?}", p.edits);
        assert_eq!(p.edits.len(), 1, "{:?}", p.edits);
    }

    #[test]
    fn the_sentence_with_a_wrong_word_is_voiced_again_in_its_place() {
        let text = "Утро было тихим. Анна пила чай. Потом пришёл Олег.";
        let c = check(&[("утро", 0.0, 0.4), ("было", 0.4, 0.7), ("тихим.", 0.7, 1.2), ("анна", 1.6, 1.9), ("пила", 1.9, 2.2), ("кофе.", 2.2, 2.7), ("потом", 3.1, 3.4), ("пришёл", 3.4, 3.8), ("олег.", 3.8, 4.2)], false, &[]);
        let p = plan(text, "ru", &c, 4.5, 0.0);
        assert!(!p.whole);
        assert_eq!(p.sentences.len(), 3);
        match p.edits.as_slice() {
            [Edit::Revoice { sentence: 1, from, to }] => assert!((from - 1.52).abs() < 1e-9 && (to - 2.78).abs() < 1e-9, "{from} {to}"),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn a_gap_cut_carries_the_pause_the_text_asks_for_at_its_boundary() {
        // the text writes a 3 s pause between the words: the cut may take it from the take''s inserted-silence record
        let text = "Один. [pause 3s] Два.";
        let c = check(&[("один.", 0.0, 0.3), ("два.", 5.3, 5.6)], true, &["gap"]);
        let p = plan(text, "ru", &c, 6.0, 0.0);
        match p.edits.as_slice() {
            [Edit::Cut { asked, .. }] => assert!((*asked - 3.0).abs() < 1e-9, "the written pause is carried: {asked}"),
            other => panic!("{other:?}"),
        }
        // without a written pause the boundary asks for nothing
        let c = check(&[("один.", 0.0, 0.3), ("два.", 5.3, 5.6)], true, &["gap"]);
        let p = plan("Один. Два.", "ru", &c, 6.0, 0.0);
        match p.edits.as_slice() {
            [Edit::Cut { asked, .. }] => assert_eq!(*asked, 0.0, "an unannotated gap asks for no silence"),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn a_written_pause_at_another_boundary_does_not_excuse_a_gap() {
        // the take runs on for 2.4 s between «два» and «три» where the text writes no pause: the block's written 3 s pause
        // sits at another boundary and must not keep that gap, or the patch would carry silence the text never asked for
        let text = "Раз [pause 3s] два три.";
        let c = check(&[("раз", 0.0, 0.3), ("два", 4.3, 4.6), ("три", 7.0, 7.3)], true, &["gap"]);
        let p = plan(text, "ru", &c, 7.6, 0.0);
        match p.edits.as_slice() {
            [Edit::Cut { from, to, asked }] => {
                assert_eq!(*asked, 0.0, "an unannotated gap asks for no silence");
                assert!((*from - 4.725).abs() < 1e-9 && (*to - 6.875).abs() < 1e-9, "the gap after «два» is cut: {from} {to}");
            }
            other => panic!("only the unannotated gap is cut: {other:?}"),
        }
    }

    #[test]
    fn a_short_word_is_not_found_inside_a_direction_word() {
        // the expected `a` must map to the spoken token, not to the `a` inside `pause`; the written pause is then carried
        let c = check(&[("one.", 0.0, 0.3), ("a", 5.0, 5.2), ("cat.", 5.2, 5.5)], true, &["gap"]);
        let p = plan("One. [pause 3s] A cat.", "en", &c, 6.0, 0.0);
        match p.edits.as_slice() {
            [Edit::Cut { asked, .. }] => assert!((*asked - 3.0).abs() < 1e-9, "the written pause is carried: {asked}"),
            other => panic!("{other:?}"),
        }
    }
    #[test]
    fn numbers_heard_in_digits_and_a_long_tail_and_gap() {
        let text = "Мне 25 лет. Это было давно.";
        let c = check(&[("мне", 0.0, 0.3), ("25", 0.3, 1.0), ("лет.", 1.0, 1.3), ("это", 3.5, 3.7), ("было", 3.7, 4.0), ("давно.", 4.0, 4.5)], true, &["gap", "tail"]);
        let p = plan(text, "ru", &c, 6.0, 0.0);
        assert!(!p.whole);
        assert_eq!(p.edits, vec![Edit::Cut { from: 1.425, to: 3.375, asked: 0.0 }, Edit::Cut { from: 4.75, to: 6.0, asked: 0.0 }]);
    }

    #[test]
    fn a_dictionary_replacement_is_not_a_missed_word() {
        // the engine says Maria where the written text says Alice: the plan must align the projection and keep the
        // written sentence for the re-voicing
        let c = check(&[("hello", 0.0, 0.4), ("maria", 0.4, 0.9), ("good", 1.2, 1.5), ("night.", 1.5, 2.0)], true, &[]);
        let p = plan_from("Hello Maria. Good night.", "Hello Alice. Good night.", "en", &c, 2.2, 0.0);
        assert!(!p.whole);
        assert!(p.edits.is_empty(), "{:?}", p.edits);
        assert_eq!(p.sentences[0], "Hello Alice.");
    }

    #[test]
    fn a_defect_of_the_whole_sound_or_a_single_sentence_is_voiced_again_whole() {
        let c = check(&[("привет.", 0.0, 0.5)], true, &["clipping"]);
        assert!(plan("Привет. Как дела?", "ru", &c, 1.0, 0.0).whole);
        let c = check(&[("превет.", 0.0, 0.5)], false, &[]);
        assert!(plan("Привет.", "ru", &c, 1.0, 0.0).whole);
    }

    #[test]
    fn a_sentence_with_nothing_to_say_is_cut_out_and_not_voiced_again() {
        // Drama takes the remark in brackets off, so the first sentence's projection is empty; recognition heard words
        // in the take where it says nothing (a hallucinated introduction)
        let source = "(with a smirk). Hello there. Good night.";
        let projection = ["".to_string(), "Hello there.".to_string(), "Good night.".to_string()];
        let c = check(
            &[("with", 0.0, 0.2), ("a", 0.2, 0.3), ("smirk.", 0.3, 0.6), ("hello", 0.8, 1.1), ("there.", 1.1, 1.4), ("good", 1.6, 1.9), ("night.", 1.9, 2.2)],
            false,
            &[],
        );
        let p = plan_projected(source, &projection, "en", &c, 2.2, 0.0);
        assert!(!p.whole);
        match p.edits.as_slice() {
            [Edit::Cut { from, to, .. }] => {
                assert_eq!(*from, 0.0);
                assert!((to - 0.68).abs() < 1e-9, "{to}");
            }
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn a_pause_inside_the_block_does_not_exempt_a_tail() {
        // [pause 3s] is written between the sentences, not after the last word: the two seconds after "bye." are a tail
        let text = "Hello big cat. Good night my dear friend [pause 3s] and bye.";
        let aligned: Vec<String> = ["Hello big cat.", "Good night my dear friend and bye."].iter().map(|s| s.to_string()).collect();
        let c = check(
            &[
                ("hello", 0.0, 0.3), ("dog", 0.3, 0.6), ("cat.", 0.6, 0.9),
                ("good", 1.2, 1.5), ("night", 1.5, 1.9), ("my", 1.9, 2.1), ("dear", 2.1, 2.4), ("friend", 2.4, 2.7),
                ("and", 5.7, 5.9), ("bye.", 5.9, 6.2),
            ],
            false,
            &[],
        );
        let p = plan_projected(text, &aligned, "en", &c, 8.2, 0.0);
        let (want_from, want_to) = (6.2 + KEEP, 8.2);
        assert!(
            p.edits.iter().any(|e| matches!(e, Edit::Cut { from, to, .. } if (*from - want_from).abs() < 1e-9 && (*to - want_to).abs() < 1e-9)),
            "the tail after the last word is cut even if the block writes a pause earlier: {:?}",
            p.edits
        );
    }

    #[test]
    fn a_written_pause_at_the_end_is_not_a_tail_to_cut() {
        let text = "Hello small cat. Good night my dear friend [pause 5s]";
        let c = check(
            &[("hello", 0.0, 0.3), ("big", 0.3, 0.6), ("cat.", 0.6, 0.9), ("good", 1.2, 1.5), ("night", 1.5, 1.9), ("my", 1.9, 2.1), ("dear", 2.1, 2.4), ("friend", 2.4, 2.7)],
            false,
            &[],
        );
        let p = plan(text, "en", &c, 7.7, 5.0);
        // the five seconds after the last word are the pause the text asks for, not a tail the repair may cut
        assert!(p.edits.iter().all(|e| !matches!(e, Edit::Cut { .. })), "{:?}", p.edits);
        match p.edits.as_slice() {
            [Edit::Revoice { sentence: 0, .. }] => {}
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn a_short_fragment_is_level_matched_before_the_splice() {
        // a 250 ms piece 20 dB louder than the take goes in at the take's level, not the synthesizer's
        let sr = 24_000;
        let sine = |amp: f32, len: usize| (0..len).map(|i| amp * ((i as f32) * 0.03).sin()).collect::<Vec<f32>>();
        let x = sine(0.1, sr as usize);
        let quiet = sine(0.1, (0.25 * sr as f64) as usize);
        let loud = sine(1.0, (0.25 * sr as f64) as usize);
        let spliced = |piece: Vec<f32>| {
            let mut pieces = std::collections::BTreeMap::new();
            pieces.insert(0, piece);
            splice(&x, sr, &[Edit::Revoice { sentence: 0, from: 0.3, to: 0.55 }], &pieces)
        };
        let rms = |s: &[f32]| (s.iter().map(|v| (*v as f64) * (*v as f64)).sum::<f64>() / s.len() as f64).sqrt();
        let region = |o: &[f32]| o[((0.35 * sr as f64) as usize)..((0.5 * sr as f64) as usize)].to_vec();
        let (a, b) = (rms(&region(&spliced(quiet))), rms(&region(&spliced(loud))));
        assert!((a - b).abs() / a.max(b) < 0.25, "the short piece is matched to the take's level: {a} vs {b}");
    }

    #[test]
    fn a_cut_joins_its_sides_and_a_piece_goes_in_its_place() {
        let sr = 1000;
        let x: Vec<f32> = (0..3000).map(|i| if (1000..2000).contains(&i) { 0.0 } else { 0.5 }).collect();
        let out = splice(&x, sr, &[Edit::Cut { from: 1.0, to: 2.0, asked: 0.0 }], &Default::default());
        assert!((out.len() as i64 - 2000).abs() <= 30);
        let mut pieces = std::collections::BTreeMap::new();
        pieces.insert(0, vec![0.25f32; 500]);
        let out = splice(&x, sr, &[Edit::Revoice { sentence: 0, from: 1.0, to: 2.0 }], &pieces);
        assert!((out.len() as i64 - 2500).abs() <= 60);
    }

    /// The fragment boundary matrix: a selection is placed at once by its position in the take, the kind of token it
    /// selects, and the sound beside it, and the trim is remapped. Every case asserts the source text that survives left
    /// and right of the replacement and the exact audio interval the replacement covers.
    #[test]
    fn the_fragment_boundary_matrix_places_selections_and_remaps_trim() {
        let span_of = |text: &str, prepared: &[PreparedWord], check: &Check, duration: f64, from: usize, to: usize| match span(text, prepared, check, duration, from, to) {
            Span::Time(a, z) => (a, z),
            other => panic!("expected the words to be timed, got {other:?}"),
        };
        // (text, timed words, duration, from, to, expected interval, surviving left, surviving right) — position across a
        // plain-word block: start, middle, end, whole
        let plain: Vec<(&str, &[(&str, f64, f64)], f64, usize, usize, (f64, f64), &str, &str)> = vec![
            ("The cat sleeps.", &[("the", 0.0, 0.3), ("cat", 0.4, 0.7), ("sleeps", 0.8, 1.2)], 1.4, 0, 3, (0.0, 0.38), "", " cat sleeps."),
            ("The cat sleeps.", &[("the", 0.0, 0.3), ("cat", 0.4, 0.7), ("sleeps", 0.8, 1.2)], 1.4, 4, 7, (0.32, 0.78), "The ", " sleeps."),
            ("The cat sleeps.", &[("the", 0.0, 0.3), ("cat", 0.4, 0.7), ("sleeps", 0.8, 1.2)], 1.4, 8, 14, (0.72, 1.4), "The cat ", "."),
            ("The cat sleeps.", &[("the", 0.0, 0.3), ("cat", 0.4, 0.7), ("sleeps", 0.8, 1.2)], 1.4, 0, 15, (0.0, 1.4), "", ""),
        ];
        for (text, timed, duration, from, to, want, left, right) in &plain {
            let c = check(timed, true, &[]);
            let prepared = prepared_words(text, text);
            let (a, z) = span_of(text, &prepared, &c, *duration, *from, *to);
            assert!((a - want.0).abs() < 0.02 && (z - want.1).abs() < 0.02, "{text}[{from}..{to}]: {a} {z} vs {want:?}");
            assert_eq!(text.chars().take(*from).collect::<String>(), *left, "the text left of {text}[{from}..{to}]");
            assert_eq!(text.chars().skip(*to).collect::<String>(), *right, "the text right of {text}[{from}..{to}]");
        }
        // token: a number read as several words keeps its whole spoken expansion
        let c = check(&[("visit", 0.0, 0.4), ("new", 0.4, 0.6), ("york", 0.6, 0.8), ("city", 0.8, 1.0), ("today", 1.1, 1.4)], true, &[]);
        let prepared = prepared_words("Visit New York City today.", "Visit NYC today.");
        let (a, z) = span_of("Visit NYC today.", &prepared, &c, 1.6, 6, 9);
        assert!((a - 0.4).abs() < 0.02 && (z - 1.08).abs() < 0.02, "NYC takes its whole spoken expansion: {a} {z}");
        assert_eq!("Visit NYC today.".chars().take(6).collect::<String>(), "Visit ");
        assert_eq!("Visit NYC today.".chars().skip(9).collect::<String>(), " today.");
        // token: a partial-word selection is widened to the whole word, so the replacement says whole words
        let (from, to, phrase) = whole_selection("The cat sleeps", 5, 7, "ot");
        assert_eq!((from, to), (4, 7));
        assert_eq!(phrase, "cot");
        assert_eq!(replace_chars("The cat sleeps", from, to, &phrase).as_deref(), Some("The cot sleeps"));
        // surrounding material: a written pause immediately left of the selection stays
        let c = check(&[("hi", 0.9, 1.4)], true, &[]);
        let text = "[pause 500] Hi.";
        let prefix = "[pause 500] ";
        let (a, _) = span_of(text, &prepared_words(text, text), &c, 2.0, prefix.chars().count(), prefix.chars().count() + 2);
        assert!((a - 0.82).abs() < 0.02, "the pause before the selected word keeps its sound: {a}");
        assert_eq!(text.chars().take(prefix.chars().count()).collect::<String>(), prefix);
        assert_eq!(text.chars().skip(prefix.chars().count() + 2).collect::<String>(), ".");
        // surrounding material: a written pause immediately right of the selection stays
        let c = check(&[("hi", 0.1, 0.6)], true, &[]);
        let text = "Hi. [pause 500]";
        let (_, z) = span_of(text, &prepared_words(text, text), &c, 2.0, 0, 3);
        assert!((z - 0.68).abs() < 0.02, "the pause after the selected word keeps its sound: {z}");
        assert_eq!(text.chars().skip(3).collect::<String>(), " [pause 500]");
        // surrounding material: a sound-effect tag immediately left, selected, goes with the selection
        let c = check(&[("hello", 0.9, 1.4)], true, &[]);
        let text = "<|sfx:laughter|>Hello";
        let (a, z) = span_of(text, &prepared_words(text, text), &c, 1.5, 0, text.chars().count());
        assert_eq!((a, z), (0.0, 1.5), "the selected leading sound is replaced with the selection");
        // surrounding material: a sound-effect tag immediately right, unselected, stays
        let c = check(&[("hello", 0.1, 0.6)], true, &[]);
        let text = "Hello <|sfx:laughter|>";
        let (_, z) = span_of(text, &prepared_words(text, text), &c, 2.0, 0, 5);
        assert!((z - 0.68).abs() < 0.02, "the unselected trailing sound keeps its audio: {z}");
        assert_eq!(text.chars().skip(5).collect::<String>(), " <|sfx:laughter|>");
        // trim: a take trimmed at its edges keeps that trim across the splice, its ends moved by the length change
        assert_eq!(cut_after_splice(Some([0.5, 4.5]), 1.0, 2.0, 1.5, 0.5), Some([0.5, 5.0]), "the far end moves by the length change");
        assert_eq!(cut_after_splice(Some([0.5, 1.5]), 1.0, 2.0, 1.5, 0.5), Some([0.5, 2.5]), "an end the edit reached goes to its edge");
        assert_eq!(cut_after_splice(None, 1.0, 2.0, 1.5, 0.5), None, "no trim, no cut");
    }
}
