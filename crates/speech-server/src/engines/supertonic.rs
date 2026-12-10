//! Supertonic 3 (Supertone) on the audio.cpp server: four graphs — duration, text encoder, flow-matching vector
//! estimator, vocoder — ten preset voices, 31 languages, no cloning. The server reads the installed
//! askurios8/supertonic-3-int8 folder (weight-only int8 ONNX) as it is, on the build of the voicing device.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use acpp_server::asset::Build;
use acpp_server::{Backend, Server, SpeechRequest};
use serde_json::{json, Map, Value};

/// The folder of the weights inside the models root.
pub const DIR: &str = "supertonic3";
pub const ENGINE: &str = "supertonic";
/// The preset voices, as the voice style files are named.
pub const VOICES: &[&str] = &["F1", "F2", "F3", "F4", "F5", "M1", "M2", "M3", "M4", "M5"];
/// The voices as Supertone describes them (`supertonic-py/docs/voices.md`): character, then what each suits.
pub const VOICE_DESCRIPTIONS: [(&str, &str); 10] = [
    ("F1", "Calm female voice with a slightly low tone; steady and composed. Customer service, guided instructions, meditative content, professional narration."),
    ("F2", "Bright, cheerful female voice; lively, playful and youthful. Youth content, playful ads, social media videos, character voices."),
    ("F3", "Clear, professional announcer-style female voice; articulate and broadcast-ready. Commercials, documentaries, news-style narration."),
    ("F4", "Crisp, confident female voice; distinct and expressive with strong delivery. Business explainers, training videos, product announcements."),
    ("F5", "Kind, gentle female voice; soft-spoken, calm and soothing. Audiobooks, supportive messages, wellness content, empathetic narration."),
    ("M1", "Lively, upbeat male voice with confident energy and a clear tone. Promotional videos, upbeat explainers, general narration."),
    ("M2", "Deep, robust male voice; calm, composed and serious. Corporate content, serious announcements, documentaries."),
    ("M3", "Polished, authoritative male voice; confident and trustworthy. Business presentations, leadership messages, high-trust narration."),
    ("M4", "Soft, neutral-toned male voice; gentle, youthful and friendly. Educational content, friendly explainers, onboarding guides."),
    ("M5", "Warm, soft-spoken male voice; calm and soothing, a natural storyteller. Audiobooks, bedtime stories, reflective narration."),
];
pub const LANGS: &[&str] = &[
    "en", "ko", "ja", "ar", "bg", "cs", "da", "de", "el", "es", "et", "fi", "fr", "hi", "hr", "hu", "id", "it", "lt", "lv", "nl", "pl",
    "pt", "ro", "ru", "sk", "sl", "sv", "tr", "uk", "vi",
];
/// Denoising steps and speed of the official runtime's defaults.
pub const DEFAULT_STEPS: u32 = 8;
pub const DEFAULT_SPEED: f64 = 1.05;
/// Characters the model takes at once (the official chunk length outside Korean and Japanese).
pub const MAX_CHARS: usize = 300;
/// The longest wait for the phrase; the first one also waits for the model to load.
const SPEECH_STALL: Duration = Duration::from_secs(120);

/// Supertonic 3 on the audio.cpp server, which reads the installed folder as it is; dropping it frees its memory there.
pub struct Model {
    server: Arc<Server>,
    rate: u32,
    build: Build,
    cancel: AtomicBool,
}

pub fn dir(models_root: &Path) -> PathBuf {
    models_root.join(DIR)
}

pub fn installed(models_root: &Path) -> bool {
    let d = dir(models_root);
    ["duration_predictor", "text_encoder", "vector_estimator", "vocoder"].iter().all(|g| d.join("onnx").join(format!("{g}.onnx")).is_file())
        && VOICES.iter().all(|v| d.join("voice_styles").join(format!("{v}.json")).is_file())
}

/// The model's request options: the preset voice, the flow steps, the speech speed and the noise seed. The model's
/// seed is a u32, so the take's seed goes as its low 32 bits.
fn request_options(voice: &str, steps: u32, speed: f64, seed: u64) -> Map<String, Value> {
    let mut options = Map::new();
    options.insert("voice_id".into(), json!(voice));
    options.insert("num_inference_steps".into(), json!(steps.max(1)));
    options.insert("speed".into(), json!(speed));
    options.insert("seed".into(), json!((seed as u32).to_string()));
    options
}

impl Model {
    /// On the build of the voicing device chosen in the settings (`tts_backend`; «auto» — see `acpp::build_for`).
    pub fn load(repo_root: &Path, models_root: &Path) -> Result<Model, String> {
        let build = crate::engines::acpp::build_for(crate::engines::models::server_choice(models_root, "tts_backend"))?;
        let server = crate::engines::acpp::server(repo_root, models_root, build, crate::engines::acpp::SUPERTONIC)?;
        let rate = server.speech_rate(crate::engines::acpp::SUPERTONIC).map_err(|e| crate::engines::acpp::localize(&e))?;
        Ok(Model { server, rate, build, cancel: AtomicBool::new(false) })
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

    /// Speaks one phrase (up to `MAX_CHARS`) in a preset voice; the same `seed` gives the same take.
    pub fn speak(&self, text: &str, lang: &str, voice: &str, steps: u32, speed: f64, seed: u64) -> Result<Vec<f32>, String> {
        if !VOICES.contains(&voice) {
            return Err(format!("supertonic: no voice {voice}; the voices are {}", VOICES.join(", ")));
        }
        // A cancel that arrives while the gate is held by another request must not be thrown away when the gate opens.
        self.cancel.store(false, Ordering::SeqCst);
        let _speaking = crate::engines::acpp::one_at_a_time_or_cancel(crate::engines::acpp::backend_key(self.build.backend()), &self.cancel)?;
        let req = SpeechRequest {
            model: crate::engines::acpp::SUPERTONIC.to_string(),
            input: text.chars().filter(|c| !is_emoji(*c)).collect(),
            voice_ref: None,
            reference_text: None,
            language: Some(if LANGS.contains(&lang) { lang } else { "na" }.to_string()),
            options: request_options(voice, steps, speed, seed),
            stall: SPEECH_STALL,
        };
        self.server.speech(&req, &self.cancel).map(|s| s.samples).map_err(|e| crate::engines::acpp::localize(&e))
    }
}

/// The emoji the official text clean-up drops; the server's clean-up keeps them, and the model has no tokens for them.
fn is_emoji(c: char) -> bool {
    matches!(c as u32, 0x1F600..=0x1F64F | 0x1F300..=0x1F5FF | 0x1F680..=0x1F6FF | 0x1F700..=0x1F77F | 0x1F780..=0x1F7FF | 0x1F800..=0x1F8FF | 0x1F900..=0x1F9FF | 0x1FA00..=0x1FA6F | 0x1FA70..=0x1FAFF | 0x2600..=0x26FF | 0x2700..=0x27BF | 0x1F1E6..=0x1F1FF)
}

impl Drop for Model {
    fn drop(&mut self) {
        // Supertonic is in the configuration of every build's server, but only the one it was loaded on carries its
        // weights: unloading it everywhere would wait for another stage's gate while tts_host holds the model swap.
        crate::engines::acpp::defer_unload(self.server.clone(), &[crate::engines::acpp::SUPERTONIC]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_request_names_the_voice_steps_speed_and_seed_as_the_model_reads_them() {
        let options = request_options("F1", 0, 1.05, u64::MAX);
        assert_eq!(options["voice_id"], json!("F1"));
        assert_eq!(options["num_inference_steps"], json!(1));
        assert_eq!(options["speed"], json!(1.05));
        assert_eq!(options["seed"], json!("4294967295"), "the model reads a u32 seed");
    }
}
