use super::{slots::{self, Cancel, Check}, ProfileSnapshot};
use dub_tcpp::{
    asr_options::{AsrOptions, Transcript},
    metadata::{self, DeviceKey, EngineRef, ModelProbe, Timing},
    Build, TcppAsr,
};
use serde_json::Value;

const MODEL: &str = "parakeet-v3";

pub(super) fn register() -> Vec<slots::Registration> {
    vec![slots::Registration {
        route: slots::Route {
            engine: "transcribe.cpp", family: MODEL, model: MODEL,
            task: "asr", mode: acpp_server::Mode::Offline,
        },
        unit: slots::Unit::Unpackaged,
        protocol: "parakeet-tdt-v3",
        abi: "gguf",
        verify: |row| {
            if row["variant"] != "q8_0" || row["actual_device"].is_null()
                || !row["request_params"].as_array().is_some_and(|keys| keys.iter().any(|k| k == "vocabulary"))
            {
                return Err("probe_required");
            }
            Ok(())
        },
        handler: slots::Handler::Asr(plan),
    }]
}

pub(super) fn matches(row: &Value) -> bool {
    row["engine"] == "transcribe.cpp" && row["family"] == MODEL && row["model"] == MODEL
        && row["task"] == "asr" && row["mode"] == "offline"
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

fn compatible(model: &ModelProbe, variant: &str) -> Check<()> {
    if model.arch != "parakeet" || model.variant != variant
        || !matches!(variant.split('-').next(), Some("tdt" | "rnnt"))
        || variant.to_ascii_lowercase().contains("ctc")
        || model.roles & 1 == 0 || !model.vocabulary || model.sample_rate != Some(16_000)
        || !matches!(model.max_timestamp, Some(Timing::Word | Timing::Token))
    {
        return Err("unsupported_model");
    }
    Ok(())
}

// Only the server-side pinned binding can supply these identifiers, never request parameters.
#[derive(serde::Deserialize)]
struct NativeBinding {
    engine_unit: String,
    engine_generation: String,
    source_sha: String,
    variant: String,
    backend: String,
    kind: String,
    uuid: Option<String>,
    id: Option<String>,
}

pub(super) struct Recognition {
    model: ModelProbe,
    terms: Vec<String>,
    engine: TcppAsr,
    _snapshot: crate::app::component_sessions::JobSnapshot,
}

fn plan(profile: &ProfileSnapshot, cancelled: Cancel<'_>) -> Check<Box<dyn slots::Session<slots::Asr>>> {
    Ok(Box::new(open(profile, cancelled)?))
}

pub(super) fn open(profile: &ProfileSnapshot, cancelled: Cancel<'_>) -> Check<Recognition> {
    if cancelled() { return Err("cancelled"); }
    let row = profile.selection.checked(Some(MODEL))?;
    if row["engine"] != "transcribe.cpp" || row["task"] != "asr" || row["mode"] != "offline" {
        return Err("unsupported_mode");
    }
    let request = serde_json::to_value(&profile.selection.request).map_err(|_| "invalid_request")?;
    let terms = vocabulary(&request)?;
    let extension = profile.binding.as_array().and_then(|parts| parts.last())
        .and_then(|part| part.get("tcpp_vocab")).ok_or("missing_contract")?;
    let native: NativeBinding = serde_json::from_value(extension.clone())
        .map_err(|_| "missing_contract")?;
    let build = Build::ALL.into_iter().find(|b| b.dir() == native.engine_unit)
        .ok_or("unsupported_build")?;
    if native.backend.is_empty() || row["planned_backend"] != native.backend {
        return Err("backend_conflict");
    }
    let snapshot = crate::jobs::current_components().ok_or("missing_snapshot")?;
    let engine = snapshot.acquire(build.dir()).map_err(|_| "engine_missing")?;
    let (unit, member) = crate::engines::recognition::recognition_member(MODEL)
        .map_err(|_| "unsupported_model")?;
    let weights = snapshot.acquire(unit).map_err(|_| "model_missing")?;
    if engine.generation() != native.engine_generation || profile.binding[3] != weights.generation() {
        return Err("generation_changed");
    }
    let path = weights.lookup(&member).map_err(|_| "invalid_layout")?;
    let library = engine.lookup(&format!("models/{}/{}", build.dir(), dub_tcpp::LIBRARY))
        .map_err(|_| "invalid_layout")?;
    if let Some(file) = dub_tcpp::OWN_GGML {
        engine.lookup(&format!("models/{}/{file}", build.dir())).map_err(|_| "invalid_layout")?;
    }
    engine.confirm(&native.engine_generation, false).map_err(|_| "generation_changed")?;
    let reference = EngineRef {
        engine_dir: library.parent().ok_or("invalid_layout")?, build, expected_sha: &native.source_sha,
    };
    verify_release(&reference)?;
    let model = metadata::probe_model(&reference, &path).map_err(|_| "model_probe_failed")?;
    compatible(&model, &native.variant)?;
    let key = DeviceKey { kind: native.kind, uuid: native.uuid, id: native.id };
    let devices = metadata::devices(&reference).map_err(|_| "device_probe_failed")?;
    if devices.iter().filter(|device| device.key == key).count() != 1 {
        return Err("device_unavailable");
    }
    if cancelled() { return Err("cancelled"); }
    let engine = TcppAsr::load_selected(&reference, &path, Some(&key)).map_err(|_| "load_failed")?;
    if engine.actual_backend() != native.backend || engine.actual_device().map(|d| &d.key) != Some(&key) {
        return Err("device_changed");
    }
    Ok(Recognition { model, terms, engine, _snapshot: snapshot })
}

fn verify_release(reference: &EngineRef<'_>) -> Check<()> {
    let sha = reference.expected_sha;
    if sha.len() != 40 || !sha.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err("unverified_release");
    }
    let release = dub_tcpp::probe_release(reference.engine_dir, reference.build, sha)
        .map_err(|_| "unverified_release")?;
    if !release.metadata_only || !release.device || release.build != reference.build
        || release.source_sha != sha || release.commit != sha[..12]
    {
        return Err("unsupported_abi");
    }
    Ok(())
}

fn recognize<T>(
    model: &ModelProbe, language: &str, terms: &[String], cancelled: Cancel<'_>,
    call: impl FnOnce(&AsrOptions) -> Result<T, String>,
) -> Check<T> {
    let language = match language {
        "" | "auto" if model.auto_language => None,
        "" | "auto" => return Err("unsupported_language"),
        code if model.languages.iter().any(|l| l == code) => Some(code.to_owned()),
        _ => return Err("unsupported_language"),
    };
    if cancelled() { return Err("cancelled"); }
    let output = call(&AsrOptions { language, vocabulary: terms.to_vec(), buffered: None });
    if cancelled() { return Err("cancelled"); }
    output.map_err(|_| "recognition_failed")
}

fn native_batch(
    model: &ModelProbe, pieces: &[&[f32]], language: &str, terms: &[String], cancelled: Cancel<'_>,
    call: impl FnOnce(&[&[f32]], &AsrOptions) -> Result<Vec<Result<Transcript, String>>, String>,
) -> Check<Vec<Check<Transcript>>> {
    let results = recognize(model, language, terms, cancelled, |options| call(pieces, options))?;
    if results.len() != pieces.len() { return Err("invalid_batch"); }
    Ok(results.into_iter().map(|result| result.map_err(|_| "recognition_failed")).collect())
}

impl Recognition {
    pub(super) fn batch(&mut self, pieces: &[&[f32]], language: &str, cancelled: Cancel<'_>)
        -> Check<Vec<Check<Transcript>>>
    {
        native_batch(&self.model, pieces, language, &self.terms, cancelled,
            |audio, options| self.engine.transcribe_batch(audio, options))
    }
}

impl slots::Session<slots::Asr> for Recognition {
    fn process(&mut self, input: slots::Recognition, cancelled: Cancel<'_>) -> Check<slots::Transcript> {
        if cancelled() { return Err("cancelled"); }
        if input.prompt.is_some() { return Err("unsupported_prompt"); }
        let (pcm, rate) = crate::audio::wavio::read_mono_f32(&input.wav).map_err(|_| "invalid_audio")?;
        if rate != 16_000 { return Err("invalid_sample_rate"); }
        let result = recognize(&self.model, &input.language, &self.terms, cancelled, |options| {
            self.engine.transcribe(&pcm, options)
        })?;
        if !matches!(result.timing, Timing::Word | Timing::Token)
            || (!result.text.is_empty() && result.words.is_empty())
        {
            return Err("missing_timing");
        }
        let words: Vec<_> = result.words.into_iter().map(|w| dub_asr::Word {
            word: w.word, start: w.start, end: w.end,
        }).collect();
        Ok(slots::Transcript {
            segments: dub_asr::segment_words(&words, dub_asr::SEG_MAX_GAP, dub_asr::SEG_MAX_DUR),
            detected_language: result.detected_language,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engines::profiles::{route_id, ProfileSelection};
    use serde_json::json;

    fn probe() -> ModelProbe {
        ModelProbe {
            arch: "parakeet".into(), variant: "tdt".into(), roles: 1,
            sample_rate: Some(16000), languages: vec!["ru".into()], auto_language: true,
            streaming: false, max_audio_ms: None, max_timestamp: Some(Timing::Token),
            vocabulary: true, buffered_stream: false, nemotron3_diar: false,
        }
    }

    #[test]
    fn eng_routes_vocabulary_is_private_and_scoped_to_one_book() {
        let id = route_id(&json!({"engine":"transcribe.cpp","family":MODEL,"model":MODEL,
            "task":"asr","mode":"offline","planned_backend":"cpu"}));
        for request in [json!({"vocabulary":["Ёж","New Town","Ёж"]}), json!({})] {
            let saved: ProfileSelection = serde_json::from_value(json!({"route_id":id,"request":request})).unwrap();
            assert!(!format!("{saved:?}").contains("New Town"));
            let restored = json!(saved);
            assert_eq!(restored["request"], request);
            let terms = vocabulary(&restored["request"]).unwrap();
            recognize(&probe(), "ru", &terms, &|| false, |options| {
                assert_eq!(options.vocabulary, vocabulary(&request).unwrap());
                Ok(())
            }).unwrap();
        }
        assert!(serde_json::from_value::<ProfileSelection>(json!({
            "route_id":id,"request":{"vocabulary":[" "]}
        })).is_err());
    }

    #[test]
    fn request_order_case_and_duplicates_reach_dub_options_without_carryover() {
        let model = probe();
        for terms in [json!(["Ёж", "New Town", "ёж", "Ёж"]), json!(["北京"]), json!([])] {
            let values = vocabulary(&json!({"vocabulary": terms})).unwrap();
            let text = recognize(&model, "ru", &values, &|| false, |options| {
                assert_eq!(options.language.as_deref(), Some("ru"));
                assert_eq!(json!(options.vocabulary), terms);
                assert!(options.buffered.is_none());
                Ok("result")
            });
            assert_eq!(text, Ok("result"));
        }
        let absent = vocabulary(&json!({})).unwrap();
        recognize(&model, "auto", &absent, &|| false, |options| {
            assert!(options.language.is_none() && options.vocabulary.is_empty());
            Ok(())
        }).unwrap();
    }

    #[test]
    fn one_native_batch_preserves_positions_even_when_a_piece_fails() {
        let pieces: &[&[f32]] = &[&[0.1], &[0.2], &[0.3]];
        let transcript = |text: &str| Transcript {
            text: text.into(), timing: Timing::None, words: Vec::new(), detected_language: None,
        };
        let terms = vocabulary(&json!({"vocabulary":["A B", "Я", "A B"]})).unwrap();
        let results = native_batch(&probe(), pieces, "ru", &terms, &|| false, |audio, options| {
            assert_eq!(audio, pieces);
            assert_eq!(options.vocabulary, ["A B", "Я", "A B"]);
            Ok(vec![Ok(transcript("first")), Err("private".into()), Ok(transcript("third"))])
        }).unwrap();
        assert_eq!(results[0].as_ref().unwrap().text, "first");
        assert_eq!(results[1].as_ref().unwrap_err(), &"recognition_failed");
        assert_eq!(results[2].as_ref().unwrap().text, "third");
        assert_eq!(native_batch(&probe(), pieces, "ru", &[], &|| false, |_, options| {
            assert!(options.vocabulary.is_empty());
            Ok(Vec::new())
        }).unwrap_err(), "invalid_batch");
    }

    #[test]
    fn invalid_entries_and_engine_errors_do_not_echo_names() {
        for bad in [json!([""]), json!([" \t"]), json!(["private\u{0}name"]), json!([1]),
            json!(null), json!("private"), json!([["private"]])]
        {
            assert_eq!(vocabulary(&json!({"vocabulary": bad})), Err("invalid_vocabulary"));
        }
        let result: Check<()> = recognize(&probe(), "ru", &[], &|| false, |_| Err("private".into()));
        assert_eq!(result, Err("recognition_failed"));
    }

    #[test]
    fn requires_both_decoder_and_capability() {
        let mut model = probe();
        for variant in ["tdt", "rnnt-en"] {
            model.variant = variant.into();
            assert_eq!(compatible(&model, variant), Ok(()));
        }
        for variant in ["ctc", "tdt-ctc", "rnnt-CTC", "unknown"] {
            model.variant = variant.into();
            assert!(compatible(&model, variant).is_err());
        }
        for bad in [
            ModelProbe { vocabulary: false, ..probe() },
            ModelProbe { arch: "other".into(), ..probe() },
            ModelProbe { roles: 2, ..probe() },
            ModelProbe { sample_rate: None, ..probe() },
            ModelProbe { max_timestamp: None, ..probe() },
        ] {
            assert!(compatible(&bad, "tdt").is_err());
        }
        assert!(compatible(&probe(), "rnnt").is_err());
    }

    #[test]
    fn cancellation_discards_late_output_and_allows_retry() {
        let stop = std::cell::Cell::new(false);
        let model = probe();
        let result = recognize(&model, "ru", &[], &|| stop.get(), |_| {
            stop.set(true);
            Ok("late")
        });
        assert_eq!(result, Err("cancelled"));
        assert_eq!(recognize::<()>(&model, "ru", &[], &|| stop.get(), |_| panic!()), Err("cancelled"));
        stop.set(false);
        assert_eq!(recognize(&model, "ru", &[], &|| stop.get(), |_| Ok("new")), Ok("new"));
        assert_eq!(recognize::<()>(&model, "xx", &[], &|| false, |_| panic!()), Err("unsupported_language"));
    }

    #[test]
    fn unverified_release_never_loads_a_library() {
        let dir = tempfile::tempdir().unwrap();
        for expected_sha in ["legacy", "0000000000000000000000000000000000000000"] {
            let reference = EngineRef { engine_dir: dir.path(), build: Build::Cpu, expected_sha };
            assert_eq!(verify_release(&reference), Err("unverified_release"));
        }
    }

    #[test]
    fn registered_slot_denies_unpackaged_foreign_and_live_requests() {
        let mut row = json!({
            "engine":"transcribe.cpp","family":MODEL,"model":MODEL,"task":"asr","mode":"offline",
            "planned_backend":"cpu","backend":"cpu","installed":true,"available":true,
            "usable":true,"running":true,"protocol":"parakeet-tdt-v3","abi":"gguf",
            "release_id":"foreign","generation":"old","files":["other"]
        });
        row["route_id"] = route_id(&row).into();
        let mut selection: ProfileSelection = serde_json::from_value(json!({"route_id":row["route_id"]})).unwrap();
        assert!(matches!(slots::listening(&row), Some(("tcpp_vocab", slots::Unit::Unpackaged))));
        let routes = [row.clone()];
        assert_eq!(slots::resolve::<slots::Asr>("tcpp_vocab", &routes, &selection, None).err(),
            Some("packages_absent"));
        assert!(slots::resolve::<slots::Live>("tcpp_vocab", &routes, &selection, None).unwrap().is_none());
        selection.target_id = Some("absent".into());
        assert!(slots::resolve::<slots::Asr>("tcpp_vocab", &routes, &selection, None).is_err());
        row["mode"] = "streaming".into();
        assert!(slots::listening(&row).is_none());
        assert!(serde_json::from_value::<ProfileSelection>(json!({
            "route_id":route_id(&row), "request":{"vocabulary":["phrase"]}
        })).is_err());
    }
}
