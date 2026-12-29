use super::tests::{admit, fixture, running};
use super::*;
use crate::engines::{audio8, profiles::Parameter, tts_host};
use acpp_server::VoiceRef;
use std::io::Write;
use std::net::TcpListener;
use std::sync::atomic::Ordering;
use std::time::Duration;

fn phrase() -> SpeechRequest {
    SpeechRequest {
        model: acpp::AUDIO8.into(), input: "Read this.".into(),
        voice_ref: Some(VoiceRef::Path("reader.wav".into())),
        reference_text: Some("Reader.".into()), language: Some("en".into()),
        options: Default::default(), stall: Duration::from_secs(2),
    }
}

#[test]
fn inherited_requests_share_one_loader_until_session_changes() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let (row, mut profile) = fixture(root);
    let mut project = crate::speech::from_text("Book", "Read this.", "Reader");
    project.settings.engine = acpp::AUDIO8.into();
    project.settings.one_voice = false;
    project.settings.params.model_profile = Some(profile.clone());
    let mut block = project.chapters[0].blocks[0].clone();
    let a = project.params_of(&block).model_profile.unwrap();
    profile.request.insert("seed".into(), Parameter::Integer(73));
    project.cast_params.insert(block.speaker.clone(), tts_host::Params {
        model_profile: Some(profile.clone()), ..Default::default()
    });
    let role = project.params_of(&block).model_profile.unwrap();
    profile.session.insert("incremental_streaming".into(), Parameter::Flag(false));
    block.params = Some(tts_host::Params { model_profile: Some(profile), ..Default::default() });
    let b = project.params_of(&block).model_profile.unwrap();
    project.settings.one_voice = true;
    assert_eq!(project.params_of(&block).model_profile.unwrap(), a);
    let key = |p: &ProfileSelection| p.model_key(acpp::AUDIO8).unwrap();
    assert_eq!(key(&a), key(&role));
    assert_ne!(key(&a), key(&b));
    let sessions = [&a, &role, &b, &a].map(|p| admit(root, &row, p).unwrap());
    assert_eq!(tts_host::profile_loads(root, &sessions).unwrap(), 3);
    let session = &sessions[0];
    let mut routes = [running(session)];
    super::super::describe(&mut routes);
    assert_eq!(routes[0]["profile_slug"], "delta_audio8");
    assert_eq!(routes[0]["profile_stage"], "tts");
    let mut handler = None;
    let cancel = AtomicBool::new(false);
    for (selection, seed) in [(&a, 42), (&role, 73)] {
        let req = session.prepare(routes[0].clone(), selection, &cancel, &mut handler, phrase()).unwrap();
        assert_eq!(req.input, "Read this.");
        assert_eq!(req.reference_text.as_deref(), Some("Reader."));
        assert!(matches!(&req.voice_ref, Some(VoiceRef::Path(path)) if path == Path::new("reader.wav")));
        assert_eq!(json!(req.options), json!({"seed": seed}));
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let pcm = std::thread::scope(|scope| {
            scope.spawn(|| {
                let (mut socket, _, _) = acpp::tests::receive(&listener);
                let body = json!({"data":[{"id":"audio8","params":[{"name":"stream_chunk_frames"}]}]}).to_string();
                write!(socket, "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n{body}", body.len()).unwrap();
            });
            audio8::render(44100, &cancel, &mut |_| {}, |emit| {
                audio8::request(&base, req.clone(), &cancel, emit, |payload, delta| {
                    assert_eq!(json!(payload.options), json!({"seed":seed,"stream_chunk_frames":8}));
                    delta(&[0.25; 2080]);
                    Ok(2080)
                })
            }).unwrap()
        });
        assert_eq!(pcm, vec![0.25; 32]);
    }
    assert!(session.prepare(running(session), &b, &cancel, &mut handler, phrase()).is_err());
}

#[test]
fn stale_cancelled_or_unreferenced_requests_do_not_reach_transport() {
    let dir = tempfile::tempdir().unwrap();
    let (row, selection) = fixture(dir.path());
    let session = admit(dir.path(), &row, &selection).unwrap();
    let stop = AtomicBool::new(true);
    let mut handler = None;
    let mut prepare = |row, req| session.prepare(row, &selection, &stop, &mut handler, req);
    assert_eq!(prepare(running(&session), phrase()).err().as_deref(), Some(crate::jobs::CANCELLED));
    stop.store(false, Ordering::SeqCst);
    for field in ["generation", "release_id", "protocol", "abi", "mode"] {
        let mut changed = running(&session);
        changed[field] = "other".into();
        assert!(prepare(changed, phrase()).is_err());
    }
    let mut missing = phrase();
    missing.voice_ref = None;
    assert_eq!(prepare(running(&session), missing).err().as_deref(), Some("reference_text_required"));
    let mut blank = phrase();
    blank.reference_text = Some(" ".into());
    assert!(prepare(running(&session), blank).is_err());
    assert!(prepare(running(&session), phrase()).is_ok());
}
