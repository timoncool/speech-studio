use super::*;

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
    let (archive, ffmpeg, ffprobe) = match std::env::consts::OS {
        "windows" => ("ffmpeg/_ffmpeg.zip", "ffmpeg.exe", "ffprobe.exe"),
        "linux" => ("ffmpeg/_ffmpeg.tar.xz", "ffmpeg", "ffprobe"),
        "macos" => {
            registry.register(Some("ffmpeg"), Kind::Tool, "tools", "ffmpeg", "cli", "pair",
                file("video", Root::Tools, "ffmpeg/_ffmpeg.zip", Extract::Pick, &[("ffmpeg", "ffmpeg")]));
            registry.host.adapters.last_mut().unwrap().files.push(
                file("probe", Root::Tools, "ffmpeg/_ffprobe.zip", Extract::Pick, &[("ffprobe", "ffprobe")]));
            return;
        }
        _ => return,
    };
    for (video, probe) in [("bin", "bin"), ("video", "probe")] {
        let program = format!("{video}/{ffmpeg}");
        let inspector = format!("{probe}/{ffprobe}");
        registry.register(Some("ffmpeg"), Kind::Tool, "tools", "ffmpeg", "cli", "pair",
            file("archive", Root::Tools, archive, Extract::Pick,
                &[(&program, "ffmpeg"), (&inspector, "ffprobe")]));
    }
}

#[cfg(test)]
mod tests;
