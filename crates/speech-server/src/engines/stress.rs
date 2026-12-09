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
    speech_text::ruaccent::shared(models_root, &crate::app::ort_session)
}
