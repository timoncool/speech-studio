use super::slots::{Cancel, Check, Handler, Registration, Route, Session, Tts, Unit};
use super::Fields;
use crate::engines::qwen_tts::ENGINE;
use acpp_server::{Mode, SpeechRequest, VoiceRef};
use serde_json::{json, Value};

#[cfg(test)]
const RELEASE: &str = "b7ee2e8c7459c3bea99da23e3d178125a7d1713c";
const FIELD: &str = "text_conditioning_mode";

pub(super) fn register() -> Vec<Registration> {
    vec![Registration {
        route: Route {
            engine: "audio.cpp", family: "qwen3_tts", model: ENGINE,
            task: "tts", mode: Mode::Streaming,
        },
        unit: Unit::Builtin(ENGINE),
        protocol: "audiocpp-qwen",
        abi: "gguf",
        verify,
        handler: Handler::Tts(|snapshot, cancelled| {
            if cancelled() { return Err("cancelled"); }
            snapshot.selection.checked(Some(ENGINE))?;
            Ok(Box::new(Base))
        }),
    }]
}

fn verify(row: &Value) -> Check<()> {
    let packages = row["packages"].as_array().ok_or("packages_absent")?;
    let mut selected = packages.iter().filter(|p| p["selected"] == true);
    let package = selected.next().ok_or("not_selected")?;
    if selected.next().is_some() || package["installed"] != true || package["busy"] != false
        || package["restartRequired"] != false || row["restartRequired"] == true
    {
        return Err("unavailable");
    }
    if package["route_id"] != row["route_id"] || package["generation"] != row["generation"]
        || package["release_id"] != row["release_id"] || package["files"] != row["files"]
        || package["targetId"] != row["plannedTargetId"] || package["revision"] != row["revision"]
        || (!row["runningReleaseId"].is_null() && row["runningReleaseId"] != row["release_id"])
        || (!row["selectedReleaseId"].is_null() && row["selectedReleaseId"] != row["release_id"])
    {
        return Err("generation_changed");
    }
    let base = match (package["unitId"].as_str(), package["variant"].as_str()) {
        (Some(ENGINE), Some("q4_k_m")) => "qwen3-tts-base",
        (Some("qwen3-tts-q8_0"), Some("q8_0")) => "qwen3-tts-q8_0-base",
        _ => return Err("package_incompatible"),
    };
    let files = package["files"].as_array().ok_or("artifact_missing")?;
    let dependencies = package["dependencies"].as_array().ok_or("missing_release")?;
    if package["protocol"] != "audiocpp-qwen" || package["abi"] != "gguf"
        || row["release_id"].as_str().is_none_or(str::is_empty) || dependencies.len() != 1
        || dependencies[0]["unitId"] != "qwen3-tts-codec" || dependencies[0]["releaseId"] != package["release_id"]
        || dependencies[0]["variant"] != "codec"
    {
        return Err("package_incompatible");
    }
    if files.len() != 2 || [("base", base), ("codec", "qwen3-tts-codec-codec")].iter()
        .any(|&(role, id)| !files.iter().any(|f| f["role"] == role && f["fileId"] == id && f["missing"] == false))
    {
        return Err("artifact_missing");
    }
    if !row["request_params"].as_array().is_some_and(|params| params.iter().any(|key| key == FIELD))
        || row["profile_params"]["request"][FIELD] != json!({"type":"string","enum":["prefill","incremental"]})
    {
        return Err("missing_contract");
    }
    Ok(())
}

struct Base;

impl Session<Tts> for Base {
    fn process(&mut self, (request, fields): (SpeechRequest, Fields), cancelled: Cancel<'_>) -> Check<SpeechRequest> {
        if cancelled() { return Err("cancelled"); }
        if fields.keys().any(|key| key != FIELD) { return Err("unknown_request_parameter"); }
        let mode = fields.get(FIELD).map(|value| json!(value));
        condition(request, mode.as_ref())
    }
}

fn condition(mut request: SpeechRequest, mode: Option<&Value>) -> Check<SpeechRequest> {
    if request.model != ENGINE || request.options.contains_key(FIELD) { return Err("route_changed"); }
    if !matches!(&request.voice_ref, Some(VoiceRef::Wav(bytes)) if !bytes.is_empty()) {
        return Err("reference_required");
    }
    if mode.is_some_and(|v| !matches!(v.as_str(), Some("prefill" | "incremental"))) {
        return Err("invalid_parameter");
    }
    if request.reference_text.is_some() {
        if request.options.contains_key("x_vector_only_mode") { return Err("reference_conflict"); }
    } else {
        if request.options.get("x_vector_only_mode") != Some(&Value::Bool(true)) {
            return Err("reference_conflict");
        }
        if let Some(mode) = mode {
            request.options.insert(FIELD.into(), mode.clone());
        }
    }
    Ok(request)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engines::{profiles::{self, slots, ProfileSelection}, qwen_tts};

    fn fixture() -> (Value, ProfileSelection) {
        let mut row = json!({
            "engine":"audio.cpp","model":ENGINE,"family":"qwen3_tts","task":"tts","mode":"streaming",
            "planned_backend":"cpu","backend":"cpu","running":true,"usable":true,"installed":true,"available":true,
            "release_id":RELEASE,"generation":"g1","protocol":"audiocpp-qwen","abi":"gguf",
            "files":[{"role":"base","fileId":"qwen3-tts-base","missing":false},
                {"role":"codec","fileId":"qwen3-tts-codec-codec","missing":false}],
            "request_params":[FIELD]
        });
        let route_id = profiles::route_id(&row);
        row["packages"] = json!([{
            "route_id":route_id,"selected":true,"installed":true,"busy":false,"restartRequired":false,
            "unitId":ENGINE,"variant":"q4_k_m","release_id":RELEASE,"generation":"g1",
            "protocol":"audiocpp-qwen","abi":"gguf","files":row["files"],
            "dependencies":[{"unitId":"qwen3-tts-codec","variant":"codec","releaseId":RELEASE}]
        }]);
        profiles::describe(std::slice::from_mut(&mut row));
        (row, serde_json::from_value(json!({"route_id":route_id})).unwrap())
    }

    #[test]
    fn registered_base_does_not_claim_a_missing_string_contract() {
        let (row, selection) = fixture();
        assert_eq!(slots::speech_slug(&row), Ok("delta_qwen"));
        assert!(row["profile_slug"].is_null());
        let routes = [row];
        assert!(matches!(slots::resolve::<Tts>("delta_qwen", &routes, &selection, None),
            Err("missing_contract")));
        assert!(slots::resolve::<slots::Asr>("delta_qwen", &routes, &selection, None).unwrap().is_none());
        assert!(selection.checked(Some(qwen_tts::ENGINE_STRESS)).is_err());
        for value in [json!("file:///voice"), json!(true), json!(1)] {
            let input = json!({"route_id":selection.route_id,"request":{(FIELD):value}});
            if let Ok(profile) = serde_json::from_value::<ProfileSelection>(input) {
                assert!(profile.checked(Some(ENGINE)).is_err());
            }
        }
    }

    #[test]
    fn params_and_capture_reject_incompatible_choices_without_loading_a_talker() {
        let (_, selection) = fixture();
        let mut params = crate::engines::tts_host::Params {
            model_profile: Some(selection.clone()), ..Default::default()
        };
        assert!(params.checked_for(Some(ENGINE)).is_ok());
        assert!(params.checked_for(Some(qwen_tts::ENGINE_STRESS)).is_err());
        let root = tempfile::tempdir().unwrap();
        let result = profiles::synthesis::Session::capture(root.path(), root.path(), ENGINE, &selection);
        assert_eq!(result.unwrap_err(), "unsupported_mode");
        params.model_profile.as_mut().unwrap().request.insert(FIELD.into(), profiles::Parameter::Flag(true));
        assert!(params.checked_for(Some(ENGINE)).is_err());
    }

    #[tokio::test]
    async fn selection_api_and_mcp_reject_untrusted_modes() {
        use crate::app::agent::{run_for_agent, tools};
        let (_, selection) = fixture();
        let tool = tools().iter().find(|tool| tool.name == "models_select").unwrap();
        for mode in ["file:///voice", "https://example.invalid", "incremental --exec"] {
            let args = json!({
                "route_id":selection.route_id, "release_id":RELEASE, "request":{(FIELD):mode}
            });
            assert!(serde_json::from_value::<profiles::packages::Input>(args.clone()).is_err());
            assert_eq!(run_for_agent(tool, &args).await.err().as_deref(), Some("invalid selection"));
        }
    }

    #[test]
    fn rejects_wrong_package_or_changed_target_before_dispatch() {
        let (row, selection) = fixture();
        for (key, value, reason) in [
            ("installed", json!(false), "unavailable"),
            ("busy", json!(true), "unavailable"),
            ("release_id", json!("other"), "generation_changed"),
            ("targetId", json!("other"), "generation_changed"),
            ("revision", json!("old"), "generation_changed"),
            ("unitId", json!("qwen3-tts-customvoice"), "package_incompatible"),
            ("dependencies", json!([]), "package_incompatible"),
        ] {
            let mut changed = row.clone();
            changed["packages"][0][key] = value;
            assert_eq!(slots::resolve::<Tts>("delta_qwen", &[changed], &selection, None).err(), Some(reason));
        }
        let previous = profiles::resolve(std::slice::from_ref(&row), &selection, None).unwrap();
        let mut changed = row;
        changed["generation"] = json!("g2");
        assert_eq!(slots::resolve::<Tts>("delta_qwen", &[changed], &selection, Some(&previous)).err(),
            Some("generation_changed"));
    }

    fn phrase(audio: &[f32], transcript: Option<&str>, mode: Option<&str>) -> SpeechRequest {
        crate::engines::qwen_runtime::tests::prepared_request(false, &qwen_tts::Say {
            text: "За́мок.", lang: "ru", speaker: None, reference: Some((audio, transcript)),
            instruct: None, seed: 17, temperature: 0.7, top_k: 50, top_p: 0.9, max_new_tokens: 20,
        }, |request| condition(request, mode.map(Value::from).as_ref()).unwrap())
    }

    #[test]
    fn conditioning_changes_only_the_current_x_vector_request() {
        let samples = [0.1, -0.2];
        for transcript in [None, Some("Образец.")] {
            let original = phrase(&samples, transcript, None);
            assert!(!original.options.contains_key(FIELD));
            for mode in ["prefill", "incremental"] {
                let request = phrase(&samples, transcript, Some(mode));
                let mut expected = original.options.clone();
                if transcript.is_none() {
                    expected.insert(FIELD.into(), json!(mode));
                    assert_eq!(expected["x_vector_only_mode"], true);
                } else {
                    assert!(!expected.contains_key("x_vector_only_mode"));
                }
                assert_eq!(request.options, expected);
                assert_eq!(request.reference_text.as_deref(), transcript);
                assert_eq!(request.language.as_deref(), Some("russian"));
                assert_eq!(request.input, "За́мок.");
                let Some(VoiceRef::Wav(bytes)) = request.voice_ref else { panic!("missing reference") };
                assert_eq!(bytes, crate::audio::wavio::encode_wav(&samples, 24_000, 1));
            }
            let mut session = Base;
            assert!(matches!(session.process((original.clone(), Fields::new()), &|| true), Err("cancelled")));
            let retry = session.process((original.clone(), Fields::new()), &|| false).unwrap();
            assert_eq!(retry.options, original.options);
        }
    }

    #[test]
    fn rejects_conflicting_reference_and_wrong_model() {
        let mut request = phrase(&[0.25], None, None);
        assert!(condition(request.clone(), Some(&json!("unknown"))).is_err());
        request.reference_text = Some("Transcript".into());
        assert!(condition(request.clone(), Some(&json!("prefill"))).is_err());
        request.reference_text = None;
        request.model = qwen_tts::ENGINE_STRESS.into();
        assert!(condition(request, Some(&json!("incremental"))).is_err());
    }
}
