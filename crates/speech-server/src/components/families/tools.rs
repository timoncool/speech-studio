use super::*;

mod release_ffmpeg;

pub(super) fn register(registry: &mut Registry) {
    let suffix = std::env::consts::EXE_SUFFIX;
    if !matches!((std::env::consts::OS, std::env::consts::ARCH),
        ("windows" | "linux", "x86_64") | ("macos", "aarch64")) {
        return;
    }
    registry.register(Some("ytdlp"), Kind::Tool, "tools", "yt-dlp", "cli", "cpu",
        file("executable", Root::Tools, &format!("yt-dlp/yt-dlp{suffix}"), Extract::None, &[]));
    registry.register(Some("deno"), Kind::Tool, "tools", "deno", "cli", "cpu",
        file("archive", Root::Tools, "yt-dlp/_deno.zip", Extract::Flat,
            &[(&format!("deno{suffix}"), "deno")]));
    release_ffmpeg::register(registry);
}

#[cfg(test)]
mod tests;
