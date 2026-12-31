//! Qwen3-TTS: the ids, folders and files of the checkpoints — the talker quantisations, the codec GGUF, the Russian
//! stress LoRA adapter and the speakers with their languages. Speech Studio runs Qwen through qwentts.cpp's C ABI over
//! ggml on its own device (that library, its modules and its `Engine` live in the studio); the mod's companion runs the
//! same weights on the audio.cpp server, which reads the GGUF in place.

use std::path::{Path, PathBuf};

pub const ENGINE: &str = "qwen3-tts";
/// The Base talker with the Russian stress adapter: a clone that reads U+0301 after the stressed vowel.
pub const ENGINE_STRESS: &str = "qwen3-tts-ru";
pub const STRESS_UNIT: &str = "qwen3-tts-ru-stress";
/// siriusfreak/qwen3-tts-12hz-1.7b-ru-stress-cf `lora/adapter.safetensors`: r 16, alpha 32 on the Base talker.
pub const STRESS_LORA: &str = "qwen-talker-1.7b-base-ru-stress-lora.safetensors";
/// alpha / r of the adapter.
pub const STRESS_LORA_SCALE: f32 = 32.0 / 16.0;
/// The longest reference the stress adapter clones from: trained on short clips, it ends phrases early after a longer one.
pub const STRESS_REF_SECS: f64 = 10.0;
/// The folder of the weights and the library inside the models root.
pub const DIR: &str = "qwen3-tts";
pub const CODEC: &str = "qwen-tokenizer-12hz-Q8_0.gguf";
/// Talker quantisations, the first the default (Q4_K_M, as GGUF models go here): the CustomVoice talker speaks the
/// named speakers, the Base talker clones a reference.
pub const QUANTS: &[(&str, &str, &str)] = &[
    ("Q4_K_M", "qwen-talker-1.7b-customvoice-Q4_K_M.gguf", "qwen-talker-1.7b-base-Q4_K_M.gguf"),
    ("Q8_0", "qwen-talker-1.7b-customvoice-Q8_0.gguf", "qwen-talker-1.7b-base-Q8_0.gguf"),
];
/// The speakers of the CustomVoice checkpoints with the native language the model card gives them.
pub const SPEAKERS: &[(&str, &str, &str, &str, &str)] = &[
    ("vivian", "Vivian", "female", "zh", "Bright, slightly edgy young female voice."),
    ("serena", "Serena", "female", "zh", "Warm, gentle young female voice."),
    ("uncle_fu", "Uncle Fu", "male", "zh", "Seasoned male voice with a low, mellow timbre."),
    ("dylan", "Dylan", "male", "zh", "Youthful Beijing male voice with a clear, natural timbre."),
    ("eric", "Eric", "male", "zh", "Lively Chengdu male voice with a slightly husky brightness."),
    ("ryan", "Ryan", "male", "en", "Dynamic male voice with strong rhythmic drive."),
    ("aiden", "Aiden", "male", "en", "Sunny American male voice with a clear midrange."),
    ("ono_anna", "Ono Anna", "female", "ja", "Playful Japanese female voice with a light, nimble timbre."),
    ("sohee", "Sohee", "female", "ko", "Warm Korean female voice with rich emotion."),
];
pub const LANGS: &[&str] = &["ru", "en", "zh", "ja", "ko", "de", "fr", "es", "pt", "it"];
/// The rate of the PCM the model speaks.
pub const SAMPLE_RATE: u32 = 24_000;

pub fn dir(models_root: &Path) -> PathBuf {
    models_root.join(DIR)
}

/// The talker of `quant`: the CustomVoice checkpoint of the named speakers, or the Base one that clones a reference.
pub fn talker(models_root: &Path, quant: &str, clone: bool) -> Option<PathBuf> {
    QUANTS.iter().find(|(q, _, _)| *q == quant).map(|(_, custom, base)| dir(models_root).join(if clone { base } else { custom }))
}

/// The VoiceDesign talker of a quantisation: a voice made from a description, no speaker, no reference.
pub fn design_talker(models_root: &Path, quant: &str) -> PathBuf {
    dir(models_root).join(format!("qwen-talker-1.7b-voicedesign-{quant}.gguf"))
}

/// The upstream language name the engines read; `None` lets the model infer it.
pub fn lang_name(code: &str) -> Option<&'static str> {
    Some(match code {
        "ru" => "russian",
        "en" => "english",
        "zh" => "chinese",
        "ja" => "japanese",
        "ko" => "korean",
        "de" => "german",
        "fr" => "french",
        "es" => "spanish",
        "pt" => "portuguese",
        "it" => "italian",
        _ => return None,
    })
}

/// Qwen3-TTS Base through audio.cpp (its fork reads GGUF in qwentts.cpp; the codec is the one GGUF codec in the same
/// folder): a stream of PCM at 24 kHz on the `cuda_perf` preset, with a hint cache of 64 voices; `stress` is the take
/// with the Russian stress LoRA. `None` when the talker, the codec or — with `stress` — the LoRA is not on disk.
pub fn server_model(models_root: &Path, quant: &str, stress: bool) -> Option<acpp_server::ModelEntry> {
    let adapter = stress.then(|| dir(models_root).join(STRESS_LORA));
    base_model(models_root, quant, adapter.as_deref())
}

/// The codec must be adjacent to Base. The independently pinned Russian
/// adapter may live in another generation; never substitute a sibling for it.
pub fn base_model(models_root: &Path, quant: &str, adapter: Option<&Path>) -> Option<acpp_server::ModelEntry> {
    let d = dir(models_root);
    let talker = talker(models_root, quant, true)?;
    let codec = d.join(CODEC);
    if !talker.is_file() || !codec.is_file() {
        return None;
    }
    let mut session_options = serde_json::Map::new();
    session_options.insert("qwen3_tts.perf_mode".into(), serde_json::json!("cuda_perf"));
    session_options.insert("qwen3_tts.voice_prompt_cache_slots".into(), serde_json::json!("64"));
    if let Some(lora) = adapter {
        if !lora.ends_with(Path::new(DIR).join(STRESS_LORA)) || !lora.is_file() { return None; }
        // Receipt members use '/', whereas the installed path can have native
        // separators. These options are compared as JSON, not as Path values.
        let lora = lora.to_str()?;
        #[cfg(windows)]
        let lora = lora.replace('/', "\\");
        session_options.insert("qwen3_tts.lora".into(), serde_json::json!(lora));
        session_options.insert("qwen3_tts.lora_scale".into(), serde_json::json!(STRESS_LORA_SCALE.to_string()));
    }
    Some(acpp_server::ModelEntry {
        id: (if adapter.is_some() { ENGINE_STRESS } else { ENGINE }).to_string(),
        family: "qwen3_tts".into(),
        path: talker,
        task: "tts".into(),
        mode: acpp_server::Mode::Streaming,
        load_options: serde_json::Map::new(),
        session_options,
        default_request_options: serde_json::Map::new(),
        busy_timeout_ms: None,
        output_rate: Some(SAMPLE_RATE),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn touch(path: &Path) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::File::create(path).unwrap();
    }

    fn root_with_models() -> (tempfile::TempDir, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().to_path_buf();
        touch(&root.join(DIR).join("qwen-talker-1.7b-base-Q8_0.gguf"));
        touch(&root.join(DIR).join(CODEC));
        touch(&root.join(DIR).join(STRESS_LORA));
        (dir, root)
    }

    /// The entry audio.cpp loads the Base talker with: streaming PCM at 24 kHz, the performance preset and the hint
    /// cache; the stress adapter is named by its file and its scale as strings, the way `gigaam_asr.future_context_ms`
    /// writes them.
    #[test]
    fn the_server_entry_names_the_base_talker_the_preset_and_the_stress_adapter() {
        let (_dir, root) = root_with_models();
        let m = server_model(&root, "Q8_0", true).expect("talker, codec and LoRA are there");
        let receipt = root.join(format!("{DIR}/{STRESS_LORA}"));
        assert_eq!(base_model(&root, "Q8_0", Some(&receipt)).unwrap(), m);
        assert_eq!(m.id, ENGINE_STRESS);
        assert_eq!(m.family, "qwen3_tts");
        assert_eq!(m.task, "tts");
        assert_eq!(m.mode, acpp_server::Mode::Streaming);
        assert_eq!(m.output_rate, Some(SAMPLE_RATE));
        assert_eq!(m.path, root.join(DIR).join("qwen-talker-1.7b-base-Q8_0.gguf"), "the Base talker clones");
        let options = &m.session_options;
        assert_eq!(options["qwen3_tts.lora_scale"], serde_json::json!("2"));
        assert_eq!(options["qwen3_tts.perf_mode"], serde_json::json!("cuda_perf"));
        assert_eq!(options["qwen3_tts.voice_prompt_cache_slots"], serde_json::json!("64"));
        let adapter = options["qwen3_tts.lora"].as_str().unwrap();
        assert!(adapter.ends_with(STRESS_LORA), "the adapter's file: {adapter}");
        assert_eq!(Path::new(adapter).parent(), Some(root.join(DIR).as_path()));
    }

    /// Without the adapter the take is the plain Base talker: its own id and no LoRA option.
    #[test]
    fn without_the_adapter_the_entry_is_the_plain_base_talker() {
        let (_dir, root) = root_with_models();
        let m = server_model(&root, "Q8_0", false).expect("talker and codec are there");
        assert_eq!(m.id, ENGINE);
        assert!(!m.session_options.contains_key("qwen3_tts.lora"), "no adapter is loaded");
        assert_eq!(m.session_options["qwen3_tts.perf_mode"], serde_json::json!("cuda_perf"));
    }

    /// A model whose files are not on disk stays out of the catalogue: the server reads each configured model's contract
    /// at start, and one missing file stops all of them.
    #[test]
    fn a_missing_file_leaves_the_entry_out() {
        let (_dir, root) = root_with_models();
        std::fs::remove_file(root.join(DIR).join(STRESS_LORA)).unwrap();
        assert!(server_model(&root, "Q8_0", true).is_none(), "the stress adapter is gone");
        touch(&root.join(DIR).join(STRESS_LORA));
        assert!(server_model(&root, "Q8_0", true).is_some(), "and is carried again when it is back");

        std::fs::remove_file(root.join(DIR).join(CODEC)).unwrap();
        assert!(server_model(&root, "Q8_0", false).is_none(), "no codec, no model");
        assert!(server_model(&Path::new("models-root-that-holds-nothing"), "Q8_0", false).is_none());
    }

    /// The quantisation names its files; an unknown one has no path.
    #[test]
    fn the_quantizations_name_their_talkers() {
        assert_eq!(talker(Path::new("m"), "Q8_0", true), Some(PathBuf::from("m/qwen3-tts/qwen-talker-1.7b-base-Q8_0.gguf")));
        assert_eq!(talker(Path::new("m"), "Q4_K_M", false), Some(PathBuf::from("m/qwen3-tts/qwen-talker-1.7b-customvoice-Q4_K_M.gguf")));
        assert!(talker(Path::new("m"), "Q2_K", true).is_none());
        assert_eq!(design_talker(Path::new("m"), "Q8_0"), PathBuf::from("m/qwen3-tts/qwen-talker-1.7b-voicedesign-Q8_0.gguf"));
        assert_eq!(lang_name("ru"), Some("russian"));
        assert_eq!(lang_name("auto"), None);
        assert!(LANGS.iter().all(|l| lang_name(l).is_some()));
    }
}
