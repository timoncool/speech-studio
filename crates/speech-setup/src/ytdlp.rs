use super::{Extract, FileSpec, Marker, Parts};

#[cfg(any(test, windows))]
pub(super) const WINDOWS: Parts = Parts {
    size: 67_994_779,
    files: &[
        FileSpec {
            url: "https://github.com/yt-dlp/yt-dlp/releases/download/2026.12.06/yt-dlp.exe",
            dest_rel: "tools/yt-dlp/yt-dlp.exe",
            size: 23_634_477,
            sha256: "ac8abef21e2c2a6a341cff7969b05497aad40390b22beb5ab1bd1cdcf8792df5",
            extract: Extract::None,
        },
        FileSpec {
            url: "https://github.com/denoland/deno/releases/download/v2.9.9/deno-x86_64-pc-windows-msvc.zip",
            dest_rel: "tools/yt-dlp/_deno.zip",
            size: 44_360_302,
            sha256: "efdeb5d780faba02b4af2dddaaae6b360c188f97f0e43774df56e0240b7aeade",
            extract: Extract::Flat,
        },
    ],
    markers: &[
        Marker {
            rel: "tools/yt-dlp/yt-dlp.exe",
            expect: 23_634_477,
        },
        Marker {
            rel: "tools/yt-dlp/deno.exe",
            expect: 0,
        },
    ],
};

#[cfg(any(test, target_os = "linux"))]
pub(super) const LINUX: Parts = Parts {
    size: 84_280_979,
    files: &[
        FileSpec {
            url: "https://github.com/yt-dlp/yt-dlp/releases/download/2026.12.06/yt-dlp_linux",
            dest_rel: "tools/yt-dlp/yt-dlp",
            size: 41_146_552,
            sha256: "babeaad74de6d6457ea026b3934fff8de57e0d65a353d93895957af07c427046",
            extract: Extract::None,
        },
        FileSpec {
            url: "https://github.com/denoland/deno/releases/download/v2.9.9/deno-x86_64-unknown-linux-gnu.zip",
            dest_rel: "tools/yt-dlp/_deno.zip",
            size: 43_134_427,
            sha256: "96d071a7efe3104f3aab665ea4cfd7be8268a9b0e1ecdb4648b0108da91dd909",
            extract: Extract::Flat,
        },
    ],
    markers: &[
        Marker {
            rel: "tools/yt-dlp/yt-dlp",
            expect: 41_146_552,
        },
        Marker {
            rel: "tools/yt-dlp/deno",
            expect: 0,
        },
    ],
};

#[cfg(any(test, target_os = "macos"))]
pub(super) const MACOS: Parts = Parts {
    size: 77_221_359,
    files: &[
        FileSpec {
            url: "https://github.com/yt-dlp/yt-dlp/releases/download/2026.12.06/yt-dlp_macos",
            dest_rel: "tools/yt-dlp/yt-dlp",
            size: 37_491_008,
            sha256: "4cc85940e10e5d7f8705d1461dba87fda6d9f703fc3ea3de978349c4492c1417",
            extract: Extract::None,
        },
        FileSpec {
            url: "https://github.com/denoland/deno/releases/download/v2.9.9/deno-aarch64-apple-darwin.zip",
            dest_rel: "tools/yt-dlp/_deno.zip",
            size: 39_730_351,
            sha256: "09a92f9c78ae8f6215631156dd5585f038aa81f9e20d185d6f8a7dcfe925e17f",
            extract: Extract::Flat,
        },
    ],
    markers: &[
        Marker {
            rel: "tools/yt-dlp/yt-dlp",
            expect: 37_491_008,
        },
        Marker {
            rel: "tools/yt-dlp/deno",
            expect: 0,
        },
    ],
};
