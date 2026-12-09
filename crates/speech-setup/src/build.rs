//! The build of the audio.cpp server this computer runs, and the components that download a build.

use acpp_server::asset::Build;
use speech_sys::hw::CudaBuild;

/// The build of the server a backend choice runs: `cpu`; `vulkan`; `gpu` (the card's CUDA build: 13, else 12.9); or
/// «auto»: the card's CUDA build, else Vulkan on a card of another make, else the processor. An NVIDIA card runs Vulkan
/// only when it is chosen. An error when the card is chosen and it runs neither CUDA build.
pub fn build_for(choice: &str) -> Result<Build, String> {
    // a Mac with Apple silicon has one program, Metal and the processor in it, for every choice
    if let Some(mac) = Build::for_this_mac() {
        return Ok(mac);
    }
    let report = speech_sys::hw::gpu_report();
    let cuda = report.cuda_build.map(|b| match b {
        CudaBuild::Cuda13 => Build::Cuda13,
        CudaBuild::Cuda12 => Build::Cuda12,
    });
    match choice {
        "cpu" => Ok(Build::Cpu),
        "vulkan" => Ok(Build::Vulkan),
        "gpu" | "cuda" => cuda.ok_or_else(|| t!("acpp-no-cuda-build")),
        _ => Ok(cuda.unwrap_or_else(|| {
            let other_make = speech_sys::hw::display_adapter().is_some_and(|name| !name.to_ascii_lowercase().contains("nvidia"));
            if other_make { Build::Vulkan } else { Build::Cpu }
        })),
    }
}

/// The build «auto» runs on this computer.
pub fn build() -> Build {
    build_for("auto").expect("auto always names a build")
}

/// The component that downloads a build: `higgs-engine` is the build «auto» runs here, the others are fetched when a
/// stage is set to them.
pub fn component(build: Build) -> &'static str {
    if build == self::build() {
        return "higgs-engine";
    }
    match build {
        Build::Cuda13 => "audiocpp-cuda13",
        Build::Cuda12 => "audiocpp-cuda12",
        Build::Vulkan => "audiocpp-vulkan",
        Build::Cpu => "audiocpp-cpu",
        Build::Metal => "audiocpp-metal",
    }
}

/// The CUDA runtime component a build needs, if any.
pub fn runtime_component(build: Build) -> Option<&'static str> {
    match build {
        Build::Cuda13 => Some("cuda-runtime"),
        Build::Cuda12 => Some("cuda12-runtime"),
        Build::Vulkan | Build::Cpu | Build::Metal => None,
    }
}
