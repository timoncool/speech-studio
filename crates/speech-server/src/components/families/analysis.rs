use super::*;

#[cfg(test)]
mod release_llama;
#[cfg(test)]
mod tests;
#[cfg(test)]
mod pin_turn;

impl Registry {
    pub(super) fn register_profiles(&mut self, family: &str) {
        for (id, adapter) in crate::engines::profiles::slots::models(family) {
            assert!(!self.owners.contains(&Some(id)), "duplicate profile unit: {id}");
            self.owners.push(Some(id));
            self.host.adapters.push(adapter);
        }
    }
}

pub(super) const LANGID: &str = "models/langid-voxlingua107/lang-id-voxlingua107-ecapa-Q8_0.gguf";
pub(super) const PARAKEET: &str = "models/asr-gguf-parakeet-v3/parakeet-tdt-0.6b-v3-Q8_0.gguf";

pub(super) fn register(registry: &mut Registry) {
    registry.register(Some("dpdfnet"), Kind::Model, "analysis", "dpdfnet2", "onnx-48khz", "hr",
        file("weights", Root::Models, "dpdfnet/dpdfnet2_48khz_hr.onnx", Extract::None, &[]));
    registry.register(Some("silero-vad"), Kind::Model, "analysis", "silero-v6.2", "gguf", "f32",
        file("weights", Root::Models, "silero-vad/silero-vad-v6.2-F32.gguf", Extract::None, &[]));
    registry.register(Some("smart-turn"), Kind::Model, "analysis", "smart-turn-v3.2", "gguf", "f32",
        file("weights", Root::Models, "smart-turn/smart-turn-v3.2-f32.gguf", Extract::None, &[]));
    registry.register(Some("voice-gate"), Kind::Model, "analysis", "redimnet2-b3", "waveform-16k-192", "lm",
        file("weights", Root::Models, "voice-gate/redimnet2_b3_lm.onnx", Extract::None, &[]));
    registry.register(Some("wespeaker"), Kind::Model, "analysis", "wespeaker-resnet34", "onnx", "lm",
        file("weights", Root::Models, "faces/wespeaker/voxceleb_resnet34_LM.onnx", Extract::None, &[]));
    registry.register(Some("sortformer"), Kind::Model, "analysis", "nemotron-diar-v3", "onnx", "streaming",
        file("license", Root::Models, "nemotron-diar/LICENSE", Extract::None, &[]));
    registry.host.adapters.last_mut().unwrap().files.push(
        file("weights", Root::Models, "nemotron-diar/nemotron3_diar_v3.onnx", Extract::None, &[]));
    registry.register(Some("wake-word"), Kind::Model, "analysis", "wav2vec2phoneme", "onnx-vocab", "int8",
        file("weights", Root::Models, "wake-word/model.int8.onnx", Extract::None, &[]));
    registry.host.adapters.last_mut().unwrap().files.push(
        file("vocab", Root::Models, "wake-word/vocab.json", Extract::None, &[]));
    for gemma in crate::engines::models::GEMMA {
        registry.register(Some(gemma.unit), Kind::Model, "analysis", "gemma4-12b", gemma.abi, gemma.quant,
            file("weights", Root::Models, gemma.weights, Extract::None, &[]));
        registry.register(Some(gemma.projector), Kind::Model, "analysis", "gemma4-12b-mmproj", gemma.abi, gemma.quant,
            file("mmproj", Root::Models, gemma.mmproj, Extract::None, &[]));
    }
    registry.register(Some("langid"), Kind::Model, "analysis", "langid", "gguf", "q8_0",
        file("weights", Root::Models, LANGID.strip_prefix("models/").unwrap(), Extract::None, &[]));
    registry.register(Some("parakeet"), Kind::Model, "analysis", "parakeet-tdt-v3", "gguf", "q8_0",
        file("weights", Root::Models, PARAKEET.strip_prefix("models/").unwrap(), Extract::None, &[]));
    registry.register(None, Kind::Model, "analysis", "parakeet-tdt-v3", "gguf", "q8_0",
        file("weights", Root::Models, "asr/{unit_id}/{release_id}/model.gguf", Extract::None, &[]));
    registry.register_profiles("analysis");
}
