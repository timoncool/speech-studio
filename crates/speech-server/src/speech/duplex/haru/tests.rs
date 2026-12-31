use super::*;
use crate::engines::duplex::{self, Client};
use acpp_server::AcppError;
use std::collections::VecDeque;
use std::sync::mpsc::channel;

#[derive(Default)]
struct Peer {
    restarted: bool,
    events: VecDeque<LiveSpeechEvent>,
    cuts: Vec<(String, u64)>,
    marker: i16,
    seq: u64,
    received: u64,
    eof: bool,
    blocked: bool,
    cancelled: usize,
}

impl Peer {
    fn reply(&self) -> DuplexReply {
        DuplexReply {
            session: DuplexSession {
                session_id: "private".into(),
                epoch: if self.restarted { 10 } else { 9 },
            },
            reply_id: format!("segment{}", self.cuts.len()),
        }
    }

    fn emit(&mut self, event: ReplyEvent) {
        self.seq += 1;
        self.events.push_back(LiveSpeechEvent::Duplex(DuplexEvent::Reply {
            reply: self.reply(), seq: self.seq, input_frame: self.received, opening: false, sample_rate: 24000, event,
        }));
    }

    fn answer(&mut self) {
        self.emit(ReplyEvent::ReplyStarted);
        self.emit(ReplyEvent::AudioDelta { frame_index: 0, samples: vec![self.marker / 2; 3200] });
    }
}

struct ClientEnd<'a>(&'a Mutex<Peer>);

impl Client for ClientEnd<'_> {
    fn feed(&self, pcm: &[i16]) -> Result<bool, AcppError> {
        let mut peer = self.0.lock().unwrap();
        assert!(!peer.eof && pcm.len() <= 32768);
        if peer.blocked { return Ok(false); }
        let first = peer.received == 0;
        peer.received += pcm.len() as u64;
        if let Some(&marker) = pcm.iter().find(|s| **s != 0) { peer.marker = marker; }
        if first {
            peer.answer();
        }
        Ok(true)
    }

    fn finish(&self) -> Result<(), AcppError> {
        let mut peer = self.0.lock().unwrap();
        assert!(!peer.eof);
        peer.eof = true;
        peer.emit(ReplyEvent::AudioEnd { frames: 3200 });
        peer.emit(ReplyEvent::ReplyDone(ReplyReason::Eof));
        peer.events.push_back(LiveSpeechEvent::AudioDone { timing: None });
        peer.events.push_back(LiveSpeechEvent::Done);
        Ok(())
    }

    fn next(&self, _: Duration) -> Result<Option<LiveSpeechEvent>, AcppError> {
        let mut peer = self.0.lock().unwrap();
        peer.blocked = false;
        Ok(peer.events.pop_front())
    }

    fn control(&self, reply: &DuplexReply, command: DuplexCommand) -> Result<ControlAck, AcppError> {
        let mut peer = self.0.lock().unwrap();
        assert!(!peer.eof);
        let (op, played_frames, target) = match command {
            DuplexCommand::InterruptOutput(n) => {
                assert_eq!(reply, &peer.reply());
                peer.emit(ReplyEvent::AudioEnd { frames: n });
                peer.emit(ReplyEvent::ReplyDone(ReplyReason::Interrupted));
                peer.cuts.push((reply.reply_id.clone(), n));
                ("interrupt_output", n, reply.clone())
            }
            DuplexCommand::ResumeOutput => {
                peer.answer();
                ("resume_output", 0, peer.reply())
            }
            _ => panic!("unexpected control"),
        };
        Ok(ControlAck { reply: target, op: op.into(), seq: peer.seq, played_frames, call_id: None })
    }

    fn cancel(&self) { self.0.lock().unwrap().cancelled += 1; }
}

enum Scenario<'a> {
    Silence,
    TwoCuts,
    CancelAfterResume,
    Restart(&'a Native, &'a NativeBlock),
}

fn conversation(scenario: Scenario<'_>) -> (Native, NativeBlock) {
    let silence = matches!(scenario, Scenario::Silence);
    let root = tempfile::tempdir().unwrap();
    let native = Native::default();
    let mut endpoint = Peer {
        restarted: matches!(scenario, Scenario::Restart(..)),
        blocked: true,
        ..Peer::default()
    };
    let session = endpoint.reply().session;
    endpoint.events.push_back(LiveSpeechEvent::Duplex(DuplexEvent::SessionStarted(session.clone())));
    let peer = Mutex::new(endpoint);
    let (to, from) = channel();
    let mut source = Some(to);
    let mut retained = Vec::new();
    let mut outputs = Vec::new();
    let mut first = None;
    let mut ticks = 0;
    let phrase = |marker: f32| {
        let mut samples: Vec<_> = (0..1440).map(|i| if i % 2 == 0 { marker } else { -marker }).collect();
        samples.extend([0.0; 4800]);
        samples
    };
    source.as_ref().unwrap().send(phrase(0.125)).unwrap();
    let result = duplex::drive(&native.stop, || Ok(ClientEnd(&peer)), |tx, rx| {
        rx.negotiate_haru()?;
        peer.lock().unwrap().blocked = true;
        native.stream(root.path(), from, 24000, tx, rx, || {
            ticks += 1;
            assert!(ticks < 100);
            if !silence {
                if let Some(n) = floor::pending() {
                    assert!(native.next_output()?.is_none());
                    assert_eq!(floor::agent_decides("stop"), Some(n));
                }
            }
            if let Some((block, item)) = native.next_output()? {
                match item {
                    NativeOutput::Pcm48 { from, samples } => {
                        assert!(!peer.lock().unwrap().eof);
                        assert_eq!(block.reply.session, session);
                        assert_eq!(block.reply.reply_id, format!("segment{}", outputs.len()));
                        assert_eq!(from, 0);
                        assert_eq!(samples, vec![[2048, 4096, 8192][outputs.len()]; 3200]);
                        outputs.push(samples);
                        if outputs.len() == 1 { first = Some(block.clone()); }
                        if outputs.len() == 3 {
                            assert_eq!(native.cut_receipt(first.as_ref().unwrap(), 2101).unwrap_err(), "stale_reply");
                            assert!(native.next_output()?.is_none());
                            if matches!(scenario, Scenario::CancelAfterResume) {
                                native.cancel();
                            } else {
                                native.finish_input();
                                source.take();
                            }
                        } else {
                            let level = if silence { 0.0 } else if outputs.len() == 1 { 0.25 } else { 0.5 };
                            source.as_ref().unwrap().send(phrase(level)).unwrap();
                        }
                    }
                    NativeOutput::Cut { .. } => {
                        assert!(!silence && native.next_output()?.is_none());
                        assert_eq!(block.reply.session, session);
                        assert_eq!(block.reply.reply_id, format!("segment{}", outputs.len() - 1));
                        if let Scenario::Restart(old, stale) = scenario {
                            if outputs.len() == 1 {
                                assert_eq!(stale.reply.reply_id, block.reply.reply_id);
                                assert_ne!(stale.reply.session.epoch, block.reply.session.epoch);
                                old.cancel();
                                assert_eq!(native.control(stale, DuplexCommand::PlayedFrames(2500)).unwrap_err(), "stale_reply");
                                assert_eq!(native.cut_receipt(stale, 2500).unwrap_err(), "stale_reply");
                                assert!(native.next_output()?.is_none());
                            }
                        }
                        let n = if outputs.len() == 1 { 2100 } else { 470 };
                        if outputs.len() == 2 {
                            assert!(native.cut_receipt(first.as_ref().unwrap(), 2101).is_err());
                        }
                        assert!(native.cut_receipt(&block, 3201).is_err());
                        native.cut_receipt(&block, n)?;
                        assert!(native.cut_receipt(&block, n).is_err());
                        retained.extend_from_slice(&outputs.last().unwrap()[..n as usize]);
                        assert_eq!(retained.len(), if outputs.len() == 1 { 2100 } else { 2570 });
                    }
                    _ => {}
                }
            }
            if silence && ticks == 20 {
                native.finish_input();
                source.take();
            }
            Ok(())
        })
    });
    let peer = peer.into_inner().unwrap();
    if matches!(scenario, Scenario::CancelAfterResume) {
        assert_eq!(result.unwrap_err(), crate::jobs::CANCELLED);
        assert!(!peer.eof);
        assert_eq!(peer.cancelled, 1);
        assert!(matches!(native.next_output(), Err(error) if error == crate::jobs::CANCELLED));
        let state = native.state.lock().unwrap();
        assert!(state.closed && state.current.is_none() && state.tails.is_empty());
        assert_eq!(floor::pending(), None);
    } else {
        result.unwrap();
        assert!(peer.eof && peer.cancelled == 0);
    }
    if silence {
        assert!(peer.cuts.is_empty());
        assert_eq!(outputs.len(), 1);
        assert_eq!(peer.received, 12480);
    } else {
        assert_eq!(peer.received, 18720);
        assert_eq!(peer.cuts, [("segment0".to_owned(), 2100), ("segment1".to_owned(), 470)]);
        assert_eq!(retained, [vec![2048; 2100], vec![4096; 470]].concat());
        assert_eq!(outputs.len(), 3);
    }
    (native, first.unwrap())
}

#[test]
fn two_cuts_before_eof() {
    let _floor = floor::TEST_SLOT.blocking_lock();
    floor::clear_for_test();
    conversation(Scenario::TwoCuts);
    floor::clear_for_test();
}

#[test]
fn silence_control() { conversation(Scenario::Silence); }

#[test]
fn cancelled_dialogue_cannot_acknowledge_reused_segment_in_new_epoch() {
    let _slot = floor::TEST_SLOT.blocking_lock();
    floor::clear_for_test();
    let (old, stale) = conversation(Scenario::CancelAfterResume);
    floor::new_conversation();
    conversation(Scenario::Restart(&old, &stale));
    floor::clear_for_test();
}

fn overlap(mode: floor::Mode) -> (Native, NativeBlock) {
    let native = Native::default();
    let mut peer = Peer { marker: 2000, ..Peer::default() };
    peer.answer();
    {
        let mut state = native.active().unwrap();
        state.haru = Some(Turn::new(mode, Duration::from_secs(10)));
        state.event(DuplexEvent::SessionStarted(peer.reply().session)).unwrap();
        for event in peer.events {
            let LiveSpeechEvent::Duplex(event) = event else { panic!() };
            state.event(event).unwrap();
        }
    }
    let (block, NativeOutput::Start) = native.next_output().unwrap().unwrap() else { panic!() };
    assert!(matches!(native.next_output().unwrap(), Some((_, NativeOutput::Pcm48 { .. }))));
    let mut state = native.active().unwrap();
    state.heard(&[0; 4800]).unwrap();
    state.heard(&[900; 1440]).unwrap();
    drop(state);
    (native, block)
}

#[test]
fn agent_continues_without_losing_output_or_cutting_later() {
    let _slot = floor::TEST_SLOT.blocking_lock();
    floor::clear_for_test();
    let (native, block) = overlap(floor::Mode::Agent);
    let n = floor::pending().unwrap();
    assert!(native.next_output().unwrap().is_none());
    assert!(native.cut_receipt(&block, 1).is_err());
    let audio = |from| DuplexEvent::Reply {
        reply: block.reply.clone(), seq: 3, input_frame: 6240, opening: false, sample_rate: 24000,
        event: ReplyEvent::AudioDelta { frame_index: from, samples: vec![1000; 3200] },
    };
    native.active().unwrap().event(audio(3200)).unwrap();
    let (_, NativeOutput::Pcm48 { samples, .. }) = native.next_output().unwrap().unwrap() else { panic!() };
    assert_eq!(samples, vec![126; 3200]);
    assert_eq!(floor::agent_decides("continue"), Some(n));
    {
        let mut state = native.active().unwrap();
        state.current.as_mut().unwrap().floor.as_mut().unwrap().deadline = Instant::now();
        state.poll_floor().unwrap();
        assert!(state.command().is_none());
        state.event(audio(6400)).unwrap();
    }
    assert_eq!(floor::decision(n), Some("continue"));
    let (_, NativeOutput::Pcm48 { samples, .. }) = native.next_output().unwrap().unwrap() else { panic!() };
    assert_eq!(samples, vec![1000; 3200]);
    floor::clear_for_test();
}

#[test]
fn agent_stop_or_deadline_without_more_input_requires_receipt() {
    let _slot = floor::TEST_SLOT.blocking_lock();
    floor::clear_for_test();
    for timeout in [false, true] {
        let (native, block) = overlap(floor::Mode::Agent);
        let n = floor::pending().unwrap();
        native.control(&block, DuplexCommand::PlayedFrames(700)).unwrap();
        let mut state = native.active().unwrap();
        state.poll_floor().unwrap();
        assert!(state.haru.as_ref().unwrap().waiting.is_none());
        if timeout {
            state.current.as_mut().unwrap().floor.as_mut().unwrap().deadline = Instant::now();
        } else {
            assert_eq!(floor::agent_decides("stop"), Some(n));
        }
        state.poll_floor().unwrap();
        assert_eq!(floor::decision(n), Some("stop"));
        assert_eq!(floor::agent_decides("continue"), None);
        assert!(state.command().is_none());
        drop(state);
        assert!(matches!(native.next_output().unwrap(), Some((_, NativeOutput::Cut { played: 700 }))));
        native.cut_receipt(&block, 875).unwrap();
        assert_eq!(native.active().unwrap().command(), Some((block.reply, DuplexCommand::InterruptOutput(875))));
    }
    floor::clear_for_test();
}

#[test]
fn expired_floor_cannot_cut_another_reply() {
    let _slot = floor::TEST_SLOT.blocking_lock();
    floor::clear_for_test();
    for action in ["end", "finish", "cancel", "reset"] {
        let (native, block) = overlap(floor::Mode::Agent);
        let n = floor::pending().unwrap();
        match action {
            "end" => native.active().unwrap().event(DuplexEvent::Reply {
                reply: block.reply, seq: 3, input_frame: 6240, opening: false, sample_rate: 24000,
                event: ReplyEvent::AudioEnd { frames: 3200 },
            }).unwrap(),
            "finish" => native.finish_input(),
            "cancel" => native.cancel(),
            "reset" => floor::new_conversation(),
            _ => unreachable!(),
        }
        assert_eq!(floor::decision(n), Some("ended"));
        let (next, _) = overlap(floor::Mode::Agent);
        assert!(!floor::decide(n, "stop", true));
        assert_ne!(floor::pending().unwrap(), n);
        next.active().unwrap().poll_floor().unwrap();
        assert!(next.next_output().unwrap().is_none());
        next.cancel();
        if action != "cancel" {
            native.active().unwrap().poll_floor().unwrap();
            assert!(native.next_output().unwrap().is_none());
        }
    }
    floor::clear_for_test();
}

#[test]
fn always_cuts_and_never_only_notifies() {
    let _slot = floor::TEST_SLOT.blocking_lock();
    floor::clear_for_test();
    let (native, _) = overlap(floor::Mode::Never);
    assert_eq!(floor::decision(1), Some("none"));
    assert!(native.next_output().unwrap().is_none());
    let (native, _) = overlap(floor::Mode::Always);
    assert_eq!(floor::decision(2), Some("stop"));
    assert!(matches!(native.next_output().unwrap(), Some((_, NativeOutput::Cut { played: 0 }))));
    assert_eq!(floor::pending(), None);
    floor::clear_for_test();
}

#[test]
fn fractional_echo_mute_stop() {
    let mut input = Input::new(44100).unwrap();
    input.hz = 24000;
    for _ in 0..100 { input.append(&[0.5; 441], false).unwrap(); }
    assert_eq!(input.pending.len(), 24000);
    let mut echo = Echo::default();
    echo.remember(&input.pending[..240], 1);
    echo.reject(&mut input.pending[..240]);
    assert_eq!(&input.pending[..240], &[0; 240]);
    let native = Native::default();
    native.mute(true);
    let (tx, rx) = channel();
    tx.send(vec![0.7; 441]).unwrap();
    input.pump(&native, &rx, |pcm| {
        assert!(pcm.iter().all(|s| *s == 0));
        Ok(true)
    }).unwrap();
    native.cancel();
    assert!(native.next_output().is_err());
}

#[test]
fn device_error_keeps_selection_and_classic_available() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("active.json");
    let original = br#"{"tts_backend":"gpu","asr_engine":"parakeet"}"#;
    std::fs::write(&path, original).unwrap();
    assert_eq!(duplex::haru_build(root.path()).unwrap_err(), "device_missing");
    assert_eq!(std::fs::read(&path).unwrap(), original);
    let native = Native::default();
    native.reserve(root.path()).unwrap();
    native.cancel();
    assert_eq!(Input::new(48000).unwrap().hz, 16000);
}

#[test]
fn stalled_upload_and_disconnected_capture() {
    let native = Native::default();
    let mut input = Input::new(24000).unwrap();
    input.hz = 24000;
    let (tx, rx) = channel();
    tx.send(vec![0.25; 240]).unwrap();
    assert!(!input.pump(&native, &rx, |_| Ok(false)).unwrap());
    input.blocked = Some(Instant::now() - Duration::from_secs(3));
    assert_eq!(input.pump(&native, &rx, |pcm| {
        assert_eq!(pcm, &[8192; 240]);
        Ok(false)
    }).unwrap_err(), "upload_timeout");
    assert!(!input.pump(&native, &rx, |_| Ok(true)).unwrap());
    drop(tx);
    assert_eq!(input.pump(&native, &rx, |_| unreachable!()).unwrap_err(), "capture_disconnected");
}

#[test]
fn cancel_open_and_reject_wrong_rate() {
    let peer = Mutex::new(Peer::default());
    let stop = AtomicBool::new(false);
    let result = duplex::drive(&stop, || {
        stop.store(true, Ordering::SeqCst);
        Ok(ClientEnd(&peer))
    }, |_, _| -> Result<(), String> { panic!("cancelled during open") });
    assert!(result.is_err());
    assert_eq!(peer.lock().unwrap().cancelled, 1);
    let mut state = State { haru: Some(Turn::new(floor::Mode::Always, Duration::ZERO)), ..State::default() };
    let reply = peer.lock().unwrap().reply();
    state.event(DuplexEvent::SessionStarted(reply.session.clone())).unwrap();
    let emit = |state: &mut State, sample_rate, event| state.event(DuplexEvent::Reply {
        reply: reply.clone(), seq: 1, input_frame: 240, opening: false, sample_rate, event,
    });
    assert_eq!(emit(&mut state, 48000, ReplyEvent::ReplyStarted).unwrap_err(), "invalid_output_rate");
    emit(&mut state, 24000, ReplyEvent::ReplyStarted).unwrap();
    assert_eq!(emit(&mut state, 24000, ReplyEvent::AudioDelta {
        frame_index: 0, samples: vec![1000; 240001],
    }).unwrap_err(), "playback_backpressure");
}

#[test]
fn tools_rate_and_cancel() {
    let peer = Mutex::new(Peer::default());
    let stop = AtomicBool::new(false);
    let result = duplex::drive(&stop, || Ok(ClientEnd(&peer)), |tx, rx| {
        let session = peer.lock().unwrap().reply().session;
        peer.lock().unwrap().events.push_back(LiveSpeechEvent::Duplex(DuplexEvent::SessionStarted(session)));
        rx.negotiate_haru()?;
        assert!(tx.feed(&[500; 240])?);
        for _ in 0..3 { rx.next_event(Duration::ZERO)?; }
        let target = peer.lock().unwrap().reply();
        assert_eq!(rx.control(&target, DuplexCommand::ToolResult { call_id:"x".into(), result:"x".into() })
            .unwrap_err(), "unsupported_operation");
        peer.lock().unwrap().emit(ReplyEvent::ToolCall { call_id:"x".into(), name:"x".into(), arguments:"{}".into() });
        assert_eq!(rx.next_event(Duration::ZERO).unwrap_err(), "unsupported_operation");
        tx.cancel();
        rx.next_event(Duration::ZERO)
    });
    assert!(result.is_err());
    assert_eq!(peer.into_inner().unwrap().cancelled, 1);
}
