use super::{
    alignment::Alignment, prosody_qc::QuietMasks,
    types::{digest, line_language_plan_digest, scalar_slice, Focus, LineAnchor, LineLexicalUnit,
        LineReviewContext, LineReviewEvidence, LineReviewReceipt, Status, Transcript, Version},
};
use Status::{Inapplicable, Invalid, Stale};

/// Borrowed local recognition, before conversion to display seconds.
pub(crate) struct Observation<'a> {
    pub text: &'a str,
    pub frames: [u32; 2],
    pub language: &'a str,
}

pub(crate) struct RecognizedLine<'a> {
    pub context: &'a LineReviewContext,
    pub original: &'a str,
    pub transcript: &'a Transcript,
    pub words: &'a [Observation<'a>],
    pub pronunciation_confirmed: bool,
    pub anchors: &'a [LineAnchor],
    pub pcm: &'a [f32],
}

fn russian(c: char) -> bool {
    matches!(c, 'а'..='я' | 'А'..='Я' | 'ё' | 'Ё')
}

fn han(c: char) -> bool {
    matches!(c, '\u{3400}'..='\u{4dbf}' | '\u{4e00}'..='\u{9fff}' | '\u{20000}'..='\u{2fa1f}')
}

fn hyphen(c: char) -> bool {
    matches!(c, '-' | '\u{2010}' | '\u{2011}' | '\u{ad}')
}

pub(super) fn inside_compound(text: &str, at: u32) -> bool {
    let window: Vec<_> = text.chars().skip(at.saturating_sub(2) as usize)
        .take((at as usize).min(2) + 2).collect();
    window.windows(3).any(|w| russian(w[0]) && hyphen(w[1]) && russian(w[2]))
}

struct Token {
    span: [u32; 2],
    key: String,
}

fn tokens(text: &str) -> Result<Vec<Token>, Status> {
    let mut out = Vec::new();
    let mut chars = text.chars().enumerate().peekable();
    while let Some((i, c)) = chars.next() {
        if !c.is_alphanumeric() {
            if c == '+' && chars.peek().is_some_and(|&(_, next)| russian(next)) {
                continue;
            }
            if !c.is_whitespace() && !hyphen(c) && !".,;:!?…。！？、，；：「」«»\"()—–".contains(c) {
                return Err(Inapplicable);
            }
            continue;
        }
        if !russian(c) && !han(c) && !c.is_ascii_digit() {
            return Err(Inapplicable);
        }
        let mut key = c.to_lowercase().to_string();
        let mut end = i + 1;
        if !han(c) {
            while let Some((j, next)) = chars.next_if(|&(_, ch)| {
                russian(ch) || ch.is_ascii_digit() || matches!(ch, '+' | '\u{301}')
            }) {
                if next.is_alphanumeric() {
                    key.extend(next.to_lowercase());
                }
                end = j + 1;
            }
        }
        out.push(Token { span: [i as u32, end as u32], key });
    }
    Ok(out)
}

fn same_separator(a: &str, b: &str, zh: bool) -> bool {
    a == b || zh && matches!((a, b), (",", "，") | ("，", ","))
}

impl RecognizedLine<'_> {
    fn word_groups(&self, heard: &[Token]) -> Result<Vec<usize>, Status> {
        let text = &self.transcript.text;
        let mut groups: Vec<usize> = Vec::new();
        let mut last_end = self.context.audio.from;
        let mut punctuation = String::new();
        for (index, word) in self.words.iter().enumerate() {
            let [a, b] = word.frames;
            if a < last_end || a >= b || b > self.context.audio.to {
                return Err(Invalid);
            }
            last_end = b;
            let parts = tokens(word.text)?;
            if parts.is_empty() {
                if groups.is_empty() || groups.len() == heard.len() || word.language != "zh"
                    || !matches!(word.text, "," | "，") || !punctuation.is_empty()
                {
                    return Err(Inapplicable);
                }
                punctuation.push_str(word.text);
                continue;
            }
            let mut end = 0;
            for token in parts {
                let i = groups.len();
                let expected = heard.get(i).ok_or(Inapplicable)?;
                if expected.key != token.key {
                    return Err(Inapplicable);
                }
                punctuation.push_str(scalar_slice(word.text, [end, token.span[0]])?.trim());
                let start = if i == 0 { 0 } else { heard[i - 1].span[1] };
                let gap = scalar_slice(text, [start, expected.span[0]])?.trim();
                let zh = i > 0 && word.language == "zh" && self.words[groups[i - 1]].language == "zh";
                if !punctuation.is_empty() && !same_separator(&punctuation, gap, zh) {
                    return Err(Inapplicable);
                }
                if end > 0 && !(zh && gap.is_empty()
                    || gap.chars().count() == 1 && gap.chars().all(hyphen))
                {
                    return Err(Inapplicable);
                }
                punctuation.clear();
                end = token.span[1];
                groups.push(index);
            }
            punctuation.push_str(scalar_slice(word.text, [end, word.text.chars().count() as u32])?.trim());
        }
        if groups.len() != heard.len() {
            return Err(Inapplicable);
        }
        let last = heard.last().ok_or(Inapplicable)?;
        if !punctuation.is_empty() && punctuation != scalar_slice(text, [last.span[1], text.chars().count() as u32])?.trim() {
            return Err(Inapplicable);
        }
        Ok(groups)
    }
}

impl Alignment<'_> {
    /// The caller binds decoded PCM and local ASR to the verified audio hash and checks consent.
    pub(crate) fn review_line(
        &self, line: &RecognizedLine<'_>, current: &LineReviewContext,
        permitted: &impl Fn(u32) -> bool,
    ) -> Result<LineReviewEvidence, Status> {
        let transcript = line.transcript;
        if line.context != current || digest(line.original) != current.original.digest
            || current.original != self.reading.original || current.selected != self.reading.selected
            || current.prepared_digest != self.reading.prepared_digest
            || digest(self.engine) != current.prepared_digest
            || current.language_plan_digest != line_language_plan_digest(self.plan)?
            || transcript.rev != current.transcript_rev || digest(&transcript.text) != current.transcript_digest
        {
            return Err(Stale);
        }
        self.plan.check(self.source, self.reading, permitted)?;
        if !transcript.confirmed || !line.pronunciation_confirmed {
            return Err(Inapplicable);
        }
        let heard = tokens(&transcript.text)?;
        let prepared = tokens(self.engine)?;
        if heard.is_empty() || !heard.iter().map(|t| &t.key).eq(prepared.iter().map(|t| &t.key)) {
            return Err(Inapplicable);
        }

        let groups = line.word_groups(&heard)?;
        let mut units = Vec::new();
        let mut selected = tokens(self.source)?.into_iter();
        while let Some(token) = selected.next() {
            let [from, mut to] = token.span;
            while inside_compound(self.source, to) {
                to = selected.next().ok_or(Inapplicable)?.span[1];
            }
            let segment = self.plan.segments.iter().find(|s| (s.from..s.to).contains(&from));
            let profile = segment.map_or(&self.plan.profile, |s| &s.profile);
            let lang = &self.plan.speech_at(from).effective;
            if !matches!(lang.as_str(), "ru" | "zh") || profile.id != *lang || profile.version != "1"
                || self.plan.segments.iter().any(|s| [s.from, s.to].into_iter()
                    .any(|edge| from < edge && edge < to))
            {
                return Err(Inapplicable);
            }
            let focus = Focus { from, to, expected: scalar_slice(self.source, [from, to])?.into() };
            let [start, end] = self.project(&focus, permitted, None)?;
            let before = units.len();
            while let Some(word) = prepared.get(units.len()).filter(|w| w.span[0] < end) {
                let letter: fn(char) -> bool = if lang == "zh" { han } else { russian };
                let observed = &line.words[groups[units.len()]];
                if observed.language != lang.as_str() || word.span[0] < start || word.span[1] > end
                    || !word.key.chars().all(letter)
                {
                    return Err(Inapplicable);
                }
                units.push(LineLexicalUnit {
                    source: [from, to], transcript: heard[units.len()].span,
                    speech_lang: lang.clone(), frames: observed.frames,
                });
            }
            if units.len() == before {
                return Err(Inapplicable);
            }
        }
        if units.len() != heard.len() {
            return Err(Inapplicable);
        }
        for (i, pair) in units.windows(2).enumerate() {
            let (left, right) = (&pair[0], &pair[1]);
            let gap = scalar_slice(&transcript.text, [left.transcript[1], right.transcript[0]])?.trim();
            let zh = left.speech_lang == "zh" && right.speech_lang == "zh";
            let spoken = scalar_slice(self.engine, [prepared[i].span[1], prepared[i + 1].span[0]])?.trim();
            if !same_separator(spoken, gap, zh) {
                return Err(Inapplicable);
            }
            if left.source != right.source {
                let source = scalar_slice(self.source, [left.source[1], right.source[0]])?.trim();
                if !same_separator(source, gap, zh) || groups[i] == groups[i + 1] && !zh {
                    return Err(Inapplicable);
                }
            }
            if groups[i + 1] > groups[i] + 1
                && (!zh || left.source == right.source || !matches!(gap, "," | "，"))
            {
                return Err(Inapplicable);
            }
        }

        let mut cores = Vec::new();
        if !line.anchors.is_empty() {
            let masks = QuietMasks::new(&current.audio, line.pcm).map_err(|_| Inapplicable)?;
            for anchor in line.anchors {
                let i = units.partition_point(|unit| unit.source[1] <= anchor.after);
                let left = units.get(i.checked_sub(1).ok_or(Inapplicable)?).ok_or(Inapplicable)?;
                let right = units.get(i).ok_or(Inapplicable)?;
                if left.source[1] != anchor.after || inside_compound(self.source, anchor.after)
                    || groups[i - 1] == groups[i]
                {
                    return Err(Inapplicable);
                }
                cores.push(masks.core(left.frames, right.frames).map_err(|_| Inapplicable)?);
            }
        }
        let receipt = LineReviewReceipt {
            schema: Version, context: current.clone(), units,
            pronunciation_confirmed: line.pronunciation_confirmed, anchors: line.anchors.to_vec(),
        };
        LineReviewEvidence::from_recognized_review(receipt, groups)?.with_source_pauses(&cores)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::performance::{
        alignment::tests::{fixture, review_context},
        types::{MapKind, MapStep, Segment},
    };

    #[test]
    fn translated_selection_expansion_and_language_segment_use_native_intervals() {
        let source = "21 好";
        let prepared = "двадцать один 好";
        let (mut reading, mut plan, mut map) = fixture(source);
        reading.original.digest = digest("二十一 好");
        reading.original.id = "original".into();
        reading.requires_translation = true;
        reading.prepared_digest = digest(prepared);
        let mut zh = plan.speech_lang.clone();
        zh.effective = "zh".into();
        zh.selected = "zh".into();
        let mut profile = plan.profile.clone();
        profile.id = "zh".into();
        plan.segments.push(Segment {
            from: 3, to: 4, expected: "好".into(), text_lang: zh.clone(), speech_lang: zh, profile,
        });
        map.ue.dst_hash = digest(prepared);
        map.ue.steps = vec![
            MapStep { kind: MapKind::Replace, src: [0, 2], dst: [0, 13], rule: "number".into(), group: None, owner: None },
            MapStep { kind: MapKind::Copy, src: [2, 4], dst: [13, 15], rule: "copy".into(), group: None, owner: None },
        ];
        let alignment = Alignment {
            reading: &reading, plan: &plan, map: &map, source, normalized: source, stressed: source, engine: prepared,
        };
        let context = review_context(&alignment, prepared);
        let transcript = Transcript { text: prepared.into(), rev: 2, confirmed: true };
        let words = [
            Observation { text: "двадцать", frames: [321, 800], language: "ru" },
            Observation { text: "один", frames: [923, 1800], language: "ru" },
            Observation { text: "好", frames: [1800, 2333], language: "zh" },
        ];
        let mut line = RecognizedLine {
            context: &context, original: "二十一 好", transcript: &transcript, words: &words,
            pronunciation_confirmed: true, anchors: &[], pcm: &[],
        };
        let evidence = alignment.review_line(&line, &context, &|_| true).unwrap();
        let focus = Focus { from: 0, to: 2, expected: "21".into() };
        let project = |frame| alignment.project_at(&focus, frame, &|_| true, &evidence, &context);
        assert_eq!(project(923), Ok([0, 13]));
        assert_eq!(project(800), Err(Inapplicable));
        assert_eq!(project(1800), Err(Inapplicable));
        line.original = source;
        assert_eq!(alignment.review_line(&line, &context, &|_| true).unwrap_err(), Stale);
    }
}
