use super::*;
use serde_json::{json, Value};

fn source() -> Value {
    let mut doc: Value = serde_json::from_str(include_str!(
        "../../../../../../../distribution/components-src/tts.json"
    )).unwrap();
    json!({"format":1, "files":doc["files"].take(), "units":doc["units"].take()})
}

fn resolve(doc: &Value, os: &str, arch: &str, backend: &str, id: &str) -> Result<Vec<pkg::FileEntry>> {
    let catalogue = pkg::parse(&serde_json::to_vec(doc)?)?;
    let mut registry = Registry::new(Build::Cpu, &[]);
    registry.host.adapters.clear();
    registry.owners.clear();
    registry.host.os = os.into();
    registry.host.arch = arch.into();
    registry.host.backend = backend.into();
    registry.host.driver = Some(vec![999]);
    registry.host.libc = Some(vec![2, 40]);
    registry.host.features.insert("avx2".into());
    registry.host.variants.insert(id.into(), format!("bundle-{backend}"));
    register(&mut registry);
    let plan = catalogue.resolve_scoped(&registry.host, &[id.into()], &Default::default(),
        |index, unit| registry.accepts(index, unit))?;
    registry.check_qwen_native(&plan, &catalogue)?;
    assert_eq!(plan.units[0].unit_id, ENGINE);
    assert_eq!(plan.units[0].abi, "7");
    Ok(plan.files.into_iter().cloned().collect())
}

#[test]
fn native_archives_and_device_pins_are_disjoint() {
    let doc = source();
    for (os, native, count, suffix) in [
        ("windows", "qwen.dll", 12, "ggml-cuda.dll"),
        ("linux", "libqwen.so", 18, "libggml-cuda.so"),
    ] {
        let cpu = resolve(&doc, os, "x86_64", "cpu", ENGINE).unwrap();
        assert_eq!(cpu.len(), 1);
        assert_eq!(cpu[0].contents.len(), count);
        assert_eq!(cpu[0].marker, Some(format!("qwen3-tts/{native}")));
        let mut modules = Vec::new();
        for backend in ["cuda12", "cuda13", "cuda12", "vulkan"] {
            let id = format!("qwen3-tts-{backend}");
            let selected = resolve(&doc, os, "x86_64", backend, &id).unwrap();
            assert_eq!(selected.len(), 2);
            assert!(selected.contains(&cpu[0]));
            let device = selected.into_iter().find(|f| f.role == "module").unwrap();
            if backend != "vulkan" {
                assert_eq!(device.path, format!("qwen3-tts/{backend}/{suffix}"));
            }
            modules.push(device);
            for other in ["cpu", "cuda12", "cuda13", "vulkan", "metal"] {
                if other != backend {
                    assert!(resolve(&doc, os, "x86_64", other, &id).is_err());
                }
            }
        }
        assert_ne!(modules[0].sha256, modules[1].sha256);
        assert_eq!(modules[0], modules[2]);
        assert!(resolve(&doc, os, "aarch64", "cpu", ENGINE).is_err());
    }
    let mac = resolve(&doc, "macos", "aarch64", "metal", ENGINE).unwrap();
    assert_eq!(mac.len(), 1);
    assert_eq!(mac[0].contents.len(), 5);
    assert_eq!(mac[0].marker.as_deref(), Some("qwen3-tts/libqwen.dylib"));
    assert!(resolve(&doc, "macos", "x86_64", "metal", ENGINE).is_err());
    assert!(resolve(&doc, "macos", "aarch64", "cuda13", ENGINE).is_err());
}

fn release<'a>(doc: &'a mut Value, id: &str, revision: &str) -> &'a mut Value {
    let unit = doc["units"].as_array_mut().unwrap().iter_mut().find(|u| u["unit_id"] == id).unwrap();
    unit["releases"].as_array_mut().unwrap().iter_mut().find(|r| r["release_id"] == revision).unwrap()
}

#[test]
fn reject_incompatible_native_libraries_and_member_substitution() {
    for (os, arch, backend, revision, native) in [
        ("windows", "x86_64", "cpu", "engine-0.2.2", "qwen.dll"),
        ("linux", "x86_64", "cpu", "engine-0.2.2", "libqwen.so"),
        ("macos", "aarch64", "metal", "engine-0.2.1", "libqwen.dylib"),
    ] {
        let original = source();
        let archive = resolve(&original, os, arch, backend, ENGINE).unwrap().remove(0);
        for change in ["abi", "release", "missing", "extra", "role", "marker", "sha", "member_sha"] {
            let mut doc = original.clone();
            let file = doc["files"].as_array_mut().unwrap().iter_mut()
                .find(|f| f["file_id"] == archive.file_id).unwrap();
            let index = archive.contents.iter().position(|m| m.path != native).unwrap();
            let other = &archive.contents[index].path;
            let members = file["contents"].as_array_mut().unwrap();
            let member = members.iter().position(|m| m["path"] == other.as_str()).unwrap();
            match change {
                "missing" => { members.remove(member); }
                "extra" => members.push(json!({"path":"other.dll","role":"other.dll",
                    "bytes":10,"sha256":"a".repeat(64)})),
                "role" => members[member]["role"] = json!("foreign"),
                "member_sha" => members[member]["sha256"] = json!("a".repeat(64)),
                "marker" => file["marker"] = json!(format!("qwen3-tts/{other}")),
                "sha" => file["sha256"] = json!("a".repeat(64)),
                "abi" => release(&mut doc, ENGINE, revision)["abi"] = json!("8"),
                _ => release(&mut doc, ENGINE, revision)["release_id"] = json!("engine-0.2.3"),
            }
            assert!(resolve(&doc, os, arch, backend, ENGINE).is_err(), "{os}: {change}");
        }
    }
}

#[test]
fn modules_require_exact_engine_edge_and_own_binary() {
    let original = source();
    for os in ["windows", "linux"] {
        for backend in ["cuda12", "cuda13", "vulkan"] {
            let id = format!("qwen3-tts-{backend}");
            let files = resolve(&original, os, "x86_64", backend, &id).unwrap();
            let module = files.iter().find(|f| f.role == "module").unwrap();
            for change in ["missing", "optional", "abi", "revision", "foreign", "sha", "portable"] {
                let mut doc = original.clone();
                let builds = release(&mut doc, &id, "engine-0.2.2")["builds"].as_array_mut().unwrap();
                let build = builds.iter_mut().find(|b| b["os"] == os
                    && b["variant"] == format!("bundle-{backend}")).unwrap();
                match change {
                    "missing" => build["needs"] = json!([]),
                    "optional" => build["needs"][0]["optional"] = json!(true),
                    "abi" => build["needs"][0]["abi"] = json!("8"),
                    "revision" => build["needs"][0]["release_id"] = json!("engine-0.2.1"),
                    "portable" => build["backend"] = json!("any"),
                    _ => {
                        let file = doc["files"].as_array_mut().unwrap().iter_mut()
                            .find(|f| f["file_id"] == module.file_id).unwrap();
                        if change == "sha" {
                            file["sha256"] = json!("b".repeat(64));
                        } else {
                            let name = module.path.rsplit('/').next().unwrap();
                            file["path"] = json!(format!("transcribe-ggml/{name}"));
                            file["marker"] = file["path"].clone();
                        }
                    }
                }
                assert!(resolve(&doc, os, "x86_64", backend, &id).is_err(), "{os}: {backend}: {change}");
            }
        }
    }
}
