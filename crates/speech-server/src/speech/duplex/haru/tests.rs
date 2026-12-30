use super::*;
use crate::engines::duplex::{self, Client};
use acpp_server::AcppError;
use std::collections::VecDeque;
use std::sync::mpsc::channel;

#[derive(Default)]
struct Peer {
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
            session: DuplexSession { session_id: "private".into(), epoch: 9 },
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

fn conversation(silence: bool) {
    let root = tempfile::tempdir().unwrap();
    let native = Native::default();
    let mut endpoint = Peer { blocked: true, ..Peer::default() };
    let session = endpoint.reply().session;
    endpoint.events.push_back(LiveSpeechEvent::Duplex(DuplexEvent::SessionStarted(session)));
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
    duplex::drive(&native.stop, || Ok(ClientEnd(&peer)), |tx, rx| {
        rx.negotiate_haru()?;
        peer.lock().unwrap().blocked = true;
        native.stream(root.path(), from, 24000, tx, rx, || {
            ticks += 1;
            assert!(ticks < 100);
            if let Some((block, item)) = native.next_output()? {
                match item {
                    NativeOutput::Pcm48 { from, samples } => {
                        assert!(!peer.lock().unwrap().eof);
                        assert_eq!(from, 0);
                        assert_eq!(samples, vec![[2048, 4096, 8192][outputs.len()]; 3200]);
                        outputs.push(samples);
                        if outputs.len() == 1 { first = Some(block.clone()); }
                        if outputs.len() == 3 {
                            native.finish_input();
                            source.take();
                        } else {
                            let level = if silence { 0.0 } else if outputs.len() == 1 { 0.25 } else { 0.5 };
                            source.as_ref().unwrap().send(phrase(level)).unwrap();
                        }
                    }
                    NativeOutput::Cut { .. } => {
                        assert!(!silence && native.next_output()?.is_none());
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
    }).unwrap();
    let peer = peer.into_inner().unwrap();
    assert!(peer.eof && peer.cancelled == 0);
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
}

#[test]
fn two_cuts_before_eof() {
    let _floor = floor::TEST_SLOT.blocking_lock();
    conversation(false);
    floor::clear_for_test();
}

#[test]
fn silence_control() { conversation(true); }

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
    let mut state = State { haru: Some(Turn::new(floor::Mode::Always)), ..State::default() };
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
