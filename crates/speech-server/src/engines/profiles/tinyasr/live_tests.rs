use super::*;
use crate::engines::profiles::{self, LiveProfile};
use slots::Session;
use std::sync::atomic::{AtomicUsize, Ordering};

#[test]
fn unavailable_live_does_not_claim_the_file_route() {
    let mut rows = [crate::components::capabilities::tinyasr_candidate(), tinyasr::live_candidate()];
    let unavailable = pack::file_reason();
    profiles::describe(&mut rows);
    assert_ne!(rows[0]["route_id"], rows[1]["route_id"]);
    assert_eq!(slots::listening(&rows[0]).unwrap().0, "tinyasr");
    assert!(slots::listening(&rows[1]).is_none());
    assert!(rows[1]["live_stage"].is_null());
    assert_eq!(rows[1]["reason"], unavailable);
    assert_eq!(verify_live(&rows[1]), Err("backend_conflict"));
    let profile = LiveProfile::default();
    assert!(matches!(profile.handler(&rows, rows[1]["route_id"].as_str().unwrap(), "asr"),
        Err(reason) if reason == unavailable));
    assert!(matches!(profile.handler(&rows, rows[0]["route_id"].as_str().unwrap(), "asr"),
        Err(reason) if reason == "unsupported_mode"));
    let selected = LiveProfile {
        asr: Some(rows[1]["route_id"].as_str().unwrap().into()),
        ..Default::default()
    };
    let root = std::path::Path::new(".");
    for (language, reason) in [("auto", "unsupported_language"), ("de", "unsupported_language"),
        ("uk", unavailable)] {
        let result = crate::listening::process::validate_profile(root, root, language, &selected, &rows);
        assert_eq!(result.err().as_deref(), Some(reason));
    }
}

fn timed(first: usize, words: &[&str]) -> Vec<dub_asr::Word> {
    words.iter().enumerate().map(|(i, text)| dub_asr::Word {
        word: text.to_string(), start: (i + first) as f64, end: (i + first + 1) as f64,
    }).collect()
}

#[test]
fn overlapping_commits_do_not_duplicate_words_or_erase_genuine_repetitions() {
    let mut buffer = Hypothesis::default();
    let commit = |first, words: &[&str]| LiveEvent::Commit(timed(first, words));
    buffer.apply(vec![commit(0, &["да", "да"]), commit(1, &["да", "нет"])], false).unwrap();
    assert_eq!(buffer.text(false), "да да нет");
    assert_eq!(buffer.apply(vec![commit(1, &["нет"])], false), Err("invalid_commit"));
    let mut invalid = timed(4, &["нет"]);
    invalid[0].end = 3.0;
    assert_eq!(buffer.apply(vec![LiveEvent::Commit(invalid)], false), Err("invalid_commit"));
    assert_eq!(buffer.text(true), "да да нет");
}

#[derive(Default)]
struct Calls {
    opened: AtomicUsize,
    finished: AtomicUsize,
    freed: AtomicUsize,
}

struct Input(Arc<Calls>);

impl Drop for Input {
    fn drop(&mut self) { self.0.freed.fetch_add(1, Ordering::SeqCst); }
}

impl Stream for Input {
    fn push(&mut self, pcm: &[f32]) -> Result<Vec<Value>, String> {
        if pcm[0] < 0.0 {
            return serde_json::from_str("[").map_err(|e| e.to_string());
        }
        Ok(vec![Value::from(pcm.len())])
    }

    fn finish(self) -> Result<Vec<Value>, String> {
        self.0.finished.fetch_add(1, Ordering::SeqCst);
        Ok(vec![Value::from(0)])
    }
}

fn fixture(calls: Arc<Calls>, markup: bool) -> Streaming {
    let decoder = LiveDecoder {
        markup,
        decode: |values, turn| {
            use LiveEvent::*;
            if values[0] == 0 && turn.is_empty() { return Ok(Vec::new()); }
            Ok(match values[0].as_u64().unwrap() {
                1 => vec![Partial { open: "one".into(), tail: "to".into() }],
                2 => vec![Partial { open: "one".into(), tail: "two".into() }],
                3 => vec![Commit(timed(0, &["one", "to"]))],
                4 => vec![Replace(timed(0, &["one", "two"]))],
                0 => vec![Commit(timed(0, &["three"]))],
                _ => vec![Eou],
            })
        },
    };
    Streaming::start(move |receiver| serve(receiver, decoder, |_| {
        calls.opened.fetch_add(1, Ordering::SeqCst);
        Ok(Input(calls))
    })).unwrap()
}

fn audio(lang: &str, n: usize) -> LiveFrame {
    LiveFrame::Recognize { lang: lang.into(), pcm16k: vec![0.0; n] }
}

fn text(session: &mut Streaming, frame: LiveFrame) -> Check<String> {
    match session.process(frame, &|| false)? {
        LiveResult::Text(text, spans) if spans.iter().all(|(a,z)| a < z) => Ok(text),
        LiveResult::TimedText(text, words) if words.iter().all(|w| w.start < w.end) => Ok(text),
        _ => panic!("unexpected result"),
    }
}

#[test]
fn turns_share_one_session_and_restart_has_no_stale_text() {
    let calls = Arc::new(Calls::default());
    for (i, lang) in ["ru", "uk", "en", "ru"].into_iter().enumerate() {
        let mut session = fixture(calls.clone(), true);
        for (n, expected) in [(1, "one to"), (2, "one two"), (16000, "one two"),
            (3, "one to"), (3, "one to"), (4, "one two"), (0, "one two"), (0, "")] {
            assert_eq!(text(&mut session, audio(lang, n)).unwrap(), expected);
        }
        assert_eq!(calls.finished.load(Ordering::SeqCst), i);
        assert_eq!(text(&mut session, audio(lang, 5)).unwrap(), "");
        assert_eq!(text(&mut session, LiveFrame::Flush).unwrap(), "three");
        assert_eq!(text(&mut session, LiveFrame::Flush), Err("session_closed"));
        assert_eq!(text(&mut session, audio(lang, 1)), Err("session_closed"));
        assert_eq!(calls.opened.load(Ordering::SeqCst), i + 1);
        assert_eq!(calls.finished.load(Ordering::SeqCst), i + 1);
        assert_eq!(calls.freed.load(Ordering::SeqCst), i + 1);
    }
}

#[test]
fn no_action_on_pause_partial_or_unsupported_correction() {
    let mut session = fixture(Arc::default(), false);
    assert_eq!(text(&mut session, audio("en", 1)).unwrap(), "one to");
    assert_eq!(text(&mut session, audio("en", 8000)).unwrap(), "one to");
    assert_eq!(text(&mut session, audio("en", 0)).unwrap(), "");
    assert_eq!(text(&mut session, audio("en", 4)), Err("unsupported_markup"));
    let mut session = fixture(Arc::default(), true);
    text(&mut session, audio("en", 3)).unwrap();
    text(&mut session, audio("en", 0)).unwrap();
    assert_eq!(text(&mut session, audio("en", 4)), Err("invalid_replacement"));
}

#[test]
fn language_is_fixed_and_invalid_audio_or_events_abort() {
    let calls = Arc::new(Calls::default());
    for lang in ["auto", "", "ru,en", "de", "ru uk"] {
        assert_eq!(text(&mut fixture(calls.clone(), false), audio(lang, 1)), Err("unsupported_language"));
    }
    assert_eq!(calls.opened.load(Ordering::SeqCst), 0);
    for (frame, reason) in [
        (audio("uk", 1), "language_changed"),
        (audio("en", 16001), "invalid_frame"),
        (LiveFrame::Recognize { lang: "en".into(), pcm16k: vec![f32::NAN] }, "invalid_frame"),
        (LiveFrame::Recognize { lang: "en".into(), pcm16k: vec![-0.1] }, "recognition_failed"),
    ] {
        let mut session = fixture(calls.clone(), false);
        text(&mut session, audio("en", 1)).unwrap();
        assert_eq!(text(&mut session, frame), Err(reason));
        assert_eq!(text(&mut session, LiveFrame::Flush), Err("session_closed"));
    }
    assert_eq!(calls.freed.load(Ordering::SeqCst), 4);
    assert_eq!(calls.finished.load(Ordering::SeqCst), 0);
}

#[test]
fn cancellation_after_push_discards_the_reply_and_frees_without_finish() {
    let calls = Arc::new(Calls::default());
    let mut session = fixture(calls.clone(), false);
    let busy = std::cell::Cell::new(false);
    assert!(matches!(session.process(audio("ru", 3), &|| busy.replace(true)), Err("cancelled")));
    assert!(matches!(session.process(LiveFrame::Reset, &|| true), Ok(LiveResult::Done)));
    assert_eq!(text(&mut session, LiveFrame::Flush), Err("session_closed"));
    assert_eq!(calls.finished.load(Ordering::SeqCst), 0);
    assert_eq!(calls.freed.load(Ordering::SeqCst), 1);
}

#[test]
fn native_api10_commits_append_by_time_and_late_words_cannot_cross_the_gate() {
    use serde_json::json;
    let decoder = tinyasr::live_decoder();
    let mut hypothesis = Hypothesis::default();
    let old = json!({"text":"old","start":0.2,"end":0.4});
    let first = json!({"text":"да","start":1.25,"end":1.5});
    let second = json!({"text":"да","start":1.5,"end":1.75});
    let event = |e| (decoder.decode)(vec![e], 16_000..32_000).unwrap();
    hypothesis.apply(event(json!({"type":"partial","open":[old,first],"tail":[second]})), decoder.markup).unwrap();
    assert_eq!(hypothesis.text(false), "да да");
    hypothesis.apply(event(json!({"type":"partial","open":[first],"tail":[]})), decoder.markup).unwrap();
    assert_eq!(hypothesis.text(false), "да");
    hypothesis.apply(event(json!({"type":"commit","words":[old,first]})), decoder.markup).unwrap();
    hypothesis.apply(event(json!({"type":"commit","words":[first,second]})), decoder.markup).unwrap();
    hypothesis.apply(event(json!({"type":"eou","at":1.9,"p":0.99})), decoder.markup).unwrap();
    assert!(matches!(hypothesis.result(false), LiveResult::Text(text, spans)
        if text == "да да" && spans == [(0.25, 0.5), (0.5, 0.75)]));
    assert_eq!(hypothesis.apply(event(json!({"type":"replace","words":[first]})), decoder.markup),
        Err("unsupported_markup"));
    let LiveResult::TimedText(text, words) = hypothesis.result(true) else { panic!() };
    assert_eq!(text, "да да");
    assert_eq!(words.len(), 2);
    assert_eq!((words[1].word.as_str(), words[1].start, words[1].end), ("да", 0.5, 0.75));
}
