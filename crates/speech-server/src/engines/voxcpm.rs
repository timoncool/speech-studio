//! VoxCPM2 (OpenBMB, MiniCPM-4 backbone, flow-matching) on the audio.cpp server: a tokenizer-free multilingual voice
//! that clones from a short reference and its transcript, rendered at 48 kHz mono. The server reads the standalone GGUF
//! (`voxcpm2-q8_0.gguf`) in place, on the build of the voicing device (`tts_backend`); dropping the model frees its
//! memory there. At the Rust layer it behaves like Audio8 — clone-or-own-voice, options, no streaming — so the dispatch
//! in `tts_host` reuses that path; only the engine id, the model file and the request options differ.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use acpp_server::{asset::Build, Backend, ModelEntry};
use serde_json::{Map, Value};

use crate::engines::acpp::{self, TtsClient};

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

fn check_adapter(entry: &ModelEntry, expected: Option<&(PathBuf, f64)>) -> Result<(), String> {
    let options = &entry.session_options;
    let path = options.get("voxcpm2.lora");
    let scale = options.get("voxcpm2.lora_scale");
    let matches = match expected {
        Some((p, s)) => path == Some(&Value::String(p.display().to_string())) && scale.and_then(Value::as_f64) == Some(*s),
        None => path.is_none() && scale.is_none(),
    };
    if matches { Ok(()) } else { Err(t!("speech-fragment-edited")) }
}

/// VoxCPM2 on the audio.cpp server; dropping it frees its memory there.
pub struct Model {
    client: TtsClient,
    repo_root: PathBuf,
    cancel: AtomicBool,
}

impl Model {
    /// On the build of the voicing device chosen in the settings (`tts_backend`; «auto» — see [`crate::engines::acpp::build_for`]).
    pub(crate) fn load(repo_root: &Path, models_root: &Path, build: Build, adapter: Option<&(PathBuf, f64)>) -> Result<Model, String> {
        let gguf = gguf(models_root);
        if !gguf.is_file() {
            return Err(t!("render-voxcpm-model-missing", path = gguf.display().to_string()));
        }
        let (client, ()) = TtsClient::open_checked(repo_root, models_root, build, acpp::VOXCPM2, Some(&gguf),
            |entry| check_adapter(entry, adapter), |_| Ok(()))?;
        Ok(Model { client, repo_root: repo_root.to_path_buf(), cancel: AtomicBool::new(false) })
    }

    pub fn backend(&self) -> Backend {
        self.client.connection().backend()
    }

    pub fn sample_rate(&self) -> u32 {
        self.client.rate()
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
        self.cancel.store(false, Ordering::SeqCst);
        let speaking = acpp::one_at_a_time_or_cancel(acpp::backend_key(self.backend()), &self.cancel)?;
        let server = self.client.connection().under_gate(&speaking)?;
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
        let url = format!("{}/v1/audio/speech", acpp::loopback_base(&server)?);
        let mut attempt = 0;
        loop {
            if self.cancel.load(Ordering::SeqCst) {
                return Err(crate::jobs::CANCELLED.to_string());
            }
            attempt += 1;
            match acpp::request_wav(&url, &body, SPEECH_STALL * ATTEMPTS as u32, &self.cancel) {
                Err(e) if e == crate::jobs::CANCELLED => return Err(e),
                Ok(samples) => {
                    piece(&samples);
                    return Ok(samples);
                }
                Err(e) => {
                    tracing::warn!("audiocpp_server dropped the VoxCPM2 phrase ({e}); attempt {attempt} of {ATTEMPTS}");
                    if attempt >= ATTEMPTS || server.check_alive().is_err() {
                        return Err(e);
                    }
                }
            }
        }
    }


}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_server_entry_with_a_different_adapter_cannot_open_under_the_original_model_key() {
        let adapter = PathBuf::from("adapter");
        let mut model = ModelEntry {
            id: acpp::VOXCPM2.into(),
            family: "voxcpm2".into(),
            path: PathBuf::from("voxcpm.gguf"),
            task: "tts".into(),
            mode: acpp_server::Mode::Offline,
            load_options: Map::new(),
            session_options: serde_json::json!({
                "voxcpm2.lora": adapter.display().to_string(),
                "voxcpm2.lora_scale": 0.75
            }).as_object().unwrap().clone(),
            default_request_options: Map::new(),
            busy_timeout_ms: None,
            output_rate: Some(48_000),
        };
        assert!(check_adapter(&model, Some(&(adapter.clone(), 0.75))).is_ok());
        assert!(check_adapter(&model, Some(&(adapter.clone(), 1.0))).is_err());
        assert!(check_adapter(&model, None).is_err());
        model.session_options.clear();
        assert!(check_adapter(&model, None).is_ok());
        assert!(check_adapter(&model, Some(&(adapter, 0.75))).is_err());
    }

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
