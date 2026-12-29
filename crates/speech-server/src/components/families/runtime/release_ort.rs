use super::*;

pub(super) fn register(registry: &mut Registry) {
    // The resolver matches backend against the host, not against the adapter's variant.
    if registry.host.backend != "cpu" {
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
