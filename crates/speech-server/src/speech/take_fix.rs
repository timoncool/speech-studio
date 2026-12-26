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
    /// Take out `from..to` seconds.
    Cut { from: f64, to: f64 },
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
/// projection drops it; the spans stay the indices of the chars in the block as written.
fn expected_spans(text: &str) -> Vec<(String, usize, usize)> {
    let mut out: Vec<(String, usize, usize)> = Vec::new();
    let mut word = String::new();
    let mut start = 0usize;
    let flush = |out: &mut Vec<(String, usize, usize)>, word: &mut String, start: usize, end: usize| {
        if word.is_empty() {
            return;
        }
        let lower = word.to_lowercase().replace('ё', "е").replace('\u{2019}', "'").replace('\u{2018}', "'");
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
            out.push((c.to_lowercase().to_string(), at, at + 1));
        } else if c.is_alphanumeric() || c == '\'' || ('\u{0300}'..='\u{036f}').contains(&c) {
            if word.is_empty() {
                start = at;
            }
            // a Russian stress mark written by the engine is not part of the heard word
            if c != '\u{0301}' {
                word.push(c);
            }
        } else {
            flush(&mut out, &mut word, start, at);
        }
    }
    flush(&mut out, &mut word, start, text.chars().count());
    // the stress marker before a vowel is pronunciation of the word, not a word of its own: it is inside the marked
    // word: the range and the phrase placed over it must keep it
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
    let h = heard(&check.timed, "");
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

/// What to do with a take of `text` that failed `check`; `pause` is the longest pause the text asks for inside it and
/// `tail_pause` the one it asks for after its last words, seconds.
#[cfg(test)]
pub fn plan(text: &str, lang: &str, check: &Check, duration: f64, pause: f64, tail_pause: f64) -> Plan {
    plan_from(text, text, lang, check, duration, pause, tail_pause)
}

/// The same, with the words the check compared against separate from the written text: `alignment` is the engine's
/// projection (markup, cues and stresses off), while `source` keeps the written sentences a damaged one is voiced again
/// from, so the synthesis prepares a sentence once rather than over a twice-prepared one.
#[cfg(test)]
pub fn plan_from(alignment: &str, source: &str, lang: &str, check: &Check, duration: f64, pause: f64, tail_pause: f64) -> Plan {
    let alignment_sentences: Vec<String> = crate::speech::text::sentences(alignment).into_iter().map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect();
    plan_projected(source, &alignment_sentences, lang, check, duration, pause, tail_pause)
}

/// The same, with the projection cut per source sentence: one entry for each source sentence, exactly the words the
/// engine was given for it. A cue dropped from one sentence cannot shift the next, and a damaged sentence is voiced
/// again from its own written sentence.
pub fn plan_projected(source: &str, alignment: &[String], lang: &str, check: &Check, duration: f64, pause: f64, tail_pause: f64) -> Plan {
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
    for k in (0..count).filter(|&k| bad[k]) {
        let mine: Vec<usize> = (0..h.len()).filter(|&j| owner[j] == Some(k)).collect();
        let before = h.iter().enumerate().filter(|(j, _)| owner[*j].is_some_and(|o| o < k)).map(|(_, w)| w.end).fold(0.0, f64::max);
        let after = h.iter().enumerate().filter(|(j, _)| owner[*j].is_some_and(|o| o > k)).map(|(_, w)| w.start).fold(duration, f64::min);
        let (a, z) = match (mine.first(), mine.last()) {
            (Some(&f), Some(&l)) => (h[f].start, h[l].end),
            _ => (before, before),
        };
        let from = (a - MARGIN).max(before).max(0.0);
        let to = if k + 1 == count { duration } else { (z + MARGIN).min(after).min(duration) };
        plan.edits.push(Edit::Revoice { sentence: k, from, to });
    }
    if plan.edits.len() == count {
        plan.edits.clear();
        plan.whole = true;
        return plan;
    }
    let revoiced = |t: f64| plan.edits.iter().any(|e| matches!(e, Edit::Revoice { from, to, .. } if t >= *from && t <= *to));
    let mut cuts = Vec::new();
    for w in h.windows(2) {
        let (a, b) = (w[0].end, w[1].start);
        if b - a > crate::audio::qc::GAP_SECS + pause && !revoiced(a) && !revoiced(b) {
            cuts.push(Edit::Cut { from: a + KEEP / 2.0, to: b - KEEP / 2.0 });
        }
    }
    if let Some(l) = h.last() {
        // only silence written after the last word is the pause the text asks for; a pause earlier in the block is no
        // reason to keep a tail
        if duration - l.end > crate::audio::qc::TAIL_SECS + tail_pause && !revoiced(l.end) {
            cuts.push(Edit::Cut { from: l.end + KEEP, to: duration });
        }
    }
    plan.edits.extend(cuts);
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
            Edit::Cut { from, to } => (at(*from), at(*to), Vec::new()),
            Edit::Revoice { sentence, from, to } => {
                let mut p = pieces.get(sentence).cloned().unwrap_or_default();
                if let (Some(t), Some(l)) = (take_lufs, crate::audio::loudness::integrated_lufs(&p, sr).or_else(|| short_lufs(&p, sr))) {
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

/// The loudness of a clip too short for the gated BS.1770 measure (under 400 ms): the same K-weighting and offset over
/// its whole length, ungated. Kept here because a fragment's pieces are often shorter than the integrated gate.
fn short_lufs(x: &[f32], sr: u32) -> Option<f64> {
    if x.is_empty() || sr == 0 {
        return None;
    }
    let hs = short_high_shelf(1681.9744509555319, 0.7071752369554196, 4.0, sr as f64);
    let hp = short_high_pass(38.13547087613982, 0.5003270373253953, sr as f64);
    let (mut shelf, mut pass) = (ShortBiquad::new(&hs), ShortBiquad::new(&hp));
    let ms = x
        .iter()
        .map(|&v| {
            let y = pass.next(shelf.next(v)) as f64;
            y * y
        })
        .sum::<f64>()
        / x.len() as f64;
    if ms <= 1e-12 {
        return None;
    }
    Some(-0.691 + 10.0 * ms.log10())
}

struct ShortBiquad {
    c: [f64; 5],
    x1: f64,
    x2: f64,
    y1: f64,
    y2: f64,
}

impl ShortBiquad {
    fn new(c: &[f64; 5]) -> Self {
        ShortBiquad { c: *c, x1: 0.0, x2: 0.0, y1: 0.0, y2: 0.0 }
    }

    fn next(&mut self, xn: f32) -> f32 {
        let [b0, b1, b2, a1, a2] = self.c;
        let xn = xn as f64;
        let yn = b0 * xn + b1 * self.x1 + b2 * self.x2 - a1 * self.y1 - a2 * self.y2;
        self.x2 = self.x1;
        self.x1 = xn;
        self.y2 = self.y1;
        self.y1 = yn;
        yn as f32
    }
}

fn short_high_shelf(fc: f64, q: f64, gain_db: f64, sr: f64) -> [f64; 5] {
    let a = 10f64.powf(gain_db / 40.0);
    let w0 = 2.0 * std::f64::consts::PI * fc / sr;
    let (cw, sw) = (w0.cos(), w0.sin());
    let alpha = sw / (2.0 * q);
    let am = a - 1.0;
    let ap = a + 1.0;
    let sa = 2.0 * a.sqrt() * alpha;
    let b0 = a * (ap + am * cw + sa);
    let b1 = -2.0 * a * (am + ap * cw);
    let b2 = a * (ap + am * cw - sa);
    let a0 = ap - am * cw + sa;
    let a1 = 2.0 * (am - ap * cw);
    let a2 = ap - am * cw - sa;
    [b0 / a0, b1 / a0, b2 / a0, a1 / a0, a2 / a0]
}

fn short_high_pass(fc: f64, q: f64, sr: f64) -> [f64; 5] {
    let w0 = 2.0 * std::f64::consts::PI * fc / sr;
    let (cw, sw) = (w0.cos(), w0.sin());
    let alpha = sw / (2.0 * q);
    let b0 = (1.0 + cw) / 2.0;
    let b1 = -(1.0 + cw);
    let b2 = (1.0 + cw) / 2.0;
    let a0 = 1.0 + alpha;
    let a1 = -2.0 * cw;
    let a2 = 1.0 - alpha;
    [b0 / a0, b1 / a0, b2 / a0, a1 / a0, a2 / a0]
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

    #[test]
    fn a_drama_remark_does_not_shift_the_sentence_to_revoice() {
        use crate::engines::models::DRAMA_TTS;
        use crate::speech::text::{projected_speech, sentences};

        let source = "Hello.(with anger. Very upset) Get out now. Good night.";
        let opts = speech_engines::prepare::Opts {
            lang: "en",
            engine: DRAMA_TTS,
            voice: None,
            entries: &[],
            normalize: true,
            normalize_off: &[],
            stress: false,
        };
        let prepare = |text: &str| speech_engines::prepare::prepare(text, &opts, |_| panic!("unexpected stress inference")).unwrap();
        let prepared = prepare(source);
        assert_eq!(prepared.text, source);
        let with_silent = format!("{source} (whispering) ");
        let prepared_silent = prepare(&with_silent);
        let c = check(
            &[
                ("Hello", 0.0, 0.4), ("Get", 0.4, 0.7), ("out", 0.7, 1.0),
                ("now", 1.0, 1.4), ("Good", 1.45, 1.8), ("day", 1.8, 2.2),
            ],
            false,
            &[],
        );
        for checking in [false, true] {
            let project = |text: &str| projected_speech(text, opts.lang, DRAMA_TTS, checking);
            let by_sentence = |text: &str| {
                sentences(text).into_iter().map(str::trim).filter(|s| !s.is_empty()).map(project).collect::<Vec<_>>()
            };
            let alignment = by_sentence(&prepared.text);
            assert_eq!(alignment, ["Hello. Get out now.", "Good night."]);
            assert_eq!(alignment.join(" "), project(&prepared.text));
            let plan = plan_projected(source, &alignment, opts.lang, &c, 2.5, 0.0, 0.0);
            assert!(!plan.whole);
            assert_eq!(plan.sentences, ["Hello.(with anger. Very upset) Get out now.", "Good night."]);
            assert_eq!(plan.edits, [Edit::Revoice { sentence: 1, from: 1.4, to: 2.5 }]);

            let alignment = by_sentence(&prepared_silent.text);
            assert_eq!(alignment, ["Hello. Get out now.", "Good night.", ""]);
            let plan = plan_projected(&with_silent, &alignment, opts.lang, &c, 2.5, 0.0, 0.0);
            assert!(!plan.whole);
            assert!(matches!(plan.edits.as_slice(), [Edit::Revoice { sentence: 1, .. }]));
            let mismatch = plan_projected(&with_silent, &alignment[..2], opts.lang, &c, 2.5, 0.0, 0.0);
            assert!(mismatch.whole && mismatch.edits.is_empty());
        }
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
        let p = plan(text, "vi", &c, 1.6, 0.0, 0.0);
        assert!(!p.whole, "only the second sentence was heard wrong: {:?}", p.edits);
        assert_eq!(p.edits.len(), 1, "{:?}", p.edits);
    }

    #[test]
    fn the_sentence_with_a_wrong_word_is_voiced_again_in_its_place() {
        let text = "Утро было тихим. Анна пила чай. Потом пришёл Олег.";
        let c = check(&[("утро", 0.0, 0.4), ("было", 0.4, 0.7), ("тихим.", 0.7, 1.2), ("анна", 1.6, 1.9), ("пила", 1.9, 2.2), ("кофе.", 2.2, 2.7), ("потом", 3.1, 3.4), ("пришёл", 3.4, 3.8), ("олег.", 3.8, 4.2)], false, &[]);
        let p = plan(text, "ru", &c, 4.5, 0.0, 0.0);
        assert!(!p.whole);
        assert_eq!(p.sentences.len(), 3);
        match p.edits.as_slice() {
            [Edit::Revoice { sentence: 1, from, to }] => assert!((from - 1.52).abs() < 1e-9 && (to - 2.78).abs() < 1e-9, "{from} {to}"),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn numbers_heard_in_digits_and_a_long_tail_and_gap() {
        let text = "Мне 25 лет. Это было давно.";
        let c = check(&[("мне", 0.0, 0.3), ("25", 0.3, 1.0), ("лет.", 1.0, 1.3), ("это", 3.5, 3.7), ("было", 3.7, 4.0), ("давно.", 4.0, 4.5)], true, &["gap", "tail"]);
        let p = plan(text, "ru", &c, 6.0, 0.0, 0.0);
        assert!(!p.whole);
        assert_eq!(p.edits, vec![Edit::Cut { from: 1.425, to: 3.375 }, Edit::Cut { from: 4.75, to: 6.0 }]);
    }

    #[test]
    fn a_dictionary_replacement_is_not_a_missed_word() {
        // the engine says Maria where the written text says Alice: the plan must align the projection and keep the
        // written sentence for the re-voicing
        let c = check(&[("hello", 0.0, 0.4), ("maria", 0.4, 0.9), ("good", 1.2, 1.5), ("night.", 1.5, 2.0)], true, &[]);
        let p = plan_from("Hello Maria. Good night.", "Hello Alice. Good night.", "en", &c, 2.2, 0.0, 0.0);
        assert!(!p.whole);
        assert!(p.edits.is_empty(), "{:?}", p.edits);
        assert_eq!(p.sentences[0], "Hello Alice.");
    }

    #[test]
    fn a_defect_of_the_whole_sound_or_a_single_sentence_is_voiced_again_whole() {
        let c = check(&[("привет.", 0.0, 0.5)], true, &["clipping"]);
        assert!(plan("Привет. Как дела?", "ru", &c, 1.0, 0.0, 0.0).whole);
        let c = check(&[("превет.", 0.0, 0.5)], false, &[]);
        assert!(plan("Привет.", "ru", &c, 1.0, 0.0, 0.0).whole);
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
        let p = plan_projected(text, &aligned, "en", &c, 8.2, 3.0, 0.0);
        let (want_from, want_to) = (6.2 + KEEP, 8.2);
        assert!(
            p.edits.iter().any(|e| matches!(e, Edit::Cut { from, to } if (*from - want_from).abs() < 1e-9 && (*to - want_to).abs() < 1e-9)),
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
        let p = plan(text, "en", &c, 7.7, 5.0, 5.0);
        // the five seconds after the last word are the pause the text asks for, not a tail the repair may cut
        assert!(p.edits.iter().all(|e| !matches!(e, Edit::Cut { .. })), "{:?}", p.edits);
        match p.edits.as_slice() {
            [Edit::Revoice { sentence: 0, .. }] => {}
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn a_cut_joins_its_sides_and_a_piece_goes_in_its_place() {
        let sr = 1000;
        let x: Vec<f32> = (0..3000).map(|i| if (1000..2000).contains(&i) { 0.0 } else { 0.5 }).collect();
        let out = splice(&x, sr, &[Edit::Cut { from: 1.0, to: 2.0 }], &Default::default());
        assert!((out.len() as i64 - 2000).abs() <= 30);
        let mut pieces = std::collections::BTreeMap::new();
        pieces.insert(0, vec![0.25f32; 500]);
        let out = splice(&x, sr, &[Edit::Revoice { sentence: 0, from: 1.0, to: 2.0 }], &pieces);
        assert!((out.len() as i64 - 2500).abs() <= 60);
    }
}
