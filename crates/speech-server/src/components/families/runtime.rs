use super::*;

pub(super) fn register(registry: &mut Registry) {
    let (archive, library) = match std::env::consts::OS {
        "windows" => ("_ort.zip", "onnxruntime-win-x64-1.31.1/lib/onnxruntime.dll"),
        "linux" => ("_ort.tgz", "onnxruntime-linux-x64-1.31.1/lib/libonnxruntime.so.1.31.1"),
        "macos" => ("_ort.tgz", "onnxruntime-osx-arm64-1.31.1/lib/libonnxruntime.1.31.1.dylib"),
        _ => return,
    };
    registry.register(Some("onnxruntime"), Kind::Runtime, "runtime", "onnxruntime", "1.31.1", "cpu",
        file("runtime", Root::Runtime, archive, Extract::Tree, &[(library, "library")]));
}
