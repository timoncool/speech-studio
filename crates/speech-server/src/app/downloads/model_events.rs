use super::*;
use crate::app::component_sessions::Plan;
use crate::components::packages::Selection;
use speech_setup::package_catalogue::Kind;
use std::cell::Cell;

fn weight_format(destination: &str) -> bool {
    matches!(Path::new(destination).extension().and_then(|ext| ext.to_str()),
        Some("gguf" | "safetensors" | "onnx" | "npz"))
}

fn legacy_weight(id: &str, destination: &str) -> bool {
    match id {
        "audio8" | "fish-audio" | "voxcpm2" | speech_setup::voxcpm_runner::MODEL_ID
        | "gemma" | "gemma-q5_0" | "gemma-q6_k" | "gemma-q8_0"
        | "parakeet" | "parakeet-ultra" | "asr-gguf-nemotron" | "asr-gguf-gigaam-v4"
        | "asr-gguf-gigaam-multilingual" | "roformer" | "roformer-q5" | "roformer-q4"
        | "wespeaker" | "voice-gate" | "smart-turn" | "silero-vad" | "langid" | "dpdfnet"
        | "mat-tts-v3-campplus" | "qwen3-tts" | "qwen3-tts-q8_0" | "qwen3-tts-design"
        | "qwen3-tts-design-q8_0" | "qwen3-tts-ru-stress" => true,
        "qwen3-tts-engine" => destination == "models/qwen3-tts/qwen-tokenizer-12hz-Q8_0.gguf",
        "higgs" | "higgs-q6_k" | "higgs-q4_k_m" | "mat-tts-v3" | "drama3"
        | "supertonic3" | "crisperwhisper-turbo" | "sortformer" | "wake-word"
        | "ruaccent" | "ruaccent-omograph-big" | "ruaccent2-large" | "ruaccent2-medium"
        | "ruaccent2-small" | "ruaccent2-stress-big" | "ruaccent2-stress-small" => weight_format(destination),
        _ => false,
    }
}

fn signed_weights(plan: &Plan, data: &Path, models: &Path) -> Vec<String> {
    let prefix = Selection::incoming(data, models, plan.generation());
    let selection = plan.selection();
    let mut weights = Vec::new();
    for (choice, build) in selection.choices().iter().zip(selection.builds()) {
        if choice.kind != Kind::Model { continue; }
        for role in &build.roles {
            let file = selection.files().iter().find(|file| file.file_id == role.file_id)
                .expect("resolved package role");
            if !matches!(role.role.as_str(), "weights" | "int4" | "model") && !weight_format(&file.path) {
                continue;
            }
            weights.push(format!("{prefix}{}", file.root.destination(&file.path)));
        }
    }
    weights
}

#[derive(Default)]
pub(super) struct Delivery {
    weights: std::collections::HashSet<&'static str>,
    transferred: Cell<bool>,
}

impl Delivery {
    pub(super) fn new(transfer: &setup::TransferPlan, generation: Option<&Plan>, data: &Path, models: &Path) -> Self {
        let signed = generation.map(|plan| signed_weights(plan, data, models));
        let requested: std::collections::HashSet<_> = transfer.pins().iter().map(|file| file.dest_rel).collect();
        let mut delivery = Self::default();
        for component in transfer.components().iter().filter(|c| transfer.ids().iter().any(|id| id == c.id)) {
            for file in component.files {
                let weight = match &signed {
                    Some(destinations) => destinations.iter().any(|dest| dest == file.dest_rel),
                    None => legacy_weight(component.id, file.dest_rel),
                };
                if weight && requested.contains(file.dest_rel) {
                    delivery.weights.insert(file.dest_rel);
                }
            }
        }
        delivery
    }

    pub(super) fn observe(&self, event: &Value) {
        // Commit verification repeats *all* files, even if only a tool was downloaded.
        if event["phase"] == "verify" && event["from_network"] == true
            && event["file"].as_str().is_some_and(|path| self.weights.contains(path)) {
            self.transferred.set(true);
        }
    }

    pub(super) fn counts(&self, success: bool, failed: Option<&str>) -> bool {
        if success { self.transferred.get() } else { failed.is_some_and(|pin| self.weights.contains(pin)) }
    }
}
