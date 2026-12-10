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
    token.find_iter(&source[cursor..]).find_map(|found| (said(found.as_str()) == wanted).then_some((cursor + found.start(), cursor + found.end())))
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
            let slot = &mut out[h[j].at];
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

struct Heard {
    word: String,
    /// Written in digits: the text reads it out, so any word of it may match.
    wild: bool,
    start: f64,
    end: f64,
    /// The entry of the recognition's timestamped words this word came from.
    at: usize,
}

fn heard(timed: &[(String, f64, f64)], lang: &str) -> Vec<Heard> {
    let mut out = Vec::new();
    for (at, (w, a, z)) in timed.iter().enumerate() {
        if w.chars().any(|c| c.is_ascii_digit()) {
            out.push(Heard { word: w.clone(), wild: true, start: *a, end: *z, at });
        } else {
            for t in crate::audio::qc::normalize_in(w, lang) {
                out.push(Heard { word: t, wild: false, start: *a, end: *z, at });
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
    for (j, w) in h.windows(2).enumerate() {
        let (a, b) = (w[0].end, w[1].start);
        if b - a <= crate::audio::qc::GAP_SECS || revoiced(a) || revoiced(b) {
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
        if duration - l.end > crate::audio::qc::TAIL_SECS + tail_pause && !revoiced(l.end) {
            cuts.push(Edit::Cut { from: l.end + KEEP, to: duration, asked: 0.0 });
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
            Edit::Cut { from, to, .. } => (at(*from), at(*to), Vec::new()),
            Edit::Revoice { sentence, from, to } => {
                let mut p = pieces.get(sentence).cloned().unwrap_or_default();
                if let (Some(t), Some(l)) = (take_lufs, crate::audio::loudness::integrated_lufs(&p, sr)) {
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
}
