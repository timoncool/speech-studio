use super::*;

// A BtbN archive has a revision-specific top directory. The destination is
// always the local FFmpeg slot, not an arbitrary path supplied by a release.
fn stem(path: &str, platform: &str) -> bool {
    let Some(body) = path.strip_prefix("ffmpeg-N-")
        .and_then(|s| s.strip_suffix(&format!("-{platform}-gpl"))) else { return false };
    let Some((number, hash)) = body.split_once("-g") else { return false };
    !number.is_empty() && number.bytes().all(|b| b.is_ascii_digit())
        && (7..=40).contains(&hash.len())
        && hash.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

pub(super) fn register(registry: &mut Registry, doc: &pkg::Catalogue) {
    let (platform, archive, suffix) = match (registry.host.os.as_str(), registry.host.arch.as_str(), registry.host.backend.as_str()) {
        ("windows", "x86_64", "cpu") => ("win64", "ffmpeg/_ffmpeg.zip", ".exe"),
        ("linux", "x86_64", "cpu") => ("linux64", "ffmpeg/_ffmpeg.tar.xz", ""),
        _ => return,
    };
    for file in doc.files() {
        if file.root != Root::Tools || file.path != archive || file.extract != Extract::Pick
            || file.role != "archive" || file.marker.as_deref() != Some(format!("ffmpeg/ffmpeg{suffix}").as_str())
        { continue; }
        let [video, probe] = file.contents.as_slice() else { continue };
        let Some((dir, rest)) = video.path.split_once('/') else { continue };
        if !stem(dir, platform) || rest != format!("bin/ffmpeg{suffix}")
            || probe.path != format!("{dir}/bin/ffprobe{suffix}")
            || video.role != "ffmpeg" || probe.role != "ffprobe"
        { continue; }
        registry.register(Some("ffmpeg"), Kind::Tool, "tools", "ffmpeg", "cli", "pair", FileRule {
            role: "archive".into(), root: Root::Tools, path: archive.into(), extract: Extract::Pick,
            members: BTreeMap::from([(video.path.clone(), "ffmpeg".into()), (probe.path.clone(), "ffprobe".into())]),
        });
    }
}

#[cfg(test)]
mod tests {
    use super::stem;

    #[test]
    fn only_the_host_autobuild_directory_is_allowed() {
        assert!(stem("ffmpeg-N-131207-gda8c815cd5-linux64-gpl", "linux64"));
        for bad in ["ffmpeg-N-131207-gda8c815cd5-win64-gpl", "ffmpeg-N-12-g0000000-linux64-gpl/other",
            "ffmpeg-N--g1234567-linux64-gpl", "ffmpeg-N-2-g0123abcX-linux64-gpl"] {
            assert!(!stem(bad, "linux64"));
        }
    }
}
