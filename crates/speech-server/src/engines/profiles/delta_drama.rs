use super::slots::{Cancel, Check, Handler, Registration, Route, Session, Tts, Unit};
use super::{Fields, ProfileSelection};
use acpp_server::{Mode, SpeechRequest, VoiceRef};
use serde_json::{json, Value};

const MODEL: &str = "fish_drama3";
pub(super) const PACKAGE: &str = "fish_drama3_q4_experts_q8_backbone";
#[cfg(test)]
pub(super) const REVISION: &str = "060acc8e5d9e5d16baf647c775dfe1a1438f5f35";
const DURATION: &str = "duration_sec";
const POSTPROCESS: &str = "postprocess_output";

pub(super) fn candidate() -> Value {
    let mut row = crate::components::capabilities::route("audio.cpp", MODEL, MODEL, "tts", Mode::Offline, false);
    row["reason"] = "missing_release".into();
    row["packages"] = json!([]);
    row["profile_params"] = rules(|_, _| true);
    row
}

pub(super) fn rules(has: impl Fn(&str, &str) -> bool) -> Value {
    let mut rules = json!({"session": {}, "request": {}});
    if has("request_params", DURATION) {
        rules["request"][DURATION] = json!({"type":"number","minimum":0});
    }
    if has("request_params", POSTPROCESS) {
        rules["request"][POSTPROCESS] = json!({"type":"boolean"});
    }
    rules
}

pub(super) fn register() -> Vec<Registration> {
    vec![Registration {
        route: Route { engine: "audio.cpp", family: MODEL, model: MODEL, task: "tts", mode: Mode::Offline },
        unit: Unit::Model {
            id: PACKAGE, variant: "q4_k",
            files: &[("weights", "Drama-3-GGUF/drama-3-backbone-8bit-experts-Q4_K_S.gguf")],
        },
        protocol: MODEL,
        abi: "gguf",
        verify,
        handler: Handler::Tts(|snapshot, _| {
            snapshot.selection.checked(Some(MODEL))?;
            Ok(Box::new(Drama(snapshot.selection.clone())))
        }),
    }]
}

fn verify(row: &Value) -> Check<()> {
    let mut selected = row["packages"].as_array().ok_or("missing_release")?.iter()
        .filter(|p| p["selected"] == true);
    let package = selected.next().ok_or("missing_release")?;
    if selected.next().is_some() || package["unitId"] != PACKAGE || package["variant"] != "q4_k"
        || package["protocol"] != MODEL || package["abi"] != "gguf" || package["release_id"] != row["release_id"]
        || package["installed"] != true || package["busy"] == true || package["restartRequired"] == true
        || package["files"].as_array().is_none_or(|files| files.len() != 1
            || files[0]["role"] != "weights" || files[0]["missing"] != false
            || files[0]["bytes"] != 24_603_394_560_u64)
    {
        return Err("package_incompatible");
    }
    if ["route_id", "release_id", "generation", "files", "revision"].iter().any(|&key| package[key] != row[key])
        || row["runningReleaseId"] != row["release_id"] || row["restartRequired"] == true
        || package["targetId"] != row["plannedTargetId"] || row["runningTargetId"] != row["plannedTargetId"]
    {
        return Err("generation_changed");
    }
    if row["request_params"].as_array().is_none_or(|params|
        [DURATION, POSTPROCESS, "reference_text"].iter().any(|key| !params.contains(&json!(key)))) {
        return Err("missing_contract");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engines::{profiles::{self, slots, synthesis}, tts_host};

    fn choice(row: &Value, request: Value) -> ProfileSelection {
        serde_json::from_value(json!({"route_id":profiles::route_id(row),"request":request})).unwrap()
    }

    fn live() -> Value {
        let mut row = candidate();
        row["planned_backend"] = "cpu".into();
        row["backend"] = "cpu".into();
        row["reason"] = Value::Null;
        for key in ["available", "installed", "running", "usable"] {
            row[key] = true.into();
        }
        row["release_id"] = REVISION.into();
        row["runningReleaseId"] = REVISION.into();
        row["generation"] = "a".into();
        row["protocol"] = MODEL.into();
        row["abi"] = "gguf".into();
        row["request_params"] = json!([DURATION, POSTPROCESS, "reference_text"]);
        row["files"] = json!([{"role":"weights","bytes":24603394560_u64,"missing":false}]);
        row["packages"] = json!([{
            "route_id":profiles::route_id(&row),"unitId":PACKAGE,"variant":"q4_k","protocol":MODEL,
            "abi":"gguf","release_id":REVISION,"generation":"a","files":row["files"],
            "selected":true,"installed":true
        }]);
        profiles::describe(std::slice::from_mut(&mut row));
        assert_eq!(row["selectable"], true, "{row}");
        row
    }

    fn phrase() -> SpeechRequest {
        SpeechRequest {
            model: MODEL.into(), input: "Read".into(), voice_ref: None, reference_text: None,
            options: Default::default(), language: None, stall: std::time::Duration::from_secs(2),
        }
    }

    #[test]
    fn missing_release_is_visible_but_never_routed_to_another_host() {
        let root = tempfile::tempdir().unwrap();
        let mut rows = vec![crate::components::capabilities::route(
            "audio.cpp", "voxcpm2", "voxcpm2", "tts", Mode::Offline, false)];
        profiles::describe(rows.as_mut_slice());
        let neighbor = rows[0].clone();
        profiles::describe(&mut rows);
        profiles::describe(&mut rows);
        assert_eq!(neighbor, rows[0]);
        let mut candidates = rows.iter().filter(|r| r["model"] == MODEL);
        let row = candidates.next().unwrap();
        assert!(candidates.next().is_none());
        assert!(row["release_id"].is_null());
        assert_eq!(row["selection_reason"], "missing_release");
        assert_eq!(row["selectable"], false);
        let profile = choice(row, json!({"duration_sec":0}));
        assert_eq!(profiles::resolve(&rows, &profile, None).unwrap_err(), "missing_release");
        for (engine, reason) in [(MODEL, "missing_release"), ("audio8", "route_changed"), ("drama3", "route_changed")] {
            assert_eq!(synthesis::Session::capture(root.path(), root.path(), engine, &profile).unwrap_err(), reason);
        }
    }

    #[test]
    fn request_options_survive_reopen_without_changing_loader_or_neighbor() {
        let row = live();
        let base = choice(&row, json!({}));
        let role = choice(&row, json!({"duration_sec":0}));
        let own = choice(&row, json!({"duration_sec":1.25,"postprocess_output":true}));
        let params = |profile| tts_host::Params { model_profile: Some(profile), ..Default::default() };
        let mut project = crate::speech::from_text("Book", "Read.", "Reader");
        project.settings.engine = MODEL.into();
        project.settings.one_voice = false;
        project.settings.params = params(base.clone());
        let neighbor = project.chapters[0].blocks[0].clone();
        assert_eq!(project.params_of(&neighbor).model_profile, Some(base.clone()));
        project.cast_params.insert(neighbor.speaker.clone(), params(role.clone()));
        let mut block = neighbor.clone();
        block.params = Some(serde_json::from_value(json!(params(own.clone()))).unwrap());
        assert_eq!(project.params_of(&block).model_profile, Some(own.clone()));
        assert_eq!(project.params_of(&neighbor).model_profile, Some(role.clone()));
        let routes = [row];
        let bound = slots::resolve::<Tts>("delta_drama", &routes, &base, None).unwrap().unwrap();
        let mut session = bound.open(&|| false).unwrap();
        for (profile, options) in [
            (&own, json!({"duration_sec":1.25,"postprocess_output":true})),
            (&role, json!({"duration_sec":0,"postprocess_output":false})),
            (&base, json!({"postprocess_output":false})),
            (&own, json!({"duration_sec":1.25,"postprocess_output":true})),
        ] {
            assert_eq!(profile.model_key(MODEL), base.model_key(MODEL));
            let result = session.process((phrase(), profile.request.clone()), &|| false).unwrap();
            assert_eq!(json!(result.options), options);
            assert_eq!(result.input, "Read");
        }
    }

    #[tokio::test]
    async fn voice_api_rejects_cross_engine_profile_before_persistence() {
        use axum::{extract::State, http::StatusCode, Json};
        let root = tempfile::tempdir().unwrap();
        let state = crate::AppState::new(root.path());
        let params = tts_host::Params {
            model_profile: Some(choice(&candidate(), json!({"duration_sec":1.25}))),
            ..Default::default()
        };
        let voice = serde_json::from_value(json!({"engine":"audio8","params":params})).unwrap();
        let response = crate::speech::talk::voice_set(State(state.clone()), Default::default(), Json(voice)).await;
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        assert!(!state.workspace.join(".talk-voice.json").exists());
    }

    #[test]
    fn clone_requires_fresh_inline_reference_and_cannot_inject_history() {
        let row = live();
        let profile = choice(&row, json!({}));
        let routes = [row];
        let bound = slots::resolve::<Tts>("delta_drama", &routes, &profile, None).unwrap().unwrap();
        let mut session = bound.open(&|| false).unwrap();
        for (text, sample) in [("first", 0.1), ("second", 0.2), ("first", 0.1)] {
            let mut input = phrase();
            let wav = crate::audio::wavio::encode_wav(&[sample; 64], 16000, 1);
            input.voice_ref = Some(VoiceRef::Wav(wav.clone()));
            input.reference_text = Some(text.into());
            let sent = session.process((input, Fields::new()), &|| false).unwrap();
            assert_eq!(sent.reference_text.as_deref(), Some(text));
            assert!(matches!(sent.voice_ref, Some(VoiceRef::Wav(bytes)) if bytes == wav));
        }
        let mut truncated = crate::audio::wavio::encode_wav(&[0.1; 64], 16000, 1);
        truncated.truncate(truncated.len() - 2);
        for bytes in [b"not audio".to_vec(), truncated] {
            let mut corrupt = phrase();
            corrupt.voice_ref = Some(VoiceRef::Wav(bytes));
            corrupt.reference_text = Some("invalid".into());
            assert_eq!(session.process((corrupt, Fields::new()), &|| false).err(), Some("invalid_reference"));
        }
        let mut missing = phrase();
        missing.reference_text = Some("old".into());
        assert!(session.process((missing, Fields::new()), &|| false).is_err());
        let mut path = phrase();
        path.voice_ref = Some(VoiceRef::Path("other.wav".into()));
        path.reference_text = Some("other".into());
        assert!(session.process((path, Fields::new()), &|| false).is_err());
        let mut history = phrase();
        history.options.insert("previous_takes".into(), "[]".into());
        assert!(session.process((history, Fields::new()), &|| false).is_err());
        assert!(session.process((phrase(), Fields::new()), &|| true).is_err());
        assert!(session.process((phrase(), Fields::new()), &|| false).unwrap().voice_ref.is_none());
    }

    #[test]
    fn incompatible_or_changed_binding_stops_before_dispatch() {
        let row = live();
        for request in [json!({"duration_sec":-1}), json!({"duration_sec":false}),
            json!({"postprocess_output":1}), json!({"previous_takes":1}), json!({"multi_reference_cond":1})] {
            assert!(choice(&row, request).checked(Some(MODEL)).is_err());
        }
        let profile = choice(&row, json!({"duration_sec":0.75}));
        let prior = profiles::resolve(std::slice::from_ref(&row), &profile, None).unwrap();
        for key in ["release_id", "generation", "runningReleaseId", "task", "runningTargetId"] {
            let mut changed = row.clone();
            changed[key] = "other".into();
            assert!(slots::resolve::<Tts>("delta_drama", &[changed], &profile, Some(&prior)).is_err());
        }
        for key in ["unitId", "targetId", "variant", "release_id"] {
            let mut changed = row.clone();
            changed["packages"][0][key] = "other".into();
            assert!(profiles::resolve(&[changed], &profile, None).is_err());
        }
        let mut missing = row;
        missing["request_params"] = json!([DURATION]);
        assert!(profiles::resolve(&[missing], &profile, None).is_err());
    }
}

struct Drama(ProfileSelection);

impl Session<Tts> for Drama {
    fn process(&mut self, (mut request, fields): (SpeechRequest, Fields), cancelled: Cancel<'_>) -> Check<SpeechRequest> {
        if cancelled() { return Err("cancelled"); }
        if request.model != MODEL { return Err("route_changed"); }
        if request.input.trim().is_empty() || !request.options.is_empty() { return Err("invalid_parameter"); }
        match (&request.voice_ref, &request.reference_text) {
            (None, None) => {}
            (Some(VoiceRef::Wav(bytes)), Some(text)) if !text.trim().is_empty() => {
                let reader = hound::WavReader::new(bytes.as_slice()).map_err(|_| "invalid_reference")?;
                let spec = reader.spec();
                let sample_bytes = usize::from(spec.bits_per_sample.div_ceil(8));
                if spec.sample_rate == 0 || spec.channels == 0 || reader.duration() == 0
                    || sample_bytes == 0 || reader.len() as usize > reader.into_inner().len() / sample_bytes
                {
                    return Err("invalid_reference");
                }
            }
            (Some(VoiceRef::Path(_)), _) => return Err("resource_unverified"),
            _ => return Err("reference_text_required"),
        }
        let selection = ProfileSelection { request: fields, ..self.0.clone() };
        selection.checked(Some(MODEL))?;
        request.options.insert(POSTPROCESS.into(), false.into());
        for (key, value) in selection.request {
            request.options.insert(key, json!(value));
        }
        Ok(request)
    }
}
