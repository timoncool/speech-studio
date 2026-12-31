use super::*;
use serde_json::{json, Value};
use speech_setup::package_catalogue as pkg;

fn registry(os: &str, arch: &str, backend: &str) -> Registry {
    target_registry(os, arch, backend, &[])
}

fn target_registry(os: &str, arch: &str, backend: &str, features: &[&str]) -> Registry {
    let mut registry = Registry::new(Build::Cpu, &[]);
    registry.host.adapters.clear();
    registry.owners.clear();
    registry.host.os = os.into();
    registry.host.arch = arch.into();
    registry.host.backend = backend.into();
    registry.host.features = features.iter().map(|s| s.to_string()).collect();
    register(&mut registry);
    registry
}

fn member(path: &str, role: &str) -> Value {
    json!({"path":path, "role":role, "bytes":1, "sha256":"a".repeat(64)})
}

fn fixture(os: &str, backend: &str) -> Value {
    let windows = os == "windows";
    let (program, archive, release) = if windows {
        ("bs_roformer-cli.exe", "_engine.zip", "studio-0.1.2")
    } else {
        ("bs_roformer-cli", "_engine.tar.gz", "studio-0.1.1")
    };
    let suffix = if backend == "cuda13" { String::new() } else { format!("-{backend}") };
    let folder = format!("bsroformer{suffix}");
    let mut contents = vec![member(program, "program")];
    let mut profiles = vec!["alderlake", "cannonlake", "cascadelake", "haswell", "icelake",
        "sandybridge", "skylakex", "sse42", "x64"];
    if windows {
        for name in ["ggml.dll", "ggml-base.dll"] {
            contents.push(member(name, name));
        }
    } else {
        profiles.extend(["cooperlake", "ivybridge", "piledriver", "sapphirerapids", "zen4"]);
        for name in ["libggml.so.0", "libggml-base.so.0", "libgomp.so.1"] {
            contents.push(member(name, name));
        }
    }
    for profile in profiles {
        let name = if windows { format!("ggml-cpu-{profile}.dll") } else { format!("libggml-cpu-{profile}.so") };
        contents.push(member(&name, &name));
    }
    if backend != "cpu" {
        let module = if backend == "vulkan" { "vulkan" } else { "cuda" };
        let name = if windows { format!("ggml-{module}.dll") } else { format!("libggml-{module}.so") };
        contents.push(member(&name, &name));
    }
    json!({
        "format":1,
        "files":[{
            "file_id":"engine", "role":"archive", "root":"tools", "path":format!("{folder}/{archive}"),
            "url":format!("https://example.org/{release}/{archive}"), "bytes":42, "sha256":"b".repeat(64),
            "extract":"flat", "marker":format!("{folder}/{program}"), "contents":contents
        }],
        "units":[{
            "unit_id":format!("bsroformer-engine{suffix}"), "kind":"engine", "family":"runtime",
            "label":{"en":"BS","ru":"BS","zh":"BS","fr":"BS","pt":"BS","es":"BS"},
            "releases":[{
                "release_id":release, "version":release, "order":1, "protocol":"bsroformer-cli",
                "abi":"cli-v1", "builds":[{
                    "variant":format!("bundle-{backend}"), "os":os, "arch":"x86_64", "backend":backend,
                    "roles":[{"role":"archive","file_id":"engine"}]
                }]
            }]
        }]
    })
}

fn resolve(registry: &Registry, doc: &Value) -> Result<(), &'static str> {
    let catalogue = pkg::parse(&serde_json::to_vec(doc).unwrap()).unwrap();
    let ids = [catalogue.units()[0].unit_id.clone()];
    catalogue.resolve_scoped(&registry.host, &ids, &Default::default(),
        |index, unit| registry.accepts(index, unit)).map(|_| ()).map_err(|error| error.code)
}

#[test]
fn only_the_selected_complete_engine_matches() {
    for (os, other) in [("windows", "linux"), ("linux", "windows")] {
        for backend in ["cpu", "vulkan", "cuda12", "cuda13"] {
            let host = registry(os, "x86_64", backend);
            let doc = fixture(os, backend);
            assert_eq!(resolve(&host, &doc), Ok(()), "{os} {backend}");
            assert_eq!(host.host.adapters.iter().filter(|a| a.kind == Kind::Engine).count(), 1);

            let mut wrong = doc.clone();
            wrong["units"][0]["unit_id"] = json!("foreign-engine");
            assert_eq!(resolve(&host, &wrong), Err("unsupported_family"));
            let mut wrong = doc.clone();
            wrong["units"][0]["releases"][0]["builds"][0]["backend"] = json!("unknown");
            assert_eq!(resolve(&host, &wrong), Err("backend_unavailable"));
            let mut wrong = doc.clone();
            wrong["units"][0]["releases"][0]["builds"][0]["os"] = json!(other);
            assert_eq!(resolve(&host, &wrong), Err("os_unavailable"));
            let mut wrong = doc.clone();
            wrong["units"][0]["releases"][0]["abi"] = json!("cli-v2");
            assert_eq!(resolve(&host, &wrong), Err("unsupported_abi"));
            let mut wrong = doc.clone();
            wrong["units"][0]["releases"][0]["builds"][0]["variant"] = json!("foreign");
            assert_eq!(resolve(&host, &wrong), Err("variant_unavailable"));
            let mut wrong = doc.clone();
            wrong["files"] = fixture(other, backend)["files"].clone();
            assert_eq!(resolve(&host, &wrong), Err("layout_denied"));

            for index in [0, 1] {
                let mut missing = doc.clone();
                missing["files"][0]["marker"] = Value::Null;
                missing["files"][0]["contents"].as_array_mut().unwrap().remove(index);
                assert_eq!(resolve(&host, &missing), Err("layout_denied"));
            }
            let mut wrong = doc.clone();
            wrong["files"][0]["contents"][0]["role"] = json!("other");
            assert_eq!(resolve(&host, &wrong), Err("layout_denied"));
            let mut extra = doc.clone();
            extra["files"][0]["contents"].as_array_mut().unwrap().push(member("extra", "extra"));
            assert_eq!(resolve(&host, &extra), Err("layout_denied"));

            let foreign = if backend == "vulkan" { "cuda13" } else { "vulkan" };
            let mut mixed = doc.clone();
            mixed["files"][0]["contents"] = fixture(os, foreign)["files"][0]["contents"].clone();
            assert_eq!(resolve(&host, &mixed), Err("layout_denied"));
            if backend.starts_with("cuda") {
                let other_cuda = if backend == "cuda12" { "cuda13" } else { "cuda12" };
                let mut swapped = doc.clone();
                swapped["files"] = fixture(os, other_cuda)["files"].clone();
                assert_eq!(resolve(&host, &swapped), Err("layout_denied"));
            }
        }
    }
}

#[test]
fn unsupported_hosts_have_no_engine_adapter() {
    for (os, arch, backend) in [
        ("macos", "aarch64", "cpu"), ("macos", "x86_64", "cpu"),
        ("windows", "aarch64", "cpu"), ("linux", "aarch64", "vulkan"),
        ("linux", "x86_64", "metal"), ("windows", "x86_64", "unknown"),
    ] {
        let registry = registry(os, arch, backend);
        assert!(!registry.host.adapters.iter().any(|a| a.kind == Kind::Engine));
    }
}

#[test]
fn macos_bsroformer_needs_arm64_15_and_all_five_loader_aliases() {
    let mut doc = super::tests::packages();
    let unit = "bsroformer-engine-cpu";
    doc["units"].as_array_mut().unwrap().retain(|u| u["unit_id"] == unit);
    doc["files"].as_array_mut().unwrap().retain(|f| f["file_id"].as_str().unwrap().starts_with(unit));
    for backend in ["cpu", "metal"] {
        for feature in ["macos-13.3", "macos-14"] {
            let old = target_registry("macos", "aarch64", backend, &[feature]);
            assert_eq!(resolve(&old, &doc), Err("unsupported_family"));
        }
        let mac = target_registry("macos", "aarch64", backend, &["macos-15"]);
        assert_eq!(resolve(&mac, &doc), Ok(()));
        let mut incomplete = doc.clone();
        let archive = incomplete["files"].as_array_mut().unwrap().iter_mut()
            .find(|f| f["file_id"] == "bsroformer-engine-cpu-macos").unwrap();
        archive["contents"].as_array_mut().unwrap().retain(|m| m["path"] != "libggml-metal.0.dylib");
        assert!(resolve(&mac, &incomplete).is_err());
    }
    for (os, arch, backend) in [("macos", "x86_64", "cpu"), ("macos", "aarch64", "gpu"), ("unknown", "aarch64", "cpu")] {
        let other = target_registry(os, arch, backend, &["macos-15"]);
        assert_eq!(resolve(&other, &doc), Err("unsupported_family"));
    }
}
