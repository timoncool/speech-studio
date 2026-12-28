use super::*;
use crate::engines::models::SEP_WEIGHTS;

#[cfg(test)]
mod tests;

pub(super) fn register(registry: &mut Registry) {
    for (quant, unit, path) in SEP_WEIGHTS {
        registry.register(Some(unit), Kind::Model, "runtime", "bsroformer", "gguf",
            &quant.to_ascii_lowercase(), file("weights", Root::Models, path, Extract::None, &[]));
    }
    let (archive, library) = match (registry.host.os.as_str(), registry.host.arch.as_str()) {
        ("windows", "x86_64") => ("_ort.zip", "onnxruntime-win-x64-1.31.1/lib/onnxruntime.dll"),
        ("linux", "x86_64") => ("_ort.tgz", "onnxruntime-linux-x64-1.31.1/lib/libonnxruntime.so.1.31.1"),
        ("macos", "aarch64") => ("_ort.tgz", "onnxruntime-osx-arm64-1.31.1/lib/libonnxruntime.1.31.1.dylib"),
        _ => return,
    };
    registry.register(Some("onnxruntime"), Kind::Runtime, "runtime", "onnxruntime", "1.31.1", "cpu",
        file("runtime", Root::Runtime, archive, Extract::Tree, &[(library, "library")]));
}
