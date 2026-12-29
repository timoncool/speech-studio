use speech_ipa_proposal::{drama3::*, Outcome::*, *};
use uccharan::data::Builder;

#[test]
fn ass_controls_separate_source_words() {
    for escape in [r"\N", r"\n", r"\h"] {
        let source = format!("да{escape}мир");
        let spans = [ProtectedSpan { scalars: 2..4, exact: escape }];
        let inputs = ProposalInputs { protected: &spans, ..Default::default() };
        let pieces = suggest_with(&source, 4..7, inputs).unwrap();
        assert_eq!(pieces[0].bytes, 6..12);
        assert!(matches!(pieces[0].outcome, LexicalOption(_)));
    }
}

#[test]
fn only_selected_words_require_independent_provenance() {
    for (source, range, exact, selected) in [
        ("мир**ный** мука", 3..10, "**ный**", 11..15),
        ("мука **полу**мир", 5..13, "**полу**", 0..4),
    ] {
        let spans = [ProtectedSpan { scalars: range, exact }];
        let inputs = ProposalInputs { protected: &spans, ..Default::default() };
        let pieces = suggest_with(source, selected, inputs).unwrap();
        assert!(matches!(pieces[0].outcome, LexicalOption(_)));
    }
}

#[test]
fn folded_ssml_retains_original_byte_positions() {
    for tag in ["<ſub alias='ный'>!</ſub>", "<ſub alias='ный'>!</SUB>", "<SUB alias='ный'>!</ſub>"] {
        let source = format!("мир{tag}");
        let spans = [ProtectedSpan { scalars: 3..source.chars().count(), exact: tag }];
        let inputs = ProposalInputs { protected: &spans, ..Default::default() };
        assert_eq!(suggest_with(&source, 0..3, inputs), Err(Error::SplitWord));
    }
}

#[test]
fn short_selection_in_large_cube_free_block() {
    let mut source = String::from("— мир ");
    for i in 0u32..65_000 {
        source.push_str(if i.count_ones() % 2 == 0 { "a " } else { "b " });
    }
    let pieces = suggest_with(&source, 2..5, Default::default()).unwrap();
    assert!(matches!(pieces[0].outcome, LexicalOption(_)));
}

#[test]
fn collapsed_occurrences_keep_the_first_source_range() {
    let source = "мир [1] мир [2] мир";
    let spans = [
        ProtectedSpan { scalars: 4..7, exact: "[1]" },
        ProtectedSpan { scalars: 12..15, exact: "[2]" },
    ];
    let request = |range| suggest_with(source, range, ProposalInputs { protected: &spans, ..Default::default() });
    assert_eq!(request(0..3).unwrap()[0].bytes, 0..6);
    assert_eq!(request(8..11), Err(Error::Markup));
    assert_eq!(request(16..19), Err(Error::Markup));
    assert!(matches!(suggest_with("мир мир мир", 8..11, Default::default()).unwrap()[0].outcome, LexicalOption(_)));

    let source = "мир мука [1] мир мука [2] мир мука";
    let spans = [
        ProtectedSpan { scalars: 9..12, exact: "[1]" },
        ProtectedSpan { scalars: 22..25, exact: "[2]" },
    ];
    let inputs = ProposalInputs { protected: &spans, ..Default::default() };
    assert_eq!(suggest_with(source, 30..34, inputs), Err(Error::Markup));
}

#[test]
fn projected_speaker_categories() {
    let spans = [
        ProtectedSpan { scalars: 0..7, exact: "[09:31]" },
        ProtectedSpan { scalars: 8..12, exact: "Иван" },
        ProtectedSpan { scalars: 14..17, exact: "[1]" },
    ];
    let inputs = ProposalInputs { protected: &spans, ..Default::default() };
    let pieces = suggest_with("[09:31] Иван: [1]\nМИР: Привет", 18..21, inputs).unwrap();
    assert!(matches!(pieces[0].outcome, LexicalOption(_)));
    assert!(matches!(all("МИР ²: Привет")[0].outcome, LexicalOption(_)));
    assert_eq!(suggest_with("МИР ١: Привет", 0..3, Default::default()), Err(Error::Markup));
    for tag in ["[rate:\u{11de0}]", "<prosody rate='inf'>Привет</prosody>"] {
        let source = format!("МИР: {tag} Привет");
        let spans = [ProtectedSpan { scalars: 5..5 + tag.chars().count(), exact: tag }];
        let inputs = ProposalInputs { protected: &spans, ..Default::default() };
        assert_eq!(suggest_with(&source, 0..3, inputs), Err(Error::Markup));
    }
}

#[test]
fn unicode_attribute_boundaries() {
    for join in ['\u{301}', '\u{200d}', '\u{203f}'] {
        let tag = format!("<sub a{join}alias=' ' alias='ный'>x</sub>");
        let source = format!("мир{tag}");
        let spans = [ProtectedSpan { scalars: 3..source.chars().count(), exact: &tag }];
        let inputs = ProposalInputs { protected: &spans, ..Default::default() };
        assert_eq!(suggest_with(&source, 0..3, inputs), Err(Error::SplitWord));
    }
}

#[test]
fn speaker_after_adapter_projection() {
    for (prefix, spoken) in [
        ("(тихо)", false), ("（小声）", false), ("[123]", false), ("[Ⅲ]", false),
        ("(laughſ)", false), ("(with a ſmirK)", false),
        ("[laughs]", true), ("[clears throat]", true), ("((тихо))", true),
    ] {
        let text = format!("{prefix} МИР: Привет");
        let n = prefix.chars().count();
        let spans = [ProtectedSpan { scalars: 0..n, exact: prefix }];
        let inputs = ProposalInputs { protected: &spans, ..Default::default() };
        let result = suggest_with(&text, n + 1..n + 4, inputs);
        if spoken {
            assert!(matches!(result.unwrap()[0].outcome, LexicalOption(_)), "{text}");
        } else {
            assert_eq!(result, Err(Error::Markup), "{text}");
        }
    }
    let spans = [ProtectedSpan { scalars: 5..15, exact: "[pause 1s]" }];
    let inputs = ProposalInputs { protected: &spans, ..Default::default() };
    let pieces = suggest_with("МИР: [pause 1s] Привет", 0..3, inputs).unwrap();
    assert!(matches!(pieces[0].outcome, LexicalOption(_)));
}

#[test]
fn projected_token_identity() {
    for text in ["мир'+а", "мир‹а", "мир›а"] {
        assert_eq!(suggest_with(text, 0..3, Default::default()), Err(Error::SplitWord), "{text}");
    }
    for text in ["мир' +а", "мир‹ а", "мир мир"] {
        let pieces = suggest_with(text, 0..3, Default::default()).unwrap();
        assert!(matches!(pieces[0].outcome, LexicalOption(_)));
        assert_eq!(pieces[0].bytes, 0..6);
    }
}

#[test]
fn ass_escape_width() {
    for escape in [r"\h", r"\N", r"\n"] {
        for n in [29, 30, 31] {
            let text = format!("*смех мука{escape}{}*", "а".repeat(n));
            let result = suggest_with(&text, 6..10, Default::default());
            if escape == r"\h" && n <= 30 {
                assert_eq!(result, Err(Error::Markup));
            } else {
                assert!(matches!(result.unwrap()[0].outcome, LexicalOption(_)), "{text}");
            }
        }
    }
}

#[test]
fn prosody_rate_capture() {
    for (value, joined) in [(" ", true), ("invalid", true), ("", false), ("slow", false)] {
        let tag = format!("<prosody rate='{value}'>ный</prosody>");
        let source = format!("мир{tag}");
        let spans = [ProtectedSpan { scalars: 3..source.chars().count(), exact: &tag }];
        let inputs = ProposalInputs { protected: &spans, ..Default::default() };
        let result = suggest_with(&source, 0..3, inputs);
        if joined {
            assert_eq!(result, Err(Error::SplitWord));
        } else {
            assert!(matches!(result.unwrap()[0].outcome, LexicalOption(_)));
        }
    }
}

#[test]
fn nondecimal_controls_and_invalid_chat_notes() {
    for command in ["[rate:²]", "[pause ½s]", "sil<[Ⅲ]>"] {
        let text = format!("(текст {command} (тихо) дальше)");
        let end = 7 + command.chars().count();
        let spans = [ProtectedSpan { scalars: 7..end, exact: command }];
        let inputs = ProposalInputs { protected: &spans, ..Default::default() };
        assert_eq!(suggest_with(&text, end + 2..end + 6, inputs).unwrap()[0].outcome, NeedsStress);
    }
    for stamp in ["【[29:31]】".to_owned(), format!("[{}09:31]", " ".repeat(296))] {
        let text = format!("{stamp} Мир: Привет");
        let end = stamp.chars().count();
        let spans = [ProtectedSpan { scalars: 0..end, exact: &stamp }];
        let inputs = ProposalInputs { protected: &spans, ..Default::default() };
        assert!(matches!(suggest_with(&text, end + 1..end + 4, inputs).unwrap()[0].outcome, LexicalOption(_)));
    }
}

#[test]
fn long_lexicon_entry_does_not_disable_pack() {
    let key = "а".repeat(49);
    let image = Builder::new().meta("lang", "stress-ru").entry(&key, "1")
        .entry("мука", "1|2").build().unwrap();
    let pack = StressRu::from_verified_image(image).unwrap();
    assert_eq!(pack.lookup("мука").unwrap().len(), 2);
    assert_eq!(pack.lookup(&key), Err(stress_ru::Error::Word));
}

#[test]
fn subtitle_projection_order() {
    let tag = ProtectedSpan { scalars: 1..8, exact: "<mark/>" };
    let inputs = ProposalInputs { protected: &[tag], ..Default::default() };
    assert_eq!(suggest_with(r"{<mark/>\fn мука }", 12..16, inputs), Err(Error::Markup));
    assert!(mandarin_wire("♪ 好 ♪", "♪ 好 ♪", 2, 3, "好", "hao3").is_none());
    assert_eq!(suggest_with("♫ мука ♩", 2..6, Default::default()), Err(Error::Markup));
    assert_eq!(suggest_with("*смех мука*", 6..10, Default::default()), Err(Error::Markup));
    let long = format!("<mark name='{}'/>", "x".repeat(50));
    for (tag, tail) in [("*ный*", ""), (long.as_str(), "ный")] {
        let text = format!("мир{tag}{tail}");
        let span = ProtectedSpan { scalars: 3..3 + tag.chars().count(), exact: tag };
        let inputs = ProposalInputs { protected: &[span], ..Default::default() };
        assert_eq!(suggest_with(&text, 0..3, inputs), Err(Error::SplitWord));
    }
    let sound = ProtectedSpan { scalars: 3..9, exact: "*смех*" };
    let inputs = ProposalInputs { protected: &[sound], ..Default::default() };
    assert!(matches!(suggest_with("мир*смех*", 0..3, inputs).unwrap()[0].outcome, LexicalOption(_)));
    assert_eq!(suggest_with("мир+a", 0..3, Default::default()), Err(Error::SplitWord));
}

#[test]
fn speaker_labels() {
    assert_eq!(suggest_with("МИР: Привет", 0..3, Default::default()), Err(Error::Markup));
    assert_eq!(suggest_with("Да.\nМИР: Привет", 4..7, Default::default()), Err(Error::Markup));
    for stamp in ["[09:31]", "【09.12.2026 20:11】", "【[09:31]】", "[【09:31】]"] {
        let end = stamp.chars().count();
        let span = ProtectedSpan { scalars: 0..end, exact: stamp };
        let inputs = ProposalInputs { protected: &[span], ..Default::default() };
        let source = format!("{stamp} Мир: Привет");
        assert_eq!(suggest_with(&source, end + 1..end + 4, inputs), Err(Error::Markup));
    }
    assert!(matches!(all("Мир: Привет")[0].outcome, LexicalOption(_)));
}

#[test]
fn named_pause_after_sil_suffix() {
    let span = ProtectedSpan { scalars: 5..13, exact: "<[tiny]>" };
    let inputs = ProposalInputs { protected: &[span], ..Default::default() };
    assert!(matches!(suggest_with("basil<[tiny]> мука", 14..18, inputs).unwrap()[0].outcome, LexicalOption(_)));
}

#[test]
fn stress_pack_conventions() {
    let format = "stressed vowel number (from 1), then .N for each vowel written ё";
    let mut builder = Builder::new();
    builder.meta("lang", "stress-ru").entry("по-русски", "2").entry("мука", "1|2");
    builder.meta("format", format);
    let pack = StressRu::from_verified_image(builder.build().unwrap()).unwrap();
    assert_eq!(pack.lookup("По-русски").unwrap()[0].vowel, 1);
    assert_eq!(pack.lookup("мука").unwrap().len(), 2);
    for declared in ["zero-based vowel indices", ""] {
        let image = Builder::new().meta("lang", "stress-ru").meta("format", declared)
            .entry("мука", "1").build().unwrap();
        assert!(matches!(StressRu::from_verified_image(image), Err(stress_ru::Error::Metadata)));
    }
    builder.meta("format", "zero-based vowel indices");
    assert!(matches!(StressRu::from_verified_image(builder.build().unwrap()), Err(stress_ru::Error::Metadata)));
}

#[test]
fn subtitle_overrides() {
    let text = r"{\fn 好 }";
    assert!(mandarin_wire(text, text, 5, 6, "好", "hao3").is_none());
    assert_eq!(suggest_with(r"{\fn мука }", 5..9, Default::default()), Err(Error::Markup));
    assert_eq!(unlisted(r"{\fn фарала }", 5..11, "фарала", Some(0)), Err(PreviewError::ExistingMarkup));
    let span = ProtectedSpan { scalars: 0..8, exact: text };
    let inputs = ProposalInputs { protected: &[span], ..Default::default() };
    assert_eq!(suggest_with(text, 0..8, inputs).unwrap()[0].outcome, ProtectedAuthorReading);
}

#[test]
fn ordered_inline_projection() {
    for inline in ["**а**", "[[а]]", "<[accented]>а"] {
        let text = format!("мир+{inline}");
        let span = ProtectedSpan { scalars: 4..text.chars().count(), exact: inline };
        let inputs = ProposalInputs { protected: &[span], ..Default::default() };
        assert_eq!(suggest_with(&text, 0..3, inputs), Err(Error::SplitWord), "{text}");
    }
    for inline in ["<mark/>", "<say-as data-interpret-as='digits' interpret-as='characters'>а</say-as>"] {
        let tail = if inline == "<mark/>" { "ный" } else { "" };
        let text = format!("мир{inline}{tail}");
        let span = ProtectedSpan { scalars: 3..3 + inline.chars().count(), exact: inline };
        let inputs = ProposalInputs { protected: &[span], ..Default::default() };
        assert_eq!(suggest_with(&text, 0..3, inputs), Err(Error::SplitWord), "{text}");
    }
}

#[test]
fn break_without_pause() {
    let tag = "<break strength='none'/>";
    let text = format!("(с{tag}усмешкой)");
    let end = 2 + tag.len();
    let span = ProtectedSpan { scalars: 2..end, exact: tag };
    let inputs = ProposalInputs { protected: &[span], ..Default::default() };
    assert_eq!(suggest_with(&text, end..end + 8, inputs), Err(Error::Markup));
}

#[test]
fn canonical_dictionary_keys() {
    let image = |key: &str| Builder::new().entry(key, "1.1").meta("lang", "stress-ru").build().unwrap();
    for bad in ["ёлка", "Елка", "е\u{308}лка", "чаи\u{306}", "елкаx"] {
        assert!(matches!(StressRu::from_verified_image(image(bad)), Err(stress_ru::Error::Image)));
    }
    let pack = StressRu::from_verified_image(image("елка")).unwrap();
    for spelling in ["ёлка", "Е\u{308}лка", "елка"] {
        assert_eq!(pack.lookup(spelling).unwrap(), [stress_ru::Reading { vowel: 0, yo: vec![0] }]);
    }
}

#[test]
fn whole_block_annotations() {
    for (left, right) in [
        ("<sub alias=\"x\"/> ", " <sub alias=\"y\">a</sub>"),
        ("<say-as interpret-as='characters'/>", "<say-as interpret-as='characters'>a</say-as>"),
        ("<mark name=\"[[\"/>", "<mark name=\"]]\"/>"),
        ("<mark name=\"**\"/>", "<mark name=\"**\"/>"),
        ("<mark name=\"[**[**\"/>", "<mark name=\"]**]**\"/>"),
        ("<mark name=\"****\"/>", "<mark name=\"****\"/>"),
    ] {
        let text = format!("{left}мука{right}");
        let start = left.chars().count();
        let end = start + 4;
        let spans = [
            ProtectedSpan { scalars: 0..start, exact: left },
            ProtectedSpan { scalars: end..text.chars().count(), exact: right },
        ];
        let inputs = ProposalInputs { protected: &spans, ..Default::default() };
        assert_eq!(suggest_with(&text, start..end, inputs), Err(Error::Markup), "{text}");
    }
}

#[test]
fn whole_visible_words() {
    for (left, right) in [("", "**ный**"), ("**полу**", ""), ("", "[[ный]]"),
        ("", "<sub alias='ный'>a</sub>"), ("", "<[accented]>ный")] {
        let text = format!("{left}мир{right}");
        let start = left.chars().count();
        let end = start + 3;
        let span = if left.is_empty() {
            ProtectedSpan { scalars: end..text.chars().count(), exact: right }
        } else {
            ProtectedSpan { scalars: 0..start, exact: left }
        };
        let inputs = ProposalInputs { protected: &[span], ..Default::default() };
        assert_eq!(suggest_with(&text, start..end, inputs), Err(Error::SplitWord), "{text}");
    }
    let empty = "<sub alias=''>x</sub>";
    let joined = format!("мир{empty}ный");
    let span = ProtectedSpan { scalars: 3..3 + empty.len(), exact: empty };
    let inputs = ProposalInputs { protected: &[span], ..Default::default() };
    assert_eq!(suggest_with(&joined, 0..3, inputs), Err(Error::SplitWord));
    let span = ProtectedSpan { scalars: 4..11, exact: "**ный**" };
    let inputs = ProposalInputs { protected: &[span], ..Default::default() };
    assert!(matches!(suggest_with("мир **ный**", 0..3, inputs).unwrap()[0].outcome, LexicalOption(_)));
}

#[test]
fn piece_local_remarks() {
    for command in ["[pause 1s]", "[rate:1.2]", "sil<[400]>", "<[tiny]>", "<break time='1s'/>",
        "<break time='١s' strength='none'/>", "[pauſe 1s]", "ſil<[١]>",
        "<[pause 1s]>", "<[rate:1.2]>", "[rate:١]", "[pause ２s]", "sil<[١]>",
        "<prosody rate='slow'>слово</prosody>", "<mark name='[pause 1s]'/>", "<mark name='[rate:1]'/>"] {
        let text = format!("(текст {command} (тихо) дальше)");
        let end = 7 + command.chars().count();
        let span = ProtectedSpan { scalars: 7..end, exact: command };
        let inputs = ProposalInputs { protected: &[span], ..Default::default() };
        assert_eq!(suggest_with(&text, end + 2..end + 6, inputs), Err(Error::Markup), "{text}");
    }
    assert_eq!(all("((тихо))")[1].outcome, NeedsStress);
}

#[test]
fn draft_eligibility_before_conflict() {
    assert_eq!(unlisted("фёраx", 0..5, "фёраx", Some(1)), Err(PreviewError::UnsupportedSelection));
    assert_eq!(unlisted("фёра́́", 0..6, "фёра́́", Some(1)), Err(PreviewError::InvalidStress));
    assert_eq!(unlisted("ёлками", 0..6, "ёлками", Some(3)), Err(PreviewError::InvalidStress));
    assert_eq!(unlisted("ёлками", 0..6, "ёлками", Some(1)).unwrap(),
        RussianPreview::Uncertain(RussianUncertainty::ConflictingStress));
}

#[test]
fn bounded_records_and_indexes() {
    use stress_ru::Error as PackError;
    let mut image = Builder::new().entry("мука", "1").meta("lang", "stress-ru").build().unwrap();
    let read = |at: usize| u32::from_le_bytes(image[at..at + 4].try_into().unwrap()) as usize;
    let start = read(12);
    let end = start + read(16);
    let index = start + 16 + 5 * read(start + 12) + 64 + 257 + 24;
    let mut bad_fence = image.clone();
    bad_fence[index + 4] ^= 1;
    assert!(matches!(StressRu::from_verified_image(bad_fence), Err(PackError::Image)));
    let last = &mut image[end - 1];
    assert_ne!(*last, 0);
    *last &= *last - 1;
    assert!(matches!(StressRu::from_verified_image(image), Err(PackError::Image)));

    let filtered = Builder::new().entry("мука", "1|2").meta("lang", "stress-ru")
        .section(*b"BLM1", vec![1, 0, 0, 0, 0]).build().unwrap();
    assert!(matches!(StressRu::from_verified_image(filtered), Err(PackError::Image)));
    let valid = Builder::new().entry("мука", "1|2").entry("муку", "2").entry("мир", "1")
        .meta("lang", "stress-ru").block_size(1).key_filter(8).build().unwrap();
    let pack = StressRu::from_verified_image(valid).unwrap();
    assert_eq!(pack.lookup("мука").unwrap().len(), 2);
    assert_eq!(pack.lookup("муку").unwrap()[0].vowel, 1);
    assert!(pack.lookup("молоко").unwrap().is_empty());
}

#[test]
fn damaged_sections() {
    use stress_ru::Error as PackError;
    let mut builder = Builder::new();
    builder.entry("мука", "1|2").meta("lang", "stress-ru");
    let mut bytes = builder.build().unwrap();
    let entry = bytes[8..].chunks_exact(12).position(|d| d.starts_with(b"LEX2")).unwrap();
    let field = 8 + entry * 12;
    let offset = u32::from_le_bytes(bytes[field + 4..field + 8].try_into().unwrap()) as usize;
    let symbols = u32::from_le_bytes(bytes[offset + 12..offset + 16].try_into().unwrap());
    let index_end = 16 + 5 * symbols + 64 + 257 + 24 + 8;
    let old_len = u32::from_le_bytes(bytes[field + 8..field + 12].try_into().unwrap());
    bytes[field + 8..field + 12].copy_from_slice(&index_end.to_le_bytes());
    assert!(matches!(StressRu::from_verified_image(bytes.clone()), Err(PackError::Image)));
    bytes.drain(offset + index_end as usize..offset + old_len as usize);
    let next = (offset as u32 + index_end).to_le_bytes();
    bytes[field + 16..field + 20].copy_from_slice(&next);
    assert!(matches!(StressRu::from_verified_image(bytes), Err(PackError::Image)));

    let duplicate = Builder::new().entry("мука", "1").meta("lang", "stress-ru")
        .section(*b"META", b"lang=stress-ru\nlang=stress-uk\n".to_vec()).build().unwrap();
    assert!(matches!(StressRu::from_verified_image(duplicate), Err(PackError::Metadata)));
}

#[test]
fn projected_annotations() {
    for (left, right) in [
        ("<sub alias=\"[[\">a</sub>", "<sub alias=\"]]\">b</sub>"),
        ("<sub alias='**'>a</sub>", "<sub alias='**'>b</sub>"),
        ("<sub notalias='x' alias='[['>a</sub>", "<sub notalias='x' alias=']]'>b</sub>"),
    ] {
        let source = format!("{left}мука{right}");
        let start = left.chars().count();
        let end = start + 4;
        let len = source.chars().count();
        let spans = [
            ProtectedSpan { scalars: 0..start, exact: left },
            ProtectedSpan { scalars: end..len, exact: right },
        ];
        let inputs = ProposalInputs { protected: &spans, ..Default::default() };
        assert_eq!(suggest_with(&source, start..end, inputs), Err(Error::Markup));
        let whole = [ProtectedSpan { scalars: 0..len, exact: &source }];
        let inputs = ProposalInputs { protected: &whole, ..Default::default() };
        assert_eq!(suggest_with(&source, 0..len, inputs).unwrap()[0].outcome, ProtectedAuthorReading);
    }
    let accent = [ProtectedSpan { scalars: 1..6, exact: "**с**" }];
    let inputs = ProposalInputs { protected: &accent, ..Default::default() };
    assert_eq!(suggest_with("(**с** усмешкой)", 7..15, inputs), Err(Error::Markup));
}

#[test]
fn projected_speech_controls() {
    for mode in ["characters", "spell-out"] {
        let tag = format!("<say-as interpret-as=\"{mode}\">*</say-as>");
        let source = format!("{tag}*мука*{tag}");
        let n = tag.chars().count();
        let spans = [
            ProtectedSpan { scalars: 0..n, exact: &tag },
            ProtectedSpan { scalars: n + 6..2 * n + 6, exact: &tag },
        ];
        let inputs = ProposalInputs { protected: &spans, ..Default::default() };
        assert_eq!(suggest_with(&source, n + 1..n + 5, inputs), Err(Error::Markup));
    }
    for prefix in ["[[с]]", "<[accented]>с", "**[[с]]**"] {
        let source = format!("({prefix} усмешкой)");
        let end = 1 + prefix.chars().count();
        let spans = [ProtectedSpan { scalars: 1..end, exact: prefix }];
        let inputs = ProposalInputs { protected: &spans, ..Default::default() };
        assert_eq!(suggest_with(&source, end + 1..end + 9, inputs), Err(Error::Markup));
    }
    assert_eq!(suggest_with("(т+ихо)", 1..6, Default::default()), Err(Error::Markup));
}

#[test]
fn sil_is_one_command() {
    for prefix in ["sil", "SIL \t"] {
        let source = format!("{prefix}<[300]>");
        let len = source.chars().count();
        let suffix = [ProtectedSpan { scalars: prefix.len()..len, exact: "<[300]>" }];
        let inputs = ProposalInputs { protected: &suffix, ..Default::default() };
        assert_eq!(suggest_with(&source, 0..3, inputs), Err(Error::Markup));
        let whole = [ProtectedSpan { scalars: 0..len, exact: &source }];
        let inputs = ProposalInputs { protected: &whole, ..Default::default() };
        assert_eq!(suggest_with(&source, 0..len, inputs).unwrap()[0].exact, source);
    }
}

#[test]
fn language_must_be_unique() {
    for languages in [
        &[][..],
        &["stress-uk"],
        &["stress-ru", "stress-ru"],
        &["stress-ru", "stress-uk"],
        &["stress-uk", "stress-ru"],
    ] {
        let mut builder = Builder::new();
        builder.entry("мука", "1|2").meta("source", "lang=stress-ru");
        for lang in languages {
            builder.meta("lang", lang);
        }
        assert!(matches!(StressRu::from_verified_image(builder.build().unwrap()),
            Err(stress_ru::Error::Metadata)));
    }
}

#[test]
fn protected_scopes() {
    let source = "<sub alias=\"замок\">мука";
    let opening = [ProtectedSpan { scalars: 0..19, exact: "<sub alias=\"замок\">" }];
    let inputs = ProposalInputs { protected: &opening, ..Default::default() };
    assert_eq!(suggest_with(source, 19..23, inputs), Err(Error::Markup));
    let check = |text: &str| {
        let range = 0..text.chars().count();
        let spans = [ProtectedSpan { scalars: range.clone(), exact: text }];
        let inputs = ProposalInputs { protected: &spans, ..Default::default() };
        suggest_with(text, range, inputs).map(|pieces| {
            assert_eq!(pieces.len(), 1);
            assert_eq!(pieces[0].exact, text);
            assert_eq!(pieces[0].outcome, ProtectedAuthorReading);
        })
    };
    for valid in [
        "<laugh>мука</laugh>",
        "<laugh><sigh><breath>мука</breath></sigh>",
        "<break time=\"1s\">",
        "<BREAK strength=\"weak\">",
        "<very slow>мука</very slow>",
        "<sub alias=\"замок\"><very slow><|phoneme_start|>мука<|phoneme_end|></very slow></sub>",
        "<|emotion:joy|><laugh><sigh><breath><[tiny]>[pause 50]<break time=\"1s\"/>",
    ] {
        assert_eq!(check(valid), Ok(()), "{valid}");
    }
    for invalid in [
        "<very slow>мука</very>", "<whisper>", "<slow><whisper>мука</slow>",
        "<slow><whisper>мука</slow></whisper>",
        "<slow><|phoneme_start|>мука</slow><|phoneme_end|>",
        "<sub alias=\"замок\">мука",
    ] {
        assert_eq!(check(invalid), Err(Error::Markup), "{invalid}");
    }
}

#[test]
fn empty_emphasis_cannot_hide_content() {
    let edges = [
        ProtectedSpan { scalars: 0..4, exact: "****" },
        ProtectedSpan { scalars: 8..12, exact: "****" },
    ];
    let inputs = ProposalInputs { protected: &edges, ..Default::default() };
    assert_eq!(suggest_with("****мука****", 4..8, inputs), Err(Error::Markup));
}

#[test]
fn stage_directions() {
    for text in ["(тихо)", "（ТИХО）", "(с усмешкой)", "(say 123 quietly)", "(With anger. Very upset)"] {
        let word = text.chars().skip(1).take(text.chars().count() - 2).collect::<String>();
        assert_eq!(unlisted(text, 1..text.chars().count() - 1, &word, Some(0)), Err(PreviewError::ExistingMarkup));
    }
    assert!(mandarin_wire("（小声）", "（小声）", 1, 2, "小", "xiao3").is_none());
    assert!(mandarin_wire("（小鸟）", "（小鸟）", 1, 2, "小", "xiao3").is_some());
    assert!(mandarin_wire("(（小声）)", "(（小声）)", 2, 3, "小", "xiao3").is_some());
    assert!(matches!(unlisted("(тихо дома)", 1..5, "тихо", Some(0)), Ok(RussianPreview::Draft(_))));
    assert!(matches!(unlisted("((тихо))", 2..6, "тихо", Some(0)), Ok(RussianPreview::Draft(_))));
}

#[test]
fn stress_image() {
    use speech_ipa_proposal::stress_ru::{Error as PackError, Reading};

    let image = |lang| Builder::new().meta("lang", lang)
        .entry("мука", "1|2")
        .entry("елка", "2.1")
        .entry("еж", "1.1")
        .entry("чай", "1|0")
        .build().unwrap();
    let pack = StressRu::from_verified_image(image("stress-ru")).unwrap();
    assert_eq!(pack.lookup("Мука").unwrap(), [
        Reading { vowel: 0, yo: vec![] },
        Reading { vowel: 1, yo: vec![] },
    ]);
    assert_eq!(pack.lookup("Е\u{308}ж").unwrap(), [Reading { vowel: 0, yo: vec![0] }]);
    assert_eq!(pack.lookup("ёлка"), Err(PackError::Conflict));
    assert_eq!(pack.lookup("чай"), Err(PackError::Record));
    assert!(pack.lookup("мир").unwrap().is_empty());
    for lang in ["ru", "stress-uk"] {
        assert!(matches!(StressRu::from_verified_image(image(lang)), Err(PackError::Metadata)));
    }
    let meta = b"lang=stress-ru\n";
    let mut empty = b"UCD1\x01\0\0\0META\x14\0\0\0".to_vec();
    empty.extend_from_slice(&(meta.len() as u32).to_le_bytes());
    empty.extend_from_slice(meta);
    assert!(uccharan::data::Data::from_vec(empty.clone()).unwrap().is_empty());
    assert!(matches!(StressRu::from_verified_image(empty), Err(PackError::Image)));
}

#[test]
fn paired_phoneme_tags() {
    let source = "<|phoneme_start|>мука<|phoneme_end|>";
    let edges = [
        ProtectedSpan { scalars: 0..17, exact: "<|phoneme_start|>" },
        ProtectedSpan { scalars: 21..36, exact: "<|phoneme_end|>" },
    ];
    let inputs = ProposalInputs { protected: &edges, ..Default::default() };
    assert_eq!(suggest_with(source, 17..21, inputs), Err(Error::Markup));
    for edge in &edges {
        let inputs = ProposalInputs {
            protected: &[ProtectedSpan { scalars: 0..edge.scalars.len(), exact: edge.exact }],
            ..Default::default()
        };
        assert_eq!(suggest_with(edge.exact, 0..edge.scalars.len(), inputs), Err(Error::Markup));
    }
    let whole = [ProtectedSpan { scalars: 0..36, exact: source }];
    let inputs = ProposalInputs { protected: &whole, ..Default::default() };
    let pieces = suggest_with(source, 0..36, inputs).unwrap();
    assert_eq!(pieces.len(), 1);
    assert_eq!(pieces[0].outcome, ProtectedAuthorReading);
    assert_eq!(pieces[0].exact, source);
}

#[test]
fn protected_ssml() {
    let element = "<sub alias=\"замок\">слово</sub>";
    let source = format!("{element} мука");
    let protected = [ProtectedSpan { scalars: 0..30, exact: element }];
    let inputs = || ProposalInputs { protected: &protected, ..Default::default() };
    let outside = suggest_with(&source, 31..35, inputs()).unwrap();
    assert!(matches!(outside[0].outcome, LexicalOption(_)));
    let pieces = suggest_with(&source, 0..35, inputs()).unwrap();
    assert_eq!(pieces[0].exact, element);
    assert_eq!(pieces[0].outcome, ProtectedAuthorReading);
    let mismatch = "<sub alias=\"замок\">слово</say>";
    let bad = [ProtectedSpan { scalars: 0..30, exact: mismatch }];
    let inputs = ProposalInputs { protected: &bad, ..Default::default() };
    assert_eq!(suggest_with(mismatch, 0..30, inputs), Err(Error::Markup));
}

#[test]
fn adjacent_emphasis() {
    let source = "**мука****муку**";
    let protected = [
        ProtectedSpan { scalars: 0..8, exact: "**мука**" },
        ProtectedSpan { scalars: 8..16, exact: "**муку**" },
    ];
    let inputs = ProposalInputs { protected: &protected, ..Default::default() };
    let pieces = suggest_with(source, 0..16, inputs).unwrap();
    assert_eq!(pieces.len(), 2);
    for (piece, span) in pieces.iter().zip(protected.iter()) {
        assert_eq!(piece.exact, span.exact);
        assert_eq!(piece.outcome, ProtectedAuthorReading);
    }
    let split = [
        ProtectedSpan { scalars: 0..1, exact: "*" },
        ProtectedSpan { scalars: 1..2, exact: "*" },
    ];
    let inputs = ProposalInputs { protected: &split, ..Default::default() };
    assert_eq!(suggest_with("**мука", 2..6, inputs), Err(Error::Markup));
}

#[test]
fn draft_errors() {
    use PreviewError::*;
    assert_eq!(unlisted("фарала", 0..6, "другое", Some(0)), Err(StaleSelection));
    assert_eq!(unlisted("фарала", 0..6, "фара", None), Err(StaleSelection));
    assert_eq!(unlisted("фарала", 0..usize::MAX, "фарала", None), Err(InvalidSelection));
    assert_eq!(unlisted("фарала", 0..4, "фара", None), Err(IncompleteSelection));
    assert_eq!(unlisted("фарала́", 0..6, "фарала", None), Err(IncompleteSelection));
    assert_eq!(unlisted("[фарала]", 1..7, "фарала", None), Err(ExistingMarkup));
    assert_eq!(unlisted(&" ".repeat(65537), 0..1, " ", None), Err(Limit));
    let long = "а".repeat(49);
    assert_eq!(unlisted(&long, 0..49, &long, None), Err(Limit));
    for (exact, plus) in [("ф+арала", 2), ("фа+рала", 2), ("ф+арала", usize::MAX)] {
        let receipt = ParsedPlus { scalars: 0..7, exact, plus };
        assert_eq!(unlisted_with_plus(exact, &receipt, None), Err(InvalidStress));
    }
}

#[test]
fn shielded_delimiters() {
    let scope = [
        ProtectedSpan { scalars: 0..9, exact: "<whisper>" },
        ProtectedSpan { scalars: 13..23, exact: "</whisper>" },
    ];
    let inputs = ProposalInputs { protected: &scope, ..Default::default() };
    assert_eq!(suggest_with("<whisper>мука</whisper>", 9..13, inputs), Err(Error::Markup));
    for source in ["[[мука]]", "**мука**"] {
        let edges = [
            ProtectedSpan { scalars: 0..2, exact: &source[..2] },
            ProtectedSpan { scalars: 6..8, exact: &source[source.len() - 2..] },
        ];
        let inputs = ProposalInputs { protected: &edges, ..Default::default() };
        assert_eq!(suggest_with(source, 2..6, inputs), Err(Error::Markup));
        let whole = [ProtectedSpan { scalars: 0..8, exact: source }];
        let inputs = ProposalInputs { protected: &whole, ..Default::default() };
        assert_eq!(suggest_with(source, 0..8, inputs).unwrap()[0].outcome, ProtectedAuthorReading);
    }
}

#[test]
fn generated_boundaries() {
    let source = "мука\u{0600}!";
    assert!(!is_grapheme_boundary(source, 5));
    assert_eq!(suggest_with(source, 0..6, Default::default()), Err(Error::Range));
}

#[test]
fn plus_draft() {
    for word in ["ёлками", "е\u{308}лками"] {
        assert_eq!(unlisted(word, 0..word.chars().count(), word, Some(1)).unwrap(),
            RussianPreview::Uncertain(RussianUncertainty::ConflictingStress));
    }
    let conflicting = ParsedPlus { scalars: 0..8, exact: "ф+арала́", plus: 1 };
    assert_eq!(unlisted_with_plus(conflicting.exact, &conflicting, None).unwrap(),
        RussianPreview::Uncertain(RussianUncertainty::ConflictingStress));
    assert_eq!(unlisted_with_plus(conflicting.exact, &conflicting, Some(usize::MAX)), Err(PreviewError::InvalidStress));
    assert_eq!(unlisted("фёрала́", 0..7, "фёрала́", None).unwrap(),
        RussianPreview::Uncertain(RussianUncertainty::ConflictingStress));
    let source = "Да, ф+арала!";
    let receipt = ParsedPlus { scalars: 4..11, exact: "ф+арала", plus: 5 };
    let expected = unlisted("Да, фарала!", 4..10, "фарала", Some(0)).unwrap();
    assert!(matches!(expected, RussianPreview::Draft(_)));
    assert_eq!(unlisted_with_plus(source, &receipt, None).unwrap(), expected);
    assert_eq!(unlisted_with_plus(source, &receipt, Some(0)).unwrap(), expected);
    assert_eq!(unlisted_with_plus(source, &receipt, Some(1)).unwrap(),
        RussianPreview::Uncertain(RussianUncertainty::ConflictingStress));
    assert_eq!(unlisted_with_plus(source, &receipt, Some(2)).unwrap(),
        RussianPreview::Uncertain(RussianUncertainty::ConflictingStress));
    for index in [3, usize::MAX] {
        assert_eq!(unlisted_with_plus(source, &receipt, Some(index)), Err(PreviewError::InvalidStress));
    }
    assert!(unlisted(source, 4..11, receipt.exact, Some(0)).is_err());
    assert!(unlisted_with_plus(source, &ParsedPlus { plus: 1, ..receipt }, None).is_err());
}

fn all(text: &str) -> Vec<Piece<'_>> {
    suggest_with(text, 0..text.chars().count(), ProposalInputs::default()).unwrap()
}

#[test]
fn occurrences() {
    let text = "\u{1f600} мука, мука\r\nмуку! фарала";
    let choices = [
        ScalarStressChoice { scalars: 2..6, exact: "мука", vowel: 0, origin: Origin::Author },
        ScalarStressChoice { scalars: 8..12, exact: "мука", vowel: 1, origin: Origin::Context },
    ];
    let pieces = suggest_with(text, 1..text.chars().count(), ProposalInputs {
        choices: &choices, ..Default::default()
    }).unwrap();
    assert_eq!(pieces.iter().map(|p| p.exact).collect::<String>(), &text[4..]);
    for p in &pieces {
        assert_eq!(p.exact, &text[p.bytes.clone()]);
        assert_eq!(p.exact, text.chars().skip(p.scalars.start).take(p.scalars.len()).collect::<String>());
    }
    assert!(matches!(&pieces[1].outcome, Proposal(c) if c.ipa == "mˈukə" && c.origin == Origin::Author));
    assert!(matches!(&pieces[3].outcome, ContextOption(c) if c.ipa == "mʊkˈa"));
    assert!(matches!(&pieces[5].outcome, LexicalOption(v) if v.len() == 2 && v[0].ipa != v[1].ipa));
    assert_eq!(pieces[7].outcome, NeedsStress);
}

#[test]
fn normalization() {
    for (left, right) in [("Ёлка", "Е\u{308}лка"), ("чай", "чаи\u{306}")] {
        assert_eq!(all(left)[0].outcome, all(right)[0].outcome);
        assert_eq!(all(right)[0].exact, right);
    }
    assert!(matches!(all("мука́")[0].outcome, Proposal(Candidate { vowel: 1, origin: Origin::Acute, .. })));
    let choices = [ScalarStressChoice { scalars: 0..4, exact: "ёлка", vowel: 1, origin: Origin::Context }];
    let input = ProposalInputs { choices: &choices, ..Default::default() };
    assert_eq!(suggest_with("ёлка", 0..4, input).unwrap()[0].outcome, ConflictingReadings);
}

#[test]
fn receipts() {
    let word = "м+ука";
    assert_eq!(all(word)[0].outcome, ReadManually);
    let receipt = ParsedPlus { scalars: 0..5, exact: word, plus: 1 };
    let check = |p| suggest_with(word, 0..5, ProposalInputs {
        parsed_plus: &[p], ..Default::default()
    });
    assert!(matches!(check(receipt.clone()).unwrap()[0].outcome,
        Proposal(Candidate { vowel: 0, origin: Origin::ParsedPlus, .. })));
    assert_eq!(check(ParsedPlus { plus: usize::MAX, ..receipt.clone() }), Err(Error::InvalidPlus));
    assert_eq!(check(ParsedPlus { exact: "м+уку", ..receipt }), Err(Error::Stale));
    let false_vowel = ParsedPlus { scalars: 0..5, exact: "ча+и\u{306}", plus: 2 };
    assert_eq!(suggest_with(false_vowel.exact, 0..5, ProposalInputs {
        parsed_plus: &[false_vowel.clone()], ..Default::default()
    }), Err(Error::InvalidPlus));
}

#[test]
fn invalid_choices() {
    let choice = ScalarStressChoice { scalars: 0..4, exact: "мука", vowel: 0, origin: Origin::Author };
    let check = |choices| suggest_with("мука", 0..4, ProposalInputs { choices, ..Default::default() });
    let duplicate = [choice.clone(), choice.clone()];
    let overflow = [ScalarStressChoice { vowel: usize::MAX, ..choice }];
    assert_eq!(check(&duplicate), Err(Error::Overlap));
    assert_eq!(check(&overflow), Err(Error::InvalidChoice));
}

#[test]
fn protected() {
    let source = "мука мука мука";
    let span = ProtectedSpan { scalars: 5..14, exact: "мука мука" };
    let check = |r, spans| suggest_with(source, r, ProposalInputs {
        protected: spans, ..Default::default()
    });
    let spans = [span.clone(), span];
    assert_eq!(check(0..9, &spans[..1]), Err(Error::Overlap));
    assert_eq!(check(0..14, &spans), Err(Error::Overlap));
    assert_eq!(check(0..14, &spans[..1]).unwrap()[2].outcome, ProtectedAuthorReading);
    assert_eq!(suggest_with("[[мука]]", 2..6, Default::default()), Err(Error::Markup));
}

#[test]
fn boundaries() {
    for (text, split) in [("\r\n", 1), ("\u{1f469}\u{200d}\u{1f4bb}", 2), ("му́ка", 2)] {
        assert!(!is_grapheme_boundary(text, split));
        assert_eq!(suggest_with(text, 0..split, Default::default()), Err(Error::Range));
    }
    assert_eq!(suggest_with("мука", 1..4, Default::default()), Err(Error::SplitWord));
    assert_eq!(suggest_with("мука", 0..usize::MAX, Default::default()), Err(Error::Range));
    for text in ["а ".repeat(257), "а".repeat(49), " ".repeat(16385)] {
        assert_eq!(suggest_with(&text, 0..text.chars().count(), Default::default()), Err(Error::Limit));
    }
    assert_eq!(suggest_with(&" ".repeat(131073), 0..1, Default::default()), Err(Error::Limit));
}

#[test]
fn drafts() {
    let preview = |v| unlisted("фарала", 0..6, "фарала", v).unwrap();
    assert_eq!(preview(None), RussianPreview::Uncertain(RussianUncertainty::NeedsStress));
    assert!(matches!(preview(Some(0)), RussianPreview::Draft(d) if d.vowel_index == 0 && !d.ipa.contains('<')));
    assert!(unlisted("мука", 0..4, "мука", Some(0)).is_err());
    assert!(StressRu::from_verified_image(vec![1, 2, 3]).is_err());
}

#[test]
fn mandarin() {
    let wire = |prepared, start, end, literal, reading| mandarin_wire("你好", prepared, start, end, literal, reading);
    assert_eq!(wire("你好", 1, 2, "好", "hao3").as_deref(), Some("你<|phoneme_start|>hao3<|phoneme_end|>"));
    assert!(wire("你号", 1, 2, "好", "hao3").is_none());
    assert!(wire("你好", 0, 1, "好", "hao3").is_none());
    assert!(wire("你好", 0, 2, "你好", "hao3").is_none());
    for reading in ["hao6", "hao", "biong3", "<tag>3"] {
        assert!(wire("你好", 1, 2, "好", reading).is_none());
    }
}
