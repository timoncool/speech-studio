//! Verify a local audio.cpp package on loopback. No downloads or external services.
use acpp_server::{Backend, ModelEntry, Server, ServerConfig, SpeechRequest, VoiceRef};
use std::{path::PathBuf, sync::atomic::AtomicBool, time::Duration};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = std::env::args_os().skip(1).map(PathBuf::from);
    let exe = args.next().expect("server").canonicalize()?;
    let path = args.next().expect("package").canonicalize()?;
    let wav = args.next().expect("WAV").canonicalize()?;
    let data_dir = args.next().expect("data directory");
    let revision = std::env::var("MAT_SERVER_GIT")?;
    let entry = ModelEntry::mat_tts_v3("mat", &path, &revision)?;
    let backend = Backend::Cuda;
    let model = entry.id.clone();
    let cfg = ServerConfig {
        exe,
        backend,
        device: 0,
        threads: 12,
        models: vec![entry],
        data_dir,
        log: false,
    };
    let timeout = Duration::from_secs(90);
    let server = Server::start(&cfg, timeout, &|_| {})?;
    for voice in [None, Some(VoiceRef::Wav(std::fs::read(wav)?))] {
        let req = SpeechRequest::mat_tts_v3(&model, "На воротах висел замок.", 42, voice, timeout)?;
        let audio = server.speech(&req, &AtomicBool::new(false))?;
        assert_eq!(audio.sample_rate, 24000);
        assert!(audio.samples.iter().any(|s| s.abs() > 0.01));
        println!("Mat-TTS: {} samples", audio.samples.len());
    }
    server.unload(&[&model])?;
    Ok(())
}
