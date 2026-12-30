use super::super::*;
use super::{Dispatcher, Pending};

const TAGS: &str = r#"{"topic":"tags"}"#;

fn emit(native: &Native, reply: &DuplexReply, event: ReplyEvent) -> Result<(), String> {
    native.active()?.event(DuplexEvent::Reply {
        reply: reply.clone(), seq: 1, input_frame: 160, opening: false, sample_rate: 48000, event,
    })
}

fn start(root: &Path) -> (Native, NativeBlock) {
    let native = Native::default();
    let reply = DuplexReply {
        session: DuplexSession { session_id: "session".into(), epoch: 3 },
        reply_id: "first".into(),
    };
    native.active().unwrap().tools = Some(Dispatcher(Some((tokio::runtime::Handle::current(), root.into()))));
    native.active().unwrap().event(DuplexEvent::SessionStarted(reply.session.clone())).unwrap();
    emit(&native, &reply, ReplyEvent::ReplyStarted).unwrap();
    let (block, NativeOutput::Start) = native.next_output().unwrap().unwrap() else { panic!() };
    (native, block)
}

fn call(id: &str, name: &str, arguments: &str) -> ReplyEvent {
    ReplyEvent::ToolCall { call_id: id.into(), name: name.into(), arguments: arguments.into() }
}

async fn result(native: &Native, reply: &DuplexReply, id: &str) -> String {
    let (target, command) = tokio::time::timeout(Duration::from_secs(7), async {
        loop {
            if let Some(command) = native.active().unwrap().command() { break command; }
            tokio::task::yield_now().await;
        }
    }).await.unwrap();
    assert_eq!(&target, reply);
    let DuplexCommand::ToolResult { call_id, result } = &command else { panic!() };
    assert_eq!(call_id, id);
    assert!(result.len() <= 4096);
    let ack = ControlAck {
        reply: target, seq: 1, op: "tool_result".into(), played_frames: 0, call_id: Some(id.into()),
    };
    native.active().unwrap().acknowledge(command.clone(), ack).unwrap();
    assert!(native.active().unwrap().command().is_none());
    assert!(native.next_output().unwrap().is_none());
    assert!(native.history().is_empty());
    result.clone()
}

#[tokio::test]
async fn guide_returns_once_while_input_flows() {
    let root = tempfile::tempdir().unwrap();
    std::fs::write(root.path().join("mcp-profiles.json"), br#"{"version":1,"default":"desk","custom":[
        {"id":"desk","base":"full","tools":["studio_guide"],"instructions":"Read guides."}
    ]}"#).unwrap();
    let (native, block) = start(root.path());
    let reply = &block.reply;
    let guide = || call("a", "studio_guide", TAGS);
    let mut foreign = reply.clone();
    foreign.session.session_id = "foreign".into();
    let mut expired = reply.clone();
    expired.session.epoch -= 1;
    let mut previous = reply.clone();
    previous.reply_id = "old".into();
    for other in [foreign, expired, previous] {
        emit(&native, &other, guide()).unwrap();
        assert!(native.active().unwrap().current.as_ref().unwrap().call.is_none());
    }
    emit(&native, reply, guide()).unwrap();
    assert!(emit(&native, reply, guide()).is_err());
    assert!(native.control(&block, DuplexCommand::ToolResult { call_id: "a".into(), result: "fake".into() }).is_err());
    let (send, from) = std::sync::mpsc::channel();
    send.send(vec![0.5; 160]).unwrap();
    let mut count = 0;
    assert!(!Input::new(16000).unwrap().pump(&native, &from, |pcm| {
        count += pcm.len();
        Ok(true)
    }).unwrap());
    assert_eq!(count, 160);
    assert!(result(&native, reply, "a").await.contains("Expression tags"));
    assert!(emit(&native, reply, guide()).is_err());
    emit(&native, reply, call("b", "studio_guide", r#"{"topic":"unknown"}"#)).unwrap();
    assert_eq!(result(&native, reply, "b").await, "Error: invalid_arguments");
}

#[tokio::test]
async fn denies_actions_bad_fields_and_unselected_tools() {
    let root = tempfile::tempdir().unwrap();
    let (native, block) = start(root.path());
    let reply = &block.reply;
    for (id, name, args, reason) in [
        ("1", "studio_guide", TAGS, "tool_denied"),
        ("2", "project_update", "{}", "tool_denied"),
        ("3", "studio_batch", r#"{"calls":[{"name":"openai_api_key_create"}]}"#, "tool_denied"),
        ("4", "unknown", "secret", "tool_denied"),
        ("5", "studio_guide", r#"{"topic":"tags","extra":"secret"}"#, "invalid_arguments"),
        ("6", "studio_guide", r#"{"topic":"tags","topic":"ipa"}"#, "invalid_arguments"),
        ("7", "studio_guide", r#"["tags"]"#, "invalid_arguments"),
        ("8", "studio_guide", "raw text", "invalid_arguments"),
    ] {
        emit(&native, reply, call(id, name, args)).unwrap();
        assert_eq!(result(&native, reply, id).await, format!("Error: {reason}"));
    }
    std::fs::write(root.path().join("mcp-profiles.json"), br#"{"version":1,"default":"live","custom":[]}"#).unwrap();
    emit(&native, reply, call("9", "studio_guide", TAGS)).unwrap();
    assert_eq!(result(&native, reply, "9").await, "Error: tool_denied");
    native.active().unwrap().tools = Some(Dispatcher(None));
    emit(&native, reply, call("10", "studio_guide", TAGS)).unwrap();
    assert_eq!(result(&native, reply, "10").await, "Error: tools_disabled");
}

#[tokio::test]
async fn expiry_interrupt_and_close_drop_pending_results() {
    let root = tempfile::tempdir().unwrap();
    let (native, block) = start(root.path());
    let reply = &block.reply;
    emit(&native, reply, call("a", "studio_guide", TAGS)).unwrap();
    {
        let mut state = native.active().unwrap();
        let pending = &mut state.current.as_mut().unwrap().pending;
        let Some(Pending::Running { deadline, .. }) = pending else { panic!() };
        *deadline = Instant::now();
    }
    assert_eq!(result(&native, reply, "a").await, "Error: tool_timeout");
    emit(&native, reply, call("b", "studio_guide", TAGS)).unwrap();
    native.control(&block, DuplexCommand::InterruptOutput(0)).unwrap();
    assert_eq!(native.active().unwrap().command(), Some((reply.clone(), DuplexCommand::InterruptOutput(0))));
    assert!(native.active().unwrap().current.as_ref().unwrap().pending.is_none());
    emit(&native, reply, ReplyEvent::AudioEnd { frames: 0 }).unwrap();
    emit(&native, reply, ReplyEvent::ReplyDone(ReplyReason::Interrupted)).unwrap();
    native.control(&block, DuplexCommand::ResumeOutput).unwrap();
    let (_, resume) = native.active().unwrap().command().unwrap();
    let mut next = reply.clone();
    next.reply_id = "second".into();
    native.active().unwrap().acknowledge(resume, ControlAck {
        reply: next.clone(), seq: 3, op: "resume_output".into(), played_frames: 0, call_id: None,
    }).unwrap();
    emit(&native, &next, ReplyEvent::ReplyStarted).unwrap();
    while native.next_output().unwrap().is_some() {}
    emit(&native, reply, call("late", "studio_guide", TAGS)).unwrap();
    emit(&native, &next, call("new", "unknown", "{}")).unwrap();
    assert_eq!(result(&native, &next, "new").await, "Error: tool_denied");
    let (second, block) = start(root.path());
    emit(&second, &block.reply, call("a", "studio_guide", TAGS)).unwrap();
    second.finish_input();
    assert!(second.active().unwrap().command().is_none());
    second.cancel();
    assert!(emit(&second, &block.reply, call("b", "studio_guide", TAGS)).is_err());
}
