//! VoxCPM2 (OpenBMB, MiniCPM-4 backbone, flow-matching) on the audio.cpp server: a tokenizer-free multilingual voice
//! that clones from a short reference and its transcript, rendered at 48 kHz mono. The server reads the standalone GGUF
//! (`voxcpm2-q8_0.gguf`) in place, on the build of the voicing device (`tts_backend`); dropping the model frees its
//! memory there. At the Rust layer it behaves like Audio8 — clone-or-own-voice, options, no streaming — so the dispatch
//! in `tts_host` reuses that path; only the engine id, the model file and the request options differ.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use acpp_server::{Backend, Server};
use serde_json::{Map, Value};

/// The folder of the weights inside the models root.
pub const DIR: &str = "voxcpm2";
pub const ENGINE: &str = "voxcpm2";
/// The single GGUF the server reads (the Q8_0 package of the audio.cpp GGUF collection).
pub const GGUF: &str = "voxcpm2-q8_0.gguf";

/// The longest wait for the answer of a phrase; the first one also waits for the model to load.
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

/// The options the engine takes: the sampling of the studio's request is not VoxCPM2's (temperature and top-k would be
/// refused as unknown), so only what the model spec names is sent, with its own flow-matching defaults.
pub fn request_options(requested: &Map<String, Value>, clone_with_text: bool) -> Map<String, Value> {
    let mut out = Map::new();
    if let Some(seed) = requested.get("seed") {
        out.insert("seed".into(), seed.clone());
    }
    if let Some(max) = requested.get("max_tokens").and_then(Value::as_u64).filter(|m| *m > 0) {
        out.insert("max_tokens".into(), serde_json::json!(max));
    }
    out.insert("num_inference_steps".into(), serde_json::json!(10));
    out.insert("guidance_scale".into(), serde_json::json!(2.0));
    out.insert("retry_badcase".into(), serde_json::json!(true));
    if clone_with_text {
        out.insert("ultimate_clone".into(), serde_json::json!(true));
    }
    out
}

/// VoxCPM2 on the audio.cpp server; dropping it frees its memory there.
pub struct Model {
    server: Arc<Server>,
    repo_root: PathBuf,
    rate: u32,
    cancel: AtomicBool,
}

impl Model {
    /// On the build of the voicing device chosen in the settings (`tts_backend`; «auto» — see [`crate::engines::acpp::build_for`]).
    pub fn load(repo_root: &Path, models_root: &Path) -> Result<Model, String> {
        let gguf = gguf(models_root);
        if !gguf.is_file() {
            return Err(t!("render-voxcpm-model-missing", path = gguf.display().to_string()));
        }
        let build = crate::engines::acpp::build_for(crate::engines::models::server_choice(models_root, "tts_backend"))?;
        let server = crate::engines::acpp::server(repo_root, models_root, build, crate::engines::acpp::VOXCPM2)?;
        let rate = server.speech_rate(crate::engines::acpp::VOXCPM2).map_err(|e| crate::engines::acpp::localize(&e))?;
        Ok(Model { server, repo_root: repo_root.to_path_buf(), rate, cancel: AtomicBool::new(false) })
    }

    pub fn backend(&self) -> Backend {
        self.server.config().backend
    }

    pub fn sample_rate(&self) -> u32 {
        self.rate
    }

    /// Stops the phrase being spoken at its next piece.
    pub fn cancel(&self) {
        self.cancel.store(true, Ordering::SeqCst);
    }

    /// One phrase, the whole audio in the answer, every piece handed to `piece` once it is ready. With a reference WAV
    /// and its transcript the model clones that voice (the reference as the continuation prompt, its best mode). A
    /// phrase the engine dropped is asked once more, as a restart would only reload the same weights.
    pub fn speak(&self, text: &str, lang: &str, reference: Option<&Path>, reference_text: Option<&str>, options: Map<String, Value>, piece: &mut dyn FnMut(&[f32])) -> Result<Vec<f32>, String> {
        if reference.is_none() {
            return Err(t!("render-voxcpm-needs-voice"));
        }
        let _speaking = crate::engines::acpp::one_at_a_time(crate::engines::acpp::backend_key(self.backend()));
        self.cancel.store(false, Ordering::SeqCst);
        let prepared = reference.map(|r| crate::engines::acpp::prepared_reference(&crate::engines::acpp::reference_cache(&self.repo_root), r)).transpose()?;
        let told = reference_text.filter(|t| !t.trim().is_empty());
        let mut body = serde_json::json!({
            "model": crate::engines::acpp::VOXCPM2,
            "input": text,
            "response_format": "wav",
        });
        if let Some(prepared) = &prepared {
            body["voice_ref"] = serde_json::json!({ "type": "path", "path": prepared.to_string_lossy() });
        }
        if let Some(told) = told {
            body["reference_text"] = serde_json::json!(told);
        }
        if let Some(lang) = Some(lang).filter(|l| !l.is_empty() && *l != "auto") {
            body["language"] = serde_json::json!(lang);
        }
        body["options"] = Value::Object(request_options(&options, told.is_some()));
        let url = format!("{}/v1/audio/speech", self.base()?);
        let mut attempt = 0;
        loop {
            attempt += 1;
            match self.ask(&url, &body) {
                Ok(samples) => {
                    piece(&samples);
                    return Ok(samples);
                }
                Err(e) => {
                    tracing::warn!("audiocpp_server dropped the VoxCPM2 phrase ({e}); attempt {attempt} of {ATTEMPTS}");
                    if attempt >= ATTEMPTS || self.server.check_alive().is_err() {
                        return Err(e);
                    }
                }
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
    fn ask(&self, url: &str, body: &Value) -> Result<Vec<f32>, String> {
        let client = reqwest::blocking::Client::builder()
            .no_proxy()
            .timeout(SPEECH_STALL * ATTEMPTS as u32)
            .build()
            .map_err(|e| format!("HTTP client: {e}"))?;
        let answer = client.post(url).json(body).send().map_err(|e| format!("audiocpp_server speech: {e}"))?;
        let status = answer.status();
        let bytes = answer.bytes().map_err(|e| format!("audiocpp_server stream: {e}"))?;
        if !status.is_success() {
            return Err(format!("audiocpp_server answered {status}: {}", String::from_utf8_lossy(&bytes[..bytes.len().min(300)])));
        }
        let mut file = tempfile::Builder::new().prefix("voxcpm-").suffix(".wav").tempfile().map_err(|e| e.to_string())?;
        std::io::Write::write_all(&mut file, &bytes).map_err(|e| e.to_string())?;
        let (samples, _) = crate::audio::wavio::read_mono_f32(file.path())?;
        Ok(samples)
    }
}

impl Drop for Model {
    fn drop(&mut self) {
        crate::engines::acpp::unload(&[crate::engines::acpp::VOXCPM2]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_gguf_lives_under_the_voxcpm_folder() {
        let root = Path::new("models_root");
        assert_eq!(dir(root), root.join("voxcpm2"));
        assert_eq!(gguf(root), root.join("voxcpm2").join("voxcpm2-q8_0.gguf"));
        assert!(!installed(root), "a bogus path holds no model file");
    }

    #[test]
    fn the_engine_gets_its_own_options_and_not_the_studio_sampling() {
        let requested = serde_json::json!({
            "temperature": 1.0, "top_k": 50, "top_p": 0.95, "max_tokens": 0, "seed": 7, "allow_incomplete_generation": true,
        });
        let opts = request_options(requested.as_object().unwrap(), false);
        assert_eq!(opts.get("seed"), Some(&serde_json::json!(7)));
        assert_eq!(opts.get("num_inference_steps"), Some(&serde_json::json!(10)));
        assert_eq!(opts.get("guidance_scale"), Some(&serde_json::json!(2.0)));
        assert!(!opts.contains_key("temperature") && !opts.contains_key("top_k"), "VoxCPM2 refuses the studio's sampling");
        assert!(!opts.contains_key("max_tokens"), "zero asks the model's own length");
        assert!(!opts.contains_key("ultimate_clone"), "no transcript, no ultimate clone");
        let cloned = request_options(requested.as_object().unwrap(), true);
        assert_eq!(cloned.get("ultimate_clone"), Some(&serde_json::json!(true)));
    }
}
