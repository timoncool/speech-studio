use super::*;
use std::sync::mpsc::channel;

fn reply(id: &str, epoch: u64) -> DuplexReply {
    DuplexReply {
        session: DuplexSession { session_id: id.into(), epoch },
        reply_id: "first".into(),
    }
}

fn emit(native: &Native, reply: &DuplexReply, event: ReplyEvent) -> Result<(), String> {
    native.active()?.event(DuplexEvent::Reply {
        reply: reply.clone(), seq: 1, input_frame: 160, opening: false, sample_rate: 48000, event,
    })
}

fn started(reply: &DuplexReply) -> (Native, NativeBlock) {
    let native = Native::default();
    native.active().unwrap().event(DuplexEvent::SessionStarted(reply.session.clone())).unwrap();
    emit(&native, reply, ReplyEvent::ReplyStarted).unwrap();
    let (block, NativeOutput::Start) = native.next_output().unwrap().unwrap() else { panic!() };
    (native, block)
}

fn pcm(native: &Native, reply: &DuplexReply, from: u64, samples: Vec<i16>) {
    emit(native, reply, ReplyEvent::AudioDelta { frame_index: from, samples }).unwrap();
}

impl Native {
    pub(crate) fn queue_finished_reply(&self, id: &str, frames: usize, last: bool) {
        let mut target = reply("tail", 1);
        target.reply_id = id.into();
        self.active().unwrap().event(DuplexEvent::SessionStarted(target.session.clone())).unwrap();
        emit(self, &target, ReplyEvent::ReplyStarted).unwrap();
        emit(self, &target, ReplyEvent::TextDelta("answer".into())).unwrap();
        if frames > 0 { pcm(self, &target, 0, vec![17; frames]); }
        emit(self, &target, ReplyEvent::AudioEnd { frames: frames as u64 }).unwrap();
        emit(self, &target, ReplyEvent::ReplyDone(ReplyReason::Final)).unwrap();
        self.active().unwrap().closed = last;
    }
}

#[test]
fn generation_end_does_not_confirm_or_discard_issued_audio() {
    let native = Native::default();
    native.queue_finished_reply("first", 480, true);
    let (block, _) = native.next_output().unwrap().unwrap();
    assert!(native.control(&block, DuplexCommand::PlayedFrames(1)).is_err());
    native.next_output().unwrap().unwrap();
    native.next_output().unwrap().unwrap();
    assert!(matches!(native.next_output().unwrap(), Some((_, NativeOutput::End { frames: 480 }))));
    native.control(&block, DuplexCommand::PlayedFrames(180)).unwrap();
    assert!(native.control(&block, DuplexCommand::PlayedFrames(179)).is_err());
    assert!(native.control(&block, DuplexCommand::PlayedFrames(481)).is_err());
    native.control(&block, DuplexCommand::PlayedFrames(480)).unwrap();
    let state = native.active().unwrap();
    let frames = &state.current.as_ref().unwrap().frames;
    assert_eq!((frames.played, frames.reported), (480, 0));
}

#[test]
fn queued_tail_and_next_interrupt_are_independent() {
    let native = Native::default();
    native.queue_finished_reply("first", 3200, false);
    let mut second = reply("tail", 1);
    second.reply_id = "second".into();
    emit(&native, &second, ReplyEvent::ReplyStarted).unwrap();
    pcm(&native, &second, 0, vec![3; 480]);
    let (first, _) = native.next_output().unwrap().unwrap();
    assert!(native.control(&first, DuplexCommand::PlayedFrames(1)).is_err());
    native.next_output().unwrap().unwrap();
    assert!(matches!(native.next_output().unwrap(), Some((_, NativeOutput::Pcm48 { .. }))));
    assert!(matches!(native.next_output().unwrap(), Some((_, NativeOutput::End { frames: 3200 }))));
    let (next, _) = native.next_output().unwrap().unwrap();
    native.next_output().unwrap().unwrap();
    native.control(&first, DuplexCommand::PlayedFrames(1600)).unwrap();
    native.control(&next, DuplexCommand::PlayedFrames(120)).unwrap();
    emit(&native, &second, ReplyEvent::Yield { reason: None }).unwrap();
    assert!(matches!(native.next_output().unwrap(), Some((_, NativeOutput::Cut { played: 120 }))));
    native.control(&first, DuplexCommand::PlayedFrames(3200)).unwrap();
    assert!(native.control(&first, DuplexCommand::PlayedFrames(3200)).is_err());
    assert_eq!(native.active().unwrap().command(), Some((second, DuplexCommand::InterruptOutput(120))));
}

#[test]
fn unavailable_guards_fail_closed() {
    let models = tempfile::tempdir().unwrap();
    for (mode, reason) in [("gate", "owner_gate_unavailable"), ("bad", "invalid_guard")] {
        let settings = serde_json::json!({"live_echo_guard": mode});
        std::fs::write(models.path().join("active.json"), settings.to_string()).unwrap();
        assert_eq!(Native::default().reserve(models.path()).unwrap_err(), reason);
    }
}

#[test]
fn legacy_live_keeps_its_slot() {
    use crate::listening::recognition;
    let _slot = recognition::TEST_SLOT.lock().unwrap_or_else(|p| p.into_inner());
    recognition::conversation_for_test(Instant::now(), &[(0.0, 1.0, "legacy", true, true)]);
    let before = recognition::state();
    let native = std::sync::Arc::new(Native::default());
    let root = Path::new(".");
    let result = native.run("other", root, root, acpp_server::asset::Build::Cpu, "");
    let after = recognition::state();
    recognition::end_for_test();
    assert_eq!(result.reason_code, Some("busy"));
    assert!(result.result.is_none());
    assert_eq!(before, after);
}

#[test]
fn finish_drains_short_frame_once() {
    let native = Native::default();
    let (send, recv) = channel();
    send.send(vec![0.25; 15]).unwrap();
    drop(send);
    native.finish_input();
    let mut input = Input::new(48000).unwrap();
    let mut received = Vec::new();
    assert!(input.pump(&native, &recv, |frame| {
        received.extend_from_slice(frame);
        Ok(true)
    }).unwrap());
    assert_eq!(received, vec![8192; 5]);
}

#[test]
fn two_streams_read_during_output() {
    let barrier = std::sync::Barrier::new(2);
    std::thread::scope(|workers| {
        for id in ["left", "right"] {
            let barrier = &barrier;
            workers.spawn(move || {
                let reply = reply(id, 1);
                let (native, block) = started(&reply);
                let (send, recv) = channel();
                let mut input = Input::new(48000).unwrap();
                pcm(&native, &reply, 0, vec![100; 480]);
                let (_, NativeOutput::Pcm48 { from: 0, .. }) = native.next_output().unwrap().unwrap() else { panic!() };
                barrier.wait();
                send.send(vec![0.0; 480]).unwrap();
                input.pump(&native, &recv, |frame| {
                    assert_eq!(frame, &[0; 160]);
                    Ok(true)
                }).unwrap();
                assert!(native.next_output().unwrap().is_none());
                send.send((0..480).map(|i| if i % 6 < 3 { 0.25 } else { -0.25 }).collect()).unwrap();
                let mut heard = Vec::new();
                input.pump(&native, &recv, |frame| {
                    heard.extend_from_slice(frame);
                    Ok(true)
                }).unwrap();
                assert_eq!(heard[0..2], [8192, -8192]);
                assert_eq!(native.active().unwrap().current.as_ref().unwrap().frames.played, 0);
                pcm(&native, &reply, 480, heard.clone());
                let (key, NativeOutput::Pcm48 { from: 480, samples }) = native.next_output().unwrap().unwrap() else { panic!() };
                assert_eq!(key, block);
                assert_eq!(samples, heard);
                assert_eq!(key.reply.session.session_id, id);
            });
        }
    });
}

#[test]
fn fractional_clock_echo_and_mute() {
    let mut split = Input::new(44100).unwrap();
    let mut whole = Input::new(44100).unwrap();
    let audio: Vec<_> = (0..44100).map(|i| (i as f32 * 0.1).sin()).collect();
    for part in audio.chunks(137) { split.append(part, false).unwrap(); }
    whole.append(&audio, false).unwrap();
    assert_eq!(split.pending.len(), 16000);
    assert_eq!(split.pending, whole.pending);

    let reply = reply("mic", 1);
    let (native, _) = started(&reply);
    let echo = whole.pending[..160].to_vec();
    let reference: Vec<_> = echo.iter().flat_map(|&x| [x; 3]).collect();
    pcm(&native, &reply, 0, reference);
    native.next_output().unwrap().unwrap();
    let (send, recv) = channel();
    let mut input = Input::new(16000).unwrap();
    send.send(echo.iter().map(|&s| f32::from(s) / 65536.0).collect()).unwrap();
    let mut received = Vec::new();
    for muted in [false, true, false] {
        native.mute(muted);
        if muted { send.send(vec![0.7; 160]).unwrap(); }
        input.pump(&native, &recv, |frame| {
            received.extend_from_slice(frame);
            Ok(true)
        }).unwrap();
        if muted { send.send(vec![0.9; 160]).unwrap(); }
    }
    assert_eq!(received, vec![0; 480]);
    assert!(native.history().is_empty());
}

#[test]
fn yield_cuts_only_unconfirmed_then_resumes() {
    let reply = reply("talk", 8);
    let (native, block) = started(&reply);
    pcm(&native, &reply, 0, vec![7; 480]);
    assert!(native.control(&block, DuplexCommand::PlayedFrames(1)).is_err());
    native.next_output().unwrap().unwrap();
    native.control(&block, DuplexCommand::PlayedFrames(37)).unwrap();
    assert!(native.control(&block, DuplexCommand::PlayedFrames(36)).is_err());
    assert_eq!(native.active().unwrap().command(), Some((reply.clone(), DuplexCommand::PlayedFrames(37))));
    pcm(&native, &reply, 480, vec![8; 480]);
    emit(&native, &reply, ReplyEvent::Yield { reason: None }).unwrap();
    assert!(matches!(native.next_output().unwrap(), Some((_, NativeOutput::Cut { played: 37 }))));
    assert!(native.next_output().unwrap().is_none());
    assert_eq!(native.active().unwrap().command(), Some((reply.clone(), DuplexCommand::InterruptOutput(37))));
    emit(&native, &reply, ReplyEvent::AudioEnd { frames: 37 }).unwrap();
    emit(&native, &reply, ReplyEvent::ReplyDone(ReplyReason::Interrupted)).unwrap();
    native.control(&block, DuplexCommand::ResumeOutput).unwrap();
    let mut next = reply.clone();
    next.reply_id = "second".into();
    let (_, command) = native.active().unwrap().command().unwrap();
    native.active().unwrap().acknowledge(command, ControlAck {
        reply: next.clone(), seq: 3, op: "resume_output".into(), played_frames: 0, call_id: None,
    }).unwrap();
    emit(&native, &next, ReplyEvent::ReplyStarted).unwrap();
    emit(&native, &next, ReplyEvent::TextDelta("one".into())).unwrap();
    emit(&native, &next, ReplyEvent::TextDelta(" answer".into())).unwrap();
    emit(&native, &next, ReplyEvent::AudioEnd { frames: 0 }).unwrap();
    emit(&native, &next, ReplyEvent::ReplyDone(ReplyReason::Final)).unwrap();
    assert_eq!(native.history().len(), 1);
    assert_eq!(native.history()[0].1, "one answer");
    assert!(native.control(&block, DuplexCommand::PlayedFrames(38)).is_err());
}

#[test]
fn stream_resumes_two_yields_before_eof() {
    use crate::engines::duplex::{self, Client};
    use acpp_server::AcppError;
    use std::collections::VecDeque;

    struct Peer<'a> {
        events: Mutex<VecDeque<LiveSpeechEvent>>,
        commands: &'a Mutex<Vec<(DuplexReply, DuplexCommand)>>,
    }

    impl Client for Peer<'_> {
        fn feed(&self, _: &[i16]) -> Result<bool, AcppError> { Ok(true) }
        fn finish(&self) -> Result<(), AcppError> {
            let mut events = self.events.lock().unwrap();
            assert!(events.is_empty());
            events.push_back(LiveSpeechEvent::AudioDone { timing: None });
            events.push_back(LiveSpeechEvent::Done);
            Ok(())
        }
        fn cancel(&self) {}
        fn next(&self, _: Duration) -> Result<Option<LiveSpeechEvent>, AcppError> {
            Ok(self.events.lock().unwrap().pop_front())
        }
        fn control(&self, target: &DuplexReply, command: DuplexCommand) -> Result<ControlAck, AcppError> {
            let mut commands = self.commands.lock().unwrap();
            commands.push((target.clone(), command.clone()));
            let mut next = target.clone();
            let op = match command {
                DuplexCommand::InterruptOutput(0) => "interrupt_output",
                DuplexCommand::ResumeOutput => {
                    next.reply_id = format!("turn{}", commands.len() / 2);
                    "resume_output"
                }
                _ => panic!("unexpected command"),
            };
            Ok(ControlAck { reply: next, op: op.into(), seq: commands.len() as u64,
                played_frames: 0, call_id: None })
        }
    }

    let root = tempfile::tempdir().unwrap();
    let native = Native::default();
    let (source, from) = channel();
    let mut source = Some(source);
    let commands = Mutex::new(Vec::new());
    let mut current = reply("talk", 8);
    let mut events = VecDeque::from([LiveSpeechEvent::Duplex(DuplexEvent::SessionStarted(current.session.clone()))]);
    let mut expected = Vec::new();
    for index in 0..3 {
        current.reply_id = format!("turn{index}");
        let mut push = |event| events.push_back(LiveSpeechEvent::Duplex(DuplexEvent::Reply {
            reply: current.clone(), seq: 1, input_frame: 0, opening: false, sample_rate: 48000, event,
        }));
        push(ReplyEvent::ReplyStarted);
        if index < 2 {
            push(ReplyEvent::Yield { reason: None });
            push(ReplyEvent::AudioEnd { frames: 0 });
            push(ReplyEvent::ReplyDone(ReplyReason::Interrupted));
            expected.push((current.clone(), DuplexCommand::InterruptOutput(0)));
            expected.push((current.clone(), DuplexCommand::ResumeOutput));
        } else {
            push(ReplyEvent::TextDelta("answer".into()));
            push(ReplyEvent::AudioEnd { frames: 0 });
            push(ReplyEvent::ReplyDone(ReplyReason::Final));
        }
    }
    duplex::drive(&native.stop, || Ok(Peer { events: Mutex::new(events), commands: &commands }),
        |tx, rx| native.stream(root.path(), from, 16000, tx, rx, || {
            if source.is_some() && !native.history().is_empty() {
                native.finish_input();
                source.take();
            }
            Ok(())
        })).unwrap();
    assert_eq!(commands.into_inner().unwrap(), expected);
    assert_eq!(native.history()[0].0.reply, current);
    assert_eq!(native.history()[0].1, "answer");
}

#[test]
fn yield_requires_valid_ack_and_open_input() {
    for case in ["bad_interrupt", "finish", "cancel", "closed", "bad_resume"] {
        let current = reply("talk", 8);
        let (native, block) = started(&current);
        pcm(&native, &current, 0, vec![7; 480]);
        native.next_output().unwrap().unwrap();
        native.control(&block, DuplexCommand::PlayedFrames(37)).unwrap();
        emit(&native, &current, ReplyEvent::Yield { reason: None }).unwrap();
        let mut state = native.active().unwrap();
        let (_, interrupt) = state.command().unwrap();
        assert_eq!(interrupt, DuplexCommand::InterruptOutput(37));
        let ack = ControlAck { reply: current.clone(), seq: 2, op: "interrupt_output".into(),
            played_frames: if case == "bad_interrupt" { 0 } else { 37 }, call_id: None };
        assert_eq!(state.acknowledge(interrupt, ack).is_err(), case == "bad_interrupt");
        assert!(state.command().is_none());
        drop(state);
        emit(&native, &current, ReplyEvent::AudioEnd { frames: 37 }).unwrap();
        assert!(native.active().unwrap().command().is_none());
        emit(&native, &current, ReplyEvent::ReplyDone(ReplyReason::Interrupted)).unwrap();
        match case {
            "finish" => native.finish_input(),
            "cancel" => {
                native.cancel();
                assert!(native.active().is_err());
                continue;
            }
            "closed" => native.active().unwrap().closed = true,
            "bad_resume" => {
                let (_, resume) = native.active().unwrap().command().unwrap();
                assert_eq!(resume, DuplexCommand::ResumeOutput);
                assert!(native.control(&block, DuplexCommand::ResumeOutput).is_err());
                let mut stale = reply("talk", 7);
                stale.reply_id = "second".into();
                let ack = ControlAck { reply: stale, seq: 3, op: "resume_output".into(),
                    played_frames: 0, call_id: None };
                assert!(native.active().unwrap().acknowledge(resume, ack).is_err());
                assert!(native.active().unwrap().expected.is_none());
            }
            "bad_interrupt" => {}
            _ => unreachable!(),
        }
        assert!(native.active().unwrap().command().is_none());
    }
}

#[test]
fn retry_and_timeout() {
    let native = Native::default();
    let mut input = Input::new(16000).unwrap();
    let (send, recv) = channel();
    send.send(vec![0.5; 160]).unwrap();
    input.pump(&native, &recv, |_| Ok(false)).unwrap();
    assert_eq!(input.pending, vec![16384; 160]);
    input.pump(&native, &recv, |frame| {
        assert_eq!(frame, &[16384; 160]);
        Ok(true)
    }).unwrap();
    assert!(input.pending.is_empty());
    send.send(vec![0.0; 160]).unwrap();
    input.blocked = Some(Instant::now() - Duration::from_secs(3));
    assert_eq!(input.pump(&native, &recv, |_| Ok(false)).unwrap_err(), "upload_timeout");
    let reply = reply("slow", 1);
    let (native, _) = started(&reply);
    for _ in 0..256 { emit(&native, &reply, ReplyEvent::TextDelta("x".into())).unwrap(); }
    assert_eq!(emit(&native, &reply, ReplyEvent::TextDelta("y".into())).unwrap_err(), "playback_backpressure");
}

#[test]
fn restart_rejects_stale_tool_and_ack() {
    let current = reply("new", 2);
    let (native, block) = started(&current);
    for stale in [reply("old", 2), reply("new", 1)] {
        emit(&native, &stale, ReplyEvent::TextDelta("late".into())).unwrap();
        assert!(native.next_output().unwrap().is_none());
        let ack = ControlAck { reply: stale, seq: 1, op: "played_frames".into(), played_frames: 1, call_id: None };
        assert!(native.active().unwrap().acknowledge(DuplexCommand::PlayedFrames(1), ack).is_err());
    }
    emit(&native, &current, ReplyEvent::ToolCall {
        call_id: "id".into(), name: "tool".into(), arguments: "{}".into(),
    }).unwrap();
    let result = |id: &str| DuplexCommand::ToolResult { call_id: id.into(), result: "ok".into() };
    assert!(native.control(&block, result("wrong")).is_err());
    native.control(&block, result("id")).unwrap();
    assert_eq!(native.active().unwrap().command(), Some((current, result("id"))));
    native.cancel();
    assert!(native.control(&block, result("id")).is_err());
    assert!(native.next_output().is_err());
}
