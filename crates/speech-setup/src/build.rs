//! The build of the audio.cpp server this computer runs, and the components that download a build.

use acpp_server::asset::Build;
use speech_sys::hw::{cuda_build, CudaBuild};

pub fn build_for_card(compute: (u32, u32), cuda_driver: u32) -> Option<Build> {
    cuda_build(compute, cuda_driver).map(audio_build)
}

fn audio_build(build: CudaBuild) -> Build {
    match build {
        CudaBuild::Cuda13 => Build::Cuda13,
        CudaBuild::Cuda12 => Build::Cuda12,
    }
}

/// The build of the server a backend choice runs: `cpu`; `vulkan`; `gpu` (the card's CUDA build: 13, else 12.9); or
/// «auto»: the card's CUDA build, else Vulkan on a card of another make, else the processor. An NVIDIA card runs Vulkan
/// only when it is chosen. An error when the card is chosen and it runs neither CUDA build.
pub fn build_for(choice: &str) -> Result<Build, String> {
    // a Mac with Apple silicon has one program, Metal and the processor in it, for every choice
    if let Some(mac) = Build::for_this_mac() {
        return Ok(mac);
    }
    choose_with_probe(choice, || speech_sys::hw::gpu_report().cuda_build.map(audio_build), || {
        speech_sys::hw::display_adapter().is_some_and(|name| !name.to_ascii_lowercase().contains("nvidia"))
    })
}

pub fn choose(choice: &str, cuda: Option<Build>, other_make: impl FnOnce() -> bool) -> Result<Build, String> {
    choose_with_probe(choice, || cuda, other_make)
}

fn choose_with_probe(choice: &str, cuda: impl FnOnce() -> Option<Build>, other_make: impl FnOnce() -> bool) -> Result<Build, String> {
    match choice {
        "cpu" => Ok(Build::Cpu),
        "vulkan" => Ok(Build::Vulkan),
        "gpu" | "cuda" => cuda().ok_or_else(|| t!("acpp-no-cuda-build")),
        _ => Ok(cuda().unwrap_or_else(|| {
            if other_make() { Build::Vulkan } else { Build::Cpu }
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
    component_for(build, self::build())
}

pub fn component_for(build: Build, automatic: Build) -> &'static str {
    if build == automatic {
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

#[cfg(test)]
mod device_tests {
    use super::*;

    #[test]
    fn explicit_vulkan_and_cpu_do_not_probe_cuda_or_require_its_runtime() {
        for (choice, expected) in [("vulkan", Build::Vulkan), ("cpu", Build::Cpu)] {
            let selected = choose_with_probe(choice, || panic!("unexpected CUDA probe"),
                || panic!("explicit choice must not run auto detection")).unwrap();
            assert!(selected == expected);
            assert!(runtime_component(selected).is_none());
        }
        assert!(choose("auto", None, || true).unwrap() == Build::Vulkan);
        assert!(choose("gpu", None, || true).is_err());
    }

    #[test]
    fn compute_and_driver_select_the_runtime_per_card() {
        assert!(build_for_card((6, 1), 13000) == Some(Build::Cuda12));
        assert!(build_for_card((8, 6), 13000) == Some(Build::Cuda13));
        assert!(build_for_card((8, 6), 12080) == Some(Build::Cuda12));
        assert!(build_for_card((8, 6), 11080).is_none());
        assert!(build_for_card((5, 0), 13000).is_none());
    }
}
