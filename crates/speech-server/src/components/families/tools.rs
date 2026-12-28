use super::*;

pub(super) fn register(registry: &mut Registry) {
    let (archive, ffmpeg, ffprobe) = match std::env::consts::OS {
        "windows" => ("ffmpeg/_ffmpeg.zip", "ffmpeg.exe", "ffprobe.exe"),
        "linux" => ("ffmpeg/_ffmpeg.tar.xz", "ffmpeg", "ffprobe"),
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
