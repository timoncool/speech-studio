use super::*;

pub(super) const LANGID: &str = "models/langid-voxlingua107/lang-id-voxlingua107-ecapa-Q8_0.gguf";
pub(super) const PARAKEET: &str = "models/asr-gguf-parakeet-v3/parakeet-tdt-0.6b-v3-Q8_0.gguf";

pub(super) fn register(registry: &mut Registry) {
    registry.register(Some("langid"), Kind::Model, "analysis", "langid", "gguf", "q8_0",
        file("weights", Root::Models, LANGID.strip_prefix("models/").unwrap(), Extract::None, &[]));
    registry.register(Some("parakeet"), Kind::Model, "analysis", "parakeet-tdt-v3", "gguf", "q8_0",
        file("weights", Root::Models, PARAKEET.strip_prefix("models/").unwrap(), Extract::None, &[]));
    registry.register(None, Kind::Model, "analysis", "parakeet-tdt-v3", "gguf", "q8_0",
        file("weights", Root::Models, "asr/{unit_id}/{release_id}/model.gguf", Extract::None, &[]));
}
