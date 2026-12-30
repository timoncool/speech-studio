use super::{current, SpeechProject};
use crate::performance::types::Focus;
use crate::text::markup;
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use speech_ipa_proposal::{self as core, drama3, Origin, Outcome, ParsedPlus, ProposalInputs, ProtectedSpan, ScalarStressChoice};
use std::{ops::Range, sync::LazyLock};

#[cfg(test)]
mod tests;
pub(in crate::speech) mod stress_hints;

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Selection {
    start: u32,
    end: u32,
    source: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Choice {
    start: usize,
    end: usize,
    source: String,
    vowel: usize,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(in crate::speech) struct Request {
    selection: Selection,
    #[serde(default, deserialize_with = "bounded_choices")]
    choices: Vec<Choice>,
    #[serde(default)]
    pub(in crate::speech) include_local_stress_hints: bool,
}

fn bounded_choices<'de, D: serde::Deserializer<'de>>(input: D) -> Result<Vec<Choice>, D::Error> {
    struct Choices;
    impl<'de> serde::de::Visitor<'de> for Choices {
        type Value = Vec<Choice>;
        fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
            f.write_str("up to 256 choices")
        }
        fn visit_seq<A: serde::de::SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
            let mut choices = Vec::new();
            while let Some(choice) = seq.next_element::<Choice>()? {
                if choices.len() == 256 || choice.source.len() > 96 {
                    return Err(serde::de::Error::custom("limit"));
                }
                choices.push(choice);
            }
            Ok(choices)
        }
    }
    input.deserialize_seq(Choices)
}

pub(in crate::speech) fn parse(bytes: &[u8]) -> Result<Request, &'static str> {
    let req: Request = serde_json::from_slice(bytes).map_err(|_| "bad_request")?;
    if req.selection.source.len() > 16 * 1024 { return Err("limit"); }
    // Serde also accepts positional arrays for named structs.
    let body: Value = serde_json::from_slice(bytes).map_err(|_| "bad_request")?;
    if !body["selection"].is_object() || body["choices"].as_array().is_some_and(|a| a.iter().any(|v| !v.is_object())) {
        return Err("bad_request");
    }
    Ok(req)
}

fn markup_ranges(text: &str) -> Result<Vec<Range<usize>>, &'static str> {
    static TOKENS: LazyLock<Regex> = LazyLock::new(|| Regex::new(
        r"<[^<>]*>|\[|\]|【|】|\*\*"
    ).expect("markup delimiters"));
    let mut ranges: Vec<_> = markup::PAUSE.find_iter(text).map(|m| m.range()).collect();
    let mut stack = Vec::new();
    let mut accent = false;
    for token in TOKENS.find_iter(text) {
        let tag = token.as_str();
        let closing = match tag {
            "**" => { accent = !accent; !accent }
            "]" | "】" | "<|phoneme_end|>" => true,
            "[" | "【" | "<|phoneme_start|>" => false,
            _ if tag.starts_with("</") => true,
            _ if tag.ends_with("/>") || tag.starts_with("<[") || tag.starts_with("<|")
                || matches!(tag, "<laugh>" | "<breath>" | "<sigh>" | "<break>" | "<mark>") => {
                ranges.push(token.range());
                continue;
            }
            _ => false,
        };
        if closing {
            let start = stack.pop().ok_or("markup")?;
            ranges.push(start..token.end());
        } else {
            stack.push(token.start());
        }
    }
    if !stack.is_empty() { return Err("markup"); }
    // The core checks matching delimiters and ownership across projection layers.
    ranges.sort_by_key(|r| (r.start, std::cmp::Reverse(r.end)));
    let mut end = 0;
    ranges.retain(|r| {
        if r.end <= end { return false; }
        end = r.end;
        true
    });
    Ok(ranges)
}

pub(in crate::speech) fn propose(
    pid: &str, book: &SpeechProject, bid: &str, rev: u64, request: &Request,
) -> Result<Value, String> {
    let block = book.blocks().find(|b| b.id == bid).ok_or("missing IPA block")?;
    if book.lang_of(block) != "ru" { return Err("unsupported_language".into()); }
    if book.performance.as_ref().and_then(|doc| doc.bindings.as_ref()).is_some_and(|bindings|
        bindings.iter().any(|binding| binding.block_id == bid && binding.reading.is_some()))
    {
        return Err("protected IPA block".into());
    }
    let text = block.text.as_str();
    if text.len() > 128 * 1024 { return Err("limit".into()); }
    let selection = &request.selection;
    let focus = Focus { from: selection.start, to: selection.end, expected: selection.source.clone() };
    focus.check(text).map_err(|_| "invalid_selection")?;
    let selected = focus.from as usize..focus.to as usize;
    let mut protected = Vec::new();
    let mut byte = 0;
    let mut scalar = 0;
    for range in markup_ranges(text)? {
        if range.start < byte { return Err("overlap".into()); }
        scalar += text[byte..range.start].chars().count();
        byte = range.end;
        let exact = &text[range];
        let start = scalar;
        scalar += exact.chars().count();
        if start < selected.end && selected.start < scalar
            && (start < selected.start || scalar > selected.end || exact.contains("[[")
                || exact.to_ascii_lowercase().contains("phoneme"))
        {
            return Err("markup".into());
        }
        protected.push(ProtectedSpan { scalars: start..scalar, exact });
    }
    for note in current(pid, book, bid)? {
        let source = &note.source;
        let scalars = source.from as usize..source.to as usize;
        if scalars.start < selected.end && selected.start < scalars.end {
            protected.push(ProtectedSpan { scalars, exact: &source.expected });
        }
    }
    let run = |choices: &[ScalarStressChoice<'_>], parsed_plus: &[ParsedPlus<'_>]| {
        core::suggest_with(text, selected.clone(), ProposalInputs { protected: &protected, choices, parsed_plus })
            .map_err(|error| match error {
                core::Error::Limit => "limit",
                core::Error::Markup => "markup",
                core::Error::Overlap => "overlap",
                core::Error::InvalidChoice | core::Error::InvalidPlus => "invalid_stress",
                _ => "invalid_selection",
            })
    };
    let mut pieces = run(&[], &[])?;
    let mut plus = Vec::new();
    for piece in &pieces {
        if matches!(piece.outcome, Outcome::Gap | Outcome::ProtectedAuthorReading) { continue; }
        if piece.exact.contains(['+', '\u{301}']) && request.choices.iter().any(|choice|
            choice.start < piece.scalars.end && piece.scalars.start < choice.end)
        {
            return Err("overlap".into());
        }
        if let Some(mark) = markup::STRESS.find(piece.exact) {
            plus.push(ParsedPlus {
                scalars: piece.scalars.clone(), exact: piece.exact,
                plus: piece.scalars.start + piece.exact[..mark.start()].chars().count(),
            });
        }
    }
    let choices: Vec<_> = request.choices.iter().map(|choice| ScalarStressChoice {
        scalars: choice.start..choice.end, exact: &choice.source, vowel: choice.vowel, origin: Origin::Author,
    }).collect();
    if !choices.is_empty() || !plus.is_empty() { pieces = run(&choices, &plus)?; }
    let drama = book.engine_of(block) == crate::engines::models::DRAMA_TTS;
    let mut output = Vec::new();
    for piece in pieces {
        let mut options = Vec::new();
        let mut reason = None;
        let class = match &piece.outcome {
            Outcome::Gap => "gap",
            Outcome::ProtectedAuthorReading => "protected",
            Outcome::Proposal(c) => { options.push(candidate(c)); "proposal" }
            Outcome::ContextOption(c) => { options.push(candidate(c)); "context_option" }
            Outcome::LexicalOption(list) => {
                options.extend(list.iter().map(candidate));
                if list.len() > 1 { reason = Some("homograph"); }
                "lexical_option"
            }
            Outcome::ConflictingReadings => { reason = Some("conflicting_readings"); "conflict" }
            Outcome::NeedsStress => { reason = Some("needs_stress"); "needs_stress" }
            Outcome::ReadManually => { reason = Some("unlisted_or_unsupported"); "manual" }
        };
        let mut vowels = Vec::new();
        if !matches!(piece.outcome, Outcome::Gap | Outcome::ProtectedAuthorReading) {
            // The core counts NFC letters, but positions refer to the original scalars.
            let mut letters = piece.exact.chars().enumerate().peekable();
            while let Some((index, c)) = letters.next() {
                match (c, letters.peek().map(|&(_, next)| next)) {
                    ('и' | 'И', Some('\u{306}')) => {
                        letters.next();
                        continue;
                    }
                    ('е' | 'Е', Some('\u{308}')) => { letters.next(); }
                    ('А'..='я' | 'Ё' | 'ё', _) => {}
                    _ => {
                        vowels.clear();
                        break;
                    }
                }
                if "аеёиоуыэюяАЕЁИОУЫЭЮЯ".contains(c) {
                    vowels.push(json!({"vowel":vowels.len(),"start":piece.scalars.start + index}));
                }
            }
        }
        if drama && matches!(piece.outcome, Outcome::ReadManually | Outcome::NeedsStress) {
            let vowel = choices.iter().find(|c| c.scalars == piece.scalars).map(|c| c.vowel);
            let preview = match plus.iter().find(|p| p.scalars == piece.scalars) {
                Some(p) => drama3::unlisted_with_plus(piece.exact, &ParsedPlus {
                    scalars: 0..piece.scalars.len(), exact: piece.exact, plus: p.plus - piece.scalars.start,
                }, vowel),
                None => drama3::unlisted(piece.exact, 0..piece.scalars.len(), piece.exact, vowel),
            };
            reason = Some(match preview {
                Ok(drama3::RussianPreview::Draft(d)) => {
                    options.push(json!({"origin":"drama3","draft":true,"ipa":d.ipa,"vowel":d.vowel_index}));
                    "unlisted"
                }
                Ok(drama3::RussianPreview::Uncertain(drama3::RussianUncertainty::NeedsStress)) => "needs_stress",
                Ok(drama3::RussianPreview::Uncertain(drama3::RussianUncertainty::ConflictingStress)) => "conflicting_readings",
                Ok(_) => "uncertain",
                Err(_) => "unsupported_preview",
            });
        }
        output.push(json!({"start":piece.scalars.start,"end":piece.scalars.end,"source":piece.exact,
            "class":class,"vowels":vowels,"options":options,"reason":reason}));
    }
    Ok(json!({"rev":rev,"selection":selection,"pieces":output}))
}

fn candidate(c: &core::Candidate) -> Value {
    let origin = match c.origin {
        Origin::Author => "author",
        Origin::Lexical => "lexical",
        Origin::Context => "context",
        Origin::Acute => "acute",
        Origin::Yo => "yo",
        Origin::ParsedPlus => "parsed_plus",
    };
    json!({"vowel":c.vowel,"origin":origin,"ipa":c.ipa})
}
