//! Location evidence only, not a measure of audible emphasis.
use super::types::Focus;

/// The alignment already covers the exact reading. Raw ASR ordinals are not source offsets.
pub(super) fn covers(
    units: impl Iterator<Item = ([u32; 2], [u32; 2], usize)>,
    focus: &Focus,
    clicked: Option<u32>,
) -> bool {
    if focus.from >= focus.to {
        return false;
    }
    let chars: Vec<_> = focus.expected.chars().collect();
    if chars.len() != (focus.to - focus.from) as usize {
        return false;
    }
    let (mut start, mut end, mut hit) = (false, false, clicked.is_none());
    let mut prev: Option<([u32; 2], usize, bool)> = None;
    for (src, frames, ordinal) in units {
        let inside = src[0] < focus.to && focus.from < src[1];
        if let Some((earlier, prior, included)) = prev {
            // Several Han units can share one timed ASR word. Never interpolate inside it.
            if inside != included && ordinal == prior {
                return false;
            }
            if inside && included {
                if ordinal != prior && prior.checked_add(1) != Some(ordinal) {
                    return false;
                }
                if earlier[1] < src[0] {
                    let begin = (earlier[1] - focus.from) as usize;
                    let stop = (src[0] - focus.from) as usize;
                    let separator = &chars[begin..stop];
                    let russian_compound = stop == begin + 1
                        && begin > 0
                        && stop < chars.len()
                        && [chars[begin - 1], chars[stop]]
                            .iter()
                            .all(|c| matches!(c, 'а'..='я' | 'А'..='Я' | 'ё' | 'Ё'));
                    // An orthographic hyphen is not a clause boundary or a free pause.
                    if !separator.iter().all(|&c| {
                        matches!(c, ' ' | '\t' | '\u{a0}' | '\u{202f}' | '\u{3000}')
                            || ((ordinal == prior || russian_compound)
                                && matches!(c, '-' | '\u{2010}' | '\u{2011}' | '\u{ad}'))
                    }) {
                        return false;
                    }
                }
            }
        }
        if inside {
            if src[0] < focus.from || src[1] > focus.to || frames[0] >= frames[1] {
                return false;
            }
            start |= src[0] == focus.from;
            end |= src[1] == focus.to;
            hit |= clicked.is_some_and(|v| (frames[0]..frames[1]).contains(&v));
        }
        prev = Some((src, ordinal, inside));
    }
    start && end && hit
}

#[cfg(test)]
mod tests {
    use super::*;

    type Unit = ([u32; 2], [u32; 2], usize);

    fn test(units: &[Unit], from: u32, expected: &str, frame: Option<u32>) -> bool {
        let focus = Focus {
            from,
            to: from + expected.chars().count() as u32,
            expected: expected.into(),
        };
        covers(units.iter().copied(), &focus, frame)
    }

    #[test]
    fn several_words_use_only_their_own_half_open_frames() {
        let units = [
            ([0, 3], [10, 30], 0),
            ([4, 6], [35, 45], 1),
            ([7, 10], [45, 60], 2),
        ];
        for frame in [35, 44, 45, 59] {
            assert!(test(&units, 4, "не все", Some(frame)));
        }
        for frame in [29, 34, 60] {
            assert!(!test(&units, 4, "не все", Some(frame)));
        }
        assert!(!test(&units, 0, "они не", Some(32)));
        assert!(!test(&units, 4, "не", Some(45)));
        assert!(test(&units, 7, "все", Some(45)));
        assert!(test(&units, 4, "не все", None));
    }

    #[test]
    fn never_split_a_timed_han_word_or_one_source_expansion() {
        let zh = [
            ([0, 1], [10, 20], 0),
            ([1, 2], [10, 20], 0),
            ([2, 3], [24, 30], 1),
        ];
        assert!(test(&zh, 0, "我们所", Some(29)));
        assert!(!test(&zh, 1, "们所", Some(29)));
        assert!(!test(&zh, 0, "我", Some(10)));
        assert!(!test(&zh, 1, "们所", None));
        let expansion = [([0, 2], [0, 10], 0), ([0, 2], [12, 20], 1)];
        assert!(test(&expansion, 0, "12", Some(13)));
        assert!(!test(&expansion, 0, "12", Some(10)));
        assert!(!test(&expansion, 1, "2", Some(13)));
    }

    #[test]
    fn untimed_punctuation_missing_words_and_conjoined_han_are_not_bridged() {
        let close = [([0, 1], [0, 10], 0), ([1, 2], [10, 25], 2)];
        assert!(!test(&close, 0, "把信", Some(4)));
        let pause = [([0, 1], [0, 10], 0), ([2, 3], [12, 25], 1)];
        for sep in ["，", "。", "\n", "等"] {
            assert!(!test(&pause, 0, &format!("放{sep}桌"), Some(14)));
        }
        assert!(test(&pause, 0, "放 桌", Some(14)));
        let compound = [([0, 4], [10, 40], 0), ([5, 7], [10, 40], 0)];
        assert!(test(&compound, 0, "куда-то", Some(30)));
        assert!(!test(&compound, 5, "то", Some(30)));
        let split = [([0, 4], [10, 20], 0), ([5, 7], [25, 40], 1)];
        assert!(test(&split, 0, "куда-то", Some(26)));
        assert!(!test(&split, 0, "куда-то", Some(22)));
    }
}
