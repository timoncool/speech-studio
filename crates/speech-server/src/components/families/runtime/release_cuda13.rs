use super::*;
use serde_json::{json, Value};
use speech_setup::package_catalogue as pkg;

#[test]
fn unverified_cuda_runtime_is_not_offered_on_either_platform() {
    let source: Value = serde_json::from_str(include_str!(
        "../../../../tests/fixtures/components/source-roundtrip.json"
    )).unwrap();
    for os in ["windows", "linux"] {
        let packages = &source["packages"];
        let mut doc = json!({"format": 1, "files": [packages["files"][3]], "units": [packages["units"][3]]});
        doc["units"][0]["family"] = json!("cuda13-runtime");
        doc["units"][0]["releases"][0]["builds"][0]["os"] = json!(os);
        doc["units"][0]["releases"][0]["builds"][0]["arch"] = json!("x86_64");
        doc["units"][0]["releases"][0]["builds"][0]["backend"] = json!("cuda13");
        let catalogue = pkg::parse(&serde_json::to_vec(&doc).unwrap()).unwrap();
        let mut registry = Registry {
            host: Host {
                os: os.into(), arch: "x86_64".into(), backend: "cuda13".into(),
                variants: Default::default(), features: Default::default(),
                driver: Some(vec![580]), libc: Some(vec![2, 27]), adapters: Vec::new(),
            },
            owners: Vec::new(),
        };
        super::register(&mut registry);
        let ids = [doc["units"][0]["unit_id"].as_str().unwrap().to_owned()];
        assert_eq!(catalogue.resolve(&registry.host, &ids).unwrap_err().code, "unsupported_family");
    }
}
