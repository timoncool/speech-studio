use super::*;
use crate::engines::models::SEP_WEIGHTS;

mod release_ort;

#[cfg(test)]
mod tests;

pub(super) fn register(registry: &mut Registry) {
    for (quant, unit, path) in SEP_WEIGHTS {
        registry.register(Some(unit), Kind::Model, "runtime", "bsroformer", "gguf",
            &quant.to_ascii_lowercase(), file("weights", Root::Models, path, Extract::None, &[]));
    }
    release_ort::register(registry);
}
