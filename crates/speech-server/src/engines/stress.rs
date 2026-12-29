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
    let generation = match super::models::tts_generation("ruaccent-omograph-big",
        "ruaccent/nn/nn_omograph/big_poetry/model.onnx")? {
        Some((root, lease)) => {
            for path in ["models/ruaccent/dictionary/accents.json.gz",
                "models/ruaccent/nn/nn_omograph/big_poetry/tokenizer.json"] {
                lease.lookup(path).map_err(|e| format!("ruaccent: {e:#}"))?;
            }
            Some((root, lease))
        }
        None => super::models::tts_generation(COMPONENT, "ruaccent/dictionary/accents.json.gz")?,
    };
    let root = generation.as_ref().map_or(models_root, |(root, _)| root.as_path());
    let stresser = speech_text::ruaccent::shared(root, &crate::app::ort_session)?;
    if let Some((_, lease)) = generation {
        lease.confirm(lease.generation(), false).map_err(|e| format!("ruaccent: {e:#}"))?;
    }
    Ok(stresser)
}
