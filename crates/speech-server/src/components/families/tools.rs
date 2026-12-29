use super::*;

mod release_ffmpeg;
mod release_media;

pub(super) fn register(registry: &mut Registry) {
    release_media::register(registry);
    if !matches!((std::env::consts::OS, std::env::consts::ARCH),
        ("windows" | "linux", "x86_64") | ("macos", "aarch64")) {
        return;
    }
    release_ffmpeg::register(registry);
}

#[cfg(test)]
mod tests;
