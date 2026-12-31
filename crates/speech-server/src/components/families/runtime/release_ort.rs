use super::*;
use serde::Deserialize;
use std::{collections::BTreeMap, sync::OnceLock};

#[derive(Deserialize)]
struct LibraryTree {
    path: String,
    root: Root,
    extract: Extract,
    members: BTreeMap<String, String>,
}

#[derive(Deserialize)]
struct Platform {
    roles: BTreeMap<String, LibraryTree>,
}

fn full_tree(unit: &str, host: &Host) -> Option<FileRule> {
    static LAYOUTS: OnceLock<BTreeMap<String, Platform>> = OnceLock::new();
    let layouts = LAYOUTS.get_or_init(|| {
        serde_json::from_str(speech_setup::package_catalogue::RUNTIME_LAYOUTS)
            .expect("invalid built-in runtime ABI table")
    });
    let backend = if host.macos_cpu_ort() { "cpu" } else { &host.backend };
    let key = format!("{unit}:{}:{}:{backend}", host.os, host.arch);
    let archive = layouts.get(&key)?.roles.get("runtime")?;
    Some(FileRule {
        role: "runtime".into(), root: archive.root, path: archive.path.clone(),
        extract: archive.extract, members: archive.members.clone(),
    })
}

pub(super) fn register(registry: &mut Registry) {
    let (unit, variant) = match registry.host.backend.as_str() {
        "cpu" => ("onnxruntime", "cpu"),
        "metal" if registry.host.macos_cpu_ort() => ("onnxruntime", "cpu"),
        "cuda13" => ("onnxruntime-gpu", "bundle-cuda13"),
        _ => return,
    };
    if let Some(rule) = full_tree(unit, &registry.host) {
        registry.register(Some(unit), Kind::Runtime, "runtime", "onnxruntime", "1.31.1", variant, rule);
    }
    // Earlier signed CPU-only trees did not include any auxiliary library. Never
    // allow that layout to masquerade as a provider or a complete GPU release.
    if unit != "onnxruntime" {
        return;
    }
    let (archive, library) = match (registry.host.os.as_str(), registry.host.arch.as_str()) {
        ("windows", "x86_64") => ("_ort.zip", "onnxruntime-win-x64-1.31.1/lib/onnxruntime.dll"),
        ("linux", "x86_64") => ("_ort.tgz", "onnxruntime-linux-x64-1.31.1/lib/libonnxruntime.so.1.31.1"),
        ("macos", "aarch64") => ("_ort.tgz", "onnxruntime-osx-arm64-1.31.1/lib/libonnxruntime.1.31.1.dylib"),
        _ => return,
    };
    registry.register(Some("onnxruntime"), Kind::Runtime, "runtime", "onnxruntime", "1.31.1", "cpu",
        file("runtime", Root::Runtime, archive, Extract::Tree, &[(library, "library")]));
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::components::packages::Snapshot;
    use serde_json::{json, Value};
    use speech_setup::package_catalogue as pkg;

    fn runtime_doc() -> Value {
        let mut source: Value = serde_json::from_str(include_str!(
            "../../../../../../distribution/components-src/runtime.json"
        )).unwrap();
        source.as_object_mut().unwrap().retain(|k, _| matches!(k.as_str(), "format" | "files" | "units"));
        source
    }

    fn platform(os: &str, backend: &str) -> Registry {
        let mut registry = Registry {
            host: Host {
                os: os.into(), arch: (if os == "macos" { "aarch64" } else { "x86_64" }).into(), backend: backend.into(),
                variants: Default::default(), features: Default::default(),
                driver: Some(vec![580]), libc: Some(vec![2, 28]), adapters: Vec::new(),
            },
            owners: Vec::new(),
        };
        super::super::register(&mut registry);
        registry
    }

    #[test]
    fn release_trees_resolve_with_exact_roles_on_both_native_platforms() {
        let doc = pkg::parse(&serde_json::to_vec(&runtime_doc()).unwrap()).unwrap();
        for os in ["windows", "linux"] {
            for (backend, unit, archives) in [
                ("cpu", "onnxruntime", 1),
                ("cuda13", "onnxruntime-gpu", 1),
                ("cuda13", "cuda-runtime", if os == "linux" { 4 } else { 3 }),
                ("cuda13", "cudnn", 1),
                ("cuda12", "cuda12-runtime", 3),
            ] {
                let mut reg = platform(os, backend);
                let names = [unit.to_owned()];
                let plan = doc.resolve_scoped(&reg.host, &names, &Default::default(),
                    |i, unit| reg.accepts(i, unit)).unwrap();
                assert_eq!(plan.files.len(), archives);
                for f in &plan.files {
                    assert!(f.marker_bytes().is_some_and(|n| n > 0));
                    if unit.starts_with("onnxruntime") {
                        assert!(f.contents.len() > 20);
                        assert_eq!(f.contents.iter().any(|m| m.role == "providers-cuda"), backend == "cuda13");
                    }
                }
                if backend != "cpu" {
                    reg.host.driver = Some(vec![524]);
                    assert_eq!(doc.resolve(&reg.host, &names).unwrap_err().code, "driver_required");
                } else if os == "linux" {
                    reg.host.libc = Some(vec![2, 27]);
                    assert_eq!(doc.resolve(&reg.host, &names).unwrap_err().code, "libc_required");
                }
            }
        }
    }

    #[test]
    fn macos_cpu_ort_is_available_to_metal_only_from_its_deployment_target() {
        let mut source = runtime_doc();
        let ids = ["onnxruntime".to_owned()];
        for declared in [true, false] {
            if !declared {
                // Removing the feature from an older manifest cannot make these bytes compatible.
                let unit = source["units"].as_array_mut().unwrap().iter_mut()
                    .find(|u| u["unit_id"] == "onnxruntime").unwrap();
                let build = unit["releases"][0]["builds"].as_array_mut().unwrap().iter_mut()
                    .find(|b| b["os"] == "macos").unwrap();
                build.as_object_mut().unwrap().remove("requirements");
            }
            let doc = pkg::parse(&serde_json::to_vec(&source).unwrap()).unwrap();
            for backend in ["cpu", "metal"] {
                let mut reg = platform("macos", backend);
                assert_eq!(doc.resolve(&reg.host, &ids).unwrap_err().code, "missing_feature");
                reg.host.features.insert("macos-13.3".into());
                assert_eq!(doc.resolve(&reg.host, &ids).unwrap_err().code, "missing_feature");
                reg.host.features.insert("macos-14".into());
                let plan = doc.resolve_scoped(&reg.host, &ids, &Default::default(), |i, u| reg.accepts(i, u)).unwrap();
                assert_eq!(plan.units[0].build.backend, "cpu");
                assert_eq!(plan.files[0].file_id, "onnxruntime-macos-runtime");
                assert_eq!(plan.files[0].marker_bytes(), Some(44_797_256));
                assert_eq!(reg.host.backend, backend);
            }
        }
    }

    #[test]
    fn macos_update_skips_a_higher_target_but_an_exact_pin_refuses_it() {
        let mut source = runtime_doc();
        let unit = source["units"].as_array_mut().unwrap().iter_mut()
            .find(|u| u["unit_id"] == "onnxruntime").unwrap();
        let releases = unit["releases"].as_array_mut().unwrap();
        let mut next = releases[0].clone();
        next["order"] = json!(2);
        next["version"] = json!("1.31.1-r2");
        next["release_id"] = json!("r2");
        let build = next["builds"].as_array_mut().unwrap().iter_mut().find(|b| b["os"] == "macos").unwrap();
        build["requirements"]["features"] = json!(["macos-15"]);
        releases.push(next);
        let doc = pkg::parse(&serde_json::to_vec(&source).unwrap()).unwrap();
        let ids = ["onnxruntime".to_owned()];
        let mut reg = platform("macos", "metal");
        reg.host.features.insert("macos-14".into());
        let plan = doc.resolve(&reg.host, &ids).unwrap();
        assert_eq!(plan.units[0].release_id, "1.31.1");
        assert_eq!(plan.units[0].skipped[0].cause.code, "missing_feature");
        let exact = BTreeMap::from([(ids[0].clone(), "r2".to_string())]);
        assert_eq!(doc.resolve_exact(&reg.host, &ids, &exact).unwrap_err().code, "missing_feature");
        reg.host.features.insert("macos-15".into());
        assert_eq!(doc.resolve(&reg.host, &ids).unwrap().units[0].release_id, "r2");
    }

    #[test]
    fn missing_or_replaced_provider_is_not_a_valid_release() {
        for swap in [false, true] {
            let mut source = runtime_doc();
            let archive = source["files"].as_array_mut().unwrap().iter_mut()
                .find(|f| f["file_id"] == "onnxruntime-gpu-windows-runtime").unwrap();
            let members = archive["contents"].as_array_mut().unwrap();
            let provider = members.iter().position(|m| m["role"] == "providers-cuda").unwrap();
            if swap {
                members[provider]["path"] = json!("onnxruntime-win-x64-gpu_cuda13-1.31.1/lib/other.dll");
            } else {
                members.remove(provider);
            }
            let doc = pkg::parse(&serde_json::to_vec(&source).unwrap()).unwrap();
            let reg = platform("windows", "cuda13");
            let code = doc.resolve(&reg.host, &["onnxruntime-gpu".into()]).unwrap_err().code;
            assert_eq!(code, "layout_denied");
        }
    }

    fn packages() -> Value {
        let source: Value = serde_json::from_str(include_str!(
            "../../../../tests/fixtures/components/source-roundtrip.json"
        )).unwrap();
        let packages = &source["packages"];
        json!({"format":1, "files":[packages["files"][3]], "units":[packages["units"][3]]})
    }

    #[test]
    fn unverified_upgrade_is_skipped_but_an_exact_pin_fails() {
        for (os, arch, archive, library) in [
            ("windows", "x86_64", "_ort.zip", "onnxruntime-win-x64-1.31.1/lib/onnxruntime.dll"),
            ("linux", "x86_64", "_ort.tgz", "onnxruntime-linux-x64-1.31.1/lib/libonnxruntime.so.1.31.1"),
            ("macos", "aarch64", "_ort.tgz", "onnxruntime-osx-arm64-1.31.1/lib/libonnxruntime.1.31.1.dylib"),
        ] {
            let mut doc = packages();
            let file = &mut doc["files"][0];
            file["path"] = json!(archive);
            file["marker"] = json!(library);
            file["contents"][0]["path"] = json!(library);
            let mut candidate = file.clone();
            candidate["file_id"] = json!("candidate");
            candidate["path"] = json!(format!("1.32.0/{archive}"));
            candidate["sha256"] = json!("b".repeat(64));
            let next = library.replace("1.31.1", "1.32.0");
            candidate["contents"][0]["path"] = json!(next);
            candidate["marker"] = json!(format!("1.32.0/{next}"));
            doc["files"].as_array_mut().unwrap().push(candidate);

            let releases = doc["units"][0]["releases"].as_array_mut().unwrap();
            releases[0]["version"] = json!("1.31.1");
            releases[0]["builds"][0]["os"] = json!(os);
            releases[0]["builds"][0]["arch"] = json!(arch);
            let mut upgrade = releases[0].clone();
            upgrade["version"] = json!("1.32.0");
            upgrade["abi"] = json!("1.32.0");
            upgrade["release_id"] = json!("v2");
            upgrade["order"] = json!(2);
            upgrade["builds"][0]["roles"][0]["file_id"] = json!("candidate");
            releases.push(upgrade);

            let catalogue = pkg::parse(&serde_json::to_vec(&doc).unwrap()).unwrap();
            let mut registry = Registry {
                host: Host {
                    os: os.into(), arch: arch.into(), backend: "cpu".into(),
                    variants: Default::default(), features: Default::default(),
                    driver: None, libc: None, adapters: Vec::new(),
                },
                owners: Vec::new(),
            };
            register(&mut registry);
            let ids = ["onnxruntime".into()];
            let plan = catalogue.resolve(&registry.host, &ids).unwrap();
            assert_eq!(plan.units[0].version, "1.31.1");
            assert_eq!(plan.units[0].skipped[0].cause.code, "unsupported_abi");
            assert_eq!(plan.bytes, 20);
            assert_eq!(plan.files[0].marker_bytes(), Some(9));
            assert_eq!(plan.files[0].member_path(&plan.files[0].contents[0]), library);
            let pin = std::collections::BTreeMap::from([(ids[0].clone(), "v2".into())]);
            let error = catalogue.resolve_exact(&registry.host, &ids, &pin).unwrap_err();
            assert_eq!(error.code, "unsupported_abi");
            assert!(plan.same_execution(&catalogue.resolve(&registry.host, &ids).unwrap()));
        }
    }

    #[test]
    fn cpu_library_cannot_satisfy_a_gpu_backend() {
        for (backend, build) in [("cuda13", Build::Cuda13), ("cuda12", Build::Cuda12)] {
            let mut doc = packages();
            doc["units"][0]["releases"][0]["builds"][0]["backend"] = json!(backend);
            let snapshot = Snapshot::fixture(pkg::parse(&serde_json::to_vec(&doc).unwrap()).unwrap());
            let result = snapshot.resolve(build, &["onnxruntime".into()], &Default::default(), Default::default());
            assert!(result.is_err(), "CPU library accepted as {backend}");
        }
    }
}
