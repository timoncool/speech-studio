use super::slots::{self, Asr, Cancel, Check, Recognition, Transcript};
use super::ProfileSnapshot;
use crate::app::component_sessions::Lease;
use dub_tcpp::asr_options::{AsrOptions, Transcript as NativeTranscript};
use dub_tcpp::metadata::{self, EngineRef, Timing};
use dub_tcpp::{Build, TcppAsr};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::io::Read;
use std::sync::Arc;

const LANGUAGES: [&str; 14] = [
    "en", "fr", "de", "it", "es", "pt", "el", "nl", "pl", "zh", "ja", "ko", "vi", "ar",
];
const SOURCE: &str = "739b7c9c9c8d18ab208f29a9bc7bb637b612b77a";

struct Model {
    id: &'static str,
    revision: &'static str,
    files: &'static [(&'static str, &'static str)],
    bytes: u64,
    sha256: &'static str,
}

const MODELS: [Model; 2] = [
    Model {
        id: "cohere-transcribe-2.0",
        revision: "c5ee570b152bafdede71a08da15a10526d889209",
        files: &[("weights", "cohere-transcribe-2.0/cohere-transcribe-2.0-Q8_0.gguf")],
        bytes: 2_352_361_856,
        sha256: "5541edf296d1c2eac72aa299d653ad750dc1161c8986e1a3df560c3f1507d9ca",
    },
    Model {
        id: "cohere-transcribe-2.0-nano",
        revision: "e964315c3683c5c767418452ccce0819f455ac11",
        files: &[("weights", "cohere-transcribe-2.0-nano/cohere-transcribe-2.0-nano-Q8_0.gguf")],
        bytes: 527_797_280,
        sha256: "2afb16bce03e75f2c25aefc3dbc0eaba8734a98a6ddb3bba50147d6b6fcbcd89",
    },
];

fn registration(model: &Model) -> slots::Registration {
    slots::Registration {
        route: slots::Route {
            engine: "transcribe.cpp", family: "cohere_v2", model: model.id,
            task: "asr", mode: acpp_server::Mode::Offline,
        },
        unit: slots::Unit::Model { id: model.id, variant: "q8_0", files: model.files },
        protocol: model.id,
        abi: "gguf",
        verify,
        handler: slots::Handler::Asr(plan),
    }
}

pub(super) fn register() -> Vec<slots::Registration> {
    // SLOT-CORE rejects a second Asr registration for the same slug.
    vec![registration(&MODELS[0])]
}

pub(super) fn nano_route() -> slots::Route {
    registration(&MODELS[1]).route
}

fn verify(row: &Value) -> Check<()> {
    let model = MODELS.iter().find(|m| row["model"] == m.id).ok_or("unsupported_model")?;
    if row["release_id"] != model.revision || row["variant"] != "q8_0" {
        return Err("missing_release");
    }
    if row["backend"] != "cpu" || row["planned_backend"] != "cpu" {
        return Err("backend_conflict");
    }
    if let Some(targets) = row["targets"].as_array() {
        let planned = targets.iter().find(|t| t["targetId"] == row["plannedTargetId"])
            .ok_or("target_missing")?;
        if planned["kind"] != "cpu" || row["runningTargetId"] != row["plannedTargetId"] {
            return Err("target_conflict");
        }
    }
    let snapshot = crate::jobs::current_components().ok_or("probe_required")?;
    let weights = snapshot.acquire(model.id).map_err(|_| "missing_release")?;
    if row["generation"] != weights.generation() { return Err("generation_changed"); }
    let engine = snapshot.acquire(Build::Cpu.dir()).map_err(|_| "missing_release")?;
    probe_engine(&engine).map(drop)
}

fn probe_engine(engine: &Lease) -> Check<std::path::PathBuf> {
    let build = Build::Cpu;
    let library = engine.lookup(&format!("models/{}/{}", build.dir(), dub_tcpp::LIBRARY))
        .map_err(|_| "invalid_layout")?;
    let dir = library.parent().ok_or("invalid_layout")?;
    engine.confirm(engine.generation(), false).map_err(|_| "generation_changed")?;
    let probe = dub_tcpp::probe_release(dir, build, SOURCE).map_err(|_| "unverified_release")?;
    if !probe.metadata_only || !probe.device || probe.build != build || probe.source_sha != SOURCE
        || probe.commit != &SOURCE[..12]
    {
        return Err("unsupported_abi");
    }
    Ok(dir.to_owned())
}

struct Offline {
    asr: TcppAsr,
    _weights: Arc<Lease>,
    _engine: Arc<Lease>,
}

fn plan(profile: &ProfileSnapshot, cancelled: Cancel<'_>) -> Check<Box<dyn slots::Session<Asr>>> {
    if cancelled() { return Err("cancelled"); }
    let model = MODELS.iter().find(|m| profile.binding[0] == m.revision && profile.binding[1] == m.id)
        .ok_or("missing_release")?;
    let snapshot = crate::jobs::current_components().ok_or("probe_required")?;
    let engine = snapshot.acquire(Build::Cpu.dir()).map_err(|_| "missing_release")?;
    let weights = snapshot.acquire(model.id).map_err(|_| "missing_release")?;
    if profile.binding[3] != weights.generation() { return Err("generation_changed"); }
    let dir = probe_engine(&engine)?;
    let path = weights.lookup(&format!("models/{}", model.files[0].1)).map_err(|_| "invalid_layout")?;
    let mut file = std::fs::File::open(&path).map_err(|_| "missing_weights")?;
    if file.metadata().map_err(|_| "missing_weights")?.len() != model.bytes {
        return Err("size_mismatch");
    }
    let mut hash = Sha256::new();
    let mut buffer = vec![0; 1024 * 1024];
    loop {
        if cancelled() { return Err("cancelled"); }
        let n = file.read(&mut buffer).map_err(|_| "invalid_weights")?;
        if n == 0 { break; }
        hash.update(&buffer[..n]);
    }
    let digest: String = hash.finalize().iter().map(|b| format!("{b:02x}")).collect();
    if digest != model.sha256 { return Err("digest_mismatch"); }
    let reference = EngineRef { engine_dir: &dir, build: Build::Cpu, expected_sha: SOURCE };
    let probe = metadata::probe_model(&reference, &path).map_err(|_| "invalid_weights")?;
    check_model(model, &probe)?;
    let devices = metadata::devices(&reference).map_err(|_| "device_unavailable")?;
    let mut cpus = devices.iter().filter(|d| d.key.kind.eq_ignore_ascii_case("cpu"));
    let cpu = cpus.next().ok_or("device_unavailable")?;
    if cpus.next().is_some() { return Err("target_conflict"); }
    if cancelled() { return Err("cancelled"); }
    let asr = TcppAsr::load_selected(&reference, &path, Some(&cpu.key)).map_err(|_| "load_failed")?;
    if !asr.actual_backend().eq_ignore_ascii_case("cpu")
        || asr.actual_device().is_none_or(|device| device.key != cpu.key)
    {
        return Err("device_changed");
    }
    Ok(Box::new(Offline { asr, _weights: weights, _engine: engine }))
}

fn check_model(model: &Model, probe: &metadata::ModelProbe) -> Check<()> {
    if probe.arch != "cohere_v2" || probe.variant != model.id || probe.roles & metadata::ASR == 0
        || probe.sample_rate != Some(16000) || probe.max_timestamp != Some(Timing::Word)
        || probe.streaming || probe.max_audio_ms.is_some()
        || probe.languages.len() != LANGUAGES.len()
        || !LANGUAGES.iter().all(|code| probe.languages.iter().any(|lang| lang == *code))
    {
        return Err("unsupported_variant");
    }
    Ok(())
}

fn options(language: &str) -> Check<AsrOptions> {
    let language = match language.trim() {
        "" | "auto" => None,
        code if LANGUAGES.contains(&code) => Some(code.to_owned()),
        _ => return Err("unsupported_language"),
    };
    Ok(AsrOptions { language, vocabulary: Vec::new(), buffered: None })
}

fn transcript(result: NativeTranscript, samples: usize) -> Check<Transcript> {
    let duration = samples as f64 / 16000.0;
    let mut words = Vec::new();
    if result.timing == Timing::Word {
        for w in result.words {
            if !(0.0 <= w.start && w.start <= w.end && w.end <= duration)
                || words.last().is_some_and(|prev: &dub_asr::Word| prev.start > w.start || prev.end > w.end)
            {
                return Err("invalid_timing");
            }
            words.push(dub_asr::Word { word: w.word, start: w.start, end: w.end });
        }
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

fn batch(
    pieces: &[&[f32]], language: &str, cancelled: Cancel<'_>,
    run: impl FnOnce(&[&[f32]], &AsrOptions) -> Result<Vec<Result<NativeTranscript, String>>, String>,
) -> Check<Vec<Check<Transcript>>> {
    if cancelled() { return Err("cancelled"); }
    let answers = run(pieces, &options(language)?).map_err(|_| "recognition_failed")?;
    if cancelled() { return Err("cancelled"); }
    if answers.len() != pieces.len() { return Err("invalid_batch"); }
    Ok(answers.into_iter().zip(pieces).map(|(answer, pcm)| {
        answer.map_err(|_| "recognition_failed").and_then(|result| transcript(result, pcm.len()))
    }).collect())
}

impl slots::Session<Asr> for Offline {
    fn process(&mut self, input: Recognition, cancelled: Cancel<'_>) -> Check<Transcript> {
        recognize(input, cancelled, |pieces, options| self.asr.transcribe_batch(pieces, options))
    }
}

fn recognize(
    input: Recognition, cancelled: Cancel<'_>,
    run: impl FnOnce(&[&[f32]], &AsrOptions) -> Result<Vec<Result<NativeTranscript, String>>, String>,
) -> Check<Transcript> {
    if input.prompt.is_some() { return Err("unsupported_prompt"); }
    if cancelled() { return Err("cancelled"); }
    let (pcm, rate) = crate::audio::wavio::read_mono_f32(&input.wav).map_err(|_| "invalid_audio")?;
    if rate != 16000 || pcm.is_empty() || pcm.iter().any(|s| !s.is_finite()) {
        return Err("invalid_audio");
    }
    let mut answers = batch(&[&pcm], &input.language, cancelled, run)?;
    answers.pop().ok_or("invalid_batch")?
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engines::profiles::{route_id, ProfileSelection};
    use serde_json::json;

    fn route(model: &Model) -> (Value, ProfileSelection) {
        let mut row = json!({
            "engine":"transcribe.cpp","family":"cohere_v2","model":model.id,
            "task":"asr","mode":"offline","planned_backend":"cpu","backend":"cpu",
            "running":true,"usable":true,"installed":true,"available":true,
            "generation":"first","files":[model.files[0].1],"variant":"q8_0",
            "abi":"gguf","protocol":model.id,"release_id":model.revision
        });
        row["route_id"] = route_id(&row).into();
        let selection = serde_json::from_value(json!({"route_id":row["route_id"]})).unwrap();
        (row, selection)
    }

    #[test]
    fn eng_routes_cohere_and_nano_keep_distinct_saved_addresses() {
        for model in &MODELS {
            let (mut row, selection) = route(model);
            let mut saved: ProfileSelection = serde_json::from_value(json!(selection)).unwrap();
            assert_eq!(saved.checked(Some(model.id)).unwrap()["family"], "cohere_v2");
            saved.request.insert("unknown".into(), super::super::Parameter::Integer(1));
            assert_eq!(saved.checked(None), Err("unknown_request_parameter"));
            row["release_id"] = json!("old");
            assert_eq!(verify(&row), Err("missing_release"));
            assert!(matches!(options("ru"), Err("unsupported_language")));
        }
    }

    #[test]
    fn rejects_unverified_release_and_wrong_metadata() {
        let folder = tempfile::tempdir().unwrap();
        assert!(dub_tcpp::probe_release(folder.path(), Build::Cpu, SOURCE).is_err());
        let mut probe = metadata::ModelProbe {
            arch: "cohere_v2".into(), variant: MODELS[1].id.into(), roles: metadata::ASR,
            sample_rate: Some(16000), languages: LANGUAGES.map(str::to_owned).to_vec(),
            auto_language: false, streaming: false, max_audio_ms: None, max_timestamp: Some(Timing::Word),
            vocabulary: false, buffered_stream: false, nemotron3_diar: false,
        };
        check_model(&MODELS[1], &probe).unwrap();
        assert!(check_model(&MODELS[0], &probe).is_err());
        probe.max_timestamp = None;
        assert!(check_model(&MODELS[1], &probe).is_err());
        probe.max_timestamp = Some(Timing::Word);
        probe.languages[0] = "ru".into();
        assert!(check_model(&MODELS[1], &probe).is_err());
    }

    #[test]
    fn registered_offline_only_and_no_release_by_filename() {
        let (mut row, mut selection) = route(&MODELS[0]);
        assert_eq!(slots::listening(&row).unwrap().0, "tcpp_cohere");
        assert!(selection.checked(Some(MODELS[0].id)).is_ok());
        assert!(slots::resolve::<slots::Live>("tcpp_cohere", &[row.clone()], &selection, None)
            .unwrap().is_none());
        assert!(matches!(slots::resolve::<Asr>("tcpp_cohere", &[row.clone()], &selection, None),
            Err("probe_required" | "missing_release")));
        for (key, value, error) in [
            ("release_id", MODELS[1].revision, "missing_release"),
            ("abi", "legacy", "unsupported_abi"),
            ("variant", "f16", "unsupported_variant"),
        ] {
            let mut other = row.clone();
            other[key] = value.into();
            assert_eq!(slots::resolve::<Asr>("tcpp_cohere", &[other], &selection, None).err(), Some(error));
        }
        selection.target_id = Some("absent".into());
        assert!(matches!(slots::resolve::<Asr>("tcpp_cohere", &[row.clone()], &selection, None),
            Err("target_missing")));
        row["mode"] = "streaming".into();
        assert!(slots::listening(&row).is_none());
    }

    fn answer(text: &str) -> NativeTranscript {
        NativeTranscript {
            text: text.into(), detected_language: Some("fr".into()), timing: Timing::Word,
            words: vec![dub_tcpp::Word { word: "Ça".into(), start: 0.01, end: 0.08 }],
        }
    }

    struct Boundary;
    impl slots::Session<Asr> for Boundary {
        fn process(&mut self, input: Recognition, cancelled: Cancel<'_>) -> Check<Transcript> {
            recognize(input, cancelled, |pieces, options| {
                assert_eq!(pieces.len(), 1);
                assert_eq!(pieces[0].len(), 1600);
                assert_eq!(options.language.as_deref(), Some("fr"));
                assert!(options.buffered.is_none() && options.vocabulary.is_empty());
                Ok(vec![Ok(answer("Ça !"))])
            })
        }
    }

    #[test]
    fn both_variants_recheck_generation_before_reading_short_audio() {
        let folder = tempfile::tempdir().unwrap();
        let wav = folder.path().join("short.wav");
        crate::audio::wavio::write_mono_f32(&wav, &[0.25; 1600], 16000).unwrap();
        for model in &MODELS {
            let (row, selection) = route(model);
            let mut entry = registration(model);
            entry.verify = |_| Ok(());
            entry.handler = slots::Handler::Asr(|_, _| Ok(Box::new(Boundary)));
            let registry = slots::TestRegistry::new("tcpp_cohere", vec![entry]).unwrap();
            let routes = [row];
            let bind = || registry.bind::<Asr>(&routes, &selection).unwrap().unwrap();
            let input = || Recognition { wav: wav.clone(), language: "fr".into(), prompt: None };
            let mut switched = routes.clone();
            switched[0]["generation"] = "second".into();
            assert!(matches!(bind().run(&switched, input(), &|| false), Err("generation_changed")));
            assert!(matches!(bind().run(&routes, input(), &|| true), Err("cancelled")));
            let output = crate::engines::recognition::recognise(bind(), &routes, input()).unwrap();
            assert!(output.detected_language.is_none());
            let segment = &output.segments[0];
            assert_eq!(segment.text, "Ça !");
            assert_eq!((segment.words[0].start, segment.words[0].end), (0.01, 0.08));
        }
    }

    #[test]
    fn one_batch_keeps_order_errors_and_no_auto_detection() {
        let pieces: &[&[f32]] = &[&[0.0; 1600], &[0.2; 2000], &[0.3; 3200]];
        let result = batch(pieces, "auto", &|| false, |inputs, options| {
            assert_eq!(inputs, pieces);
            assert!(options.language.is_none());
            let mut last = answer("你好！");
            last.timing = Timing::None;
            Ok(vec![Ok(answer("Ça !")), Err("bad recording".into()), Ok(last)])
        }).unwrap();
        assert_eq!(result[0].as_ref().unwrap().segments[0].text, "Ça !");
        assert!(matches!(result[1], Err("recognition_failed")));
        let last = result[2].as_ref().unwrap();
        assert!(last.detected_language.is_none() && last.segments[0].words.is_empty());
        assert_eq!(last.segments[0].text, "你好！");
        for lang in ["ru", "ru-RU", "en-US", "unknown"] {
            assert!(matches!(batch(pieces, lang, &|| false, |_, _| panic!()), Err("unsupported_language")));
        }
        assert!(options("").unwrap().language.is_none());
        assert!(matches!(batch(pieces, "es", &|| false, |_, _| Ok(vec![])), Err("invalid_batch")));
        assert!(matches!(transcript(answer("Ça !"), 1), Err("invalid_timing")));
        let stopped = std::cell::Cell::new(false);
        assert!(matches!(batch(pieces, "de", &|| stopped.get(), |_, _| {
            stopped.set(true);
            Ok(vec![])
        }), Err("cancelled")));
    }
}
