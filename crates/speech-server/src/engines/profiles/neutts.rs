use super::slots::{Cancel, Check, Handler, Registration, Route, Session, Tts, Unit};
use super::{Fields, ProfileSelection};
use acpp_server::{Mode, SpeechRequest, VoiceRef};
use serde_json::{json, Value};

pub(super) const MODEL: &str = "neutts_mini_q8_0";
const FAMILY: &str = "neutts_mini";
const RATE: i32 = 24_000;
const LANGUAGES: [&str; 9] = ["en", "de", "es", "fr", "it", "ja", "ko", "pt", "zh"];
const VOICES: [&str; 22] = [
    "amelia", "oscar", "jonas", "lucia", "camille", "wei", "lena", "felix", "carmen",
    "diego", "chloe", "louis", "giulia", "marco", "haruka", "kenji", "minji", "junho",
    "rafael", "beatriz", "mei", "hao",
];
const CHUNKS: [&str; 4] = ["default", "tag_aware", "japanese", "endline"];

pub(super) fn choice(key: &str, value: &str) -> bool {
    match key {
        "voice_id" => VOICES.contains(&value),
        "language" => LANGUAGES.contains(&value),
        "text_chunk_mode" => CHUNKS.contains(&value),
        _ => false,
    }
}

pub(super) fn rules(has: impl Fn(&str, &str) -> bool) -> Value {
    let mut rules = json!({"session":{}, "request":{}});
    if has("session_params", "voice_cache_slots") {
        rules["session"]["voice_cache_slots"] = json!({"type":"integer","minimum":0,"maximum":9007199254740991u64});
    }
    for (key, rule) in [
        ("language", json!({"type":"string","enum":LANGUAGES})),
        ("voice_id", json!({"type":"string","enum":VOICES})),
        ("text_chunk_mode", json!({"type":"string","enum":CHUNKS})),
        ("text_chunk_size", json!({"type":"integer","minimum":32,"maximum":400})),
        ("seed", json!({"type":"integer","minimum":0,"maximum":u32::MAX})),
    ] {
        if has("request_params", key) { rules["request"][key] = rule; }
    }
    rules
}

pub(super) fn candidate(mode: Mode) -> Value {
    let mut row = crate::components::capabilities::route("audio.cpp", FAMILY, MODEL, "tts", mode, false);
    row["languages"] = json!(LANGUAGES);
    row["output_rate"] = RATE.into();
    row["profile_params"] = rules(|_, _| true);
    row["reason"] = "missing_release".into();
    row["release_id"] = Value::Null;
    row["generation"] = Value::Null;
    row["packages"] = json!([]);
    row["targets"] = json!([]);
    row["route_id"] = super::route_id(&row).into();
    row
}

pub(crate) fn check_audio(rate: i32, samples: &[f32]) -> Check<()> {
    if rate != RATE { return Err("invalid_sample_rate"); }
    if samples.is_empty() || samples.iter().any(|sample| !sample.is_finite()) {
        return Err("invalid_audio");
    }
    Ok(())
}

pub(super) fn register() -> Vec<Registration> {
    [Mode::Offline, Mode::Streaming].into_iter().map(|mode| Registration {
        route: Route { engine: "audio.cpp", family: FAMILY, model: MODEL, task: "tts", mode },
        unit: Unit::Unavailable,
        protocol: "",
        abi: "",
        verify: |_| Err("missing_release"),
        handler: Handler::Tts(|profile, cancelled| {
            if cancelled() { return Err("cancelled"); }
            profile.selection.check_fields(&rules(|_, _| true))?;
            let mut loader = profile.selection.clone();
            loader.request.clear();
            Ok(Box::new(NeuTts(loader)))
        }),
    }).collect()
}

// Only session options survive between phrases. A file name cannot identify a recording.
struct NeuTts(ProfileSelection);

impl Session<Tts> for NeuTts {
    fn process(&mut self, (mut request, fields): (SpeechRequest, Fields), cancelled: Cancel<'_>) -> Check<SpeechRequest> {
        if cancelled() { return Err("cancelled"); }
        if request.model != MODEL { return Err("route_changed"); }
        if request.input.trim().is_empty() || request.input.contains('\0') || !request.options.is_empty() {
            return Err("invalid_parameter");
        }
        let mut selection = ProfileSelection { request: fields, ..self.0.clone() };
        selection.check_fields(&rules(|_, _| true))?;
        request.language = Some(language(&selection, request.language.as_deref(), &request.input)?);
        selection.request.remove("language");
        match (selection.request.contains_key("voice_id"), &request.voice_ref, &request.reference_text) {
            (true, None, None) => {}
            (true, _, _) => return Err("voice_conflict"),
            (false, Some(VoiceRef::Wav(bytes)), Some(text)) if !text.trim().is_empty() && !text.contains('\0') => {
                let reader = hound::WavReader::new(bytes.as_slice()).map_err(|_| "invalid_reference")?;
                let spec = reader.spec();
                let width = usize::from(spec.bits_per_sample.div_ceil(8));
                if spec.sample_rate == 0 || spec.channels == 0 || reader.duration() == 0 || width == 0
                    || reader.len() as usize > reader.into_inner().len() / width
                {
                    return Err("invalid_reference");
                }
            }
            (false, Some(VoiceRef::Path(_)), _) => return Err("resource_unverified"),
            _ => return Err("reference_text_required"),
        }
        for (key, value) in selection.request {
            request.options.insert(key, json!(value));
        }
        if cancelled() { return Err("cancelled"); }
        Ok(request)
    }
}

pub(super) fn language(selection: &ProfileSelection, spoken: Option<&str>, input: &str) -> Check<String> {
    let language = selection.request.get("language").map(|value| json!(value));
    let explicit = language.as_ref().and_then(Value::as_str);
    let spoken = spoken.filter(|l| !l.is_empty() && *l != "auto");
    let effective = spoken.or(explicit).ok_or("unsupported_language")?;
    if !LANGUAGES.contains(&effective) || explicit.is_some_and(|lang| lang != effective)
        || input.chars().any(|c| matches!(c, 'а'..='я' | 'А'..='Я' | 'ё' | 'Ё'))
    {
        return Err("unsupported_language");
    }
    Ok(effective.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engines::{profiles::{self, slots}, tts_host};

    fn selection(row: &Value, request: Value) -> ProfileSelection {
        serde_json::from_value(json!({
            "route_id":row["route_id"], "session":{"voice_cache_slots":4}, "request":request,
        })).unwrap()
    }

    fn phrase() -> SpeechRequest {
        SpeechRequest {
            model: MODEL.into(), input: "Bonjour".into(), language: Some("fr".into()),
            reference_text: None, voice_ref: None, options: Default::default(),
            stall: std::time::Duration::from_secs(1),
        }
    }

    fn fixture(mode: Mode) -> (slots::TestRegistry, Value) {
        let mut registration = register().into_iter().find(|r| r.route.mode == mode).unwrap();
        registration.unit = Unit::Model { id: MODEL, variant: "q8_0", files: &[("weights", "test/model")] };
        registration.protocol = "test";
        registration.abi = "test";
        registration.verify = |row| {
            if row["release_id"] != "test" || row["files"] != json!(["weights"]) {
                return Err("package_incompatible");
            }
            Ok(())
        };
        let registry = slots::TestRegistry::new("neutts", vec![registration]).unwrap();
        let mut row = candidate(mode);
        for key in ["installed", "available", "running", "usable"] { row[key] = true.into(); }
        row["reason"] = Value::Null;
        row["backend"] = "cpu".into();
        row["planned_backend"] = "cpu".into();
        row["route_id"] = profiles::route_id(&row).into();
        row["generation"] = "g1".into();
        row["release_id"] = "test".into();
        row["protocol"] = "test".into();
        row["abi"] = "test".into();
        row["files"] = json!(["weights"]);
        row.as_object_mut().unwrap().remove("targets");
        row["session_params"] = json!(["voice_cache_slots"]);
        row["request_params"] = json!(["voice_id", "language", "text_chunk_mode", "text_chunk_size", "seed"]);
        (registry, row)
    }

    #[test]
    fn inventory_and_params_do_not_authorize_an_unreleased_package() {
        let root = tempfile::tempdir().unwrap();
        for mode in [Mode::Offline, Mode::Streaming] {
            let mut rows = [candidate(mode)];
            profiles::describe(&mut rows);
            let row = &rows[0];
            assert_eq!(row["profile_slug"], "neutts");
            assert_eq!(row["selectable"], false);
            assert_eq!(row["selection_reason"], "missing_release");
            assert!(row["release_id"].is_null());
            let profile = selection(row, json!({"voice_id":"amelia","language":"en"}));
            let params = tts_host::Params { model_profile: Some(profile.clone()), ..Default::default() };
            params.checked_for(Some(MODEL)).unwrap();
            assert!(params.checked_for(Some("audio8")).is_err());
            let reopened: ProfileSelection = serde_json::from_value(json!(profile)).unwrap();
            assert_eq!(reopened, profile);
            assert_eq!(slots::resolve::<Tts>("neutts", &rows, &profile, None).err(), Some("missing_release"));
            assert!(slots::resolve::<slots::Asr>("neutts", &rows, &profile, None).unwrap().is_none());
            assert_eq!(profiles::synthesis::Session::capture(root.path(), root.path(), MODEL, &profile)
                .unwrap_err(), "missing_release");
            let host = tts_host::HostSnapshot::capture(root.path(), MODEL, None).unwrap().unwrap();
            host.select_profile(&profile).unwrap();
            assert_eq!(host.bind(root.path(), MODEL, None).err().as_deref(), Some("missing_release"));
            let forged = fixture(mode).1;
            assert_eq!(profiles::resolve(std::slice::from_ref(&forged), &selection(&forged, json!({})), None)
                .unwrap_err(), "missing_release");
        }
    }

    #[test]
    fn exact_options_and_references_are_scoped_to_a_phrase() {
        for mode in [Mode::Offline, Mode::Streaming] {
            let (registry, row) = fixture(mode);
            let rows = std::slice::from_ref(&row);
            let request = json!({"voice_id":"camille","seed":4294967295u64,"language":"fr",
                "text_chunk_mode":"tag_aware","text_chunk_size":400});
            let profile = selection(&row, request);
            let bound = registry.bind::<Tts>(rows, &profile).unwrap().unwrap();
            let mut session = bound.open_checked(rows, &|| false).unwrap();
            let builtin = session.process((phrase(), profile.request.clone()), &|| false).unwrap();
            assert_eq!(builtin.language.as_deref(), Some("fr"));
            assert_eq!(json!(builtin.options), json!({"voice_id":"camille","seed":4294967295u64,
                "text_chunk_mode":"tag_aware","text_chunk_size":400}));
            assert!(builtin.voice_ref.is_none() && builtin.reference_text.is_none());
            let dir = tempfile::tempdir().unwrap();
            let file = dir.path().join("same.wav");
            for sample in [0.25, -0.25, 0.25] {
                let wav = crate::audio::wavio::encode_wav(&[sample; 2400], 24000, 1);
                std::fs::write(&file, &wav).unwrap();
                let mut clone = phrase();
                clone.voice_ref = Some(VoiceRef::Wav(std::fs::read(&file).unwrap()));
                assert!(session.process((clone.clone(), Fields::new()), &|| false).is_err());
                clone.reference_text = Some("Bonjour".into());
                assert_eq!(session.process((clone.clone(), profile.request.clone()), &|| false).err(), Some("voice_conflict"));
                let sent = session.process((clone, Fields::new()), &|| false).unwrap();
                assert!(sent.options.is_empty());
                assert_eq!(sent.reference_text.as_deref(), Some("Bonjour"));
                assert!(matches!(sent.voice_ref, Some(VoiceRef::Wav(bytes)) if bytes == wav));
            }
            let mut russian = phrase();
            russian.input = "Привет".into();
            assert_eq!(session.process((russian, profile.request.clone()), &|| false).err(), Some("unsupported_language"));
            assert_eq!(session.process((phrase(), profile.request.clone()), &|| true).err(), Some("cancelled"));
            assert!(session.process((phrase(), profile.request), &|| false).unwrap().voice_ref.is_none());
        }
    }

    #[test]
    fn rejects_stale_generation_and_other_card_on_same_backend() {
        let (registry, mut row) = fixture(Mode::Streaming);
        let mut profile = selection(&row, json!({"voice_id":"oscar"}));
        row["targets"] = json!([
            {"targetId":"a","backend":"cpu","kind":"cpu","state":"ready"},
            {"targetId":"b","backend":"cpu","kind":"cpu","state":"ready"}
        ]);
        row["plannedTargetId"] = "a".into();
        row["runningTargetId"] = "a".into();
        assert!(registry.bind::<Tts>(std::slice::from_ref(&row), &profile).is_err());
        profile.target_id = Some("a".into());
        let bound = registry.bind::<Tts>(std::slice::from_ref(&row), &profile).unwrap().unwrap();
        for key in ["generation", "release_id", "runningTargetId", "plannedTargetId"] {
            let mut other = row.clone();
            other[key] = "b".into();
            assert!(bound.open_checked(&[other], &|| false).is_err());
        }
        assert!(bound.open_checked(&[row], &|| true).is_err());
    }

    #[tokio::test]
    async fn engine_select_and_talk_cannot_use_an_unverified_voice() {
        use axum::{extract::State, http::StatusCode, Json};
        use profiles::packages::{self, Input};
        let root = tempfile::tempdir().unwrap();
        let state = crate::AppState::new(root.path());
        let row = candidate(Mode::Streaming);
        let profile = selection(&row, json!({"language":"fr","voice_id":"camille"}));
        let mut body = json!(profile);
        body["release_id"] = "foreign".into();
        let Input::Route(route) = serde_json::from_value(body).unwrap() else { panic!("expected route") };
        assert_eq!(packages::select(state.clone(), route).await.unwrap_err(), "missing_release");
        let voice = serde_json::from_value(json!({"engine":MODEL, "params":{"model_profile":profile}})).unwrap();
        let response = crate::speech::talk::voice_set(State(state.clone()), Default::default(), Json(voice)).await;
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        assert!(!state.workspace.join(".talk-voice.json").exists());
    }

    #[test]
    fn block_and_probe_require_unambiguous_sources_and_native_audio() {
        use profiles::synthesis::voice_for_block;
        for mode in [Mode::Offline, Mode::Streaming] {
            let row = candidate(mode);
            let builtin = selection(&row, json!({"voice_id":"haruka", "language":"ja"}));
            let clone = selection(&row, json!({"language":"ja"}));
            assert_eq!(voice_for_block(&builtin, MODEL, "ja", "こんにちは", false).unwrap().as_deref(), Some("haruka"));
            assert!(voice_for_block(&builtin, MODEL, "ja", "こんにちは", true).is_err());
            assert!(voice_for_block(&clone, MODEL, "ja", "こんにちは", false).is_err());
            assert!(voice_for_block(&clone, MODEL, "ja", "こんにちは", true).unwrap().is_none());
            assert!(voice_for_block(&builtin, MODEL, "ru", "Привет", false).is_err());
            assert!(voice_for_block(&builtin, MODEL, "auto", "Привет", false).is_err());
            assert_eq!(row["output_rate"], 24000);
            assert!(check_audio(24000, &[0.2, 0.1]).is_ok());
            assert_eq!(check_audio(44100, &[0.1]), Err("invalid_sample_rate"));
            assert!(check_audio(24000, &[]).is_err());
            assert!(check_audio(24000, &[f32::NAN]).is_err());
        }
    }

    #[test]
    fn project_role_and_block_preserve_separate_voice_choices() {
        let row = candidate(Mode::Offline);
        let mut project = crate::speech::from_text("Book", "Read this.", "Reader");
        project.settings.engine = MODEL.into();
        project.settings.one_voice = false;
        let builtin = selection(&row, json!({"voice_id":"amelia","language":"en"}));
        let clone = selection(&row, json!({"language":"en"}));
        let other = selection(&row, json!({"voice_id":"oscar","language":"en"}));
        project.settings.params.model_profile = Some(builtin.clone());
        let mut block = project.chapters[0].blocks[0].clone();
        assert_eq!(project.params_of(&block).model_profile.as_ref(), Some(&builtin));
        project.cast_params.insert(block.speaker.clone(), tts_host::Params {
            model_profile: Some(clone.clone()), ..Default::default()
        });
        assert_eq!(project.params_of(&block).model_profile, Some(clone));
        block.params = Some(tts_host::Params { model_profile: Some(other.clone()), ..Default::default() });
        assert_eq!(project.params_of(&block).model_profile, Some(other));
        project.settings.one_voice = true;
        assert_eq!(project.params_of(&block).model_profile, Some(builtin));
    }

    #[test]
    fn invalid_scopes_limits_and_languages_never_reach_the_engine() {
        let row = candidate(Mode::Offline);
        for request in [json!({"seed":4294967296u64}), json!({"text_chunk_size":31}),
            json!({"text_chunk_size":401}), json!({"voice_cache_slots":0}), json!({"seed":true})]
        {
            assert!(selection(&row, request).checked(Some(MODEL)).is_err());
        }
        for request in [json!({"language":"ru"}), json!({"reference_text":"secret"})] {
            assert!(selection(&row, request).checked(Some(MODEL)).is_err());
        }
        for request in [json!({"voice_id":"../voice.wav"}), json!({"text_chunk_mode":"unknown"})]
        {
            assert!(serde_json::from_value::<ProfileSelection>(json!({"route_id":row["route_id"],"request":request})).is_err());
        }
        let mut profile = selection(&row, json!({"language":"fr"}));
        assert!(language(&profile, Some("ru"), "Bonjour").is_err());
        let key = profile.model_key(MODEL).unwrap();
        profile.session.insert("voice_cache_slots".into(), profiles::Parameter::Integer(0));
        assert_ne!(profile.model_key(MODEL).unwrap(), key);
    }
}
