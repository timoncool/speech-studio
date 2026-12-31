//! Капабилити-манифест движков синтеза — данные, из которых окно строит контролы, а синтез проверяет запрос до
//! запуска: языки (из карточки модели), параметры с типом, диапазоном и умолчанием, режимы сида, теги экспрессии,
//! вид клона, продолжение, стриминг, что из разметки текста движок читает.
//!
//! The window-side checks (why an engine is unavailable on this machine) and the sampling defaults stay in the
//! studio; everything here is data the studio and the companion both read.

use serde::Serialize;

#[derive(Serialize, Clone, Debug)]
pub struct ParamSpec {
    pub key: &'static str,
    /// `float` или `int`.
    pub kind: &'static str,
    pub min: f64,
    pub max: f64,
    pub step: f64,
    pub default: f64,
}

#[derive(Serialize, Clone, Debug)]
pub struct Reads {
    /// Для ru: движок читает U+0301 после гласной. При false адаптер снимает обе формы ударения.
    pub stress: bool,
    pub yo: bool,
    pub phonemes: bool,
    pub accent: bool,
}

#[derive(Serialize, Clone, Debug)]
pub struct Engine {
    pub id: &'static str,
    pub name: &'static str,
    pub languages: &'static [&'static str],
    pub params: Vec<ParamSpec>,
    pub seed_modes: &'static [&'static str],
    pub tag_format: &'static str,
    pub tags: Vec<(&'static str, &'static [&'static str])>,
    /// Категории и значения тегов, что ставятся в начало предложения; остальные — по месту.
    pub sentence_tags: &'static [&'static str],
    /// Категории тегов, за которыми вплотную, без пробела, идёт звукоподражание: `<|sfx:laughter|>Ха-ха,`.
    pub glued_tags: &'static [&'static str],
    /// `ref_text` — реф и его транскрипт; `timbre` — только тембр; `none` — только свои голоса (`presets`).
    pub clone: &'static str,
    pub continuation: bool,
    pub streaming: bool,
    pub deterministic_seed: bool,
    /// Сколько знаков блока движок берёт за раз; длиннее — режется на фразы.
    pub max_chars: usize,
    pub reads: Reads,
    /// Указание блока («как сказать») доходит до движка: у Drama 3 — стилевой приставкой строки, у Qwen3-TTS — указанием
    /// голосам модели, у облаков — стилем. Higgs и Supertonic его не читают.
    pub direction: bool,
    /// Указание доходит только с голосами самого движка (`presets`): Qwen3-TTS CustomVoice берёт `instruct`, клон Base — нет.
    pub direction_presets_only: bool,
    /// Голоса самого движка: у движка без клона голос блока — один из них.
    pub presets: Vec<Preset>,
    /// Без голоса из библиотеки не говорит: своих голосов нет, базового голоса тоже.
    pub needs_voice: bool,
    /// Клонирует только по рефу с его текстом: без текста рефа голос не повторит.
    pub ref_text_required: bool,
    /// Свой предел длины рефа, секунды, ниже общей настройки `higgs_ref_secs`; None — общая настройка.
    pub ref_max_secs: Option<f64>,
    /// Почему движок на этой машине не пойдёт (видеокарта, файлы); None — доступен.
    pub unavailable: Option<String>,
}

/// A voice the engine carries: its id, the name it is shown by, `female` or `male`, its native language (empty — any) and
/// the maker's description of it.
#[derive(Serialize, Clone, Debug)]
pub struct Preset {
    pub id: &'static str,
    pub name: &'static str,
    pub gender: &'static str,
    pub native: &'static str,
    pub description: &'static str,
}

/// Папка весов Drama 3 (apiplant/drama-q4) в каталоге моделей и id движка в проекте.
pub const DRAMA_TTS: &str = "drama3";

/// Языки Higgs Audio v3 — список `language` карточки `bosonai/higgs-audio-v3-tts-4b`.
const HIGGS_LANGS: &[&str] = &[
    "af", "ar", "as", "ast", "az", "ba", "be", "bg", "bn", "bs", "ca", "ceb", "ckb", "cs", "cy", "da", "de", "el", "en", "eo", "es",
    "et", "eu", "fa", "fi", "fr", "ga", "gl", "gu", "ha", "he", "hi", "hr", "ht", "hu", "hy", "id", "is", "it", "jv", "ka", "kab",
    "kam", "kea", "kk", "kn", "ko", "ky", "la", "lb", "lg", "ln", "lt", "luo", "lv", "mhr", "mi", "mk", "ml", "mn", "mr", "ms",
    "mt", "ne", "nl", "no", "nso", "ny", "oc", "om", "pa", "pl", "ps", "pt", "ro", "ru", "rw", "sd", "sk", "sl", "sn", "so",
    "sq", "sr", "sv", "sw", "ta", "te", "tg", "tl", "tr", "ug", "uk", "umb", "ur", "uz", "vi", "xh", "zh", "zu",
];

pub const MAX_TOKENS_LIMIT: u32 = 4096;

pub fn higgs() -> Engine {
    Engine {
        id: "higgs",
        name: "Higgs Audio v3",
        languages: HIGGS_LANGS,
        // defaults as audio.cpp recommends for Higgs v3 (model_specs/higgs_audio_tts.json): temperature 0.8,
        // top_k 30, top_p 0.8 (plus its own repetition penalty 1.1) — the engine running the voice, not the Python one.
        params: vec![
            ParamSpec { key: "temperature", kind: "float", min: 0.05, max: 2.0, step: 0.05, default: 0.8 },
            ParamSpec { key: "top_k", kind: "int", min: 1.0, max: 500.0, step: 1.0, default: 30.0 },
            ParamSpec { key: "top_p", kind: "float", min: 0.05, max: 1.0, step: 0.01, default: 0.8 },
            ParamSpec { key: "max_tokens", kind: "int", min: 0.0, max: MAX_TOKENS_LIMIT as f64, step: 64.0, default: 0.0 },
        ],
        seed_modes: &["random", "fixed", "inc", "dec"],
        tag_format: "<|{category}:{value}|>",
        tags: speech_text::adapter::HIGGS_TAGS.to_vec(),
        sentence_tags: speech_text::adapter::HIGGS_SENTENCE_TAGS,
        glued_tags: &["sfx"],
        clone: "ref_text",
        continuation: true,
        streaming: true,
        deterministic_seed: true,
        max_chars: 400,
        reads: Reads { stress: false, yo: true, phonemes: false, accent: false },
        direction: false,
        direction_presets_only: false,
        presets: Vec::new(),
        needs_voice: false,
        ref_text_required: false,
        ref_max_secs: None,
        unavailable: None,
    }
}


pub const MAT3: &str = "mat-tts-v3";

pub fn mat3() -> Engine {
    Engine {
        id: MAT3,
        name: "Mat-TTS v3",
        languages: &["ru"],
        params: Vec::new(),
        seed_modes: &["random", "fixed", "inc", "dec"],
        tag_format: "",
        tags: Vec::new(),
        sentence_tags: &[],
        glued_tags: &[],
        clone: "timbre",
        continuation: false,
        streaming: true,
        deterministic_seed: true,
        max_chars: 200,
        reads: Reads { stress: true, yo: true, phonemes: false, accent: false },
        direction: false,
        direction_presets_only: false,
        presets: Vec::new(),
        needs_voice: false,
        ref_text_required: false,
        ref_max_secs: None,
        unavailable: None,
    }
}

/// Языки файнтюна Audio8 Realistic-Air (карточка Edge0/Audio8-TTS-Realistic-Air: 23 языка, русский есть); прочее — авто.
const AUDIO8_LANGS: &[&str] = &["ru", "en", "zh", "ja", "ko", "de", "fr", "es", "it", "pt", "pl", "nl", "ar", "fi", "hi", "id", "ms", "no", "sv", "th", "tr", "vi", "yue"];

/// Audio8 TTS: компактный мультиязычный голос с zero-shot клоном по рефу и его тексту; без рефа говорит своим.
/// Теги экспрессии не читает; параметры выборки — по карточке Realistic-Air (temperature 0.8, top_k 50, top_p 0.95).
/// Русские ударения модель ставит сама: со знаком U+0301 после гласной она читает хуже, чем без разметки.
pub fn audio8() -> Engine {
    Engine {
        id: crate::audio8::ENGINE,
        name: "Audio8 TTS",
        languages: AUDIO8_LANGS,
        params: vec![
            ParamSpec { key: "temperature", kind: "float", min: 0.05, max: 2.0, step: 0.05, default: 0.8 },
            ParamSpec { key: "top_k", kind: "int", min: 1.0, max: 500.0, step: 1.0, default: 50.0 },
            ParamSpec { key: "top_p", kind: "float", min: 0.05, max: 1.0, step: 0.01, default: 0.95 },
            ParamSpec { key: "max_tokens", kind: "int", min: 0.0, max: MAX_TOKENS_LIMIT as f64, step: 64.0, default: 0.0 },
        ],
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
        needs_voice: false,
        ref_text_required: true,
        ref_max_secs: None,
        unavailable: None,
    }
}

/// IndexTTS2 is an offline Chinese/English voice clone, using a reference WAV.
pub fn index_tts2() -> Engine {
    Engine {
        id: "index_tts2", name: "IndexTTS2", languages: &["zh", "en"], params: Vec::new(),
        seed_modes: &["random"], tag_format: "", tags: Vec::new(), sentence_tags: &[], glued_tags: &[],
        clone: "timbre", continuation: false, streaming: false, deterministic_seed: false,
        max_chars: 400, reads: Reads { stress: false, yo: true, phonemes: false, accent: false },
        direction: false, direction_presets_only: false, presets: Vec::new(), needs_voice: true,
        ref_text_required: false, ref_max_secs: None, unavailable: None,
    }
}

pub fn voxcpm() -> Engine {
    Engine {
        id: crate::voxcpm::ENGINE,
        name: "VoxCPM2",
        languages: &[
            "ar", "my", "zh", "da", "nl", "en", "fi", "fr", "de", "el", "he", "hi", "id", "it", "ja",
            "km", "ko", "lo", "ms", "no", "pl", "pt", "ru", "es", "sw", "sv", "tl", "th", "tr", "vi",
        ],
        params: vec![
            ParamSpec { key: "max_tokens", kind: "int", min: 0.0, max: MAX_TOKENS_LIMIT as f64, step: 64.0, default: 0.0 },
        ],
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

/// OpenRouter: языки и голоса — у выбранной модели; параметров выборки и клона нет.
pub fn openrouter() -> Engine {
    Engine {
        id: "openrouter",
        name: "OpenRouter",
        languages: &[],
        params: Vec::new(),
        seed_modes: &["random"],
        tag_format: "",
        tags: Vec::new(),
        sentence_tags: &[],
        glued_tags: &[],
        clone: "none",
        continuation: false,
        streaming: false,
        deterministic_seed: false,
        max_chars: 1000,
        reads: Reads { stress: false, yo: true, phonemes: false, accent: false },
        direction: true,
        direction_presets_only: false,
        presets: Vec::new(),
        needs_voice: false,
        ref_text_required: false,
        ref_max_secs: None,
        unavailable: None,
    }
}

/// Fish Audio Drama 3: 83 языка по карточке `fishaudio/drama-3` (списка она не даёт — язык не ограничивается),
/// сэмплинг по умолчанию карточки (temperature 1.0, top-k 30, top-p 0.9), точечные теги `[laughs]` и теги на отрезок
/// `<whisper>…</whisper>`, указание блока — стилевой приставкой строки (Table 10 техотчёта), клон только по
/// рефу с текстом; видеокарты от 6 ГБ (см. `speech-server engines::models::drama_unavailable`).
pub fn drama() -> Engine {
    Engine {
        id: DRAMA_TTS,
        name: "Drama 3",
        languages: &[],
        params: vec![
            ParamSpec { key: "temperature", kind: "float", min: 0.05, max: 2.0, step: 0.05, default: 1.0 },
            ParamSpec { key: "top_k", kind: "int", min: 1.0, max: 500.0, step: 1.0, default: 30.0 },
            ParamSpec { key: "top_p", kind: "float", min: 0.05, max: 1.0, step: 0.01, default: 0.9 },
            ParamSpec { key: "max_tokens", kind: "int", min: 0.0, max: 2048.0, step: 64.0, default: 0.0 },
        ],
        seed_modes: &["random", "fixed", "inc", "dec"],
        tag_format: "[{value}]",
        tags: speech_text::adapter::DRAMA_TAGS.to_vec(),
        sentence_tags: &[],
        glued_tags: &[],
        clone: "ref_text",
        continuation: false,
        streaming: true,
        deterministic_seed: true,
        max_chars: 400,
        reads: Reads { stress: false, yo: true, phonemes: false, accent: false },
        direction: true,
        direction_presets_only: false,
        presets: Vec::new(),
        needs_voice: true,
        ref_text_required: true,
        ref_max_secs: None,
        unavailable: None,
    }
}


/// Supertonic 3: десять голосов движка (F1–F5, M1–M5), 31 язык, клона нет; теги `<laugh>`, `<breath>`, `<sigh>` по
/// карточке модели; шаги потока и скорость — параметры официального рантайма (8 и 1,05).
pub fn supertonic() -> Engine {
    let preset = |(id, description): &(&'static str, &'static str)| Preset { id, name: id, gender: if id.starts_with('F') { "female" } else { "male" }, native: "", description };
    Engine {
        id: crate::supertonic::ENGINE,
        name: "Supertonic 3",
        languages: crate::supertonic::LANGS,
        params: vec![
            ParamSpec { key: "steps", kind: "int", min: 1.0, max: 32.0, step: 1.0, default: crate::supertonic::DEFAULT_STEPS as f64 },
            ParamSpec { key: "speed", kind: "float", min: 0.5, max: 2.0, step: 0.05, default: crate::supertonic::DEFAULT_SPEED },
        ],
        seed_modes: &["random", "fixed", "inc", "dec"],
        tag_format: "<{value}>",
        tags: speech_text::adapter::SUPERTONIC_TAGS.to_vec(),
        sentence_tags: &[],
        glued_tags: &[],
        clone: "none",
        continuation: false,
        streaming: false,
        deterministic_seed: true,
        max_chars: crate::supertonic::MAX_CHARS,
        reads: Reads { stress: true, yo: true, phonemes: false, accent: false },
        direction: false,
        direction_presets_only: false,
        presets: crate::supertonic::VOICE_DESCRIPTIONS.iter().map(preset).collect(),
        needs_voice: false,
        ref_text_required: false,
        ref_max_secs: None,
        unavailable: None,
    }
}


/// Qwen3-TTS 1.7B через qwentts.cpp: девять голосов модели (CustomVoice) и клон голоса из библиотеки по рефу с
/// текстом (Base), десять языков; пометка блока идёт голосам модели указанием, как говорить. Сэмплинг по умолчанию — из портативки Qwen3-TTS_portable_rus (0,7 / 0,9).
pub fn qwen() -> Engine {
    Engine {
        id: crate::qwen::ENGINE,
        name: "Qwen3-TTS",
        languages: crate::qwen::LANGS,
        // defaults as qwentts.cpp ships (src/sampling-defaults.h): temperature 0.9, top_k 50, top_p 1.0 (and its own
        // repetition penalty 1.05) — the engine running the voice.
        params: vec![
            ParamSpec { key: "temperature", kind: "float", min: 0.05, max: 2.0, step: 0.05, default: 0.9 },
            ParamSpec { key: "top_k", kind: "int", min: 1.0, max: 500.0, step: 1.0, default: 50.0 },
            ParamSpec { key: "top_p", kind: "float", min: 0.05, max: 1.0, step: 0.01, default: 1.0 },
            ParamSpec { key: "max_tokens", kind: "int", min: 0.0, max: 2048.0, step: 64.0, default: 0.0 },
        ],
        seed_modes: &["random", "fixed", "inc", "dec"],
        tag_format: "",
        tags: Vec::new(),
        sentence_tags: &[],
        glued_tags: &[],
        clone: "ref_text",
        continuation: false,
        streaming: true,
        deterministic_seed: true,
        max_chars: 400,
        reads: Reads { stress: false, yo: true, phonemes: false, accent: false },
        direction: true,
        direction_presets_only: true,
        presets: crate::qwen::SPEAKERS.iter().map(|(id, name, gender, native, description)| Preset { id, name, gender, native, description }).collect(),
        needs_voice: false,
        ref_text_required: false,
        ref_max_secs: None,
        unavailable: None,
    }
}

/// Qwen3-TTS 1.7B Base с адаптером русских ударений (siriusfreak, 96% знаков по словарю против 17% у исходной):
/// только клон голоса из библиотеки, ударение «+» доходит до модели знаком после гласной.
pub fn qwen_stress() -> Engine {
    Engine {
        id: crate::qwen::ENGINE_STRESS,
        name: "Qwen3-TTS · русские ударения",
        languages: &["ru"],
        presets: Vec::new(),
        reads: Reads { stress: true, yo: true, phonemes: false, accent: false },
        direction: false,
        needs_voice: true,
        ref_text_required: false,
        ref_max_secs: Some(crate::qwen::STRESS_REF_SECS),
        ..qwen()
    }
}

/// fal, Runware и Google Gemini: модель из каталога или настроек, голоса — у модели; языки — у модели.
pub fn catalog(id: &'static str, name: &'static str) -> Engine {
    Engine { id, name, ..openrouter() }
}

/// The expression tags an engine reads, as rules for whoever writes its text (an agent, the director model).
pub fn tag_rules(engine: &Engine) -> String {
    let mut out = String::new();
    if engine.tags.is_empty() {
        out.push_str("No expression tags.");
    } else {
        out.push_str(&format!("A tag is written as {}.", engine.tag_format));
        for (category, values) in &engine.tags {
            let wrap = if *category == "scope" { " (each wraps a span: <value>...</value>)" } else { "" };
            out.push_str(&format!("\n- {category}{wrap}: {}", values.join(", ")));
        }
        if !engine.sentence_tags.is_empty() {
            out.push_str(&format!("\nAt the start of the sentence: {}; the others at the spot.", engine.sentence_tags.join(", ")));
        }
        if !engine.glued_tags.is_empty() {
            out.push_str(&format!("\nGlued to the onomatopoeia that follows, with no space: {}.", engine.glued_tags.join(", ")));
        }
    }
    out
}

/// Every tag text the engine reads: `tag_format` filled per value, and both ends of a `scope` span.
pub fn tag_texts(engine: &Engine) -> Vec<String> {
    engine
        .tags
        .iter()
        .flat_map(|(category, values)| {
            values.iter().flat_map(move |v| {
                if *category == "scope" {
                    vec![format!("<{v}>"), format!("</{v}>")]
                } else {
                    vec![engine.tag_format.replace("{category}", category).replace("{value}", v)]
                }
            })
        })
        .collect()
}

pub fn all() -> Vec<Engine> {
    vec![higgs(), audio8(), mat3(), voxcpm(), drama(), supertonic(), qwen(), qwen_stress(), openrouter(), catalog("google", "Google Gemini"), catalog("fal", "fal.ai"), catalog("runware", "Runware")]
}

/// Облачные движки: модель и голос у них — одна настройка на проект.
pub fn is_cloud(id: &str) -> bool {
    matches!(id, "openrouter" | "google" | "fal" | "runware")
}

pub fn get(id: &str) -> Option<Engine> {
    all().into_iter().find(|e| e.id == id)
}

/// Язык проекта годится движку; `auto` годится всегда — язык берётся по письму блока.
pub fn supports(engine: &Engine, lang: &str) -> bool {
    lang.is_empty() || lang == "auto" || engine.languages.is_empty() || engine.languages.contains(&lang)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn voxcpm_registered_once_as_local() {
        assert_eq!(all()[0].id, "higgs");
        assert_eq!(all().iter().filter(|e| e.id == "voxcpm2").count(), 1);
        let engine = get("voxcpm2").unwrap();
        assert_eq!(engine.name, "VoxCPM2");
        assert!(!is_cloud(engine.id));
        assert_eq!(engine.languages.join(" "), "ar my zh da nl en fi fr de el he hi id it ja km ko lo ms no pl pt ru es sw sv tl th tr vi");
    }

    #[test]
    fn voxcpm_requires_voice_not_transcript() {
        let engine = get("voxcpm2").unwrap();
        assert_eq!(engine.clone, "ref_text");
        assert!(engine.needs_voice && !engine.ref_text_required);
        assert!(!engine.streaming && !engine.continuation && !engine.direction && !engine.direction_presets_only);
        assert!(engine.tags.is_empty() && engine.presets.is_empty() && engine.tag_format.is_empty());
        assert!(engine.reads.yo && !engine.reads.stress && !engine.reads.accent && !engine.reads.phonemes);
        assert_eq!(engine.max_chars, 200);
        assert!(engine.deterministic_seed);
        assert_eq!(engine.seed_modes, ["random", "fixed", "inc", "dec"]);
        assert_eq!(engine.params.len(), 1);
        let p = &engine.params[0];
        assert_eq!((p.key, p.kind, p.min, p.max, p.step, p.default), ("max_tokens", "int", 0., MAX_TOKENS_LIMIT as f64, 64., 0.));
    }
}
