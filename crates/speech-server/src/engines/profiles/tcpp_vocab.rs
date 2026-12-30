use super::{slots::{self, Cancel, Check}, ProfileSnapshot};
use acpp_server::{TranscribeRequest, Transcript};
use serde_json::{json, Value};

const MODEL: &str = "parakeet-v3";
const PROTOCOL: &str = "parakeet-tdt-v3";
const RELEASE: &str = "d8d8c32cb2017c57e5307767343e97870f8a7f53";

pub(super) fn register() -> Vec<slots::Registration> {
    vec![slots::Registration {
        route: slots::Route {
            engine: "audio.cpp", family: "parakeet_tdt", model: MODEL,
            task: "asr", mode: acpp_server::Mode::Offline,
        },
        unit: slots::Unit::Builtin("parakeet"),
        protocol: PROTOCOL,
        abi: "gguf",
        verify,
        handler: slots::Handler::Asr(plan),
    }]
}

pub(super) fn matches(row: &Value) -> bool {
    row["engine"] == "audio.cpp" && row["family"] == "parakeet_tdt" && row["model"] == MODEL
        && row["task"] == "asr" && row["mode"] == "offline"
}

fn verify(row: &Value) -> Check<()> {
    if !matches(row) || row["protocol"] != PROTOCOL || row["abi"] != "gguf" {
        return Err("unsupported_model");
    }
    if row["actual_device"].is_null() || row["backend"] != row["planned_backend"]
        || row["backend"].as_str().is_none_or(str::is_empty)
        || !row["request_params"].as_array().is_some_and(|keys| keys.iter().any(|k| k == "hotwords"))
    {
        return Err("probe_required");
    }
    let mut selected = row["packages"].as_array().ok_or("packages_absent")?.iter()
        .filter(|pkg| pkg["selected"] == true);
    let pkg = selected.next().ok_or("package_not_selected")?;
    if selected.next().is_some() || pkg["installed"] != true || pkg["restartRequired"] == true
        || row["restartRequired"] == true || !row["packageReason"].is_null()
        || pkg["unitId"] != "parakeet" || pkg["variant"] != "q8_0"
        || row.get("variant").is_some_and(|v| v != "q8_0")
        || row["release_id"] != RELEASE || row["generation"].as_str().is_none_or(str::is_empty)
        || ["generation", "files", "release_id", "protocol", "abi", "route_id", "revision"].iter()
            .any(|key| pkg[*key] != row[*key])
        || pkg["targetId"] != row["plannedTargetId"]
        || row["runningReleaseId"].as_str().is_some_and(|id| id != RELEASE)
        || row["files"] != json!([{"role":"weights","fileId":"parakeet-weights","bytes":739508576,"missing":false}])
    {
        return Err("generation_changed");
    }
    Ok(())
}

pub(super) fn vocabulary(request: &Value) -> Check<Vec<String>> {
    let fields = request.as_object().ok_or("invalid_request")?;
    let Some(value) = fields.get("vocabulary") else { return Ok(Vec::new()) };
    let terms = value.as_array().ok_or("invalid_vocabulary")?;
    i32::try_from(terms.len()).map_err(|_| "too_many_terms")?;
    terms.iter().map(|value| {
        let term = value.as_str().ok_or("invalid_vocabulary")?;
        if term.trim().is_empty() || term.contains('\0') || term.len() > i32::MAX as usize {
            return Err("invalid_vocabulary");
        }
        Ok(term.to_owned())
    }).collect()
}

struct Recognition {
    profile: ProfileSnapshot,
    terms: Vec<String>,
}

fn plan(profile: &ProfileSnapshot, cancelled: Cancel<'_>) -> Check<Box<dyn slots::Session<slots::Asr>>> {
    Ok(Box::new(open(profile, cancelled)?))
}

fn open(profile: &ProfileSnapshot, cancelled: Cancel<'_>) -> Check<Recognition> {
    if cancelled() { return Err("cancelled"); }
    if !matches(profile.selection.checked(Some(MODEL))?) { return Err("unsupported_mode"); }
    if profile.binding[0] != RELEASE || profile.binding[1] != PROTOCOL || profile.binding[2] != "gguf"
        || profile.binding[3].as_str().is_none_or(str::is_empty) || profile.actual_device.is_null()
    {
        return Err("missing_contract");
    }
    let request = serde_json::to_value(&profile.selection.request).map_err(|_| "invalid_request")?;
    Ok(Recognition { profile: profile.clone(), terms: vocabulary(&request)? })
}

fn recognize(input: slots::Recognition, terms: &[String], cancelled: Cancel<'_>,
    call: impl FnOnce(&TranscribeRequest) -> Result<Transcript, acpp_server::AcppError>,
) -> Check<slots::Transcript> {
    if cancelled() { return Err("cancelled"); }
    if input.prompt.is_some() { return Err("unsupported_prompt"); }
    if !matches!(input.language.as_str(), "" | "auto") { return Err("unsupported_language"); }
    let mut request = TranscribeRequest {
        model: MODEL.into(), wav: input.wav, language: None, prompt: None,
        options: Default::default(), within: None,
    };
    if !terms.is_empty() {
        request.options.insert("hotwords".into(), json!(terms));
    }
    if cancelled() { return Err("cancelled"); }
    let result = call(&request);
    if cancelled() { return Err("cancelled"); }
    let result = result.map_err(|error| match error {
        acpp_server::AcppError::Cancelled => "cancelled",
        acpp_server::AcppError::Input { .. } => "invalid_audio",
        _ => "recognition_failed",
    })?;
    if !result.text.is_empty() && result.words.is_empty() { return Err("missing_timing"); }
    let words: Vec<_> = result.words.into_iter().map(|w| dub_asr::Word {
        word: w.text, start: w.start, end: w.end,
    }).collect();
    if words.iter().any(|w| !w.start.is_finite() || !w.end.is_finite() || w.start < 0.0 || w.end < w.start) {
        return Err("invalid_timestamps");
    }
    Ok(slots::Transcript {
        segments: dub_asr::segment_words(&words, dub_asr::SEG_MAX_GAP, dub_asr::SEG_MAX_DUR),
        detected_language: result.language,
    })
}

impl slots::Session<slots::Asr> for Recognition {
    fn process(&mut self, input: slots::Recognition, cancelled: Cancel<'_>) -> Check<slots::Transcript> {
        super::with_asr_server(&self.profile, MODEL, cancelled, |server| {
            recognize(input, &self.terms, cancelled, |request| server.transcribe_details(request))
        })
    }
}

pub(super) fn batch(profile: &ProfileSnapshot, inputs: Vec<slots::Recognition>, cancelled: Cancel<'_>)
    -> Check<Vec<Check<slots::Transcript>>>
{
    let session = open(profile, cancelled)?;
    super::with_asr_server(profile, MODEL, cancelled, |server| {
        run_batch(inputs, &session.terms, cancelled, |request| server.transcribe_details(request))
    })
}

fn run_batch(inputs: Vec<slots::Recognition>, terms: &[String], cancelled: Cancel<'_>,
    mut call: impl FnMut(&TranscribeRequest) -> Result<Transcript, acpp_server::AcppError>,
) -> Check<Vec<Check<slots::Transcript>>> {
    let mut results = Vec::with_capacity(inputs.len());
    for input in inputs {
        let result = recognize(input, terms, cancelled, &mut call);
        if matches!(result, Err("cancelled")) { return Err("cancelled"); }
        results.push(result);
    }
    Ok(results)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engines::profiles::{route_id, ProfileSelection};

    fn input(wav: &str) -> slots::Recognition {
        slots::Recognition { wav: wav.into(), language: "auto".into(), prompt: None }
    }

    fn route() -> Value {
        let mut row = json!({
            "engine":"audio.cpp","family":"parakeet_tdt","model":MODEL,"task":"asr","mode":"offline",
            "planned_backend":"cpu","backend":"cpu","actual_device":"cpu","installed":true,
            "available":true,"usable":true,"running":true,"protocol":PROTOCOL,"abi":"gguf",
            "release_id":RELEASE,"generation":"g1","request_params":["hotwords"],
            "files":[{"role":"weights","fileId":"parakeet-weights","bytes":739508576,"missing":false}]
        });
        row["route_id"] = route_id(&row).into();
        row["packages"] = json!([{
            "selected":true,"installed":true,"unitId":"parakeet","variant":"q8_0",
            "release_id":RELEASE,"generation":"g1","protocol":PROTOCOL,"abi":"gguf",
            "route_id":row["route_id"],"files":row["files"]
        }]);
        row
    }

    #[test]
    fn eng_routes_vocabulary_is_private_and_scoped_to_one_book() {
        let row = route();
        let routes = std::slice::from_ref(&row);
        for request in [json!({"vocabulary":["Ёж"," New Town ","ёж","Ёж"]}),
            json!({"vocabulary":["北京"]}), json!({"vocabulary":[]}), json!({})]
        {
            let saved: ProfileSelection = serde_json::from_value(json!({
                "route_id":row["route_id"],"request":request
            })).unwrap();
            assert!(!format!("{saved:?}").contains("New Town"));
            let restored = json!(saved);
            assert_eq!(restored["request"], request);
            let selection = serde_json::from_value(restored).unwrap();
            let bound = slots::resolve::<slots::Asr>("tcpp_vocab", routes, &selection, None).unwrap().unwrap();
            let session = open(bound.snapshot(), &|| false).unwrap();
            recognize(input("file.wav"), &session.terms, &|| false, |wire| {
                assert_eq!(wire.model, MODEL);
                assert!(wire.language.is_none() && wire.prompt.is_none());
                if request["vocabulary"].as_array().is_some_and(|v| !v.is_empty()) {
                    assert_eq!(json!(wire.options), json!({"hotwords":request["vocabulary"]}));
                } else {
                    assert!(wire.options.is_empty());
                }
                Ok(Transcript::default())
            }).unwrap();
        }
    }

    #[test]
    fn eng_routes_vocabulary_batch_preserves_positions_and_word_times() {
        let terms = vocabulary(&json!({"vocabulary":["A B","Я","A B"]})).unwrap();
        let mut calls = Vec::new();
        let results = run_batch(vec![input("a"),input("b"),input("c")], &terms, &|| false, |wire| {
            calls.push(wire.wav.clone());
            assert_eq!(wire.options["hotwords"], json!(["A B","Я","A B"]));
            if calls.len() == 2 { return Err(acpp_server::AcppError::Protocol("private".into())); }
            Ok(Transcript {
                text:"word".into(), language:Some("en".into()),
                words:vec![acpp_server::TranscriptWord {
                    text:"word".into(), start:0.2, end:0.4, confidence:1.0,
                }], ..Default::default()
            })
        }).unwrap();
        assert_eq!(calls, ["a","b","c"].map(std::path::PathBuf::from));
        assert_eq!(results.len(), 3);
        assert_eq!(results[1].as_ref().err(), Some(&"recognition_failed"));
        for index in [0, 2] {
            let result = results[index].as_ref().unwrap();
            assert_eq!(result.detected_language.as_deref(), Some("en"));
            let word = &result.segments[0].words[0];
            assert_eq!((word.start, word.end), (0.2, 0.4));
        }
        assert_eq!(recognize(input("a"), &terms, &|| false, |_| Ok(Transcript {
            text:"untimed".into(), ..Default::default()
        })).err(), Some("missing_timing"));
    }

    #[test]
    fn eng_routes_vocabulary_rejects_invalid_terms_without_echo() {
        let row = route();
        for bad in [json!([""]), json!([" \t"]), json!(["private\u{0}name"]), json!([1]),
            json!(null), json!("private"), json!([["private"]])]
        {
            assert_eq!(vocabulary(&json!({"vocabulary": bad})), Err("invalid_vocabulary"));
            assert!(serde_json::from_value::<ProfileSelection>(json!({
                "route_id":row["route_id"],"request":{"vocabulary":bad}
            })).is_err());
        }
    }

    #[test]
    fn eng_routes_vocabulary_requires_verified_offline_tdt_and_hotwords() {
        assert_eq!(verify(&route()), Ok(()));
        for (key, value) in [
            ("engine",json!("transcribe.cpp")), ("family",json!("parakeet_ctc")),
            ("model",json!("parakeet-ultra")), ("task",json!("diar")), ("mode",json!("streaming")),
            ("protocol",json!("ctc")), ("abi",json!("unknown")), ("release_id",json!("foreign")),
            ("generation",json!("old")), ("actual_device",Value::Null), ("backend",json!("cuda")),
            ("request_params",json!(["vocabulary"])), ("files",json!(["other"])), ("packages",Value::Null),
        ] {
            let mut row = route();
            row[key] = value;
            assert!(verify(&row).is_err(), "{key}");
            if !matches(&row) {
                assert!(serde_json::from_value::<ProfileSelection>(json!({
                    "route_id":route_id(&row),"request":{"vocabulary":["phrase"]}
                })).is_err());
            }
        }
        let mut row = route();
        row["packages"][0]["variant"] = "ctc".into();
        assert!(verify(&row).is_err());
        let mut selection: ProfileSelection = serde_json::from_value(json!({"route_id":row["route_id"]})).unwrap();
        let routes = [route()];
        assert!(slots::resolve::<slots::Live>("tcpp_vocab", &routes, &selection, None).unwrap().is_none());
        selection.target_id = Some("absent".into());
        assert!(slots::resolve::<slots::Asr>("tcpp_vocab", &routes, &selection, None).is_err());
    }

    #[test]
    fn eng_routes_vocabulary_cancellation_discards_late_output_and_allows_retry() {
        let stop = std::cell::Cell::new(false);
        let result = run_batch(vec![input("a"), input("b")], &[], &|| stop.get(), |_| {
            assert!(!stop.replace(true));
            Ok(Transcript::default())
        });
        assert_eq!(result.err(), Some("cancelled"));
        assert_eq!(recognize(input("a"), &[], &|| stop.get(), |_| panic!()).err(), Some("cancelled"));
        stop.set(false);
        recognize(input("a"), &[], &|| stop.get(), |_| Ok(Transcript::default())).unwrap();
        let mut invalid = input("a");
        invalid.language = "xx".into();
        assert_eq!(recognize(invalid, &[], &|| false, |_| panic!()).err(), Some("unsupported_language"));
        let mut prompt = input("a");
        prompt.prompt = Some("private".into());
        assert_eq!(recognize(prompt, &[], &|| false, |_| panic!()).err(), Some("unsupported_prompt"));
    }
}
