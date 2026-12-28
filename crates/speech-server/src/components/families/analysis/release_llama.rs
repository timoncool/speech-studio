use super::{Build, Registry};
use crate::components::{packages::Snapshot, variants::BUILDS};
use serde_json::{json, Value};
use speech_setup::package_catalogue as pkg;
use std::path::Path;

// The provider format has no quarantine section. Keep container evidence out of installable files.
const CANDIDATE: &str = r#"{
  "release_id": "b13712",
  "archive_members": null,
  "abi_matrix": null,
  "up09d": null,
  "reasons": [
    "unconfirmed_archive_members",
    "unconfirmed_abi_matrix",
    "unconfirmed_up09d"
  ],
  "archives": [
    {
      "url": "https://github.com/ggml-org/llama.cpp/releases/download/b13712/llama-b13712-bin-macos-arm64.tar.gz",
      "bytes": 17924305,
      "sha256": "cafd1a6f5144847ca7189efe24558b932ac1e88e84f6e38be1b4b53d7500e5d8"
    },
    {
      "url": "https://github.com/ggml-org/llama.cpp/releases/download/b13712/llama-b13712-bin-ubuntu-cuda-12.8-x64.tar.gz",
      "bytes": 244412701,
      "sha256": "4def28d6cc87846414c502ff105a03d93e961e9f8079830963d03a3331cafeb2"
    },
    {
      "url": "https://github.com/ggml-org/llama.cpp/releases/download/b13712/llama-b13712-bin-ubuntu-cuda-13.5-x64.tar.gz",
      "bytes": 227638249,
      "sha256": "acb2fb786167d7656d136ef2f9b8cca3e780a89cb825a32a281d875bcef7d817"
    },
    {
      "url": "https://github.com/ggml-org/llama.cpp/releases/download/b13712/llama-b13712-bin-ubuntu-vulkan-x64.tar.gz",
      "bytes": 29524723,
      "sha256": "f6726919c8a77998565524a2e872303b9a4219947d20976e0867c845b98beb6b"
    },
    {
      "url": "https://github.com/ggml-org/llama.cpp/releases/download/b13712/llama-b13712-bin-ubuntu-x64.tar.gz",
      "bytes": 24831513,
      "sha256": "d3c9ba3865eb52b2eea80f84a3185cf6a2cb4b5a80c8909d43f5eda2368bfeec"
    },
    {
      "url": "https://github.com/ggml-org/llama.cpp/releases/download/b13712/llama-b13712-bin-win-cpu-x64.zip",
      "bytes": 27791311,
      "sha256": "6581956c33d377e206cb29090cbc36266412b47c2e9a20f710739e7f1ab3957a"
    },
    {
      "url": "https://github.com/ggml-org/llama.cpp/releases/download/b13712/llama-b13712-bin-win-cuda-12.4-x64.zip",
      "bytes": 392403386,
      "sha256": "2389ac1a959867e9bcc5ece85aef6c23cc681d407cb8a379d69816aa8c99d338"
    },
    {
      "url": "https://github.com/ggml-org/llama.cpp/releases/download/b13712/llama-b13712-bin-win-cuda-13.5-x64.zip",
      "bytes": 229816896,
      "sha256": "a9e90f33388c6c58017137243b78a17caaf465fe9e1d93f1ffcc80cf48675304"
    },
    {
      "url": "https://github.com/ggml-org/llama.cpp/releases/download/b13712/llama-b13712-bin-win-vulkan-x64.zip",
      "bytes": 31192005,
      "sha256": "af10159ab94a14ed420f0b47107d6e912bf9385e6729e8991a0d27692c9e865b"
    }
  ]
}"#;

#[test]
fn each_profile_has_one_container_but_no_installable_members() {
    let candidate: Value = serde_json::from_str(CANDIDATE).unwrap();
    for field in ["archive_members", "abi_matrix", "up09d"] {
        assert_eq!(candidate.get(field), Some(&Value::Null));
        assert!(candidate["reasons"].as_array().unwrap().contains(&json!(format!("unconfirmed_{field}"))));
    }
    let mut archives = candidate["archives"].as_array().unwrap().clone();
    let mut hashes = std::collections::BTreeSet::new();
    for (os, build, suffix) in [
        ("windows", Build::Cpu, "win-cpu-x64.zip"),
        ("windows", Build::Vulkan, "win-vulkan-x64.zip"),
        ("windows", Build::Cuda12, "win-cuda-12.4-x64.zip"),
        ("windows", Build::Cuda13, "win-cuda-13.5-x64.zip"),
        ("linux", Build::Cpu, "ubuntu-x64.tar.gz"),
        ("linux", Build::Vulkan, "ubuntu-vulkan-x64.tar.gz"),
        ("linux", Build::Cuda12, "ubuntu-cuda-12.8-x64.tar.gz"),
        ("linux", Build::Cuda13, "ubuntu-cuda-13.5-x64.tar.gz"),
        ("macos", Build::Metal, "macos-arm64.tar.gz"),
    ] {
        let url = format!("https://github.com/ggml-org/llama.cpp/releases/download/b13712/llama-b13712-bin-{suffix}");
        let index = archives.iter().position(|pin| pin["url"] == url).expect(&url);
        let mut archive = archives.remove(index);
        assert!(hashes.insert(archive["sha256"].as_str().unwrap().to_owned()));
        let builds = crate::components::Builds { llama: build, ..BUILDS };
        let key = builds.key("llama").unwrap();
        let slot = if os == "macos" { "llama-cpu" } else { key };
        assert_eq!(speech_setup::llama_dir(Path::new(""), build), Path::new("tools").join(slot));
        if os == std::env::consts::OS {
            let [legacy] = speech_setup::llama_parts(build).files else { panic!("{key}") };
            assert_eq!(legacy.url, url.replace("b13712", "b13132"));
            assert_ne!(archive["sha256"], legacy.sha256);
        }

        archive["file_id"] = json!(key);
        archive["role"] = json!("archive");
        archive["root"] = json!("tools");
        archive["path"] = json!(format!("{slot}/b13712/{suffix}"));
        archive["extract"] = json!("flat");
        let invalid = json!({"format":1, "files":[archive], "units":[]});
        let error = pkg::parse(&serde_json::to_vec(&invalid).unwrap()).unwrap_err();
        assert_eq!(error.code, "missing_contents", "{url}");
    }
    assert!(archives.is_empty());
}

#[test]
fn rejected_engine_leaves_gemma_and_projector_selection_intact() {
    let mut source: Value = serde_json::from_str(include_str!(
        "../../../../../../distribution/components-src/analysis.json"
    )).unwrap();
    let document = json!({"format":source["format"], "files":source["files"].take(), "units":source["units"].take()});
    let catalogue = pkg::parse(&serde_json::to_vec(&document).unwrap()).unwrap();
    let model = &crate::engines::models::GEMMA[0];
    let ids = [model.unit.to_owned(), model.projector.to_owned()];
    let registry = Registry::new(Build::Cpu, catalogue.units());
    let before = catalogue.resolve(&registry.host, &ids).unwrap();
    assert_eq!(before.files.len(), 2);
    assert!(before.files.iter().all(|file| file.root == pkg::Root::Models));
    for id in ["llama", "llama-cpu", "llama-cuda12", "llama-cuda13", "llama-vulkan", "llama-metal"] {
        let error = catalogue.resolve(&registry.host, &[id.into()]).unwrap_err();
        assert_eq!(error.code, "unknown_unit");
    }
    let snapshot = Snapshot::fixture(catalogue);
    let resolve = |units: &[String]| snapshot.resolve(Build::Cpu, units, &Default::default(), Default::default());
    let selected = resolve(&ids).unwrap();
    let mut requested = ids.to_vec();
    requested.push("llama".into());
    assert_eq!(resolve(&requested).err().unwrap().to_string(), "unknown_unit");
    assert_eq!(selected.files(), resolve(&ids).unwrap().files());
}
