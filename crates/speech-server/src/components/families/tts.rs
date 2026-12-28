use super::*;

pub(super) const CUDA: &str = if cfg!(windows) {
    "models/qwen3-tts/ggml-cuda.dll"
} else {
    "models/qwen3-tts/libggml-cuda.so"
};

pub(super) fn register(registry: &mut Registry, build: Build) {
    if !matches!(build, Build::Cuda12 | Build::Cuda13) || cfg!(target_os = "macos") {
        return;
    }
    registry.register(Some("qwen3-tts-cuda"), Kind::Engine, "tts", "qwen3-tts", "ggml", "cuda",
        file("module", Root::Models, CUDA.strip_prefix("models/").unwrap(), Extract::None, &[]));
}
