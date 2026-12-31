use crate::app::component_sessions::JobSnapshot;
use anyhow::{ensure, Context, Result};
use speech_sys::hw::CudaBuild;
use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

pub(super) static DIRECTORIES: OnceLock<Vec<PathBuf>> = OnceLock::new();

#[cfg(windows)]
pub(super) const CUDA13: &[&str] = &[
    "cudart64_13.dll", "cublas64_13.dll", "cublasLt64_13.dll", "nvblas64_13.dll",
    "cufft64_12.dll", "cufftw64_12.dll",
];
#[cfg(not(windows))]
pub(super) const CUDA13: &[&str] = &[
    "libcudart.so.13", "libcublas.so.13", "libcublasLt.so.13", "libnvblas.so.13",
    "libcufft.so.12", "libcufftw.so.12",
    #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
    "libcurand.so.10",
];
#[cfg(windows)]
pub(super) const CUDA12: &[&str] = &[
    "cudart64_12.dll", "cublas64_12.dll", "cublasLt64_12.dll", "nvblas64_12.dll",
    "cufft64_11.dll", "cufftw64_11.dll",
];
#[cfg(not(windows))]
pub(super) const CUDA12: &[&str] = &[
    "libcudart.so.12", "libcublas.so.12", "libcublasLt.so.12", "libnvblas.so.12",
    "libcufft.so.11", "libcufftw.so.11",
];
#[cfg(windows)]
pub(super) const CUDNN: &[&str] = &[
    "cudnn64_9.dll", "cudnn_adv64_9.dll", "cudnn_cnn64_9.dll", "cudnn_engines_precompiled64_9.dll",
    "cudnn_engines_runtime_compiled64_9.dll", "cudnn_engines_tensor_ir64_9.dll", "cudnn_ext64_9.dll",
    "cudnn_graph64_9.dll", "cudnn_heuristic64_9.dll", "cudnn_ops64_9.dll",
];
#[cfg(not(windows))]
pub(super) const CUDNN: &[&str] = &[
    "libcudnn.so.9", "libcudnn_adv.so.9", "libcudnn_cnn.so.9", "libcudnn_engines_precompiled.so.9",
    "libcudnn_engines_runtime_compiled.so.9", "libcudnn_engines_tensor_ir.so.9", "libcudnn_ext.so.9",
    "libcudnn_graph.so.9", "libcudnn_heuristic.so.9", "libcudnn_ops.so.9",
];

#[derive(Default, Debug)]
pub(super) struct Startup {
    pub ort: Option<PathBuf>,
    pub dirs: Vec<PathBuf>,
    pub units: Vec<&'static str>,
}

fn retired(root: &Path, path: &Path) -> bool {
    if path.to_str().is_none() { return false; }
    dub_core::runtime::ort_candidates(Path::new("models")).iter().any(|candidate| {
        let old = root.join(candidate.to_str().expect("static ORT path").replace("1.31.1", "1.28.2"));
        #[cfg(windows)]
        if let (Some(actual), Some(expected)) = (path.to_str(), old.to_str()) {
            return Path::new(&actual.to_lowercase()) == Path::new(&expected.to_lowercase());
        }
        path == old
    })
}

pub(super) fn resolve(
    root: &Path,
    inherited: Option<&Path>,
    explicit: Option<&Path>,
    build: Option<CudaBuild>,
    cuda13_ok: bool,
    mut lookup: impl FnMut(&str, &str) -> Result<Option<PathBuf>>,
) -> Result<Startup> {
    let mut plan = Startup::default();
    let cuda = cfg!(all(target_arch = "x86_64", any(windows, target_os = "linux")));
    let gpu = cuda && cuda13_ok && build == Some(CudaBuild::Cuda13);
    let mut selected_gpu = false;
    let external = inherited.is_some_and(|path| !retired(root, path));
    if !external {
        plan.ort = explicit.map(Path::to_owned);
    }
    if !external && plan.ort.is_none() && (cuda || cfg!(all(target_os = "macos", target_arch = "aarch64"))) {
        let candidates = dub_core::runtime::ort_candidates(Path::new("models"));
        for (unit, candidate) in [("onnxruntime-gpu", candidates.first()), ("onnxruntime", candidates.last())] {
            let is_gpu = unit == "onnxruntime-gpu";
            if is_gpu && !gpu { continue; }
            let member = candidate.context("unsupported ORT platform")?.to_str()
                .context("invalid ORT path")?.replace('\\', "/");
            let Some(path) = lookup(unit, &member)? else { continue };
            ensure!(path.is_file() && path.ends_with(&member), "invalid {unit} library: {member}");
            if cuda {
                let dir = member.rsplit_once('/').context("invalid ORT directory")?.0;
                for provider in ["shared", "cuda", "tensorrt"] {
                    if !is_gpu && provider != "shared" { continue; }
                    let name = if cfg!(windows) { format!("onnxruntime_providers_{provider}.dll") }
                        else { format!("libonnxruntime_providers_{provider}.so") };
                    let file = lookup(unit, &format!("{dir}/{name}"))?.context("missing ORT provider")?;
                    ensure!(file.is_file() && file == path.with_file_name(&name), "invalid {name}");
                }
            }
            plan.ort = Some(path);
            plan.units.push(unit);
            selected_gpu = is_gpu;
            break;
        }
    }
    for (unit, dir, files, enabled) in [
        ("cuda-runtime", "models/higgs-engine", CUDA13, gpu),
        ("cudnn", "models/higgs-engine", CUDNN, gpu),
        ("cuda12-runtime", "models/cuda12-runtime", CUDA12, cuda && build == Some(CudaBuild::Cuda12)),
    ] {
        if !enabled { continue; }
        let mut selected = None;
        for name in files {
            let member = format!("{dir}/{name}");
            match lookup(unit, &member)? {
                Some(path) => {
                    ensure!(path.is_file() && path.ends_with(&member), "invalid {unit}: {member}");
                    let parent = path.parent().context("invalid library directory")?;
                    ensure!(selected.get_or_insert_with(|| parent.to_owned()).as_path() == parent,
                        "split {unit} directory");
                }
                None => {
                    ensure!(selected.is_none(), "incomplete {unit}");
                    if !selected_gpu { break; }
                    let path = root.join(&member);
                    ensure!(path.is_file() && path.metadata()?.len() > 0, "missing {unit}: {member}");
                }
            }
        }
        if let Some(path) = selected {
            plan.dirs.push(path);
            plan.units.push(unit);
        }
    }
    Ok(plan)
}

pub(super) fn prepend(dirs: &[PathBuf], current: Option<&OsStr>) -> Result<Option<OsString>> {
    if dirs.is_empty() { return Ok(None); }
    let mut paths = Vec::new();
    for dir in dirs {
        if !paths.contains(dir) { paths.push(dir.clone()); }
    }
    if let Some(old) = current {
        paths.extend(std::env::split_paths(old).filter(|path| !dirs.contains(path)));
    }
    let joined = std::env::join_paths(paths)?;
    Ok((current != Some(joined.as_os_str())).then_some(joined))
}

#[cfg(any(target_os = "linux", test))]
pub(super) fn loader_change(root: &Path, dirs: &[PathBuf], build: Option<CudaBuild>,
    current: Option<&OsStr>, restarted: bool) -> Result<Option<OsString>> {
    let mut search = dirs.to_vec();
    if build == Some(CudaBuild::Cuda12) {
        search.push(root.join("models/cuda12-runtime"));
    }
    search.push(root.join("models/higgs-engine"));
    let change = prepend(&search, current)?;
    ensure!(!restarted || change.is_none(), "runtime selection changed during restart");
    Ok(change)
}

#[cfg(target_os = "linux")]
fn ensure_loader(root: &Path, dirs: &[PathBuf], build: Option<CudaBuild>) -> Result<()> {
    use std::os::unix::process::CommandExt;
    const RESTART: &str = "SPEECH_STUDIO_RUNTIME_REEXEC";
    let restarted = std::env::var_os(RESTART).is_some();
    std::env::remove_var(RESTART);
    let current = std::env::var_os("LD_LIBRARY_PATH");
    if let Some(joined) = loader_change(root, dirs, build, current.as_deref(), restarted)? {
        let error = std::process::Command::new(std::env::current_exe()?)
            .args(std::env::args_os().skip(1))
            .env("LD_LIBRARY_PATH", joined)
            .env(RESTART, "1")
            .exec();
        return Err(error).context("restart with LD_LIBRARY_PATH failed");
    }
    Ok(())
}

pub(super) fn activate(snapshot: &JobSnapshot) -> Result<()> {
    let root = snapshot.studio_root();
    let report = speech_sys::hw::gpu_report();
    let inherited = std::env::var_os("ORT_DYLIB_PATH").map(PathBuf::from);
    let explicit = std::env::var_os("DUB_ASR_ORT_DYLIB").map(PathBuf::from);
    let plan = resolve(root, inherited.as_deref(), explicit.as_deref(), report.cuda_build, report.cuda13_ok, |unit, member| {
        if unit == "onnxruntime" && !dub_core::runtime::macos::managed_ort_supported() {
            return Ok(None);
        }
        match snapshot.acquire(unit) {
            Ok(lease) => lease.lookup(member).map(Some),
            Err(error) if error.to_string() == "not_selected" => Ok(None),
            Err(error) => Err(error),
        }
    })?;
    #[cfg(target_os = "linux")]
    ensure_loader(root, &plan.dirs, report.cuda_build)?;
    let path = prepend(&plan.dirs, std::env::var_os("PATH").as_deref())?;
    ensure!(DIRECTORIES.get().is_none_or(|dirs| dirs == &plan.dirs), "runtime restart required");
    for unit in plan.units {
        let lease = snapshot.acquire(unit)?;
        lease.confirm(lease.generation(), false)?;
    }
    DIRECTORIES.get_or_init(|| plan.dirs);
    if let Some(path) = path { std::env::set_var("PATH", path); }
    if let Some(ort) = plan.ort { std::env::set_var("ORT_DYLIB_PATH", ort); }
    Ok(())
}
