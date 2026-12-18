//! Капабилити-манифест движков синтеза: каталог (`speech_engines::catalog` — типы, описания движков, `get`, `all`,
//! `supports`) и студийные надстройки — почему движок недоступен на этой машине и дефолты выборки для повтора.

pub use speech_engines::catalog::*;

/// The Realistic-Air package of this engine build cannot speak in its own voice: a phrase without a reference is
/// dropped before its first piece, so the studio presents Audio8 as needing a library voice like Drama 3 does.
fn audio8_voice_requirement(mut engine: Engine) -> Engine {
    if engine.id == audio8::ENGINE {
        engine.needs_voice = true;
    }
    engine
}

pub fn get(id: &str) -> Option<Engine> {
    if id == voxcpm::ENGINE {
        Some(voxcpm())
    } else {
        speech_engines::catalog::get(id).map(audio8_voice_requirement)
    }
}

pub fn all() -> Vec<Engine> {
    let mut engines: Vec<_> = speech_engines::catalog::all().into_iter().map(audio8_voice_requirement).collect();
    engines.push(voxcpm());
    engines
}

pub(crate) mod acpp;
pub(crate) mod audio_jev;
pub(crate) mod asr;
pub(crate) mod audio8;
pub(crate) mod denoise;
pub(crate) mod hw;
pub(crate) mod models;
pub(crate) mod presets;
pub(crate) mod qwen_tts;
pub(crate) mod supertonic;
pub(crate) mod stress;
pub(crate) mod tcpp_asr;
pub(crate) mod tts_host;
pub(crate) mod vad;
pub(crate) mod voxcpm;

/// VoxCPM2 has no entry in the shared engine catalogue yet; keep the fork's local voice engine visible to the studio.
pub fn voxcpm() -> Engine {
    Engine {
        id: voxcpm::ENGINE,
        name: "VoxCPM2",
        languages: &[
            "ar", "my", "zh", "da", "nl", "en", "fi", "fr", "de", "el", "he", "hi", "id", "it", "ja",
            "km", "ko", "lo", "ms", "no", "pl", "pt", "ru", "es", "sw", "sv", "tl", "th", "tr", "vi",
        ],
        params: vec![ParamSpec { key: "max_tokens", kind: "int", min: 0.0, max: MAX_TOKENS_LIMIT as f64, step: 64.0, default: 0.0 }],
        seed_modes: &["random", "fixed", "inc", "dec"],
        tag_format: "",
        tags: Vec::new(),
        sentence_tags: &[],
        glued_tags: &[],
        clone: "ref_text",
        continuation: false,
        streaming: false,
        deterministic_seed: true,
        max_chars: 200,
        reads: Reads { stress: false, yo: true, phonemes: false, accent: false },
        direction: false,
        direction_presets_only: false,
        presets: Vec::new(),
        needs_voice: true,
        ref_text_required: false,
        ref_max_secs: None,
        unavailable: None,
    }
}

/// Движки для окна: у Higgs, Drama 3, Supertonic, Audio8 и Qwen3-TTS — почему они здесь не пойдут (видеокарта или
/// нескачанные файлы).
pub fn for_window(models_root: &std::path::Path) -> Vec<Engine> {
    let mut all = all();
    for e in all.iter_mut() {
        if e.id == "higgs" {
            let gguf = acpp::higgs_gguf(models_root);
            e.unavailable = match models::higgs_custom_chosen(models_root) {
                Some(path) if models::higgs_custom(models_root).is_none() => Some(t!("render-higgs-model-custom-missing", path = path)),
                _ if !gguf.is_file() => Some(t!("render-higgs-model-missing", path = gguf.display().to_string())),
                _ => None,
            };
        } else if e.id == crate::engines::models::DRAMA_TTS {
            e.unavailable = crate::engines::models::drama_unavailable(models_root).or_else(|| (!crate::engines::models::drama_installed(models_root)).then(|| t!("render-drama-missing")));
        } else if e.id == crate::engines::supertonic::ENGINE && !crate::engines::supertonic::installed(models_root) {
            e.unavailable = Some(t!("render-supertonic-missing"));
        } else if e.id == crate::engines::audio8::ENGINE && !crate::engines::audio8::installed(models_root) {
            e.unavailable = Some(t!("render-audio8-missing"));
        } else if e.id == crate::engines::qwen_tts::ENGINE && !crate::engines::qwen_tts::installed(models_root, &crate::engines::models::qwen_quant(models_root), false, false) {
            e.unavailable = Some(t!("render-qwen-missing"));
        } else if e.id == crate::engines::qwen_tts::ENGINE_STRESS && !crate::engines::qwen_tts::installed(models_root, &crate::engines::models::qwen_quant(models_root), true, true) {
            e.unavailable = Some(t!("render-qwen-stress-missing"));
        } else if e.id == voxcpm::ENGINE {
            if !voxcpm::installed(models_root) {
                e.unavailable = Some(t!("render-voxcpm-missing"));
            } else if let Some(path) = models::voxcpm_lora_chosen(models_root) {
                if models::voxcpm_lora(models_root).is_none() {
                    e.unavailable = Some(t!("render-voxcpm-lora-missing", path = path));
                }
            }
        }
    }
    all
}

/// Рекомендуемые дефолты движка для повтора: `params` с температурой, top_k и top_p из его `ParamSpec`-дефолтов
/// (остальное — как у пользователя). После дефектного дубля `synth` повторяет на них, потому что на совсем низкой
/// температуре движок уходит за конец фразы.
pub fn recommended_sampling(id: &str, params: &tts_host::Params) -> tts_host::Params {
    let specs = get(id).map(|e| e.params).unwrap_or_default();
    let def = |key: &str, fallback: f64| specs.iter().find(|s| s.key == key).map_or(fallback, |s| s.default);
    tts_host::Params {
        temperature: def("temperature", params.temperature),
        top_k: def("top_k", f64::from(params.top_k)).round() as u32,
        top_p: def("top_p", params.top_p),
        ..params.clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn higgs_reads_russian_but_not_japanese() {
        let h = higgs();
        assert_eq!(h.languages.len(), 100);
        assert!(supports(&h, "ru") && supports(&h, "auto") && !supports(&h, "ja"));
    }

    #[test]
    fn audio8_needs_a_library_voice_in_this_engine_build() {
        assert!(get(audio8::ENGINE).expect("audio8 is in the catalogue").needs_voice);
        assert!(all().iter().find(|e| e.id == audio8::ENGINE).expect("audio8 is in all()").needs_voice);
    }

    #[test]
    fn fork_voxcpm2_engine_is_listed_once_and_unavailable_without_its_model() {
        let engines = all();
        assert_eq!(engines.iter().filter(|engine| engine.id == voxcpm::ENGINE).count(), 1);
        assert!(get(voxcpm::ENGINE).expect("fork engine").needs_voice);
        let root = tempfile::tempdir().unwrap();
        let unavailable = for_window(root.path()).into_iter().find(|engine| engine.id == voxcpm::ENGINE).unwrap();
        assert!(unavailable.unavailable.is_some());
    }
}

#[cfg(test)]
mod lifecycle_tests;
