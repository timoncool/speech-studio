use super::slots::{Cancel, Check, Handler, Registration, Route, Session, Tts, Unit};
use super::{Fields, Parameter};
use acpp_server::{Mode, SpeechRequest, VoiceRef};
use serde_json::{json, Value};

const MODEL: &str = "index_tts2";
const PACKAGE: &str = "index_tts2_q8_0";
pub(super) const TRIM: &str = "trim_tail_noise";

pub(super) fn route() -> Value {
    let mut row = crate::components::capabilities::route("audio.cpp", MODEL, MODEL, "tts", Mode::Offline, false);
    row["reason"] = "missing_release".into();
    row["packages"] = json!([]);
    row
}

pub(super) fn register() -> Vec<Registration> {
    vec![Registration {
        route: Route { engine: "audio.cpp", family: MODEL, model: MODEL, task: "tts", mode: Mode::Offline },
        unit: Unit::Model {
            id: PACKAGE, variant: "q8_0",
            files: &[("weights", "IndexTTS2-GGUF/index-tts2-q8_0.gguf")],
        },
        protocol: MODEL,
        abi: "gguf",
        verify,
        handler: Handler::Tts(|snapshot, _| {
            snapshot.selection.checked(Some(MODEL))?;
            Ok(Box::new(IndexTail))
        }),
    }]
}

fn verify(row: &Value) -> Check<()> {
    let packages = row["packages"].as_array().ok_or("missing_release")?;
    let mut selected = packages.iter().filter(|p| p["selected"] == true);
    let package = selected.next().ok_or("missing_release")?;
    if selected.next().is_some() || package["unitId"] != PACKAGE || package["variant"] != "q8_0"
        || package["installed"] != true || package["restartRequired"] == true
        || package["protocol"] != MODEL || package["abi"] != "gguf"
        || package["files"].as_array().is_none_or(|files| files.len() != 1
            || files[0]["role"] != "weights" || files[0]["missing"] != false)
    {
        return Err("package_incompatible");
    }
    if ["route_id", "release_id", "generation", "files", "revision"].iter().any(|&k| package[k] != row[k])
        || row["runningReleaseId"] != row["release_id"] || package["targetId"] != row["plannedTargetId"]
    {
        return Err("generation_changed");
    }
    if row["request_params"].as_array().is_none_or(|params| !params.iter().any(|p| p == TRIM)) {
        return Err("missing_contract");
    }
    Ok(())
}

struct IndexTail;

impl Session<Tts> for IndexTail {
    fn process(&mut self, (mut request, fields): (SpeechRequest, Fields), cancelled: Cancel<'_>) -> Check<SpeechRequest> {
        if cancelled() { return Err("cancelled"); }
        if request.model != MODEL { return Err("route_changed"); }
        if !matches!(request.language.as_deref(), Some("zh" | "en")) {
            return Err("unsupported_language");
        }
        if !matches!(&request.voice_ref, Some(VoiceRef::Path(path)) if path.is_file()) {
            return Err("reference_missing");
        }
        if fields.keys().any(|key| key != TRIM) { return Err("unknown_request_parameter"); }
        request.options.remove(TRIM);
        match fields.get(TRIM) {
            Some(Parameter::Flag(enabled)) => { request.options.insert(TRIM.into(), json!(enabled)); }
            Some(_) => return Err("invalid_parameter"),
            None => {}
        }
        Ok(request)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engines::profiles::{self, slots, ProfileSelection};
    use std::time::Duration;

    fn fixture() -> (Value, ProfileSelection) {
        let mut row = route();
        row["planned_backend"] = "cpu".into();
        row["backend"] = "cpu".into();
        for key in ["installed", "available", "running", "usable"] {
            row[key] = true.into();
        }
        row["reason"] = Value::Null;
        row["generation"] = "first".into();
        row["release_id"] = "fixture".into();
        row["runningReleaseId"] = "fixture".into();
        row["protocol"] = MODEL.into();
        row["abi"] = "gguf".into();
        row["files"] = json!([{"role":"weights","missing":false}]);
        row["request_params"] = json!([TRIM]);
        row["packages"] = json!([{
            "unitId":PACKAGE,"variant":"q8_0","installed":true,"selected":true,
            "protocol":MODEL,"abi":"gguf","files":row["files"],"release_id":"fixture",
            "route_id":profiles::route_id(&row),"generation":"first"
        }]);
        profiles::describe(std::slice::from_mut(&mut row));
        let choice = serde_json::from_value(json!({"route_id":row["route_id"]})).unwrap();
        (row, choice)
    }

    #[test]
    fn scoped_requests_share_loader_without_carrying_tail_state() {
        let (row, mut choice) = fixture();
        assert_eq!(row["profile_slug"], "index_tail");
        assert_eq!(row["profile_stage"], "tts");
        let key = choice.model_key(MODEL).unwrap();
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("reader.wav");
        crate::audio::wavio::write_mono_f32(&path, &[0.2; 1600], 16000).unwrap();
        let mut request = SpeechRequest {
            model: MODEL.into(), input: "Sing.".into(), language: Some("en".into()),
            voice_ref: Some(VoiceRef::Path(path.clone())), reference_text: None,
            options: Default::default(), stall: Duration::from_secs(2),
        };
        let routes = [row];
        let bound = slots::resolve::<Tts>("index_tail", &routes, &choice, None).unwrap().unwrap();
        let mut handler = bound.open(&|| false).unwrap();
        for flag in [true, false, true] {
            choice.request.insert(TRIM.into(), Parameter::Flag(flag));
            let saved: ProfileSelection = serde_json::from_value(json!(choice)).unwrap();
            assert_eq!(saved.model_key(MODEL).unwrap(), key);
            let bound = slots::resolve::<Tts>("index_tail", &routes, &saved, None).unwrap().unwrap();
            let fields = bound.selection().request.clone();
            let input = if flag { "Sing.".to_string() } else { "Sing along. ".repeat(80) };
            request.input.clone_from(&input);
            request = handler.process((request, fields), &|| false).unwrap();
            assert_eq!(request.input, input);
            assert_eq!(json!(request.options), json!({"trim_tail_noise":flag}));
        }
        assert_eq!(handler.process((request.clone(), Fields::new()), &|| true).err(), Some("cancelled"));
        request = handler.process((request, Fields::new()), &|| false).unwrap();
        assert!(request.options.is_empty());
        request.language = Some("ru".into());
        assert_eq!(handler.process((request.clone(), Fields::new()), &|| false).err(), Some("unsupported_language"));
        request.language = Some("zh".into());
        std::fs::remove_file(path).unwrap();
        assert_eq!(handler.process((request, Fields::new()), &|| false).err(), Some("reference_missing"));
    }

    #[test]
    fn reopening_keeps_project_role_and_block_requests_separate() {
        use crate::engines::tts_host::Params;
        let (_, mut choice) = fixture();
        let mut project = crate::speech::from_text("Book", "Sing.", "Reader");
        project.settings.engine = MODEL.into();
        project.settings.one_voice = false;
        project.settings.params.model_profile = Some(choice.clone());
        let block = &mut project.chapters[0].blocks[0];
        choice.request.insert(TRIM.into(), Parameter::Flag(true));
        project.cast_params.insert(block.speaker.clone(), Params {
            model_profile: Some(choice.clone()), ..Default::default()
        });
        choice.request.insert(TRIM.into(), Parameter::Flag(false));
        block.params = Some(Params { model_profile: Some(choice.clone()), ..Default::default() });
        let mut opened: crate::speech::SpeechProject = serde_json::from_value(json!(project)).unwrap();
        let mut block = opened.chapters[0].blocks[0].clone();
        assert_eq!(opened.params_of(&block).model_profile, Some(choice));
        block.params = None;
        assert_eq!(opened.params_of(&block).model_profile.unwrap().request[TRIM], Parameter::Flag(true));
        opened.settings.one_voice = true;
        assert!(opened.params_of(&block).model_profile.unwrap().request.is_empty());
    }

    #[test]
    fn missing_release_never_loads_audio8() {
        let mut row = route();
        row["planned_backend"] = "cpu".into();
        profiles::describe(std::slice::from_mut(&mut row));
        assert!(row["release_id"].is_null());
        assert_eq!(row["selection_reason"], "missing_release");
        assert_eq!(row["selectable"], false);
        let choice = serde_json::from_value(json!({"route_id":row["route_id"]})).unwrap();
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(profiles::synthesis::Session::capture(dir.path(), dir.path(), MODEL, &choice)
            .unwrap_err(), "missing_release");
    }

    #[test]
    fn rejects_wrong_scope_type_contract_and_stale_identity() {
        let (row, mut choice) = fixture();
        choice.session.insert(TRIM.into(), Parameter::Flag(true));
        assert_eq!(choice.checked(Some(MODEL)).err(), Some("unknown_session_parameter"));
        choice.session.clear();
        choice.request.insert(TRIM.into(), Parameter::Integer(1));
        assert_eq!(choice.checked(Some(MODEL)).err(), Some("invalid_parameter"));
        choice.request.clear();
        let previous = profiles::resolve(std::slice::from_ref(&row), &choice, None).unwrap();
        for field in ["task", "model", "release_id", "generation", "runningReleaseId"] {
            let mut changed = row.clone();
            changed[field] = "foreign".into();
            assert!(slots::resolve::<Tts>("index_tail", &[changed], &choice, Some(&previous)).is_err());
        }
        for field in ["unitId", "variant", "targetId", "release_id"] {
            let mut changed = row.clone();
            changed["packages"][0][field] = "other".into();
            assert!(profiles::resolve(&[changed], &choice, None).is_err());
        }
        let mut missing = row;
        missing["request_params"] = json!([]);
        assert_eq!(profiles::resolve(&[missing], &choice, None).err(), Some("missing_contract"));
    }
}
