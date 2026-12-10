//! Audio8 TTS (arktts DualAR): the standalone GGUF audio.cpp reads in place — `audio8/Audio8-TTS-Realistic-Air-Q8_0.gguf`,
//! a compact multilingual voice that clones zero-shot from a reference and its transcript and streams at 44.1 kHz mono.

use std::path::{Path, PathBuf};

/// The folder of the weights inside the models root.
pub const DIR: &str = "audio8";
pub const ENGINE: &str = "audio8";
/// The single GGUF the server reads (the Realistic-Air package, q8_0).
pub const GGUF: &str = "Audio8-TTS-Realistic-Air-Q8_0.gguf";

pub fn dir(models_root: &Path) -> PathBuf {
    models_root.join(DIR)
}

pub fn gguf(models_root: &Path) -> PathBuf {
    dir(models_root).join(GGUF)
}

/// Whether the GGUF is on disk.
pub fn installed(models_root: &Path) -> bool {
    gguf(models_root).is_file()
}