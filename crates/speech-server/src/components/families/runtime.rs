use super::*;
use crate::engines::models::SEP_WEIGHTS;

mod release_ort;
#[cfg(test)]
mod release_cuda13;
#[cfg(test)]
mod release_cuda12;

#[cfg(test)]
mod tests;

// A model template must never impersonate a runtime, even on machines
// where that runtime has no registered package adapter.
pub(super) fn reserved_cuda_id(id: &str) -> bool {
    [Build::Cuda12, Build::Cuda13].into_iter()
        .any(|build| speech_setup::build::runtime_component(build) == Some(id))
}

pub(super) fn register(registry: &mut Registry) {
    for (quant, unit, path) in SEP_WEIGHTS {
        registry.register(Some(unit), Kind::Model, "runtime", "bsroformer", "gguf",
            &quant.to_ascii_lowercase(), file("weights", Root::Models, path, Extract::None, &[]));
    }
    release_ort::register(registry);
}
