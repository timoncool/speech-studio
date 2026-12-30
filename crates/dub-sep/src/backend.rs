use super::{is_cpu_build, SepError, Separation};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Backend {
    Cpu,
    Cuda,
    Vulkan,
    Metal,
}

pub(super) fn invalid() -> SepError {
    SepError::EngineFailed { code: Some(0), tail: "invalid_backend_contract".into() }
}

pub(super) fn observe(engine: &Separation<'_>, stdout: &str, stderr: &str) -> Result<Backend, SepError> {
    let marker = "Using backend:";
    if stdout.matches(marker).count() != 1 || stderr.contains(marker) {
        return Err(invalid());
    }
    let backend = match stdout.lines().find_map(|line| line.strip_prefix("Using backend: ")) {
        Some("CPU") => Backend::Cpu,
        Some("CUDA0") => Backend::Cuda,
        Some("Vulkan0") => Backend::Vulkan,
        Some("Metal") => Backend::Metal,
        _ => return Err(invalid()),
    };
    if is_cpu_build(engine.cli) {
        if backend == Backend::Cpu || (backend == Backend::Metal && cfg!(all(target_os = "macos", target_arch = "aarch64"))) {
            return Ok(backend);
        }
    } else if backend == Backend::Cpu {
        let why: Vec<_> = stdout.lines().chain(stderr.lines()).map(str::trim)
            .filter(|line| line.starts_with("ggml_cuda_init") || line.starts_with("ggml_vulkan"))
            .filter(|line| !line.contains("GPU-"))
            .collect();
        return Err(SepError::FellBackToCpu(if why.is_empty() {
            "Using backend: CPU".into()
        } else {
            why.join(" | ")
        }));
    } else {
        let vulkan = engine.cli.parent().is_some_and(|dir| dir.ends_with("bsroformer-vulkan"));
        if backend == (if vulkan { Backend::Vulkan } else { Backend::Cuda }) {
            return Ok(backend);
        }
    }
    Err(invalid())
}
