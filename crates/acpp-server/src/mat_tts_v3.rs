use crate::config::MAT_REVISION;
use crate::{AcppError, Mode, ModelEntry, SpeechRequest, VoiceRef};
use serde_json::{json, Value};
use std::time::Duration;

pub(crate) const FAMILY: &str = "mat_tts_v3";

pub(crate) fn revision(entry: &ModelEntry) -> Result<&str, AcppError> {
    let git = entry.session_options.get(MAT_REVISION).and_then(Value::as_str)
        .ok_or_else(|| AcppError::Protocol("missing Mat-TTS server revision".into()))?;
    if !(7..=40).contains(&git.len()) || !git.bytes().all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
        || ["b257ecbf", "6d6cb6a5", "9ffd5b13", "31cb1a4a"].iter()
            .any(|old| git.starts_with(old) || old.starts_with(git))
        || entry.id.trim().is_empty() || entry.path.as_os_str().is_empty()
        || entry.task != "tts" || entry.mode != Mode::Streaming || entry.output_rate != Some(24_000)
        || !entry.load_options.is_empty() || entry.session_options.len() != 1
        || !entry.default_request_options.is_empty()
    {
        return Err(AcppError::Protocol(format!("invalid Mat-TTS profile or unsupported server revision {git}")));
    }
    Ok(git)
}

pub(crate) fn check_build(models: &[ModelEntry], health: &Value) -> Result<(), AcppError> {
    for model in models.iter().filter(|m| m.family == FAMILY) {
        let expected = revision(model)?;
        if health["status"] != "ok" || health["git"] != expected
            || !health["version"].as_str().is_some_and(|v| !v.trim().is_empty())
        {
            return Err(AcppError::Protocol(format!(
                "Mat-TTS requires server {expected}, got {} ({})", health["git"], health["version"]
            )));
        }
    }
    Ok(())
}

impl SpeechRequest {
    /// Russian text with optional manual stresses. Context and voice belong to this phrase only.
    pub fn mat_tts_v3(model: &str, input: &str, seed: u64, voice_ref: Option<VoiceRef>, stall: Duration) -> Result<Self, AcppError> {
        let request = Self {
            model: model.into(),
            input: input.into(),
            voice_ref,
            reference_text: None,
            language: Some("ru".into()),
            options: [("seed".into(), json!(seed))].into_iter().collect(),
            stall,
        };
        request.validate_mat_tts_v3()?;
        Ok(request)
    }

    pub(crate) fn validate_mat_tts_v3(&self) -> Result<(), AcppError> {
        if self.language.as_deref() != Some("ru") {
            return Err(AcppError::Language("Mat-TTS v3 requires ru".into()));
        }
        if self.model.trim().is_empty() || self.input.trim().is_empty() || self.reference_text.is_some()
            || self.stall.is_zero()
        {
            return Err(AcppError::Protocol("invalid Mat-TTS model, input, reference_text or timeout".into()));
        }
        match &self.voice_ref {
            Some(VoiceRef::Path(path)) if path.as_os_str().is_empty() || path.to_str().is_none() =>
                return Err(AcppError::Protocol("invalid Mat-TTS voice path".into())),
            Some(VoiceRef::Wav(data)) if data.is_empty() || data.len() > 5 * 1024 * 1024 =>
                return Err(AcppError::Protocol("invalid Mat-TTS inline WAV size".into())),
            _ => {}
        }
        for (name, value) in &self.options {
            let valid = match name.as_str() {
                "seed" => value.as_i64().is_some_and(|seed| seed >= 0),
                "gender" => matches!(value.as_str(), Some("any" | "male" | "female")),
                "emotion" => matches!(value.as_str(), Some("neutral" | "happy" | "angry" | "sad" | "surprised" | "fear" | "ironic" | "disgust")),
                "style" => matches!(value.as_str(), Some("normal" | "whisper" | "shout" | "cheerful" | "calm" | "tense" | "sarcastic" | "tender")),
                "prev_text" => value.is_string(),
                "ref_mode" => matches!(value.as_str(), Some("auto" | "speaker_only" | "always_ref")),
                _ => false,
            };
            if !valid {
                return Err(AcppError::Protocol(format!("invalid Mat-TTS option {name}")));
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod mat3_dub {
    use super::*;
    use std::path::Path;

    #[test]
    fn registry_identity_pins_the_build_without_sending_engine_options() {
        let entry = |git| ModelEntry::mat_tts_v3("mat", Path::new("package"), git);
        for git in ["", "dev", "b257ecbf", "6d6cb6a5"] {
            assert!(entry(git).is_err());
        }
        let model = entry("1234abcd").unwrap();
        assert_ne!(model, entry("1234abce").unwrap());
        assert_eq!(model.output_rate, Some(24_000));
        assert_eq!(json!(model), json!({
            "id":"mat", "family":"mat_tts_v3", "path":"package", "task":"tts", "mode":"streaming"
        }));
        let models = [model];
        let mut health = json!({"status":"ok","version":"dev","git":"1234abcd"});
        check_build(&models, &health).unwrap();
        health["git"] = json!("1234abce");
        assert!(check_build(&models, &health).is_err());
        assert!(check_build(&models, &Value::Null).is_err());
    }

    #[test]
    fn only_russian_and_model_spec_options() {
        let mut req = SpeechRequest::mat_tts_v3("mat", "Привет.", 42, None, Duration::from_secs(2)).unwrap();
        req.options.extend(json!({"gender":"female","emotion":"ironic","style":"calm",
            "prev_text":"Вчера.","ref_mode":"auto"}).as_object().unwrap().clone());
        req.validate_mat_tts_v3().unwrap();
        for (key, bad) in [
            ("seed", json!(-1)), ("seed", json!(u64::MAX)), ("seed", json!("42")),
            ("gender", json!("other")), ("emotion", json!("calm")), ("style", json!("happy")),
            ("prev_text", json!(true)), ("ref_mode", json!("clone")), ("temperature", json!(0.8)),
        ] {
            let mut invalid = req.clone();
            invalid.options.insert(key.into(), bad);
            assert!(invalid.validate_mat_tts_v3().is_err(), "{key}");
        }
        req.reference_text = Some("Текст".into());
        assert!(req.validate_mat_tts_v3().is_err());
        req.reference_text = None;
        req.language = Some("en".into());
        assert!(matches!(req.validate_mat_tts_v3(), Err(AcppError::Language(_))));
    }
}
