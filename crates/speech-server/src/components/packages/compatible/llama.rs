//! A private OpenAI-compatible llama.cpp child, separate from its GGUF,
//! projector and other CPU/GPU implementations. No command or options from
//! the catalogue. In particular a helper executable is never an entry point.
use super::*;

pub(super) fn program(os: &str) -> &'static str {
    if os == "windows" { "llama-server.exe" } else { "llama-server" }
}

fn helper(os: &str, name: &str) -> bool {
    let name = if os == "windows" {
        let Some(stem) = name.strip_suffix(".exe") else { return false };
        stem
    } else { name };
    // Upstream Flat distributions contain these alongside the server. No
    // wildcard for arbitrary tools, paths, startup scripts or configuration.
    matches!(name, "llama" | "llama-batched-bench" | "llama-bench" | "llama-cli" |
        "llama-completion" | "llama-connect" | "llama-cvector-generator" |
        "llama-export-lora" | "llama-fit-params" | "llama-gemma3-cli" |
        "llama-gguf-split" | "llama-imatrix" | "llama-llava-cli" |
        "llama-minicpmv-cli" | "llama-mtmd-cli" | "llama-mtmd-debug" |
        "llama-perplexity" | "llama-quantize" | "llama-qwen2vl-cli" |
        "llama-results" | "llama-tokenize" | "llama-tts" | "ggml-rpc-server" |
        "ggml-metal-tuning" | "ggml-vulkan-test-shaderc")
}

fn layout(file: &pkg::FileEntry, os: &str) -> bool {
    let exe = program(os);
    let Some((parent, _)) = file.path.rsplit_once('/') else { return false };
    file.root == Root::Tools && file.role == "server" && file.extract == Extract::Flat
        && file.marker.as_deref() == Some(format!("{parent}/{exe}").as_str())
        && file.contents.iter().any(|m| m.path == exe && m.role == "program")
        && file.contents.iter().all(|m| {
            if m.path == exe { return m.role == "program"; }
            !m.path.contains('/') && m.role == m.path.to_ascii_lowercase() &&
                (matches!(m.path.as_str(), "LICENSE" | "LICENSE-LLVM-OpenMP")
                    || library(os, &m.path) || helper(os, &m.path))
        })
}

pub(super) fn reserved(id: &str) -> bool {
    matches!(id, "llama" | "llama-cuda12" | "llama-cuda13" | "llama-cpu" | "llama-vulkan" | "llama-metal")
}

pub(super) fn register(registry: &mut Registry, doc: &pkg::Catalogue, build: Build) {
    let os = registry.host.os.clone();
    match (os.as_str(), registry.host.arch.as_str(), build) {
        ("windows" | "linux", "x86_64", Build::Cpu | Build::Vulkan | Build::Cuda12 | Build::Cuda13)
        | ("macos", "aarch64", Build::Metal) => {}
        _ => return,
    }
    if os == "linux" && matches!(build, Build::Cuda12 | Build::Cuda13)
        && registry.host.libc.as_deref().is_none_or(|v| v < &[2, 38][..]) { return; }
    let unit = speech_setup::llama_unit(build);
    let archive = if os == "windows" { "_server.zip" } else { "_server.tar.gz" };
    let path = format!("{MODULES}/{os}-{}/{unit}/{archive}", registry.host.arch);
    let variant = format!("bundle-{}", registry.host.backend);
    let layouts: BTreeSet<BTreeMap<_, _>> = doc.files().iter()
        .filter(|f| layout(f, &os))
        .map(|f| f.contents.iter().map(|m| (m.path.clone(), m.role.clone())).collect())
        .collect();
    for members in layouts {
        for owner in [Some(unit), None] {
            registry.register(owner, Kind::Engine, "analysis", "llama-server", "openai-v1", &variant,
                FileRule { role: "server".into(), root: Root::Tools, path: path.clone(),
                    extract: Extract::Flat, members: members.clone() });
        }
    }
}

pub(super) fn check(plan: &pkg::Plan<'_>, host: &pkg::Host, build: Build) -> Result<()> {
    let Some(entry) = plan.units.iter().find(|u| u.family == "analysis" && u.protocol == "llama-server")
        else { return Ok(()) };
    let b = &entry.build;
    ensure!(plan.units.len() == 1 && b.needs.is_empty(), "unexpected_dependencies");
    ensure!(entry.kind == Kind::Engine && entry.abi == "openai-v1" &&
        b.variant == format!("bundle-{}", host.backend), "incompatible_abi");
    ensure!(b.os == host.os && b.arch == host.arch && b.backend == host.backend, "platform_required");
    ensure!(plan.files.len() == 1 && layout(plan.files[0], &host.os), "layout_denied");
    ensure!(!entry.unit_id.starts_with("audiocpp-") && (!reserved(entry.unit_id)
        || entry.unit_id == speech_setup::llama_unit(build)), "backend_conflict");
    Ok(())
}

#[cfg(test)]
#[test]
fn actual_providers_resolve_the_server_and_all_its_libraries_on_each_host() {
    let mut src: serde_json::Value = serde_json::from_str(include_str!(
        "../../../../../../distribution/components-src/analysis.json"
    )).unwrap();
    src.as_object_mut().unwrap().retain(|k, _| matches!(k.as_str(), "format" | "units" | "files"));
    let catalogue = pkg::parse(&serde_json::to_vec(&src).unwrap()).unwrap();
    for (os, arch) in [("linux", "x86_64"), ("windows", "x86_64"), ("macos", "aarch64")] {
        for (backend, build) in [("cpu", Build::Cpu), ("cuda12", Build::Cuda12),
                                  ("cuda13", Build::Cuda13), ("vulkan", Build::Vulkan),
                                  ("metal", Build::Metal)] {
            if (os == "macos") != (backend == "metal") { continue; }
            let mut registry = Registry::new(build, &[]);
            registry.host.os = os.into();
            registry.host.arch = arch.into();
            registry.host.features.clear();
            registry.host.driver = Some(vec![580]);
            registry.host.libc = Some(vec![2, 38]);
            register(&mut registry, &catalogue, build);
            let ids = [format!("ggml-llama-{backend}")];
            if build == Build::Metal {
                assert_eq!(catalogue.resolve(&registry.host, &ids).unwrap_err().code, "missing_feature");
                registry.host.features.insert("macos-13.3".into());
            }
            let select = || catalogue.resolve_scoped(&registry.host, &ids, &Default::default(),
                |i, unit| registry.accepts(i, unit));
            let plan = select().unwrap_or_else(|e| panic!("{os}/{backend}: {e}"));
            check(&plan, &registry.host, build).unwrap();
            let f = plan.files[0];
            assert_eq!(plan.files.len(), 1);
            if build == Build::Metal {
                assert_eq!(f.contents.len(), 61, "include the 18 required library aliases");
                assert!(f.path.ends_with("/macos-aarch64/llama-cpu/_server.tar.gz"));
            } else {
                assert!(f.contents.len() > 45);
            }
            assert!(f.marker_bytes().is_some_and(|n| n > 0));
            assert_eq!(f.contents.iter().find(|m| m.role == "program").unwrap().path, program(os));
        }
    }
}
