use super::*;

pub(super) const CUDA: &str = if cfg!(windows) {
    "models/qwen3-tts/ggml-cuda.dll"
} else {
    "models/qwen3-tts/libggml-cuda.so"
};

pub(super) fn register(registry: &mut Registry, build: Build) {
    if cfg!(target_os = "macos") {
        return;
    }
    let key = match build {
        Build::Cuda12 => "qwen3-tts-cuda12",
        Build::Cuda13 => "qwen3-tts-cuda13",
        _ => return,
    };
    for owner in ["qwen3-tts-cuda", key] {
        registry.register(Some(owner), Kind::Engine, "tts", "qwen3-tts", "ggml", "cuda",
            file("module", Root::Models, CUDA.strip_prefix("models/").unwrap(), Extract::None, &[]));
    }
}
