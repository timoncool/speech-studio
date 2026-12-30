use super::{Extract, FileSpec, Marker, Parts};

#[cfg(any(test, windows))]
pub(super) const WINDOWS: Parts = Parts {
    size: 67_908_347,
    files: &[
        FileSpec {
            url: "https://github.com/yt-dlp/yt-dlp/releases/download/2026.12.12/yt-dlp.exe",
            dest_rel: "tools/yt-dlp/yt-dlp.exe",
            size: 23_676_803,
            sha256: "4ecf269cf8d492df9a1e5c8b52658a2b531bb18cb7739045229707fa3d8c76b6",
            extract: Extract::None,
        },
        FileSpec {
            url: "https://github.com/denoland/deno/releases/download/v2.9.10/deno-x86_64-pc-windows-msvc.zip",
            dest_rel: "tools/yt-dlp/_deno.zip",
            size: 44_231_544,
            sha256: "a450f28de01bcad49005eb4a1963883e871c19a0a1f642292882e5d079f3482d",
            extract: Extract::Flat,
        },
    ],
    markers: &[
        Marker {
            rel: "tools/yt-dlp/yt-dlp.exe",
            expect: 23_676_803,
        },
        Marker {
            rel: "tools/yt-dlp/deno.exe",
            expect: 0,
        },
    ],
};

#[cfg(any(test, target_os = "linux"))]
pub(super) const LINUX: Parts = Parts {
    size: 84_449_928,
    files: &[
        FileSpec {
            url: "https://github.com/yt-dlp/yt-dlp/releases/download/2026.12.12/yt-dlp_linux",
            dest_rel: "tools/yt-dlp/yt-dlp",
            size: 41_443_808,
            sha256: "57fb976d662123be366065e364f0f4a8924007c2988c7b1ca3b309201333cc7a",
            extract: Extract::None,
        },
        FileSpec {
            url: "https://github.com/denoland/deno/releases/download/v2.9.10/deno-x86_64-unknown-linux-gnu.zip",
            dest_rel: "tools/yt-dlp/_deno.zip",
            size: 43_006_120,
            sha256: "8ce63c0f2940d01c56d01c24669876398f2308ace98791f0648e882e09cb2b63",
            extract: Extract::Flat,
        },
    ],
    markers: &[
        Marker {
            rel: "tools/yt-dlp/yt-dlp",
            expect: 41_443_808,
        },
        Marker {
            rel: "tools/yt-dlp/deno",
            expect: 0,
        },
    ],
};

#[cfg(any(test, target_os = "macos"))]
pub(super) const MACOS: Parts = Parts {
    size: 77_540_503,
    files: &[
        FileSpec {
            url: "https://github.com/yt-dlp/yt-dlp/releases/download/2026.12.12/yt-dlp_macos",
            dest_rel: "tools/yt-dlp/yt-dlp",
            size: 37_929_376,
            sha256: "1f5896e8d8f6a29c97ce1b9831923284cbe852d086a52b9d7286065e5bbed619",
            extract: Extract::None,
        },
        FileSpec {
            url: "https://github.com/denoland/deno/releases/download/v2.9.10/deno-aarch64-apple-darwin.zip",
            dest_rel: "tools/yt-dlp/_deno.zip",
            size: 39_611_127,
            sha256: "ca251cc3a3e5372d6e3e45fe897f618b85b810996d23397d5c07c2581e7d0b85",
            extract: Extract::Flat,
        },
    ],
    markers: &[
        Marker {
            rel: "tools/yt-dlp/yt-dlp",
            expect: 37_929_376,
        },
        Marker {
            rel: "tools/yt-dlp/deno",
            expect: 0,
        },
    ],
};
