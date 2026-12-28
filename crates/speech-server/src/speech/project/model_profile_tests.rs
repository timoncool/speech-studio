use super::*;
use crate::engines::{audio8, profiles};

pub(in crate::speech) fn params(seed: u64) -> Params {
    let mut route = crate::components::capabilities::route(
        "audio.cpp", "audio8_tts", audio8::ENGINE, "tts", acpp_server::Mode::Streaming, false,
    );
    route["planned_backend"] = "cpu".into();
    serde_json::from_value(json!({"model_profile": {
        "route_id": profiles::route_id(&route),
        "session": {"incremental_streaming": true},
        "request": {"stream_chunk_frames": 8, "seed": seed}
    }})).unwrap()
}

#[test]
fn reopen_clear_and_restore_whole_overrides() {
    let dir = tempfile::tempdir().unwrap();
    let pid = new_id();
    let mut book = from_lines("Book", "First.\nSecond.", "Reader");
    book.settings.engine = audio8::ENGINE.into();
    book.settings.params = params(1);
    book.cast_params.insert("Reader".into(), params(2));
    book.chapters[0].blocks[0].params = Some(params(3));
    let reopen = |book: &SpeechProject| {
        crate::speech::save(dir.path(), &pid, book).unwrap();
        crate::speech::load(dir.path(), &pid).unwrap()
    };
    let original = reopen(&book);
    let effective = |p: &SpeechProject| p.blocks().map(|b| p.params_of(b).clone()).collect::<Vec<_>>();
    assert_eq!(effective(&original), [params(3), params(2)]);
    book.chapters[0].blocks[0].params = Some(Params::default());
    assert_eq!(effective(&reopen(&book)), [Params::default(), params(2)]);
    book.chapters[0].blocks[0].params = None;
    assert_eq!(effective(&reopen(&book)), [params(2), params(2)]);
    book.cast_params.clear();
    assert_eq!(effective(&reopen(&book)), [params(1), params(1)]);
    let mut restored = reopen(&original);
    assert_eq!(effective(&restored), effective(&original));
    restored.settings.one_voice = true;
    assert_eq!(effective(&reopen(&restored)), [params(1), params(1)]);
}

#[test]
fn invalid_data_cannot_replace_the_saved_profile() {
    let dir = tempfile::tempdir().unwrap();
    let pid = new_id();
    let mut book = from_text("Book", "Hello.", "Reader");
    book.settings.engine = audio8::ENGINE.into();
    book.settings.params = params(1);
    crate::speech::save(dir.path(), &pid, &book).unwrap();
    for (key, value) in [
        ("route_id", json!("C:/secret")), ("targetId", json!("/tmp/voice")),
        ("resource", json!("token")), ("session", json!({"seed":1})),
        ("request", json!({"stream_chunk_frames":9})), ("request", json!({"weights":1})),
    ] {
        let mut data = serde_json::to_value(params(2)).unwrap();
        data["model_profile"][key] = value;
        let invalid: Params = serde_json::from_value(data).unwrap();
        assert!(invalid.checked().is_err());
        book.chapters[0].blocks[0].params = Some(invalid);
        assert!(crate::speech::save(dir.path(), &pid, &book).is_err());
    }
    book.chapters[0].blocks[0].params = None;
    book.settings.engine = "higgs".into();
    assert!(crate::speech::save(dir.path(), &pid, &book).is_err());
    let saved = crate::speech::load(dir.path(), &pid).unwrap();
    assert_eq!(saved.settings.params, params(1));
    assert!(saved.chapters[0].blocks[0].params.is_none());
    assert!(serde_json::from_value::<Params>(json!({"model_profile":{"route_id":"x","audio":[1]}})).is_err());
}

#[test]
fn absent_profile_is_not_serialized() {
    let p: Params = serde_json::from_str("{}").unwrap();
    assert_eq!(p, Params::default());
    assert!(serde_json::to_value(p).unwrap().get("model_profile").is_none());
    let book = SpeechProject::default();
    let b = Block { text: "Hello.".into(), ..Default::default() };
    let previous = blake3::hash(b"speech-key-v2\x1fHello.\x1f\x1fvoice\x1fhiggs\x1f1|50|0.95|0|random|12\x1fauto\x1f");
    assert_eq!(indexed_key(&book, &b, "voice", "higgs", 12.0, "", None), previous.to_hex()[..20]);
}
