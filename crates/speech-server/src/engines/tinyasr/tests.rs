use super::{dictation::Parts, window::Turn};
use dub_asr::{Segment, Word};
use serde_json::json;

fn phrase(text: &str, start: f64, end: f64) -> Segment {
    Segment {
        text: text.into(),
        start,
        end,
        words: vec![Word {
            word: text.into(),
            start,
            end,
        }],
    }
}

#[test]
fn polling_revises_only_the_open_phrase_and_seals_without_an_extra_request() {
    let mut turn = Turn::default();
    let mut calls = 0;
    for frame in 1..=20 {
        let (text, _) = turn
            .live(&[0.0; 320], false, &|| false, |pcm| {
                calls += 1;
                if calls == 1 {
                    assert_eq!(pcm.len(), 3200);
                    Ok(vec![phrase("Это", 0.0, 0.1), phrase("дом", 0.1, 0.2)])
                } else {
                    assert_eq!(pcm.len(), 4800);
                    Ok(vec![phrase("домой.", 0.0, 0.3)])
                }
            })
            .unwrap();
        let expected = match frame {
            1..=9 => "",
            10..=19 => "Это дом",
            _ => "Это домой.",
        };
        assert_eq!(text, expected);
    }
    assert_eq!(calls, 2);
    let (text, words) = turn.live(&[], true, &|| false, |_| panic!()).unwrap();
    assert_eq!(text, "Это домой.");
    assert_eq!((words[1].start, words[1].end), (0.1, 0.4));
    assert!(turn
        .live(&[], true, &|| false, |_| panic!())
        .unwrap()
        .0
        .is_empty());
}

#[test]
fn long_turn_keeps_the_crossing_word_and_real_repetitions() {
    let mut turn = Turn::default();
    let mut calls = 0;
    let (text, words) = turn
        .live(&vec![0.0; 53 * 16000], true, &|| false, |pcm| {
            calls += 1;
            assert!(pcm.len() <= 320000);
            let seconds = pcm.len() / 16000;
            let mut segment = phrase("да", 0.0, seconds as f64);
            segment.words = (0..seconds)
                .step_by(3)
                .map(|i| Word {
                    word: "да".into(),
                    start: i as f64,
                    end: (i + 3).min(seconds) as f64,
                })
                .collect();
            Ok(vec![segment])
        })
        .unwrap();
    assert_eq!(calls, 3);
    assert_eq!(text, ["да"; 18].join(" "));
    assert_eq!(words.len(), 18);
    for (i, word) in words.iter().enumerate() {
        assert_eq!(word.start, (3 * i) as f64);
        assert_eq!(word.end, (3 * i + 3).min(53) as f64);
    }
}

#[test]
fn an_unfinished_word_at_the_span_edge_keeps_its_audio() {
    let mut turn = Turn::default();
    let mut audio = vec![0.0; 320000];
    audio[15 * 16000] = 0.75;
    turn.live(&audio, false, &|| false, |_| {
        let mut segment = phrase("один два", 0.0, 20.0);
        segment.words = phrase("один", 0.0, 15.0).words;
        segment.words.extend(phrase("два", 15.0, 20.0).words);
        Ok(vec![segment])
    })
    .unwrap();
    let (text, words) = turn
        .live(&[0.0; 1600], true, &|| false, |pcm| {
            assert_eq!(pcm[0], 0.75);
            assert_eq!(pcm.len(), 81600);
            Ok(vec![phrase("двадцать", 0.0, 5.1)])
        })
        .unwrap();
    assert_eq!(text, "один двадцать");
    assert_eq!((words[1].start, words[1].end), (15.0, 20.1));
}

#[test]
fn segment_only_span_revises_a_fragment_without_losing_the_prefix() {
    let mut turn = Turn::default();
    let mut audio = vec![0.0; 320000];
    audio[256000] = 0.5;
    let (draft, _) = turn
        .live(&audio, false, &|| false, |_| {
            let mut segment = phrase("один да да два", 0.0, 20.0);
            segment.words.clear();
            Ok(vec![segment])
        })
        .unwrap();
    assert_eq!(draft, "один да да два");
    let (text, words) = turn
        .live(&[0.0; 3200], true, &|| false, |pcm| {
            assert_eq!(pcm.len(), 67200);
            assert_eq!(pcm[0], 0.5);
            let mut segment = phrase("да двадцать!", 0.0, 4.2);
            segment.words.clear();
            Ok(vec![segment])
        })
        .unwrap();
    assert_eq!(text, "один да да двадцать!");
    assert_eq!((words[0].start, words[0].end), (0.0, 16.0));
    assert_eq!((words[1].start, words[1].end), (16.0, 20.2));
}

#[test]
fn overlap_is_limited_to_shared_audio_and_ignores_case_and_punctuation() {
    for (old, shared, new, expected) in [
        ("one yes yes", "yes", "yes", "one yes yes yes"),
        (
            "we saw New, York",
            "new York",
            "today",
            "we saw new York today",
        ),
    ] {
        let mut turn = Turn::default();
        turn.live(&vec![0.0; 320000], false, &|| false, |_| {
            let mut segment = phrase(old, 0.0, 20.0);
            segment.words.clear();
            Ok(vec![segment])
        })
        .unwrap();
        let (text, words) = turn
            .live(&[0.0; 16000], true, &|| false, |_| {
                Ok(vec![phrase(shared, 0.0, 4.0), phrase(new, 4.0, 5.0)])
            })
            .unwrap();
        assert_eq!(text, expected);
        assert_eq!(words.last().unwrap().start, 20.0);
    }
}

#[test]
fn empty_revision_keeps_only_the_reconciled_prefix() {
    let mut turn = Turn::default();
    let mut parts = Parts::default();
    let events = turn
        .dictate(&vec![0.0; 320000], false, &|| false, |_| {
            let mut segment = phrase("one two thr", 0.0, 20.0);
            segment.words.clear();
            Ok(vec![segment])
        })
        .unwrap();
    parts.apply(events, 320000).unwrap();
    let events = turn
        .dictate(&[0.0; 3200], false, &|| false, |_| {
            Ok(vec![phrase("two three", 0.0, 4.2)])
        })
        .unwrap();
    parts.apply(events, 323200).unwrap();
    assert_eq!(parts.committed, "one");
    assert_eq!(parts.open, " two three");
    let events = turn
        .dictate(&[0.0; 3200], false, &|| false, |_| Ok(vec![]))
        .unwrap();
    parts.apply(events, 326400).unwrap();
    assert!(parts.open.is_empty());
    let events = turn.dictate(&[], true, &|| false, |_| panic!()).unwrap();
    parts.apply(events, 326400).unwrap();
    assert_eq!(parts.committed, "one");
}

#[test]
fn continuous_overlap_does_not_commit_replayed_audio() {
    let mut turn = Turn::default();
    let mut parts = Parts::default();
    let events = turn
        .dictate(&vec![0.0; 320000], false, &|| false, |_| {
            Ok(vec![
                phrase("one", 0.0, 10.0),
                phrase("two", 9.0, 15.9),
                phrase("three", 15.5, 18.0),
                phrase("four", 17.9, 20.0),
            ])
        })
        .unwrap();
    parts.apply(events, 320000).unwrap();
    assert_eq!(parts.committed, "one");
    let events = turn
        .dictate(&[0.0; 3200], true, &|| false, |pcm| {
            assert_eq!(pcm.len(), 75200);
            Ok(vec![
                phrase("two", 0.0, 0.4),
                phrase("three", 0.1, 2.5),
                phrase("four!", 2.4, 4.7),
            ])
        })
        .unwrap();
    parts.apply(events, 323200).unwrap();
    assert_eq!(parts.committed, "one two three four!");
}

#[test]
fn written_words_can_span_decoder_tokens_and_punctuation() {
    for (expected, tokens) in [
        ("Hello, world!", vec!["Hello", ",", "world"]),
        ("It's well-known", vec!["It", "'s", "well", "known"]),
    ] {
        let decode = |_: &[f32]| {
            let mut segment = phrase(expected, 0.0, 1.0);
            segment.words = tokens
                .iter()
                .enumerate()
                .map(|(i, token)| Word {
                    word: token.to_string(),
                    start: i as f64 / 4.0,
                    end: (i + 1) as f64 / 4.0,
                })
                .collect();
            Ok(vec![segment])
        };
        let mut turn = Turn::default();
        let audio = vec![0.0; 16000];
        let (text, words) = turn.live(&audio, true, &|| false, decode).unwrap();
        assert_eq!(text, expected);
        assert_eq!(words.len(), 2);
        let mut parts = Parts::default();
        let events = turn.dictate(&audio, true, &|| false, decode).unwrap();
        parts.apply(events, 16000).unwrap();
        assert_eq!(parts.committed, expected);
    }
}

#[test]
fn opening_mark_can_wait_for_the_next_revision() {
    let mut turn = Turn::default();
    let (draft, _) = turn
        .live(&[0.0; 3200], false, &|| false, |_| {
            let mut segment = phrase("He said", 0.0, 0.2);
            segment.words.extend(phrase("«", 0.2, 0.2).words);
            Ok(vec![segment])
        })
        .unwrap();
    assert_eq!(draft, "He said «");
    let (text, words) = turn
        .live(&[0.0; 3200], true, &|| false, |pcm| {
            assert_eq!(pcm.len(), 6400);
            Ok(vec![phrase("He said", 0.0, 0.2), phrase("«Hi!»", 0.2, 0.4)])
        })
        .unwrap();
    assert_eq!(text, "He said «Hi!»");
    assert_eq!(words.len(), 2);
}

#[test]
fn unresolved_rollover_stays_revisable_even_just_before_twenty_seconds() {
    for samples in [317440, 320000] {
        for shortened in [false, true] {
            let mut turn = Turn::default();
            let mut parts = Parts::default();
            let events = turn
                .dictate(&vec![0.0; samples], false, &|| false, |_| {
                    let end = if samples == 320000 { 20.0 } else { 19.8 };
                    let mut segment = phrase("one two thr", 0.0, end);
                    segment.words.clear();
                    Ok(vec![segment])
                })
                .unwrap();
            parts.apply(events, samples as u64).unwrap();
            assert!(parts.committed.is_empty());
            let events = turn
                .dictate(&[0.0; 3200], false, &|| false, |_| {
                    if shortened {
                        Ok(vec![phrase("two", 0.0, 2.0)])
                    } else {
                        Ok(vec![])
                    }
                })
                .unwrap();
            parts.apply(events, samples as u64 + 3200).unwrap();
            assert!(parts.committed.is_empty());
            let events = turn
                .dictate(&[0.0; 3200], true, &|| false, |pcm| {
                    assert_eq!(pcm.len(), samples - 256000 + 6400);
                    Ok(vec![phrase("two three", 0.0, 4.2)])
                })
                .unwrap();
            parts.apply(events, samples as u64 + 6400).unwrap();
            assert_eq!(parts.committed, "one two three");
        }
    }
}

#[test]
fn matched_crossing_word_keeps_its_onset_across_revisions() {
    let mut turn = Turn::default();
    turn.live(&vec![0.0; 320000], false, &|| false, |_| {
        Ok(vec![
            phrase("one", 0.0, 10.0),
            phrase("two", 9.0, 15.9),
            phrase("three", 15.5, 18.0),
            phrase("four", 17.9, 20.0),
        ])
    })
    .unwrap();
    let decode = |_: &[f32]| {
        Ok(vec![
            phrase("two", 0.0, 0.4),
            phrase("three", 0.1, 2.5),
            phrase("four!", 2.4, 4.7),
        ])
    };
    turn.live(&[0.0; 3200], false, &|| false, decode).unwrap();
    let (text, words) = turn.live(&[0.0; 3200], true, &|| false, decode).unwrap();
    assert_eq!(text, "one two three four!");
    assert_eq!((words[1].start, words[1].end), (9.0, 15.9));
}

#[test]
fn incomplete_word_times_keep_untimed_text_between_and_after_anchors() {
    let decode = |_: &[f32]| {
        let mut segment = phrase("one two three four!", 0.0, 1.0);
        segment.words = phrase("one", 0.0, 0.25).words;
        segment.words.extend(phrase("three", 0.5, 0.75).words);
        Ok(vec![segment])
    };
    let mut turn = Turn::default();
    let audio = vec![0.0; 16000];
    let (text, words) = turn.live(&audio, true, &|| false, decode).unwrap();
    assert_eq!(text, "one two three four!");
    assert_eq!(words.len(), 4);
    assert_eq!((words[2].start, words[2].end), (0.5, 0.75));
    assert_eq!((words[3].start, words[3].end), (0.75, 1.0));
    let mut parts = Parts::default();
    let events = turn.dictate(&audio, true, &|| false, decode).unwrap();
    parts.apply(events, 16000).unwrap();
    assert_eq!(parts.committed, text);
}

#[test]
fn opening_marks_survive_alignment_and_are_replaced_once_at_the_seam() {
    let mut turn = Turn::default();
    let (text, _) = turn
        .live(&[0.0; 6400], true, &|| false, |_| {
            let mut intro = phrase("He said", 0.0, 0.2);
            intro.words.extend(phrase("«", 0.2, 0.2).words);
            let mut quote = phrase("Hi", 0.2, 0.4);
            quote.text = "Hi!»".into();
            Ok(vec![intro, quote])
        })
        .unwrap();
    assert_eq!(text, "He said «Hi!»");
    turn.live(&vec![0.0; 320000], false, &|| false, |_| {
        let mut segment = phrase("we saw «New York»", 0.0, 20.0);
        segment.words.clear();
        Ok(vec![segment])
    })
    .unwrap();
    let (text, _) = turn
        .live(&[0.0; 3200], true, &|| false, |_| {
            Ok(vec![phrase("«New York» today", 0.0, 4.2)])
        })
        .unwrap();
    assert_eq!(text, "we saw «New York» today");
}

#[test]
fn overlap_replaces_corrections_and_never_restores_a_discarded_suffix() {
    for (old, revision, expected) in [
        ("one two for", "two four", "one two four"),
        ("one two thr", "two", "one two"),
        (
            r#"He said "hi" today"#,
            "today again",
            r#"He said "hi" today again"#,
        ),
        (
            "we saw «New York»",
            "«new York» today",
            "we saw «new York» today",
        ),
    ] {
        let mut turn = Turn::default();
        turn.live(&vec![0.0; 320000], false, &|| false, |_| {
            let mut segment = phrase(old, 0.0, 20.0);
            segment.words.clear();
            Ok(vec![segment])
        })
        .unwrap();
        let (text, _) = turn
            .live(&[0.0; 3200], false, &|| false, |_| {
                Ok(vec![phrase(revision, 0.0, 4.2)])
            })
            .unwrap();
        assert_eq!(text, expected);
        if revision == "two" {
            let (empty, _) = turn
                .live(&[0.0; 3200], false, &|| false, |_| Ok(vec![]))
                .unwrap();
            assert_eq!(empty, "one");
        }
        let (text, _) = turn.live(&[], true, &|| false, |_| panic!()).unwrap();
        assert_eq!(text, if revision == "two" { "one" } else { expected });
    }
}

#[test]
fn measured_crossing_word_keeps_both_endpoints_when_not_replayed() {
    let mut turn = Turn::default();
    turn.live(&vec![0.0; 320000], false, &|| false, |_| {
        Ok(vec![
            phrase("one", 0.0, 10.0),
            phrase("two", 9.0, 15.9),
            phrase("three", 15.5, 18.0),
            phrase("four", 17.9, 20.0),
        ])
    })
    .unwrap();
    let (text, words) = turn
        .live(&[0.0; 3200], true, &|| false, |_| {
            Ok(vec![phrase("three", 0.0, 2.5), phrase("four!", 2.4, 4.7)])
        })
        .unwrap();
    assert_eq!(text, "one two three four!");
    assert_eq!((words[1].start, words[1].end), (9.0, 15.9));
}

#[test]
fn untimed_tail_respects_the_next_measured_start_in_both_consumers() {
    for onset in [0.75, 1.0] {
        let decode = |_: &[f32]| {
            let mut segment = phrase("one two", 0.0, 1.0);
            segment.words = phrase("one", 0.0, 0.8).words;
            Ok(vec![segment, phrase("three", onset, 1.5)])
        };
        let audio = vec![0.0; 24000];
        let mut turn = Turn::default();
        let (text, words) = turn.live(&audio, true, &|| false, decode).unwrap();
        assert_eq!(text, "one two three");
        assert_eq!(words.last().unwrap().start, onset);
        assert!(words.windows(2).all(|w| w[0].start <= w[1].start));
        assert!(words.iter().all(|word| word.start < word.end));
        let mut parts = Parts::default();
        let events = turn.dictate(&audio, false, &|| false, decode).unwrap();
        parts.apply(events, 24000).unwrap();
        assert_eq!(format!("{}{}", parts.committed, parts.open), text);
        let events = turn.dictate(&[], true, &|| false, |_| panic!()).unwrap();
        parts.apply(events, 24000).unwrap();
        assert_eq!(parts.committed, text);
    }
}

#[test]
fn punctuation_only_tokens_and_written_spacing_do_not_erase_lexical_text() {
    for preceding in [false, true] {
        let decode = |_: &[f32]| {
            let mut segments = Vec::new();
            if preceding {
                segments.push(phrase("First.", 0.0, 0.25));
            }
            let mut hello = phrase("Hello!", 0.25, 0.5);
            hello.words = phrase("!", 0.5, 0.5).words;
            let mut french = phrase("un deux !", 0.5, 1.0);
            french.words = phrase("un", 0.5, 0.75).words;
            segments.extend([hello, french]);
            Ok(segments)
        };
        let audio = vec![0.0; 16000];
        let mut turn = Turn::default();
        let (text, words) = turn.live(&audio, true, &|| false, decode).unwrap();
        let prefix = if preceding { "First. " } else { "" };
        assert_eq!(text, format!("{prefix}Hello! un deux !"));
        let hello = &words[usize::from(preceding)];
        assert_eq!((hello.start, hello.end), (0.25, 0.5));
        let mut parts = Parts::default();
        let events = turn.dictate(&audio, true, &|| false, decode).unwrap();
        parts.apply(events, 16000).unwrap();
        assert_eq!(parts.committed, text);
    }
}

#[test]
fn repeats_use_the_measured_occurrence_and_leave_the_other_in_its_gap() {
    for (start, end) in [(0.0, 0.5), (0.5, 0.7)] {
        let mut turn = Turn::default();
        let (text, words) = turn
            .live(&[0.0; 16000], true, &|| false, |_| {
                let mut segment = phrase("go go home", 0.0, 1.0);
                segment.words = phrase("go", start, end).words;
                segment.words.extend(phrase("home", 0.7, 1.0).words);
                Ok(vec![segment])
            })
            .unwrap();
        assert_eq!(text, "go go home");
        assert_eq!(words.len(), 3);
        assert_eq!((words[0].start, words[0].end), (0.0, 0.5));
        assert_eq!((words[1].start, words[1].end), (0.5, 0.7));
        assert_eq!((words[2].start, words[2].end), (0.7, 1.0));
    }
}

#[test]
fn ascii_quotes_stay_in_their_own_segment() {
    let mut turn = Turn::default();
    let (text, words) = turn
        .live(&[0.0; 16000], true, &|| false, |_| {
            let mut quote = phrase(r#""Hi!""#, 0.5, 1.0);
            quote.words = phrase("\"", 0.5, 0.5).words;
            quote.words.extend(phrase("Hi", 0.5, 1.0).words);
            quote.words.extend(phrase("\"", 1.0, 1.0).words);
            Ok(vec![phrase("He said", 0.0, 0.5), quote])
        })
        .unwrap();
    assert_eq!(text, r#"He said "Hi!""#);
    assert_eq!(words[0].word, "He said");
}

#[test]
fn sample_aligned_final_never_exceeds_the_live_request() {
    let mut turn = Turn::default();
    turn.live(&[0.0; 6400], false, &|| false, |_| {
        Ok(vec![phrase("a", 0.0, 0.2), phrase("b", 0.2, 0.4)])
    })
    .unwrap();
    let (_, words) = turn
        .live(&[0.0; 3200], true, &|| false, |pcm| {
            assert_eq!(pcm.len(), 6400);
            Ok(vec![phrase("b.", 0.0, 0.4)])
        })
        .unwrap();
    assert_eq!((words[1].start, words[1].end), (0.2, 0.6));
}

#[test]
fn punctuation_survives_in_live_and_dictation_with_overlapping_intervals() {
    let decode = |_: &[f32]| {
        let mut segment = phrase("Hello, world!", 1.32, 1.76);
        segment.words = phrase("Hello", 1.32, 1.64).words;
        segment.words.extend(phrase("world", 1.60, 1.76).words);
        Ok(vec![segment])
    };
    let mut turn = Turn::default();
    let audio = vec![0.0; 32000];
    let (text, words) = turn.live(&audio, true, &|| false, decode).unwrap();
    assert_eq!(text, "Hello, world!");
    assert_eq!(words[0].word, "Hello,");
    assert_eq!(words[1].word, "world!");
    assert_eq!((words[0].end, words[1].start), (1.64, 1.60));
    let mut parts = Parts::default();
    let events = turn.dictate(&audio, false, &|| false, decode).unwrap();
    parts.apply(events, 32000).unwrap();
    assert_eq!(parts.open, text);
    let events = turn.dictate(&[], true, &|| false, |_| panic!()).unwrap();
    parts.apply(events, 32000).unwrap();
    assert_eq!(parts.committed, text);
}

#[test]
fn instantaneous_punctuation_attaches_but_an_empty_lexical_interval_fails() {
    let mut turn = Turn::default();
    let (text, words) = turn
        .live(&[0.0; 3200], true, &|| false, |_| {
            let mut segment = phrase("«Да!»", 0.0, 0.2);
            segment.words = phrase("«", 0.0, 0.0).words;
            segment.words.extend(phrase("Да", 0.0, 0.2).words);
            segment.words.extend(phrase("!»", 0.2, 0.2).words);
            Ok(vec![segment])
        })
        .unwrap();
    assert_eq!(text, "«Да!»");
    assert_eq!(words.len(), 1);
    assert_eq!((words[0].start, words[0].end), (0.0, 0.2));
    let invalid = turn.live(&[0.0; 3200], true, &|| false, |_| {
        Ok(vec![phrase("нет", 0.1, 0.1)])
    });
    assert_eq!(invalid.unwrap_err(), "invalid_segment");
}

#[test]
fn overlap_at_rollover_keeps_the_entire_group_open() {
    let mut turn = Turn::default();
    turn.live(&vec![0.0; 320000], false, &|| false, |_| {
        Ok(vec![
            phrase("first", 0.0, 14.0),
            phrase("second", 15.0, 16.5),
            phrase("third", 16.4, 20.0),
        ])
    })
    .unwrap();
    let (text, words) = turn
        .live(&[0.0; 3200], true, &|| false, |pcm| {
            assert_eq!(pcm.len(), 83200);
            Ok(vec![phrase("second", 0.0, 1.5), phrase("third!", 1.4, 5.2)])
        })
        .unwrap();
    assert_eq!(text, "first second third!");
    assert_eq!((words[1].start, words[2].start), (15.0, 16.4));
}

#[test]
fn silence_rolls_and_short_final_input_is_decoded() {
    let mut turn = Turn::default();
    let mut calls = 0;
    let (_, words) = turn
        .live(&vec![0.0; 320001], true, &|| false, |pcm| {
            calls += 1;
            if calls == 1 {
                return Ok(Vec::new());
            }
            assert_eq!(pcm.len(), 64001);
            let mut segment = phrase("конец", 3.5, 4.0);
            segment.words.clear();
            Ok(vec![segment])
        })
        .unwrap();
    assert_eq!(calls, 2);
    assert_eq!((words[0].start, words[0].end), (19.5, 20.0));
}

#[test]
fn partial_can_disappear_and_final_commit_does_not_repeat_the_prefix() {
    let mut parts = Parts::default();
    let mut turn = Turn::default();
    for step in 1..=3 {
        let events = turn
            .dictate(&[0.0; 3200], false, &|| false, |_| {
                Ok(match step {
                    1 => vec![phrase("Да,", 0.0, 0.1), phrase("он", 0.1, 0.2)],
                    2 => vec![],
                    _ => vec![phrase("да!", 0.2, 0.5)],
                })
            })
            .unwrap();
        parts.apply(events, step * 3200).unwrap();
        assert_eq!(parts.committed, "Да,");
        assert_eq!(parts.open, [" он", "", " да!"][step as usize - 1]);
    }
    let events = turn.dictate(&[], true, &|| false, |_| panic!()).unwrap();
    parts.apply(events, 9600).unwrap();
    assert_eq!(parts.committed, "Да, да!");
    assert!(parts.open.is_empty() && parts.tail.is_empty());
}

#[test]
fn parts_preserve_script_spacing_joins_and_timed_overlap() {
    let mut parts = Parts::default();
    let a = json!({"text":"你","start":0,"end":0.1});
    let b = json!({"text":"好","start":0.1,"end":0.2});
    let c = json!({"text":"！","start":0.2,"end":0.3,"join":true});
    parts
        .apply(
            vec![
                json!({"type":"commit","words":[a]}),
                json!({"type":"partial","open":[b],"tail":[c]}),
            ],
            16000,
        )
        .unwrap();
    assert_eq!(parts.open, "好");
    assert_eq!(parts.tail, "！");
    parts
        .apply(vec![json!({"type":"commit","words":[a,b,c]})], 16000)
        .unwrap();
    assert_eq!(parts.committed, "你好！");
    parts
        .apply(vec![json!({"type":"replace","words":[b]})], 16000)
        .unwrap();
    assert_eq!(parts.committed, "好");
    assert!(parts.apply(vec![json!({"type":"partial"})], 1).is_err());
    assert!(parts
        .apply(vec![json!({"type":"commit","words":[a]})], 1)
        .is_err());
}

#[test]
fn failures_and_cancellation_cannot_seal_stale_text() {
    let mut turn = Turn::default();
    for reason in ["cancelled", "server_error", "invalid_segment"] {
        turn.live(&[0.0; 3200], false, &|| false, |_| {
            Ok(vec![phrase("draft", 0.0, 0.2)])
        })
        .unwrap();
        let cancelled = std::cell::Cell::new(false);
        let result = turn.live(&[0.0], true, &|| cancelled.get(), |_| {
            cancelled.set(reason == "cancelled");
            if reason == "server_error" {
                return Err(reason.into());
            }
            Ok(vec![phrase("bad", 1.0, 0.0)])
        });
        assert_eq!(result.unwrap_err(), reason);
        assert!(turn
            .live(&[], true, &|| false, |_| panic!())
            .unwrap()
            .0
            .is_empty());
    }
}
