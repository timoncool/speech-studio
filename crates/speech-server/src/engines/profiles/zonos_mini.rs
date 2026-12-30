use super::slots::{Cancel, Check, Handler, Registration, Route, Session, Tts, Unit};
use super::{Choice, Fields, Parameter, ProfileSelection};
use acpp_server::{Mode, SpeechRequest};
use serde_json::{json, Value};

pub(super) const MODEL: &str = "zonos3_mini_ptq";
const FULL: &str = "zonos3_mini_ptq_raw_reference";
const FILES: &[(&str, &str)] = &[
    ("backbone", "ZONOS3-Mini-GGUF/backbone-ptq.gguf"),
    ("decoder", "ZONOS3-Mini-GGUF/zac-keep2.gguf"),
    ("speaker_encoder", "ZONOS3-Mini-GGUF/spk-encoder.gguf"),
];
const BASE_BYTES: [u64; 3] = [663_150_624, 452_325_440, 45_385_728];

pub(super) fn address(backend: &str) -> Value {
    let mut row = crate::components::capabilities::route("audio.cpp", "zonos3", MODEL, "tts", Mode::Streaming, false);
    row["planned_backend"] = backend.into();
    row["profile_params"] = rules(|_, _| true);
    row["reason"] = "missing_release".into();
    row
}

pub(super) fn register() -> Vec<Registration> {
    vec![Registration {
        route: Route { engine: "audio.cpp", family: "zonos3", model: MODEL, task: "tts", mode: Mode::Streaming },
        unit: Unit::Model { id: MODEL, variant: "q4_0", files: FILES },
        protocol: "zonos3",
        abi: "gguf",
        verify,
        handler: Handler::Tts(|snapshot, cancelled| {
            if cancelled() { return Err("cancelled"); }
            snapshot.selection.checked(Some(MODEL))?;
            Ok(Box::new(Mini { session: snapshot.selection.session.clone() }))
        }),
    }]
}

pub(super) fn rules(has: impl Fn(&str, &str) -> bool) -> Value {
    let mut rules = json!({
        "session":{
            "encoder_backend":{"type":"string","enum":["cpu","same"]},
            "keep_reference_encoder":{"type":"boolean"},
            "voice_cache_slots":{"type":"integer","minimum":0,"maximum":u32::MAX}
        },
        "request":{
            "speaker_mode":{"type":"string","enum":["embedding","reference"]},
            "speaking_rate_bps":{"type":"number","exclusiveMinimum":0},
            "headroom_db":{"type":"number","minimum":0,"maximum":24},
            "soft_limit":{"type":"boolean"},
            "seed":{"type":"integer","minimum":0,"maximum":u32::MAX}
        }
    });
    for scope in ["session", "request"] {
        let names = format!("{scope}_params");
        rules[scope].as_object_mut().unwrap().retain(|key, _| has(&names, key));
    }
    rules
}

pub(super) fn combination(selection: &ProfileSelection) -> Check<()> {
    if selection.session.get("keep_reference_encoder") == Some(&Parameter::Flag(true))
        && selection.request.get("speaker_mode") != Some(&Parameter::Choice(Choice::Reference))
    {
        return Err("invalid_parameter");
    }
    Ok(())
}

pub(super) fn required_unit(selection: &ProfileSelection) -> &'static str {
    if selection.request.get("speaker_mode") == Some(&Parameter::Choice(Choice::Reference)) {
        FULL
    } else {
        MODEL
    }
}

fn verify(row: &Value) -> Check<()> {
    if !matches!(row["planned_backend"].as_str(), Some("cpu" | "metal")) {
        return Err("backend_unavailable");
    }
    if row["restartRequired"] == true || !row["pendingTargetId"].is_null() {
        return Err("target_conflict");
    }
    if let Some(targets) = row["targets"].as_array() {
        let card = targets.iter().find(|t| t["targetId"] == row["plannedTargetId"]).ok_or("target_missing")?;
        if row["runningTargetId"] != row["plannedTargetId"] {
            return Err("target_conflict");
        }
        if let Some(required) = card["requiredBytes"].as_u64() {
            if card["availableBytes"].as_u64().ok_or("memory_unknown")? < required {
                return Err(if card["kind"] == "cpu" { "insufficient_ram" } else { "insufficient_vram" });
            }
        }
    }
    let packages = row["packages"].as_array().ok_or("missing_release")?;
    let mut selected = packages.iter().filter(|p| p["selected"] == true);
    let package = selected.next().ok_or("not_selected")?;
    if selected.next().is_some() || package["unitId"] != MODEL || package["variant"] != "q4_0"
        || package["protocol"] != "zonos3" || package["abi"] != "gguf"
        || package["installed"] != true || package["restartRequired"] == true
        || package["route_id"] != row["route_id"] || package["release_id"] != row["release_id"]
        || package["generation"] != row["generation"] || package["files"] != row["files"]
        || package["targetId"] != row["plannedTargetId"] || package["revision"] != row["revision"]
        || row["runningReleaseId"] != row["release_id"]
    {
        return Err("package_incompatible");
    }
    let files = row["files"].as_array().ok_or("artifact_missing")?;
    if files.len() != FILES.len() || FILES.iter().zip(BASE_BYTES).any(|(&(role, _), bytes)|
        !files.iter().any(|f| f["role"] == role && f["bytes"] == bytes && f["missing"] == false))
    {
        return Err("artifact_missing");
    }
    if !row["request_params"].as_array().is_some_and(|params|
        ["language", "text_normalization"].iter().all(|&key| params.iter().any(|v| v == key)))
    {
        return Err("missing_contract");
    }
    Ok(())
}

struct Mini {
    session: Fields,
}

impl Session<Tts> for Mini {
    fn process(&mut self, (mut request, fields): (SpeechRequest, Fields), cancelled: Cancel<'_>) -> Check<SpeechRequest> {
        if cancelled() { return Err("cancelled"); }
        if request.model != MODEL { return Err("route_changed"); }
        if !request.options.is_empty() || request.reference_text.is_some() {
            return Err("invalid_parameter");
        }
        if request.voice_ref.is_some() || fields.get("speaker_mode") == Some(&Parameter::Choice(Choice::Reference)) {
            return Err("missing_release");
        }
        if fields.contains_key("speaker_mode") { return Err("resource_unverified"); }
        let rules = rules(|_, _| true);
        super::validate(&fields, &rules["request"], "unknown_request_parameter")?;
        if self.session.get("keep_reference_encoder") == Some(&Parameter::Flag(true)) {
            return Err("invalid_parameter");
        }
        let grammar = match request.language.as_deref() {
            Some("ru") => None,
            Some("en" | "en_us") => Some("en_us"),
            Some("fr" | "fr_fr") => Some("fr_fr"),
            Some("pt" | "pt_br") => Some("pt_br"),
            Some("zh" | "cmn") => Some("cmn"),
            Some(lang @ ("en_gb" | "de" | "es" | "it" | "ja" | "ko")) => Some(lang),
            _ => return Err("unsupported_language"),
        };
        // Speech has already prepared Russian. It has no ZONOS normalization grammar.
        request.options = fields.into_iter().map(|(key, value)| (key, json!(value))).collect();
        request.options.insert("text_normalization".into(), json!(grammar.is_some()));
        request.language = grammar.map(str::to_owned);
        Ok(request)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engines::{profiles, profiles::slots, tts_host};
    use std::time::Duration;

    fn fixture() -> (Value, ProfileSelection) {
        let mut row = address("cpu");
        let id = profiles::route_id(&row);
        let files: Vec<_> = FILES.iter().zip(BASE_BYTES).map(|(&(role, _), size)|
            json!({"role":role,"bytes":size,"missing":false})).collect();
        row["route_id"] = json!(id);
        row["files"] = json!(files);
        row["backend"] = "cpu".into();
        row["reason"] = Value::Null;
        for key in ["available", "installed", "running", "usable"] { row[key] = true.into(); }
        row["protocol"] = "zonos3".into();
        row["abi"] = "gguf".into();
        row["generation"] = "g1".into();
        row["release_id"] = "test-mini".into();
        row["runningReleaseId"] = "test-mini".into();
        row["session_params"] = json!(["voice_cache_slots","encoder_backend","keep_reference_encoder"]);
        row["request_params"] = json!(["language","text_normalization","speaker_mode","seed",
            "soft_limit","headroom_db","speaking_rate_bps"]);
        row["packages"] = json!([{
            "selected":true,"installed":true,"generation":"g1","release_id":"test-mini",
            "unitId":MODEL,"route_id":id,"files":files,"variant":"q4_0","protocol":"zonos3","abi":"gguf"
        }]);
        let selection = serde_json::from_value(json!({
            "route_id":id, "session":{"voice_cache_slots":1,"encoder_backend":"cpu"},
            "request":{"headroom_db":2.5,"seed":4294967295u32,"soft_limit":false,"speaking_rate_bps":20}
        })).unwrap();
        (row, selection)
    }

    fn phrase(lang: &str) -> SpeechRequest {
        SpeechRequest {
            model: MODEL.into(), input: "Ёлка номер два.".into(), language: Some(lang.into()),
            voice_ref: None, reference_text: None, options: Default::default(), stall: Duration::from_secs(1),
        }
    }

    #[test]
    fn slot_preserves_prepared_russian_and_does_not_leak_options() {
        let (mut row, selection) = fixture();
        profiles::describe(std::slice::from_mut(&mut row));
        assert_eq!(row["profile_slug"], "zonos_mini");
        let routes = [row];
        let bound = slots::resolve::<Tts>("zonos_mini", &routes, &selection, None).unwrap().unwrap();
        let mut session = bound.open(&|| false).unwrap();
        let options = speech_engines::prepare::Opts {
            lang: "ru", voice: None, engine: MODEL, entries: &[], normalize: true,
            normalize_off: &[], stress: false,
        };
        let prepared = speech_engines::prepare::prepare("Ёлка и з+амок.", &options, |_| panic!("stress disabled")).unwrap();
        let mut russian = phrase("ru");
        russian.input = prepared.engine_text;
        let ru = session.process((russian, selection.request), &|| false).unwrap();
        assert_eq!(ru.input, "Ёлка и замок.");
        assert_eq!(ru.language, None);
        assert_eq!(json!(ru.options), json!({"headroom_db":2.5,"seed":4294967295u32,
            "soft_limit":false,"speaking_rate_bps":20,"text_normalization":false}));
        for (lang, grammar) in [("fr","fr_fr"),("zh","cmn"),("en","en_us"),("pt","pt_br"),("de","de")] {
            let next = session.process((phrase(lang), Fields::new()), &|| false).unwrap();
            assert_eq!(next.language.as_deref(), Some(grammar));
            assert_eq!(json!(next.options), json!({"text_normalization":true}));
        }
        assert!(session.process((phrase("auto"), Fields::new()), &|| false).is_err());
        assert!(session.process((phrase("ru"), Fields::new()), &|| true).is_err());
        let mut other = phrase("ru");
        other.model = "zonos_small".into();
        assert!(session.process((other, Fields::new()), &|| false).is_err());
        let mut raw = phrase("ru");
        raw.voice_ref = Some(acpp_server::VoiceRef::Path("lost.wav".into()));
        assert!(session.process((raw, Fields::new()), &|| false).is_err());
    }

    #[test]
    fn stale_or_foreign_identity_never_reaches_speech() {
        let (row, selection) = fixture();
        let snapshot = profiles::resolve(std::slice::from_ref(&row), &selection, None).unwrap();
        for key in ["task","release_id","generation","runningReleaseId","model","abi","protocol"] {
            let mut stale = row.clone();
            stale[key] = "other".into();
            assert!(profiles::resolve(&[stale], &selection, Some(&snapshot)).is_err(), "{key}");
        }
        for key in ["installed","selected"] {
            let mut stale = row.clone();
            stale["packages"][0][key] = false.into();
            assert!(profiles::resolve(&[stale], &selection, None).is_err());
        }
        let mut stale = row;
        stale["packages"][0]["unitId"] = "zonos_small".into();
        assert!(profiles::resolve(&[stale], &selection, None).is_err());
    }

    #[test]
    fn switching_target_invalidates_the_bound_request_even_on_the_same_backend() {
        let (mut row, mut selection) = fixture();
        let a = format!("t1-{}", "a".repeat(64));
        let b = format!("t1-{}", "b".repeat(64));
        selection.target_id = Some(a.clone());
        assert!(profiles::resolve(std::slice::from_ref(&row), &selection, None).is_err());
        row["targets"] = json!([&a, &b].map(|id| json!({
            "targetId":id, "kind":"cpu", "backend":"cpu", "state":"ready", "requiredBytes":8,"availableBytes":16
        })));
        for key in ["requestedTargetId", "plannedTargetId", "runningTargetId"] { row[key] = json!(a); }
        row["packages"][0]["targetId"] = json!(a);
        let bound = slots::resolve::<Tts>("zonos_mini", std::slice::from_ref(&row), &selection, None)
            .unwrap().unwrap();
        row["targets"][0]["availableBytes"] = 4.into();
        assert_eq!(profiles::resolve(std::slice::from_ref(&row), &selection, None).unwrap_err(), "insufficient_ram");
        row["plannedTargetId"] = json!(b);
        assert!(bound.run(&[row], (phrase("ru"), selection.request), &|| false).is_err());
    }

    #[test]
    fn checked_params_reject_paths_buckets_and_wrong_scope_before_load() {
        let (_, selection) = fixture();
        for invalid in [
            json!({"request":{"seed":4294967296u64}}), json!({"request":{"headroom_db":24.01}}),
            json!({"request":{"speaking_rate_bps":0}}), json!({"request":{"condition_buckets":"1,2,3"}}),
            json!({"request":{"encode_reference_only":true}}), json!({"request":{"speaker_embedding_file":"x"}}),
            json!({"request":{"reference_codes_file":"x"}}), json!({"request":{"voice_cache_slots":4}}),
            json!({"session":{"keep_reference_encoder":true}}), json!({"session":{"encoder_backend":"metal"}}),
            json!({"session":{"voice_cache_slots":-1}}), json!({"session":{"seed":42}}),
        ] {
            let mut body = invalid.clone();
            body["route_id"] = json!(selection.route_id);
            if let Ok(profile) = serde_json::from_value::<ProfileSelection>(body) {
                assert!(profile.checked(Some(MODEL)).is_err(), "{invalid}");
            }
        }
    }

    #[test]
    fn inherited_cache_settings_survive_reopen_but_not_session_switch() {
        let (_, selection) = fixture();
        let mut project = crate::speech::from_text("Book", "Test", "Reader");
        project.settings.one_voice = false;
        project.settings.engine = MODEL.into();
        project.settings.params.model_profile = Some(selection.clone());
        let mut block = project.chapters[0].blocks[0].clone();
        let key = |p: ProfileSelection| p.model_key(MODEL).unwrap();
        let a = key(project.params_of(&block).model_profile.unwrap());
        let mut role = selection.clone();
        role.request.clear();
        project.cast_params.insert(block.speaker.clone(), tts_host::Params {
            model_profile: Some(role.clone()), ..Default::default()
        });
        assert_eq!(key(project.params_of(&block).model_profile.unwrap()), a);
        role.session.insert("voice_cache_slots".into(), Parameter::Integer(0));
        block.params = Some(tts_host::Params { model_profile: Some(role), ..Default::default() });
        assert_ne!(key(project.params_of(&block).model_profile.unwrap()), a);
        project.settings.one_voice = true;
        let reopened: ProfileSelection = serde_json::from_value(json!(project.params_of(&block).model_profile)).unwrap();
        assert_eq!(key(reopened), a);
    }

    #[test]
    fn neither_package_can_use_loose_weights_or_small() {
        let root = tempfile::tempdir().unwrap();
        let library = root.path().join("models");
        std::fs::create_dir_all(&library).unwrap();
        std::fs::write(library.join("backbone-ptq.gguf"), b"GGUF").unwrap();
        let (_, mut selection) = fixture();
        for (mode, unit) in [(Choice::Embedding, MODEL), (Choice::Reference, FULL)] {
            selection.request.insert("speaker_mode".into(), Parameter::Choice(mode));
            assert_eq!(required_unit(&selection), unit);
            assert_eq!(profiles::synthesis::Session::capture(root.path(), &library, MODEL, &selection)
                .unwrap_err(), "missing_release");
            assert!(selection.checked(Some("zonos_small")).is_err());
        }
    }
}
