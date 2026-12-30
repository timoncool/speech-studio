use speech_setup::{Extract, FileSpec, Marker, Parts};

#[path = "../src/ytdlp.rs"]
mod ytdlp;

fn assert_pins(
    size: u64,
    files: &[FileSpec],
    markers: &[Marker],
    ytdlp_asset: &str,
    deno_target: &str,
    suffix: &str,
) {
    let [direct, archive] = files else {
        panic!("{ytdlp_asset}: expected yt-dlp and the Deno archive");
    };
    let [ytdlp_marker, deno_marker] = markers else {
        panic!("{ytdlp_asset}: expected markers for both executables");
    };
    assert_eq!(
        direct.url,
        format!("https://github.com/yt-dlp/yt-dlp/releases/download/2026.12.12/{ytdlp_asset}")
    );
    assert_eq!(
        archive.url,
        format!("https://github.com/denoland/deno/releases/download/v2.9.10/deno-{deno_target}.zip")
    );
    for file in files {
        assert!(file.size > 0, "empty file: {}", file.url);
        assert_eq!(file.sha256.len(), 64, "invalid SHA-256 length: {}", file.url);
        assert!(
            file.sha256.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')),
            "invalid SHA-256 characters: {}",
            file.url
        );
    }
    assert_eq!(size, direct.size + archive.size, "wrong total: {ytdlp_asset}");

    assert_eq!(direct.extract, Extract::None);
    assert_eq!(direct.dest_rel, format!("tools/yt-dlp/yt-dlp{suffix}"));
    assert_eq!(ytdlp_marker.rel, direct.dest_rel);
    assert_eq!(ytdlp_marker.expect, direct.size);
    assert_eq!(archive.extract, Extract::Flat);
    assert_eq!(archive.dest_rel, "tools/yt-dlp/_deno.zip");
    assert_eq!(deno_marker.rel, format!("tools/yt-dlp/deno{suffix}"));
    assert_eq!(deno_marker.expect, 0);
}

#[test]
fn windows_pins() {
    let parts = ytdlp::WINDOWS;
    assert_pins(
        parts.size,
        parts.files,
        parts.markers,
        "yt-dlp.exe",
        "x86_64-pc-windows-msvc",
        ".exe",
    );
}

#[test]
fn linux_pins() {
    let parts = ytdlp::LINUX;
    assert_pins(
        parts.size,
        parts.files,
        parts.markers,
        "yt-dlp_linux",
        "x86_64-unknown-linux-gnu",
        "",
    );
}

fn assert_macos_pins(size: u64, files: &[FileSpec]) {
    assert_pins(
        size,
        files,
        ytdlp::MACOS.markers,
        "yt-dlp_macos",
        "aarch64-apple-darwin",
        "",
    );
    assert_eq!(size, 77_540_503);
    assert_eq!(files[0].size, 37_929_376);
    assert_eq!(
        files[0].sha256,
        "1f5896e8d8f6a29c97ce1b9831923284cbe852d086a52b9d7286065e5bbed619"
    );
    assert_eq!(files[1].size, 39_611_127);
    assert_eq!(
        files[1].sha256,
        "ca251cc3a3e5372d6e3e45fe897f618b85b810996d23397d5c07c2581e7d0b85",
        "wrong macOS Deno digest"
    );
}

#[test]
fn macos_pins() {
    assert_macos_pins(ytdlp::MACOS.size, ytdlp::MACOS.files);
}

#[test]
#[should_panic(expected = "invalid SHA-256 length")]
fn rejects_old_macos_deno_digest() {
    let mut files = ytdlp::MACOS.files.to_vec();
    files[1].sha256 = "09a92f9c78ae8f6215631156dd5585f038aa81f9e20d185d76f8a7dcfe925e17f";
    assert_macos_pins(ytdlp::MACOS.size, &files);
}

#[test]
#[should_panic(expected = "wrong macOS Deno digest")]
fn rejects_well_formed_but_wrong_macos_deno_digest() {
    let mut files = ytdlp::MACOS.files.to_vec();
    files[1].sha256 = files[0].sha256;
    assert_macos_pins(ytdlp::MACOS.size, &files);
}

#[test]
#[should_panic(expected = "wrong total: yt-dlp_macos")]
fn rejects_old_macos_total() {
    let mut parts = ytdlp::MACOS;
    parts.size = 77_251_359;
    assert_macos_pins(parts.size, parts.files);
}

#[test]
fn host_manifest_matches_platform_pins() {
    #[cfg(windows)]
    let expected = ytdlp::WINDOWS;
    #[cfg(target_os = "linux")]
    let expected = ytdlp::LINUX;
    #[cfg(target_os = "macos")]
    let expected = ytdlp::MACOS;

    let component = speech_setup::manifest()
        .into_iter()
        .find(|c| c.id == "ytdlp")
        .expect("missing ytdlp component");
    assert_eq!(component.size, expected.size);
    assert_eq!(component.files.len(), expected.files.len());
    for (file, pin) in component.files.iter().zip(expected.files) {
        assert_eq!(file.url, pin.url);
        assert_eq!(file.dest_rel, pin.dest_rel);
        assert_eq!(file.size, pin.size);
        assert_eq!(file.sha256, pin.sha256);
        assert_eq!(file.extract, pin.extract);
    }
    assert_eq!(component.markers.len(), expected.markers.len());
    for (marker, pin) in component.markers.iter().zip(expected.markers) {
        assert_eq!(marker.rel, pin.rel);
        assert_eq!(marker.expect, pin.expect);
    }
}
