use super::*;
use serde_json::{json, Value};
use speech_setup::package_catalogue as pkg;

fn profile(os: &str, arch: &str, backend: &str) -> Registry {
    let mut registry = Registry {
        host: Host {
            os: os.into(), arch: arch.into(), backend: backend.into(),
            variants: Default::default(), features: Default::default(),
            driver: Some(vec![580]), libc: Some(vec![2, 35]), adapters: Vec::new(),
        },
        owners: Vec::new(),
    };
    register(&mut registry);
    registry
}

fn package(os: &str, id: &str) -> Value {
    let (backend, protocol, abi, major) = match id {
        "cuda12-runtime" => ("cuda12", "cuda", "cuda12", 12),
        "cuda-runtime" => ("cuda13", "cuda", "cuda13", 13),
        "cudnn" => ("cuda13", "cudnn", "cu13-v9", 13),
        _ => unreachable!(),
    };
    let folder = if major == 12 { "cuda12-runtime" } else { "higgs-engine" };
    let mut files = Vec::new();
    let mut roles = Vec::new();
    let mut archive = |role: &str, version: i32, stems: &[&str]| {
        let extension = if (os, major, role) == ("windows", 13, "cufft") { "zip" } else { "whl" };
        let contents: Vec<_> = stems.iter().map(|stem| {
            let name = if os == "windows" {
                format!("{stem}64_{version}.dll")
            } else {
                format!("lib{stem}.so.{version}")
            };
            json!({"path":name,"role":name.to_ascii_lowercase(),"bytes":1,"sha256":"a".repeat(64)})
        }).collect();
        let hash = format!("{:064x}", files.len() + 1);
        files.push(json!({
            "file_id":role,"role":role,"root":"models","extract":"libs","contents":contents,
            "path":format!("{folder}/_{role}.{extension}"),"url":format!("https://example.org/{role}"),
            "bytes":100,"sha256":hash
        }));
        roles.push(json!({"role":role,"file_id":role}));
    };
    if id == "cudnn" {
        archive("cudnn", 9, &["cudnn", "cudnn_adv", "cudnn_cnn", "cudnn_engines_precompiled",
            "cudnn_engines_runtime_compiled", "cudnn_engines_tensor_ir", "cudnn_ext",
            "cudnn_graph", "cudnn_heuristic", "cudnn_ops"]);
    } else {
        archive("cudart", major, &["cudart"]);
        archive("cublas", major, &["cublas", "cublasLt", "nvblas"]);
        archive("cufft", major - 1, &["cufft", "cufftw"]);
        if os == "linux" && id == "cuda-runtime" {
            archive("curand", 10, &["curand"]);
        }
    }
    json!({"format":1,"files":files,"units":[{
        "unit_id":id,"kind":"runtime","family":"runtime",
        "label":{"en":id,"ru":id,"zh":id,"es":id,"pt":id,"fr":id},
        "releases":[{"release_id":"v1","version":"1","order":1,"protocol":protocol,"abi":abi,
            "builds":[{"os":os,"arch":"x86_64","backend":backend,
                "variant":format!("bundle-{backend}"),"roles":roles}]}]
    }]})
}

fn resolve<'a>(registry: &Registry, catalogue: &'a pkg::Catalogue) -> Result<pkg::Plan<'a>, pkg::Error> {
    catalogue.resolve_scoped(&registry.host, &[catalogue.units()[0].unit_id.clone()],
        &Default::default(), |index, unit| registry.accepts(index, unit))
}

#[test]
fn complete_native_sets_only_on_their_backend() {
    for os in ["windows", "linux"] {
        for (id, backend, archives, members) in [
            ("cuda12-runtime", "cuda12", 3, 6),
            if os == "linux" { ("cuda-runtime", "cuda13", 4, 7) }
            else { ("cuda-runtime", "cuda13", 3, 6) },
            ("cudnn", "cuda13", 1, 10),
        ] {
            let catalogue = pkg::parse(&serde_json::to_vec(&package(os, id)).unwrap()).unwrap();
            let registry = profile(os, "x86_64", backend);
            let plan = resolve(&registry, &catalogue).unwrap();
            assert_eq!(plan.files.len(), archives);
            assert_eq!(plan.files.iter().map(|f| f.contents.len()).sum::<usize>(), members);
            for other in ["cpu", "vulkan", "cuda12", "cuda13"] {
                if other != backend {
                    assert!(resolve(&profile(os, "x86_64", other), &catalogue).is_err());
                }
            }
            assert!(resolve(&profile(os, "aarch64", backend), &catalogue).is_err());
            assert!(resolve(&profile("macos", "x86_64", backend), &catalogue).is_err());
        }
    }
}

#[test]
fn linux_cuda13_requires_curand_role_even_when_archive_is_present() {
    let registry = profile("linux", "x86_64", "cuda13");
    let mut doc = package("linux", "cuda-runtime");
    let roles = doc["units"][0]["releases"][0]["builds"][0]["roles"].as_array_mut().unwrap();
    roles.retain(|entry| entry["role"] != "curand");
    assert_eq!(roles.len(), 3);
    let catalogue = pkg::parse(&serde_json::to_vec(&doc).unwrap()).unwrap();
    assert_eq!(resolve(&registry, &catalogue).unwrap_err().code, "layout_denied");
}

#[test]
fn mismatched_cuda_layouts_are_denied() {
    let registry = profile("windows", "x86_64", "cuda13");
    for id in ["cuda-runtime", "cudnn"] {
        for (pointer, value, reason) in [
            ("/units/0/releases/0/abi", "cuda12", "unsupported_abi"),
            ("/units/0/releases/0/builds/0/variant", "bundle-cuda12", "variant_unavailable"),
            ("/files/0/contents/0/role", "other", "layout_denied"),
            ("/files/0/contents/0/path", "cudart64_12.dll", "layout_denied"),
            ("/units/0/unit_id", "other", "unsupported_family"),
        ] {
            let mut doc = package("windows", id);
            *doc.pointer_mut(pointer).unwrap() = json!(value);
            let catalogue = pkg::parse(&serde_json::to_vec(&doc).unwrap()).unwrap();
            assert_eq!(resolve(&registry, &catalogue).unwrap_err().code, reason, "{id}: {pointer}");
        }
        let mut doc = package("windows", id);
        let index: usize = if id == "cudnn" { 0 } else { 1 };
        doc["files"][index]["contents"].as_array_mut().unwrap().pop();
        let catalogue = pkg::parse(&serde_json::to_vec(&doc).unwrap()).unwrap();
        assert_eq!(resolve(&registry, &catalogue).unwrap_err().code, "layout_denied");
    }
    let mut doc = package("windows", "cuda-runtime");
    doc["units"][0]["releases"][0]["builds"][0]["roles"].as_array_mut().unwrap().pop();
    let catalogue = pkg::parse(&serde_json::to_vec(&doc).unwrap()).unwrap();
    assert_eq!(resolve(&registry, &catalogue).unwrap_err().code, "layout_denied");
}

#[test]
fn generic_adapter_cannot_claim_cudnn_even_without_cuda() {
    let mut registry = profile("linux", "x86_64", "cpu");
    let mut doc = package("linux", "cudnn");
    doc["units"][0]["kind"] = json!("model");
    doc["units"][0]["family"] = json!("analysis");
    let release = &mut doc["units"][0]["releases"][0];
    release["protocol"] = json!("parakeet-tdt-v3");
    release["abi"] = json!("gguf");
    release["builds"][0]["backend"] = json!("cpu");
    release["builds"][0]["variant"] = json!("q8_0");
    release["builds"][0]["roles"][0]["role"] = json!("weights");
    let pin = &mut doc["files"][0];
    pin["role"] = json!("weights");
    pin["extract"] = json!("none");
    pin["path"] = json!("asr/cudnn/v1/model.gguf");
    pin["contents"] = json!([]);
    let catalogue = pkg::parse(&serde_json::to_vec(&doc).unwrap()).unwrap();
    registry.register(None, Kind::Model, "analysis", "parakeet-tdt-v3", "gguf", "q8_0",
        file("weights", Root::Models, "asr/{unit_id}/{release_id}/model.gguf", Extract::None, &[]));
    assert!(catalogue.resolve(&registry.host, &["cudnn".into()]).is_ok());
    assert_eq!(resolve(&registry, &catalogue).unwrap_err().code, "unsupported_family");
}
