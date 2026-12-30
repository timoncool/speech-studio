//! Stable recognition ids, quantized weights and route bindings. Runtime and
//! device selection are owned by the audio.cpp server plan.

pub use dub_asr::recognition::{chosen, knows, model, Model};
#[cfg(test)]
pub use dub_asr::recognition::MODELS;

pub(crate) fn recognition_member(id: &str) -> Result<(&'static str, String), String> {
    let model = model(id).ok_or("unsupported_model")?;
    Ok((model.component, format!("models/{}/{}", model.dir, model.file)))
}

pub(crate) fn recognise(
    bound: super::profiles::slots::Bound<'_, super::profiles::slots::Asr>,
    routes: &[serde_json::Value], input: super::profiles::slots::Recognition,
) -> Result<super::profiles::slots::Transcript, String> {
    let result = bound.run(routes, input, &crate::jobs::cancelled)?;
    if result.detected_language.as_ref().is_some_and(|lang| lang.trim().is_empty() || lang == "auto") {
        return Err("invalid_language".into());
    }
    Ok(result)
}



#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_settings_name_their_model() {
        assert_eq!(chosen("", None).unwrap().id, "parakeet-v3");
        assert_eq!(chosen("parakeet", Some("ultra-int8")).unwrap().id, "parakeet-ultra");
        assert_eq!(chosen("parakeet", Some("int8")).unwrap().id, "parakeet-v3");
        assert_eq!(chosen("nemotron", None).unwrap().id, "nemotron");
        assert!(chosen("whisper", None).is_none());
    }
}
