use std::ops::Range;
use uccharan::profile::drama3::{preview_russian, preview_tagged, Reading, Selection};
pub use uccharan::profile::drama3::{PreviewError, RussianPreview, RussianUncertainty};

use crate::{is_grapheme_boundary, validate_markup, suggest_with, Error, Outcome, ParsedPlus, ProposalInputs};
use unicode_normalization::UnicodeNormalization;

fn selection<'a>(source: &str, range: Range<usize>, literal: &'a str) -> Result<Selection<'a>, PreviewError> {
    if source.len() > 64 * 1024 {
        return Err(PreviewError::Limit);
    }
    if range.is_empty() || range.end > source.chars().count() {
        return Err(PreviewError::InvalidSelection);
    }
    let byte = |scalar| source.char_indices().nth(scalar).map_or(source.len(), |(i, _)| i);
    let bytes = byte(range.start)..byte(range.end);
    if bytes.len() > 160 {
        return Err(PreviewError::Limit);
    }
    if &source[bytes.clone()] != literal {
        return Err(PreviewError::StaleSelection);
    }
    validate_markup(source, &[], &bytes).map_err(|_| PreviewError::ExistingMarkup)?;
    if !is_grapheme_boundary(source, range.start) || !is_grapheme_boundary(source, range.end) {
        return Err(PreviewError::IncompleteSelection);
    }
    Ok(Selection { bytes, expected: literal })
}

pub fn unlisted(
    source: &str,
    range: Range<usize>,
    literal: &str,
    vowel: Option<usize>,
) -> Result<RussianPreview, PreviewError> {
    draft(source, range, literal, vowel, &[])
}

pub fn unlisted_with_plus(
    source: &str,
    receipt: &ParsedPlus<'_>,
    vowel: Option<usize>,
) -> Result<RussianPreview, PreviewError> {
    draft(source, receipt.scalars.clone(), receipt.exact, vowel, std::slice::from_ref(receipt))
}

fn draft(
    source: &str,
    range: Range<usize>,
    literal: &str,
    vowel: Option<usize>,
    parsed_plus: &[ParsedPlus<'_>],
) -> Result<RussianPreview, PreviewError> {
    let selected = selection(source, range.clone(), literal)?;
    let pieces = suggest_with(source, range, ProposalInputs { parsed_plus, ..Default::default() })
        .map_err(|error| match error {
            Error::Limit => PreviewError::Limit,
            Error::Range | Error::SplitWord => PreviewError::IncompleteSelection,
            Error::Overlap => PreviewError::InvalidSelection,
            Error::Stale => PreviewError::StaleSelection,
            Error::Markup => PreviewError::ExistingMarkup,
            Error::InvalidChoice | Error::InvalidPlus => PreviewError::InvalidStress,
        })?;
    if pieces.len() != 1 {
        return Err(PreviewError::UnsupportedSelection);
    }
    let conflict = pieces[0].outcome == Outcome::ConflictingReadings;
    if conflict {
        let plain: String = literal.to_lowercase().nfc().filter(|&c| !matches!(c, '+' | '\u{301}')).collect();
        if crate::listed_stresses(&plain).is_some() {
            return Err(PreviewError::UnsupportedSelection);
        }
    } else if !matches!(pieces[0].outcome, Outcome::NeedsStress | Outcome::ReadManually) {
        return Err(PreviewError::UnsupportedSelection);
    }

    // Validate spelling, neighbours and the supplied ordinal before classifying
    // disagreements. Even an uncertain syllabification has passed these checks.
    let (preview, plus_index) = if parsed_plus.is_empty() {
        (preview_russian(source, selected, vowel)?, None)
    } else {
        let (before, after) = literal.split_once('+').ok_or(PreviewError::InvalidStress)?;
        let index = before.to_lowercase().nfc().filter(|&c| uccharan::cyr::Kind::Ru.is_vowel(c)).count();
        let spelling = format!("{before}{after}");
        let mut prose = source.to_owned();
        prose.replace_range(selected.bytes.clone(), &spelling);
        let start = selected.bytes.start;
        let clean = Selection { bytes: start..start + spelling.len(), expected: &spelling };
        validate_markup(&prose, &[], &clean.bytes).map_err(|_| PreviewError::ExistingMarkup)?;
        (preview_russian(&prose, clean, vowel.or(Some(index)))?, Some(index))
    };
    let disagrees = vowel.is_some_and(|chosen| {
        plus_index.is_some_and(|i| i != chosen)
            || literal.to_lowercase().nfc().filter(|&c| uccharan::cyr::Kind::Ru.is_vowel(c))
                .enumerate().any(|(i, c)| c == 'ё' && i != chosen)
    });
    if conflict || disagrees {
        return Ok(RussianPreview::Uncertain(RussianUncertainty::ConflictingStress));
    }
    if matches!(preview, RussianPreview::Draft(_)) && plus_index.is_none() && vowel.is_none() && !literal.contains('\u{301}') {
        return Ok(RussianPreview::Uncertain(RussianUncertainty::NeedsStress));
    }
    Ok(preview)
}

pub fn mandarin_wire(
    source: &str,
    prepared: &str,
    start: usize,
    end: usize,
    literal: &str,
    reading: &str,
) -> Option<String> {
    if source != prepared || start.checked_add(1)? != end || literal.chars().count() != 1 {
        return None;
    }
    let selected = selection(source, start..end, literal).ok()?;
    preview_tagged(source, selected, Reading::MandarinPinyin(&[reading]))
        .ok().map(|preview| preview.tagged_text())
}
