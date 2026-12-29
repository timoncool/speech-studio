use super::*;
#[cfg(test)]
use crate::engines::models::SEP_WEIGHTS;

mod release_ort;
mod release_roformer;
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
        || release_roformer::reserved_engine(id)
}

pub(super) fn register(registry: &mut Registry) {
    release_roformer::register(registry);
    release_ort::register(registry);
}
