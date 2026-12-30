//! The ids, model files and catalogue of the audio.cpp server (`acpp-server`): CrisperWhisper, Parakeet, Nemotron and GigaAM for
//! recognition, Higgs, Supertonic 3, Audio8 and VoxCPM2 for speech, Smart Turn for the end of a turn. The same names and the
//! same files as Speech Studio keeps under its models root, so the mod's companion carries the very set of models the
//! studio's server does, and a model added there reaches the companion by its `rev`.
//!
//! Two entries depend on the studio and are not here: Higgs takes the quantization its settings picked, and diarization
//! takes the ONNX file its own constants name. [`server_models`] takes both paths as parameters, and leaves an entry out
//! when the path is `None`.

use acpp_server::{recognition, ModelEntry};
use serde_json::Map;
use std::path::Path;

pub const CRISPERWHISPER: &str = "crisperwhisper";
pub const DIAR: &str = "nemotron-diar";
pub const HIGGS: &str = "higgs";
pub const NEMOTRON: &str = "nemotron";
pub const PARAKEET: &str = "parakeet-v3";
pub const ULTRA: &str = "parakeet-ultra";
pub const GIGAAM: &str = "gigaam-v4";
pub const GIGAAM_MULTILINGUAL: &str = "gigaam-multilingual";
pub const SUPERTONIC: &str = "supertonic";
pub const AUDIO8: &str = "audio8";
pub const VOXCPM2: &str = crate::voxcpm::ENGINE;

/// Saved selections and server entries share the original GGUF catalogue.
pub const SERVER_ASR: [&str; 5] = [PARAKEET, ULTRA, NEMOTRON, GIGAAM, GIGAAM_MULTILINGUAL];

/// The streaming entry uses the same weights as its offline partner.
pub fn live_id(id: &str) -> Option<&'static str> {
    match id {
        NEMOTRON => Some("nemotron-live"),
        ULTRA => Some("parakeet-ultra-live"),
        GIGAAM => Some("gigaam-v4-live"),
        GIGAAM_MULTILINGUAL => Some("gigaam-multilingual-live"),
        _ => None,
    }
}

/// How far ahead GigaAM's live encoder looks, ms: the first words come about a chunk after they are said.
pub const LIVE_FUTURE_MS: u32 = 320;

pub fn giga_live(id: &str, gguf: &Path, vad: Option<&Path>, future_ms: u32) -> Result<ModelEntry, &'static str> {
    if ![GIGAAM, GIGAAM_MULTILINGUAL].iter().any(|model| live_id(model) == Some(id))
        || !matches!(future_ms, 160 | 320 | 640) {
        return Err("invalid_parameter");
    }
    Ok(ModelEntry::gigaam_asr_live(id, gguf, vad, future_ms))
}

/// The CrisperWhisper folder under the models root (the Hugging Face repository as it is; audio.cpp reads the folder).
pub const CRISPERWHISPER_DIR: &str = "crisperwhisper2-turbo";

/// The CrisperWhisper folder: env SPEECH_STUDIO_CRISPERWHISPER (a copy kept elsewhere, read only), else
/// `<models>/crisperwhisper2-turbo`.
pub fn crisperwhisper_dir(models_root: &Path) -> std::path::PathBuf {
    std::env::var_os("SPEECH_STUDIO_CRISPERWHISPER").map(std::path::PathBuf::from).unwrap_or_else(|| models_root.join(CRISPERWHISPER_DIR))
}

/// Whether CrisperWhisper is downloaded (the Hugging Face repository folder as it is).
pub fn crisperwhisper_installed(models_root: &Path) -> bool {
    crisperwhisper_dir(models_root).join("model.safetensors").is_file()
}

/// The model id of Smart Turn v3.2 on the server.
pub const SMART_TURN: &str = "smart-turn";

/// Smart Turn v3.2's GGUF (component `smart-turn`).
pub fn smart_turn_gguf(models_root: &Path) -> std::path::PathBuf {
    models_root.join("smart-turn").join("smart-turn-v3.2-f32.gguf")
}

/// Every model of the server audio.cpp carries now, in the order the studio sends them. `higgs` and `diar` are the GGUF
/// of Higgs at the quantization the settings picked and the diarization ONNX (both chosen by the studio's settings);
/// `None` leaves the entry out. A model whose files are not on disk stays out too: the server reads each configured
/// model's contract when it starts, and one missing file would stop all of them.
pub fn server_models(models_root: &Path, higgs: Option<&Path>, diar: Option<&Path>) -> Vec<ModelEntry> {
    let mut out = Vec::new();
    for helper in [&recognition::LANGID, &recognition::VAD] {
        let path = recognition::helper_path(models_root, helper);
        if path.is_file() {
            out.push(if helper.id == recognition::LANGID.id { ModelEntry::voxlingua107(helper.id, &path) }
                else { ModelEntry::silero_vad(helper.id, &path) });
        }
    }
    if crisperwhisper_installed(models_root) {
        out.push(ModelEntry::crisperwhisper(CRISPERWHISPER, &crisperwhisper_dir(models_root)));
    }
    if let Some(higgs) = higgs {
        out.push(ModelEntry::higgs_tts(HIGGS, higgs));
    }
    if let Some(diar) = diar {
        out.push(ModelEntry::nemotron_3_diar(DIAR, diar));
    }
    if crate::supertonic::installed(models_root) {
        out.push(ModelEntry::supertonic(SUPERTONIC, &crate::supertonic::dir(models_root)));
    }
    if crate::audio8::installed(models_root) {
        out.push(ModelEntry::audio8_tts(AUDIO8, &crate::audio8::gguf(models_root)));
    }
    if crate::voxcpm::installed(models_root) {
        out.push(ModelEntry {
            id: VOXCPM2.into(),
            family: VOXCPM2.into(),
            path: crate::voxcpm::gguf(models_root),
            task: "tts".into(),
            mode: acpp_server::Mode::Offline,
            load_options: Map::new(),
            session_options: Map::new(),
            default_request_options: Map::new(),
            busy_timeout_ms: None,
            output_rate: Some(48_000),
        });
    }
    let turn = smart_turn_gguf(models_root);
    if turn.is_file() {
        out.push(ModelEntry {
            id: SMART_TURN.to_string(),
            family: "smart_turn".into(),
            path: turn,
            task: "turn".into(),
            mode: acpp_server::Mode::Offline,
            load_options: Map::new(),
            session_options: Map::new(),
            default_request_options: Map::new(),
            busy_timeout_ms: None,
            output_rate: None,
        });
    }
    for model in recognition::MODELS {
        let id = model.id;
        let gguf = recognition::model_path(models_root, model);
        if gguf.is_file() {
            out.push(match id {
                NEMOTRON => ModelEntry::nemotron_asr(id, &gguf),
                ULTRA => ModelEntry::parakeet_ultra(id, &gguf, acpp_server::Mode::Offline),
                GIGAAM | GIGAAM_MULTILINGUAL => ModelEntry::gigaam_asr(id, &gguf),
                PARAKEET => ModelEntry::parakeet_tdt(id, &gguf),
                _ => unreachable!("unknown server ASR model"),
            });
            if let Some(live) = live_id(id) {
                out.push(match id {
                    NEMOTRON => ModelEntry::nemotron_asr_live(live, &gguf),
                    ULTRA => ModelEntry::parakeet_ultra(live, &gguf, acpp_server::Mode::Streaming),
                    GIGAAM | GIGAAM_MULTILINGUAL => ModelEntry::gigaam_asr_live(live, &gguf, None, LIVE_FUTURE_MS),
                    _ => unreachable!("unknown live ASR model"),
                });
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// An empty file: the catalogue asks only that the model's files are on disk.
    fn touch(path: &Path) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::File::create(path).unwrap();
    }

    /// Every model with its files on disk is carried, in the studio's order: Supertonic, Audio8, Smart Turn, then the
    /// recognition GGUFs, each live entry straight after its whole-file one.
    #[test]
    fn the_catalogue_carries_every_model_on_disk_in_the_studios_order() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        touch(&root.join("supertonic3").join("onnx").join("duration_predictor.onnx"));
        touch(&root.join("supertonic3").join("onnx").join("text_encoder.onnx"));
        touch(&root.join("supertonic3").join("onnx").join("vector_estimator.onnx"));
        touch(&root.join("supertonic3").join("onnx").join("vocoder.onnx"));
        for v in crate::supertonic::VOICES {
            touch(&root.join("supertonic3").join("voice_styles").join(format!("{v}.json")));
        }
        touch(&root.join("audio8").join("Audio8-TTS-Realistic-Air-Q8_0.gguf"));
        touch(&root.join("smart-turn").join("smart-turn-v3.2-f32.gguf"));
        let gigaam = recognition::model(GIGAAM).unwrap();
        touch(&recognition::model_path(root, gigaam));

        let models = server_models(root, None, None);
        let ids: Vec<&str> = models.iter().map(|m| m.id.as_str()).collect();
        assert_eq!(ids, [SUPERTONIC, AUDIO8, SMART_TURN, GIGAAM, "gigaam-v4-live"]);

        let live = models.iter().find(|m| m.id == "gigaam-v4-live").unwrap();
        assert_eq!(live.family, "gigaam_asr");
        assert_eq!(live.session_options["gigaam_asr.future_context_ms"], serde_json::json!(LIVE_FUTURE_MS.to_string()));
        assert_eq!(live.mode, acpp_server::Mode::Streaming);
    }

    #[test]
    fn eng_remove_server_uses_the_registered_weights_in_order() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let mut expected = Vec::new();
        for helper in [&recognition::LANGID, &recognition::VAD] {
            let path = recognition::helper_path(root, helper);
            touch(&path);
            expected.push((helper.id, path));
        }
        for id in SERVER_ASR {
            let path = recognition::model_path(root, recognition::model(id).unwrap());
            touch(&path);
            expected.push((id, path.clone()));
            if let Some(live) = live_id(id) {
                expected.push((live, path));
            }
        }
        let models = server_models(root, None, None);
        assert_eq!(models.len(), expected.len());
        for (entry, (id, path)) in models.iter().zip(expected) {
            assert_eq!(entry.id, id);
            assert_eq!(entry.path, path);
        }
    }

    #[test]
    fn voxcpm_offline_entry_requires_its_weights() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        touch(&crate::audio8::gguf(root));
        let path = crate::voxcpm::gguf(root);
        touch(&path);
        let models = server_models(root, None, None);
        assert_eq!(models.len(), 1);
        assert_eq!(models[0].id, AUDIO8);
        std::fs::write(&path, b"GGUFmodel").unwrap();
        let models = server_models(root, None, None);
        assert_eq!(models.len(), 2);
        let entry = &models[1];
        assert_eq!(entry.id, "voxcpm2");
        assert_eq!(entry.family, "voxcpm2");
        assert_eq!(entry.path, path);
        assert_eq!(entry.task, "tts");
        assert_eq!(entry.mode, acpp_server::Mode::Offline);
        assert_eq!(entry.output_rate, Some(48_000));
        assert!(entry.load_options.is_empty() && entry.session_options.is_empty() && entry.default_request_options.is_empty());
        assert_eq!(entry.busy_timeout_ms, None);
    }

    /// Nothing downloaded carries nothing: the server refuses a model whose file is missing, and stops the rest with it.
    #[test]
    fn an_empty_root_carries_no_model() {
        let dir = tempfile::tempdir().unwrap();
        assert!(server_models(dir.path(), None, None).is_empty());
    }

    /// Higgs and diarization come from the studio's settings, so their paths are handed in: a path carried is an entry,
    /// `None` leaves it out.
    #[test]
    fn higgs_and_diar_enter_by_the_paths_the_settings_give() {
        let dir = tempfile::tempdir().unwrap();
        let higgs = dir.path().join("higgs-engine/Q4_K_M.gguf");
        let models = server_models(dir.path(), Some(&higgs), None);
        assert_eq!(models.len(), 1, "{:?}", models.iter().map(|m| &m.id).collect::<Vec<_>>());
        let only = &models[0];
        assert_eq!(only.id, HIGGS);
        assert_eq!(only.path, higgs);
        assert_eq!(only.family, "higgs_audio_tts");
        assert!(server_models(dir.path(), None, None).is_empty(), "without the paths they stay out");
    }
}
