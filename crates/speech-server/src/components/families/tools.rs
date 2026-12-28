use super::*;

pub(super) fn register(registry: &mut Registry) {
    let (archive, ffmpeg, ffprobe) = match std::env::consts::OS {
        "windows" => ("ffmpeg/_ffmpeg.zip", "bin/ffmpeg.exe", "bin/ffprobe.exe"),
        "linux" => ("ffmpeg/_ffmpeg.tar.xz", "bin/ffmpeg", "bin/ffprobe"),
        _ => return,
    };
    registry.register(Some("ffmpeg"), Kind::Tool, "tools", "ffmpeg", "cli", "pair",
        file("archive", Root::Tools, archive, Extract::Pick, &[(ffmpeg, "ffmpeg"), (ffprobe, "ffprobe")]));
}
