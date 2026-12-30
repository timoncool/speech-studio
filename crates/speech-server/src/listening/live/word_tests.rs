use super::*;
use acpp_server::{Transcript, TranscriptWord};

fn transcript(text: &str, ranges: &[(&str, f64, f64)]) -> Transcript {
    Transcript {
        text: text.into(),
        words: ranges.iter().map(|&(word, start, end)| TranscriptWord {
            text: word.into(), start, end, confidence: 0.9,
        }).collect(),
        ..Default::default()
    }
}

#[test]
fn final_words_use_each_request_origin_once_and_respect_the_cut() {
    let _slot = TEST_SLOT.lock().unwrap();
    conversation_for_test(std::time::Instant::now(), &[(0.0, 0.0, "typed", true, true)]);
    let stop = with(|l| l.stop.clone()).unwrap();
    let first = transcript("да cross yes", &[
        ("да", 0.125, 0.5), ("cross", 0.45, 0.625), ("yes", 0.7500625, 1.0000625),
    ]);
    let (line, words) = server_phrase(first, 2.0, 4000, 12_000, 20_001).unwrap();
    assert_eq!(line, (2.25, 2.75, "да".into()));
    assert!(publish_line(&stop, line, words, Some(true)));
    let second = transcript("yes", &[("yes", 0.0, 0.25)]);
    let (line, words) = server_phrase(second, 2.75, 4001, 8001, 8001).unwrap();
    assert!(publish_line(&stop, line, words, Some(false)));
    let (line, words) = server_phrase(transcript("text", &[]), 4.0, 0, 8000, 8000).unwrap();
    assert!(publish_line(&stop, line, words, None));
    let state = state_with_words();
    end_for_test();
    let lines = &state["lines"];
    assert_eq!(lines[0]["words_source"], "typed");
    assert_eq!(lines[1]["words_source"], "asr");
    assert_eq!(lines[1]["text"], "да");
    assert_eq!(lines[1]["end"], 2.75);
    assert_eq!(lines[2]["text"], "yes");
    assert_eq!(lines[1]["words"], json!([{"text":"да","start":2.375,"end":2.75}]));
    assert_eq!(lines[2]["owner"], false);
    assert_eq!(lines[2]["words_source"], "asr");
    assert_eq!(lines[2]["words"], json!([{"text":"yes","start":3.0000625,"end":3.2500625}]));
    assert_eq!(lines[2]["words"][0]["end"], lines[2]["end"]);
    assert_eq!(lines[3]["words_source"], "none");
    assert!(lines[3]["words"].is_null());
}

#[test]
fn cancelled_and_replaced_requests_cannot_publish_final_words() {
    let _slot = TEST_SLOT.lock().unwrap();
    conversation_for_test(std::time::Instant::now(), &[]);
    let stop = with(|l| l.stop.clone()).unwrap();
    let (line, words) = server_phrase(transcript("late", &[("late", 0.0, 0.5)]), 0.0, 0, 8000, 8000).unwrap();
    let other = Arc::new(LiveStop::default());
    assert!(!publish_line(&other, line.clone(), words.clone(), None));
    stop.stopped.store(true, Ordering::Release);
    assert!(!publish_line(&stop, line, words, None));
    let state = state_with_words();
    end_for_test();
    assert_eq!(state["lines"], json!([]));
}

#[test]
fn giga_multilingual_keeps_overlapping_word_intervals() {
    let result = transcript("Вот как!", &[("Вот", 1.32, 1.64), ("как", 1.60, 1.76)]);
    let (line, words) = server_phrase(result, 0.0, 0, 28_160, 32_000).unwrap();
    assert_eq!(line, (0.0, 1.76, "Вот как!".into()));
    assert_eq!(words, vec![("Вот".to_string(), 1.32, 1.64), ("как".to_string(), 1.60, 1.76)]);
}

#[test]
fn cut_before_all_final_words_leaves_no_text_to_publish() {
    let result = transcript("хвост", &[("хвост", 0.5, 0.75)]);
    let (line, words) = server_phrase(result, 0.0, 0, 8000, 16_000).unwrap();
    assert_eq!(line, (0.0, 0.5, String::new()));
    assert!(words.is_empty());
}

#[test]
fn invalid_final_ranges_fail_without_clamping_or_inventing_times() {
    for (start, end) in [(0.0, 0.0), (-0.1, 0.2), (0.4, 0.3), (0.0, 1.0000625),
        (f64::NAN, 0.1), (0.0, f64::INFINITY)] {
        let result = transcript("word", &[("word", start, end)]);
        assert_eq!(server_phrase(result, 0.0, 0, 16_000, 16_000).unwrap_err(), "invalid_timestamps");
    }
    let reversed = transcript("a b", &[("a", 0.4, 0.5), ("b", 0.3, 0.6)]);
    assert!(server_phrase(reversed, 0.0, 0, 16_000, 16_000).is_err());
    for (start, cut, sent) in [(2, 1, 3), (1, 1, 1), (0, 3, 2)] {
        assert!(server_phrase(Transcript::default(), 0.0, start, cut, sent).is_err());
    }
}
