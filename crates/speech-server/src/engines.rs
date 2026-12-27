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
    speech_engines::catalog::get(id).map(audio8_voice_requirement)
}

pub fn all() -> Vec<Engine> {
    speech_engines::catalog::all().into_iter().map(audio8_voice_requirement).collect()
}

pub(crate) mod acpp;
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
pub(crate) mod voxcpm;
pub(crate) mod vad;

/// Движки для окна: у Higgs, Drama 3, Supertonic, Audio8 и Qwen3-TTS — почему они здесь не пойдут (видеокарта или
/// нескачанные файлы).
pub fn for_window(models_root: &std::path::Path) -> Vec<Engine> {
    let mut all = all();
    for e in all.iter_mut() {
        if e.id == "higgs" && !crate::engines::acpp::higgs_gguf(models_root).is_file() {
            e.unavailable = Some(t!("render-higgs-model-missing", path = crate::engines::acpp::higgs_gguf(models_root).display().to_string()));
        } else if e.id == crate::engines::models::DRAMA_TTS {
            e.unavailable = crate::engines::models::drama_unavailable(models_root).or_else(|| (!crate::engines::models::drama_installed(models_root)).then(|| t!("render-drama-missing")));
        } else if e.id == crate::engines::supertonic::ENGINE && !crate::engines::supertonic::installed(models_root) {
            e.unavailable = Some(t!("render-supertonic-missing"));
        } else if e.id == crate::engines::audio8::ENGINE && !crate::engines::audio8::installed(models_root) {
            e.unavailable = Some(t!("render-audio8-missing"));
        } else if e.id == speech_engines::voxcpm::ENGINE && !speech_engines::voxcpm::installed(models_root) {
            e.unavailable = Some(t!("render-voxcpm-missing"));
        } else if e.id == crate::engines::qwen_tts::ENGINE && !crate::engines::qwen_tts::installed(models_root, &crate::engines::models::qwen_quant(models_root), false, false) {
            e.unavailable = Some(t!("render-qwen-missing"));
        } else if e.id == crate::engines::qwen_tts::ENGINE_STRESS && !crate::engines::qwen_tts::installed(models_root, &crate::engines::models::qwen_quant(models_root), true, true) {
            e.unavailable = Some(t!("render-qwen-stress-missing"));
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
}
