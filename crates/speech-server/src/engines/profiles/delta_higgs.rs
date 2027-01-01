use super::slots::{Cancel, Check, Handler, Registration, Route, Session, Tts, Unit};
use super::{Fields, Parameter};
use crate::engines::acpp::HIGGS;
use acpp_server::{Mode, SpeechRequest, VoiceRef};
use serde_json::{json, Value};

#[cfg(test)]
const RELEASE: &str = "c6e9db5a2062c15accc1b9bfa54d927bbdb124dc";
const PREFILL: &str = "reference_prefill_mode";
const RETRY: &str = "retry_on_token_limit";
const ROLES: [&str; 6] = [
    "weights", "config", "chat-template", "tokenizer", "tokenizer-config",
    "higgs-audio-v2-tokenizer-config",
];

pub(super) fn register() -> Vec<Registration> {
    vec![Registration {
        route: Route {
            engine: "audio.cpp", family: "higgs_audio_tts", model: HIGGS,
            task: "clon", mode: Mode::Streaming,
        },
        unit: Unit::Builtin(HIGGS),
        protocol: "higgs",
        abi: "gguf",
        verify,
        handler: Handler::Tts(|snapshot, cancelled| {
            if cancelled() { return Err("cancelled"); }
            let row = snapshot.selection.checked(Some(HIGGS))?;
            let mode = if row["mode"] == json!(Mode::Offline) {
                Mode::Offline
            } else if row["mode"] == json!(Mode::Streaming) {
                Mode::Streaming
            } else {
                return Err("unsupported_mode");
            };
            session_options(json!(snapshot.selection.session))?;
            Ok(Box::new(Higgs { mode }))
        }),
    }]
}

pub(super) fn session_options(session: Value) -> Check<serde_json::Map<String, Value>> {
    let Value::Object(fields) = session else { return Err("invalid_parameter") };
    if fields.keys().any(|k| k != PREFILL) {
        return Err("unknown_session_parameter");
    }
    if let Some(value) = fields.get(PREFILL) {
        if !matches!(value.as_str(), Some("auto" | "exact" | "full")) {
            return Err("invalid_parameter");
        }
    }
    Ok(fields)
}

pub(super) fn package<'a>(row: &'a Value, generation: &str) -> Check<&'a Value> {
    let packages = row["packages"].as_array().ok_or("packages_absent")?;
    let mut selected = packages.iter().filter(|p| p["selected"] == true);
    let package = selected.next().ok_or("not_selected")?;
    if selected.next().is_some() || package["generation"] != generation || package["installed"] != true {
        return Err("generation_changed");
    }
    let unit = match package["variant"].as_str() {
        Some("q8_0") => HIGGS,
        Some("q6_k") => "higgs-q6_k",
        Some("q4_k_m") => "higgs-q4_k_m",
        _ => return Err("package_incompatible"),
    };
    if package["unitId"] != unit || package["family"] != "audio" || package["release_id"] != row["release_id"]
        || package["protocol"] != "higgs" || package["abi"] != "gguf"
        || package["route_id"] != row["route_id"] || !row["packageReason"].is_null()
    {
        return Err("package_incompatible");
    }
    if package["targetId"] != row["plannedTargetId"] || package["revision"] != row["revision"] {
        return Err("target_conflict");
    }
    let files = package["files"].as_array().ok_or("layout_denied")?;
    if files.len() != ROLES.len() || !ROLES.iter().all(|role| files.iter().any(|file| {
        file["role"] == *role && file["fileId"] == format!("{unit}-{role}")
            && file["missing"] == false && file["bytes"].as_u64().is_some_and(|bytes| bytes > 0)
    })) {
        return Err("layout_denied");
    }
    Ok(package)
}

fn verify(row: &Value) -> Check<()> {
    let selected = package(row, row["generation"].as_str().ok_or("identity_unknown")?)?;
    if row["release_id"].as_str().is_none_or(str::is_empty) || row["files"] != selected["files"]
        || row["runningReleaseId"] != row["release_id"]
    {
        return Err("generation_changed");
    }
    if !row["session_params"].as_array().is_some_and(|names| names.iter().any(|name| name == PREFILL)) {
        return Err("missing_contract");
    }
    Ok(())
}

struct Higgs {
    mode: Mode,
}

impl Session<Tts> for Higgs {
    fn process(&mut self, (mut request, fields): (SpeechRequest, Fields), cancelled: Cancel<'_>) -> Check<SpeechRequest> {
        if cancelled() { return Err("cancelled"); }
        if request.model != HIGGS { return Err("route_changed"); }
        if !matches!(&request.voice_ref, Some(VoiceRef::Path(path)) if !path.as_os_str().is_empty()) {
            return Err("reference_required");
        }
        if fields.keys().any(|key| key != RETRY) || request.options.contains_key(PREFILL)
            || request.options.contains_key(RETRY)
        {
            return Err("unknown_request_parameter");
        }
        if let Some(value) = fields.get(RETRY) {
            let Parameter::Flag(enabled) = value else { return Err("invalid_parameter") };
            if self.mode != Mode::Offline { return Err("unsupported_mode"); }
            if *enabled && request.options.get("allow_incomplete_generation") != Some(&Value::Bool(false)) {
                return Err("incompatible_parameters");
            }
            // The engine alone observes EOC and can retry a chunk within the original call.
            request.options.insert(RETRY.into(), json!(enabled));
        }
        Ok(request)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engines::profiles::{self, slots, ProfileSelection};
    use std::time::Duration;

    fn fixture(unit: &str, quant: &str) -> (Vec<Value>, ProfileSelection) {
        let files: Vec<_> = ROLES.iter().map(|role| json!({
            "role":role, "fileId":format!("{unit}-{role}"), "bytes":12, "missing":false
        })).collect();
        let mut row = json!({
            "engine":"audio.cpp","family":"higgs_audio_tts","model":HIGGS,"task":"clon",
            "mode":Mode::Streaming,"planned_backend":"cpu","backend":"cpu",
            "running":true,"usable":true,"installed":true,"available":true,
            "release_id":RELEASE,"runningReleaseId":RELEASE,"generation":"first",
            "protocol":"higgs","abi":"gguf","files":files,"session_params":[PREFILL]
        });
        row["route_id"] = profiles::route_id(&row).into();
        row["packages"] = json!([{
            "route_id":row["route_id"],"unitId":unit,"variant":quant,"family":"audio",
            "generation":"first","installed":true,"selected":true,"release_id":RELEASE,
            "protocol":"higgs","abi":"gguf","files":files
        }]);
        let selection = serde_json::from_value(json!({"route_id":row["route_id"]})).unwrap();
        (vec![row], selection)
    }

    fn phrase() -> SpeechRequest {
        SpeechRequest {
            model: HIGGS.into(), input: "test".into(), language: None, reference_text: None,
            voice_ref: Some(VoiceRef::Path("test.wav".into())), stall: Duration::from_secs(12),
            options: [("seed".into(), json!(17)), ("allow_incomplete_generation".into(), json!(false))]
                .into_iter().collect(),
        }
    }

    #[test]
    fn builtin_cloning_preserves_quant_and_rejects_stream_retry() {
        for (unit, quant) in [(HIGGS, "q8_0"), ("higgs-q6_k", "q6_k"), ("higgs-q4_k_m", "q4_k_m")] {
            let (mut rows, selection) = fixture(unit, quant);
            profiles::describe(&mut rows);
            assert_eq!(rows[0]["profile_slug"], "delta_higgs");
            assert_eq!(slots::speech_slug(selection.checked(Some(HIGGS)).unwrap()), Ok("delta_higgs"));
            let bind = || slots::resolve::<Tts>("delta_higgs", &rows, &selection, None).unwrap().unwrap();
            let result = bind().run(&rows, (phrase(), Fields::new()), &|| false).unwrap();
            assert_eq!(result.options, phrase().options);
            assert_eq!(result.model, HIGGS);
            assert_eq!(bind().run(&rows, (phrase(), Fields::new()), &|| true).err(), Some("cancelled"));
            let retry = Fields::from([(RETRY.into(), Parameter::Flag(true))]);
            assert_eq!(bind().run(&rows, (phrase(), retry), &|| false).err(), Some("unsupported_mode"));
            let mut invalid = selection.clone();
            invalid.request.insert(RETRY.into(), Parameter::Flag(true));
            assert!(invalid.checked(Some(HIGGS)).is_err());
            assert!(profiles::resolve(&rows, &invalid, None).is_err());
            assert!(slots::resolve::<slots::Asr>("delta_higgs", &rows, &selection, None).unwrap().is_none());
        }
    }

    #[test]
    fn shared_synthesis_refuses_stream_retry_before_loading() {
        let dir = tempfile::tempdir().unwrap();
        let (_, mut selection) = fixture(HIGGS, "q8_0");
        selection.request.insert(RETRY.into(), Parameter::Flag(true));
        let params: crate::engines::tts_host::Params = serde_json::from_value(json!({
            "model_profile":selection
        })).unwrap();
        let result = profiles::synthesis::Session::capture(dir.path(), dir.path(), HIGGS,
            params.model_profile.as_ref().unwrap());
        assert_eq!(result.unwrap_err(), "unknown_request_parameter");
    }

    #[test]
    fn no_unverified_or_stale_binding() {
        let (rows, selection) = fixture(HIGGS, "q8_0");
        for key in ["installed", "running", "usable"] {
            let mut changed = rows.clone();
            changed[0][key] = false.into();
            profiles::describe(&mut changed);
            assert!(changed[0]["profile_slug"].is_null());
        }
        for key in ["release_id", "generation", "task", "runningReleaseId", "plannedTargetId"] {
            let bound = slots::resolve::<Tts>("delta_higgs", &rows, &selection, None).unwrap().unwrap();
            let mut changed = rows.clone();
            changed[0][key] = "other".into();
            assert!(bound.run(&changed, (phrase(), Fields::new()), &|| false).is_err());
        }
        let mut changed = rows.clone();
        changed[0]["packages"][0]["files"][0]["missing"] = true.into();
        assert_eq!(verify(&changed[0]), Err("layout_denied"));
        changed[0]["packages"][0]["unitId"] = "audio8".into();
        assert_eq!(verify(&changed[0]), Err("package_incompatible"));
        let mut missing = rows;
        missing[0]["session_params"] = json!([]);
        assert_eq!(slots::resolve::<Tts>("delta_higgs", &missing, &selection, None).err(), Some("missing_contract"));
        profiles::describe(&mut missing);
        assert!(missing[0]["profile_slug"].is_null());
    }

    #[test]
    fn only_native_session_modes_with_reference() {
        let dir = tempfile::tempdir().unwrap();
        let mut entry = acpp_server::ModelEntry::higgs_tts(HIGGS, &dir.path().join("q8_0.gguf"));
        for mode in ["auto", "exact", "full"] {
            entry.session_options = session_options(json!({(PREFILL):mode})).unwrap();
            assert_eq!(entry.session_options[PREFILL], mode);
            assert_eq!(entry.session_options.len(), 1);
        }
        for value in [json!("other"), json!(true), json!(2), Value::Null] {
            assert!(session_options(json!({(PREFILL):value})).is_err());
        }
        assert!(session_options(json!({(RETRY):true})).is_err());
        let mut request = phrase();
        request.voice_ref = None;
        let mut session = Higgs { mode: Mode::Streaming };
        assert_eq!(session.process((request, Fields::new()), &|| false).err(), Some("reference_required"));
    }

    #[test]
    fn offline_policy_is_one_request_and_never_leaks() {
        let mut session = Higgs { mode: Mode::Offline };
        let retry = Fields::from([(RETRY.into(), Parameter::Flag(true))]);
        let result = session.process((phrase(), retry.clone()), &|| false).unwrap();
        assert_eq!(json!(result.options), json!({"seed":17,"allow_incomplete_generation":false,(RETRY):true}));
        assert_eq!(result.stall, phrase().stall);
        assert_eq!(session.process((phrase(), Fields::new()), &|| false).unwrap().options, phrase().options);
        for incomplete in [json!(true), Value::Null, json!("false")] {
            let mut request = phrase();
            request.options.insert("allow_incomplete_generation".into(), incomplete);
            assert_eq!(session.process((request, retry.clone()), &|| false).err(), Some("incompatible_parameters"));
        }
        assert_eq!(session.process((phrase(), retry), &|| true).err(), Some("cancelled"));
    }
}
