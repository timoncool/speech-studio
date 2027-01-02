//! setup — «первый запуск»: манифест всех внешних компонентов (модели, движки-сайдкары, системные
//! библиотеки) + диагностика их наличия на диске + закачка одной кнопкой: свести ручную установку к
//! единственному шагу (драйвер NVIDIA), убрав из README требование ставить CUDA Toolkit, VC++ и
//! качать веса вручную.
//!
//! Каждый скачиваемый файл закреплён: HF — коммитом в URL, GitHub/PyPI/NVIDIA — версией в пути, и у каждого
//! есть точный размер и SHA-256. Файл публикуется только после сверки хэша; архив раскладывается и оставляет
//! рядом запись `<архив>.json` (sha256 архива + что и какого размера он положил) — по ней «установлено»
//! значит «установлено ИМЕННО закреплённой версией», а удаление снимает ровно положенные файлы.
//!
//! Закачка идёт вне GPU-очереди (фоновый менеджер `downloads`, а on-demand догрузка — внутри джобы), кусками
//! по Range с докачкой после обрыва/перезапуска; 429/5xx — ожидание, а не ошибка; общий бюджет соединений на
//! все закачки процесса.
//!
//! Классы источников:
//!   • модели — прямые файлы HF (higgs-q8_0/*, gemma-4 + mmproj, parakeet-tdt int8, nemotron 3
//!     diarization, roformer voc_fv6-Q8_0);
//!   • сайдкары/движки — zip-релизы GitHub (BSRoformer.cpp v0.1.0, llama.cpp b13132 win-cuda-13.5,
//!     onnxruntime 1.31.1, ffmpeg BtbN, deno v2.9.10) + audiocpp_engine.dll (своя сборка с sm_75, GitHub timoncool/Higgs-Ultimate) + yt-dlp.exe 2026.12.12;
//!   • CUDA-runtime — PyPI-wheel'ы NVIDIA (cudart 13.4.92 / cublas 13.8.0.4 / cuDNN 9.27.0.42) + redist cuFFT
//!     12.4.0.43, распаковка *.dll плоско;
//!   • VC++ runtime + OCR-модели — БАНДЛ (кладутся в релиз рядом с exe, как VC++ в Higgs); не качаются,
//!     но статус показываем;
//!   • драйвер NVIDIA — диагностика версии драйвера и compute capability (hw::gpu_report), «скачивание» =
//!     открыть сайт (кнопка во фронте).
//!
//! Сайдкары, движок Higgs и CUDA-библиотеки у каждой платформы свои (модуль `platform`): на Linux это tar-сборки
//! тех же релизов, колёса manylinux и redist NVIDIA linux-x86_64, а VC++ runtime не нужен.

#[macro_use]
extern crate speech_i18n;

pub mod build;
mod installed;
#[cfg(windows)]
mod drama_windows;
#[cfg(windows)]
pub use installed::drama_status::{DramaRuntime, DramaState};
mod selection;
pub mod voxcpm_runner;
mod ytdlp;

/// Pristine transport pins, before a signed component manifest replaces them.
pub const BUNDLED_YTDLP: Parts = platform::YTDLP;
pub use installed::component_status;
pub use selection::component_selection;

/// The mirror of huggingface.co (`hf-mirror.com`), reachable from China without a VPN. Files keep their pinned
/// revision, size and SHA-256, so the mirror is only a host rewrite.
pub const HF_MIRROR_HOST: &str = "hf-mirror.com";
pub const HF_MIRROR_ORIGIN: &str = "https://hf-mirror.com";

static HF_MIRROR: AtomicBool = AtomicBool::new(false);

/// The download source for huggingface.co: true sends every `https://huggingface.co/...` download to the mirror.
/// Set once at startup from the saved setting (or the HF_ENDPOINT environment variable) and read by the downloader.
pub fn set_hf_mirror(on: bool) {
    HF_MIRROR.store(on, Ordering::Relaxed);
}

/// Whether downloads go to hf-mirror.com instead of huggingface.co.
pub fn hf_mirror_on() -> bool {
    HF_MIRROR.load(Ordering::Relaxed)
}

/// Rewrite `https://huggingface.co/...` to `https://hf-mirror.com/...`, leaving every other URL untouched. Only the
/// exact host matches: a lookalike such as `huggingface.co.evil.test` keeps its address, and http:// URLs stay.
pub fn mirror_url(url: &str) -> String {
    const PREFIX: &str = "https://huggingface.co/";
    match url.strip_prefix(PREFIX) {
        Some(rest) => format!("{HF_MIRROR_ORIGIN}/{rest}"),
        None => url.to_string(),
    }
}

/// The download address with the mirror applied when it is on: non-HF URLs borrow the caller's &str, so the
/// downloader keeps taking &str without allocating or changing types on the unchanged path.
fn download_url<'a>(url: &'a str, mirrored: &'a str) -> &'a str {
    if hf_mirror_on() {
        mirrored
    } else {
        url
    }
}
use installed::{archive_installed, file_installed, is_program};
#[cfg(windows)]
pub mod dll_imports;
#[cfg(windows)]
pub mod pe;

include!("types.rs");

// ═══════════════════════════════════════════════════════════════════════════
//  URL-константы (источник истины; сверены HEAD-запросами, размеры = байт-в-байт с диском)
// ═══════════════════════════════════════════════════════════════════════════

// HF: Nemotron 3 Diarization (Streaming Sortformer v3, до 8 спикеров) — ONNX под parakeet-rs 0.3.8
// (altunenes/parakeet-rs, папка nemotron-3-diarization) + лицензия OpenMDW-1.1 рядом с моделью. Ревизия
// закреплена sha коммита, а не main: размеры ниже верны именно для неё.
const HF_NEMOTRON_DIAR: &str = "https://huggingface.co/altunenes/parakeet-rs/resolve/4d2a8bc71f5c896ec40faa59732e6716295edaf2/nemotron-3-diarization/nemotron3_diar_v3.onnx";
const HF_NEMOTRON_DIAR_LICENSE: &str = "https://huggingface.co/altunenes/parakeet-rs/resolve/4d2a8bc71f5c896ec40faa59732e6716295edaf2/nemotron-3-diarization/LICENSE";

// HF: RUAccent (ruaccent/accentuator, MIT), ревизия закреплена sha коммита.
const HF_RUACCENT_ACCENT: &str = "https://huggingface.co/ruaccent/accentuator/resolve/b78ae5ea1e62beaf138bed1865cd8c3b0b5ca855/nn/nn_accent/model.onnx";
const HF_RUACCENT_ACCENT_CONFIG: &str = "https://huggingface.co/ruaccent/accentuator/resolve/b78ae5ea1e62beaf138bed1865cd8c3b0b5ca855/nn/nn_accent/config.json";
const HF_RUACCENT_ACCENT_VOCAB: &str = "https://huggingface.co/ruaccent/accentuator/resolve/b78ae5ea1e62beaf138bed1865cd8c3b0b5ca855/nn/nn_accent/vocab.txt";
const HF_RUACCENT_OMOGRAPH: &str = "https://huggingface.co/ruaccent/accentuator/resolve/b78ae5ea1e62beaf138bed1865cd8c3b0b5ca855/nn/nn_omograph/tiny2/model.onnx";
const HF_RUACCENT_OMOGRAPH_TOKENIZER: &str = "https://huggingface.co/ruaccent/accentuator/resolve/b78ae5ea1e62beaf138bed1865cd8c3b0b5ca855/nn/nn_omograph/tiny2/tokenizer.json";
const HF_RUACCENT_ACCENTS: &str = "https://huggingface.co/ruaccent/accentuator/resolve/b78ae5ea1e62beaf138bed1865cd8c3b0b5ca855/dictionary/accents.json.gz";
const HF_RUACCENT_OMOGRAPHS: &str = "https://huggingface.co/ruaccent/accentuator/resolve/b78ae5ea1e62beaf138bed1865cd8c3b0b5ca855/dictionary/omographs.json.gz";
const HF_RUACCENT_YO_WORDS: &str = "https://huggingface.co/ruaccent/accentuator/resolve/b78ae5ea1e62beaf138bed1865cd8c3b0b5ca855/dictionary/yo_words.json.gz";
const HF_RUACCENT_YO_HOMOGRAPHS: &str = "https://huggingface.co/ruaccent/accentuator/resolve/b78ae5ea1e62beaf138bed1865cd8c3b0b5ca855/dictionary/yo_homographs.json.gz";
// HF: Mel-Band Roformer voc_fv6-Q8_0 (chenmozhijin/BSRoformer-GGUF).
const HF_ROFORMER: &str = "https://huggingface.co/chenmozhijin/BSRoformer-GGUF/resolve/df802a6773d25ba6ef785ff619daa3e510503168/GaboxR67/MelBandRoformers/melbandroformers/vocals/voc_fv6-Q8_0.gguf";
/// Файлы, маркеры и размер компонента, у которого своя сборка на каждую платформу.
pub struct Parts {
    pub size: u64,
    pub files: &'static [FileSpec],
    pub markers: &'static [Marker],
}


// Сборка llama.cpp одна на обе платформы (билд b13132).
pub const GH_LLAMA_BUILD: &str = "b13132";

/// The llama.cpp build of this computer's card, as YuE2 picks it: CUDA 13, CUDA 12, Vulkan on another card, the
/// processor without one (the build «auto» of the engines, `acpp::build`).

pub fn llama_parts(build: acpp_server::asset::Build) -> &'static Parts {
    match build {
        acpp_server::asset::Build::Cuda13 => &platform::LLAMA,
        acpp_server::asset::Build::Cuda12 => &platform::LLAMA_CUDA12,
        acpp_server::asset::Build::Vulkan => &platform::LLAMA_VULKAN,
        acpp_server::asset::Build::Cpu | acpp_server::asset::Build::Metal => &platform::LLAMA_CPU,
    }
}

/// The oldest glibc the upstream llama.cpp CUDA builds for Linux start on (b13132 needs GLIBC_2.38 and GLIBCXX_3.4.32).
const LLAMA_CUDA_GLIBC: (u32, u32) = (2, 38);

/// The llama.cpp build the assistant runs on: the card's build, except a CUDA one on a Linux whose glibc is older than
/// the upstream CUDA builds need; the card then runs the Vulkan build.
pub fn llama_build() -> acpp_server::asset::Build {
    llama_build_for(build::build(), glibc_version())
}

fn llama_build_for(card: acpp_server::asset::Build, glibc: Option<(u32, u32)>) -> acpp_server::asset::Build {
    use acpp_server::asset::Build;
    match (card, glibc) {
        (Build::Cuda13 | Build::Cuda12, Some(version)) if version < LLAMA_CUDA_GLIBC => Build::Vulkan,
        _ => card,
    }
}

/// Why the assistant does not run the card's CUDA build, for Settings; None when it does.
pub fn llama_note() -> Option<String> {
    let glibc = glibc_version()?;
    (llama_build() != build::build()).then(|| {
        t!(
            "setup-llama-vulkan-glibc",
            glibc = format!("{}.{}", glibc.0, glibc.1),
            need = format!("{}.{}", LLAMA_CUDA_GLIBC.0, LLAMA_CUDA_GLIBC.1)
        )
    })
}

/// The C library version of this Linux (`gnu_get_libc_version`); None on other systems.
pub fn glibc_version() -> Option<(u32, u32)> {
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    {
        let text = unsafe { std::ffi::CStr::from_ptr(libc::gnu_get_libc_version()) };
        parse_glibc(text.to_str().ok()?)
    }
    #[cfg(not(all(target_os = "linux", target_env = "gnu")))]
    {
        None
    }
}

#[cfg(any(all(target_os = "linux", target_env = "gnu"), test))]
fn parse_glibc(text: &str) -> Option<(u32, u32)> {
    let mut parts = text.trim().split('.');
    let major = parts.next()?.parse().ok()?;
    let minor = parts.next()?.chars().take_while(char::is_ascii_digit).collect::<String>().parse().ok()?;
    Some((major, minor))
}

/// The folder of a llama.cpp build: CUDA 13 in tools/llama, where former versions put it, the others beside it.
pub fn llama_dir(repo_root: &Path, build: acpp_server::asset::Build) -> PathBuf {
    repo_root.join("tools").join(llama_unit(build))
}

/// Stable application-owned slot for this backend, not a provider/release ID.
pub fn llama_unit(build: acpp_server::asset::Build) -> &'static str {
    match build {
        acpp_server::asset::Build::Cuda13 => "llama",
        acpp_server::asset::Build::Cuda12 => "llama-cuda12",
        acpp_server::asset::Build::Vulkan => "llama-vulkan",
        acpp_server::asset::Build::Cpu | acpp_server::asset::Build::Metal => "llama-cpu",
    }
}

/// Windows x64: zip-релизы, PyPI-колёса win_amd64, redist NVIDIA windows-x86_64.
#[cfg(windows)]
mod platform {
    use super::{Extract, FileSpec, Marker, Parts};

    // GitHub: llama.cpp win-cuda-13.5 (ggml-org/llama.cpp, билд b13132).
    // ggml-cuda.dll импортирует cublas64_13.dll (ставит cuda-runtime), cudart слинкован статически.
    const GH_LLAMA: &str =
        "https://github.com/ggml-org/llama.cpp/releases/download/b13132/llama-b13132-bin-win-cuda-13.5-x64.zip";
    // GitHub: onnxruntime 1.31.1 win-x64 (microsoft/onnxruntime) — строго 1.31.x (ort rc.15 api-31; иначе дедлок).
    const GH_ORT: &str =
        "https://github.com/microsoft/onnxruntime/releases/download/v1.31.1/onnxruntime-win-x64-1.31.1.zip";
    // GitHub: onnxruntime 1.31.1 GPU-сборка под CUDA 13 (gpu_cuda13) — CUDA-EP для Parakeet/Sortformer на
    // GPU. onnxruntime_providers_cuda.dll грузит cudart64_13/cublas64_13/cublasLt64_13 (cuda-runtime),
    // cudnn64_9 (WHEEL_CUDNN) и cufft64_12 (REDIST_CUFFT).
    // Содержит onnxruntime.dll(GPU) + onnxruntime_providers_cuda.dll + onnxruntime_providers_shared.dll.
    const GH_ORT_GPU: &str =
        "https://github.com/microsoft/onnxruntime/releases/download/v1.31.1/onnxruntime-win-x64-gpu_cuda13-1.31.1.zip";
    // GitHub: ffmpeg static win64 GPL (BtbN/FFmpeg-Builds), master-сборка последнего дня месяца: дневные
    // autobuild BtbN удаляет через пару недель, а сборки последнего дня месяца хранит, поэтому закреплена такая.
    const GH_FFMPEG: &str =
        "https://github.com/FFmpeg-Builds/FFmpeg-Builds/releases/download/autobuild-2026-12-30-12-43/ffmpeg-N-131207-gda8c815cd5-win64-gpl.zip";
    // PyPI-wheel'ы NVIDIA CUDA 13 runtime (CUDA 13.4 Update 2: cudart 13.4.92, cuBLAS 13.8.0.4).
    // Дают cudart64_13.dll, cublas64_13.dll, cublasLt64_13.dll.
    const WHEEL_CUDART: &str = "https://files.pythonhosted.org/packages/86/00/d5436004268f049214193659ebc36550b5ef3925c3d13b4cc980e13be6f5/nvidia_cuda_runtime-13.4.92-py3-none-win_amd64.whl";
    const WHEEL_CUBLAS: &str = "https://files.pythonhosted.org/packages/a3/df/f1246959833e2c437db8be3e5b477f66b87f8817821ed40de6c7561c9a36/nvidia_cublas-13.8.0.4-py3-none-win_amd64.whl";
    // PyPI: cuDNN 9 под CUDA 13 (nvidia-cudnn-cu13 9.27.0.42) — нужен для CUDA-EP onnxruntime (Parakeet/
    // Sortformer на GPU). Даёт cudnn64_9.dll + split-либы. ≈416 МБ. cudart/cublas _13 уже есть (cuda-runtime выше).
    const WHEEL_CUDNN: &str = "https://files.pythonhosted.org/packages/87/6a/e55ff0ac26a5c6e2b21f41c9d04ad096b4ed6da593fba7e25845c61b0532/nvidia_cudnn_cu13-9.27.0.42-py3-none-win_amd64.whl";
    // NVIDIA CUDA-13 redist (официальный, CUDA 13.4 Update 2): cuFFT 12.4.0.43 → даёт cufft64_12.dll.
    // onnxruntime_providers_cuda.dll (сборка cuda13) грузит именно cufft64_12.dll — без него CUDA-EP не
    // грузится («CUDA not enabled»). cuFFT сохраняет soname 12 даже в CUDA 13. Извлекается как *.dll плоско.
    const REDIST_CUFFT: &str = "https://developer.download.nvidia.com/compute/cuda/redist/libcufft/windows-x86_64/libcufft-windows-x86_64-12.4.0.43-archive.zip";
    // audiocpp_server (timoncool/audio.cpp, branch studio; acpp_server::asset): Higgs, CrisperWhisper and Nemotron. One
    // archive a build: the program with the VC++ runtime and vcomp140; the CUDA builds take cuBLAS and cuFFT from
    // cuda-runtime (CUDA 13) or cuda12-runtime (CUDA 12.9).
    const fn server_file(asset: acpp_server::asset::Asset, archive: &'static str) -> FileSpec {
        FileSpec { url: asset.url, dest_rel: archive, size: asset.size, sha256: asset.sha256, extract: Extract::Flat }
    }
    pub const SERVER_CUDA13: Parts = Parts {
        size: acpp_server::asset::SERVER_WIN_CUDA13.size,
        files: &[server_file(acpp_server::asset::SERVER_WIN_CUDA13, "tools/audiocpp/_server.zip")],
        markers: &[Marker { rel: "tools/audiocpp/audiocpp_server.exe", expect: 0 }],
    };
    pub const SERVER_CUDA12: Parts = Parts {
        size: acpp_server::asset::SERVER_WIN_CUDA12.size,
        files: &[server_file(acpp_server::asset::SERVER_WIN_CUDA12, "tools/audiocpp-cuda12/_server.zip")],
        markers: &[Marker { rel: "tools/audiocpp-cuda12/audiocpp_server.exe", expect: 0 }],
    };
    pub const SERVER_VULKAN: Parts = Parts {
        size: acpp_server::asset::SERVER_WIN_VULKAN.size,
        files: &[server_file(acpp_server::asset::SERVER_WIN_VULKAN, "tools/audiocpp-vulkan/_server.zip")],
        markers: &[Marker { rel: "tools/audiocpp-vulkan/audiocpp_server.exe", expect: 0 }],
    };
    pub const SERVER_CPU: Parts = Parts {
        size: acpp_server::asset::SERVER_WIN_CPU.size,
        files: &[server_file(acpp_server::asset::SERVER_WIN_CPU, "tools/audiocpp-cpu/_server.zip")],
        markers: &[Marker { rel: "tools/audiocpp-cpu/audiocpp_server.exe", expect: 0 }],
    };

    /// The download of a build of the server.
    pub fn server_parts(build: acpp_server::asset::Build) -> &'static Parts {
        match build {
            acpp_server::asset::Build::Cuda13 => &SERVER_CUDA13,
            acpp_server::asset::Build::Cuda12 => &SERVER_CUDA12,
            acpp_server::asset::Build::Vulkan => &SERVER_VULKAN,
            acpp_server::asset::Build::Cpu => &SERVER_CPU,
            acpp_server::asset::Build::Metal => &Parts { size: 0, files: &[], markers: &[] },
        }
    }

    // NVIDIA CUDA 12.9 runtime for the CUDA 12.9 build (PyPI wheels: cudart 12.9.79, cuBLAS 12.9.2.10, cuFFT 11.4.1.4):
    // cudart64_12, cublas64_12, cublasLt64_12, cufft64_11 in their own folder, on PATH only for a card that takes it.
    pub const CUDA12_RUNTIME: Parts = Parts {
        size: 756_821_809,
        files: &[
            FileSpec { url: "https://files.pythonhosted.org/packages/59/df/e7c3a360be4f7b93cee39271b792669baeb3846c58a4df6dfcf187a7ffab/nvidia_cuda_runtime_cu12-12.9.79-py3-none-win_amd64.whl", dest_rel: "models/cuda12-runtime/_cudart.whl", size: 3_591_604, sha256: "8e018af8fa02363876860388bd10ccb89eb9ab8fb0aa749aaf58430a9f7c4891", extract: Extract::Libs },
            FileSpec { url: "https://files.pythonhosted.org/packages/20/e2/fc9a0e985249d873150276d5afb02e39a66817fedbf1a385724393e505ed/nvidia_cublas_cu12-12.9.2.10-py3-none-win_amd64.whl", dest_rel: "models/cuda12-runtime/_cublas.whl", size: 553_162_896, sha256: "623f43027d40d44ceadf0043f002bd25cf353e8f13ce90b9a87057019f560661", extract: Extract::Libs },
            FileSpec { url: "https://files.pythonhosted.org/packages/20/ee/29955203338515b940bd4f60ffdbc073428f25ef9bfbce44c9a066aedc5c/nvidia_cufft_cu12-11.4.1.4-py3-none-win_amd64.whl", dest_rel: "models/cuda12-runtime/_cufft.whl", size: 200_067_309, sha256: "8e5bfaac795e93f80611f807d42844e8e27e340e0cde270dcb6c65386d795b80", extract: Extract::Libs },
        ],
        markers: &[
            Marker { rel: "models/cuda12-runtime/cudart64_12.dll", expect: 0 },
            Marker { rel: "models/cuda12-runtime/cublas64_12.dll", expect: 0 },
            Marker { rel: "models/cuda12-runtime/cublasLt64_12.dll", expect: 0 },
            Marker { rel: "models/cuda12-runtime/cufft64_11.dll", expect: 0 },
        ],
    };

    // Движок Drama 3 (C ABI форка timoncool/drama-rs, capi), CUDA 13.3, sm 75/80/86/89/90/100/120 без PTX:
    // импортирует cublas64_13.dll (ставит cuda-runtime), cudart слинкован статически.
    pub const DRAMA_ENGINE: FileSpec = FileSpec { url: "https://github.com/timoncool/drama-rs/releases/download/engine-0.1.3/drama_engine.dll", dest_rel: "models/drama-engine/drama_engine.dll", size: 32_075_264, sha256: "677133f63605d72e3eceb148eb1fd3eee72f0aae02b65750da59bf60d041793f", extract: Extract::None };

    // Qwen3-TTS (timoncool/qwentts.cpp, branch studio, ABI 7, scripts/build-engine-windows.cmd): qwen.dll with ggml and
    // its CPU backend, and the backend module of each other device beside it (GGML_BACKEND_DL), which the library loads
    // when a model first runs on that device. CUDA 13: sm 75/80/86/89/90/100/120; CUDA 12.9: sm 52-90 and 120; no PTX;
    // cuBLAS comes from cuda-runtime or cuda12-runtime.
    pub const QWEN_ENGINE: Parts = Parts {
        size: super::QWEN_CODEC.size + 3_565_914,
        files: &[super::QWEN_CODEC, FileSpec { url: "https://github.com/timoncool/qwentts.cpp/releases/download/engine-0.2.2/qwen-windows-x64.zip", dest_rel: "models/qwen3-tts/_engine.zip", size: 3_565_914, sha256: "2ed5d533f3a55ddefd694c28bcb9ffb752ce69986eaa97b0ed78a4735ff9f719", extract: Extract::Flat }],
        markers: &[Marker { rel: super::QWEN_CODEC.dest_rel, expect: super::QWEN_CODEC.size }, Marker { rel: "models/qwen3-tts/qwen.dll", expect: 451_072 }, Marker { rel: "models/qwen3-tts/ggml-cpu-x64.dll", expect: 869_888 }],
    };
    pub const QWEN_VULKAN: Parts = Parts {
        size: 41_529_856,
        files: &[FileSpec { url: "https://github.com/timoncool/qwentts.cpp/releases/download/engine-0.2.2/ggml-vulkan-windows-x64.dll", dest_rel: "models/qwen3-tts/ggml-vulkan.dll", size: 41_529_856, sha256: "a9440ef91097312a1a87826bad0fd7f5f1fa8efefc2bca5f68c9274cd629f611", extract: Extract::None }],
        markers: &[Marker { rel: "models/qwen3-tts/ggml-vulkan.dll", expect: 41_529_856 }],
    };
    pub const QWEN_CUDA13: Parts = Parts {
        size: 142_189_568,
        files: &[FileSpec { url: "https://github.com/timoncool/qwentts.cpp/releases/download/engine-0.2.2/ggml-cuda13-windows-x64.dll", dest_rel: "models/qwen3-tts/ggml-cuda.dll", size: 142_189_568, sha256: "cacab903a89fce91fb3189be458126d81e14bac547c8d39a4bc0099b45ba5251", extract: Extract::None }],
        markers: &[Marker { rel: "models/qwen3-tts/ggml-cuda.dll", expect: 142_189_568 }],
    };
    pub const QWEN_CUDA12: Parts = Parts {
        size: 170_425_344,
        files: &[FileSpec { url: "https://github.com/timoncool/qwentts.cpp/releases/download/engine-0.2.2/ggml-cuda12-windows-x64.dll", dest_rel: "models/qwen3-tts/ggml-cuda.dll", size: 170_425_344, sha256: "c3f90817bdf1ae6ec5c8b83a0721981acec2a9c7332d92cee92fc8200c6de0bc", extract: Extract::None }],
        markers: &[Marker { rel: "models/qwen3-tts/ggml-cuda.dll", expect: 170_425_344 }],
    };

    // BSRoformer.cpp v0.1.0 (timoncool/BSRoformer.cpp studio-0.1.1, scripts/release-windows-cuda.cmd): the program, ggml,
    // a ggml-cpu per instruction level and the device's backend module. CUDA 13 sm 75-90 and 120a, CUDA 12.9 sm 52-90
    // and 120a, no PTX, cuBLAS from cuda-runtime / cuda12-runtime; Vulkan; the processor alone.
    pub const BSROFORMER: Parts = Parts {
        size: 119_910_622,
        files: &[
            FileSpec { url: "https://github.com/timoncool/BSRoformer.cpp/releases/download/studio-0.1.2/BSRoformer-windows-cuda13-x64.zip", dest_rel: "tools/bsroformer/_engine.zip", size: 119_910_622, sha256: "151d8d38a2159107c17c9b528261a0be89d5f85a73110594056e938697b64d1b", extract: Extract::Flat },
        ],
        markers: &[Marker { rel: "tools/bsroformer/bs_roformer-cli.exe", expect: 0 }],
    };
    pub const BSROFORMER_CUDA12: Parts = Parts {
        size: 173_175_311,
        files: &[
            FileSpec { url: "https://github.com/timoncool/BSRoformer.cpp/releases/download/studio-0.1.2/BSRoformer-windows-cuda12-x64.zip", dest_rel: "tools/bsroformer-cuda12/_engine.zip", size: 173_175_311, sha256: "a7df43938ce9aebe6106768214076b4194af40d0ca9dfa98ea70252903ebecc2", extract: Extract::Flat },
        ],
        markers: &[Marker { rel: "tools/bsroformer-cuda12/bs_roformer-cli.exe", expect: 0 }],
    };
    pub const BSROFORMER_VULKAN: Parts = Parts {
        size: 25_702_070,
        files: &[
            FileSpec { url: "https://github.com/timoncool/BSRoformer.cpp/releases/download/studio-0.1.2/BSRoformer-windows-vulkan-x64.zip", dest_rel: "tools/bsroformer-vulkan/_engine.zip", size: 25_702_070, sha256: "12ca40c094e1feb69b4c9de512c694681ed7bed55260c6d86bd1e6755ae58755", extract: Extract::Flat },
        ],
        markers: &[Marker { rel: "tools/bsroformer-vulkan/bs_roformer-cli.exe", expect: 0 }],
    };

    pub const BSROFORMER_CPU: Parts = Parts {
        size: 3_047_972,
        files: &[
            FileSpec { url: "https://github.com/timoncool/BSRoformer.cpp/releases/download/studio-0.1.2/BSRoformer-windows-cpu-x64.zip", dest_rel: "tools/bsroformer-cpu/_engine.zip", size: 3_047_972, sha256: "d2fa6bbfd7174edb23114f1774aa9039c59207e8163f2af1adb1a0e573e1c2cf", extract: Extract::Flat },
        ],
        markers: &[Marker { rel: "tools/bsroformer-cpu/bs_roformer-cli.exe", expect: 0 }],
    };

    pub const LLAMA: Parts = Parts {
        size: 235_704_026,
        files: &[
            FileSpec { url: GH_LLAMA, dest_rel: "tools/llama/_llama.zip", size: 235_704_026, sha256: "3b15a668b8babfc45914ff85b1a5e8ec9fc3927dced4fd530be07074913a7e18", extract: Extract::Flat },
        ],
        markers: &[Marker { rel: "tools/llama/llama-server.exe", expect: 0 }],
    };
    // the same release's other builds: CUDA 12.4 (cudart and cuBLAS 12 from cuda12-runtime), Vulkan and the processor
    pub const LLAMA_CUDA12: Parts = Parts {
        size: 377_353_485,
        files: &[FileSpec { url: "https://github.com/ggml-org/llama.cpp/releases/download/b13132/llama-b13132-bin-win-cuda-12.4-x64.zip", dest_rel: "tools/llama-cuda12/_llama.zip", size: 377_353_485, sha256: "5f65acd7c7f9c00be902b79d7fc40d405203c2bd3447672f331f5b237d99aeb9", extract: Extract::Flat }],
        markers: &[Marker { rel: "tools/llama-cuda12/llama-server.exe", expect: 0 }],
    };
    pub const LLAMA_VULKAN: Parts = Parts {
        size: 38_756_552,
        files: &[FileSpec { url: "https://github.com/ggml-org/llama.cpp/releases/download/b13132/llama-b13132-bin-win-vulkan-x64.zip", dest_rel: "tools/llama-vulkan/_llama.zip", size: 38_756_552, sha256: "19059082b3e4d7bc300a0283c15238fb0e3050d366195a4d1248df429b3c33fa", extract: Extract::Flat }],
        markers: &[Marker { rel: "tools/llama-vulkan/llama-server.exe", expect: 0 }],
    };
    pub const LLAMA_CPU: Parts = Parts {
        size: 25_646_806,
        files: &[FileSpec { url: "https://github.com/ggml-org/llama.cpp/releases/download/b13132/llama-b13132-bin-win-cpu-x64.zip", dest_rel: "tools/llama-cpu/_llama.zip", size: 25_646_806, sha256: "a6e7c6fc3473e09dd2af53cb6a1ee5db97278afa27e8e423d88098e698819938", extract: Extract::Flat }],
        markers: &[Marker { rel: "tools/llama-cpu/llama-server.exe", expect: 0 }],
    };

    pub const ORT: Parts = Parts {
        size: 82_929_944,
        files: &[
            FileSpec { url: GH_ORT, dest_rel: "models/runtime/_ort.zip", size: 82_929_944, sha256: "5869e26bb25314375f2d5ef1877e3ea06b1543d6c710e6e4a1ec2f7177ab4b2c", extract: Extract::Tree },
        ],
        // dub_core::runtime::ensure_ort_dylib ищет ровно этот путь под models/runtime.
        markers: &[Marker { rel: "models/runtime/onnxruntime-win-x64-1.31.1/lib/onnxruntime.dll", expect: 0 }],
    };

    pub const ORT_GPU: Parts = Parts {
        size: 309_101_542,
        files: &[
            FileSpec { url: GH_ORT_GPU, dest_rel: "models/runtime/_ort_gpu.zip", size: 309_101_542, sha256: "6c64508de9c04f9d938297287e9d81fa47a2fbbb30cc04e6fac0db88f6cb68c1", extract: Extract::Tree },
        ],
        markers: &[Marker { rel: "models/runtime/onnxruntime-win-x64-gpu_cuda13-1.31.1/lib/onnxruntime.dll", expect: 0 }],
    };

    pub const FFMPEG: Parts = Parts {
        size: 208_169_386,
        files: &[
            FileSpec { url: GH_FFMPEG, dest_rel: "tools/ffmpeg/_ffmpeg.zip", size: 208_169_386, sha256: "b0bd51ade9259b7fe041feb61fce513eeba9d73d1808d68ae9b14698980e2b4f", extract: Extract::Pick },
        ],
        markers: &[Marker { rel: "tools/ffmpeg/ffmpeg.exe", expect: 0 }, Marker { rel: "tools/ffmpeg/ffprobe.exe", expect: 0 }],
    };

    pub const YTDLP: Parts = super::ytdlp::WINDOWS;

    pub const CUDA_RUNTIME: Parts = Parts {
        size: 585_648_133,
        files: &[
            FileSpec { url: WHEEL_CUDART, dest_rel: "models/higgs-engine/_cudart.whl", size: 2_778_543, sha256: "08dca5e4aba480c2fd5b55075c0fa71b84ef9dcf0521f2d58baa14a803a7311c", extract: Extract::Libs },
            FileSpec { url: WHEEL_CUBLAS, dest_rel: "models/higgs-engine/_cublas.whl", size: 423_266_897, sha256: "8c5494423bb8a46822cb6b0cb95d7fa4be2d7b96a31155dff083839ec8297910", extract: Extract::Libs },
            // cuFFT (cufft64_12.dll) — обязателен для CUDA-EP onnxruntime (диаризация/Parakeet на GPU).
            FileSpec { url: REDIST_CUFFT, dest_rel: "models/higgs-engine/_cufft.zip", size: 159_602_693, sha256: "69d0ad8dc3a1be66f01a748a8206d0ceaafa56939474663fbe790dc3e91d2009", extract: Extract::Libs },
        ],
        markers: &[
            Marker { rel: "models/higgs-engine/cudart64_13.dll", expect: 0 },
            Marker { rel: "models/higgs-engine/cublas64_13.dll", expect: 0 },
            Marker { rel: "models/higgs-engine/cublasLt64_13.dll", expect: 0 },
            Marker { rel: "models/higgs-engine/cufft64_12.dll", expect: 0 },
        ],
    };

    pub const CUDNN: Parts = Parts {
        size: 436_469_905,
        files: &[
            FileSpec { url: WHEEL_CUDNN, dest_rel: "models/higgs-engine/_cudnn.whl", size: 436_469_905, sha256: "7d96f634adafd55c72231eb0500ca77ab109ec8ebff7b33000b76e081bc4558e", extract: Extract::Libs },
        ],
        markers: &[Marker { rel: "models/higgs-engine/cudnn64_9.dll", expect: 0 }],
    };

}

/// Linux x86-64: tar-сборки GitHub, PyPI-колёса manylinux, redist NVIDIA linux-x86_64. Библиотеки CUDA ищутся
/// через LD_LIBRARY_PATH, который ставит `prepare_service` перед запуском сервера на старте студии.
#[cfg(target_os = "linux")]
mod platform {
    use super::{Extract, FileSpec, Marker, Parts};

    // audiocpp_server (timoncool/audio.cpp, branch studio; acpp_server::asset): Higgs, CrisperWhisper and Nemotron, one
    // archive a build with libgomp beside the program; RUNPATH $ORIGIN, ../../models/higgs-engine (CUDA 13 runtime of
    // cuda-runtime) and ../../models/cuda12-runtime (cuda12-runtime).
    const fn server_file(asset: acpp_server::asset::Asset, archive: &'static str) -> FileSpec {
        FileSpec { url: asset.url, dest_rel: archive, size: asset.size, sha256: asset.sha256, extract: Extract::Flat }
    }
    pub const SERVER_CUDA13: Parts = Parts {
        size: acpp_server::asset::SERVER_LINUX_CUDA13.size,
        files: &[server_file(acpp_server::asset::SERVER_LINUX_CUDA13, "tools/audiocpp/_server.tar.gz")],
        markers: &[Marker { rel: "tools/audiocpp/audiocpp_server", expect: 0 }],
    };
    pub const SERVER_CUDA12: Parts = Parts {
        size: acpp_server::asset::SERVER_LINUX_CUDA12.size,
        files: &[server_file(acpp_server::asset::SERVER_LINUX_CUDA12, "tools/audiocpp-cuda12/_server.tar.gz")],
        markers: &[Marker { rel: "tools/audiocpp-cuda12/audiocpp_server", expect: 0 }],
    };
    pub const SERVER_VULKAN: Parts = Parts {
        size: acpp_server::asset::SERVER_LINUX_VULKAN.size,
        files: &[server_file(acpp_server::asset::SERVER_LINUX_VULKAN, "tools/audiocpp-vulkan/_server.tar.gz")],
        markers: &[Marker { rel: "tools/audiocpp-vulkan/audiocpp_server", expect: 0 }],
    };
    pub const SERVER_CPU: Parts = Parts {
        size: acpp_server::asset::SERVER_LINUX_CPU.size,
        files: &[server_file(acpp_server::asset::SERVER_LINUX_CPU, "tools/audiocpp-cpu/_server.tar.gz")],
        markers: &[Marker { rel: "tools/audiocpp-cpu/audiocpp_server", expect: 0 }],
    };

    /// The download of a build of the server.
    pub fn server_parts(build: acpp_server::asset::Build) -> &'static Parts {
        match build {
            acpp_server::asset::Build::Cuda13 => &SERVER_CUDA13,
            acpp_server::asset::Build::Cuda12 => &SERVER_CUDA12,
            acpp_server::asset::Build::Vulkan => &SERVER_VULKAN,
            acpp_server::asset::Build::Cpu => &SERVER_CPU,
            acpp_server::asset::Build::Metal => &Parts { size: 0, files: &[], markers: &[] },
        }
    }

    // CUDA 12.9 runtime for the CUDA 12.9 build (manylinux wheels of the Windows component's versions: cudart 12.9.79,
    // cuBLAS 12.9.2.10, cuFFT 11.4.1.4), in their own folder the build's RUNPATH names.
    pub const CUDA12_RUNTIME: Parts = Parts {
        size: 785_610_881,
        files: &[
            FileSpec { url: "https://files.pythonhosted.org/packages/bc/46/a92db19b8309581092a3add7e6fceb4c301a3fd233969856a8cbf042cd3c/nvidia_cuda_runtime_cu12-12.9.79-py3-none-manylinux2014_x86_64.manylinux_2_17_x86_64.whl", dest_rel: "models/cuda12-runtime/_cudart.whl", size: 3_493_179, sha256: "25bba2dfb01d48a9b59ca474a1ac43c6ebf7011f1b0b8cc44f54eb6ac48a96c3", extract: Extract::Libs },
            FileSpec { url: "https://files.pythonhosted.org/packages/cb/c0/0a517bfe63ccd3b92eb254d264e28fca3c7cab75d07daea315250fb1bf73/nvidia_cublas_cu12-12.9.2.10-py3-none-manylinux_2_27_x86_64.whl", dest_rel: "models/cuda12-runtime/_cublas.whl", size: 581_240_110, sha256: "e4f53a8ca8c5d6e8c492d0d0a3d565ecb59a751b19cfdaa4f6da0ab2104c1702", extract: Extract::Libs },
            FileSpec { url: "https://files.pythonhosted.org/packages/95/f4/61e6996dd20481ee834f57a8e9dca28b1869366a135e0d42e2aa8493bdd4/nvidia_cufft_cu12-11.4.1.4-py3-none-manylinux2014_x86_64.manylinux_2_17_x86_64.whl", dest_rel: "models/cuda12-runtime/_cufft.whl", size: 200_877_592, sha256: "c67884f2a7d276b4b80eb56a79322a95df592ae5e765cf1243693365ccab4e28", extract: Extract::Libs },
        ],
        markers: &[
            Marker { rel: "models/cuda12-runtime/libcudart.so.12", expect: 0 },
            Marker { rel: "models/cuda12-runtime/libcublas.so.12", expect: 0 },
            Marker { rel: "models/cuda12-runtime/libcublasLt.so.12", expect: 0 },
            Marker { rel: "models/cuda12-runtime/libcufft.so.11", expect: 0 },
        ],
    };

    // Движок Drama 3 (форк timoncool/drama-rs, capi/build-linux-docker.sh: CUDA 13.3, Ubuntu 22.04, sm 75/80/86/89/90/
    // 100/120): RUNPATH $ORIGIN и ../higgs-engine, где libcudart и libcublas ставит cuda-runtime.
    pub const DRAMA_ENGINE: FileSpec = FileSpec { url: "https://github.com/timoncool/drama-rs/releases/download/engine-0.1.3/libdrama_engine.so", dest_rel: "models/drama-engine/libdrama_engine.so", size: 32_642_032, sha256: "b9beb23321fd63025facb2fa1d90087d3dd03069475aa60ad60c3fb3c97892b4", extract: Extract::None };

    // Qwen3-TTS (timoncool/qwentts.cpp, branch studio, ABI 7, scripts/build-engine-linux-docker.sh, Ubuntu 22.04):
    // libqwen.so with ggml, its CPU backend and libgomp, and the backend module of each other device beside it
    // (GGML_BACKEND_DL); RUNPATH $ORIGIN, ../higgs-engine (CUDA 13 runtime) and ../cuda12-runtime.
    pub const QWEN_ENGINE: Parts = Parts {
        size: super::QWEN_CODEC.size + 6_934_040,
        files: &[super::QWEN_CODEC, FileSpec { url: "https://github.com/timoncool/qwentts.cpp/releases/download/engine-0.2.2/qwen-linux-x64.tar.gz", dest_rel: "models/qwen3-tts/_engine.tar.gz", size: 6_934_040, sha256: "8565d19cfc5076e36f1a2de4e64f663c05ac60d1272a60a53d75b0a91766e6d6", extract: Extract::Flat }],
        markers: &[Marker { rel: super::QWEN_CODEC.dest_rel, expect: super::QWEN_CODEC.size }, Marker { rel: "models/qwen3-tts/libqwen.so", expect: 685_368 }, Marker { rel: "models/qwen3-tts/libggml-cpu-x64.so", expect: 946_456 }],
    };
    pub const QWEN_VULKAN: Parts = Parts {
        size: 42_242_640,
        files: &[FileSpec { url: "https://github.com/timoncool/qwentts.cpp/releases/download/engine-0.2.2/libggml-vulkan-linux-x64.so", dest_rel: "models/qwen3-tts/libggml-vulkan.so", size: 42_242_640, sha256: "efce535b0ba4a3d7803ab2ec75f0a1a06693fb44699baebbdd61dbc032c2177d", extract: Extract::None }],
        markers: &[Marker { rel: "models/qwen3-tts/libggml-vulkan.so", expect: 42_242_640 }],
    };
    pub const QWEN_CUDA13: Parts = Parts {
        size: 157_457_144,
        files: &[FileSpec { url: "https://github.com/timoncool/qwentts.cpp/releases/download/engine-0.2.2/libggml-cuda13-linux-x64.so", dest_rel: "models/qwen3-tts/libggml-cuda.so", size: 157_457_144, sha256: "fbb56ca5d92d84228bf64888c82bc056f332ffc1c316007247e74e00fda3fb5c", extract: Extract::None }],
        markers: &[Marker { rel: "models/qwen3-tts/libggml-cuda.so", expect: 157_457_144 }],
    };
    pub const QWEN_CUDA12: Parts = Parts {
        size: 181_033_752,
        files: &[FileSpec { url: "https://github.com/timoncool/qwentts.cpp/releases/download/engine-0.2.2/libggml-cuda12-linux-x64.so", dest_rel: "models/qwen3-tts/libggml-cuda.so", size: 181_033_752, sha256: "465d69496b499be2d7926eb05a50832e943fde8fe9824bfbdb2eecf166716eaf", extract: Extract::None }],
        markers: &[Marker { rel: "models/qwen3-tts/libggml-cuda.so", expect: 181_033_752 }],
    };

    // BSRoformer.cpp v0.1.0 (timoncool/BSRoformer.cpp studio-0.1.1, scripts/release-linux-cuda-docker.sh): Ubuntu
    // 22.04, the program with ggml, a ggml-cpu per instruction level, the device's backend module and libgomp beside
    // it, RUNPATH $ORIGIN, ../../models/higgs-engine and ../../models/cuda12-runtime.
    pub const BSROFORMER: Parts = Parts {
        size: 123_464_218,
        files: &[
            FileSpec { url: "https://github.com/timoncool/BSRoformer.cpp/releases/download/studio-0.1.1/BSRoformer-linux-cuda13-x64.tar.gz", dest_rel: "tools/bsroformer/_engine.tar.gz", size: 123_464_218, sha256: "807f59113f17eb706bc7289155bdf507d05ae01650a5c2ccd9685f5574e9cd04", extract: Extract::Flat },
        ],
        markers: &[Marker { rel: "tools/bsroformer/bs_roformer-cli", expect: 0 }],
    };
    pub const BSROFORMER_CUDA12: Parts = Parts {
        size: 177_134_761,
        files: &[
            FileSpec { url: "https://github.com/timoncool/BSRoformer.cpp/releases/download/studio-0.1.1/BSRoformer-linux-cuda12-x64.tar.gz", dest_rel: "tools/bsroformer-cuda12/_engine.tar.gz", size: 177_134_761, sha256: "82540c02b5a9730137b0059ffda8c0c79b589a649af554dff1f88867a6c7444d", extract: Extract::Flat },
        ],
        markers: &[Marker { rel: "tools/bsroformer-cuda12/bs_roformer-cli", expect: 0 }],
    };
    pub const BSROFORMER_VULKAN: Parts = Parts {
        size: 28_805_838,
        files: &[
            FileSpec { url: "https://github.com/timoncool/BSRoformer.cpp/releases/download/studio-0.1.1/BSRoformer-linux-vulkan-x64.tar.gz", dest_rel: "tools/bsroformer-vulkan/_engine.tar.gz", size: 28_805_838, sha256: "d0b6acc7b4b05c453bbfe99ea8154251fde4d96b2edd957fdab6e596f7a64927", extract: Extract::Flat },
        ],
        markers: &[Marker { rel: "tools/bsroformer-vulkan/bs_roformer-cli", expect: 0 }],
    };

    pub const BSROFORMER_CPU: Parts = Parts {
        size: 5_849_988,
        files: &[
            FileSpec { url: "https://github.com/timoncool/BSRoformer.cpp/releases/download/studio-0.1.1/BSRoformer-linux-cpu-x64.tar.gz", dest_rel: "tools/bsroformer-cpu/_engine.tar.gz", size: 5_849_988, sha256: "65eb3cf26dfed0a23f01906a9f179ae7ab503f2bdac4f411e49ec902a5addafd", extract: Extract::Flat },
        ],
        markers: &[Marker { rel: "tools/bsroformer-cpu/bs_roformer-cli", expect: 0 }],
    };

    // llama.cpp b13132 ubuntu-cuda-13.5: RUNPATH $ORIGIN для своих библиотек, cudart/cuBLAS 13 — из cuda-runtime,
    // libssl.so.3 — системная.
    pub const LLAMA: Parts = Parts {
        size: 234_641_537,
        files: &[
            FileSpec { url: "https://github.com/ggml-org/llama.cpp/releases/download/b13132/llama-b13132-bin-ubuntu-cuda-13.5-x64.tar.gz", dest_rel: "tools/llama/_llama.tar.gz", size: 234_641_537, sha256: "d5036be2ef712a47d37339cd78d438a90d2e1d31a03fe4f14041e950eec86612", extract: Extract::Flat },
        ],
        markers: &[Marker { rel: "tools/llama/llama-server", expect: 0 }],
    };
    // the same release's other builds: CUDA 12.8 (cudart and cuBLAS 12 from cuda12-runtime), Vulkan and the processor
    pub const LLAMA_CUDA12: Parts = Parts {
        size: 230_758_890,
        files: &[FileSpec { url: "https://github.com/ggml-org/llama.cpp/releases/download/b13132/llama-b13132-bin-ubuntu-cuda-12.8-x64.tar.gz", dest_rel: "tools/llama-cuda12/_llama.tar.gz", size: 230_758_890, sha256: "bacf304de36f0c606f18c9d68a211365c3c9f238f2ff157c1c8adaf57e27a330", extract: Extract::Flat }],
        markers: &[Marker { rel: "tools/llama-cuda12/llama-server", expect: 0 }],
    };
    pub const LLAMA_VULKAN: Parts = Parts {
        size: 36_699_547,
        files: &[FileSpec { url: "https://github.com/ggml-org/llama.cpp/releases/download/b13132/llama-b13132-bin-ubuntu-vulkan-x64.tar.gz", dest_rel: "tools/llama-vulkan/_llama.tar.gz", size: 36_699_547, sha256: "96e875d4870a1d0607132b4447a19ef01ea1551f51c25515e97ff4fbf6ad5b2f", extract: Extract::Flat }],
        markers: &[Marker { rel: "tools/llama-vulkan/llama-server", expect: 0 }],
    };
    pub const LLAMA_CPU: Parts = Parts {
        size: 23_861_853,
        files: &[FileSpec { url: "https://github.com/ggml-org/llama.cpp/releases/download/b13132/llama-b13132-bin-ubuntu-x64.tar.gz", dest_rel: "tools/llama-cpu/_llama.tar.gz", size: 23_861_853, sha256: "881768c96a88784bfd9e90e68855612ab3929a03c2e58c80b5492fa396588529", extract: Extract::Flat }],
        markers: &[Marker { rel: "tools/llama-cpu/llama-server", expect: 0 }],
    };

    pub const ORT: Parts = Parts {
        size: 11_413_655,
        files: &[
            FileSpec { url: "https://github.com/microsoft/onnxruntime/releases/download/v1.31.1/onnxruntime-linux-x64-1.31.1.tgz", dest_rel: "models/runtime/_ort.tgz", size: 11_413_655, sha256: "c849e36a1ef3e22d4ff217b9d1ce4a3cf5b9467b975610913ae959ad5b16bdc9", extract: Extract::Tree },
        ],
        markers: &[Marker { rel: "models/runtime/onnxruntime-linux-x64-1.31.1/lib/libonnxruntime.so.1.31.1", expect: 0 }],
    };

    // CUDA-провайдер на Linux связан с cuBLAS/cuBLASLt/cuRAND/cudart 13 (cuda-runtime) и без RUNPATH, cuDNN и
    // cuFFT грузит сам во время работы.
    pub const ORT_GPU: Parts = Parts {
        size: 244_573_709,
        files: &[
            FileSpec { url: "https://github.com/microsoft/onnxruntime/releases/download/v1.31.1/onnxruntime-linux-x64-gpu_cuda13-1.31.1.tgz", dest_rel: "models/runtime/_ort_gpu.tgz", size: 244_573_709, sha256: "b2146862e691f7e338f5aff9c7a9a5567c2ca57cf01442a1adb3a13bf62d9095", extract: Extract::Tree },
        ],
        markers: &[Marker { rel: "models/runtime/onnxruntime-linux-x64-gpu_cuda13-1.31.1/lib/libonnxruntime.so.1.31.1", expect: 0 }],
    };

    // ffmpeg static linux64 GPL (BtbN), та же сборка последнего дня месяца, что на Windows.
    pub const FFMPEG: Parts = Parts {
        size: 65_575_568,
        files: &[
            FileSpec { url: "https://github.com/FFmpeg-Builds/FFmpeg-Builds/releases/download/autobuild-2026-12-30-12-43/ffmpeg-N-131207-gda8c815cd5-linux64-gpl.tar.xz", dest_rel: "tools/ffmpeg/_ffmpeg.tar.xz", size: 65_575_568, sha256: "61cc3cfb7637dd62a5245e765fd52927039bb7bf11252e0e75618bad9f8910f0", extract: Extract::Pick },
        ],
        markers: &[Marker { rel: "tools/ffmpeg/ffmpeg", expect: 0 }, Marker { rel: "tools/ffmpeg/ffprobe", expect: 0 }],
    };

    pub const YTDLP: Parts = super::ytdlp::LINUX;

    // Колёса manylinux тех же версий, что win_amd64 (cudart 13.4.92, cuBLAS 13.8.0.4, cuFFT 12.4.0.43) и cuRAND
    // 10.4.4.72 (CUDA 13.4 Update 2): CUDA-провайдер onnxruntime на Linux связан с libcurand.so.10.
    pub const CUDA_RUNTIME: Parts = Parts {
        size: 665_060_003,
        files: &[
            FileSpec { url: "https://files.pythonhosted.org/packages/98/8a/3431271f6344874b8f1ac03f16b3d679c91493f8da63f716160403e6d0a0/nvidia_cuda_runtime-13.4.92-py3-none-manylinux2014_x86_64.manylinux_2_17_x86_64.whl", dest_rel: "models/higgs-engine/_cudart.whl", size: 2_494_438, sha256: "9641f797da20ce1dd8e779b6e96d08cf9ba564cec8e8225458811ee26423f3a5", extract: Extract::Libs },
            FileSpec { url: "https://files.pythonhosted.org/packages/7a/38/bdd540bf511d2c9b6f9efc71a81c60cb88e295be0b9312b61d19bbed2212/nvidia_cublas-13.8.0.4-py3-none-manylinux_2_27_x86_64.whl", dest_rel: "models/higgs-engine/_cublas.whl", size: 439_317_144, sha256: "9f17797dfcc048694461f4e47de17d2e3c25adf172ef723d2db0a07cd8744b89", extract: Extract::Libs },
            FileSpec { url: "https://files.pythonhosted.org/packages/76/bf/3fea3d1c6262bded26ae00e3106432d63235954965d7785f5051ac146651/nvidia_cufft-12.4.0.43-py3-none-manylinux2014_x86_64.manylinux_2_17_x86_64.whl", dest_rel: "models/higgs-engine/_cufft.whl", size: 161_750_089, sha256: "0e8385013596b112d29c9ce8c63dc575b308d77636c7169104e18714f03961a8", extract: Extract::Libs },
            FileSpec { url: "https://files.pythonhosted.org/packages/07/73/3ee8e5b4cb891401e603ffd3a59b35c6afe785fd2de123afe7c7029603dc/nvidia_curand-10.4.4.72-py3-none-manylinux_2_27_x86_64.whl", dest_rel: "models/higgs-engine/_curand.whl", size: 61_498_332, sha256: "25c3457ae7a224fdd484dab90b0fc5dc0e842fab5db3012afa4a5bd2af4eb7e5", extract: Extract::Libs },
        ],
        markers: &[
            Marker { rel: "models/higgs-engine/libcudart.so.13", expect: 0 },
            Marker { rel: "models/higgs-engine/libcublas.so.13", expect: 0 },
            Marker { rel: "models/higgs-engine/libcublasLt.so.13", expect: 0 },
            Marker { rel: "models/higgs-engine/libcufft.so.12", expect: 0 },
            Marker { rel: "models/higgs-engine/libcurand.so.10", expect: 0 },
        ],
    };

    pub const CUDNN: Parts = Parts {
        size: 536_771_498,
        files: &[
            FileSpec { url: "https://files.pythonhosted.org/packages/af/75/96ea5c5368eb595c39d629cde08a66227a864e71ccb0e593add2612bb952/nvidia_cudnn_cu13-9.27.0.42-py3-none-manylinux_2_27_x86_64.whl", dest_rel: "models/higgs-engine/_cudnn.whl", size: 536_771_498, sha256: "9677e76f21862eb5da7ee5ed69d544738b2d8b5c3ce7e5ec125c5592e6cdbdc8", extract: Extract::Libs },
        ],
        markers: &[Marker { rel: "models/higgs-engine/libcudnn.so.9", expect: 0 }],
    };
}

// LC_BUILD_VERSION in Microsoft's arm64 1.31.1 dylib requires macOS 14.
// Identify the bytes, not a URL or alias: an older compatible pin is not this build.
const MACOS_ORT_SHA256: &str = "2e1344a1926ee50eb25b38153cb6992c3567515aef0e677a1a520a1798896d6f";

const MACOS_BSR_SHA256: &str = "d0fc45181d31dcceea99c3828378f4a7376e52e7fdbc43e29a07e806785b4c9a";
const MACOS_BSR_ARCHIVE: &str = "tools/bsroformer-cpu/_engine.tar.xz";
const MACOS_BSR_SIZE: u64 = 636_996;

fn macos_archive_target(sha256: &str) -> Option<&'static str> {
    if sha256.eq_ignore_ascii_case(MACOS_ORT_SHA256) {
        Some(speech_sys::macos::ORT_MINIMUM)
    } else if sha256.eq_ignore_ascii_case(MACOS_BSR_SHA256) {
        Some("macos-15")
    } else {
        None
    }
}

fn missing_archive_target(sha256: &str) -> Option<&'static str> {
    macos_archive_target(sha256).filter(|required| {
        cfg!(target_os = "macos") && !speech_sys::macos::features().any(|target| target == *required)
    })
}

#[cfg(all(target_os = "macos", not(target_arch = "aarch64")))]
compile_error!("Speech Studio for macOS is built for Apple silicon only: ONNX Runtime 1.31.1 has no Intel build");

/// macOS on Apple silicon: one build of each engine, Metal and the processor in it (a stage set to the processor or to
/// «auto» runs it); no CUDA, no Vulkan. Tar and zip archives of GitHub, ffmpeg of ffmpeg.martin-riedl.de. A sidecar whose
/// libraries name the CI's folder finds them beside itself through DYLD_LIBRARY_PATH (`dub_core::proc::libraries_beside`).
#[cfg(target_os = "macos")]
mod platform {
    use super::{Extract, FileSpec, Marker, Parts};

    const NONE: Parts = Parts { size: 0, files: &[], markers: &[] };

    // audiocpp_server (acpp_server::asset::SERVER_MACOS): Metal and the processor in one program; no other build here.
    const SERVER_METAL: Parts = Parts {
        size: acpp_server::asset::SERVER_MACOS.size,
        files: &[FileSpec {
            url: acpp_server::asset::SERVER_MACOS.url,
            dest_rel: "tools/audiocpp-metal/_server.tar.gz",
            size: acpp_server::asset::SERVER_MACOS.size,
            sha256: acpp_server::asset::SERVER_MACOS.sha256,
            extract: Extract::Flat,
        }],
        markers: &[Marker { rel: "tools/audiocpp-metal/audiocpp_server", expect: 0 }],
    };

    pub fn server_parts(build: acpp_server::asset::Build) -> &'static Parts {
        match build {
            acpp_server::asset::Build::Metal => &SERVER_METAL,
            _ => &NONE,
        }
    }

    pub const CUDA12_RUNTIME: Parts = NONE;
    pub const CUDA_RUNTIME: Parts = NONE;
    pub const CUDNN: Parts = NONE;
    pub const ORT_GPU: Parts = NONE;

    // Drama 3 is a CUDA engine: macOS does not offer it (`manifest`), and the engine says so (`drama_unavailable`).
    pub const DRAMA_ENGINE: FileSpec = FileSpec { url: "", dest_rel: "models/drama-engine/libdrama_engine.dylib", size: 0, sha256: "", extract: Extract::None };

    // Qwen3-TTS (timoncool/qwentts.cpp engine-0.2.1, scripts/build-engine-macos.sh, ABI 7): libqwen.dylib with ggml,
    // the CPU backend and Metal linked in, no backend modules.
    pub const QWEN_ENGINE: Parts = Parts {
        size: super::QWEN_CODEC.size + QWEN_MACOS_SIZE,
        files: &[super::QWEN_CODEC, FileSpec { url: "https://github.com/timoncool/qwentts.cpp/releases/download/engine-0.2.1/qwen-macos-arm64.tar.gz", dest_rel: "models/qwen3-tts/_engine.tar.gz", size: QWEN_MACOS_SIZE, sha256: "116a8ff3686375974fe9a0f8d39970b36aa86e12e65e02dd4b7b3ee502afa9e7", extract: Extract::Flat }],
        markers: &[Marker { rel: super::QWEN_CODEC.dest_rel, expect: super::QWEN_CODEC.size }, Marker { rel: "models/qwen3-tts/libqwen.dylib", expect: 594_416 }],
    };
    const QWEN_MACOS_SIZE: u64 = 1_953_301;
    pub const QWEN_VULKAN: Parts = NONE;
    pub const QWEN_CUDA13: Parts = NONE;
    pub const QWEN_CUDA12: Parts = NONE;

    // BSRoformer.cpp v0.1.0, the author's build (chenmozhijin/BSRoformer.cpp): Metal and the processor, the
    // libraries by their full versions (`add_soname_links` gives them the names the program asks for).
    pub const BSROFORMER: Parts = NONE;
    pub const BSROFORMER_CUDA12: Parts = NONE;
    pub const BSROFORMER_VULKAN: Parts = NONE;
    pub const BSROFORMER_CPU: Parts = Parts {
        size: super::MACOS_BSR_SIZE,
        files: &[
            FileSpec { url: "https://github.com/chenmozhijin/BSRoformer.cpp/releases/download/v0.1.0/BSRoformer-macos-arm64.tar.xz", dest_rel: super::MACOS_BSR_ARCHIVE, size: super::MACOS_BSR_SIZE, sha256: super::MACOS_BSR_SHA256, extract: Extract::Flat },
        ],
        markers: &[Marker { rel: "tools/bsroformer-cpu/bs_roformer-cli", expect: 0 }],
    };

    // llama.cpp b13132 macos-arm64: Metal and the processor, rpath @loader_path.
    pub const LLAMA: Parts = NONE;
    pub const LLAMA_CUDA12: Parts = NONE;
    pub const LLAMA_VULKAN: Parts = NONE;
    pub const LLAMA_CPU: Parts = Parts {
        size: 17_266_103,
        files: &[FileSpec { url: "https://github.com/ggml-org/llama.cpp/releases/download/b13132/llama-b13132-bin-macos-arm64.tar.gz", dest_rel: "tools/llama-cpu/_llama.tar.gz", size: 17_266_103, sha256: "32af61fb235f2cced4a291977c425926884e6f2dc59bdd72017fa8285cabe7db", extract: Extract::Flat }],
        markers: &[Marker { rel: "tools/llama-cpu/llama-server", expect: 0 }],
    };

    pub const ORT: Parts = Parts {
        size: 36_936_435,
        files: &[
            FileSpec { url: "https://github.com/microsoft/onnxruntime/releases/download/v1.31.1/onnxruntime-osx-arm64-1.31.1.tgz", dest_rel: "models/runtime/_ort.tgz", size: 36_936_435, sha256: super::MACOS_ORT_SHA256, extract: Extract::Tree },
        ],
        markers: &[Marker { rel: "models/runtime/onnxruntime-osx-arm64-1.31.1/lib/libonnxruntime.1.31.1.dylib", expect: 0 }],
    };

    // ffmpeg 9.0.2 of ffmpeg.martin-riedl.de (static, signed): ffmpeg and ffprobe, a zip each. Not mirrored: a GPL
    // program is fetched from its builder.
    pub const FFMPEG: Parts = Parts {
        size: 56_713_400,
        files: &[
            FileSpec { url: "https://ffmpeg.martin-riedl.de/download/macos/arm64/1789931890_9.0.2/ffmpeg.zip", dest_rel: "tools/ffmpeg/_ffmpeg.zip", size: 28_395_699, sha256: "c8ed4c4e6978a03c485edbfe4e0a5dc2380f8a30bba5150531b31b094492d924", extract: Extract::Pick },
            FileSpec { url: "https://ffmpeg.martin-riedl.de/download/macos/arm64/1789931890_9.0.2/ffprobe.zip", dest_rel: "tools/ffmpeg/_ffprobe.zip", size: 28_317_701, sha256: "fcbe839537485eaee7a7a8bc5cbc0f90d53617e80943e8a5b2e31cb851197ea6", extract: Extract::Pick },
        ],
        markers: &[Marker { rel: "tools/ffmpeg/ffmpeg", expect: 66_332_880 }, Marker { rel: "tools/ffmpeg/ffprobe", expect: 66_158_064 }],
    };

    pub const YTDLP: Parts = super::ytdlp::MACOS;
}

// Страница драйверов NVIDIA (кнопка «Открыть сайт» — драйвер DLL-кой не ставится).
pub const NVIDIA_DRIVER_URL: &str = "https://www.nvidia.com/Download/index.aspx";

// ═══════════════════════════════════════════════════════════════════════════
//  МАНИФЕСТ
// ═══════════════════════════════════════════════════════════════════════════

/// Fish Audio Drama 3: веса apiplant/drama-q4 закреплённой ревизии и её движок одним компонентом (одно без другого
/// не работает). Целиком — 21 ГБ видеопамяти; на меньшей карте эксперты живут в оперативной памяти (`models::drama_unavailable`).
pub const DRAMA3_FILES: &[FileSpec] = &[
    FileSpec { url: "https://huggingface.co/apiplant/drama-q4/resolve/1fce9bd21d46a0311294aebfad19f994df90902f/.gitattributes", dest_rel: "models/drama3/.gitattributes", size: 1_570, sha256: "34448b82c17d60fec9b65b1f093c115ddbaadc04beb1b0140b6bfed2e012a930", extract: Extract::None },
    FileSpec { url: "https://huggingface.co/apiplant/drama-q4/resolve/1fce9bd21d46a0311294aebfad19f994df90902f/LICENSE", dest_rel: "models/drama3/LICENSE", size: 19_685, sha256: "733a32442087acbda12ecafe8e71eb8ee5890c89b50ce7ac4ea3777faa3c823e", extract: Extract::None },
    FileSpec { url: "https://huggingface.co/apiplant/drama-q4/resolve/1fce9bd21d46a0311294aebfad19f994df90902f/NOTICE", dest_rel: "models/drama3/NOTICE", size: 1_121, sha256: "a513aae85e0f74a5d0a7a6ca4fe2627fd5556bdc0e0076412f21a2296e5d3fe0", extract: Extract::None },
    FileSpec { url: "https://huggingface.co/apiplant/drama-q4/resolve/1fce9bd21d46a0311294aebfad19f994df90902f/README.md", dest_rel: "models/drama3/README.md", size: 3_137, sha256: "e3c9172d892f7031663cb60c9fc616d8dca799b9d5b5c896dbfd1df0bc9551e8", extract: Extract::None },
    FileSpec { url: "https://huggingface.co/apiplant/drama-q4/resolve/1fce9bd21d46a0311294aebfad19f994df90902f/codec.safetensors", dest_rel: "models/drama3/codec.safetensors", size: 837_939_684, sha256: "84bb73df0d9fe192018ecd5e5cddffebcad21b3c2f28e30ec2e1d5fc15083a41", extract: Extract::None },
    FileSpec { url: "https://huggingface.co/apiplant/drama-q4/resolve/1fce9bd21d46a0311294aebfad19f994df90902f/drama.json", dest_rel: "models/drama3/drama.json", size: 5_307, sha256: "4fe5640dd94e208e696935aeb19710b073caf3aafb726a4b3e667ee7f1f92a3f", extract: Extract::None },
    FileSpec { url: "https://huggingface.co/apiplant/drama-q4/resolve/1fce9bd21d46a0311294aebfad19f994df90902f/globals.safetensors", dest_rel: "models/drama3/globals.safetensors", size: 1_050_177_916, sha256: "1b3dbea1286ac4a0cb9f75671c1aed6e0d51da2e0218c1586a8ffa9fb179f886", extract: Extract::None },
    FileSpec { url: "https://huggingface.co/apiplant/drama-q4/resolve/1fce9bd21d46a0311294aebfad19f994df90902f/layer00.safetensors", dest_rel: "models/drama3/layer00.safetensors", size: 491_594_072, sha256: "6541d5e1bd20cacd532a78ac46d19f5a3ef9c4ec880ada97f0eaa7f3f5db5c05", extract: Extract::None },
    FileSpec { url: "https://huggingface.co/apiplant/drama-q4/resolve/1fce9bd21d46a0311294aebfad19f994df90902f/layer01.safetensors", dest_rel: "models/drama3/layer01.safetensors", size: 491_594_072, sha256: "7000cc6aead0bffd686dcfd7c94d4e3cb8d04ec37d16576c42c883371725d0de", extract: Extract::None },
    FileSpec { url: "https://huggingface.co/apiplant/drama-q4/resolve/1fce9bd21d46a0311294aebfad19f994df90902f/layer02.safetensors", dest_rel: "models/drama3/layer02.safetensors", size: 491_594_072, sha256: "383b9d5afbedfcf058a63cebbb98130418b2015b3b408e8d02946d6fc4b4ec84", extract: Extract::None },
    FileSpec { url: "https://huggingface.co/apiplant/drama-q4/resolve/1fce9bd21d46a0311294aebfad19f994df90902f/layer03.safetensors", dest_rel: "models/drama3/layer03.safetensors", size: 484_941_240, sha256: "4734df7ad21bcedaa0566a730d932db54a08dd7a501937a693f07e87c15f833b", extract: Extract::None },
    FileSpec { url: "https://huggingface.co/apiplant/drama-q4/resolve/1fce9bd21d46a0311294aebfad19f994df90902f/layer04.safetensors", dest_rel: "models/drama3/layer04.safetensors", size: 491_594_072, sha256: "9a40ac54d3aba510eebc0956952e4e1c266e3796b9cf509c974023c5b529a532", extract: Extract::None },
    FileSpec { url: "https://huggingface.co/apiplant/drama-q4/resolve/1fce9bd21d46a0311294aebfad19f994df90902f/layer05.safetensors", dest_rel: "models/drama3/layer05.safetensors", size: 491_594_072, sha256: "bd0c8c665a7fcd31bdc8b1d0d7c0b7a2176d04b245234b13c2812189330495bd", extract: Extract::None },
    FileSpec { url: "https://huggingface.co/apiplant/drama-q4/resolve/1fce9bd21d46a0311294aebfad19f994df90902f/layer06.safetensors", dest_rel: "models/drama3/layer06.safetensors", size: 491_594_072, sha256: "a90d446c3a3f919da83002b871f132521064164b433b506becfdc6021b709caf", extract: Extract::None },
    FileSpec { url: "https://huggingface.co/apiplant/drama-q4/resolve/1fce9bd21d46a0311294aebfad19f994df90902f/layer07.safetensors", dest_rel: "models/drama3/layer07.safetensors", size: 484_941_240, sha256: "265ad99ec624e82f513d2263593b8bbc5fd51067f8eef948fed101f6dbee76d7", extract: Extract::None },
    FileSpec { url: "https://huggingface.co/apiplant/drama-q4/resolve/1fce9bd21d46a0311294aebfad19f994df90902f/layer08.safetensors", dest_rel: "models/drama3/layer08.safetensors", size: 491_594_072, sha256: "d428ad1704c59adfc9f4a703c3c1090dfb8acf925c4def6df2d8ce3ae427eae3", extract: Extract::None },
    FileSpec { url: "https://huggingface.co/apiplant/drama-q4/resolve/1fce9bd21d46a0311294aebfad19f994df90902f/layer09.safetensors", dest_rel: "models/drama3/layer09.safetensors", size: 491_594_072, sha256: "8a4650096f0ebf418bf348c2a12605bf552656c9497a0d5b5de9ed33c5a9eb32", extract: Extract::None },
    FileSpec { url: "https://huggingface.co/apiplant/drama-q4/resolve/1fce9bd21d46a0311294aebfad19f994df90902f/layer10.safetensors", dest_rel: "models/drama3/layer10.safetensors", size: 491_594_072, sha256: "2ec2fa321ff483b962be2db48369d0e867fb3bb853ba476867108ef9bbb8027e", extract: Extract::None },
    FileSpec { url: "https://huggingface.co/apiplant/drama-q4/resolve/1fce9bd21d46a0311294aebfad19f994df90902f/layer11.safetensors", dest_rel: "models/drama3/layer11.safetensors", size: 484_941_240, sha256: "2c734336b700fdf43cd4c5da21ffce819669b291b0f282482b4741d1e174c987", extract: Extract::None },
    FileSpec { url: "https://huggingface.co/apiplant/drama-q4/resolve/1fce9bd21d46a0311294aebfad19f994df90902f/layer12.safetensors", dest_rel: "models/drama3/layer12.safetensors", size: 491_594_072, sha256: "584c5c6c126c6c02247688afb7d8bdc20b62cb8318504e151a1f4f20431fb422", extract: Extract::None },
    FileSpec { url: "https://huggingface.co/apiplant/drama-q4/resolve/1fce9bd21d46a0311294aebfad19f994df90902f/layer13.safetensors", dest_rel: "models/drama3/layer13.safetensors", size: 491_594_072, sha256: "2b93cddc4718a0801d18153e6254f932df53bb65f923a454c63e22553d0d2998", extract: Extract::None },
    FileSpec { url: "https://huggingface.co/apiplant/drama-q4/resolve/1fce9bd21d46a0311294aebfad19f994df90902f/layer14.safetensors", dest_rel: "models/drama3/layer14.safetensors", size: 491_594_072, sha256: "3e2b5bcd065e2a3a8f23db7442fcc0ed2def45b9a45ef7733cb5cf5dcd567017", extract: Extract::None },
    FileSpec { url: "https://huggingface.co/apiplant/drama-q4/resolve/1fce9bd21d46a0311294aebfad19f994df90902f/layer15.safetensors", dest_rel: "models/drama3/layer15.safetensors", size: 484_941_240, sha256: "7ae3cd1138be5741c854bb5833a79b45f3a075da38da4d3091d05323a0f6f65c", extract: Extract::None },
    FileSpec { url: "https://huggingface.co/apiplant/drama-q4/resolve/1fce9bd21d46a0311294aebfad19f994df90902f/layer16.safetensors", dest_rel: "models/drama3/layer16.safetensors", size: 491_594_072, sha256: "c2a1f91e6dad93feaac77f2bfced4cb11eab64917cccc5b90da893c8cceb9303", extract: Extract::None },
    FileSpec { url: "https://huggingface.co/apiplant/drama-q4/resolve/1fce9bd21d46a0311294aebfad19f994df90902f/layer17.safetensors", dest_rel: "models/drama3/layer17.safetensors", size: 491_594_072, sha256: "9963861e30334e6e338af27fadbe09edac6a5e5a8e497703d0389b04d65fc7b9", extract: Extract::None },
    FileSpec { url: "https://huggingface.co/apiplant/drama-q4/resolve/1fce9bd21d46a0311294aebfad19f994df90902f/layer18.safetensors", dest_rel: "models/drama3/layer18.safetensors", size: 491_594_072, sha256: "a59bd2b492afdaaea1f8839dbf3917a61af7da9decccd3df95fa9762fdec9827", extract: Extract::None },
    FileSpec { url: "https://huggingface.co/apiplant/drama-q4/resolve/1fce9bd21d46a0311294aebfad19f994df90902f/layer19.safetensors", dest_rel: "models/drama3/layer19.safetensors", size: 484_941_240, sha256: "ab0aebd5f49d357e257f363dec847fd8a2acf1e9a9dd4b00673a20a1df6026aa", extract: Extract::None },
    FileSpec { url: "https://huggingface.co/apiplant/drama-q4/resolve/1fce9bd21d46a0311294aebfad19f994df90902f/layer20.safetensors", dest_rel: "models/drama3/layer20.safetensors", size: 491_594_072, sha256: "fad98d824c1a48fbd695b1478339d366bbec776ff2b81187ea6092103eb76c89", extract: Extract::None },
    FileSpec { url: "https://huggingface.co/apiplant/drama-q4/resolve/1fce9bd21d46a0311294aebfad19f994df90902f/layer21.safetensors", dest_rel: "models/drama3/layer21.safetensors", size: 491_594_072, sha256: "b9cfc9357749d2917601cbc46a36c21f2e6421071e26525a58bfb1219160ce1e", extract: Extract::None },
    FileSpec { url: "https://huggingface.co/apiplant/drama-q4/resolve/1fce9bd21d46a0311294aebfad19f994df90902f/layer22.safetensors", dest_rel: "models/drama3/layer22.safetensors", size: 491_594_072, sha256: "8047125966fae6c68c5877d32143468b0d1356315b4ad884085f12354bab2cef", extract: Extract::None },
    FileSpec { url: "https://huggingface.co/apiplant/drama-q4/resolve/1fce9bd21d46a0311294aebfad19f994df90902f/layer23.safetensors", dest_rel: "models/drama3/layer23.safetensors", size: 484_941_240, sha256: "2fb6032e99495b69c88f696f7b394cd173b4f6653c2e8821ea906f0c3b6ce6d4", extract: Extract::None },
    FileSpec { url: "https://huggingface.co/apiplant/drama-q4/resolve/1fce9bd21d46a0311294aebfad19f994df90902f/layer24.safetensors", dest_rel: "models/drama3/layer24.safetensors", size: 491_594_072, sha256: "8ab72775ec73f6a6d4c03563b5247a206ca43d68cc5a15d6b49866642ee4e829", extract: Extract::None },
    FileSpec { url: "https://huggingface.co/apiplant/drama-q4/resolve/1fce9bd21d46a0311294aebfad19f994df90902f/layer25.safetensors", dest_rel: "models/drama3/layer25.safetensors", size: 491_594_072, sha256: "7adb4c2e25aab02979a2a66f9e722750a81bc81b952759323a304fa50155051e", extract: Extract::None },
    FileSpec { url: "https://huggingface.co/apiplant/drama-q4/resolve/1fce9bd21d46a0311294aebfad19f994df90902f/layer26.safetensors", dest_rel: "models/drama3/layer26.safetensors", size: 491_594_072, sha256: "3183953c8f728446f070459f5339fe15ac97cb8d58a3dad3e4e035096ed39467", extract: Extract::None },
    FileSpec { url: "https://huggingface.co/apiplant/drama-q4/resolve/1fce9bd21d46a0311294aebfad19f994df90902f/layer27.safetensors", dest_rel: "models/drama3/layer27.safetensors", size: 484_941_240, sha256: "3bd9566925b16fdaebbafcfca7f87933388410eeefeeacbcc694b9f19c8c8c77", extract: Extract::None },
    FileSpec { url: "https://huggingface.co/apiplant/drama-q4/resolve/1fce9bd21d46a0311294aebfad19f994df90902f/layer28.safetensors", dest_rel: "models/drama3/layer28.safetensors", size: 491_594_072, sha256: "2095bc8e0b53ec8737605d73f41b392ddae53332d99cc6ca18c72c9c9c5967d4", extract: Extract::None },
    FileSpec { url: "https://huggingface.co/apiplant/drama-q4/resolve/1fce9bd21d46a0311294aebfad19f994df90902f/layer29.safetensors", dest_rel: "models/drama3/layer29.safetensors", size: 491_594_072, sha256: "ff9133c5fb2510d44bc86ff47861e8c7cab992b27be33768fb36c8c0754bdf54", extract: Extract::None },
    FileSpec { url: "https://huggingface.co/apiplant/drama-q4/resolve/1fce9bd21d46a0311294aebfad19f994df90902f/layer30.safetensors", dest_rel: "models/drama3/layer30.safetensors", size: 491_594_072, sha256: "31a56962fba00360cc4f8785d4530321bc65217ea9adc69e294edc85e09cd256", extract: Extract::None },
    FileSpec { url: "https://huggingface.co/apiplant/drama-q4/resolve/1fce9bd21d46a0311294aebfad19f994df90902f/layer31.safetensors", dest_rel: "models/drama3/layer31.safetensors", size: 484_941_240, sha256: "d6fb33473b61f81457318b2de4de5d6ff102a4db13fa27a42a7415a23232f909", extract: Extract::None },
    FileSpec { url: "https://huggingface.co/apiplant/drama-q4/resolve/1fce9bd21d46a0311294aebfad19f994df90902f/layer32.safetensors", dest_rel: "models/drama3/layer32.safetensors", size: 491_594_072, sha256: "d958faa82b5a713dbd0fc4d52b6190c23ce4bbb0b33a554c958bd96b2b4e58ab", extract: Extract::None },
    FileSpec { url: "https://huggingface.co/apiplant/drama-q4/resolve/1fce9bd21d46a0311294aebfad19f994df90902f/layer33.safetensors", dest_rel: "models/drama3/layer33.safetensors", size: 491_594_072, sha256: "9ae3497ec8f5098b86ab3449364476bf950b01c12b25334ba1af105705f65712", extract: Extract::None },
    FileSpec { url: "https://huggingface.co/apiplant/drama-q4/resolve/1fce9bd21d46a0311294aebfad19f994df90902f/layer34.safetensors", dest_rel: "models/drama3/layer34.safetensors", size: 491_594_072, sha256: "9d4b0aee182f40c2747708d3b8a6a05c5a93364a664e215559c63197d86d5a6d", extract: Extract::None },
    FileSpec { url: "https://huggingface.co/apiplant/drama-q4/resolve/1fce9bd21d46a0311294aebfad19f994df90902f/layer35.safetensors", dest_rel: "models/drama3/layer35.safetensors", size: 484_941_240, sha256: "1ef286bbb7bdf15cae350dc45dc43f89e8de435f88d8f18290d3c965c44b9eba", extract: Extract::None },
    FileSpec { url: "https://huggingface.co/apiplant/drama-q4/resolve/1fce9bd21d46a0311294aebfad19f994df90902f/layer36.safetensors", dest_rel: "models/drama3/layer36.safetensors", size: 491_594_072, sha256: "e097425a075c208948e558ded50c85fb3b680581d6c654e81ce1b657cbe385b5", extract: Extract::None },
    FileSpec { url: "https://huggingface.co/apiplant/drama-q4/resolve/1fce9bd21d46a0311294aebfad19f994df90902f/layer37.safetensors", dest_rel: "models/drama3/layer37.safetensors", size: 491_594_072, sha256: "050478806fbe737cf84a4ee57a1f99ebd8908e4b5dc474396079b6980118d7ae", extract: Extract::None },
    FileSpec { url: "https://huggingface.co/apiplant/drama-q4/resolve/1fce9bd21d46a0311294aebfad19f994df90902f/layer38.safetensors", dest_rel: "models/drama3/layer38.safetensors", size: 491_594_072, sha256: "16c4d89cf6421a66ab818bd70ae6ebb865f10fbb064b1bea7e4d55a13d92c77a", extract: Extract::None },
    FileSpec { url: "https://huggingface.co/apiplant/drama-q4/resolve/1fce9bd21d46a0311294aebfad19f994df90902f/layer39.safetensors", dest_rel: "models/drama3/layer39.safetensors", size: 484_941_240, sha256: "efadbb0557562ee96b1cdd0551b11c2cb390b31bbeb713e3fc33d4b76465ae0d", extract: Extract::None },
    FileSpec { url: "https://huggingface.co/apiplant/drama-q4/resolve/1fce9bd21d46a0311294aebfad19f994df90902f/tokenizer.json", dest_rel: "models/drama3/tokenizer.json", size: 20_791_070, sha256: "0e9b9db76b2f0389b04b6ef057a2ac3b89100b7e96f2dd7034d19580a09654d6", extract: Extract::None },
    FileSpec { url: "https://huggingface.co/apiplant/drama-q4/resolve/1fce9bd21d46a0311294aebfad19f994df90902f/tower.safetensors", dest_rel: "models/drama3/tower.safetensors", size: 1_432_245_128, sha256: "52b5ad6ff0b85375e7ab30c84fe46828b17dfe390b8548024e304305102c6908", extract: Extract::None },
    platform::DRAMA_ENGINE,
];
const DRAMA3_WEIGHTS: u64 = 22_938_419_178;
const DRAMA3_MARKERS: &[Marker] = &[
    Marker { rel: "models/drama3/layer39.safetensors", expect: 484_941_240 },
    Marker { rel: "models/drama3/tokenizer.json", expect: 20_791_070 },
    Marker { rel: platform::DRAMA_ENGINE.dest_rel, expect: platform::DRAMA_ENGINE.size },
];

/// Supertonic 3 int8 (askurios8, weight-only int8 of Supertone/supertonic-3; Open RAIL-M): four ONNX graphs, the text
/// indexer and the ten preset voices.
const SUPERTONIC3_FILES: &[FileSpec] = &[
    FileSpec { url: "https://huggingface.co/askurios8/supertonic-3-int8/resolve/95618f5d61cef4923c3b802a332fd603723718f7/LICENSE", dest_rel: "models/supertonic3/LICENSE", size: 15_007, sha256: "0d944a9110fed9a9602d60e0423a272903e7bd21ab060490774efc77c2275e9f", extract: Extract::None },
    FileSpec { url: "https://huggingface.co/askurios8/supertonic-3-int8/resolve/95618f5d61cef4923c3b802a332fd603723718f7/onnx/duration_predictor.onnx", dest_rel: "models/supertonic3/onnx/duration_predictor.onnx", size: 3_700_147, sha256: "c3eb91414d5ff8a7a239b7fe9e34e7e2bf8a8140d8375ffb14718b1c639325db", extract: Extract::None },
    FileSpec { url: "https://huggingface.co/askurios8/supertonic-3-int8/resolve/95618f5d61cef4923c3b802a332fd603723718f7/onnx/text_encoder.onnx", dest_rel: "models/supertonic3/onnx/text_encoder.onnx", size: 9_734_378, sha256: "67b0975e50689f599a7834255d53a7cfd72a9f028b0f56e0040ba7dc5007d9cf", extract: Extract::None },
    FileSpec { url: "https://huggingface.co/askurios8/supertonic-3-int8/resolve/95618f5d61cef4923c3b802a332fd603723718f7/onnx/vector_estimator.onnx", dest_rel: "models/supertonic3/onnx/vector_estimator.onnx", size: 65_769_855, sha256: "f903a5ed046bb92cf1e557393623d7e709b527d338b042cc0bf9bce417185e5a", extract: Extract::None },
    FileSpec { url: "https://huggingface.co/askurios8/supertonic-3-int8/resolve/95618f5d61cef4923c3b802a332fd603723718f7/onnx/vocoder.onnx", dest_rel: "models/supertonic3/onnx/vocoder.onnx", size: 25_820_373, sha256: "ab337d1a10ed54c24cb42e0ea9be3733603149517fa0a8f54d07ef816cb766df", extract: Extract::None },
    FileSpec { url: "https://huggingface.co/askurios8/supertonic-3-int8/resolve/95618f5d61cef4923c3b802a332fd603723718f7/onnx/tts.json", dest_rel: "models/supertonic3/onnx/tts.json", size: 8_253, sha256: "42078d3aef1cd43ab43021f3c54f47d2d75ceb4e75f627f118890128b06a0d09", extract: Extract::None },
    FileSpec { url: "https://huggingface.co/askurios8/supertonic-3-int8/resolve/95618f5d61cef4923c3b802a332fd603723718f7/onnx/unicode_indexer.json", dest_rel: "models/supertonic3/onnx/unicode_indexer.json", size: 277_676, sha256: "9bf7346e43883a81f8645c81224f786d43c5b57f3641f6e7671a7d6c493cb24f", extract: Extract::None },
    FileSpec { url: "https://huggingface.co/askurios8/supertonic-3-int8/resolve/95618f5d61cef4923c3b802a332fd603723718f7/voice_styles/F1.json", dest_rel: "models/supertonic3/voice_styles/F1.json", size: 292_046, sha256: "bbdec6ee00231c2c742ad05483df5334cab3b52fda3ba38e6a07059c4563dbc2", extract: Extract::None },
    FileSpec { url: "https://huggingface.co/askurios8/supertonic-3-int8/resolve/95618f5d61cef4923c3b802a332fd603723718f7/voice_styles/F2.json", dest_rel: "models/supertonic3/voice_styles/F2.json", size: 292_423, sha256: "7c722c6a72707b1a77f035d67f0d1351ba187738e06f7683e8c72b1df3477fc6", extract: Extract::None },
    FileSpec { url: "https://huggingface.co/askurios8/supertonic-3-int8/resolve/95618f5d61cef4923c3b802a332fd603723718f7/voice_styles/F3.json", dest_rel: "models/supertonic3/voice_styles/F3.json", size: 290_794, sha256: "12f6ef2573baa2defa1128069cb59f203e3ab67c92af77b42df8a0e3a2f7c6ab", extract: Extract::None },
    FileSpec { url: "https://huggingface.co/askurios8/supertonic-3-int8/resolve/95618f5d61cef4923c3b802a332fd603723718f7/voice_styles/F4.json", dest_rel: "models/supertonic3/voice_styles/F4.json", size: 291_808, sha256: "c2fa764c1225a76dfc3e2c73e8aa4f70d9ee48793860eb34c295fff01c2e032b", extract: Extract::None },
    FileSpec { url: "https://huggingface.co/askurios8/supertonic-3-int8/resolve/95618f5d61cef4923c3b802a332fd603723718f7/voice_styles/F5.json", dest_rel: "models/supertonic3/voice_styles/F5.json", size: 291_479, sha256: "45966e73316415626cf41a7d1c6f3b4c70dbc1ba2bee5c1978ef0ce33244fc8d", extract: Extract::None },
    FileSpec { url: "https://huggingface.co/askurios8/supertonic-3-int8/resolve/95618f5d61cef4923c3b802a332fd603723718f7/voice_styles/M1.json", dest_rel: "models/supertonic3/voice_styles/M1.json", size: 291_748, sha256: "e35604687f5d23694b8e91593a93eec0e4eca6c0b02bb8ed69139ab2ea6b0a5b", extract: Extract::None },
    FileSpec { url: "https://huggingface.co/askurios8/supertonic-3-int8/resolve/95618f5d61cef4923c3b802a332fd603723718f7/voice_styles/M2.json", dest_rel: "models/supertonic3/voice_styles/M2.json", size: 292_055, sha256: "b76cbf62bac707c710cf0ae5aba5e31eea1a6339a9734bfae33ab98499534a50", extract: Extract::None },
    FileSpec { url: "https://huggingface.co/askurios8/supertonic-3-int8/resolve/95618f5d61cef4923c3b802a332fd603723718f7/voice_styles/M3.json", dest_rel: "models/supertonic3/voice_styles/M3.json", size: 290_198, sha256: "ea1ac35ccb91b0d7ecad533a2fbd0eec10c91513d8951e3b25fbba99954e159b", extract: Extract::None },
    FileSpec { url: "https://huggingface.co/askurios8/supertonic-3-int8/resolve/95618f5d61cef4923c3b802a332fd603723718f7/voice_styles/M4.json", dest_rel: "models/supertonic3/voice_styles/M4.json", size: 291_522, sha256: "ca8eefad4fcd989c9379032ff3e50738adc547eeb5e221b82593a6d7b3bac303", extract: Extract::None },
    FileSpec { url: "https://huggingface.co/askurios8/supertonic-3-int8/resolve/95618f5d61cef4923c3b802a332fd603723718f7/voice_styles/M5.json", dest_rel: "models/supertonic3/voice_styles/M5.json", size: 291_469, sha256: "dd22b92740314321f8ae11c5e87f8dd60d060f15dd3a632b5adf77f471f77af2", extract: Extract::None },
];
const SUPERTONIC3_SIZE: u64 = 108_241_231;
/// Qwen3-TTS 1.7B GGUF (Serveurperso/Qwen3-TTS-GGUF, Apache 2.0): the 12 Hz codec and the CustomVoice and Base talkers
/// of each quantisation.
const QWEN_CODEC: FileSpec = FileSpec { url: "https://huggingface.co/Serveurperso/Qwen3-TTS-GGUF/resolve/b7ee2e8c7459c3bea99da23e3d178125a7d1713c/qwen-tokenizer-12hz-Q8_0.gguf", dest_rel: "models/qwen3-tts/qwen-tokenizer-12hz-Q8_0.gguf", size: 291_150_624, sha256: "1883beeed99348fc35e23dd225e9082f93f6f8c109330a33d935baa8acdbfd94", extract: Extract::None };
const QWEN_Q4_K_M: FileSpec = FileSpec { url: "https://huggingface.co/Serveurperso/Qwen3-TTS-GGUF/resolve/b7ee2e8c7459c3bea99da23e3d178125a7d1713c/qwen-talker-1.7b-customvoice-Q4_K_M.gguf", dest_rel: "models/qwen3-tts/qwen-talker-1.7b-customvoice-Q4_K_M.gguf", size: 1_182_631_296, sha256: "cc328834a631bc08bf9f43e62fa23f8a1383d9b429864ce6690cfb172077fc4a", extract: Extract::None };
const QWEN_Q8_0: FileSpec = FileSpec { url: "https://huggingface.co/Serveurperso/Qwen3-TTS-GGUF/resolve/b7ee2e8c7459c3bea99da23e3d178125a7d1713c/qwen-talker-1.7b-customvoice-Q8_0.gguf", dest_rel: "models/qwen3-tts/qwen-talker-1.7b-customvoice-Q8_0.gguf", size: 2_042_834_304, sha256: "cab2cff67a0a557310febe558dc83076b28ed790e491867eb2751759f4cd89fa", extract: Extract::None };

const QWEN_BASE_Q4_K_M: FileSpec = FileSpec { url: "https://huggingface.co/Serveurperso/Qwen3-TTS-GGUF/resolve/b7ee2e8c7459c3bea99da23e3d178125a7d1713c/qwen-talker-1.7b-base-Q4_K_M.gguf", dest_rel: "models/qwen3-tts/qwen-talker-1.7b-base-Q4_K_M.gguf", size: 1_219_245_248, sha256: "ea393ebaf2167ea23ce9fc18b093822851358a950d7075cd47ab4f6ce23e887d", extract: Extract::None };
const QWEN_RU_STRESS: FileSpec = FileSpec { url: "https://huggingface.co/siriusfreak/qwen3-tts-12hz-1.7b-ru-stress-cf/resolve/c16b3af3db3095120efc1ebb73f6522442bcb3b1/lora/adapter.safetensors", dest_rel: "models/qwen3-tts/qwen-talker-1.7b-base-ru-stress-lora.safetensors", size: 34_908_456, sha256: "88a94c0fbe85800d309f94bb9c28d698bf9c86d9494617b6cf4dd996cc13648b", extract: Extract::None };
const QWEN_DESIGN_Q4_K_M: FileSpec = FileSpec { url: "https://huggingface.co/Serveurperso/Qwen3-TTS-GGUF/resolve/b7ee2e8c7459c3bea99da23e3d178125a7d1713c/qwen-talker-1.7b-voicedesign-Q4_K_M.gguf", dest_rel: "models/qwen3-tts/qwen-talker-1.7b-voicedesign-Q4_K_M.gguf", size: 1_182_630_816, sha256: "7605ed0cc5e72059f27468c27f70c070e05d1cc0c7b1c76bfb9cba717a59eee3", extract: Extract::None };
const QWEN_DESIGN_Q8_0: FileSpec = FileSpec { url: "https://huggingface.co/Serveurperso/Qwen3-TTS-GGUF/resolve/b7ee2e8c7459c3bea99da23e3d178125a7d1713c/qwen-talker-1.7b-voicedesign-Q8_0.gguf", dest_rel: "models/qwen3-tts/qwen-talker-1.7b-voicedesign-Q8_0.gguf", size: 2_042_833_824, sha256: "575610ab1ddcca4dca6bd9a64bcd859d93bbad8764f9cab24e1dbc0c51f62276", extract: Extract::None };
const QWEN_BASE_Q8_0: FileSpec = FileSpec { url: "https://huggingface.co/Serveurperso/Qwen3-TTS-GGUF/resolve/b7ee2e8c7459c3bea99da23e3d178125a7d1713c/qwen-talker-1.7b-base-Q8_0.gguf", dest_rel: "models/qwen3-tts/qwen-talker-1.7b-base-Q8_0.gguf", size: 2_079_448_256, sha256: "4b9a33a236908dd9435a42f7a396e38038329d053b704342a6413c08544c4fda", extract: Extract::None };
const SUPERTONIC3_MARKERS: &[Marker] = &[
    Marker { rel: "models/supertonic3/onnx/vector_estimator.onnx", expect: 65_769_855 },
    Marker { rel: "models/supertonic3/onnx/vocoder.onnx", expect: 25_820_373 },
    Marker { rel: "models/supertonic3/voice_styles/M5.json", expect: 291_469 },
];


include!("manifest.rs");

include!("transfer.rs");

// ═══════════════════════════════════════════════════════════════════════════
/// Models of a former version that nothing reads any more (Speech Studio 0.1.0: Parakeet and Silero VAD on ONNX Runtime;
/// 0.2.4: the Faster-Whisper models and the Higgs engine library on Windows and Linux, which audiocpp_server replaced),
/// under the models folder.
const RETIRED: &[&str] = &[
    "tdt",
    "tdt-ultra-int8",
    "silero-vad/silero_vad.onnx",
    "whisper",
    "higgs-engine/audiocpp_engine.dll",
    "higgs-engine/audiocpp_engine.dll.json",
    "higgs-engine/libaudiocpp_engine.so",
    "higgs-engine/libaudiocpp_engine.so.json",
];

/// Programs of a former version that nothing runs any more, under the program folder: ONNX Runtime 1.28.2 (before
/// 1.31.1).
const RETIRED_TOOLS: &[&str] = &[
    "models/runtime/onnxruntime-win-x64-1.28.2",
    "models/runtime/onnxruntime-win-x64-gpu_cuda13-1.28.2",
    "models/runtime/onnxruntime-linux-x64-1.28.2",
    "models/runtime/onnxruntime-linux-x64-gpu_cuda13-1.28.2",
    "models/runtime/onnxruntime-osx-arm64-1.28.2",
];

/// Removes the retired models and programs (RETIRED under the models folder, RETIRED_TOOLS under the program folder),
/// so they do not keep gigabytes that no row of the setup screen shows. A link (another program's folder linked in)
/// loses only the link; a hard-linked file stays with the program that shares it.
pub fn remove_retired(repo_root: &Path, models_root: &Path) {
    retire(models_root, RETIRED);
    retire(repo_root, RETIRED_TOOLS);
}

fn retire(root: &Path, retired: &[&str]) {
    for rel in retired {
        let path = root.join(rel);
        let Ok(meta) = std::fs::symlink_metadata(&path) else { continue };
        let removed = if meta.file_type().is_symlink() {
            std::fs::remove_dir(&path).or_else(|_| std::fs::remove_file(&path))
        } else if meta.is_dir() {
            std::fs::remove_dir_all(&path)
        } else {
            std::fs::remove_file(&path)
        };
        match removed {
            Ok(()) => tracing::info!("removed the retired {}", path.display()),
            Err(e) => tracing::error!("[ERROR] could not remove the retired {}: {e}", path.display()),
        }
    }
}

/// Install records of the Whisper-Faster r192.3/r189.1 program and its CUDA 11 cuBLAS and cuDNN 8 (Speech Studio 0.2.4 and
/// earlier), which lay flat in tools/whisper; Whisper is CrisperWhisper in audiocpp_server now.
const RETIRED_WHISPER_RECORDS: &[&str] = &[
    "tools/whisper/_whisper.zip.json",
    "tools/whisper/_wcublas.zip.json",
    "tools/whisper/_wcudnn.zip.json",
    "tools/whisper/_wcublas.tar.xz.json",
    "tools/whisper/_wcudnn.tar.xz.json",
];

/// Removes the former Whisper program and its CUDA 11 libraries: what their install records list, and an older
/// install without records (the program and the cuBLAS and cuDNN libraries lying directly in tools/whisper).
pub fn remove_retired_whisper(repo_root: &Path) {
    let dir = repo_root.join("tools").join("whisper");
    let mut doomed: Vec<PathBuf> = Vec::new();
    for rel in RETIRED_WHISPER_RECORDS {
        let record = repo_root.join(rel);
        let Ok(text) = std::fs::read_to_string(&record) else { continue };
        match serde_json::from_str::<ArchiveRecord>(&text) {
            Ok(r) => doomed.extend(r.files.iter().filter(|x| x.path.starts_with("tools/whisper/")).map(|x| repo_root.join(&x.path))),
            Err(e) => tracing::error!("[ERROR] the install record {} is unreadable: {e}", record.display()),
        }
        doomed.push(record);
    }
    if let Ok(entries) = std::fs::read_dir(&dir) {
        for e in entries.flatten() {
            let name = e.file_name().to_string_lossy().to_ascii_lowercase();
            let old_program = name == "whisper-faster.exe" || name == "whisper-faster";
            let old_cuda = ["cublas", "cudnn", "libcublas", "libcudnn"].iter().any(|p| name.starts_with(p));
            if (old_program || old_cuda) && e.path().is_file() {
                doomed.push(e.path());
            }
        }
    }
    doomed.sort();
    doomed.dedup();
    for path in doomed {
        match std::fs::remove_file(&path) {
            Ok(()) => tracing::info!("removed the retired Whisper file {}", path.display()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => tracing::error!("[ERROR] could not remove the retired Whisper file {}: {e}", path.display()),
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn dub_pin_keeps_the_active_server_generation() {
        use acpp_server::asset::{self, Build};

        #[cfg(windows)]
        let assets = [asset::SERVER_WIN_CUDA13, asset::SERVER_WIN_CUDA12, asset::SERVER_WIN_VULKAN, asset::SERVER_WIN_CPU];
        #[cfg(target_os = "linux")]
        let assets = [asset::SERVER_LINUX_CUDA13, asset::SERVER_LINUX_CUDA12, asset::SERVER_LINUX_VULKAN, asset::SERVER_LINUX_CPU];
        #[cfg(target_os = "macos")]
        let assets = [asset::SERVER_MACOS];

        #[cfg(not(target_os = "macos"))]
        let builds = [
            (Build::Cuda13, "audiocpp"),
            (Build::Cuda12, "audiocpp-cuda12"),
            (Build::Vulkan, "audiocpp-vulkan"),
            (Build::Cpu, "audiocpp-cpu"),
        ];
        #[cfg(target_os = "macos")]
        let builds = [(Build::Metal, "audiocpp-metal")];

        let tag = if cfg!(target_os = "macos") { "server-6d6cb6a5" } else { "server-5367e6d4" };
        let archive = if cfg!(windows) { "_server.zip" } else { "_server.tar.gz" };
        let binary = if cfg!(windows) { "audiocpp_server.exe" } else { "audiocpp_server" };
        assert_eq!(builds.len(), assets.len());
        for ((build, dir), asset) in builds.into_iter().zip(assets) {
            let parts = super::platform::server_parts(build);
            let [file] = parts.files else { panic!("expected one archive for {dir}") };
            let [marker] = parts.markers else { panic!("expected one executable for {dir}") };
            assert!(file.url.split('/').any(|segment| segment == tag), "{}", file.url);
            assert_eq!(file.url, asset.url);
            assert_eq!(file.sha256, asset.sha256);
            assert_eq!(file.size, asset.size);
            assert_eq!(parts.size, asset.size);
            assert_eq!(file.dest_rel, format!("tools/{dir}/{archive}"));
            assert_eq!(marker.rel, format!("tools/{dir}/{binary}"));
        }
    }

    /// mirror_url rewrites only exact https://huggingface.co/ URLs; lookalikes and other hosts stay untouched.
    #[test]
    fn mirror_url_rewrites_only_the_exact_huggingface_host() {
        assert_eq!(
            crate::mirror_url("https://huggingface.co/tts-models/resolve/abc/f.wav"),
            "https://hf-mirror.com/tts-models/resolve/abc/f.wav"
        );
        assert_eq!(crate::mirror_url("https://huggingface.co"), "https://huggingface.co");
        assert_eq!(crate::mirror_url("https://huggingface.co.evil.test/x"), "https://huggingface.co.evil.test/x");
        assert_eq!(crate::mirror_url("https://not-huggingface.co/x"), "https://not-huggingface.co/x");
        assert_eq!(crate::mirror_url("http://huggingface.co/x"), "http://huggingface.co/x");
        assert_eq!(crate::mirror_url("https://github.com/x/y.zip"), "https://github.com/x/y.zip");
    }

    #[test]
    fn the_mirror_flag_gates_the_rewrite() {
        crate::set_hf_mirror(true);
        assert!(crate::hf_mirror_on());
        assert_eq!(download_url("https://huggingface.co/a/b", &crate::mirror_url("https://huggingface.co/a/b")), "https://hf-mirror.com/a/b");
        assert_eq!(download_url("https://github.com/x/y.zip", &crate::mirror_url("https://github.com/x/y.zip")), "https://github.com/x/y.zip");
        crate::set_hf_mirror(false);
        assert!(!crate::hf_mirror_on());
        assert_eq!(download_url("https://huggingface.co/a/b", &crate::mirror_url("https://huggingface.co/a/b")), "https://huggingface.co/a/b");
    }

    #[test]
    fn macos_legacy_ort_pin_is_checked_even_outside_the_manifest() {
        assert_eq!(macos_archive_target(MACOS_ORT_SHA256), Some("macos-14"));
        assert_eq!(macos_archive_target(&MACOS_ORT_SHA256.to_ascii_uppercase()), Some("macos-14"));
        assert_eq!(macos_archive_target(MACOS_BSR_SHA256), Some("macos-15"));
        assert_eq!(macos_archive_target(&"b".repeat(64)), None);
        assert_eq!(manifest().iter().any(|c| c.id == "bsroformer-engine-cpu"), missing_archive_target(MACOS_BSR_SHA256).is_none());
        let supported = speech_sys::macos::managed_ort_supported();
        assert_eq!(manifest().iter().any(|c| c.id == "onnxruntime"), supported);
        let component = Component {
            id: "onnxruntime", name: "ORT".into(), purpose: String::new(),
            requirement: Requirement::Required, delivery: Delivery::Download, size: 36_936_435,
            files: &[FileSpec {
                url: "https://example.org/mirror.tgz", dest_rel: "models/runtime/_ort.tgz",
                size: 36_936_435, sha256: MACOS_ORT_SHA256, extract: Extract::Tree,
            }],
            markers: &[Marker {
                rel: "models/runtime/onnxruntime-osx-arm64-1.31.1/lib/libonnxruntime.1.31.1.dylib", expect: 0,
            }],
            external_url: None,
        };
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let plan = TransferPlan::full(root, &root.join("models"), vec![component], &["onnxruntime".into()]);
        if supported {
            assert_eq!(plan.unwrap().bytes(), 36_936_435);
        } else {
            assert_eq!(plan.err().unwrap().code, "missing_feature");
            let rejected = fetch_components(root, &["onnxruntime".into()], &|| false,
                &|_| panic!("incompatible download started"), |_| panic!("incompatible archive installed"));
            assert_eq!(rejected.unwrap_err().code, "unknown_component");
        }
    }

    #[test]
    fn macos_bsroformer_projection_is_scoped_and_checks_archive_bytes() {
        assert!(bsr_macos_path(MACOS_BSR_ARCHIVE));
        for prefix in ["models/.speech-incoming/key/", "models/runtime/.speech-incoming/key/"] {
            assert!(bsr_macos_path(&format!("{prefix}{MACOS_BSR_ARCHIVE}")));
        }
        for prefix in ["other/", "models/.speech-incoming/../", "models/.speech-incoming/key/extra/"] {
            assert!(!bsr_macos_path(&format!("{prefix}{MACOS_BSR_ARCHIVE}")));
        }
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("archive");
        File::create(&path).unwrap().set_len(MACOS_BSR_SIZE).unwrap();
        assert!(!bsr_macos_archive(File::open(&path).unwrap()).unwrap().1);
        assert!(!is_macos_bsr_archive(MACOS_BSR_SHA256, MACOS_BSR_SIZE, "tools/other/_engine.tar.xz"));
        assert!(!is_macos_bsr_archive(MACOS_BSR_SHA256, MACOS_BSR_SIZE + 1, MACOS_BSR_ARCHIVE));
        for &(name, alias) in BSR_MACOS_DYLIBS {
            assert_eq!(soname_of(name).as_deref(), Some(alias));
        }
    }

    #[test]
    #[ignore = "set SPEECH_TEST_BSR_MACOS_ARCHIVE to chenmozhijin v0.1.0 arm64 tar.xz"]
    fn macos_bsroformer_extracts_signed_members_without_executing_the_cli() {
        let path = PathBuf::from(std::env::var_os("SPEECH_TEST_BSR_MACOS_ARCHIVE").unwrap());
        let doc: Value = serde_json::from_str(include_str!("../../../distribution/components-src/runtime.json")).unwrap();
        let file: package_catalogue::FileEntry = serde_json::from_value(doc["files"].as_array().unwrap().iter()
            .find(|f| f["file_id"] == "bsroformer-engine-cpu-macos").unwrap().clone()).unwrap();
        let temp = tempfile::tempdir().unwrap();
        for prefix in ["", "models/.speech-incoming/test/"] {
            let dir = temp.path().join(if prefix.is_empty() { "offline" } else { "online" });
            let written = extract_package(&path, &format!("{prefix}{MACOS_BSR_ARCHIVE}"), Extract::Flat, &dir, true).unwrap();
            assert_eq!(written.len(), 11);
            assert_eq!(written.len(), file.contents.len());
            for member in &file.contents {
                let target = dir.join(&member.path);
                assert!(written.contains(&target));
                let meta = std::fs::symlink_metadata(&target).unwrap();
                assert!(meta.is_file());
                assert_eq!(meta.len(), member.bytes);
                assert_eq!(sha256_file(&target, &|| false).unwrap().unwrap(), member.sha256);
                #[cfg(unix)]
                {
                    use std::os::unix::fs::PermissionsExt;
                    assert_eq!(meta.permissions().mode() & 0o777, if member.role == "program" { 0o755 } else { 0o644 });
                }
            }
        }
    }

    #[test]
    fn completion_and_removal_hooks_keep_the_component_claimed() {
        let root = tempfile::tempdir().unwrap();
        let id = if speech_sys::macos::managed_ort_supported() { "onnxruntime" } else { "llama" };
        let c = manifest().into_iter().find(|c| c.id == id).unwrap();
        let ids = vec![c.id.to_string()];
        assert!(c.files.iter().all(|f| f.extract != Extract::None));
        for marker in c.markers {
            sized(&root.path().join(marker.rel), marker.expect.max(1));
        }
        let paths: Vec<_> = c.markers.iter().map(|m| root.path().join(m.rel)).collect();
        for f in c.files {
            write_record(root.path(), f, &paths).unwrap();
        }
        let result = fetch_components(root.path(), &ids, &|| false, &|_| {}, |selected| {
            assert_eq!(selected.iter().map(|c| c.id).collect::<Vec<_>>(), [c.id]);
            assert!(component_status(root.path(), selected[0]).installed);
            assert!(try_claim(&ids).is_none(), "activation is still protected");
            37
        }).unwrap();
        assert_eq!(result, 37);
        assert!(try_claim(&ids).is_some(), "completion releases its claim");
        let report = remove_files(root.path(), &ids, |id| {
            assert_eq!(id, c.id);
            assert!(try_claim(&ids).is_none(), "selection cleanup is still protected");
            assert!(!component_status(root.path(), &c).installed);
            vec!["selection cleanup error".into()]
        }).unwrap();
        assert_eq!(report.removed, ids);
        assert_eq!(report.errors, ["selection cleanup error"]);
        assert!(try_claim(&ids).is_some());
    }

    #[test]
    fn cancelled_preparation_does_not_publish_completion_or_activate_a_model() {
        let root = tempfile::tempdir().unwrap();
        let result = fetch_components(root.path(), &["parakeet-ultra".into()], &|| true, &|_| {}, |_| panic!("cancelled"));
        assert_eq!(result.unwrap_err().code, CANCELLED);
        assert!(!root.path().join("models/active.json").exists());
    }

    #[test]
    fn retired_models_go_and_current_ones_stay() {
        let root = tempfile::tempdir().unwrap();
        let models = root.path().join("models");
        for rel in RETIRED {
            let path = models.join(rel);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            if rel.ends_with(".onnx") {
                std::fs::write(&path, b"x").unwrap();
            } else {
                std::fs::create_dir_all(&path).unwrap();
                std::fs::write(path.join("encoder-model.int8.onnx"), b"x").unwrap();
            }
        }
        for rel in RETIRED_TOOLS {
            std::fs::create_dir_all(root.path().join(rel).join("lib")).unwrap();
            std::fs::write(root.path().join(rel).join("lib").join("x.dll"), b"x").unwrap();
        }
        let kept = models.join("asr-gguf-parakeet-v3").join("parakeet-tdt-0.6b-v3-Q8_0.gguf");
        std::fs::create_dir_all(kept.parent().unwrap()).unwrap();
        std::fs::write(&kept, b"x").unwrap();
        let current: Vec<_> = dub_core::runtime::ort_candidates(&models);
        for c in &current {
            std::fs::create_dir_all(c.parent().unwrap()).unwrap();
            std::fs::write(c, b"x").unwrap();
        }
        remove_retired(root.path(), &models);
        assert!(RETIRED.iter().all(|rel| !models.join(rel).exists()));
        assert!(RETIRED_TOOLS.iter().all(|rel| !root.path().join(rel).exists()));
        assert!(kept.is_file());
        assert!(current.iter().all(|c| c.is_file()), "ONNX Runtime 1.31.1 stays");
        remove_retired(root.path(), &models);
    }
    use super::*;
    use super::installed::status_with_system_dir;

    /// A file a neighbouring program has is taken (copied here) only when its SHA-256 is the pinned one.
    #[test]
    fn a_neighbours_file_is_taken_when_its_checksum_matches() {
        let tmp = tempfile::tempdir().unwrap();
        let shared = tmp.path().join("shared");
        let dub = tmp.path().join("dub");
        std::fs::create_dir_all(dub.join("models/same")).unwrap();
        std::fs::create_dir_all(&shared).unwrap();
        let bytes = b"model bytes of a neighbour";
        std::fs::write(dub.join("models/same/weights.bin"), bytes).unwrap();
        std::fs::write(dub.join("models/same/other.bin"), bytes).unwrap();
        let studios = serde_json::json!({ "studios": [{ "app": "dub", "version": "1", "data_dir": dub, "seen": 1 }] });
        std::fs::write(shared.join("studios.json"), studios.to_string()).unwrap();
        std::env::set_var("TIMONCOOL_SHARED_DIR", &shared);
        std::fs::create_dir_all(tmp.path().join("speech")).unwrap();
        studio_hub_client::neighbors::register("speech", "test", &tmp.path().join("speech"));
        let sha: &'static str = Box::leak(<sha2::Sha256 as sha2::Digest>::digest(bytes).iter().map(|b| format!("{b:02x}")).collect::<String>().into_boxed_str());
        let spec = FileSpec { url: "https://example.invalid/weights.bin", dest_rel: "models/same/weights.bin", size: bytes.len() as u64, sha256: sha, extract: Extract::None };
        let dest = tmp.path().join("speech/models/same/weights.bin");
        let other = tmp.path().join("speech/models/same/other.bin");
        let wrong = FileSpec { dest_rel: "models/same/other.bin", sha256: "0000", ..spec };
        assert_eq!(take_from_neighbor(&other, &wrong, &|| false), None, "a wrong checksum is refused");
        assert!(!other.exists() && !PathBuf::from(format!("{}.neighbor", other.display())).exists());
        assert_eq!(take_from_neighbor(&dest, &spec, &|| false).as_deref(), Some("dub"));
        assert_eq!(std::fs::read(&dest).unwrap(), bytes);
        std::env::remove_var("TIMONCOOL_SHARED_DIR");
    }

    fn download_proxy(address: &str, kind: dub_llm::net::ProxyKind) -> Result<ureq::Proxy, String> {
        dl_proxy(&dub_llm::net::normalize(address, kind).map_err(|e| format!("{e:#}"))?)
    }

    #[test]
    fn a_download_hands_the_proxy_its_password_as_is() {
        use dub_llm::net::ProxyKind;
        use ureq::ProxyProtocol;
        for (address, kind, protocol) in [
            ("1.2.3.4:8000:bob:p@ss", ProxyKind::Socks5, ProxyProtocol::Socks5h,
            ),
            ("1.2.3.4:8000:bob:p@ss", ProxyKind::Http, ProxyProtocol::Http,
            ),
            ("socks5://bob:p%40ss@1.2.3.4:8000", ProxyKind::Http, ProxyProtocol::Socks5,
            ),
            ("http://bob:p@ss@1.2.3.4:8000", ProxyKind::Http, ProxyProtocol::Http,
            ),
        ] {
            let proxy = download_proxy(address, kind).unwrap();
            assert_eq!((proxy.protocol(), proxy.username(), proxy.password()), (protocol, Some("bob"), Some("p@ss")), "{address}");
            assert_eq!((proxy.host(), proxy.port()), ("1.2.3.4", 8000), "{address}");
        }
        let seller = download_proxy("1.2.3.4:8000:b@b:p;=!$&'()*+,ss", ProxyKind::Socks5).unwrap();
        assert_eq!((seller.username(), seller.password()), (Some("b@b"), Some("p;=!$&'()*+,ss")));

        let colon = download_proxy(&format!("http://bob:{}@1.2.3.4:8000", dub_llm::net::encode_userinfo("p@ss:1")), ProxyKind::Http,
        ).unwrap();
        assert_eq!(format!("{}:{}", colon.username().unwrap(), colon.password().unwrap()), "bob:p@ss:1", "CONNECT sends user:password whole");

        let plain = download_proxy("proxy.example:3128", ProxyKind::Http).unwrap();
        assert_eq!((plain.username(), plain.password(), plain.port()), (None, None, 3128));
        let v6 = download_proxy("[::1]:1080", ProxyKind::Socks5).unwrap();
        assert_eq!((v6.protocol(), v6.port()), (ProxyProtocol::Socks5h, 1080));

        for (password, kind) in [("p@ss:1/x", ProxyKind::Http), ("p@ss:1/x", ProxyKind::Socks5), ("pa:ss", ProxyKind::Socks5), ("pa ss", ProxyKind::Http), ("p\u{e4}ss", ProxyKind::Http),
        ] {
            let address = format!("bob:{}@1.2.3.4:8000", dub_llm::net::encode_userinfo(password));
            let proxy = download_proxy(&address, kind).unwrap();
            assert_eq!((proxy.username(), proxy.password(), proxy.host(), proxy.port()), (Some("bob"), Some(password), "1.2.3.4", 8000), "{password}");
        }
    }

    fn temp_root(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("dub-setup-{tag}-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    /// Файл нужного размера без записи содержимого (для проверок по размеру, не по хэшу).
    fn sized(path: &Path, size: u64) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        File::create(path).unwrap().set_len(size).unwrap();
    }

    #[test]
    fn the_free_space_of_a_folder_not_yet_made_is_read_from_its_volume() {
        let root = temp_root("free");
        let free = free_bytes(&root.join("models").join("not-yet"));
        let _ = std::fs::remove_dir_all(&root);
        assert!(free.is_some_and(|b| b > 0), "{free:?}");
    }

    #[test]
    fn a_linux_older_than_glibc_2_38_runs_the_assistant_on_vulkan_instead_of_cuda() {
        use acpp_server::asset::Build;
        assert_eq!(parse_glibc("2.35"), Some((2, 35)));
        assert_eq!(parse_glibc("2.39\n"), Some((2, 39)));
        assert_eq!(parse_glibc("2.38-ubuntu"), Some((2, 38)));
        assert_eq!(parse_glibc("x"), None);
        for card in [Build::Cuda13, Build::Cuda12] {
            assert_eq!(llama_build_for(card, Some((2, 35))), Build::Vulkan);
            assert_eq!(llama_build_for(card, Some((2, 38))), card);
            assert_eq!(llama_build_for(card, None), card);
        }
        assert_eq!(llama_build_for(Build::Cpu, Some((2, 35))), Build::Cpu);
        assert_eq!(llama_build_for(Build::Vulkan, Some((2, 35))), Build::Vulkan);
    }

    #[test]
    fn a_program_marker_is_a_file_under_tools_without_an_extension() {
        assert!(is_program_marker("tools/audiocpp/audiocpp_server"));
        assert!(is_program_marker("tools/bsroformer/bs_roformer-cli"));
        assert!(!is_program_marker("tools/audiocpp/audiocpp_server.exe"));
        assert!(!is_program_marker("tools/llama/libggml.so"));
        assert!(!is_program_marker("models/higgs-engine/libcudart.so.13"));
        assert!(!is_program_marker("models/eng/engine"));
    }

    /// A Linux archive packed on Windows (no execute bit on its program) still installs a program that runs.
    #[cfg(unix)]
    #[test]
    fn a_program_unpacked_without_its_execute_bit_is_made_executable() {
        use std::os::unix::fs::PermissionsExt;
        let root = temp_root("exec-bit");
        let dir = root.join("tools/srv");
        std::fs::create_dir_all(&dir).unwrap();
        let archive = dir.join("_server.tar.gz");
        {
            let gz = flate2::write::GzEncoder::new(std::fs::File::create(&archive).unwrap(), flate2::Compression::fast());
            let mut tar = tar::Builder::new(gz);
            let mut h = tar::Header::new_gnu();
            h.set_size(4);
            h.set_mode(0o644);
            h.set_cksum();
            tar.append_data(&mut h, "srv/prog", &b"#!/x"[..]).unwrap();
            tar.into_inner().unwrap().finish().unwrap();
        }
        let written = extract_archive(&archive, "tools/srv/_server.tar.gz", Extract::Flat, &dir).unwrap();
        let prog = dir.join("prog");
        assert!(written.contains(&prog), "{written:?}");
        assert_eq!(std::fs::metadata(&prog).unwrap().permissions().mode() & 0o111, 0, "the archive's own mode");
        let c = Component {
            id: "srv",
            name: "srv".into(),
            purpose: String::new(),
            requirement: Requirement::Required,
            delivery: Delivery::Download,
            size: 0,
            files: &[],
            markers: &[Marker { rel: "tools/srv/prog", expect: 0 }],
            external_url: None,
        };
        make_programs_executable(&root, &[&c]);
        assert_eq!(std::fs::metadata(&prog).unwrap().permissions().mode() & 0o777, 0o755);
        std::fs::remove_dir_all(&root).ok();
    }

/// An engine's new version unpacked over the old one: the old version's library the new archive does not have is
    /// removed, the files the new one wrote and a file that was never the archive's stay.
    #[test]
    fn an_update_removes_the_files_only_the_earlier_version_had() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join("models/transcribe-engine");
        std::fs::create_dir_all(&dir).unwrap();
        for name in ["transcribe.dll", "ggml.dll", "ggml-base.dll", "transcribe-ggml.dll", "notes.txt"] {
            std::fs::write(dir.join(name), b"x").unwrap();
        }
        let recorded = |name: &str| RecordedFile { path: format!("models/transcribe-engine/{name}"), size: 1 };
        let before = ArchiveRecord { sha256: "old".into(), url: String::new(), files: vec![recorded("transcribe.dll"), recorded("ggml.dll"), recorded("ggml-base.dll")] };
        let written = vec![dir.join("transcribe.dll"), dir.join("transcribe-ggml.dll")];
        remove_left_behind(root.path(), Some(before), &written);
        let mut left: Vec<String> = std::fs::read_dir(&dir).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
        left.sort();
        assert_eq!(left, ["notes.txt", "transcribe-ggml.dll", "transcribe.dll"]);
        remove_left_behind(root.path(), None, &written);
    }

    /// A neighbour's file that cannot be linked (another drive) leaves the program's own file in place.
    #[test]
    fn a_link_that_fails_keeps_the_file_it_was_to_replace() {
        let root = tempfile::tempdir().unwrap();
        let dest = root.path().join("tools/yt-dlp/yt-dlp.exe");
        std::fs::create_dir_all(dest.parent().unwrap()).unwrap();
        std::fs::write(&dest, b"older build").unwrap();
        assert!(adopt_file(&root.path().join("nowhere/yt-dlp.exe"), &dest, false).is_err());
        assert_eq!(std::fs::read(&dest).unwrap(), b"older build");
        let src = root.path().join("neighbour.exe");
        std::fs::write(&src, b"pinned build").unwrap();
        adopt_file(&src, &dest, false).unwrap();
        assert_eq!(std::fs::read(&dest).unwrap(), b"pinned build");
        assert!(!with_suffix(&dest, ".import").exists());
    }

    /// Libraries of other makers that pick their kernels by the processor themselves: the CUDA and VC++ runtimes,
    /// ONNX Runtime (MLAS picks its kernels by the processor), denoland's deno (V8 and simdutf do the same).
    const VENDOR_DISPATCHED: &[&str] = &[
        "cublas64_", "cublaslt64_", "cufft64_", "cufftw64_", "cudnn", "cudart64_", "nvblas64_", "vcruntime140", "msvcp140", "vcomp140",
        "onnxruntime", "libonnxruntime", "deno",
    ];
    /// What a package brings that the studio never loads: ONNX Runtime's TensorRT provider (the studio takes its CUDA
    /// one), which imports TensorRT.
    const NEVER_LOADED: &[&str] = &["onnxruntime_providers_tensorrt.dll", "libonnxruntime_providers_tensorrt.so"];

    /// AVX-512 dub_core::compat does not yet see guarded: the aes crate's x86_vaes512 backend, which aes picks by
    /// cpufeatures in its caller, and aws-lc's ML-DSA loops (mld_*, mldsa_*), which MSVC vectorized behind
    /// `cmp [__isa_available], 6` and a jump a few instructions further than compat looks.
    fn dispatched_here(p: &dub_core::compat::Problem) -> bool {
        match p {
            dub_core::compat::Problem::Avx512 { place, .. } => {
                place.contains("3aes8backends11x86_vaes512") || place.starts_with("mld_") || place.starts_with("mldsa_")
            }
            _ => false,
        }
    }

    /// Every binary of a program folder (SPEECH_COMPAT_ROOT: a dev root or an installed or unpacked release, read only)
    /// against the release checks of dub_core::compat: AVX-512 outside CPUID dispatchers, the Ubuntu 22.04 limits and
    /// RUNPATH of Linux libraries, imports Windows cannot resolve (the folders the studio puts on PATH count), and the
    /// execute bit of the components' programs. SPEECH_COMPAT_MAPS: link maps of stripped binaries, `name=path` joined by
    /// `;` (`Speech-Studio.exe=D:/…/speech-studio-desktop.map`).
    #[test]
    #[ignore]
    fn a_program_folder_passes_the_release_checks() {
        let Ok(root) = std::env::var("SPEECH_COMPAT_ROOT") else { return };
        let root = PathBuf::from(root);
        let mut maps = std::collections::BTreeMap::new();
        for pair in std::env::var("SPEECH_COMPAT_MAPS").unwrap_or_default().split(';').filter(|p| !p.is_empty()) {
            let (name, path) = pair.split_once('=').expect("name=path");
            let text = std::fs::read_to_string(path).unwrap_or_else(|e| panic!("{path}: {e}"));
            maps.insert(name.to_string(), dub_core::compat::Functions::from_link_map(&text));
        }
        // the VC++ runtime the studio takes from the system folder when it is there instead of downloading it
        let system = system_dir();
        let from_system: Vec<String> = manifest()
            .into_iter()
            .filter(|c| FOUND_IN_SYSTEM_DIR.contains(&c.id))
            .flat_map(|c| c.markers)
            .filter(|m| !root.join(m.rel).is_file())
            .filter_map(|m| Path::new(m.rel).file_name().map(|n| n.to_string_lossy().into_owned()))
            .filter(|name| system.as_ref().is_some_and(|dir| dir.join(name).is_file()))
            .collect();
        let provided: Vec<&str> = from_system.iter().map(String::as_str).collect();
        let how = dub_core::compat::Tree {
            path_folders: &["tools/ffmpeg", "tools/llama", "models/cuda12-runtime", "models/higgs-engine"],
            provided: &provided,
            maps,
            vendor_dispatched: VENDOR_DISPATCHED,
            unused: NEVER_LOADED,
            own_ggml: &["models/transcribe-engine", "models/transcribe-engine-cuda12", "models/transcribe-engine-vulkan", "models/transcribe-engine-cpu"],
        };
        let found = dub_core::compat::check_tree(&root, &how).unwrap();
        let mut lines: Vec<String> = Vec::new();
        for (path, problems) in &found {
            let rel = path.strip_prefix(&root).unwrap_or(path);
            // what WebView2 downloads into the person's data (its Widevine module) is not the program's
            if rel.starts_with("webview-data") {
                continue;
            }
            let rel = rel.display().to_string();
            lines.extend(problems.iter().filter(|p| !dispatched_here(p)).map(|p| format!("{rel}: {p}")));
        }
        for c in manifest() {
            for m in c.markers.iter().filter(|m| is_program_marker(m.rel)) {
                let path = root.join(m.rel);
                if path.is_file() && !dub_core::compat::executable(&path).unwrap() {
                    lines.push(format!("{}: {}", m.rel, dub_core::compat::Problem::NotExecutable));
                }
            }
        }
        for line in &lines {
            println!("[ERROR] {line}");
        }
        assert!(lines.is_empty(), "{} problems in {}", lines.len(), root.display());
        println!("[OK] {}", root.display());
    }

    #[test]
    fn manifest_ids_unique_and_nonempty() {
        let m = manifest();
        assert!(!m.is_empty());
        let mut ids: Vec<&str> = m.iter().map(|c| c.id).collect();
        ids.sort_unstable();
        let n = ids.len();
        ids.dedup();
        assert_eq!(ids.len(), n, "id компонентов должны быть уникальны");
    }

    #[test]
    fn download_components_have_files_and_markers() {
        for c in manifest() {
            match c.delivery {
                Delivery::Download => {
                    assert!(!c.files.is_empty(), "{}: Download без files", c.id);
                    assert!(!c.markers.is_empty(), "{}: Download без markers", c.id);
                    for f in c.files {
                        assert!(f.url.starts_with("https://"), "{}: не https URL", c.id);
                    }
                }
                Delivery::Bundled => {
                    assert!(c.files.is_empty(), "{}: Bundled не качается", c.id);
                    assert!(!c.markers.is_empty(), "{}: Bundled без markers", c.id);
                }
                Delivery::External => {
                    assert!(c.external_url.is_some(), "{}: External без url", c.id);
                }
            }
        }
    }

    fn comp(id: &str) -> Component {
        manifest().into_iter().find(|c| c.id == id).unwrap_or_else(|| panic!("нет компонента {id}"))
    }

    #[test]
    fn diarization_component_is_nemotron_at_dub_asr_path() {
        let c = comp("sortformer");
        let want = format!("models/{}/{}", dub_asr::DIAR_MODEL_DIR, dub_asr::DIAR_MODEL_FILE);
        assert_eq!(c.markers.len(), 1);
        assert_eq!(c.markers[0].rel, want);
        assert!(c.files.iter().any(|f| f.dest_rel == want));
        assert!(c.files.iter().any(|f| f.dest_rel == format!("models/{}/LICENSE", dub_asr::DIAR_MODEL_DIR)));
        for x in manifest() {
            assert!(x.markers.iter().all(|m| !m.rel.contains("4spk-v2")), "{}: маркер на Sortformer v2", x.id);
        }
    }

    #[test]
    fn new_model_components_pinned_and_sized() {
        for id in ["sortformer", "parakeet-ultra"] {
            let c = comp(id);
            let sum: u64 = c.files.iter().map(|f| f.size).sum();
            assert_eq!(c.size, sum, "{id}: size != сумме файлов");
            for f in c.files {
                assert!(f.size > 0, "{id}: {} без размера", f.dest_rel);
                assert!(!f.url.contains("/resolve/main/"), "{id}: {} не закреплён ревизией", f.url);
            }
            for m in c.markers {
                let f = c.files.iter().find(|f| f.dest_rel == m.rel).expect("маркер без файла");
                assert_eq!(f.size, m.expect, "{id}: {} маркер != размеру файла", m.rel);
            }
        }
    }

    /// Всё, что качает «Первый запуск», закреплено: HF — коммитом в URL, остальное — версией в пути; у каждого
    /// файла точный размер и SHA-256. Движущаяся цель (resolve/main, releases/latest) ломает установку у
    /// пользователей, как только апстрим перезальёт файл.
    #[test]
    fn every_downloaded_file_is_pinned() {
        let mut problems = Vec::new();
        for c in manifest() {
            for f in c.files {
                if f.size == 0 {
                    problems.push(format!("{}: {} без размера", c.id, f.dest_rel));
                }
                if f.sha256.len() != 64 || !f.sha256.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)) {
                    problems.push(format!("{}: {} — sha256 не 64 hex в нижнем регистре", c.id, f.dest_rel));
                }
                if let Some(rest) = f.url.strip_prefix("https://huggingface.co/") {
                    let rev = rest.split('/').nth(3).unwrap_or("");
                    let pinned = rest.split('/').nth(2) == Some("resolve")
                        && rev.len() == 40
                        && rev.bytes().all(|b| b.is_ascii_hexdigit());
                    if !pinned {
                        problems.push(format!("{}: {} не закреплён коммитом", c.id, f.url));
                    }
                }
                if f.url.contains("/latest/") || f.url.contains("/resolve/main/") {
                    problems.push(format!("{}: {} — движущаяся цель", c.id, f.url));
                }
            }
        }
        assert!(problems.is_empty(), "не закреплено: {problems:#?}");
    }

    #[test]
    fn component_size_is_the_sum_of_its_files() {
        for c in manifest().iter().filter(|c| c.delivery == Delivery::Download) {
            let sum: u64 = c.files.iter().map(|f| f.size).sum();
            assert_eq!(c.size, sum, "{}: size компонента не равен сумме files", c.id);
        }
    }

    /// Маркер прямого файла и сам файл говорят об одном размере — иначе компонент не станет установленным никогда.
    #[test]
    fn markers_agree_with_files() {
        for c in manifest() {
            for m in c.markers {
                if let Some(f) = c.files.iter().find(|f| f.extract == Extract::None && f.dest_rel == m.rel) {
                    assert!(m.expect == 0 || m.expect == f.size, "{}: маркер {} {} != файл {}", c.id, m.rel, m.expect, f.size);
                }
            }
        }
    }

    /// Имена архивов в каталоге закачек не пересекаются (два _engine.zip разных движков); общий файл двух
    /// компонентов — один и тот же закреплённый файл.
    #[test]
    fn download_parts_do_not_collide() {
        let root = Path::new("R");
        let mut seen: std::collections::HashMap<PathBuf, &FileSpec> = std::collections::HashMap::new();
        for c in manifest() {
            for f in c.files {
                if let Some(other) = seen.insert(part_path(root, f), f) {
                    assert!(
                        (other.url, other.dest_rel, other.size, other.sha256) == (f.url, f.dest_rel, f.size, f.sha256),
                        "{}: .part совпадает с другим файлом",
                        f.dest_rel
                    );
                }
            }
        }
    }

    /// Архив установлен, только если его запись называет закреплённый sha256 и файлы на месте: у обновившихся
    /// пользователей CUDA-DLL прошлой версии (того же имени и даже размера) дают «недостающий компонент».
    #[test]
    #[cfg(not(target_os = "macos"))]
    fn an_archive_counts_only_with_the_pinned_version_recorded() {
        let root = temp_root("record");
        let all = manifest();
        let cuda = all.iter().find(|c| c.id == "cuda-runtime").unwrap();
        let wheel = &cuda.files[0];
        let library = root.join(cuda.markers[0].rel);
        sized(&library, 551_024);
        assert!(!archive_installed(&root, wheel), "Библиотека без записи — старая установка");

        write_record(&root, wheel, std::slice::from_ref(&library)).unwrap();
        assert!(archive_installed(&root, wheel));

        let mut rec = read_record(&root, wheel).unwrap();
        rec.sha256 = "0".repeat(64);
        std::fs::write(record_path(&root, wheel), serde_json::to_vec(&rec).unwrap()).unwrap();
        assert!(!archive_installed(&root, wheel), "запись о другой версии архива");

        write_record(&root, wheel, std::slice::from_ref(&library)).unwrap();
        sized(&library, 1);
        assert!(!archive_installed(&root, wheel), "файл из записи изменился");
        std::fs::remove_dir_all(&root).ok();
    }

    /// Движок одним файлом засчитывается по sha256, а не по размеру.
    #[test]
    fn a_program_counts_only_as_the_pinned_build() {
        const ENGINE: FileSpec = FileSpec { url: "https://example.invalid/e.dll", dest_rel: "models/eng/e.dll", size: 3, sha256: "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad", extract: Extract::None };
        assert!(is_program(&ENGINE));
        let root = temp_root("program");
        let dll = root.join(ENGINE.dest_rel);
        std::fs::create_dir_all(dll.parent().unwrap()).unwrap();

        std::fs::write(&dll, b"abd").unwrap();
        assert!(!file_installed(&root, &ENGINE), "другая сборка того же размера");
        assert_eq!(read_record(&root, &ENGINE).unwrap().sha256, "a52d159f262b2c6ddb724a61840befc36eb30c88877a4030b65cbe86298449c9");
        assert!(!file_installed(&root, &ENGINE), "запись о другой сборке, без повторного хэша");

        std::fs::write(&dll, b"abc").unwrap();
        std::fs::remove_file(record_path(&root, &ENGINE)).unwrap();
        assert!(file_installed(&root, &ENGINE), "файл без записи хэшируется один раз");
        assert_eq!(read_record(&root, &ENGINE).unwrap().sha256, ENGINE.sha256);

        std::fs::write(&dll, b"ab").unwrap();
        assert!(!file_installed(&root, &ENGINE), "не тот размер");
        std::fs::remove_dir_all(&root).ok();
    }

    #[cfg(windows)]
    #[test]
    fn the_vc_runtime_counts_where_the_loader_finds_it() {
        let root = temp_root("vcrt");
        let system = temp_root("vcrt-system");
        let vc = manifest().into_iter().find(|c| c.id == "vcruntime").unwrap();
        let name = |m: &Marker| Path::new(m.rel).file_name().unwrap().to_owned();

        let st = status_with_system_dir(&root, &vc, Some(&system));
        assert!(!st.installed);
        assert_eq!(st.missing.len(), vc.markers.len());

        let (engine, rest) = vc.markers.split_at(2);
        for m in engine {
            sized(&root.join(m.rel), 10);
        }
        for m in rest {
            sized(&system.join(name(m)), 10);
        }
        let st = status_with_system_dir(&root, &vc, Some(&system));
        assert!(st.installed, "{:?}", st.missing);
        assert_eq!(st.detail.as_deref(), Some("system"));
        assert!(!status_with_system_dir(&root, &vc, None).installed, "без системного каталога — только комплект");

        std::fs::remove_file(system.join(name(&rest[0]))).unwrap();
        let st = status_with_system_dir(&root, &vc, Some(&system));
        assert!(!st.installed);
        assert_eq!(st.missing, vec![rest[0].rel.to_string()]);

        for m in rest {
            sized(&root.join(m.rel), 10);
        }
        let st = status_with_system_dir(&root, &vc, Some(&system));
        assert!(st.installed);
        assert_eq!(st.detail, None, "весь комплект рядом с движком");
        std::fs::remove_dir_all(&root).ok();
        std::fs::remove_dir_all(&system).ok();
    }

    #[cfg(windows)]
    #[test]
    fn the_bundled_vc_set_includes_atomic_wait() {
        const ATOMIC_WAIT: &str = "models/higgs-engine/MSVCP140_ATOMIC_WAIT.dll";
        let mut runtimes = manifest().into_iter().filter(|c| c.id == "vcruntime");
        let vc = runtimes.next().unwrap();
        assert!(runtimes.next().is_none());
        assert_eq!(vc.requirement, Requirement::Required);
        assert_eq!(vc.delivery, Delivery::Bundled);
        assert_eq!(vc.size, 1_555_528);
        assert!(vc.files.is_empty());
        assert!(vc.external_url.is_none());

        assert_eq!(vc.markers.len(), 7);
        assert!(vc.markers.iter().any(|m| m.rel == "models/higgs-engine/CONCRT140.dll"));
        let mut seen = std::collections::HashSet::new();
        for marker in vc.markers {
            assert_eq!(Path::new(marker.rel).parent(), Some(Path::new("models/higgs-engine")));
            assert_eq!(marker.expect, 0);
            assert!(seen.insert(marker.rel.to_ascii_lowercase()), "{}", marker.rel);
        }

        let root = temp_root("vcrt-atomic-wait");
        for marker in vc.markers {
            if marker.rel != ATOMIC_WAIT {
                sized(&root.join(marker.rel), 10);
            }
        }
        let incomplete = status_with_system_dir(&root, &vc, None);
        sized(&root.join(ATOMIC_WAIT), 10);
        let complete = status_with_system_dir(&root, &vc, None);
        std::fs::remove_dir_all(&root).unwrap();

        assert!(!incomplete.installed);
        assert_eq!(incomplete.missing, [ATOMIC_WAIT]);
        assert!(complete.installed, "{:?}", complete.missing);
        assert!(complete.missing.is_empty());
    }

    #[test]
    #[cfg(windows)]
    fn the_system_dir_is_the_one_windows_loads_from() {
        let dir = system_dir().expect("GetSystemDirectoryW");
        assert!(dir.join("kernel32.dll").is_file(), "{}", dir.display());
        assert!(FOUND_IN_SYSTEM_DIR.iter().all(|id| manifest().iter().any(|c| c.id == *id && c.delivery == Delivery::Bundled)));
    }

    /// Комплект релиза: каждый файл Bundled-компонента лежит в staging установщика (или в распакованном
    /// портативе) по тому же пути, что после установки. Шаг сборки — desktop/src-tauri/STAGING.md.
    #[test]
    #[ignore]
    fn the_release_staging_carries_every_bundled_file() {
        let stage = PathBuf::from(std::env::var("SPEECH_RELEASE_STAGING").expect("SPEECH_RELEASE_STAGING = каталог staging или портатива"),
        );
        let absent: Vec<String> = manifest()
            .iter()
            .filter(|c| c.delivery == Delivery::Bundled)
            .flat_map(|c| c.markers.iter().map(move |m| (c.id, m)))
            .filter(|(_, m)| !marker_ok(&stage, m))
            .map(|(id, m)| format!("{id}: {}", m.rel))
            .collect();
        assert!(absent.is_empty(), "нет в {}: {absent:#?}", stage.display());
    }

    #[test]
    fn resumed_bytes_come_from_the_chunk_manifest() {
        let root = temp_root("resume");
        let part = root.join("x.part");
        let total = CHUNK * 2 + 10;
        sized(&part, total);
        assert_eq!(resumed_bytes(&part, total), 0, "без манифеста ничего не готово");
        let offs: Vec<u8> = [0u64, CHUNK * 2, CHUNK * 2].iter().flat_map(|o| o.to_le_bytes()).collect();
        std::fs::write(done_manifest_path(&part), offs).unwrap();
        assert_eq!(resumed_bytes(&part, total), CHUNK + 10, "повтор офсета не считается дважды, хвост — по размеру");
        std::fs::remove_dir_all(&root).ok();
    }

    include!("import_tests.rs");

    /// Заголовок в том виде, в каком его шлёт Hugging Face.
    #[test]
    fn the_rate_limit_header_is_read_the_way_the_hub_writes_it() {
        assert_eq!(parse_rate_limit("\"resolvers\";r=2819;t=216"), Some((2819, 216)));
        assert_eq!(parse_rate_limit("\"api\";r=0"), Some((0, 300)));
        assert_eq!(parse_rate_limit("garbage"), None);
    }

    #[test]
    fn a_busy_server_is_waited_for_as_long_as_it_asks() {
        let mut h = ureq::http::HeaderMap::new();
        assert_eq!(asked_to_wait(&h), 30, "без заголовков — полминуты");
        h.insert("ratelimit", "\"resolvers\";r=0;t=143".parse().unwrap());
        assert_eq!(asked_to_wait(&h), 143);
        h.insert("retry-after", "7".parse().unwrap());
        assert_eq!(asked_to_wait(&h), 7, "Retry-After важнее окна");
        h.insert("retry-after", "100000".parse().unwrap());
        assert_eq!(asked_to_wait(&h), 310, "не дольше пяти минут за раз");
    }

    #[test]
    fn sha256_is_streamed_and_can_be_stopped() {
        let root = temp_root("sha");
        let p = root.join("f.bin");
        std::fs::write(&p, b"abc").unwrap();
        assert_eq!(
            sha256_file(&p, &|| false).unwrap().unwrap(),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        std::fs::remove_dir_all(&root).ok();
    }

    /// tar.gz как у redist NVIDIA: ссылки раньше своих целей и цепочкой, заглушки stubs/ с теми же именами,
    /// заголовки рядом. Libs кладёт плоско одни библиотеки, и каждая ссылка читается как настоящий файл.
    #[test]
    fn a_tar_archive_unpacks_its_libraries_and_links() {
        let tmp = tempfile::tempdir().unwrap();
        let lib = if cfg!(windows) { ("foo.dll", "foo64.dll") } else { ("libfoo.so.1.2.3", "libfoo.so.1") };
        let archive = tmp.path().join("pkg.tar.gz");
        {
            let gz = flate2::write::GzEncoder::new(File::create(&archive).unwrap(), flate2::Compression::fast());
            let mut tar = tar::Builder::new(gz);
            let link = |tar: &mut tar::Builder<_>, name: &str, target: &str| {
                let mut h = tar::Header::new_gnu();
                h.set_entry_type(tar::EntryType::Symlink);
                h.set_size(0);
                h.set_mode(0o777);
                tar.append_link(&mut h, name, target).unwrap();
            };
            let file = |tar: &mut tar::Builder<_>, name: &str, body: &[u8]| {
                let mut h = tar::Header::new_gnu();
                h.set_size(body.len() as u64);
                h.set_mode(0o755);
                tar.append_data(&mut h, name, body).unwrap();
            };
            link(&mut tar, &format!("pkg/lib/{}-alias", lib.1), lib.1);
            link(&mut tar, &format!("pkg/lib/{}", lib.1), &format!("./{}", lib.0));
            file(&mut tar, &format!("pkg/lib/stubs/{}", lib.1), b"stub");
            file(&mut tar, &format!("pkg/lib/{}", lib.0), b"real library");
            file(&mut tar, "pkg/include/foo.h", b"header");
            tar.into_inner().unwrap().finish().unwrap();
        }
        assert_eq!(archive_format("x/_engine.tar.xz"), ArchiveFormat::TarXz);
        assert_eq!(archive_format("models/runtime/_ort.tgz"), ArchiveFormat::TarGz);
        assert_eq!(archive_format("tools/whisper/_whisper.zip"), ArchiveFormat::Zip);
        let out = tmp.path().join("out");
        let written = extract_archive(&archive, "pkg.tar.gz", Extract::Libs, &out).unwrap();
        assert_eq!(std::fs::read(out.join(lib.0)).unwrap(), b"real library");
        assert_eq!(std::fs::read(out.join(lib.1)).unwrap(), b"real library", "the link, not the stub");
        assert!(!out.join("foo.h").exists() && !out.join("include").exists());
        assert!(written.iter().all(|p| p.parent() == Some(out.as_path())), "{written:?}");
        let tree = tmp.path().join("tree");
        extract_archive(&archive, "pkg.tar.gz", Extract::Tree, &tree).unwrap();
        assert_eq!(std::fs::read(tree.join("pkg/include/foo.h")).unwrap(), b"header");
    }

    /// A library that comes by its full version gets the name the loader asks for, on Linux and on macOS alike.
    #[test]
    fn a_library_by_its_full_version_gets_the_name_the_loader_asks_for() {
        assert_eq!(soname_of("libggml-base.so.0.15.1").as_deref(), Some("libggml-base.so.0"));
        assert_eq!(soname_of("libggml-base.0.15.1.dylib").as_deref(), Some("libggml-base.0.dylib"));
        assert_eq!(soname_of("libllama-common.0.7.0.dylib").as_deref(), Some("libllama-common.0.dylib"));
        for name in ["libggml.0.dylib", "libqwen.dylib", "libggml.so.0", "libfoo.so", "bs_roformer-cli", "libonnxruntime.dylib"] {
            assert_eq!(soname_of(name), None, "{name}");
        }
    }
}
