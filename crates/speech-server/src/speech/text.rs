//! Speech selects the text format for its engine; parsing and adaptation live in shared text modules.

use crate::text::adapter::Adapter;
pub(crate) use crate::text::adapter::Ignored;
pub(crate) use crate::text::markup::{has_stress, markup_problems, phrases, pieces, sentences, visible, written_pause, Piece, WORD_GAP_MS};

pub(super) fn adapter(engine: &str) -> Adapter {
    // a cloud provider has no expression markup of its own: the tags of the local engines are not sent to it, as the
    // old `visible` projection did not send them either
    if crate::engines::is_cloud(engine) {
        return Adapter::Plain { acute: false, own: &[] };
    }
    match engine {
        crate::engines::models::DRAMA_TTS => Adapter::Drama,
        crate::engines::supertonic::ENGINE => Adapter::Plain {
            acute: true,
            own: crate::text::adapter::SUPERTONIC_TAGS[0].1,
        },
        crate::engines::qwen_tts::ENGINE_STRESS => Adapter::Plain { acute: true, own: &[] },
        crate::engines::qwen_tts::ENGINE => Adapter::Plain { acute: false, own: &[] },
        crate::engines::audio8::ENGINE => Adapter::Plain { acute: false, own: &[] },
        crate::engines::voxcpm::ENGINE => Adapter::Plain { acute: false, own: &[] },
        _ => Adapter::Higgs,
    }
}

pub fn for_engine(say: &str, lang: &str, engine: &str) -> (String, Ignored) {
    adapter(engine).apply(say, lang)
}

/// What the engine is given for one spoken piece of a prepared block: a bracketed number the normalizer wrote out stays
/// speech for Drama 3, which would take the parentheses for a direction.
pub(crate) fn engine_say(prepared: &crate::text::prep::Prepared, say: &str, lang: &str, engine: &str) -> (String, Ignored) {
    for_engine(&crate::text::prep::mark_numeric_parentheses(say, &prepared.numeric_parentheses), lang, engine)
}

/// Whether the engine's own projection of `text` has no word to say: only directions in brackets, tags or pauses.
pub(crate) fn speaks_nothing(text: &str, lang: &str, engine: &str) -> bool {
    let format = adapter(engine);
    pieces(text).into_iter().all(|piece| match piece {
        Piece::Say(say) => {
            let (out, _) = format.apply(&say, lang);
            !out.chars().any(char::is_alphanumeric)
        }
        Piece::Pause(_) | Piece::Rate(_) => true,
    })
}

/// The adapter a recognition verdict compares the words through: the engine's own, but a stress mark the engine would read
/// as an acute is dropped rather than written as U+0301. The mark is a pronunciation annotation, not a word; recognition
/// does not hear it, and under «auto» there is no language to say the mark is a letter (see qc's `normalize_in`).
pub(super) fn check_adapter(engine: &str) -> Adapter {
    match adapter(engine) {
        Adapter::Plain { own, .. } => Adapter::Plain { acute: false, own },
        other => other,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn supertonic_keeps_its_own_tags_and_drops_the_rest() {
        let (s, ig) = for_engine(
            "Ну <laugh> хватит <|emotion:happy|> [laughs] <whisper>уже</whisper>.",
            "ru",
            crate::engines::supertonic::ENGINE,
        );
        assert!(
            s.contains("<laugh>") && !s.contains("<|") && !s.contains("[laughs]") && !s.contains("<whisper>"),
            "{s}"
        );
        assert_eq!(ig.unknown_tags.len(), 4, "{ig:?}");
    }

    #[test]
    fn engines_without_own_markup_get_plain_text() {
        for engine in [crate::engines::qwen_tts::ENGINE] {
            let (s, ignored) = for_engine("Он зашёл в з+амок <|emotion:happy|> [laughs] сразу.", "ru", engine);
            assert!(
                s.contains("замок") && !s.contains('\u{301}') && !s.contains('+') && !s.contains("<|") && !s.contains("[laughs]"),
                "{engine}: {s}"
            );
            assert!(ignored.stress && ignored.unknown_tags.len() == 2, "{engine}: {ignored:?}");
        }
    }

    #[test]
    fn supertonic_and_the_stress_adapter_read_an_acute_after_the_vowel() {
        for engine in [crate::engines::qwen_tts::ENGINE_STRESS, crate::engines::supertonic::ENGINE] {
            let (q, ignored) = for_engine("Он зашёл в з+амок <|emotion:happy|> [laughs] сразу.", "ru", engine);
            assert!(q.contains("за\u{301}мок"), "{engine}: {q}");
            assert!(
                !q.contains('+') && !q.contains("<|") && !q.contains("[laughs]") && !q.contains('\u{E002}'),
                "{engine}: {q}"
            );
            assert!(!ignored.stress && ignored.unknown_tags.len() == 2, "{engine}: {ignored:?}");
        }
    }

    #[test]
    fn audio8_is_given_the_text_without_stress_marks_or_tags() {
        let (q, ignored) = for_engine("Он зашёл в з+амок <|emotion:happy|> [laughs] сразу.", "ru", crate::engines::audio8::ENGINE);
        assert!(q.contains("замок"), "{q}");
        assert!(!q.contains('+') && !q.contains('\u{301}') && !q.contains("<|") && !q.contains("[laughs]"), "{q}");
        assert!(ignored.stress && ignored.unknown_tags.len() == 2, "{ignored:?}");
    }

    #[test]
    fn a_checking_projection_does_not_write_a_stress_mark_as_an_acute() {
        // the engine reads `c+at` as `cát`, but recognition hears no mark: a verdict must not count it as a letter, and an
        // English block under «auto» must not lose its words to one
        let (read, _) = for_engine("c+at the cat", "auto", crate::engines::supertonic::ENGINE);
        assert_eq!(read, "ca\u{301}t the cat");
        let (checked, _) = check_adapter(crate::engines::supertonic::ENGINE).apply("c+at the cat", "auto");
        assert_eq!(checked, "cat the cat");
    }
}
