use super::*;
use std::sync::atomic::AtomicUsize;

struct NativeFrames {
    language: String,
    pushed: usize,
    resets: Arc<AtomicUsize>,
}

impl slots::Session<slots::Live> for NativeFrames {
    fn process(&mut self, frame: LiveFrame, cancelled: slots::Cancel<'_>) -> slots::Check<LiveResult> {
        if matches!(frame, LiveFrame::Reset) {
            self.resets.fetch_add(1, Ordering::SeqCst);
            return Ok(LiveResult::Done);
        }
        if cancelled() { return Err("cancelled"); }
        match frame {
            LiveFrame::Recognize { lang, pcm16k } => {
                if lang != self.language { return Err("language_changed"); }
                if pcm16k.is_empty() {
                    return Ok(LiveResult::TimedText("hello".into(), vec![dub_asr::Word {
                        word: "hello".into(), start: 0.0, end: 0.5,
                    }]));
                }
                self.pushed += pcm16k.len();
                Ok(LiveResult::Text("hel".into(), vec![(0.0, 0.5)]))
            }
            LiveFrame::Flush => Ok(LiveResult::TimedText("hello".into(), vec![])),
            _ => Err("invalid_frame"),
        }
    }
}

fn session(lang: &str, resets: &Arc<AtomicUsize>) -> Arc<StageSession> {
    Arc::new(StageSession {
        cancelled: Arc::new(AtomicBool::new(false)),
        session: Mutex::new(Box::new(NativeFrames { language: lang.into(), pushed: 0, resets: resets.clone() })),
    })
}

#[test]
fn direct_stream_uses_selected_language_partial_seal_and_timed_final_without_file_recognition() {
    for lang in ["ru", "uk", "en", "es", "it", "pt"] {
        let resets = Arc::new(AtomicUsize::new(0));
        let stage = session(lang, &resets);
        let stop = Arc::new(LiveStop::default());
        let mut stream = tiny_stream(Some(&stage), lang, &stop).unwrap();
        assert_eq!(stream.feed(&vec![0.0; 8_000], &stop).unwrap(), ("hel".into(), vec![(0.0, 0.5)]));
        let sealed = stage.process_frame(LiveFrame::Recognize { pcm16k: Vec::new(), lang: lang.into() }, &stop, true).unwrap();
        let LiveResult::TimedText(text, words) = sealed else { panic!("expected timed turn") };
        let (line, word_times) = timed_phrase(text, words.into_iter().map(|w| (w.word, w.start, w.end)), 2.0, 0, 8_000, 8_000).unwrap();
        assert_eq!(line, (2.0, 2.5, "hello".into()));
        assert_eq!(word_times, [("hello".into(), 2.0, 2.5)]);
        stop.finish();
        assert_eq!(stream.finish().unwrap(), "hello");
        drop((stream, stage));
        assert_eq!(resets.load(Ordering::SeqCst), 1);
    }
}

#[test]
fn direct_stream_never_accepts_an_implicit_language_or_a_missing_session() {
    let resets = Arc::new(AtomicUsize::new(0));
    let stage = session("es", &resets);
    let stop = Arc::new(LiveStop::default());
    assert!(matches!(tiny_stream(None, "es", &stop), Err(e) if e == "missing_contract"));
    for lang in ["", "auto"] {
        assert!(matches!(tiny_stream(Some(&stage), lang, &stop), Err(e) if e == "unsupported_language"));
    }
    let mut wrong = tiny_stream(Some(&stage), "de", &stop).unwrap();
    assert_eq!(wrong.feed(&[0.0], &stop).unwrap_err(), "language_changed");
    stop.stopped.store(true, Ordering::Release);
    assert_eq!(wrong.feed(&[0.0], &stop).unwrap_err(), crate::jobs::CANCELLED);
}

#[test]
fn changed_pack_cannot_start_and_tiny_cpu_does_not_claim_gpu() {
    assert!(same_pack_generation("generation-1", "generation-1").is_ok());
    assert_eq!(same_pack_generation("generation-1", "generation-2").unwrap_err(), "selection_changed");
    for backend in ["cpu", "gpu", "vulkan"] {
        assert!(!legacy_asr_reservation(backend, false, false, None));
    }
    assert!(legacy_asr_reservation("gpu", true, false, None));
    assert!(!legacy_asr_reservation("gpu", true, false, Some("card")));
    assert!(legacy_asr_reservation("gpu", false, true, None));
}
