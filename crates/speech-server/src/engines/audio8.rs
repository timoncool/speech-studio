//! Audio8 TTS (arktts DualAR) on the audio.cpp server: a compact multilingual voice that clones zero-shot from a
//! reference and its transcript, streamed at 44.1 kHz mono. The server reads the standalone GGUF
//! (`Audio8-TTS-Realistic-Air-Q8_0.gguf`) in place, on the build of the voicing device (`tts_backend`); dropping the
//! model frees its memory there. At the Rust layer it behaves like Higgs — clone-or-own-voice, options, streaming — so
//! the dispatch in `tts_host` reuses the Higgs path; only the engine id and the model file differ.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use acpp_server::asset::Build;
use acpp_server::{AcppError, Backend, Flow, Server, SpeechRequest, VoiceRef};
use serde_json::{Map, Value};

/// The folder of the weights inside the models root.
pub const DIR: &str = "audio8";
pub const ENGINE: &str = "audio8";
/// The single GGUF the server reads (the Realistic-Air package, q8_0).
pub const GGUF: &str = "Audio8-TTS-Realistic-Air-Q8_0.gguf";

/// The model ends every phrase with one codec frame (2048 samples at 44.1 kHz) that is not speech: after the voice
/// has died away it holds a burst, heard as a click at the end of the take.
const TERMINAL_FRAME: usize = 2048;
const CODEC_RATE: usize = 44_100;

/// How many of `len` samples at `rate` are the phrase itself, without the terminal frame.
fn spoken(len: usize, rate: u32) -> usize {
    len.saturating_sub(TERMINAL_FRAME * rate as usize / CODEC_RATE)
}
const PHRASE_TIMEOUT: Duration = Duration::from_secs(360);
/// How many times a phrase the engine dropped is asked again.
const ATTEMPTS: usize = 3;
const STREAM_OPTION: &str = "stream_chunk_frames";
const FRAMES_PER_PIECE: u32 = 8;

enum SpeechEvent {
    Audio(Vec<f32>),
    Done(Result<(), String>),
}

pub fn dir(models_root: &Path) -> PathBuf {
    models_root.join(DIR)
}

pub fn gguf(models_root: &Path) -> PathBuf {
    dir(models_root).join(GGUF)
}

pub fn installed(models_root: &Path) -> bool {
    gguf(models_root).is_file()
}

/// Audio8 TTS on the audio.cpp server; dropping it frees its memory there.
pub struct Model {
    server: Arc<Server>,
    repo_root: PathBuf,
    rate: u32,
    build: Build,
    base: String,
    streams_codec_frames: bool,
    /// The token of the phrase in flight: a cancelled phrase keeps its own token, so a later phrase cannot clear it.
    cancel: std::sync::Mutex<Arc<AtomicBool>>,
}

impl Model {
    /// On the build of the voicing device chosen in the settings (`tts_backend`; «auto» — see [`crate::engines::acpp::build_for`]).
    pub fn load(repo_root: &Path, models_root: &Path) -> Result<Model, String> {
        let gguf = gguf(models_root);
        if !gguf.is_file() {
            return Err(t!("render-audio8-model-missing", path = gguf.display().to_string()));
        }
        let build = crate::engines::acpp::build_for(crate::engines::models::server_choice(models_root, "tts_backend"))?;
        let server = crate::engines::acpp::server(repo_root, models_root, build, crate::engines::acpp::AUDIO8)?;
        let rate = server.speech_rate(crate::engines::acpp::AUDIO8).map_err(|e| crate::engines::acpp::localize(&e))?;
        let base = crate::engines::acpp::loopback_base(&server)?;
        let _gate = crate::engines::acpp::one_at_a_time(crate::engines::acpp::backend_key(build.backend()));
        let models: Value = reqwest::blocking::Client::builder().no_proxy().timeout(Duration::from_secs(10)).build()
            .and_then(|client| client.get(format!("{base}/v1/models?include_params=true")).send())
            .and_then(reqwest::blocking::Response::error_for_status)
            .and_then(reqwest::blocking::Response::json)
            .map_err(|e| format!("audiocpp_server model options: {e}"))?;
        let streams_codec_frames = supports_codec_stream(&models)?;
        if !streams_codec_frames {
            tracing::info!("Audio8 serves complete WAV phrases on this audio.cpp build");
        }
        Ok(Model { server, repo_root: repo_root.to_path_buf(), rate, build, base, streams_codec_frames, cancel: std::sync::Mutex::new(Arc::new(AtomicBool::new(false))) })
    }

    pub fn backend(&self) -> Backend {
        self.server.config().backend
    }

    pub fn sample_rate(&self) -> u32 {
        self.rate
    }

    /// Stops the phrase being spoken at its next piece.
    pub fn cancel(&self) {
        let token = self.cancel.lock().unwrap_or_else(|p| p.into_inner()).clone();
        token.store(true, Ordering::SeqCst);
    }

    /// Synthesize a phrase from a voice reference and deliver its audio as it arrives.
    pub fn speak(&self, text: &str, lang: &str, reference: Option<&Path>, reference_text: Option<&str>, mut options: Map<String, Value>, piece: &mut dyn FnMut(&[f32])) -> Result<Vec<f32>, String> {
        let reference = reference.ok_or_else(|| t!("render-audio8-needs-voice"))?;
        let token = Arc::new(AtomicBool::new(false));
        *self.cancel.lock().unwrap_or_else(|p| p.into_inner()) = token.clone();
        let prepared = crate::engines::acpp::prepared_reference(&crate::engines::acpp::reference_cache(&self.repo_root), reference)?;
        let reference_text = reference_text.filter(|text| !text.trim().is_empty());
        let language = Some(lang).filter(|lang| !lang.is_empty() && *lang != "auto");
        options.remove("allow_incomplete_generation");
        let mut request = SpeechRequest {
            model: crate::engines::acpp::AUDIO8.to_string(), input: text.to_string(),
            voice_ref: Some(VoiceRef::Path(prepared.clone())), reference_text: reference_text.map(str::to_string),
            language: language.map(str::to_string), options, stall: PHRASE_TIMEOUT,
        };
        let url = format!("{}/v1/audio/speech", self.base);
        let streaming = self.streams_codec_frames;
        let cancel = token.clone();
        let build_key = crate::engines::acpp::backend_key(self.build.backend()).to_string();
        let server = self.server.clone();
        let rate = self.rate;
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let result = (|| {
                let _speaking = crate::engines::acpp::one_at_a_time_or_cancel(&build_key, &cancel)?;
                if streaming {
                    request.options.insert(STREAM_OPTION.into(), Value::from(FRAMES_PER_PIECE));
                    let mut emit = |samples: &[f32]| {
                        if tx.send(SpeechEvent::Audio(samples.to_vec())).is_ok() { Flow::Continue } else { Flow::Stop }
                    };
                    Self::ask_stream(&server, &request, &cancel, &mut emit)?;
                } else {
                    let mut body = serde_json::json!({
                        "model": request.model, "input": request.input, "response_format": "wav",
                        "voice_ref": { "type": "path", "path": prepared.to_string_lossy() }, "options": request.options,
                    });
                    if let Some(reference_text) = request.reference_text { body["reference_text"] = reference_text.into(); }
                    if let Some(language) = request.language { body["language"] = language.into(); }
                    let mut samples = Self::ask_wav(&server, &url, &body, &cancel)?;
                    samples.truncate(spoken(samples.len(), rate));
                    let _ = tx.send(SpeechEvent::Audio(samples));
                }
                Ok(())
            })();
            let _ = tx.send(SpeechEvent::Done(result));
        });
        let mut all = Vec::new();
        loop {
            let event = rx.recv_timeout(Duration::from_millis(100));
            if token.load(Ordering::SeqCst) {
                return Err(crate::jobs::CANCELLED.to_string());
            }
            match event {
                Ok(SpeechEvent::Audio(samples)) => {
                    piece(&samples);
                    all.extend(samples);
                }
                Ok(SpeechEvent::Done(result)) => return result.map(|()| all),
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
                Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => return Err(t!("render-synth-thread-ended")),
            }
        }
    }

    fn ask_stream(server: &Server, request: &SpeechRequest, cancel: &AtomicBool, emit: &mut dyn FnMut(&[f32]) -> Flow) -> Result<(), String> {
        let mut attempt = 1;
        loop {
            if cancel.load(Ordering::SeqCst) {
                return Err(crate::jobs::CANCELLED.to_string());
            }
            let mut emitted = false;
            let result = server.speech_stream(request, cancel, &mut |samples| {
                emitted |= !samples.is_empty();
                emit(samples)
            });
            match result {
                Ok(_) => return Ok(()),
                Err(AcppError::Io(ref error)) if !emitted && attempt < ATTEMPTS && !cancel.load(Ordering::SeqCst) && server.check_alive().is_ok() => {
                    tracing::warn!("audiocpp_server dropped the Audio8 stream before its first piece ({error}); attempt {attempt} of {ATTEMPTS}");
                }
                Err(error) => return Err(crate::engines::acpp::localize(&error)),
            }
            attempt += 1;
        }
    }

    fn ask_wav(server: &Server, url: &str, body: &Value, cancel: &AtomicBool) -> Result<Vec<f32>, String> {
        let client = reqwest::blocking::Client::builder().no_proxy().timeout(PHRASE_TIMEOUT).build()
            .map_err(|e| format!("HTTP client: {e}"))?;
        let mut attempt = 1;
        loop {
            if cancel.load(Ordering::SeqCst) {
                return Err(crate::jobs::CANCELLED.to_string());
            }
            match Self::ask(&client, url, body) {
                Ok(samples) => return Ok(samples),
                Err(e) if attempt >= ATTEMPTS || server.check_alive().is_err() => return Err(e),
                Err(e) => tracing::warn!("audiocpp_server Audio8 WAV request failed ({e}); attempt {attempt} of {ATTEMPTS}"),
            }
            attempt += 1;
        }
    }

    /// One request for the whole phrase: the WAV the server answers, as mono samples in the model's own rate.
    fn ask(client: &reqwest::blocking::Client, url: &str, body: &Value) -> Result<Vec<f32>, String> {
        let answer = client.post(url).json(body).send().map_err(|e| format!("audiocpp_server speech: {e}"))?;
        let status = answer.status();
        let bytes = answer.bytes().map_err(|e| format!("audiocpp_server stream: {e}"))?;
        if !status.is_success() {
            return Err(format!("audiocpp_server answered {status}: {}", String::from_utf8_lossy(&bytes[..bytes.len().min(300)])));
        }
        let mut file = tempfile::Builder::new().prefix("audio8-").suffix(".wav").tempfile().map_err(|e| e.to_string())?;
        std::io::Write::write_all(&mut file, &bytes).map_err(|e| e.to_string())?;
        let (samples, _) = crate::audio::wavio::read_mono_f32(file.path())?;
        Ok(samples)
    }
}

fn supports_codec_stream(models: &Value) -> Result<bool, String> {
    let audio8 = models.get("data").and_then(Value::as_array)
        .and_then(|entries| entries.iter().find(|entry| entry["id"] == crate::engines::acpp::AUDIO8))
        .ok_or_else(|| "audiocpp_server did not list the configured Audio8 model".to_string())?;
    Ok(audio8["params"].as_array().is_some_and(|params| params.iter().any(|entry| entry["name"] == STREAM_OPTION)))
}

impl Drop for Model {
    fn drop(&mut self) {
        // A detached worker can still hold the gate of this build: unloading on this thread would block the TTS host, so
        // the request waits for the gate in a thread of its own.
        crate::engines::acpp::defer_unload(self.server.clone(), &[crate::engines::acpp::AUDIO8]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn codec_streaming_uses_the_configured_audio8_models_options() {
        let mut models = serde_json::json!({"data": [
            {"id": "another-voice", "params": [{"name": STREAM_OPTION}]},
            {"id": "audio8", "params": [{"name": "language"}]},
        ]});
        assert!(!supports_codec_stream(&models).unwrap());
        models["data"][1]["params"][0]["name"] = STREAM_OPTION.into();
        assert!(supports_codec_stream(&models).unwrap());
        assert!(supports_codec_stream(&serde_json::json!({"data": []})).is_err());
    }

    #[test]
    fn the_gguf_lives_under_the_audio8_folder() {
        let root = Path::new("models_root");
        assert_eq!(dir(root), root.join("audio8"));
        assert_eq!(gguf(root), root.join("audio8").join("Audio8-TTS-Realistic-Air-Q8_0.gguf"));
        assert!(!installed(root), "a bogus path holds no model file");
    }

    #[test]
    fn a_phrase_is_given_without_its_terminal_frame() {
        assert_eq!(spoken(2048 * 10, 44_100), 2048 * 9);
        assert_eq!(spoken(1024 * 10, 22_050), 1024 * 9, "the frame is counted at the rate the server answers in");
        assert_eq!(spoken(1000, 44_100), 0, "less than a frame holds no speech");
    }

    #[test]
    fn the_server_entry_is_the_audio8_tts_family_cloning_at_44k() {
        let m = acpp_server::ModelEntry::audio8_tts(ENGINE, Path::new("x.gguf"));
        assert_eq!(m.id, ENGINE);
        assert_eq!(m.family, "audio8_tts");
        assert_eq!(m.task, "tts", "a reference clones its voice, none speaks the model's own");
        assert_eq!(m.output_rate, Some(44_100), "the neural codec renders 44.1 kHz");
    }

    #[test]
    fn the_catalog_lists_audio8_as_a_reference_cloning_voice() {
        let e = crate::engines::get(ENGINE).expect("audio8 is in the engine catalog");
        assert_eq!(e.name, "Audio8 TTS");
        assert_eq!(e.clone, "ref_text");
        assert!(!e.streaming, "the server answers a phrase whole, its first sound comes with the last");
        assert!(!e.reads.stress, "the model places Russian stress itself");
        assert!(e.ref_text_required, "cloning needs the reference transcript");
        assert!(crate::engines::all().iter().any(|x| x.id == ENGINE), "registered in all()");
    }
}
