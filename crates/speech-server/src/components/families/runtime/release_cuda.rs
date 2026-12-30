use super::*;

fn libraries(role: &str, path: &str, names: &[&str]) -> FileRule {
    FileRule {
        role: role.into(),
        root: Root::Models,
        path: path.into(),
        extract: Extract::Libs,
        members: names.iter().map(|&name| (name.into(), name.to_ascii_lowercase())).collect(),
    }
}

pub(super) fn register(registry: &mut Registry) {
    if registry.host.arch != "x86_64" {
        return;
    }
    let windows = match registry.host.os.as_str() {
        "windows" => true,
        "linux" => false,
        _ => return,
    };
    let (build, folder, variant) = match registry.host.backend.as_str() {
        "cuda12" => (Build::Cuda12, "cuda12-runtime", "bundle-cuda12"),
        "cuda13" => (Build::Cuda13, "higgs-engine", "bundle-cuda13"),
        _ => return,
    };
    let cuda13 = build == Build::Cuda13;
    let (runtime, blas, fft) = match (windows, cuda13) {
        (true, false) => ("cudart64_12.dll", ["cublas64_12.dll", "cublasLt64_12.dll", "nvblas64_12.dll"],
            ["cufft64_11.dll", "cufftw64_11.dll"]),
        (true, true) => ("cudart64_13.dll", ["cublas64_13.dll", "cublasLt64_13.dll", "nvblas64_13.dll"],
            ["cufft64_12.dll", "cufftw64_12.dll"]),
        (false, false) => ("libcudart.so.12", ["libcublas.so.12", "libcublasLt.so.12", "libnvblas.so.12"],
            ["libcufft.so.11", "libcufftw.so.11"]),
        (false, true) => ("libcudart.so.13", ["libcublas.so.13", "libcublasLt.so.13", "libnvblas.so.13"],
            ["libcufft.so.12", "libcufftw.so.12"]),
    };
    let fft_archive = if windows && cuda13 { "_cufft.zip" } else { "_cufft.whl" };
    let mut files = vec![
        libraries("cudart", &format!("{folder}/_cudart.whl"), &[runtime]),
        libraries("cublas", &format!("{folder}/_cublas.whl"), &blas),
        libraries("cufft", &format!("{folder}/{fft_archive}"), &fft),
    ];
    if cuda13 && registry.host.os == "linux" {
        files.push(libraries("curand", "higgs-engine/_curand.whl", &["libcurand.so.10"]));
    }
    registry.owners.push(speech_setup::build::runtime_component(build));
    registry.host.adapters.push(Adapter {
        kind: Kind::Runtime,
        family: "runtime".into(),
        protocol: "cuda".into(),
        abi: registry.host.backend.clone(),
        variant: variant.into(),
        training: None,
        files,
    });
    if cuda13 {
        let names = if windows {
            ["cudnn64_9.dll", "cudnn_adv64_9.dll", "cudnn_cnn64_9.dll",
             "cudnn_engines_precompiled64_9.dll", "cudnn_engines_runtime_compiled64_9.dll",
             "cudnn_engines_tensor_ir64_9.dll", "cudnn_ext64_9.dll", "cudnn_graph64_9.dll",
             "cudnn_heuristic64_9.dll", "cudnn_ops64_9.dll"]
        } else {
            ["libcudnn.so.9", "libcudnn_adv.so.9", "libcudnn_cnn.so.9",
             "libcudnn_engines_precompiled.so.9", "libcudnn_engines_runtime_compiled.so.9",
             "libcudnn_engines_tensor_ir.so.9", "libcudnn_ext.so.9", "libcudnn_graph.so.9",
             "libcudnn_heuristic.so.9", "libcudnn_ops.so.9"]
        };
        registry.register(Some("cudnn"), Kind::Runtime, "runtime", "cudnn", "cu13-v9", variant,
            libraries("cudnn", "higgs-engine/_cudnn.whl", &names));
    }
}
