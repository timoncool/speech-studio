use super::*;
use super::tests::{done, fixture, rpc};
use crate::listening::{api, project::Line};
use slots::{Cancel, Check, Handler, Registration, Route, Session, Unit};

const PID: &str = "recording1";

thread_local! {
    static CAPTURED_RECOGNITION: std::cell::RefCell<Option<slots::Recognition>> = std::cell::RefCell::new(None);
}

fn capture_dispatch(_: &ListenPaths, _: &ProfileSelection, input: slots::Recognition) -> Result<slots::Transcript, String> {
    CAPTURED_RECOGNITION.with(|captured| *captured.borrow_mut() = Some(input));
    Ok(slots::Transcript { segments: vec![], detected_language: None })
}

fn capture_recognition(selection: &ProfileSelection, language: &str, prompt: Option<String>) -> Result<slots::Recognition, String> {
    let p = ListenPaths { repo_root: PathBuf::new(), workspace: PathBuf::new(),
        models_root: PathBuf::new(), sortformer_onnx: PathBuf::new() };
    CAPTURED_RECOGNITION.with(|captured| *captured.borrow_mut() = None);
    TEST_RECOGNITION_DISPATCH.with(|dispatch| dispatch.set(Some(capture_dispatch)));
    let result = recognise(&p, selection, Path::new("voice.wav"), language, prompt);
    TEST_RECOGNITION_DISPATCH.with(|dispatch| dispatch.set(None));
    result?;
    CAPTURED_RECOGNITION.with(|captured| captured.borrow_mut().take().ok_or_else(|| "dispatch not called".into()))
}

#[cfg(speech_profile = "tinyasr")]
#[test]
fn recognition_input_only_removes_tinyasr_prompt() {
    let mut tiny = [crate::components::capabilities::tinyasr_candidate()];
    profiles::describe(&mut tiny);
    let selection: ProfileSelection = serde_json::from_value(json!({"route_id":tiny[0]["route_id"]})).unwrap();
    assert!(matches!(slots::listening(checked(&selection, "asr").unwrap()), Some((_, Unit::TinyAsrPack))));
    for prompt in [None, Some("dictionary and whisper hint".to_owned())] {
        let input = capture_recognition(&selection, "uk", prompt).unwrap();
        assert_eq!(input.wav, Path::new("voice.wav"));
        assert_eq!(input.language, "uk");
        assert_eq!(input.prompt, None);
    }

    let invalid: ProfileSelection = serde_json::from_value(json!({"route_id":"invalid"})).unwrap();
    assert!(capture_recognition(&invalid, "en", Some("hint".into())).is_err());
}

#[cfg(speech_profile = "tcpp_vocab")]
#[test]
fn recognition_input_preserves_prompt_for_another_listening_slot() {
    let mut row = crate::components::capabilities::route("audio.cpp", "parakeet_tdt", "parakeet-v3",
        "asr", acpp_server::Mode::Offline, false);
    row["planned_backend"] = acpp::backend_key(acpp_server::Backend::Cpu).into();
    let selection: ProfileSelection = serde_json::from_value(json!({"route_id":profiles::route_id(&row)})).unwrap();
    assert!(matches!(slots::listening(checked(&selection, "asr").unwrap()), Some(("tcpp_vocab", Unit::Builtin("parakeet")))));
    let input = capture_recognition(&selection, "en", Some("hint".into())).unwrap();
    assert_eq!(input.wav, Path::new("voice.wav"));
    assert_eq!(input.language, "en");
    assert_eq!(input.prompt.as_deref(), Some("hint"));
}

struct Detector;

impl Session<slots::Vad> for Detector {
    fn process(&mut self, (pcm, rate): (Vec<f32>, u32), _: Cancel<'_>) -> Check<Vec<Interval>> {
        assert_eq!((pcm.len(), rate), (8, 8000));
        Ok(vec![Interval { start_sample: 2, end_sample: 7 }])
    }
}

struct Reader;

struct Analysis;

impl Session<slots::Diar> for Analysis {
    fn process(&mut self, (wav, speakers): (PathBuf, u8), _: Cancel<'_>) -> Check<Vec<dub_asr::Turn>> {
        assert_eq!(wav, Path::new("voice.wav"));
        assert_eq!(speakers, 2);
        Ok(Vec::new())
    }
}

impl Session<slots::Align> for Analysis {
    fn process(&mut self, (wav, lang, text): (PathBuf, String, Vec<String>), _: Cancel<'_>)
        -> Check<Vec<Vec<dub_asr::Word>>>
    {
        assert_eq!(wav, Path::new("voice.wav"));
        assert_eq!(lang, "fr");
        assert_eq!(text, ["Paris"]);
        Err("timestamps_missing")
    }
}

impl Session<slots::Paired> for Analysis {
    fn process(&mut self, input: slots::Comparison, _: Cancel<'_>) -> Check<Score> {
        assert_eq!(input.speaker, "0");
        assert_eq!(input.reference_voice, "Lee");
        assert!(input.reference.ends_with("Lee.wav"));
        assert_eq!(input.samples, vec![0.25; 32000]);
        Ok(Score { score: 0.2, threshold: 0.6, calibration: "fixture".into() })
    }
}

impl Session<slots::Asr> for Reader {
    fn process(&mut self, input: slots::Recognition, _: Cancel<'_>) -> Check<slots::Transcript> {
        assert_eq!(input.language, "fr");
        assert_eq!(input.prompt.as_deref(), Some("Paris"));
        if input.wav == Path::new("bad.wav") { return Err("bad_audio"); }
        Ok(slots::Transcript { segments: vec![], detected_language: None })
    }
}

fn registration(task: &'static str, handler: Handler) -> Registration {
    Registration {
        route: Route { engine: "fixture", family: "test", model: "shared", task, mode: acpp_server::Mode::Offline },
        unit: Unit::Model { id: "fixture", variant: "base", files: &[("model", "fixture/base")] },
        protocol: "test", abi: "1", verify: |_| Ok(()), handler,
    }
}

fn row(task: &str) -> (Value, ProfileSelection) {
    let mut row = json!({
        "schema":1, "engine":"fixture","family":"test","model":"shared","task":task,
        "mode":acpp_server::Mode::Offline,"planned_backend":"cpu","backend":"cpu",
        "installed":true,"available":true,"running":true,"usable":true,
        "generation":"one","release_id":"release","protocol":"test","abi":"1",
        "variant":"base","files":["fixture/base"]
    });
    row["route_id"] = profiles::route_id(&row).into();
    let profile = serde_json::from_value(json!({"route_id":row["route_id"]})).unwrap();
    (row, profile)
}

#[test]
fn diar_and_alignment_cannot_call_recognition_or_each_other() {
    let diar = registration("diar", Handler::Diar(|_, _| Ok(Box::new(Analysis))));
    let align = registration("align", Handler::Align(|_, _| Ok(Box::new(Analysis))));
    let registry = slots::TestRegistry::new("tcpp_unified", vec![diar, align]).unwrap();
    let (diar, speaker) = row("diar");
    let (align, timing) = row("align");
    let routes = [diar, align];
    assert!(registry.bind::<slots::Asr>(&routes, &speaker).unwrap().is_none());
    assert!(registry.bind::<slots::Align>(&routes, &speaker).is_err());
    assert!(registry.bind::<slots::Diar>(&routes, &timing).is_err());
    let turns = registry.bind::<slots::Diar>(&routes, &speaker).unwrap().unwrap()
        .run(&routes, ("voice.wav".into(), 2), &|| false).unwrap();
    assert!(turns.is_empty());
    let aligned = registry.bind::<slots::Align>(&routes, &timing).unwrap().unwrap()
        .run(&routes, ("voice.wav".into(), "fr".into(), vec!["Paris".into()]), &|| false);
    assert_eq!(aligned.err(), Some("timestamps_missing"));
}

#[tokio::test]
async fn paired_session_receives_only_the_requested_speaker_and_voice() {
    let (_root, state, _, _) = fixture();
    let mut project = storage::load(&state.workspace, PID).unwrap();
    project.duration = 4.0;
    project.speakers.insert("1".into(), "other".into());
    project.lines = vec![
        Line { id:"a".into(), speaker:"1".into(), end:2.0, ..Default::default() },
        Line { id:"b".into(), speaker:"0".into(), start:2.0, end:4.0, ..Default::default() },
    ];
    storage::save(&state.workspace, PID, &project).unwrap();
    let work = storage::project_dir(&state.workspace, PID).join("work");
    std::fs::create_dir_all(&work).unwrap();
    let mut samples = vec![-0.5; 64000];
    samples[32000..].fill(0.25);
    crate::audio::wavio::write_mono_f32(&work.join("audio16.wav"), &samples, 16000).unwrap();
    let voice = state.voices_dir.join("Lee.wav");
    let compare = |id| crate::listening::speakers::comparison(&state.workspace, PID, id, "Lee", &voice);
    assert!(compare("foreign").is_err());
    let pair = registration("paired", Handler::Paired(|_, _| Ok(Box::new(Analysis))));
    let registry = slots::TestRegistry::new("spk", vec![pair]).unwrap();
    let (row, selection) = row("paired");
    let routes = [row];
    let score = registry.bind::<slots::Paired>(&routes, &selection).unwrap().unwrap()
        .run(&routes, compare("0").unwrap(), &|| false).unwrap();
    assert!(score.score < score.threshold);
    assert_eq!(storage::load(&state.workspace, PID).unwrap(), project);
}

#[test]
fn offline_roles_share_a_backend_but_not_a_plan() {
    let wrong = registration("vad", Handler::Asr(|_, _| panic!("not ASR")));
    assert!(matches!(slots::TestRegistry::new("giga_vad", vec![wrong]), Err("unsupported_stage")));
    let detector = registration("vad", Handler::Vad(|_, _| Ok(Box::new(Detector))));
    let reader = registration("asr", Handler::Asr(|_, _| Ok(Box::new(Reader))));
    let registry = slots::TestRegistry::new("tcpp_unified", vec![detector, reader]).unwrap();
    let (vad, selection) = row("vad");
    let (asr, _) = row("asr");
    let routes = vec![vad, asr];
    let bind = || registry.bind::<slots::Vad>(&routes, &selection).unwrap().unwrap();
    assert!(registry.bind::<slots::Asr>(&routes, &selection).is_err());
    let samples = || (vec![0.5; 8], 8000);
    let result = bind().run(&routes, samples(), &|| false).unwrap();
    assert_eq!((result[0].start_sample, result[0].end_sample), (2, 7));
    for (key, value, expected) in [
        ("engine", json!("other"), "route_changed"),
        ("schema", json!(2), "unknown_schema"),
        ("variant", json!("foreign"), "unsupported_variant"),
        ("generation", json!("two"), "generation_changed"),
    ] {
        let mut changed = routes.clone();
        changed[0][key] = value;
        assert_eq!(bind().run(&changed, samples(), &|| false).err(), Some(expected));
    }
    let polls = std::cell::Cell::new(0);
    assert_eq!(bind().run(&routes, samples(), &|| {
        polls.set(polls.get() + 1);
        polls.get() == 3
    }).err(), Some("cancelled"));
}

#[tokio::test]
async fn ordered_files_keep_language_and_do_not_invent_detection_or_times() {
    use crate::jobs::{JobKind, JobMeta};
    let (_root, state, _, _) = fixture();
    let reader = registration("asr", Handler::Asr(|_, _| Ok(Box::new(Reader))));
    let registry = std::sync::Arc::new(slots::TestRegistry::new("tcpp_unified", vec![reader]).unwrap());
    let (row, selection) = row("asr");
    let mut jobs = Vec::new();
    for file in ["first.wav", "bad.wav", "last.wav"] {
        let registry = registry.clone();
        let routes = [row.clone()];
        let selection = selection.clone();
        let id = state.jobs.enqueue(JobMeta::new(JobKind::Analyze, None), Box::new(move |_| {
            let bound = registry.bind::<slots::Asr>(&routes, &selection)?
                .ok_or("unsupported_stage")?;
            let result = recognition::recognise(bound, &routes, slots::Recognition {
                wav: file.into(), language: "fr".into(), prompt: Some("Paris".into()),
            })?;
            Ok(json!({"file":file,"language":result.detected_language,"lines":result.segments.len()}))
        })).await.unwrap();
        jobs.push((id, file));
    }
    for (id, file) in jobs {
        let job = state.jobs.wait(&id, 10).await.unwrap();
        if file == "bad.wav" {
            assert_eq!(job["status"], "error");
            assert_eq!(job["error"], "bad_audio");
        } else {
            assert_eq!(job["status"], "done");
            assert_eq!(job["result"], json!({"file":file,"language":null,"lines":0}));
        }
    }
}

#[tokio::test]
async fn edited_half_open_samples_are_the_only_audio_published() {
    let (_root, state, router, _) = fixture();
    let before = storage::snapshot(&state.workspace, PID).unwrap();
    let backend = Handlers {
        vad: Some(|_, _| Ok(vec![Interval { start_sample: 0, end_sample: 8000 }])),
        asr: Some(|samples, rate| {
            assert_eq!((samples.len(), rate), (1998, 8000));
            assert!(samples.iter().all(|s| *s == 0.5));
            Ok(vec![Line { text:"one".into(), speaker:"0".into(), end:1998.0/8000.0,
                timing:Some(Timing::Segment), approx:true, ..Default::default() }])
        }),
        ..Default::default()
    };
    BACKEND.scope(backend, async {
        let mut request = json!({"operation":"vad_preview","route_id":"test-vad","rev":1,"recognition_generation":0});
        let preview = done(&state, rpc(&router, "listen_transcribe", request.clone(), false).await).await;
        assert_eq!(storage::snapshot(&state.workspace, PID).unwrap(), before);
        for field in ["source_version", "frames", "rate"] { request[field] = preview[field].clone(); }
        request["operation"] = "transcribe_ranges".into();
        request["segments"] = json!([{"start_sample":5001,"end_sample":6999}]);
        let mut wrong = request.clone();
        wrong["route_id"] = "test-paired".into();
        rpc(&router, "listen_transcribe", wrong, true).await;
        done(&state, rpc(&router, "listen_transcribe", request, false).await).await;
        let project = storage::load(&state.workspace, PID).unwrap();
        assert_eq!(project.lines[0].start, 5001.0/8000.0);
        assert!((project.lines[0].end - 6999.0/8000.0).abs() < 1e-12);
        assert!(project.lines[0].words.is_empty());
        assert_eq!(project.speakers, before.0.speakers);
    }).await;
}

#[tokio::test]
async fn explicit_pair_is_not_a_library_search_and_late_preview_is_refused() {
    let (_root, state, router, _) = fixture();
    let paths = api::paths(&state);
    let backend = Handlers {
        pair: Some(|_, _, speaker, reference| {
            assert_eq!(speaker, "0");
            assert!(reference.ends_with("Lee.wav"));
            Ok(Score { score:0.1, threshold:0.6, calibration:"test".into() })
        }),
        compare_all: Some(|_| panic!("top-1")),
        vad: Some(|_, _| panic!("stale preview")),
        asr: Some(|_, _| panic!("unexpected ASR")),
        ..Default::default()
    };
    BACKEND.scope(backend, async {
        let mut pair = json!({"speaker":"0","reference_voice":"Lee","route_id":"test-paired","rev":1,"recognition_generation":0});
        let score = rpc(&router, "listen_speakers_match", pair.clone(), false).await;
        assert_eq!(score["speaker"], "0");
        assert_eq!(score["reference_voice"], "Lee");
        assert_eq!(score["score"], 0.1);
        pair["speaker"] = "foreign".into();
        rpc(&router, "listen_speakers_match", pair, true).await;
        let preview = Operation::VadPreview { route_id:"test-vad".into(), rev:1, recognition_generation:0 }
            .prepare(&paths, PID).unwrap();
        let (mut saved, rev) = storage::snapshot(&state.workspace, PID).unwrap();
        assert_eq!(rev, 1);
        saved.name = "edited".into();
        storage::save(&state.workspace, PID, &saved).unwrap();
        assert!(preview.run(&paths, PID).unwrap_err().starts_with(crate::app::PROJECT_CHANGED));
        assert_eq!(storage::load(&state.workspace, PID).unwrap(), saved);
    }).await;
}
