use std::path::Path;
use std::sync::Arc;

pub use speech_text::ruaccent::*;

pub fn installed(repo_root: &Path) -> bool {
    crate::setup::manifest()
        .iter()
        .find(|c| c.id == COMPONENT)
        .is_some_and(|c| crate::setup::component_status(repo_root, c).installed)
}

pub fn shared(models_root: &Path) -> Result<Arc<Stresser>, String> {
    let generation = crate::jobs::current_components().as_ref().map(pinned_weights).transpose()?.flatten();
    let root = generation.as_ref().map_or(models_root, |(root, _)| root.as_path());
    let stresser = speech_text::ruaccent::shared(root, &crate::app::ort_session)?;
    if let Some((_, lease)) = generation {
        lease.confirm(lease.generation(), false).map_err(|e| format!("ruaccent: {e:#}"))?;
    }
    Ok(stresser)
}

pub(crate) fn pinned_weights(snapshot: &crate::app::component_sessions::JobSnapshot)
    -> Result<Option<(std::path::PathBuf, Arc<crate::app::component_sessions::Lease>)>, String>
{
    use super::models::pinned_tts_generation;
    let big = pinned_tts_generation(snapshot, "ruaccent-omograph-big",
        "ruaccent/nn/nn_omograph/big_poetry/model.onnx")?;
    let (generation, expected) = match big {
        Some(weights) => (Some(weights), "big_poetry"),
        None => (pinned_tts_generation(snapshot, COMPONENT, "ruaccent/dictionary/accents.json.gz")?, "tiny2"),
    };
    if let Some((root, lease)) = &generation {
        for member in ["dictionary/accents.json.gz", "nn/nn_accent/model.onnx",
            &format!("nn/nn_omograph/{expected}/model.onnx"),
            &format!("nn/nn_omograph/{expected}/tokenizer.json")] {
            lease.lookup(&format!("models/{DIR}/{member}")).map_err(|e| format!("ruaccent: {e:#}"))?;
        }
        if omograph_model(root) != expected {
            return Err(format!("ruaccent: selected generation requires {expected}"));
        }
    }
    Ok(generation)
}
