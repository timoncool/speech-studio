//! Installed Speech weights, tested through the same multipart endpoints as Listening and Live.
use acpp_server::{Backend, ModelEntry, Server, ServerConfig};
use std::{
    path::PathBuf,
    sync::atomic::AtomicBool,
    time::{Duration, Instant},
};

fn env(key: &str) -> PathBuf {
    PathBuf::from(std::env::var_os(key).unwrap_or_else(|| panic!("missing {key}")))
}

fn start(models: Vec<ModelEntry>) -> Server {
    let config = ServerConfig {
        exe: env("ACPP_EXE"),
        data_dir: env("ACPP_DATA"),
        backend: match std::env::var("ACPP_BACKEND").as_deref() {
            Ok("cuda") => Backend::Cuda,
            Ok("metal") => Backend::Metal,
            Ok("vulkan") => Backend::Vulkan,
            Ok("cpu") | Err(_) => Backend::Cpu,
            _ => panic!("unknown backend"),
        },
        device: 0,
        threads: std::thread::available_parallelism().unwrap().get() as u32,
        models,
        log: true,
    };
    let server = Server::start(&config, Duration::from_secs(120), &|_| {}).unwrap();
    let local: serde_json::Value =
        serde_json::from_slice(&std::fs::read(config.config_path()).unwrap()).unwrap();
    assert_eq!(local["host"], "127.0.0.1");
    assert_eq!(local["models"], serde_json::json!(config.models));
    let port = local["port"].as_u64().unwrap();
    let client = reqwest::blocking::Client::builder()
        .timeout(Duration::from_secs(5))
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .build().unwrap();
    let models: serde_json::Value = client
        .get(format!("http://127.0.0.1:{port}/v1/models?include_spec=true&include_params=true&include_session_params=true"))
        .send().unwrap().error_for_status().unwrap().json().unwrap();
    for entry in &config.models {
        let row = models["data"].as_array().unwrap().iter()
            .find(|row| row["id"] == entry.id).unwrap();
        let keys: Vec<_> = row["params"].as_array().unwrap().iter()
            .map(|p| p["name"].as_str().unwrap()).collect();
        eprintln!("probe {} {} {} {} params {:?}", entry.id, row["family"], row["task"], row["mode"], keys);
        let session: Vec<_> = row["session_params"].as_array().unwrap().iter()
            .map(|p| p["name"].as_str().unwrap()).collect();
        eprintln!("session {}: {:?}", entry.id, session);
        assert_eq!(row["family"], entry.family);
        assert_eq!(row["task"], entry.task);
        assert_eq!(row["mode"], serde_json::json!(entry.mode));
    }
    server
}

#[test]
#[ignore = "requires ACPP_EXE/DATA, SPEECH_SILERO_GGUF, SPEECH_VOX_GGUF, ACPP_RU and ACPP_EN 16 kHz mono s16 WAV"]
fn real_languages_and_unaligned_vad() {
    let server = start(vec![
        ModelEntry::voxlingua107("langid", &env("SPEECH_VOX_GGUF")),
        ModelEntry::silero_vad("silero-vad", &env("SPEECH_SILERO_GGUF")),
    ]);
    let cancel = AtomicBool::new(false);
    for (k, expected) in [("ACPP_RU", "ru"), ("ACPP_EN", "en")] {
        let mut wav = hound::WavReader::open(env(k)).unwrap();
        assert_eq!(
            (
                wav.spec().sample_rate,
                wav.spec().channels,
                wav.spec().bits_per_sample
            ),
            (16_000, 1, 16)
        );
        let mut pcm: Vec<_> = wav
            .samples::<i16>()
            .map(|v| f32::from(v.unwrap()) / 32768.0)
            .collect();
        assert!(pcm.len() >= 16000);
        pcm.extend([0.0; 701]);
        let mut detached = server.vad_stream("silero-vad").unwrap();
        detached.push(&pcm[..777], false, &cancel).unwrap();
        drop(detached);
        let mut single = server.vad_stream("silero-vad").unwrap();
        let frames = single.push(&pcm, true, &cancel).unwrap();
        assert_eq!(frames.len(), pcm.len().div_ceil(512));
        let mut stream = server.vad_stream("silero-vad").unwrap();
        let mut chunked = Vec::new();
        for chunk in pcm.chunks(7721) {
            chunked.extend(stream.push(chunk, false, &cancel).unwrap());
        }
        chunked.extend(stream.push(&[], true, &cancel).unwrap());
        assert_eq!(frames.len(), chunked.len());
        let max_error = frames
            .iter()
            .zip(&chunked)
            .map(|(a, b)| (a - b).abs())
            .fold(0.0, f32::max);
        let speech = frames.iter().filter(|&&score| score > 0.5).count();
        eprintln!(
            "{expected}: {speech}/{} speech frames, max error={max_error}",
            frames.len()
        );
        assert!(speech > 0 && max_error < 0.0001);
        let mut times = Vec::new();
        for i in 0..4 {
            let start = Instant::now();
            let ranked = server
                .detect_language("langid", &pcm, &[], &cancel)
                .unwrap();
            if i > 0 {
                times.push(start.elapsed());
            }
            eprintln!("{expected} head: {:?}", &ranked[..3]);
            assert_eq!(ranked.len(), 107);
            assert_eq!(ranked[0].0, expected);
        }
        times.sort();
        eprintln!(
            "{expected} language: median {:?}, RTF {:.4}",
            times[1],
            times[1].as_secs_f64() * 16000. / pcm.len() as f64
        );
    }
    let silence = server
        .vad_stream("silero-vad")
        .unwrap()
        .push(&[0.0; 16000], true, &cancel)
        .unwrap();
    assert!(silence.iter().all(|&s| s < 0.5));
    server.unload(&["langid", "silero-vad"]).unwrap();
}

fn run_recognizer(entry: ModelEntry, streaming: bool, language: Option<&str>) {
    let id = entry.id.clone();
    let server = start(vec![entry]);
    let path = env("ACPP_SPEECH");
    let mut reader = hound::WavReader::open(&path).unwrap();
    let pcm: Vec<_> = reader
        .samples::<i16>()
        .map(|s| f32::from(s.unwrap()) / 32768.)
        .collect();
    let secs = pcm.len() as f64 / 16000.;
    let mut times = Vec::new();
    for i in 0..4 {
        let start = Instant::now();
        let phrase = if streaming {
            let mut session = server
                .live_asr(&id, language.unwrap_or("auto"), None)
                .unwrap();
            let mut first = None;
            for chunk in pcm.chunks(3271) {
                if i == 0 {
                    // Pace the warm-up like a microphone. The timed passes
                    // below measure throughput without artificial delays.
                    std::thread::sleep(Duration::from_secs_f64(chunk.len() as f64 / 16000.));
                }
                let heard = session.feed(chunk).unwrap();
                if !heard.text.is_empty() && first.is_none() {
                    first = Some(start.elapsed());
                }
            }
            let heard = session.feed(&[]).unwrap();
            let result = session.finish_details().unwrap();
            if i == 0 {
                eprintln!(
                    "{id} first partial: {first:?}, {} words before EOF",
                    heard.words.len()
                );
                assert!(first.is_some(), "no provisional words during capture");
                if id == "ultra-live" {
                    let window = heard.native_vad.expect("no in-flight Ultra VAD");
                    let track = result.native_vad.as_ref().unwrap();
                    let at = (window.start_sample / u64::from(window.hop_samples)) as usize;
                    assert!(!window.probabilities.is_empty());
                    assert_eq!(
                        track.probabilities[at..at + window.probabilities.len()],
                        window.probabilities
                    );
                }
            }
            result
        } else {
            let phrase = server
                .transcribe_details(&acpp_server::TranscribeRequest {
                    model: id.clone(),
                    wav: path.clone(),
                    language: language.map(str::to_owned),
                    prompt: None,
                    options: Default::default(),
                    within: Some(Duration::from_secs(120)),
                })
                .unwrap();
            phrase
        };
        eprintln!(
            "{id}: {} words, {} chars",
            phrase.words.len(),
            phrase.text.chars().count()
        );
        assert!(!phrase.words.is_empty());
        assert!(phrase
            .words
            .iter()
            .all(|w| w.start >= 0.0 && w.end >= w.start && w.end <= secs));
        assert!(phrase.words.windows(2).all(|w| w[0].start <= w[1].start));
        if id.starts_with("ultra") {
            let vad = phrase.native_vad.expect("native Ultra voice activity");
            assert_eq!(
                (vad.sample_rate, vad.hop_samples, vad.start_sample),
                (16_000, 1280, 0)
            );
            assert_eq!(vad.valid_samples, pcm.len() as u64);
            assert_eq!(vad.probabilities.len(), (pcm.len() / 160).div_ceil(8));
            let low = vad.probabilities.iter().copied().fold(1.0, f32::min);
            let high = vad.probabilities.iter().copied().fold(0.0, f32::max);
            eprintln!(
                "Ultra: {} VAD observations, {low:.6}..{high:.6}",
                vad.probabilities.len()
            );
            assert!(low < 0.5 && high > 0.5);
        } else {
            assert!(phrase.native_vad.is_none());
        }
        let text = phrase.text;
        if i > 0 {
            times.push(start.elapsed());
        }
        let result = text.to_lowercase();
        let reference = std::env::var("ACPP_EXPECT").unwrap().to_lowercase();
        let want: Vec<_> = reference.split_whitespace().collect();
        assert!(!want.is_empty());
        let got: Vec<_> = result
            .split(|c: char| !c.is_alphanumeric())
            .filter(|s| !s.is_empty())
            .collect();
        let mut row: Vec<usize> = (0..=got.len()).collect();
        for (a, x) in want.iter().enumerate() {
            let mut diag = row[0];
            row[0] = a + 1;
            for (b, y) in got.iter().enumerate() {
                let next = (diag + usize::from(x != y)).min(1 + row[b].min(row[b + 1]));
                diag = std::mem::replace(&mut row[b + 1], next);
            }
        }
        let wer = row[got.len()] as f64 / want.len() as f64;
        eprintln!("{id} #{i}: WER={wer:.4}");
        assert!(wer < 0.5, "not the reference sentence");
    }
    times.sort();
    eprintln!(
        "{id}: median {:?}, RTF {:.4}",
        times[1],
        times[1].as_secs_f64() / secs
    );
    server.unload(&[&id]).unwrap();
}

#[test]
#[ignore = "installed ASR GGUFs: ACPP_EXE/DATA/PARAKEET/SPEECH/EXPECT"]
fn real_parakeet_file() {
    run_recognizer(
        ModelEntry::parakeet_tdt("parakeet", &env("ACPP_PARAKEET")),
        false,
        None,
    );
}

#[test]
#[ignore = "installed ASR GGUFs: ACPP_EXE/DATA/ULTRA/SPEECH/EXPECT"]
fn real_ultra_file() {
    run_recognizer(
        ModelEntry::parakeet_ultra("ultra", &env("ACPP_ULTRA"), acpp_server::Mode::Offline),
        false,
        None,
    );
}

#[test]
#[ignore = "installed ASR GGUFs: ACPP_EXE/DATA/ULTRA/SPEECH/EXPECT"]
fn real_ultra_live() {
    run_recognizer(
        ModelEntry::parakeet_ultra(
            "ultra-live",
            &env("ACPP_ULTRA"),
            acpp_server::Mode::Streaming,
        ),
        true,
        None,
    );
}

#[test]
#[ignore = "installed ASR GGUFs: ACPP_EXE/DATA/NEMO/SPEECH/EXPECT/LANG"]
fn real_nemotron_file() {
    run_recognizer(
        ModelEntry::nemotron_asr("nemotron", &env("ACPP_NEMO")),
        false,
        Some(&std::env::var("ACPP_LANG").unwrap()),
    );
}

#[test]
#[ignore = "installed ASR GGUFs: ACPP_EXE/DATA/NEMO/SPEECH/EXPECT/LANG"]
fn real_nemotron_live() {
    run_recognizer(
        ModelEntry::nemotron_asr_live("nemotron-live", &env("ACPP_NEMO")),
        true,
        Some(&std::env::var("ACPP_LANG").unwrap()),
    );
}

#[test]
#[ignore = "installed ASR model: ACPP_EXE/DATA/DIAR/SPEECH"]
fn real_diarization() {
    let server = start(vec![ModelEntry::nemotron_3_diar("diar", &env("ACPP_DIAR"))]);
    let wav = env("ACPP_SPEECH");
    let seconds = f64::from(hound::WavReader::open(&wav).unwrap().duration()) / 16000.;
    let turns = server.diarize("diar", &wav).unwrap();
    eprintln!("{} turns, seconds={seconds:?}", turns.len());
    assert!(!turns.is_empty());
    assert!(turns
        .iter()
        .all(|t| t.start >= 0.0 && t.start < t.end && t.end <= seconds + 0.1));
    server.unload(&["diar"]).unwrap();
}

fn analysis_entry(
    id: &str,
    family: &str,
    path: PathBuf,
    task: &str,
    mode: acpp_server::Mode,
) -> ModelEntry {
    ModelEntry {
        id: id.into(),
        family: family.into(),
        path,
        task: task.into(),
        mode,
        load_options: Default::default(),
        session_options: Default::default(),
        default_request_options: Default::default(),
        output_rate: None,
        busy_timeout_ms: None,
    }
}

#[test]
#[ignore = "installed Parakeet V3 and a reference recording of Mister Quilter"]
fn real_vocabulary_is_per_recording() {
    let server = start(vec![ModelEntry::parakeet_tdt(
        "parakeet",
        &env("ACPP_PARAKEET"),
    )]);
    let mut req = acpp_server::TranscribeRequest {
        model: "parakeet".into(),
        wav: env("ACPP_SPEECH"),
        language: None,
        prompt: None,
        options: Default::default(),
        within: Some(Duration::from_secs(120)),
    };
    let original = server.transcribe_details(&req).unwrap();
    assert!(original.text.to_lowercase().starts_with("mister"));
    req.options.insert(
        "hotwords".into(),
        serde_json::json!(["Mr", "Quilter", "welcome", "Quilter"]),
    );
    let assisted = server.transcribe_details(&req).unwrap();
    eprintln!("vocabulary: {} -> {}", original.text, assisted.text);
    assert!(!assisted.words.is_empty());
    req.options
        .insert("hotwords_score".into(), serde_json::json!(12));
    let strong = server.transcribe_details(&req).unwrap();
    assert!(
        strong.text.to_lowercase().starts_with("mr"),
        "{}",
        strong.text
    );
    req.options.clear();
    assert_eq!(server.transcribe_details(&req).unwrap().text, original.text);
    server.unload(&["parakeet"]).unwrap();
}

#[test]
#[ignore = "installed Unified Q8 and English reference recording"]
fn real_unified_file_and_live() {
    for stream in [false, true] {
        let suffix = if stream { "-live" } else { "" };
        let mut entry = analysis_entry(
            &format!("nemotron-labs-unified-asr-0.6b{suffix}"),
            "parakeet_tdt",
            env("ACPP_UNIFIED"),
            "asr",
            if stream {
                acpp_server::Mode::Streaming
            } else {
                acpp_server::Mode::Offline
            },
        );
        entry
            .session_options
            .insert("parakeet_tdt.require_unified".into(), "true".into());
        if stream {
            for (key, value) in [
                ("left_context_sec", "5.6"),
                ("right_context_sec", "0.08"),
                ("audio_chunk_duration_sec", "0.08"),
            ] {
                entry
                    .session_options
                    .insert(format!("parakeet_tdt.{key}"), value.into());
            }
        }
        run_recognizer(entry, stream, Some("en"));
    }
}

#[test]
#[ignore = "installed Cohere Transcribe 2.0 + Nano Q8 and English reference recording"]
fn real_cohere_and_nano() {
    for id in ["cohere-transcribe-2.0-nano", "cohere-transcribe-2.0"] {
        let path = env("ACPP_EXTRA").join(format!("{id}-q8_0.gguf"));
        let entry = analysis_entry(id, "cohere_asr2", path, "asr", acpp_server::Mode::Offline);
        let server = start(vec![entry]);
        for lang in [Some("en".to_owned()), None] {
            let request = acpp_server::TranscribeRequest {
                model: id.into(),
                wav: env("ACPP_SPEECH"),
                language: lang,
                prompt: None,
                options: [("return_timestamps".into(), serde_json::json!(true))]
                    .into_iter()
                    .collect(),
                within: Some(Duration::from_secs(120)),
            };
            let phrase = server.transcribe_details(&request).unwrap();
            eprintln!(
                "{id}: {} words, {}, {:?}",
                phrase.words.len(),
                phrase.text,
                phrase.language
            );
            assert!(phrase.text.to_lowercase().contains("apostle"));
            assert!(phrase.words.len() >= 15);
            let seconds =
                f64::from(hound::WavReader::open(&request.wav).unwrap().duration()) / 16_000.0;
            assert!(phrase
                .words
                .iter()
                .all(|w| w.start >= 0. && w.end >= w.start && w.end <= seconds));
            assert!(phrase
                .words
                .windows(2)
                .all(|pair| pair[0].start <= pair[1].start));
        }
        server.unload(&[id]).unwrap();
    }
}

#[test]
#[ignore = "installed SAVA GGUF and 16 kHz spoken reference recording"]
fn real_sava_live() {
    let mut file = hound::WavReader::open(env("ACPP_SAVA_WAV")).unwrap();
    assert_eq!(file.spec().sample_rate, 16_000);
    let pcm: Vec<_> = file
        .samples::<i16>()
        .map(|s| f32::from(s.unwrap()) / 32768.)
        .collect();
    for name in ["sava-F16.gguf", "sava-Q8_0.gguf"] {
        let entry = analysis_entry(
            "sava",
            "sava",
            env("ACPP_EXTRA").join(name),
            "turn",
            acpp_server::Mode::Streaming,
        );
        let server = start(vec![entry]);
        for step in [pcm.len(), 3923] {
            let cancel = AtomicBool::new(false);
            let mut listener = server.sava_stream("sava").unwrap();
            let mut turn = vec![];
            let mut speech = vec![];
            for part in pcm.chunks(step).chain(std::iter::once(&[][..])) {
                let next = listener.push(part, part.is_empty(), &cancel).unwrap();
                assert_eq!(next.first_frame, turn.len() as u64);
                assert_eq!(next.speech_first_frame, speech.len() as u64);
                turn.extend(next.turn);
                speech.extend(next.speech);
            }
            eprintln!(
                "{name}: {step} samples/push; {} turn, {} speech, final {:?}",
                turn.len(),
                speech.len(),
                turn.last()
            );
            assert_eq!((turn.len(), speech.len()), (574, 574));
            assert!(speech.iter().any(|p| *p < 0.2) && speech.iter().any(|p| *p > 0.8));
            assert!(turn.last().unwrap() > &0.99);
            assert!(listener.push(&[], true, &cancel).is_err());
        }
        server.unload(&["sava"]).unwrap();
    }
}

#[test]
#[ignore = "installed Smart Turn GGUF and English reference recording"]
fn real_smart_turn_threshold() {
    use base64::Engine;
    let entry = analysis_entry(
        "smart-turn",
        "smart_turn",
        env("ACPP_TURN"),
        "turn",
        acpp_server::Mode::Offline,
    );
    let server = start(vec![entry]);
    let wav = base64::engine::general_purpose::STANDARD
        .encode(std::fs::read(env("ACPP_SPEECH")).unwrap());
    for threshold in [0.0, 0.5, 1.0] {
        let reply = server
            .run_task(
                "smart-turn",
                serde_json::json!({
                    "audio_base64":wav, "options":{"threshold":threshold.to_string()}
                }),
                &AtomicBool::new(false),
            )
            .unwrap();
        let output = reply
            .get("custom_schema_output")
            .or_else(|| reply["result"].get("custom_schema_output"))
            .unwrap();
        assert_eq!(output["schema"], "smart_turn.v1");
        let score = output["data"]["probability"].as_f64().unwrap();
        assert!((0.0..=1.0).contains(&score));
        eprintln!("smart_turn.v1 threshold={threshold}, p={score}");
        assert_eq!(output["data"]["complete"], score > threshold);
    }
    server.unload(&["smart-turn"]).unwrap();
}

#[test]
#[ignore = "installed GigaAM V4 and multilingual V2 GGUF, Silero VAD and Russian reference"]
fn real_giga_file_and_stream_with_and_without_vad() {
    let path = env("ACPP_RU");
    let pcm: Vec<f32> = hound::WavReader::open(&path).unwrap()
        .samples::<i16>().map(|s| f32::from(s.unwrap()) / 32768.).collect();
    for (name, model) in [
        ("gigaam-v4", "gigaam-v4-e2e-rnnt-Q6_K.gguf"),
        ("gigaam-multilingual", "gigaam-multilingual-v2-e2e-rnnt-Q4_K_M.gguf"),
    ] {
        let file = env("ACPP_EXTRA").join(model);
        let id = format!("{name}-live");
        let server = start(vec![ModelEntry::gigaam_asr(name, &file)]);
        let phrase = server.transcribe_details(&acpp_server::TranscribeRequest {
            model: name.into(), wav: path.clone(), language: Some("ru".into()),
            prompt: None, options: [("return_timestamps".into(), serde_json::json!(true))].into_iter().collect(),
            within: Some(Duration::from_secs(120)),
        }).unwrap();
        eprintln!("{name} file: {} ({} words)", phrase.text, phrase.words.len());
        assert!(phrase.text.chars().any(|c| ('а'..='я').contains(&c)));
        server.unload(&[name]).unwrap();
        drop(server);
        for vad in [None, Some(env("SPEECH_SILERO_GGUF"))] {
            let live = ModelEntry::gigaam_asr_live(&id, &file, vad.as_deref(), 320);
            let server = start(vec![live]);
            let mut request = server.live_asr(&id, "ru", vad.as_ref().map(|_| 1000)).unwrap();
            for chunk in pcm.chunks(2400) {
                request.feed(chunk).unwrap();
            }
            let result = request.finish_details().unwrap_or_else(|error| {
                std::thread::sleep(Duration::from_millis(100));
                panic!("{name} {error:?}: {:?}", server.check_alive());
            });
            eprintln!("{name} stream vad={}: {} ({} words)", vad.is_some(), result.text, result.words.len());
            assert!(result.text.chars().any(|c| ('а'..='я').contains(&c)));
            assert!(!result.words.is_empty(), "{name}: no final word times");
            let mut previous = 0.0;
            for word in &result.words {
                assert!(word.start >= previous && word.end > word.start && word.end <= pcm.len() as f64 / 16_000.0,
                    "{name}: invalid word {word:?} after {previous}");
                previous = word.start;
            }
            server.unload(&[&id]).unwrap();
        }
    }
}

#[test]
#[ignore = "installed Nemotron 3 Diarization Q8 GGUF and English reference recording"]
fn real_nemotron_gguf_diarization() {
    let path = env("ACPP_EXTRA").join("nemotron-3-diarization-q8_0.gguf");
    let model = "nemotron_3_diar_q8_0";
    let server = start(vec![ModelEntry::nemotron_3_diar(model, &path)]);
    let wav = env("ACPP_SPEECH");
    let turns = server.diarize(model, &wav).unwrap();
    eprintln!("GGUF turns {turns:?}");
    assert!(server.diarize_with_threshold(model, &wav, Some(1.0)).unwrap().is_empty());
    assert!(server.diarize_with_threshold(model, &wav, Some(f64::NAN)).is_err());
    assert_eq!(server.diarize(model, &wav).unwrap().len(), turns.len());
    assert!(!turns.is_empty());
    assert!(turns.iter().all(|t| t.start >= 0.0 && t.start < t.end));
    server.unload(&[model]).unwrap();
}
