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
