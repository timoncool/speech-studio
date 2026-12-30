//! The language CrisperWhisper is told. A chosen language goes as its Whisper code; «auto» is the language VoxLingua107
//! hears in the first 30 s, as a Whisper code. A language Whisper does not know is an error naming it,
//! never English by default.

use crate::AcppError;

/// Whisper's languages (the `<|xx|>` tokens of CrisperWhisper 2.0's tokenizer, the same 100 as openai/whisper).
pub const WHISPER_LANGUAGES: &[&str] = &[
    "af", "am", "ar", "as", "az", "ba", "be", "bg", "bn", "bo", "br", "bs", "ca", "cs", "cy", "da", "de", "el", "en", "es", "et",
    "eu", "fa", "fi", "fo", "fr", "gl", "gu", "ha", "haw", "he", "hi", "hr", "ht", "hu", "hy", "id", "is", "it", "ja", "jw", "ka",
    "kk", "km", "kn", "ko", "la", "lb", "ln", "lo", "lt", "lv", "mg", "mi", "mk", "ml", "mn", "mr", "ms", "mt", "my", "ne", "nl",
    "nn", "no", "oc", "pa", "pl", "ps", "pt", "ro", "ru", "sa", "sd", "si", "sk", "sl", "sn", "so", "sq", "sr", "su", "sv", "sw",
    "ta", "te", "tg", "th", "tk", "tl", "tr", "tt", "uk", "ur", "uz", "vi", "yi", "yo", "yue", "zh",
];

/// VoxLingua107 languages Whisper has no token for, with the names the language-id model gives them.
const NOT_IN_WHISPER: &[(&str, &str)] = &[
    ("ab", "Abkhazian"),
    ("ceb", "Cebuano"),
    ("eo", "Esperanto"),
    ("gn", "Guarani"),
    ("gv", "Manx"),
    ("ia", "Interlingua"),
    ("sco", "Scots"),
    ("war", "Waray"),
];

/// The audio the language id listens to, at 16 kHz.
pub const LANGUAGE_ID_SECS: usize = 30;
pub const LANGUAGE_ID_MIN_SAMPLES: usize = 8_000;

pub fn language_head(pcm: &[f32], minimum_samples: usize) -> Result<&[f32], AcppError> {
    if pcm.len() < minimum_samples.max(LANGUAGE_ID_MIN_SAMPLES) {
        return Err(AcppError::Language("the recording is too short to hear its language: choose the source language".into()));
    }
    Ok(&pcm[..pcm.len().min(LANGUAGE_ID_SECS * 16_000)])
}

pub fn validate_ranking(ranked: &[(String, f32)]) -> Result<(), AcppError> {
    if ranked.is_empty() {
        return Err(AcppError::Language("the language id gave no language".into()));
    }
    for (i, (code, score)) in ranked.iter().enumerate() {
        if code.trim().is_empty() || !(0.0..=1.0).contains(score)
            || ranked[..i].iter().any(|(previous, p)| previous == code || p < score)
        {
            return Err(AcppError::Protocol("invalid language ranking".into()));
        }
    }
    Ok(())
}

/// The host keeps the detector's device and component leases while ranking the recording.
#[cfg(feature = "langid")]
pub fn heard_language(
    pcm: &[f32], minimum_samples: usize,
    detect: impl FnOnce(&[f32]) -> Result<Vec<(String, f32)>, String>,
) -> Result<&'static str, AcppError> {
    let ranked = detect(language_head(pcm, minimum_samples)?).map_err(AcppError::Language)?;
    validate_ranking(&ranked)?;
    whisper_code(&ranked[0].0)
}

/// A language code (VoxLingua107's, or a chosen one such as `pt-BR`) as Whisper's.
pub fn whisper_code(code: &str) -> Result<&'static str, AcppError> {
    let lower = code.trim().to_ascii_lowercase();
    let primary = lower.split(['-', '_']).next().unwrap_or("");
    let code = match primary {
        "iw" | "he" => "he",
        "jv" | "jw" => "jw",
        "fil" | "tl" => "tl",
        "nb" | "no" => "no",
        other => other,
    };
    if let Some((_, name)) = NOT_IN_WHISPER.iter().find(|(c, _)| *c == code) {
        return Err(AcppError::Language(format!("the recording is heard as {name}, which CrisperWhisper does not know: choose the source language")));
    }
    WHISPER_LANGUAGES
        .iter()
        .copied()
        .find(|c| *c == code)
        .ok_or_else(|| AcppError::Language(format!("the language «{code}» has no Whisper code: choose the source language")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(feature = "langid")]
    #[test]
    fn detection_bounds_audio_and_never_substitutes_the_runner_up() {
        assert!(heard_language(&[0.; 7999], 8000, |_| unreachable!()).is_err());
        assert!(heard_language(&[0.; 8000], 8000, |_| Ok(vec![])).is_err());
        assert!(heard_language(&[0.; 8000], 8000, |_| Err("offline".into())).is_err());
        let error = heard_language(&vec![0.; 480_001], 8000, |head| {
            assert_eq!(head.len(), 480_000);
            Ok(vec![("eo".into(), 0.8), ("en".into(), 0.2)])
        }).unwrap_err();
        assert!(error.to_string().contains("Esperanto"));
        assert_eq!(heard_language(&[0.; 8000], 8000, |_| Ok(vec![("iw".into(), 1.)])).unwrap(), "he");
        assert!(validate_ranking(&[("ru".into(), f32::NAN)]).is_err());
        assert!(validate_ranking(&[("ru".into(), 0.1), ("en".into(), 0.9)]).is_err());
    }

    #[test]
    fn voxlingua_codes_become_whisper_codes_or_a_named_error() {
        assert_eq!(whisper_code("ru").unwrap(), "ru");
        assert_eq!(whisper_code("pt-BR").unwrap(), "pt");
        assert_eq!(whisper_code("iw").unwrap(), "he");
        assert_eq!(whisper_code("jw").unwrap(), "jw");
        assert_eq!(whisper_code("haw").unwrap(), "haw");
        assert!(whisper_code("eo").unwrap_err().to_string().contains("Esperanto"));
        assert!(whisper_code("xx").is_err());
        let vox = "ab af am ar as az ba be bg bn bo br bs ca ceb cs cy da de el en eo es et eu fa fi fo fr gl gn gu gv ha haw hi hr ht hu hy ia id is it iw ja jw ka kk km kn ko la lb ln lo lt lv mg mi mk ml mn mr ms mt my ne nl nn no oc pa pl ps pt ro ru sa sco sd si sk sl sn so sq sr su sv sw ta te tg th tk tl tr tt uk ur uz vi war yi yo zh";
        let (ok, refused): (Vec<&str>, Vec<&str>) = vox.split(' ').partition(|c| whisper_code(c).is_ok());
        assert_eq!((ok.len(), refused.len()), (99, 8), "{refused:?}");
    }
}
