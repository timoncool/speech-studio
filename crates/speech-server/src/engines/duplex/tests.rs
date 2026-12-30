use super::*;
use acpp_server::{Mode, ReplyReason};
use serde_json::json;
use std::collections::VecDeque;
use std::sync::{Arc, Mutex, atomic::AtomicUsize};

fn reply() -> DuplexReply {
    DuplexReply {
        session: DuplexSession { session_id: "0123456789abcdef0123456789abcdef".into(), epoch: 9 },
        reply_id: "one".into(),
    }
}

fn delta(seq: u64, event: ReplyEvent) -> LiveSpeechEvent {
    LiveSpeechEvent::Duplex(DuplexEvent::Reply {
        reply: reply(), seq, input_frame: 160, opening: false, sample_rate: 48000, event,
    })
}

#[derive(Default)]
struct Peer {
    events: Mutex<VecDeque<LiveSpeechEvent>>,
    pcm: Mutex<Vec<i16>>,
    full: AtomicBool,
    eof: AtomicBool,
    reading: AtomicBool,
    cancelled: AtomicUsize,
    released: AtomicUsize,
    controls: AtomicUsize,
    oom: AtomicBool,
}

struct Fake(Arc<Peer>);

impl Drop for Fake {
    fn drop(&mut self) {
        self.0.released.fetch_add(1, Ordering::SeqCst);
    }
}

impl Client for Fake {
    fn feed(&self, pcm: &[i16]) -> Result<bool, AcppError> {
        assert!(!self.0.eof.load(Ordering::SeqCst));
        if self.0.full.swap(true, Ordering::SeqCst) { return Ok(false); }
        let mut recorded = self.0.pcm.lock().unwrap();
        if recorded.is_empty() {
            self.0.events.lock().unwrap().extend([
                LiveSpeechEvent::Duplex(DuplexEvent::SessionStarted(reply().session)),
                delta(1, ReplyEvent::ReplyStarted),
                delta(2, ReplyEvent::TextDelta("response".into())),
                delta(3, ReplyEvent::AudioDelta { frame_index: 0, samples: vec![i16::MIN, i16::MAX] }),
            ]);
        }
        recorded.extend_from_slice(pcm);
        Ok(true)
    }

    fn finish(&self) -> Result<(), AcppError> {
        assert!(!self.0.eof.swap(true, Ordering::SeqCst));
        self.0.events.lock().unwrap().extend([
            delta(4, ReplyEvent::AudioEnd { frames: 2 }),
            delta(5, ReplyEvent::ReplyDone(ReplyReason::Final)),
            LiveSpeechEvent::TextDone("response".into()),
            LiveSpeechEvent::AudioDone { timing: Some(json!({"ms":10})) },
            LiveSpeechEvent::Done,
        ]);
        Ok(())
    }

    fn next(&self, timeout: Duration) -> Result<Option<LiveSpeechEvent>, AcppError> {
        if self.0.oom.load(Ordering::SeqCst) {
            return Err(AcppError::Protocol("cudaMalloc failed".into()));
        }
        self.0.reading.store(true, Ordering::SeqCst);
        self.0.full.store(false, Ordering::SeqCst);
        let event = self.0.events.lock().unwrap().pop_front();
        if event.is_none() { std::thread::sleep(timeout); }
        Ok(event)
    }

    fn control(&self, target: &DuplexReply, command: DuplexCommand) -> Result<ControlAck, AcppError> {
        let seq = self.0.controls.fetch_add(1, Ordering::SeqCst) as u64 + 1;
        let (op, call_id) = match command {
            DuplexCommand::PlayedFrames(2) => ("played_frames", None),
            DuplexCommand::ToolResult { call_id, result } if result == "yes" => ("tool_result", Some(call_id)),
            other => panic!("{other:?}"),
        };
        Ok(ControlAck { reply: target.clone(), seq, op: op.into(), played_frames: 2, call_id })
    }

    fn cancel(&self) { self.0.cancelled.fetch_add(1, Ordering::SeqCst); }
}

#[test]
fn early_delta() {
    let peer = Arc::new(Peer::default());
    let result = drive(&AtomicBool::new(false), || Ok(Fake(peer.clone())), |tx, rx| {
        assert_eq!(rx.next_event(Duration::ZERO)?, None);
        let first = [i16::MIN, -1, 0, i16::MAX].repeat(40);
        assert!(tx.feed(&first)?);
        for _ in 0..2 { assert!(rx.next_event(Duration::ZERO)?.is_some()); }
        assert_eq!(rx.next_event(Duration::ZERO)?, Some(delta(2, ReplyEvent::TextDelta("response".into()))));
        assert!(!peer.eof.load(Ordering::SeqCst));
        std::thread::scope(|scope| {
            let producer = scope.spawn(|| tx.feed(&[42; 160]));
            assert_eq!(rx.next_event(Duration::ZERO).unwrap(),
                Some(delta(3, ReplyEvent::AudioDelta { frame_index: 0, samples: vec![i16::MIN, i16::MAX] })));
            assert!(producer.join().unwrap().unwrap());
        });
        assert_eq!(*peer.pcm.lock().unwrap(), [first, vec![42; 160]].concat());
        let mut stale = reply();
        stale.session.epoch -= 1;
        assert_eq!(rx.control(&stale, DuplexCommand::PlayedFrames(2)).unwrap_err(), "stale_reply");
        assert_eq!(rx.control(&reply(), DuplexCommand::PlayedFrames(2))?.seq, 1);
        tx.finish_input()?;
        assert!(tx.feed(&[1]).is_err());
        for _ in 0..4 { assert!(rx.next_event(Duration::ZERO)?.is_some()); }
        assert_eq!(rx.next_event(Duration::ZERO)?, Some(LiveSpeechEvent::Done));
        Ok(320)
    }).unwrap();
    assert_eq!(result, 320);
    assert_eq!(peer.cancelled.load(Ordering::SeqCst), 0);
    assert_eq!(peer.released.load(Ordering::SeqCst), 1);
}

#[test]
fn tool_result() {
    let peer = Arc::new(Peer::default());
    let result = drive(&AtomicBool::new(false), || Ok(Fake(peer.clone())), |tx, rx| {
        assert!(tx.feed(&[0; 160])?);
        peer.events.lock().unwrap().push_back(delta(4, ReplyEvent::ToolCall {
            call_id: "call".into(), name: "confirm".into(), arguments: "{}".into(),
        }));
        for _ in 0..4 { assert!(rx.next_event(Duration::ZERO)?.is_some()); }
        rx.control(&reply(), DuplexCommand::PlayedFrames(2))?;
        let Some(LiveSpeechEvent::Duplex(DuplexEvent::Reply {
            reply, event: ReplyEvent::ToolCall { call_id, .. }, ..
        })) = rx.next_event(Duration::ZERO)? else { panic!("expected tool call") };
        let ack = rx.control(&reply, DuplexCommand::ToolResult { call_id, result: "yes".into() })?;
        assert_eq!(ack.call_id.as_deref(), Some("call"));
        assert_eq!(ack.seq, 2);
        Ok(())
    });
    assert_eq!(result.unwrap_err(), "incomplete_session");
    assert_eq!(peer.cancelled.load(Ordering::SeqCst), 1);
}

#[test]
fn backpressure() {
    let peer = Arc::new(Peer::default());
    let error = drive(&AtomicBool::new(false), || Ok(Fake(peer.clone())), |tx, rx| {
        assert!(tx.feed(&[0; 32769]).is_err());
        assert!(tx.feed(&[1; 32768])?);
        for _ in 0..10 { assert!(!tx.feed(&[2, 3])?); }
        assert!(rx.next_event(Duration::ZERO)?.is_some());
        assert!(tx.feed(&[2, 3])?);
        assert_eq!(&peer.pcm.lock().unwrap()[32768..], &[2, 3]);
        tx.cancel();
        Ok(())
    }).unwrap_err();
    assert_eq!(error, crate::jobs::CANCELLED);
    assert_eq!(peer.cancelled.load(Ordering::SeqCst), 1);
}

#[test]
fn cancel_reserve() {
    let key = "duplex-test-reserve";
    let held = acpp::one_at_a_time(key);
    let stop = AtomicBool::new(false);
    std::thread::scope(|scope| {
        let waiting = scope.spawn(|| acpp::one_at_a_time_or_cancel(key, &stop).map(drop));
        std::thread::sleep(Duration::from_millis(20));
        stop.store(true, Ordering::SeqCst);
        assert_eq!(waiting.join().unwrap().unwrap_err(), crate::jobs::CANCELLED);
    });
    drop(held);
    assert!(acpp::try_one_at_a_time(key).is_some());
}

#[test]
fn cancel_open_read() {
    for opening in [true, false] {
        let peer = Arc::new(Peer::default());
        let stop = AtomicBool::new(false);
        let result = std::thread::scope(|scope| {
            if !opening {
                scope.spawn(|| {
                    let start = Instant::now();
                    while !peer.reading.load(Ordering::SeqCst) {
                        assert!(start.elapsed() < Duration::from_secs(2));
                        std::thread::yield_now();
                    }
                    stop.store(true, Ordering::SeqCst);
                });
            }
            drive(&stop, || {
                if opening { stop.store(true, Ordering::SeqCst); }
                Ok(Fake(peer.clone()))
            }, |_, rx| {
                assert!(!opening);
                rx.next_event(Duration::from_secs(3))
            })
        });
        assert_eq!(result.unwrap_err(), crate::jobs::CANCELLED);
        assert_eq!(peer.cancelled.load(Ordering::SeqCst), 1);
        assert_eq!(peer.released.load(Ordering::SeqCst), 1);
    }
}

#[test]
fn oom_retry() {
    for oom in [true, false] {
        let peer = Arc::new(Peer::default());
        peer.oom.store(oom, Ordering::SeqCst);
        let key = "duplex-test-retry";
        let stop = AtomicBool::new(false);
        let held = acpp::try_one_at_a_time(key).unwrap();
        let result = drive(&stop, || Ok(Fake(peer.clone())), |tx, rx| {
            assert!(tx.feed(&[0; 160])?);
            tx.finish_input()?;
            for _ in 0..9 {
                if rx.next_event(Duration::ZERO)? == Some(LiveSpeechEvent::Done) { break; }
            }
            Ok(())
        });
        drop(held);
        if oom { assert!(result.unwrap_err().starts_with("out_of_memory")); } else { result.unwrap(); }
        assert_eq!(peer.released.load(Ordering::SeqCst), 1);
        assert_eq!(peer.cancelled.load(Ordering::SeqCst), usize::from(oom));
    }
}

#[test]
fn old_server() {
    use speech_setup::package_catalogue::{Extract, FileEntry, Root};
    let folder = tempfile::tempdir().unwrap();
    let root = folder.path();
    let mut voice = hound::WavWriter::create(root.join("voice.wav"), hound::WavSpec {
        channels: 1, sample_rate: 16000, bits_per_sample: 16, sample_format: hound::SampleFormat::Int,
    }).unwrap();
    voice.write_sample(1i16).unwrap();
    voice.finalize().unwrap();
    let pin = |name: &str, role: &str| {
        let bytes = std::fs::read(root.join(name)).unwrap();
        FileEntry {
            file_id: role.into(), role: role.into(), root: Root::Models, path: format!("amphionlive/{name}"),
            bytes: bytes.len() as u64, sha256: Sha256::digest(bytes).iter().map(|b| format!("{b:02x}")).collect(),
            url: String::new(), mirrors: vec![], extract: Extract::None, contents: vec![], marker: None,
        }
    };
    let mut files = vec![pin("voice.wav", "voice")];
    for role in ["thinker", "perception", "talker", "frontend"] {
        std::fs::create_dir(root.join(role)).unwrap();
        let name = format!("{role}/data");
        std::fs::write(root.join(&name), role.as_bytes()).unwrap();
        files.push(pin(&name, role));
    }
    let members: Vec<_> = files.iter().map(|f| json!({
        "path":f.path.strip_prefix("amphionlive/").unwrap(),"bytes":f.bytes,"sha256":f.sha256
    })).collect();
    let bundle = "amphionlive.bundle.json";
    std::fs::write(root.join(bundle), json!({
        "schema_version":1,"family":amphion::UNIT,"thinker_root":"thinker","talker_root":"talker",
        "perception_root":"perception","frontend_contract":"frontend/data","voice_ref":"voice.wav",
        "revisions":{"thinker":"1","perception":"2","talker":"3"},"files":members
    }).to_string()).unwrap();
    files.push(pin(bundle, "bundle"));
    let entry = ModelEntry {
        id: "generation".into(), family: amphion::UNIT.into(), path: root.join(bundle),
        task: "s2s".into(), mode: Mode::Streaming, load_options: Default::default(),
        session_options: Default::default(), default_request_options: Default::default(),
        busy_timeout_ms: None, output_rate: Some(48000),
    };
    let profile = model(&entry, &files, &AtomicBool::new(false)).unwrap();
    assert_eq!((profile.profile().input_rate(), profile.profile().output_rate()), (16000, 48000));
    std::fs::write(root.join("talker/data"), b"broken").unwrap();
    assert!(model(&entry, &files, &AtomicBool::new(false)).is_err());
    let entry = profile.entry().clone();
    let config = acpp::config(root, vec![entry.clone()], Build::Cuda13);
    let health = json!({"backend":"cuda"});
    let mut spec = json!({"data":[{"id":entry.id,"family":amphion::UNIT,"task":"s2s","mode":"streaming","params":[]}]});
    check_spec(&config, &entry, &health, &spec).unwrap();
    assert!(check_spec(&config, &entry, &json!({"backend":"cpu"}), &spec).is_err());
    spec["data"][0]["params"] = json!(["unknown"]);
    assert!(check_spec(&config, &entry, &health, &spec).is_err());
    assert!(check_spec(&config, &entry, &health, &json!({"data":[]})).is_err());
    let peer = Arc::new(Peer::default());
    peer.events.lock().unwrap().push_back(LiveSpeechEvent::TextDelta("legacy".into()));
    let error = drive(&AtomicBool::new(false), || Ok(Fake(peer)), |_, rx| rx.next_event(Duration::ZERO)).unwrap_err();
    assert!(error.starts_with("missing_contract"));
}

#[test]
fn no_release() {
    let root = Path::new(".");
    let outcome = run::<()>(root, root, Build::Cuda13, None, &AtomicBool::new(false), |_, _| unreachable!());
    let value = serde_json::to_value(outcome).unwrap();
    assert_eq!(value["result"], Value::Null);
    assert_eq!(value["reason_code"], "missing_release");
}
