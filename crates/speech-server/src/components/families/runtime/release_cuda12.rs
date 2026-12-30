use super::*;
use crate::components::packages::Snapshot;
use serde_json::{json, Value};
use speech_setup::build::{build_for_card, runtime_component};
use speech_setup::package_catalogue as pkg;

fn fixture() -> Value {
    let source: Value = serde_json::from_str(include_str!(
        "../../../../tests/fixtures/components/source-roundtrip.json"
    )).unwrap();
    source["packages"].clone()
}

#[test]
fn generic_models_cannot_claim_cuda_runtime_ids_or_satisfy_a_dependency() {
    for id in ["cuda12-runtime", "cuda-runtime"] {
        let mut doc = fixture();
        let mut model = doc["units"][1].clone();
        model["unit_id"] = json!(id);
        model["releases"][0]["builds"][0]["roles"][0]["file_id"] = json!("impostor");
        let mut pin = doc["files"][1].clone();
        pin["file_id"] = json!("impostor");
        pin["path"] = json!(format!("asr/{id}/v1/model.gguf"));
        pin["marker"] = pin["path"].clone();
        doc["files"].as_array_mut().unwrap().push(pin);
        doc["units"].as_array_mut().unwrap().push(model);

        // A newer model that tries to install the alias must fall back atomically.
        let mut upgrade = doc["units"][1]["releases"][0].clone();
        upgrade["release_id"] = json!("v2");
        upgrade["version"] = json!("2.0");
        upgrade["order"] = json!(2);
        upgrade["builds"][0]["needs"] = json!([{"unit_id":id, "release_id":"v1", "abi":"gguf"}]);
        upgrade["builds"][0]["roles"][0]["file_id"] = json!("v2-pin");
        let mut file = doc["files"][1].clone();
        file["file_id"] = json!("v2-pin");
        file["path"] = json!("asr/new-asr/v2/model.gguf");
        file["marker"] = file["path"].clone();
        doc["files"].as_array_mut().unwrap().push(file);
        doc["units"][1]["releases"].as_array_mut().unwrap().push(upgrade);

        let catalogue = pkg::parse(&serde_json::to_vec(&doc).unwrap()).unwrap();
        let registry = Registry::new(Build::Cpu, catalogue.units());
        // File layout alone permits this. Local ownership is the decisive check.
        assert_eq!(catalogue.resolve(&registry.host, &[id.into()]).unwrap().units.len(), 1);
        let snapshot = Snapshot::fixture(catalogue);
        for build in [Build::Cuda12, Build::Cuda13, Build::Cpu] {
            let error = snapshot.resolve(build, &[id.into()], &Default::default(), Default::default())
                .err().unwrap();
            assert!(error.to_string().starts_with("unsupported_family"));
            let plan = snapshot.resolve(build, &["new-asr".into()], &Default::default(), Default::default()).unwrap();
            assert_eq!(plan.choices().len(), 1);
            assert_eq!(plan.choices()[0].release_id, "v1");
            assert_eq!(plan.choices()[0].skipped[0].1.code, "unsupported_family");
            assert_eq!(plan.files().len(), 1);
            assert_eq!(plan.files()[0].path, "asr/new-asr/v1/model.gguf");
        }
    }
}

#[test]
fn runtime_follows_the_selected_card_not_the_catalogue() {
    for (cc, api, id) in [
        ((6, 1), 13000, Some("cuda12-runtime")),
        ((8, 6), 12080, Some("cuda12-runtime")),
        ((5, 2), 12000, Some("cuda12-runtime")),
        ((8, 6), 13000, Some("cuda-runtime")),
        ((5, 0), 13000, None),
        ((8, 6), 11080, None),
    ] {
        assert_eq!(build_for_card(cc, api).and_then(runtime_component), id);
    }
    assert_eq!(runtime_component(Build::Cpu), None);
}

#[test]
fn linux_cublas_container_is_not_a_library_pin() {
    let mut doc = fixture();
    let archive = &mut doc["files"][3];
    archive["url"] = json!("https://files.pythonhosted.org/packages/7b/ea/9b6c36aef90766eebb4763aded157039e797ae9789c9c216e960d1d3cd47/nvidia_cublas_cu12-12.9.3.13-py3-none-manylinux_2_27_x86_64.whl");
    archive["bytes"] = json!(581217458);
    archive["sha256"] = json!("d7d51055f161b317c7105ddaae90e71eda059026074ffef93cf7cde2886bfe72");
    archive["path"] = json!("cuda12-runtime/12.9.3.13/_cublas.whl");
    archive["marker"] = json!("cuda12-runtime/12.9.3.13/libcublas.so.12");
    archive["extract"] = json!("libs");
    archive["contents"] = json!([]);
    let unit = &mut doc["units"][3];
    unit["unit_id"] = json!("cuda12-runtime");
    let release = &mut unit["releases"][0];
    release["protocol"] = json!("cuda");
    release["abi"] = json!("12");
    release["version"] = json!("12.9.3.13");
    let build = &mut release["builds"][0];
    build["os"] = json!("linux");
    build["backend"] = json!("cuda12");
    build["variant"] = json!("cuda12");
    build["requirements"] = json!({"min_libc":[2,27]});
    assert_eq!(pkg::parse(&serde_json::to_vec(&doc).unwrap()).unwrap_err().code, "missing_contents");

    // Verified ELF64 SONAMEs from the pinned wheel. libcublas.so.12 needs
    // libcublasLt.so.12. The archive hash alone proves neither library identity
    // nor that a particular engine can load this pair.
    doc["files"][3]["contents"] = json!([{"role":"blas","path":"nvidia/cublas/lib/libcublas.so.12",
        "bytes":105140976,"sha256":"9b6997d8ac06badb59b90fd08cb89b1f807576306f6b0d762f3e72000b69d260"}]);
    let catalogue = pkg::parse(&serde_json::to_vec(&doc).unwrap()).unwrap();
    let ids = ["cuda12-runtime".into()];
    let mut registry = Registry {
        host: Host {
            os: "linux".into(), arch: "x86_64".into(), backend: "cuda12".into(),
            variants: Default::default(), features: Default::default(),
            driver: None, libc: Some(vec![2, 27]), adapters: Vec::new(),
        },
        owners: Vec::new(),
    };
    register(&mut registry);
    // The real CUDA family is registered now, but no legacy single-wheel ABI is accepted.
    assert_eq!(catalogue.resolve(&registry.host, &ids).unwrap_err().code, "unsupported_abi");

    // Isolated contract test: even a future verified consumer must require the complete pair.
    registry.register(Some("cuda12-runtime"), Kind::Runtime, "runtime", "cuda", "12", "cuda12",
        file("runtime", Root::Runtime, "cuda12-runtime/12.9.3.13/_cublas.whl", Extract::Libs,
            &[("nvidia/cublas/lib/libcublas.so.12", "blas"), ("nvidia/cublas/lib/libcublasLt.so.12", "lt")]));
    assert_eq!(catalogue.resolve(&registry.host, &ids).unwrap_err().code, "layout_denied");
    doc["files"][3]["contents"].as_array_mut().unwrap().push(json!({"role":"lt","path":"nvidia/cublas/lib/libcublasLt.so.12",
        "bytes":749169616,"sha256":"fbbf5c66fcc42c4eb6e56a7cb40be3936edbf0d08e757761e95c84afb9606cb6"}));
    let paired = pkg::parse(&serde_json::to_vec(&doc).unwrap()).unwrap();
    let plan = paired.resolve(&registry.host, &ids).unwrap();
    assert_eq!(plan.bytes, 581217458);
    assert_eq!(plan.files.len(), 1);
    assert_eq!(plan.files[0].marker_bytes(), Some(105140976));
    registry.host.libc = Some(vec![2, 26]);
    assert_eq!(paired.resolve(&registry.host, &ids).unwrap_err().code, "libc_required");
    registry.host.os = "windows".into();
    assert_eq!(paired.resolve(&registry.host, &ids).unwrap_err().code, "os_unavailable");
    registry.host.os = "linux".into();
    registry.host.libc = Some(vec![2, 27]);
    doc["units"][3]["releases"][0]["abi"] = json!("13");
    let foreign = pkg::parse(&serde_json::to_vec(&doc).unwrap()).unwrap();
    assert_eq!(foreign.resolve(&registry.host, &ids).unwrap_err().code, "unsupported_abi");
    assert!(plan.same_execution(&paired.resolve(&registry.host, &ids).unwrap()));
}
