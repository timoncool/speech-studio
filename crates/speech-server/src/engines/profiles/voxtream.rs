use super::{slots::{Cancel, Check, Handler, Registration, Route, Session, Tts, Unit}, Fields};
use acpp_server::{Mode, SpeechRequest, VoiceRef};
use serde_json::{json, Value};

const MODEL: &str = "voxtream3";
const TEXT: [&str; 12] = ["en", "es", "it", "tr", "de", "nl", "hu", "hi", "cs", "fr", "cmn", "ja"];

fn verify(row: &Value) -> Check<()> {
    if row["release_id"].is_null() && row["protocol"].is_null() && row["abi"].is_null() {
        Err("missing_release")
    } else {
        Err("unverified_route")
    }
}

pub(super) fn register() -> Vec<Registration> {
    vec![Registration {
        route: Route { engine: "audio.cpp", family: MODEL, model: MODEL, task: "tts", mode: Mode::Streaming },
        unit: Unit::Unavailable, protocol: "", abi: "", verify,
        handler: Handler::Tts(|profile, cancelled| {
            if cancelled() { return Err("cancelled"); }
            verify(&profile.binding)?;
            Ok(Box::new(Words::default()))
        }),
    }]
}

pub(super) fn candidate() -> Value {
    let mut row = crate::components::capabilities::route("audio.cpp", MODEL, MODEL, "tts", Mode::Streaming, false);
    row["reason"] = "missing_release".into();
    row["targets"] = json!([]);
    row["languages"] = Value::Null;
    row["profile_params"] = rules();
    row
}

fn rules() -> Value {
    json!({"session":{}, "request":{
        "guidance_scale":{"type":"number","minimum":0},
        "acoustic_guidance_scale":{"type":"number","minimum":0},
        "mog_guidance_scale":{"type":"number","minimum":0},
        "speaking_rate":{"type":"number","minimum":0},
        "normalize_reference":{"type":"boolean"},
        "duration_sec":{"type":"number","minimum":0,"maximum":300},
        "seed":{"type":"integer","minimum":0,"maximum":u32::MAX},
        "temperature":{"type":"number","minimum":0},
        "top_k":{"type":"integer","minimum":1},
        "top_p":{"type":"number","minimum":0,"maximum":1}
    }})
}

fn reference(bytes: &[u8], cancelled: Cancel<'_>) -> Check<()> {
    let mut wav = hound::WavReader::new(std::io::Cursor::new(bytes)).map_err(|_| "invalid_reference")?;
    let spec = wav.spec();
    let per_second = u64::from(spec.channels) * u64::from(spec.sample_rate);
    if per_second == 0 { return Err("invalid_reference"); }
    let mut count = 0;
    loop {
        if count % 4096 == 0 && cancelled() { return Err("cancelled"); }
        let valid = match spec.sample_format {
            hound::SampleFormat::Float => wav.samples::<f32>().next().map(|s| s.is_ok_and(f32::is_finite)),
            hound::SampleFormat::Int => wav.samples::<i32>().next().map(|s| s.is_ok()),
        };
        match valid {
            None => break,
            Some(false) => return Err("invalid_reference"),
            Some(true) => count += 1,
        }
        if count > 30 * per_second { return Err("reference_duration"); }
    }
    if count < per_second { return Err("reference_duration"); }
    Ok(())
}

#[derive(Default)]
struct Words {
    russian_ipa: Option<fn(&str) -> Check<String>>,
}

impl Session<Tts> for Words {
    fn process(&mut self, (mut request, fields): (SpeechRequest, Fields), cancelled: Cancel<'_>)
        -> Check<SpeechRequest>
    {
        if cancelled() { return Err("cancelled"); }
        if request.model != MODEL { return Err("route_changed"); }
        if !request.options.is_empty() || request.reference_text.is_some() { return Err("invalid_parameter"); }
        super::validate(&fields, &rules()["request"], "unknown_request_parameter")?;
        let Some(VoiceRef::Wav(bytes)) = &request.voice_ref else { return Err("reference_required") };
        reference(bytes, cancelled)?;
        let language = request.language.as_deref().ok_or("language_required")?;
        let language = if language == "zh" { "cmn" } else { language };
        let russian = language == "ru";
        let cyrillic = |c: char| matches!(c, '\u{0400}'..='\u{052f}' | '\u{1c80}'..='\u{1c8f}' | '\u{a640}'..='\u{a69f}');
        if !russian && (!TEXT.contains(&language) || request.input.chars().any(cyrillic)) {
            return Err("missing_contract");
        }
        request.language = Some(language.into());
        let mut root = String::new();
        let mut phonemes = Vec::new();
        for token in request.input.split_whitespace() {
            if cancelled() { return Err("cancelled"); }
            if token.chars().any(char::is_control) { return Err("invalid_word"); }
            if russian {
                let ipa = self.russian_ipa.ok_or("missing_contract")?(token)?;
                if ipa.split('|').any(str::is_empty)
                    || ipa.chars().any(|c| c.is_control() || c.is_whitespace() || cyrillic(c))
                {
                    return Err("invalid_phonemes");
                }
                phonemes.push(ipa);
            }
            if !root.is_empty() { root.push(' '); }
            root.push_str(token);
        }
        if root.is_empty() { return Err("invalid_word"); }
        request.input = root;
        if russian { request.options.insert("phonemes".into(), json!(phonemes)); }
        for (key, value) in fields {
            request.options.insert(key, json!(value));
        }
        Ok(request)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engines::profiles::{self, slots, synthesis, ProfileSelection};
    use std::{cell::Cell, time::Duration};

    fn phrase() -> SpeechRequest {
        SpeechRequest {
            model: MODEL.into(), input: "  déjà\t  vu\u{3000}à Paris  ".into(),
            language: Some("fr".into()), reference_text: None,
            voice_ref: Some(VoiceRef::Wav(crate::audio::wavio::encode_wav(&[0.25; 8000], 8000, 1))),
            options: Default::default(), stall: Duration::from_secs(5),
        }
    }

    fn choice(request: Value) -> ProfileSelection {
        serde_json::from_value(json!({"route_id":profiles::route_id(&candidate()),"request":request})).unwrap()
    }

    #[test]
    fn inventory_and_resolver_refuse_unverified_releases() {
        let root = tempfile::tempdir().unwrap();
        let mut rows = vec![crate::components::capabilities::route(
            "audio.cpp", "audio8_tts", "audio8", "tts", Mode::Streaming, false,
        )];
        profiles::describe(rows.as_mut_slice());
        let neighbor = rows[0].clone();
        profiles::describe(&mut rows);
        profiles::describe(&mut rows);
        assert_eq!(neighbor, rows[0]);
        let mut caps = json!({"schema":1,"routes":rows});
        profiles::packages::publish(root.path(), root.path(), &mut caps);
        let rows = caps["routes"].as_array().unwrap();
        let selection = choice(json!({}));
        let row = rows.iter().find(|r| r["route_id"] == selection.route_id).unwrap();
        assert_eq!(slots::speech_slug(row), Ok("voxtream"));
        assert_eq!(row["profile_slug"], "voxtream");
        assert_eq!(row["selection_reason"], "missing_release");
        assert_eq!(row["selectable"], false);
        assert_eq!(row["packages"], json!([]));
        for key in ["protocol", "abi", "release_id", "generation", "languages", "actual_device"] {
            assert!(row[key].is_null());
        }
        assert_eq!(profiles::resolve(rows, &selection, None).unwrap_err(), "missing_release");
        assert_eq!(slots::resolve::<Tts>("voxtream", rows, &selection, None).err(), Some("missing_release"));
        let mut foreign = row.clone();
        foreign["release_id"] = "other".into();
        assert_eq!(profiles::resolve(&[foreign.clone()], &selection, None).unwrap_err(), "unverified_route");
        foreign["task"] = "asr".into();
        assert!(slots::speech_slug(&foreign).is_err());
        assert!(slots::resolve::<Tts>("voxtream", &[foreign], &selection, None).is_err());
        for engine in [MODEL, "audio8"] {
            let reason = synthesis::Session::capture(root.path(), root.path(), engine, &selection).unwrap_err();
            assert_eq!(reason, if engine == MODEL { "missing_release" } else { "route_changed" });
        }
    }

    #[tokio::test]
    async fn models_select_cannot_install_a_foreign_release_through_http() {
        use crate::app::agent;
        let root = tempfile::tempdir().unwrap();
        let api = crate::build_router(crate::AppState::new(root.path()));
        let tool = agent::tools().iter().find(|tool| tool.name == "models_select").unwrap();
        let args = json!({"route_id":choice(json!({})).route_id, "release_id":"other"});
        let error = crate::listening::TEST_LISTEN_API.scope(api, agent::run_for_agent(tool, &args)).await.err().unwrap();
        assert_eq!(serde_json::from_str::<Value>(&error).unwrap()["code"], "missing_release");
    }

    #[test]
    fn reference_duration_counts_decoded_frames_and_refuses_paths() {
        for frames in [7999, 8000, 240000, 240001] {
            let mut wav = crate::audio::wavio::encode_wav(&vec![0.25; frames * 2], 8000, 2);
            assert_eq!(reference(&wav, &|| false).is_ok(), (8000..=240000).contains(&frames));
            wav.truncate(60);
            assert!(reference(&wav, &|| false).is_err());
        }
        for voice_ref in [None, Some(VoiceRef::Path("other.wav".into()))] {
            let request = SpeechRequest { voice_ref, ..phrase() };
            assert_eq!(Words::default().process((request, Fields::new()), &|| false).unwrap_err(), "reference_required");
        }
    }

    #[test]
    fn russian_needs_a_verified_frontend_and_options_do_not_leak() {
        for (lang, text) in [("ru", "test"), ("ru", "тест"), ("en", "тест"), ("pt", "teste")] {
            let request = SpeechRequest { language: Some(lang.into()), input: text.into(), ..phrase() };
            assert_eq!(Words::default().process((request, Fields::new()), &|| false).unwrap_err(), "missing_contract");
        }
        for request in [json!({"guidance_scale":-1}), json!({"speaking_rate":-0.1}),
            json!({"normalize_reference":1}), json!({"seed":4294967296u64}), json!({"path":1})] {
            assert!(Words::default().process((phrase(), choice(request).request), &|| false).is_err());
        }
        let options = json!({"guidance_scale":1.5,"acoustic_guidance_scale":0,"mog_guidance_scale":2,
            "speaking_rate":3.5,"normalize_reference":false});
        let mut session = Words::default();
        let selected = choice(options.clone());
        let reopened: ProfileSelection = serde_json::from_value(json!(selected)).unwrap();
        assert_eq!(selected, reopened);
        let prepared = session.process((phrase(), reopened.request), &|| false).unwrap();
        assert_eq!(json!(prepared.options), options);
        assert!(session.process((phrase(), Fields::new()), &|| false).unwrap().options.is_empty());
    }

    #[derive(Default)]
    struct Trace {
        words: Vec<String>,
        finishes: usize,
        cancels: usize,
    }

    impl synthesis::WordChannel for &mut Trace {
        fn submit(&mut self, word: &str, pcm: &mut dyn FnMut(&[f32]) -> Check<()>) -> Check<()> {
            self.words.push(word.into());
            let result = pcm(&[0.25]);
            if result.is_err() { assert_eq!(pcm(&[0.75]), Err("cancelled")); }
            result
        }
        fn finish(&mut self, pcm: &mut dyn FnMut(&[f32]) -> Check<()>) -> Check<()> {
            self.finishes += 1;
            pcm(&[0.5])
        }
        fn cancel(&mut self) { self.cancels += 1; }
    }

    #[test]
    fn malformed_input_or_a_cancelled_attempt_never_opens_the_channel() {
        for (input, cancelled, reason) in [
            ("  \t\n", false, "invalid_word"),
            ("bonjour\0", false, "invalid_word"),
            ("bonjour", true, "cancelled"),
        ] {
            let request = SpeechRequest { input: input.into(), ..phrase() };
            let result = synthesis::stream_words::<&mut Trace>(
                &mut Words::default(), request, Fields::new(), true, &|| cancelled,
                |_| panic!("unexpected channel"), |_| panic!("unexpected PCM"),
            );
            assert_eq!(result, Err(reason));
        }
    }

    #[test]
    fn only_the_trusted_converter_can_produce_russian_input() {
        let request = SpeechRequest { language: Some("ru".into()), input: "  дом   кот ".into(), ..phrase() };
        for invalid in ["", "дом", "d||m", "a|"] {
            let mut bad = Words { russian_ipa: Some(|word| Ok(word.into())) };
            let request = SpeechRequest { input: invalid.into(), ..request.clone() };
            assert!(bad.process((request, Fields::new()), &|| false).is_err());
        }
        let mut session = Words { russian_ipa: Some(|word| match word {
            "дом" => Ok("d|o|m".into()),
            "кот" => Ok("k|o|t".into()),
            _ => Err("invalid_word"),
        }) };
        let mut trace = Trace::default();
        let result = synthesis::stream_words(&mut session, request, Fields::new(), true, &|| false,
            |prepared| {
                assert_eq!(prepared.input, "дом кот");
                assert_eq!(prepared.options["phonemes"], json!(["d|o|m","k|o|t"]));
                Ok(&mut trace)
            }, |_| {});
        assert_eq!(result, Ok(3));
        assert_eq!(trace.words, ["d|o|m", "k|o|t"]);
    }

    #[test]
    fn ordered_words_finish_once_and_changed_target_retires_late_pcm() {
        for (permitted, switch) in [(false, false), (true, true), (true, false)] {
            let mut trace = Trace::default();
            let mut heard = Vec::new();
            let target = Cell::new("card-a");
            let result = synthesis::stream_words(&mut Words::default(), phrase(), Fields::new(), permitted,
                &|| target.get() != "card-a", |request| {
                    assert_eq!(request.input, "déjà vu à Paris");
                    Ok(&mut trace)
                }, |pcm| {
                    heard.extend_from_slice(pcm);
                    if switch { target.set("card-b"); }
                });
            if !permitted {
                assert_eq!(result, Err("permission_required"));
                assert!(trace.words.is_empty() && heard.is_empty());
            } else if switch {
                assert_eq!(result, Err("cancelled"));
                assert_eq!((trace.finishes, trace.cancels), (0, 1));
                assert_eq!(heard, [0.25]);
            } else {
                assert_eq!(result, Ok(5));
                assert_eq!(trace.words, ["déjà", "vu", "à", "Paris"]);
                assert_eq!((trace.finishes, trace.cancels), (1, 0));
                assert_eq!(heard, [0.25, 0.25, 0.25, 0.25, 0.5]);
            }
        }
    }
}
