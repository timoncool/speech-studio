use super::*;
use crate::engines::profiles;
use std::sync::atomic::AtomicUsize;

struct Frames {
    samples: usize,
    resets: Arc<AtomicUsize>,
}

impl slots::Session<slots::Live> for Frames {
    fn process(&mut self, input: LiveFrame, _: slots::Cancel<'_>) -> slots::Check<LiveResult> {
        match input {
            LiveFrame::Clean { pcm, rate } => {
                assert_eq!(rate, 48_000);
                Ok(LiveResult::Clean(pcm.into_iter().map(|x| x * 0.5).collect()))
            }
            LiveFrame::Recognize { pcm16k, lang } => {
                assert_eq!(lang, "ru");
                assert!(pcm16k.len() <= 16_000);
                self.samples += pcm16k.len();
                Ok(LiveResult::Text(self.samples.to_string(), vec![]))
            }
            LiveFrame::Flush if self.samples > 0 =>
                Ok(LiveResult::Text(std::mem::take(&mut self.samples).to_string(), vec![])),
            LiveFrame::Flush => Ok(LiveResult::Done),
            LiveFrame::Reset => {
                self.resets.fetch_add(1, Ordering::Relaxed);
                Ok(LiveResult::Done)
            }
            _ => Err("unsupported_stage"),
        }
    }
}

fn frames(resets: &Arc<AtomicUsize>) -> Arc<StageSession> {
    Arc::new(StageSession {
        cancelled: Arc::new(AtomicBool::new(false)),
        session: Mutex::new(Box::new(Frames { samples: 0, resets: resets.clone() })),
    })
}

#[test]
fn bounded_frames_keep_state_and_flush_the_last_short_frame() {
    let resets = Arc::new(AtomicUsize::new(0));
    let stop = Arc::new(LiveStop::default());
    let clean = frames(&resets);
    assert_eq!(clean.clean(&[0.4, 0.2], 48_000, &stop).unwrap(), [0.2, 0.1]);
    assert_eq!(clean.clean(&[f32::NAN], 48_000, &stop).unwrap_err(), "invalid_frame");
    assert_eq!(clean.clean(&[0.0; 2], 1, &stop).unwrap_err(), "invalid_frame");
    let mut stream = PhraseStream::Profile(frames(&resets), "ru".into(), stop.clone());
    assert_eq!(stream.feed(&vec![0.0; 16_003], &stop).unwrap().0, "16003");
    assert_eq!(stream.feed(&[0.1], &stop).unwrap().0, "16004");
    assert_eq!(stream.finish().unwrap(), "16004");
    assert_eq!(stream.feed(&[0.1], &stop).unwrap().0, "1");
    stop.finish();
    assert_eq!(stream.finish().unwrap(), "1");
    clean.finish(&stop).unwrap();
    drop((stream, clean));
    assert_eq!(resets.load(Ordering::Relaxed), 2);
}

#[test]
fn registered_turn_changes_do_not_reopen_recognition_or_change_access() {
    let _slot = TEST_SLOT.lock().unwrap();
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let models = root.join("models");
    let turn = acpp::smart_turn_gguf(&models);
    std::fs::create_dir_all(turn.parent().unwrap()).unwrap();
    std::fs::write(turn, b"test").unwrap();
    std::fs::write(models.join("active.json"), br#"{"tts_backend":"cpu","asr_backend":"cpu"}"#).unwrap();
    let mut row = crate::components::capabilities::route("audio.cpp", "smart_turn", acpp::SMART_TURN,
        "turn", acpp_server::Mode::Offline, false);
    row["installed"] = true.into();
    row["available"] = true.into();
    let backend = acpp::build_for("cpu").unwrap().backend();
    row["planned_backend"] = acpp::backend_key(backend).into();
    row["reason"] = "not_running".into();
    row["route_id"] = profiles::route_id(&row).into();
    let select = LiveProfile { turn: Some(row["route_id"].as_str().unwrap().into()), ..Default::default() };
    let rows = [row];
    let resets = Arc::new(AtomicUsize::new(0));
    let clean = frames(&resets);
    let recognizer = frames(&resets);
    let binding = Binding { cleanup: Some(clean.clone()), recognizer: Some(recognizer.clone()),
        input: LiveInput::HalfDuplex, ..Default::default() };
    start_with(root, &models, "ru", || Ok((binding, |_| Ok(std::thread::spawn(|| {}))))).unwrap();
    mute(true).unwrap();
    let original = with(|l| (l.stop.clone(), l.worker.as_ref().unwrap().guard)).unwrap();
    let update = |profile| configure(root, &models, None, None, None, profile, &rows);
    update(select.clone()).unwrap();
    let old = with(|l| l.worker.as_ref().unwrap().binding.detector.clone().unwrap()).unwrap();
    let decision = old.process(LiveFrame::Turn {
        pcm16k: vec![0.0; 160], root: root.into(), models: models.clone(),
        threshold: TURN_THRESHOLD, held: Some(backend),
        stop: Arc::new(AtomicBool::new(false)),
    }, &original.0).unwrap();
    assert!(matches!(decision, LiveResult::Turn(Err(error)) if error.contains("Live ASR")));
    update(LiveProfile { turn: Some("timer".into()), ..Default::default() }).unwrap();
    assert!(old.cancelled.load(Ordering::Acquire));
    assert_eq!(old.finish(&original.0).unwrap_err(), crate::jobs::CANCELLED);
    update(select).unwrap();
    with(|l| {
        let worker = l.worker.as_ref().unwrap();
        assert!(Arc::ptr_eq(&original.0, &l.stop));
        assert!(l.muted && worker.guard == original.1);
        assert_eq!(worker.binding.input, LiveInput::HalfDuplex);
        assert!(Arc::ptr_eq(&clean, worker.binding.cleanup.as_ref().unwrap()));
        assert!(Arc::ptr_eq(&recognizer, worker.binding.recognizer.as_ref().unwrap()));
        assert!(!Arc::ptr_eq(&old, worker.binding.detector.as_ref().unwrap()));
    }).unwrap();
    finish().unwrap();
    assert!(update(LiveProfile::default()).is_err());
    assert!(active_profile().is_null());
}

#[test]
fn missing_contract_or_unrelated_settings_cannot_change_a_stage() {
    let profile: LiveProfile = serde_json::from_value(json!({"cleanup":"unbound"})).unwrap();
    let row = json!({"route_id":"unbound","profile_stage":"live","profile_slug":"reuse",
        "task":"live","mode":"streaming","running":true,"usable":true});
    assert_eq!(profile.handler(&[row], "unbound", "live").err().unwrap(), "missing_contract");
    let invalid: LiveProfile = serde_json::from_value(json!({"input":"default",
        "settings":{"turn":{"route_id":"other"}}})).unwrap();
    assert_eq!(validate_profile(Path::new("."), Path::new("."), "ru", &invalid, &[]).err().unwrap(), "route_changed");
    assert!(serde_json::from_value::<LiveProfile>(json!({"settings":{"live":{"route_id":"x","weights":"y"}}})).is_err());
}

#[test]
fn busy_and_cancelled_frames_cannot_escape_into_the_next_attempt() {
    let resets = Arc::new(AtomicUsize::new(0));
    let stop = LiveStop::default();
    let before = Binding { cleanup: Some(frames(&resets)), ..Default::default() };
    let after = Binding { cleanup: Some(frames(&resets)), ..Default::default() };
    let old = before.cleanup.as_ref().unwrap();
    let held = old.session.lock().unwrap();
    assert_eq!(old.clean(&[0.2], 48_000, &stop).unwrap_err(), "busy");
    before.cancel_replaced(&after);
    drop(held);
    assert_eq!(old.clean(&[0.2], 48_000, &stop).unwrap_err(), crate::jobs::CANCELLED);
    assert_eq!(after.cleanup.as_ref().unwrap().clean(&[0.2], 48_000, &stop).unwrap(), [0.1]);
}

#[test]
fn replaced_stage_discards_even_a_successful_in_flight_response() {
    struct Delayed(std::sync::mpsc::Sender<()>, Receiver<()>);
    impl slots::Session<slots::Live> for Delayed {
        fn process(&mut self, frame: LiveFrame, _: slots::Cancel<'_>) -> slots::Check<LiveResult> {
            if matches!(frame, LiveFrame::Reset) { return Ok(LiveResult::Done); }
            self.0.send(()).unwrap();
            self.1.recv_timeout(Duration::from_secs(3)).unwrap();
            Ok(LiveResult::Text("late".into(), vec![]))
        }
    }
    let (ready, waiting) = channel();
    let (send, release) = channel();
    let session = Arc::new(StageSession {
        cancelled: Arc::new(AtomicBool::new(false)),
        session: Mutex::new(Box::new(Delayed(ready, release))),
    });
    let binding = Binding { recognizer: Some(session.clone()), ..Default::default() };
    let stop = Arc::new(LiveStop::default());
    let mut stream = PhraseStream::Profile(session, "ru".into(), stop.clone());
    let task = std::thread::spawn(move || {
        waiting.recv_timeout(Duration::from_secs(3)).unwrap();
        binding.cancel_replaced(&Binding::default());
        send.send(()).unwrap();
    });
    assert_eq!(stream.feed(&[0.1], &stop).unwrap_err(), crate::jobs::CANCELLED);
    task.join().unwrap();
}
