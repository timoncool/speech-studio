//! Silero probabilities come from audio.cpp. Segmentation uses the shared frame grid.

use std::path::Path;

pub use dub_asr::vad::{speech, windows, VadConfig, FRAME, MAX_WINDOW_SECS, SR};

/// Скачаны ли модель разметки речи и движок, что её запускает.
pub fn installed(models_root: &Path) -> bool {
    missing(models_root).is_ok_and(|ids| ids.is_empty())
}

/// Missing weights and the server/runtime for the independent VAD stage.
pub fn missing(models_root: &Path) -> Result<Vec<String>, String> {
    super::asr::HelperPlan::new(models_root, "vad", &acpp_server::recognition::VAD)?.missing()
}

pub(crate) fn resolution_error(error: String) -> String {
    tracing::warn!(%error, "cannot resolve VAD");
    let reason = match error.as_str() {
        "selection_changed" | "device_missing" | "backend_unconfirmed" | "generation_changed" => error.as_str(),
        _ => "resolution_failed",
    };
    t!("asr-engine", error = format!("VAD: {reason}"))
}

/// Вероятность речи на каждый кадр в 32 мс (16 кГц моно).
pub fn probabilities(models_root: &Path, samples: &[f32]) -> Result<Vec<f32>, String> {
    let plan = super::asr::HelperPlan::new(models_root, "vad", &dub_asr::recognition::VAD)?;
    plan.probabilities(samples)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nothing_downloaded_is_not_installed() {
        let root = tempfile::tempdir().unwrap();
        let models = root.path().join("models");
        std::fs::create_dir(&models).unwrap();
        std::fs::write(models.join("active.json"), r#"{"vad_backend":"cpu"}"#).unwrap();
        assert_eq!(missing(&models).unwrap(), vec!["silero-vad".to_string(), super::super::acpp::component(acpp_server::asset::Build::for_this_mac().unwrap_or(acpp_server::asset::Build::Cpu)).to_string()]);
        assert!(!installed(&models));
    }

    #[test]
    fn eng_remove_conflicting_vad_device_is_not_a_missing_model() {
        let root = tempfile::tempdir().unwrap();
        let models = root.path().join("models");
        std::fs::create_dir(&models).unwrap();
        std::fs::write(models.join("active.json"), r#"{
            "vad_backend":"cpu",
            "device_selection":{"vad_backend":{"backend":"gpu","target":"wrong","indexed":true}}
        }"#).unwrap();
        assert_eq!(missing(&models).unwrap_err(), "selection_changed");
        assert!(!installed(&models));
        assert!(!resolution_error("private/models/invalid".into()).contains("private"));
    }

    #[test]
    #[ignore = "needs audio.cpp, Silero VAD and 16 kHz mono WAV: SPEECH_VAD_MODELS, SPEECH_VAD_IN"]
    fn probabilities_of_a_file_for_comparison_with_the_python_wrapper() {
        let var = |k: &str| std::path::PathBuf::from(std::env::var(k).unwrap());
        let (x, _) = crate::audio::wavio::read_mono_f32(&var("SPEECH_VAD_IN")).unwrap();
        let p = probabilities(&var("SPEECH_VAD_MODELS"), &x).unwrap();
        println!("PROBS {}", p.iter().map(|v| format!("{v:.5}")).collect::<Vec<_>>().join(","));
        println!("SPANS {:?}", speech(&p, x.len(), &VadConfig::default()));
    }
}
