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
use acpp_server::{Backend, Server};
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
/// The longest wait for the next piece of a phrase; the first one also waits for the model to load.
const SPEECH_STALL: Duration = Duration::from_secs(120);
/// How many times a phrase the engine dropped is asked again.
const ATTEMPTS: usize = 3;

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
        Ok(Model { server, repo_root: repo_root.to_path_buf(), rate, build, cancel: std::sync::Mutex::new(Arc::new(AtomicBool::new(false))) })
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

    /// One phrase, the whole audio in the answer, every piece handed to `piece` as it is ready. With a reference WAV and
    /// its transcript the model clones that voice. A phrase the engine dropped is asked once more, as a restart would
    /// only reload the same weights.
    ///
    /// The engine's own client asks for an SSE stream, which this build of Audio8 never answers — it drops the
    /// connection before the first piece. The same endpoint answers the whole phrase as a WAV without that request, so
    /// the phrase is asked that way.
    pub fn speak(&self, text: &str, lang: &str, reference: Option<&Path>, reference_text: Option<&str>, options: Map<String, Value>, piece: &mut dyn FnMut(&[f32])) -> Result<Vec<f32>, String> {
        // The engine's own-voice path of this package drops the connection before its first piece, every time: the
        // window is told what to do instead of being made to wait for attempts that cannot end otherwise.
        if reference.is_none() {
            return Err(t!("render-audio8-needs-voice"));
        }
        // A token of this phrase: a cancelled phrase keeps its own, so a phrase started beside it cannot clear it.
        let token = Arc::new(AtomicBool::new(false));
        *self.cancel.lock().unwrap_or_else(|p| p.into_inner()) = token.clone();
        let prepared = reference.map(|r| crate::engines::acpp::prepared_reference(&crate::engines::acpp::reference_cache(&self.repo_root), r)).transpose()?;
        let mut body = serde_json::json!({
            "model": crate::engines::acpp::AUDIO8,
            "input": text,
            "response_format": "wav",
        });
        if let Some(prepared) = &prepared {
            body["voice_ref"] = serde_json::json!({ "type": "path", "path": prepared.to_string_lossy() });
        }
        if let Some(told) = reference_text.filter(|t| !t.trim().is_empty()) {
            body["reference_text"] = serde_json::json!(told);
        }
        if let Some(lang) = Some(lang).filter(|l| !l.is_empty() && *l != "auto") {
            body["language"] = serde_json::json!(lang);
        }
        if !options.is_empty() {
            body["options"] = Value::Object(options);
        }
        let url = format!("{}/v1/audio/speech", self.base()?);
        // The blocking request cannot be aborted, but the phrase can stop waiting for it: the request runs in its own
        // thread, which also holds the audio.cpp gate until it ends, and the caller is woken by a cancel within 100 ms.
        let cancel = token.clone();
        let build_key = crate::engines::acpp::backend_key(self.build.backend()).to_string();
        let server = self.server.clone();
        let rate = self.rate;
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let _speaking = match crate::engines::acpp::one_at_a_time_or_cancel(&build_key, &cancel) {
                Ok(guard) => guard,
                Err(e) => {
                    let _ = tx.send(Err(e));
                    return;
                }
            };
            let client = match reqwest::blocking::Client::builder().no_proxy().timeout(SPEECH_STALL * ATTEMPTS as u32).build() {
                Ok(client) => client,
                Err(e) => {
                    let _ = tx.send(Err(format!("HTTP client: {e}")));
                    return;
                }
            };
            let mut attempt = 0;
            loop {
                if cancel.load(Ordering::SeqCst) {
                    let _ = tx.send(Err(crate::jobs::CANCELLED.to_string()));
                    return;
                }
                attempt += 1;
                match Self::ask(&client, &url, &body) {
                    Ok(samples) => {
                        if cancel.load(Ordering::SeqCst) {
                            let _ = tx.send(Err(crate::jobs::CANCELLED.to_string()));
                            return;
                        }
                        let ready = spoken(samples.len(), rate);
                        let _ = tx.send(Ok(samples[..ready].to_vec()));
                        return;
                    }
                    Err(e) => {
                        if cancel.load(Ordering::SeqCst) {
                            let _ = tx.send(Err(crate::jobs::CANCELLED.to_string()));
                            return;
                        }
                        tracing::warn!("audiocpp_server dropped the phrase ({e}); attempt {attempt} of {ATTEMPTS}");
                        // A server that ended takes the phrase with it: its next request starts it again.
                        if attempt >= ATTEMPTS || server.check_alive().is_err() {
                            let _ = tx.send(Err(e));
                            return;
                        }
                    }
                }
            }
        });
        loop {
            match rx.recv_timeout(Duration::from_millis(100)) {
                Ok(result) => {
                    if token.load(Ordering::SeqCst) {
                        return Err(crate::jobs::CANCELLED.to_string());
                    }
                    if let Ok(samples) = &result {
                        piece(samples);
                    }
                    return result;
                }
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                    if token.load(Ordering::SeqCst) {
                        return Err(crate::jobs::CANCELLED.to_string());
                    }
                }
                Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => return Err(t!("render-synth-thread-ended")),
            }
        }
    }

    /// The server's address, from the port its config file carries (the client keeps it to itself).
    fn base(&self) -> Result<String, String> {
        let path = self.server.config().config_path();
        let text = std::fs::read_to_string(&path).map_err(|e| format!("{}: {e}", path.display()))?;
        let port = serde_json::from_str::<Value>(&text)
            .ok()
            .and_then(|v| v.get("port").and_then(Value::as_u64))
            .ok_or_else(|| format!("{}: no port", path.display()))?;
        Ok(format!("http://127.0.0.1:{port}"))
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
