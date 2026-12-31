//! The published `audiocpp_server` of the studios (fork timoncool/audio.cpp) and what it needs to start:
//! one build per CUDA major, chosen by the card, a Vulkan build for
//! other cards and a processor build, and the CUDA libraries a CUDA build imports. A studio downloads the assets into its own folders and checks the libraries before
//! it starts the server (`missing_libraries`); without them Windows refuses the program (0xC0000135).

use std::path::Path;

/// One file to download: an archive of the server or a wheel of CUDA libraries, pinned by size and sha256.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Asset {
    pub url: &'static str,
    /// The file name of the download.
    pub file: &'static str,
    pub size: u64,
    pub sha256: &'static str,
}

/// A build of the server.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Build {
    /// SASS 7.5-12.0a without PTX, cudart linked in; cuBLAS 13 and cuFFT 12 beside it or on PATH. Driver 580+.
    Cuda13,
    /// SASS 5.2-12.0a without PTX; cudart 12, cuBLAS 12 and cuFFT 11 from [`CUDA12_RUNTIME`]. Driver 525+.
    Cuda12,
    /// Any card with a Vulkan driver (AMD, Intel; NVIDIA only when chosen, not in «auto»).
    Vulkan,
    /// The processor alone.
    Cpu,
    /// A Mac on Apple silicon: Metal and the processor in one program.
    Metal,
}

/// The oldest card of each build and the CUDA version its driver has to report (cuDriverGetVersion: 1000 * major + 10
/// * minor); minor version compatibility runs 13.x and 12.9 on the first driver of their major.
pub const CUDA13_OLDEST: (u32, u32) = (7, 5);
pub const CUDA13_DRIVER_API: u32 = 13_000;
pub const CUDA12_OLDEST: (u32, u32) = (5, 2);
pub const CUDA12_DRIVER_API: u32 = 12_000;

impl Build {
    /// The build for a card of this compute capability on a driver of this CUDA version: CUDA 13 where it runs, else
    /// CUDA 12.9; None — neither.
    pub fn for_card(compute: (u32, u32), cuda_driver: u32) -> Option<Build> {
        if compute >= CUDA13_OLDEST && cuda_driver >= CUDA13_DRIVER_API {
            Some(Build::Cuda13)
        } else if compute >= CUDA12_OLDEST && cuda_driver >= CUDA12_DRIVER_API {
            Some(Build::Cuda12)
        } else {
            None
        }
    }

    /// The backend the server of this build is started with.
    pub const fn backend(self) -> crate::Backend {
        match self {
            Build::Cuda13 | Build::Cuda12 => crate::Backend::Cuda,
            Build::Vulkan => crate::Backend::Vulkan,
            Build::Cpu => crate::Backend::Cpu,
            Build::Metal => crate::Backend::Metal,
        }
    }

    /// The build of this Mac: Metal on Apple silicon; None off macOS and on an Intel Mac, for which none is published.
    pub const fn for_this_mac() -> Option<Build> {
        if cfg!(all(target_os = "macos", target_arch = "aarch64")) {
            Some(Build::Metal)
        } else {
            None
        }
    }

    /// The folder of the build under the program's tools folder; the archive unpacks flat into it.
    pub const fn folder(self) -> &'static str {
        match self {
            Build::Cuda13 => "audiocpp",
            Build::Cuda12 => "audiocpp-cuda12",
            Build::Vulkan => "audiocpp-vulkan",
            Build::Cpu => "audiocpp-cpu",
            Build::Metal => "audiocpp-metal",
        }
    }

    /// The archive of the build: on Windows the program and the VC++ 14.51 libraries it needs (msvcp140, msvcp140_1,
    /// msvcp140_codecvt_ids, vcruntime140, vcruntime140_1, vcomp140), on Linux the program and libgomp, on a Mac with
    /// Apple silicon the Metal program. None where a build is not published (Metal off the Mac, the others on it).
    pub const fn server(self) -> Option<Asset> {
        if cfg!(all(windows, target_arch = "x86_64")) {
            match self {
                Build::Cuda13 => Some(SERVER_WIN_CUDA13),
                Build::Cuda12 => Some(SERVER_WIN_CUDA12),
                Build::Vulkan => Some(SERVER_WIN_VULKAN),
                Build::Cpu => Some(SERVER_WIN_CPU),
                Build::Metal => None,
            }
        } else if cfg!(all(target_os = "linux", target_arch = "x86_64")) {
            match self {
                Build::Cuda13 => Some(SERVER_LINUX_CUDA13),
                Build::Cuda12 => Some(SERVER_LINUX_CUDA12),
                Build::Vulkan => Some(SERVER_LINUX_VULKAN),
                Build::Cpu => Some(SERVER_LINUX_CPU),
                Build::Metal => None,
            }
        } else if cfg!(all(target_os = "macos", target_arch = "aarch64")) {
            match self {
                Build::Metal => Some(SERVER_MACOS),
                Build::Cuda13 | Build::Cuda12 | Build::Vulkan | Build::Cpu => None,
            }
        } else {
            None
        }
    }

    /// The CUDA libraries the program imports and the archive does not carry.
    pub const fn libraries(self) -> &'static [&'static str] {
        if !cfg!(windows) {
            return &[];
        }
        match self {
            Build::Cuda13 => &["cublas64_13.dll", "cublasLt64_13.dll", "cufft64_12.dll"],
            Build::Cuda12 => &["cudart64_12.dll", "cublas64_12.dll", "cublasLt64_12.dll", "cufft64_11.dll"],
            Build::Vulkan | Build::Cpu | Build::Metal => &[],
        }
    }
}

/// The Windows archives of the builds (release server-5367e6d4): the program, its ggml modules (one ggml-cpu-* per
/// instruction level, loaded by cpuid) and the VC++ libraries.
pub const SERVER_WIN_CUDA13: Asset = Asset {
    url: "https://github.com/timoncool/audio.cpp/releases/download/server-5367e6d4/audiocpp-server-win-cuda13-x64-r2.zip",
    file: "audiocpp-server-win-cuda13-x64-r2.zip",
    size: 151_767_722,
    sha256: "8b81c43091d808d5af4d2bd4dcc644dab792af0793378a693b63114a67a1fb17",
};
pub const SERVER_WIN_CUDA12: Asset = Asset {
    url: "https://github.com/timoncool/audio.cpp/releases/download/server-5367e6d4/audiocpp-server-win-cuda12-x64-r2.zip",
    file: "audiocpp-server-win-cuda12-x64-r2.zip",
    size: 199_706_139,
    sha256: "c9e464ea2483db5229b14a38cec23a7a3b5bada1a2a2f4b009f0011cba1a0060",
};
pub const SERVER_WIN_VULKAN: Asset = Asset {
    url: "https://github.com/timoncool/audio.cpp/releases/download/server-5367e6d4/audiocpp-server-win-vulkan-x64-r2.zip",
    file: "audiocpp-server-win-vulkan-x64-r2.zip",
    size: 49_656_250,
    sha256: "4c0e58e802f66555c0fbbebabcf479df8b1dac38d2cf159b0c9070fd85e0845a",
};
pub const SERVER_WIN_CPU: Asset = Asset {
    url: "https://github.com/timoncool/audio.cpp/releases/download/server-5367e6d4/audiocpp-server-win-cpu-x64-r2.zip",
    file: "audiocpp-server-win-cpu-x64-r2.zip",
    size: 32_369_917,
    sha256: "625c90c5b681c9929156625441229cbf55f4c66fdf2beb5108e314d21d7c3a6b",
};

/// The Linux x86-64 archives of the builds (release server-5367e6d4; Ubuntu 22.04, glibc 2.35): the program (mode 0755)
/// and libgomp, RUNPATH $ORIGIN, ../../models/higgs-engine (CUDA 13 libraries) and ../../models/cuda12-runtime (CUDA 12.9).
pub const SERVER_LINUX_CUDA13: Asset = Asset {
    url: "https://github.com/timoncool/audio.cpp/releases/download/server-5367e6d4/audiocpp-server-linux-cuda13-x64.tar.gz",
    file: "audiocpp-server-linux-cuda13-x64.tar.gz",
    size: 172_608_432,
    sha256: "1229f573d307dd9055261a7cc6da053a446b98e6abd05678824d21d83cef3402",
};
pub const SERVER_LINUX_CUDA12: Asset = Asset {
    url: "https://github.com/timoncool/audio.cpp/releases/download/server-5367e6d4/audiocpp-server-linux-cuda12-x64.tar.gz",
    file: "audiocpp-server-linux-cuda12-x64.tar.gz",
    size: 220_838_191,
    sha256: "d96f2d8dc2178ff385f1c85539856718f15b5d77cdd2d64fc1e9cfa2e5760c03",
};
pub const SERVER_LINUX_VULKAN: Asset = Asset {
    url: "https://github.com/timoncool/audio.cpp/releases/download/server-5367e6d4/audiocpp-server-linux-vulkan-x64.tar.gz",
    file: "audiocpp-server-linux-vulkan-x64.tar.gz",
    size: 70_303_029,
    sha256: "e5af2f5814a3df668b1727f6ebeebc719333bbef5f84c4a915a41f851092c5a7",
};
pub const SERVER_LINUX_CPU: Asset = Asset {
    url: "https://github.com/timoncool/audio.cpp/releases/download/server-5367e6d4/audiocpp-server-linux-cpu-x64.tar.gz",
    file: "audiocpp-server-linux-cpu-x64.tar.gz",
    size: 52_724_300,
    sha256: "0e86ab5e94560684bb60c992551be3d920ddf5224a22ac29d2be87adb57a0cae",
};

/// The macOS arm64 archive of the Metal build (release server-6d6cb6a5): the program with its libraries.
pub const SERVER_MACOS: Asset = Asset {
    url: "https://github.com/timoncool/audio.cpp/releases/download/server-6d6cb6a5/audiocpp-server-macos-arm64-metal.tar.gz",
    file: "audiocpp-server-macos-arm64-metal.tar.gz",
    size: 17_535_293,
    sha256: "fa5afc009fbafb09c48bfc48b8e15a77256d52623d72bd855d0f0664ddb1f345",
};

/// Speech's fixed archives, independent of the release selected by [`Build::server`].
pub mod legacy {
    use super::Asset;

    pub const SERVER_WIN_CUDA13: Asset = Asset {
        url: "https://github.com/timoncool/audio.cpp/releases/download/server-b257ecbf/audiocpp-server-win-cuda13-x64.zip",
        file: "audiocpp-server-win-cuda13-x64.zip",
        size: 141_810_158,
        sha256: "9aa6a886353169669c5c9d832ae9c0bcf414387208a4e8d7f027a6613e17a927",
    };
    pub const SERVER_WIN_CUDA12: Asset = Asset {
        url: "https://github.com/timoncool/audio.cpp/releases/download/server-b257ecbf/audiocpp-server-win-cuda12-x64.zip",
        file: "audiocpp-server-win-cuda12-x64.zip",
        size: 189_343_484,
        sha256: "17dd9fbdd60b1c1b9ced2109d88b8ad70bcbba6d0598a826fca00ef7f6c2a0e1",
    };
    pub const SERVER_WIN_VULKAN: Asset = Asset {
        url: "https://github.com/timoncool/audio.cpp/releases/download/server-b257ecbf/audiocpp-server-win-vulkan-x64.zip",
        file: "audiocpp-server-win-vulkan-x64.zip",
        size: 40_680_890,
        sha256: "74325ed6eaa0c2839c10cb27ac4ed98869eea16ba8bdbd6a0dfbb88cdc9b43fe",
    };
    pub const SERVER_WIN_CPU: Asset = Asset {
        url: "https://github.com/timoncool/audio.cpp/releases/download/server-b257ecbf/audiocpp-server-win-cpu-x64.zip",
        file: "audiocpp-server-win-cpu-x64.zip",
        size: 23_394_709,
        sha256: "3264e9ec94c41e85ca3733422c98e2a49152e79d8c15b3fb71278215d291b62e",
    };
    pub const SERVER_LINUX_CUDA13: Asset = Asset {
        url: "https://github.com/timoncool/audio.cpp/releases/download/server-b257ecbf/audiocpp-server-linux-cuda13-x64.tar.gz",
        file: "audiocpp-server-linux-cuda13-x64.tar.gz",
        size: 155_960_253,
        sha256: "f28bb6537a3f5fbd5565258dd45ccc56a23c6d7618f447ae010777d68ee51e0c",
    };
    pub const SERVER_LINUX_CUDA12: Asset = Asset {
        url: "https://github.com/timoncool/audio.cpp/releases/download/server-b257ecbf/audiocpp-server-linux-cuda12-x64.tar.gz",
        file: "audiocpp-server-linux-cuda12-x64.tar.gz",
        size: 203_802_062,
        sha256: "6a02cead788e4c1ce54b38fa428e9be529d09b978c5dee058370a4fd53bd2822",
    };
    pub const SERVER_LINUX_VULKAN: Asset = Asset {
        url: "https://github.com/timoncool/audio.cpp/releases/download/server-b257ecbf/audiocpp-server-linux-vulkan-x64.tar.gz",
        file: "audiocpp-server-linux-vulkan-x64.tar.gz",
        size: 54_377_753,
        sha256: "447640c26e1a246bb88ac91a5c111c8a4acb779f673473802fd8c1104ee6a08b",
    };
    pub const SERVER_LINUX_CPU: Asset = Asset {
        url: "https://github.com/timoncool/audio.cpp/releases/download/server-b257ecbf/audiocpp-server-linux-cpu-x64.tar.gz",
        file: "audiocpp-server-linux-cpu-x64.tar.gz",
        size: 36_823_392,
        sha256: "d5fdb22e1b069e8712705391af53d0364cf35d89aceb4f47a892d2b54595a43b",
    };
    pub const SERVER_MACOS: Asset = Asset {
        url: "https://github.com/timoncool/audio.cpp/releases/download/server-6d6cb6a5/audiocpp-server-macos-arm64-metal.tar.gz",
        file: "audiocpp-server-macos-arm64-metal.tar.gz",
        size: 17_535_293,
        sha256: "fa5afc009fbafb09c48bfc48b8e15a77256d52623d72bd855d0f0664ddb1f345",
    };
}

/// Observations from one installation, not a grant supplied by the catalogue.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MatServer<'a> {
    pub url: &'a str,
    pub archive: (u64, &'a str),
    pub os: &'a str,
    pub arch: &'a str,
    pub build: Build,
    pub abi: &'a str,
    pub program: (u64, &'a str),
    pub ort: &'a [(&'a str, u64, &'a str)],
    pub version: &'a str,
    pub git: &'a str,
    pub family: &'a str,
    pub task: &'a str,
    pub mode: crate::Mode,
    pub request_params: &'a [&'a str],
}

// Only independently reviewed publications belong here, never local builds or /health claims.
const SPEECH_MAT_SERVERS: &[MatServer<'static>] = &[
    MatServer {
        url: SERVER_LINUX_CPU.url, archive: (SERVER_LINUX_CPU.size, SERVER_LINUX_CPU.sha256),
        os: "linux", arch: "x86_64", build: Build::Cpu, abi: "v1",
        program: (79_643_680, "02f8efbcf46c13574c57271457d146826cc79a8dee46c9d5ed543f8355b7724e"),
        ort: &[("libonnxruntime.so", 29_345_384, "a96f132e5eb5ca04e23a7d2fc1078fb95aa591e8d71d0f237702ece3a1e0f4ea")],
        version: "5367e6d4", git: "5367e6d4", family: "mat_tts_v3", task: "tts",
        mode: crate::Mode::Streaming, request_params: &["seed", "gender", "emotion", "style", "prev_text", "ref_mode"],
    },
    MatServer {
        url: SERVER_LINUX_CUDA12.url, archive: (SERVER_LINUX_CUDA12.size, SERVER_LINUX_CUDA12.sha256),
        os: "linux", arch: "x86_64", build: Build::Cuda12, abi: "v1",
        program: (81_057_560, "a816ba34166a56f207afe32e3a8f5a1e9a202cfd4faae0a683553157b6145ccf"),
        ort: &[("libonnxruntime.so", 29_345_384, "a96f132e5eb5ca04e23a7d2fc1078fb95aa591e8d71d0f237702ece3a1e0f4ea")],
        version: "5367e6d4", git: "5367e6d4", family: "mat_tts_v3", task: "tts",
        mode: crate::Mode::Streaming, request_params: &["seed", "gender", "emotion", "style", "prev_text", "ref_mode"],
    },
    MatServer {
        url: SERVER_LINUX_CUDA13.url, archive: (SERVER_LINUX_CUDA13.size, SERVER_LINUX_CUDA13.sha256),
        os: "linux", arch: "x86_64", build: Build::Cuda13, abi: "v1",
        program: (80_627_496, "3844646a73a4eba020d2fc3ef754ab2edad161fbc204cbad52cbce39714c4686"),
        ort: &[("libonnxruntime.so", 29_345_384, "a96f132e5eb5ca04e23a7d2fc1078fb95aa591e8d71d0f237702ece3a1e0f4ea")],
        version: "5367e6d4", git: "5367e6d4", family: "mat_tts_v3", task: "tts",
        mode: crate::Mode::Streaming, request_params: &["seed", "gender", "emotion", "style", "prev_text", "ref_mode"],
    },
    MatServer {
        url: SERVER_LINUX_VULKAN.url, archive: (SERVER_LINUX_VULKAN.size, SERVER_LINUX_VULKAN.sha256),
        os: "linux", arch: "x86_64", build: Build::Vulkan, abi: "v1",
        program: (79_643_680, "31c7489694079cab8147aa2af56cb03c898a7e9d23821b186462e6ecf520d2e2"),
        ort: &[("libonnxruntime.so", 29_345_384, "a96f132e5eb5ca04e23a7d2fc1078fb95aa591e8d71d0f237702ece3a1e0f4ea")],
        version: "5367e6d4", git: "5367e6d4", family: "mat_tts_v3", task: "tts",
        mode: crate::Mode::Streaming, request_params: &["seed", "gender", "emotion", "style", "prev_text", "ref_mode"],
    },
    MatServer {
        url: SERVER_WIN_CPU.url, archive: (SERVER_WIN_CPU.size, SERVER_WIN_CPU.sha256),
        os: "windows", arch: "x86_64", build: Build::Cpu, abi: "v1",
        program: (48_278_016, "0c9295471885c887d4194512dc5370588ee7a88da01fc6d7533a572e3ea18f17"),
        ort: &[("onnxruntime.dll", 17_253_728, "cb2fa518b18356617f6f9f460c012501da2819ec7e5c1d80bd8f5de20492db0c")],
        version: "5367e6d4", git: "5367e6d4", family: "mat_tts_v3", task: "tts",
        mode: crate::Mode::Streaming, request_params: &["seed", "gender", "emotion", "style", "prev_text", "ref_mode"],
    },
    MatServer {
        url: SERVER_WIN_CUDA12.url, archive: (SERVER_WIN_CUDA12.size, SERVER_WIN_CUDA12.sha256),
        os: "windows", arch: "x86_64", build: Build::Cuda12, abi: "v1",
        program: (49_737_216, "f72df1d242cc7a0edd87bc2b16767d85794003bd6b84d3df751231a73814d10b"),
        ort: &[("onnxruntime.dll", 17_253_728, "cb2fa518b18356617f6f9f460c012501da2819ec7e5c1d80bd8f5de20492db0c")],
        version: "5367e6d4", git: "5367e6d4", family: "mat_tts_v3", task: "tts",
        mode: crate::Mode::Streaming, request_params: &["seed", "gender", "emotion", "style", "prev_text", "ref_mode"],
    },
    MatServer {
        url: SERVER_WIN_CUDA13.url, archive: (SERVER_WIN_CUDA13.size, SERVER_WIN_CUDA13.sha256),
        os: "windows", arch: "x86_64", build: Build::Cuda13, abi: "v1",
        program: (49_528_320, "68d532434090cd63e0a2cf58be17ee7cbe9288884b90b2e4ec1953bd2f7e2e66"),
        ort: &[("onnxruntime.dll", 17_253_728, "cb2fa518b18356617f6f9f460c012501da2819ec7e5c1d80bd8f5de20492db0c")],
        version: "5367e6d4", git: "5367e6d4", family: "mat_tts_v3", task: "tts",
        mode: crate::Mode::Streaming, request_params: &["seed", "gender", "emotion", "style", "prev_text", "ref_mode"],
    },
    MatServer {
        url: SERVER_WIN_VULKAN.url, archive: (SERVER_WIN_VULKAN.size, SERVER_WIN_VULKAN.sha256),
        os: "windows", arch: "x86_64", build: Build::Vulkan, abi: "v1",
        program: (48_278_016, "e3ed25df6a7139cf9caa25fef73e52d36a906954c7a784110ec4dbe8eecb9527"),
        ort: &[("onnxruntime.dll", 17_253_728, "cb2fa518b18356617f6f9f460c012501da2819ec7e5c1d80bd8f5de20492db0c")],
        version: "5367e6d4", git: "5367e6d4", family: "mat_tts_v3", task: "tts",
        mode: crate::Mode::Streaming, request_params: &["seed", "gender", "emotion", "style", "prev_text", "ref_mode"],
    },
];

impl MatServer<'_> {
    /// Validate against the exact published target before granting Speech the Mat route.
    pub fn verify_speech(&self, model: &crate::ModelEntry, health: &serde_json::Value) -> Result<(), crate::AcppError> {
        let pin = SPEECH_MAT_SERVERS.iter().find(|pin| {
            pin.os == std::env::consts::OS && pin.arch == std::env::consts::ARCH
                && pin.build == self.build && pin.url == self.url
        }).ok_or_else(|| crate::AcppError::Protocol("no verified Speech Mat-TTS archive for target".into()))?;
        self.verify_pin(pin, model, health)
    }

    fn verify_pin(&self, pin: &MatServer<'_>, model: &crate::ModelEntry, health: &serde_json::Value) -> Result<(), crate::AcppError> {
        if self != pin || self.ort.is_empty() || self.version.trim().is_empty()
            || self.family != crate::mat_tts_v3::FAMILY || model.family != self.family
            || model.task != self.task || model.mode != self.mode
            || crate::mat_tts_v3::revision(model)? != self.git || health["version"] != self.version
        {
            return Err(crate::AcppError::Protocol("Speech Mat-TTS build or registration mismatch".into()));
        }
        crate::mat_tts_v3::check_build(std::slice::from_ref(model), health)
    }
}

/// The CUDA 12.9 libraries of the CUDA 12 build (PyPI wheels; their `.dll` files unpack flat): cudart 12.9.79,
/// cuBLAS 12.9.2.10 (with cuBLASLt), cuFFT 11.4.1.4. The CUDA 13 build takes the studio's own CUDA 13 runtime.
pub const CUDA12_RUNTIME: &[Asset] = &[
    Asset {
        url: "https://files.pythonhosted.org/packages/59/df/e7c3a360be4f7b93cee39271b792669baeb3846c58a4df6dfcf187a7ffab/nvidia_cuda_runtime_cu12-12.9.79-py3-none-win_amd64.whl",
        file: "nvidia_cuda_runtime_cu12-12.9.79-py3-none-win_amd64.whl",
        size: 3_591_604,
        sha256: "8e018af8fa02363876860388bd10ccb89eb9ab8fb0aa749aaf58430a9f7c4891",
    },
    Asset {
        url: "https://files.pythonhosted.org/packages/20/e2/fc9a0e985249d873150276d5afb02e39a66817fedbf1a385724393e505ed/nvidia_cublas_cu12-12.9.2.10-py3-none-win_amd64.whl",
        file: "nvidia_cublas_cu12-12.9.2.10-py3-none-win_amd64.whl",
        size: 553_162_896,
        sha256: "623f43027d40d44ceadf0043f002bd25cf353e8f13ce90b9a87057019f560661",
    },
    Asset {
        url: "https://files.pythonhosted.org/packages/20/ee/29955203338515b940bd4f60ffdbc073428f25ef9bfbce44c9a066aedc5c/nvidia_cufft_cu12-11.4.1.4-py3-none-win_amd64.whl",
        file: "nvidia_cufft_cu12-11.4.1.4-py3-none-win_amd64.whl",
        size: 200_067_309,
        sha256: "8e5bfaac795e93f80611f807d42844e8e27e340e0cde270dcb6c65386d795b80",
    },
];

/// The libraries of `build` found in none of `dirs` (the program's folder first, then where the studio puts its CUDA
/// runtime): the reason the program would not start.
pub fn missing_libraries(build: Build, dirs: &[&Path]) -> Vec<&'static str> {
    build.libraries().iter().copied().filter(|lib| !dirs.iter().any(|d| d.join(lib).is_file())).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const ARCHIVES: [Asset; 9] = [
        SERVER_WIN_CUDA13, SERVER_WIN_CUDA12, SERVER_WIN_VULKAN, SERVER_WIN_CPU,
        SERVER_LINUX_CUDA13, SERVER_LINUX_CUDA12, SERVER_LINUX_VULKAN, SERVER_LINUX_CPU,
        SERVER_MACOS,
    ];

    const LEGACY: [Asset; 9] = [
        legacy::SERVER_WIN_CUDA13, legacy::SERVER_WIN_CUDA12, legacy::SERVER_WIN_VULKAN, legacy::SERVER_WIN_CPU,
        legacy::SERVER_LINUX_CUDA13, legacy::SERVER_LINUX_CUDA12, legacy::SERVER_LINUX_VULKAN, legacy::SERVER_LINUX_CPU,
        legacy::SERVER_MACOS,
    ];

    const FILES: [&str; 9] = [
        "audiocpp-server-win-cuda13-x64.zip",
        "audiocpp-server-win-cuda12-x64.zip",
        "audiocpp-server-win-vulkan-x64.zip",
        "audiocpp-server-win-cpu-x64.zip",
        "audiocpp-server-linux-cuda13-x64.tar.gz",
        "audiocpp-server-linux-cuda12-x64.tar.gz",
        "audiocpp-server-linux-vulkan-x64.tar.gz",
        "audiocpp-server-linux-cpu-x64.tar.gz",
        "audiocpp-server-macos-arm64-metal.tar.gz",
    ];

    #[test]
    fn speech_keeps_the_original_archives() {
        let pins = [
            (141_810_158, "9aa6a886353169669c5c9d832ae9c0bcf414387208a4e8d7f027a6613e17a927"),
            (189_343_484, "17dd9fbdd60b1c1b9ced2109d88b8ad70bcbba6d0598a826fca00ef7f6c2a0e1"),
            (40_680_890, "74325ed6eaa0c2839c10cb27ac4ed98869eea16ba8bdbd6a0dfbb88cdc9b43fe"),
            (23_394_709, "3264e9ec94c41e85ca3733422c98e2a49152e79d8c15b3fb71278215d291b62e"),
            (155_960_253, "f28bb6537a3f5fbd5565258dd45ccc56a23c6d7618f447ae010777d68ee51e0c"),
            (203_802_062, "6a02cead788e4c1ce54b38fa428e9be529d09b978c5dee058370a4fd53bd2822"),
            (54_377_753, "447640c26e1a246bb88ac91a5c111c8a4acb779f673473802fd8c1104ee6a08b"),
            (36_823_392, "d5fdb22e1b069e8712705391af53d0364cf35d89aceb4f47a892d2b54595a43b"),
            (17_535_293, "fa5afc009fbafb09c48bfc48b8e15a77256d52623d72bd855d0f0664ddb1f345"),
        ];
        for (index, archive) in LEGACY.iter().enumerate() {
            let tag = if index == 8 { "server-6d6cb6a5" } else { "server-b257ecbf" };
            let file = FILES[index];
            assert_eq!(archive.file, file);
            assert_eq!(archive.url, format!("https://github.com/timoncool/audio.cpp/releases/download/{tag}/{file}"));
            assert_eq!((archive.size, archive.sha256), pins[index], "{file}");
        }
    }

    #[test]
    fn speech_mat_checks_the_whole_build_and_live_registration() {
        use serde_json::json;
        let model = crate::ModelEntry::mat_tts_v3("mat", Path::new("package"), "1234abcd").unwrap();
        let health = json!({"status":"ok","version":"test","git":"1234abcd"});
        let pin = MatServer {
            url: "https://example.invalid/test.zip",
            archive: (100, "archive digest"),
            os: "windows", arch: "x86_64", build: Build::Cpu, abi: "test",
            program: (120, "program digest"), ort: &[("onnxruntime.dll", 150, "runtime digest")],
            version: "test", git: "1234abcd", family: "mat_tts_v3", task: "tts",
            mode: crate::Mode::Streaming,
            request_params: &["seed", "gender", "emotion", "style", "prev_text", "ref_mode"],
        };
        pin.verify_pin(&pin, &model, &health).unwrap();
        assert!(pin.verify_speech(&model, &health).is_err());
        for changed in [
            MatServer { archive: (99, pin.archive.1), ..pin.clone() },
            MatServer { archive: (100, "wrong"), ..pin.clone() },
            MatServer { program: (120, "wrong"), ..pin.clone() },
            MatServer { ort: &[], ..pin.clone() },
            MatServer { abi: "other", ..pin.clone() },
            MatServer { arch: "aarch64", ..pin.clone() },
            MatServer { build: Build::Vulkan, ..pin.clone() },
            MatServer { version: "other", ..pin.clone() },
            MatServer { family: "audio8_tts", ..pin.clone() },
            MatServer { task: "clon", ..pin.clone() },
            MatServer { mode: crate::Mode::Offline, ..pin.clone() },
            MatServer { request_params: &["seed"], ..pin.clone() },
        ] {
            assert!(changed.verify_pin(&pin, &model, &health).is_err(), "{changed:?}");
        }
        for key in ["status", "git", "version"] {
            let mut forged = health.clone();
            forged[key] = json!("other");
            assert!(pin.verify_pin(&pin, &model, &forged).is_err());
        }
    }

    #[test]
    fn mat3_rejects_legacy_and_requires_the_exact_published_identity() {
        let package = Path::new("models/mat-tts-v3");
        for archive in LEGACY {
            let tag = archive.url.rsplit('/').nth(1).unwrap();
            let git = tag.strip_prefix("server-").unwrap();
            for revision in [&git[..7], git] {
                assert!(matches!(
                    crate::ModelEntry::mat_tts_v3("mat", package, revision),
                    Err(crate::AcppError::Protocol(_))
                ), "{}", archive.file);
            }
        }
    }

    #[test]
    fn published_mat_archives_match_their_program_and_private_runtime() {
        assert_eq!(SPEECH_MAT_SERVERS.len(), 8);
        for asset in ARCHIVES {
            let pins: Vec<_> = SPEECH_MAT_SERVERS.iter().filter(|p| p.url == asset.url).collect();
            if asset == SERVER_MACOS {
                assert!(pins.is_empty());
                continue;
            }
            assert_eq!(pins.len(), 1);
            let pin = pins[0];
            assert_eq!(pin.archive, (asset.size, asset.sha256));
            assert_eq!(pin.program.1.len(), 64);
            assert!(pin.ort.iter().all(|(_, size, sha)| *size > 0 && sha.len() == 64));
            let model = crate::ModelEntry::mat_tts_v3("mat", Path::new("package"), pin.git).unwrap();
            let health = serde_json::json!({"status":"ok","version":pin.version,"git":pin.git});
            pin.verify_pin(pin, &model, &health).unwrap();
            if pin.os == std::env::consts::OS && pin.arch == std::env::consts::ARCH {
                pin.verify_speech(&model, &health).unwrap();
                let wrong = MatServer { program: (pin.program.0, "untrusted"), ..pin.clone() };
                assert!(wrong.verify_speech(&model, &health).is_err());
            }
        }
    }

    #[test]
    fn every_server_archive_names_its_target_and_has_a_digest() {
        for (archive, original) in ARCHIVES.into_iter().zip(FILES) {
            let file = original.replace("-x64.zip", "-x64-r2.zip");
            assert_eq!(archive.file, file);
            assert!(archive.url.ends_with(&format!("/{file}")));
            assert!(archive.size > 0, "{file}");
            assert_eq!(archive.sha256.len(), 64, "{file}");
            assert!(archive.sha256.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')), "{file}");
        }
    }

    #[test]
    fn only_published_builds_are_selected_on_this_target() {
        use crate::Backend;
        let builds = [
            (Build::Cuda13, Backend::Cuda, "audiocpp"),
            (Build::Cuda12, Backend::Cuda, "audiocpp-cuda12"),
            (Build::Vulkan, Backend::Vulkan, "audiocpp-vulkan"),
            (Build::Cpu, Backend::Cpu, "audiocpp-cpu"),
            (Build::Metal, Backend::Metal, "audiocpp-metal"),
        ];
        for (index, (build, backend, folder)) in builds.into_iter().enumerate() {
            let expected = match (std::env::consts::OS, std::env::consts::ARCH, build) {
                ("macos", "aarch64", Build::Metal) => Some(SERVER_MACOS),
                (_, _, Build::Metal) => None,
                ("windows", "x86_64", _) => Some(ARCHIVES[index]),
                ("linux", "x86_64", _) => Some(ARCHIVES[4 + index]),
                _ => None,
            };
            assert_eq!(build.server(), expected, "{build:?}");
            assert_eq!(build.backend(), backend);
            assert_eq!(build.folder(), folder);
        }
    }

    #[test]
    fn the_card_picks_the_build() {
        assert_eq!(Build::for_card((8, 9), 13_040), Some(Build::Cuda13));
        assert_eq!(Build::for_card(CUDA13_OLDEST, CUDA13_DRIVER_API), Some(Build::Cuda13));
        assert_eq!(Build::for_card((8, 6), 12_080), Some(Build::Cuda12), "RTX 30 on driver 566");
        assert_eq!(Build::for_card((6, 1), 13_000), Some(Build::Cuda12), "Pascal");
        assert_eq!(Build::for_card((7, 0), 12_020), Some(Build::Cuda12), "V100");
        assert_eq!(Build::for_card(CUDA12_OLDEST, CUDA12_DRIVER_API), Some(Build::Cuda12), "Maxwell 2 on driver 525");
        assert_eq!(Build::for_card((5, 0), 13_000), None, "Maxwell 1");
        assert_eq!(Build::for_card((8, 6), 11_080), None, "a driver of the CUDA 11 branch");
    }

    #[test]
    fn a_build_names_its_backend_and_folder_and_only_cuda_needs_libraries() {
        assert_eq!(Build::Cuda12.backend(), crate::Backend::Cuda);
        assert_eq!(Build::Vulkan.backend(), crate::Backend::Vulkan);
        assert_eq!(Build::Cpu.backend(), crate::Backend::Cpu);
        assert_eq!(Build::Metal.backend(), crate::Backend::Metal);
        let folders = [Build::Cuda13, Build::Cuda12, Build::Vulkan, Build::Cpu, Build::Metal].map(Build::folder);
        assert_eq!(folders.iter().collect::<std::collections::HashSet<_>>().len(), 5, "{folders:?}");
        assert!(Build::Vulkan.libraries().is_empty() && Build::Cpu.libraries().is_empty() && Build::Metal.libraries().is_empty());
    }

    #[test]
    fn a_mac_on_apple_silicon_takes_the_metal_build_and_no_other_platform_does() {
        let on_apple_silicon = cfg!(all(target_os = "macos", target_arch = "aarch64"));
        assert_eq!(Build::for_this_mac(), on_apple_silicon.then_some(Build::Metal));
        assert_eq!(Build::Metal.server(), on_apple_silicon.then_some(SERVER_MACOS));
        if on_apple_silicon {
            assert!([Build::Cuda13, Build::Cuda12, Build::Vulkan, Build::Cpu].iter().all(|b| b.server().is_none()));
        }
        assert!(SERVER_MACOS.url.ends_with(SERVER_MACOS.file) && SERVER_MACOS.url.contains("/server-6d6cb6a5/"));
        assert_eq!(serde_json::to_value(crate::Backend::Metal).unwrap(), "metal", "the server's config names it so");
    }

    #[test]
    fn a_library_counts_in_any_folder_given() {
        let root = std::env::temp_dir().join(format!("acpp-libs-{}", std::process::id()));
        let (beside, runtime) = (root.join("tools"), root.join("runtime"));
        std::fs::create_dir_all(&beside).unwrap();
        std::fs::create_dir_all(&runtime).unwrap();
        let libs = Build::Cuda12.libraries();
        for (i, lib) in libs.iter().enumerate() {
            std::fs::write(if i % 2 == 0 { beside.join(lib) } else { runtime.join(lib) }, b"x").unwrap();
        }
        assert!(missing_libraries(Build::Cuda12, &[&beside, &runtime]).is_empty());
        if let Some(first) = libs.first() {
            std::fs::remove_file(beside.join(first)).unwrap();
            assert_eq!(missing_libraries(Build::Cuda12, &[&beside, &runtime]), vec![*first]);
        }
        std::fs::remove_dir_all(&root).ok();
    }
}
