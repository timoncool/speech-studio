use super::{alignment::Alignment, alignment_line::inside_compound, features::Missing, types::{Focus, scalar_slice}};

fn letters(text: &str) -> String {
    text.chars().filter(|c| c.is_alphanumeric()).flat_map(char::to_lowercase).collect()
}

// Offsets in the concatenated recognizer tokens are only used after exact coverage,
// never to interpolate an acoustic timestamp inside an ASR token.
pub(crate) fn protected_edges(
    alignment: &Alignment<'_>, permitted: &impl Fn(u32) -> bool, words: &[(String, f64, f64)],
) -> Result<Vec<bool>, Missing> {
    let chars: Vec<_> = alignment.source.chars().collect();
    let mut groups = Vec::new();
    let mut start = None;
    let mut covered = String::new();
    for (i, c) in chars.iter().enumerate() {
        if c.is_alphanumeric() {
            start.get_or_insert(i as u32);
        }
        let to = i as u32 + 1;
        if start.is_none() || !permitted(to) || inside_compound(alignment.source, to)
            || (c.is_alphanumeric() && !crate::audio::flags::is_cjk(*c)
                && chars.get(i + 1).is_some_and(|next| next.is_alphanumeric()))
        {
            continue;
        }
        let from = start.take().ok_or(Missing::Boundary)?;
        let expected = scalar_slice(alignment.source, [from, to]).map_err(|_| Missing::Boundary)?;
        let focus = Focus { from, to, expected: expected.into() };
        let range = alignment.project(&focus, permitted, None).map_err(|_| Missing::Unverified)?;
        let part = scalar_slice(alignment.engine, range).map_err(|_| Missing::Boundary)?;
        let key = letters(part);
        if key.is_empty() { return Err(Missing::Unverified); }
        covered.push_str(&key);
        groups.push(covered.len());
    }
    if start.is_some() || covered != letters(alignment.engine) {
        return Err(Missing::Unverified);
    }
    match_groups(&covered, &groups, words)
}

fn match_groups(covered: &str, groups: &[usize], words: &[(String, f64, f64)]) -> Result<Vec<bool>, Missing> {
    let mut heard = String::new();
    let mut protected = Vec::new();
    for (word, _, _) in words {
        let key = letters(word);
        if key.is_empty() { return Err(Missing::Unverified); }
        if !heard.is_empty() {
            protected.push(groups.binary_search(&heard.len()).is_err());
        }
        heard.push_str(&key);
    }
    if heard != covered { return Err(Missing::Unverified); }
    Ok(protected)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn split_compound_requires_exact_coverage() {
        let source = "Северо-запад тут";
        let (reading, plan, map) = crate::performance::alignment::tests::fixture(source);
        let alignment = Alignment {
            reading:&reading, plan:&plan, map:&map, source, normalized:source, stressed:source, engine:source,
        };
        let words = ["Север", "о", "запад", "тут"].map(|s| (s.to_owned(), 0.0, 0.0));
        assert_eq!(protected_edges(&alignment, &|_| true, &words).unwrap(), [true, true, false]);
        assert_eq!(protected_edges(&alignment, &|_| true, &words[1..]), Err(Missing::Unverified));
    }
}
