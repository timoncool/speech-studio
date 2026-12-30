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
    Server::start(&config, Duration::from_secs(120), &|_| {}).unwrap()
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
