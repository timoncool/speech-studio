use super::slots::{self, Asr, Cancel, Check, Recognition, Transcript};
use super::ProfileSnapshot;
use acpp_server::{Mode, TranscribeRequest};
use serde_json::{json, Value};

pub(super) const LANGUAGES: [&str; 14] = [
    "en", "fr", "de", "it", "es", "pt", "el", "nl", "pl", "zh", "ja", "ko", "vi", "ar",
];
#[cfg(test)]
const RELEASE: &str = "0dc9c9307387635eb7731ae879671026c6994824";

struct Model {
    id: &'static str,
    files: &'static [(&'static str, &'static str)],
    bytes: u64,
}

const MODELS: [Model; 2] = [
    Model {
        id: "cohere-transcribe-2.0",
        files: &[("weights", "Cohere-Transcribe-2-GGUF/cohere-transcribe-2.0-q8_0.gguf")],
        bytes: 2_365_879_904,
    },
    Model {
        id: "cohere-transcribe-2.0-nano",
        files: &[("weights", "Cohere-Transcribe-2-GGUF/cohere-transcribe-2.0-nano-q8_0.gguf")],
        bytes: 544_394_400,
    },
];

fn registration(model: &Model) -> slots::Registration {
    slots::Registration {
        route: slots::Route {
            engine: "audio.cpp", family: "cohere_asr2", model: model.id,
            task: "asr", mode: Mode::Offline,
        },
        unit: slots::Unit::Model { id: model.id, variant: "q8_0", files: model.files },
        protocol: model.id,
        abi: "gguf",
        verify,
        handler: slots::Handler::Asr(plan),
    }
}

pub(super) fn register() -> Vec<slots::Registration> {
    MODELS.iter().map(registration).collect()
}

fn verify(row: &Value) -> Check<()> {
    let model = MODELS.iter().find(|m| row["model"] == m.id).ok_or("unsupported_model")?;
    if row["engine"] != "audio.cpp" || row["family"] != "cohere_asr2"
        || row["task"] != "asr" || row["mode"] != "offline"
    {
        return Err("unsupported_mode");
    }
    if row["release_id"].as_str().is_none_or(str::is_empty) || row["protocol"] != model.id || row["abi"] != "gguf" {
        return Err("missing_release");
    }
    if row["backend"] != row["planned_backend"]
        || !matches!(row["backend"].as_str(), Some("cpu" | "cuda" | "metal" | "vulkan"))
    {
        return Err("backend_conflict");
    }
    if row["plannedTargetId"].as_str().is_none_or(str::is_empty)
        || row["runningTargetId"] != row["plannedTargetId"]
    {
        return Err("target_conflict");
    }
    if !row["request_params"].as_array().is_some_and(|params| params.iter().any(|p| p == "return_timestamps")) {
        return Err("missing_contract");
    }
    if !row["languages"].is_null() {
        let languages = row["languages"].as_array().ok_or("unsupported_language")?;
        if languages.len() != LANGUAGES.len()
            || !LANGUAGES.iter().all(|code| languages.iter().any(|lang| lang == *code))
        {
            return Err("unsupported_language");
        }
    }
    let mut selected = row["packages"].as_array().ok_or("packages_absent")?.iter()
        .filter(|p| p["selected"] == true);
    let package = selected.next().ok_or("package_not_selected")?;
    if package["release_id"] != row["release_id"] { return Err("missing_release"); }
    if selected.next().is_some() || package["installed"] != true || package["restartRequired"] == true
        || row["restartRequired"] == true || !row["packageReason"].is_null()
        || package["unitId"] != model.id || package["variant"] != "q8_0"
        || package["targetId"] != row["plannedTargetId"] || row["runningReleaseId"] != row["release_id"]
        || ["generation", "files", "release_id", "protocol", "abi", "route_id", "revision"].iter()
            .any(|key| package[*key] != row[*key])
    {
        return Err("generation_changed");
    }
    if row["files"] != json!([{"role":"weights","fileId":format!("{}-weights", model.id),
        "bytes":model.bytes,"missing":false}])
    {
        return Err("invalid_layout");
    }
    Ok(())
}

struct Offline(ProfileSnapshot);

fn plan(profile: &ProfileSnapshot, cancelled: Cancel<'_>) -> Check<Box<dyn slots::Session<Asr>>> {
    if cancelled() { return Err("cancelled"); }
    Ok(Box::new(Offline(profile.clone())))
}

impl slots::Session<Asr> for Offline {
    fn process(&mut self, input: Recognition, cancelled: Cancel<'_>) -> Check<Transcript> {
        batch(&self.0, vec![input], cancelled)?.pop().ok_or("invalid_batch")?
    }
}

fn request(model: &'static str, input: Recognition) -> Check<TranscribeRequest> {
    if input.prompt.is_some() { return Err("unsupported_prompt"); }
    let language = match input.language.trim() {
        "" | "auto" => None,
        code if LANGUAGES.contains(&code) => Some(code.to_owned()),
        _ => return Err("unsupported_language"),
    };
    Ok(TranscribeRequest {
        model: model.into(), wav: input.wav, language, prompt: None, within: None,
        options: [("return_timestamps".into(), json!(true))].into_iter().collect(),
    })
}

fn transcript(result: acpp_server::Transcript, samples: usize) -> Check<Transcript> {
    let duration = samples as f64 / 16000.0;
    let mut words = Vec::new();
    for w in result.words {
        if !(0.0 <= w.start && w.start <= w.end && w.end <= duration)
            || words.last().is_some_and(|prev: &dub_asr::Word| prev.start > w.start || prev.end > w.end)
        {
            return Err("invalid_timing");
        }
        words.push(dub_asr::Word { word: w.text, start: w.start, end: w.end });
    }
    let segments = if result.text.is_empty() && words.is_empty() {
        Vec::new()
    } else {
        vec![dub_asr::Segment {
            start: words.first().map_or(0.0, |w| w.start),
            end: words.last().map_or(duration, |w| w.end),
            text: result.text, words,
        }]
    };
    Ok(Transcript { segments, detected_language: None })
}

fn run_batch(
    requests: Vec<Check<TranscribeRequest>>, cancelled: Cancel<'_>,
    mut run: impl FnMut(&TranscribeRequest) -> Check<acpp_server::Transcript>,
) -> Check<Vec<Check<Transcript>>> {
    let mut answers = Vec::with_capacity(requests.len());
    for item in requests {
        if cancelled() { return Err("cancelled"); }
        let answer = item.and_then(|req| {
            let (pcm, rate) = crate::audio::wavio::read_mono_f32(&req.wav).map_err(|_| "invalid_audio")?;
            if rate != 16000 || pcm.is_empty() || pcm.iter().any(|s| !s.is_finite()) {
                return Err("invalid_audio");
            }
            let samples = pcm.len();
            drop(pcm);
            if cancelled() { return Err("cancelled"); }
            transcript(run(&req)?, samples)
        });
        if cancelled() { return Err("cancelled"); }
        answers.push(answer);
    }
    Ok(answers)
}

pub(super) fn batch(
    profile: &ProfileSnapshot, inputs: Vec<Recognition>, cancelled: Cancel<'_>,
) -> Check<Vec<Check<Transcript>>> {
    if cancelled() { return Err("cancelled"); }
    let model = MODELS.iter().find(|m| profile.binding[1] == m.id).ok_or("unsupported_model")?;
    let row = profile.selection.checked(Some(model.id))?;
    if profile.binding[0].as_str().is_none_or(str::is_empty) || profile.binding[2] != "gguf"
        || row["engine"] != "audio.cpp" || row["family"] != "cohere_asr2"
        || row["task"] != "asr" || row["mode"] != "offline"
    {
        return Err("route_changed");
    }
    let requests: Vec<_> = inputs.into_iter().map(|input| request(model.id, input)).collect();
    if requests.iter().all(Result::is_err) {
        return Ok(requests.into_iter().filter_map(Result::err).map(Err).collect());
    }
    super::with_asr_server(profile, model.id, cancelled, |server| {
        if row["planned_backend"] != crate::engines::acpp::backend_key(server.config().backend) {
            return Err("backend_conflict");
        }
        let config = server.config();
        let mut entries = config.models.iter().filter(|entry| entry.id == model.id);
        let entry = entries.next().ok_or("unsupported_model")?;
        if entries.next().is_some() || entry.family != "cohere_asr2"
            || entry.task != "asr" || entry.mode != Mode::Offline
        {
            return Err("unsupported_mode");
        }
        run_batch(requests, cancelled, |req| {
            server.transcribe_details(req).map_err(|_| "recognition_failed")
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engines::profiles::{describe, Parameter, ProfileSelection};

    fn route(model: &Model) -> (Value, ProfileSelection) {
        let target = format!("t1-{}", "a".repeat(64));
        let mut row = json!({
            "engine":"audio.cpp","family":"cohere_asr2","model":model.id,
            "task":"asr","mode":"offline","planned_backend":"cpu","backend":"cpu",
            "running":true,"usable":true,"installed":true,"available":true,
            "generation":"first","variant":"q8_0","request_params":["return_timestamps"],"languages":LANGUAGES,
            "files":[{"role":"weights","fileId":format!("{}-weights",model.id),"bytes":model.bytes,"missing":false}],
            "abi":"gguf","protocol":model.id,"release_id":RELEASE,"runningReleaseId":RELEASE,
            "plannedTargetId":target,"runningTargetId":target,"revision":1,
            "targets":[{"targetId":target,"backend":"cpu","kind":"cpu","state":"ready"}]
        });
        row["route_id"] = super::super::route_id(&row).into();
        row["packages"] = json!([{
            "selected":true,"installed":true,"unitId":model.id,"variant":"q8_0","targetId":target,
            "generation":"first","files":row["files"],"release_id":RELEASE,"protocol":model.id,
            "abi":"gguf","route_id":row["route_id"],"revision":1
        }]);
        describe(std::slice::from_mut(&mut row));
        let selection = serde_json::from_value(json!({"route_id":row["route_id"],"targetId":target})).unwrap();
        (row, selection)
    }

    fn input(wav: &std::path::Path, language: &str) -> Recognition {
        Recognition { wav: wav.into(), language: language.into(), prompt: None }
    }

    #[test]
    fn eng_routes_cohere_and_nano_keep_distinct_saved_addresses() {
        assert_eq!(register().len(), 2);
        assert_ne!(route(&MODELS[0]).1.route_id, route(&MODELS[1]).1.route_id);
        for model in &MODELS {
            let (row, selection) = route(model);
            assert_eq!(row["profile_slug"], "tcpp_cohere");
            assert_eq!(row["selectable"], true);
            let mut saved: ProfileSelection = serde_json::from_value(json!(selection)).unwrap();
            assert_eq!(saved.checked(Some(model.id)).unwrap()["family"], "cohere_asr2");
            saved.request.insert("unknown".into(), Parameter::Integer(1));
            assert_eq!(saved.checked(None), Err("unknown_request_parameter"));
            let routes = [row];
            let bind = || slots::resolve::<Asr>("tcpp_cohere", &routes, &selection, None).unwrap().unwrap();
            assert_eq!(bind().snapshot().binding[1], model.id);
            let invalid = || input(std::path::Path::new("missing.wav"), "ru");
            assert_eq!(bind().run(&routes, invalid(), &|| false).err(), Some("unsupported_language"));
            assert_eq!(bind().run(&routes, invalid(), &|| true).err(), Some("cancelled"));
            let mut switched = routes.clone();
            switched[0]["generation"] = "second".into();
            assert_eq!(bind().run(&switched, invalid(), &|| false).err(), Some("generation_changed"));
        }
    }

    #[test]
    fn eng_routes_cohere_rejects_wrong_runtime_unverified_weights_and_live() {
        for model in &MODELS {
            let (mut row, mut selection) = route(model);
            assert_eq!(slots::listening(&row).unwrap().0, "tcpp_cohere");
            assert!(slots::resolve::<slots::Live>("tcpp_cohere", &[row.clone()], &selection, None)
                .unwrap().is_none());
            for (key, value, error) in [
                ("release_id", json!("c5ee570b152bafdede71a08da15a10526d889209"), "missing_release"),
                ("abi", json!("legacy"), "unsupported_abi"),
                ("variant", json!("f16"), "unsupported_variant"),
                ("backend", json!("cuda"), "backend_conflict"),
                ("runningTargetId", json!("other"), "target_conflict"),
                ("runningReleaseId", json!("foreign"), "generation_changed"),
                ("running", json!(false), "probe_required"),
                ("request_params", json!([]), "missing_contract"),
                ("languages", json!(["ru"]), "unsupported_language"),
                ("packages", Value::Null, "packages_absent"),
            ] {
                let mut other = row.clone();
                other[key] = value;
                assert_eq!(slots::resolve::<Asr>("tcpp_cohere", &[other], &selection, None).err(), Some(error));
            }
            let mut stale = row.clone();
            stale["packages"][0]["generation"] = json!("old");
            assert_eq!(verify(&stale), Err("generation_changed"));
            stale = row.clone();
            stale["files"][0]["bytes"] = json!(527797280);
            stale["packages"][0]["files"] = stale["files"].clone();
            assert_eq!(verify(&stale), Err("invalid_layout"));
            selection.target_id = Some("absent".into());
            assert_eq!(slots::resolve::<Asr>("tcpp_cohere", &[row.clone()], &selection, None).err(),
                Some("target_missing"));
            for (key, value) in [("mode","streaming"), ("task","align"), ("engine","transcribe.cpp"),
                ("family","cohere_v2")] {
                let mut wrong = row.clone();
                wrong[key] = value.into();
                assert!(slots::listening(&wrong).is_none());
                assert_eq!(verify(&wrong), Err("unsupported_mode"));
            }
            row["model"] = json!("cohere_transcribe_2_nano_q8_0");
            assert!(slots::listening(&row).is_none());
        }
    }

    fn answer() -> acpp_server::Transcript {
        acpp_server::Transcript {
            text: "Ça !".into(), language: Some("auto".into()),
            words: vec![acpp_server::TranscriptWord {
                text: "Ça".into(), start: 0.01, end: 0.08, confidence: 0.9,
            }],
            ..Default::default()
        }
    }

    #[test]
    fn eng_routes_cohere_short_batch_preserves_order_timing_and_no_detection() {
        let folder = tempfile::tempdir().unwrap();
        let wav = folder.path().join("short.wav");
        crate::audio::wavio::write_mono_f32(&wav, &[0.25; 1600], 16000).unwrap();
        for model in &MODELS {
            let prepare = |lang: &str| request(model.id, input(&wav, lang));
            for lang in LANGUAGES {
                assert_eq!(prepare(lang).unwrap().language.as_deref(), Some(lang));
            }
            for lang in ["ru", "ru-RU", "en-US", "unknown"] {
                assert_eq!(prepare(lang).unwrap_err(), "unsupported_language");
            }
            let mut prompted = input(&wav, "fr");
            prompted.prompt = Some("context".into());
            assert_eq!(request(model.id, prompted).unwrap_err(), "unsupported_prompt");
            assert!(prepare("").unwrap().language.is_none());
            let requests = ["fr", "de", "auto"].into_iter().map(prepare).collect();
            let mut calls = Vec::new();
            let result = run_batch(requests, &|| false, |req| {
                assert_eq!(req.model, model.id);
                assert!(req.prompt.is_none());
                assert_eq!(json!(req.options), json!({"return_timestamps":true}));
                calls.push(req.language.clone());
                match req.language.as_deref() {
                    Some("fr") => Ok(answer()),
                    Some("de") => Err("recognition_failed"),
                    None => Ok(acpp_server::Transcript { text: "你好！".into(), ..Default::default() }),
                    _ => panic!(),
                }
            }).unwrap();
            assert_eq!(calls, [Some("fr".to_owned()), Some("de".to_owned()), None]);
            assert_eq!(result.len(), 3);
            let first = result[0].as_ref().unwrap();
            assert!(first.detected_language.is_none());
            let segment = &first.segments[0];
            assert_eq!(segment.text, "Ça !");
            assert_eq!(segment.words[0].word, "Ça");
            assert_eq!((segment.words[0].start, segment.words[0].end), (0.01, 0.08));
            assert!(matches!(result[1], Err("recognition_failed")));
            let last = result[2].as_ref().unwrap();
            assert!(last.detected_language.is_none() && last.segments[0].words.is_empty());
            assert_eq!(last.segments[0].text, "你好！");
            let stopped = std::cell::Cell::new(false);
            assert!(matches!(run_batch(vec![prepare("de")], &|| stopped.get(), |_| {
                stopped.set(true);
                Ok(answer())
            }), Err("cancelled")));
        }
        assert!(matches!(transcript(answer(), 1), Err("invalid_timing")));
        let mut bad = answer();
        bad.words[0].start = f64::NAN;
        assert!(matches!(transcript(bad, 1600), Err("invalid_timing")));
    }
}
