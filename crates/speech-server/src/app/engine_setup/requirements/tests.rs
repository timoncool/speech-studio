use super::*;
use serde_json::json;
use speech_setup::{component_status, Delivery, Marker, Requirement};

const KEYS: [&str; 9] = [
    "qwen-base:Q4_K_M",
    "qwen-base-ru:Q4_K_M",
    "qwen-custom:Q4_K_M",
    "qwen-design:Q4_K_M",
    "qwen-base:Q8_0",
    "qwen-base-ru:Q8_0",
    "qwen-custom:Q8_0",
    "qwen-design:Q8_0",
    "supertonic",
];

const CODEC: &str = "models/qwen3-tts/qwen-tokenizer-12hz-Q8_0.gguf";
const LIBRARY: &str = "models/qwen3-tts/_engine.zip";
const LIBRARY_MARKER: &str = "models/qwen3-tts/qwen.dll";
const SERVER: &str = "tools/audiocpp/_server.zip";

const fn file(dest_rel: &'static str, size: u64, extract: Extract) -> FileSpec {
    FileSpec { url: "fixture", dest_rel, size, sha256: "fixture", extract }
}

fn component(id: &'static str, files: &'static [FileSpec], markers: &'static [Marker]) -> Component {
    Component {
        id,
        name: id.into(),
        purpose: String::new(),
        requirement: Requirement::Optional,
        delivery: Delivery::Download,
        size: files.iter().map(|f| f.size).sum(),
        files,
        markers,
        external_url: None,
    }
}

struct Fixture {
    manifest: Vec<Component>,
    statuses: Vec<ComponentStatus>,
}

impl Fixture {
    fn ready() -> Self {
        let root = tempfile::tempdir().unwrap();
        let mut manifest: Vec<_> = crate::setup::manifest()
            .into_iter()
            .filter(|c| matches!(c.id, "qwen3-tts" | "qwen3-tts-q8_0" | "qwen3-tts-design" | "qwen3-tts-design-q8_0"
                | "qwen3-tts-ru-stress" | "supertonic3"))
            .collect();
        manifest.extend([
            component(
                QWEN_ENGINE,
                const { &[file(LIBRARY, 13, Extract::Flat), file(CODEC, 7, Extract::None)] },
                &[Marker { rel: CODEC, expect: 7 }, Marker { rel: LIBRARY_MARKER, expect: 1 }],
            ),
            component("higgs-engine", const { &[file(SERVER, 19, Extract::Flat)] }, &[]),
            component("qwen3-tts-vulkan", const { &[file("models/qwen3-tts/vulkan", 23, Extract::None)] }, &[]),
            component("qwen3-tts-cuda", const { &[file("models/qwen3-tts/cuda", 29, Extract::None)] }, &[]),
            component("cuda12-runtime", const { &[file("models/cuda12-runtime/_cuda.zip", 31, Extract::Flat)] }, &[]),
            component(
                "cuda-runtime",
                const { &[file("models/higgs-engine/_cublas.whl", 37, Extract::Libs), file("models/higgs-engine/_cudart.whl", 41, Extract::Libs)] },
                &[Marker { rel: "models/higgs-engine/cublasLt64_13.dll", expect: 0 }],
            ),
        ]);
        let statuses = manifest.iter().map(|c| {
            let mut status = component_status(root.path(), c);
            status.installed = true;
            status.missing.clear();
            status.bytes_on_disk = c.size;
            status
        }).collect();
        Self { manifest, statuses }
    }

    fn missing(&mut self, id: &str, path: &str) {
        let status = self.statuses.iter_mut().find(|s| s.id == id).unwrap();
        status.installed = false;
        status.missing.push(path.to_owned());
    }

    fn snapshot(&self) -> Snapshot<'_> {
        Snapshot { manifest: &self.manifest, statuses: &self.statuses, live: None }
    }

    fn plans(&self, build: Build) -> Vec<Plan> {
        plans_for(self.snapshot(), Ok((build, "higgs-engine")), None)
    }
}

#[test]
fn only_the_codec_is_owed_by_all_eight_qwen_modes() {
    let mut fixture = Fixture::ready();
    fixture.missing(QWEN_ENGINE, CODEC);
    let plans = fixture.plans(Build::Cpu);
    assert_eq!(plans.iter().map(|p| p.key.as_str()).collect::<Vec<_>>(), KEYS);
    for plan in &plans[..8] {
        assert_eq!((plan.state, plan.reason, plan.download_bytes), (State::Missing, None, 7));
        let missing: Vec<_> = plan.parts.iter().filter(|part| part.missing).collect();
        assert_eq!(serde_json::to_value(missing).unwrap(), json!([{
            "role": "codec", "componentId": QWEN_ENGINE, "destRel": CODEC, "bytes": 7, "missing": true, "external": false
        }]));
    }
    assert_eq!(plans[8].state, State::Ready);
    fixture.missing(QWEN_ENGINE, LIBRARY);
    fixture.missing(QWEN_ENGINE, LIBRARY_MARKER);
    fixture.missing("qwen3-tts", "models/qwen3-tts/qwen-talker-1.7b-base-Q4_K_M.gguf");
    let plans = fixture.plans(Build::Cpu);
    assert_eq!(plans[4].download_bytes, 7);
    assert_eq!(plans[2].download_bytes, 20);
    assert_eq!(plans[8].state, State::Ready);
}

#[test]
fn repair_is_scoped_to_the_mode_and_quant_and_counts_each_pin_once() {
    for (id, path, affected) in [
        ("qwen3-tts", "models/qwen3-tts/qwen-talker-1.7b-customvoice-Q4_K_M.gguf", vec![2]),
        ("qwen3-tts-q8_0", "models/qwen3-tts/qwen-talker-1.7b-base-Q8_0.gguf", vec![4, 5]),
        ("qwen3-tts-design-q8_0", "models/qwen3-tts/qwen-talker-1.7b-voicedesign-Q8_0.gguf", vec![7]),
        ("qwen3-tts-ru-stress", "models/qwen3-tts/qwen-talker-1.7b-base-ru-stress-lora.safetensors", vec![1, 5]),
        (QWEN_ENGINE, LIBRARY, vec![2, 3, 6, 7]),
        (QWEN_ENGINE, LIBRARY_MARKER, vec![2, 3, 6, 7]),
        ("higgs-engine", SERVER, vec![0, 1, 4, 5, 8]),
        ("supertonic3", "models/supertonic3/onnx/duration_predictor.onnx", vec![8]),
        ("supertonic3", "models/supertonic3/voice_styles/M1.json", vec![8]),
        ("supertonic3", "models/supertonic3/onnx/unicode_indexer.json", vec![8]),
    ] {
        let mut fixture = Fixture::ready();
        fixture.missing(id, path);
        let pin = if path == LIBRARY_MARKER { LIBRARY } else { path };
        let size = fixture.manifest.iter().flat_map(|c| c.files).find(|f| f.dest_rel == pin).unwrap().size;
        for (index, plan) in fixture.plans(Build::Cpu).iter().enumerate() {
            let missing: Vec<_> = plan.parts.iter().filter(|part| part.missing).collect();
            if affected.contains(&index) {
                assert_eq!((plan.state, plan.download_bytes), (State::Missing, size), "{}: {path}", plan.key);
                assert_eq!(missing.len(), 1);
                assert_eq!(missing[0].dest_rel, Some(pin));
            } else {
                assert_eq!((plan.state, plan.download_bytes), (State::Ready, 0), "{}: {path}", plan.key);
                assert!(missing.is_empty());
            }
        }
    }
}

#[test]
fn only_native_talkers_use_the_library_and_device_module() {
    let fixture = Fixture::ready();
    for (build, backend, module, runtime) in [
        (Build::Cpu, "cpu", None, None),
        (Build::Vulkan, "vulkan", Some("qwen3-tts-vulkan"), None),
        (Build::Cuda12, "cuda12", Some("qwen3-tts-cuda"), Some("cuda12-runtime")),
        (Build::Cuda13, "cuda13", Some("qwen3-tts-cuda"), Some("cuda-runtime")),
        (Build::Metal, "metal", None, None),
    ] {
        for plan in fixture.plans(build) {
            assert_eq!((plan.backend, plan.state), (Some(backend), State::Ready));
            let native = plan.key.starts_with("qwen-custom:") || plan.key.starts_with("qwen-design:");
            let mut expected = if native { vec![LIBRARY] } else { vec![SERVER] };
            for id in module.filter(|_| native).into_iter().chain(runtime) {
                expected.extend(fixture.manifest.iter().find(|c| c.id == id).unwrap().files.iter().map(|f| f.dest_rel));
            }
            let paths: Vec<_> = plan.parts.iter().map(|p| p.dest_rel.unwrap()).collect();
            assert!(paths.starts_with(&expected));
            if plan.key == "supertonic" {
                let files = fixture.manifest.iter().find(|c| c.id == "supertonic3").unwrap().files;
                assert!(files.iter().all(|f| paths.contains(&f.dest_rel)));
                assert_eq!(paths.len(), expected.len() + files.len());
            } else {
                assert_eq!(paths.len(), expected.len() + 2 + usize::from(plan.key.starts_with("qwen-base-ru:")));
            }
        }
    }
}

#[test]
fn ready_replacement_cannot_change_the_prepared_backend_server_or_address() {
    use crate::app::engine_setup::repair::{check_plans, Readiness};
    let fixture = Fixture::ready();
    let blocked = plans_for(fixture.snapshot(), Err("unavailable".into()), None);
    assert!(check_plans(&blocked, Readiness::Repairable).is_err());
    let cpu = fixture.plans(Build::Cpu);
    let expected = Readiness::Prepared(&cpu);
    check_plans(&cpu[4..5], expected).unwrap();
    let vulkan = fixture.plans(Build::Vulkan);
    assert_eq!(vulkan[4].state, State::Ready);
    assert!(check_plans(&vulkan[4..5], Readiness::Prepared(&cpu)).is_err());
    let mut other = cpu[4].clone();
    let codec = other.parts.iter_mut().find(|p| p.role == "codec").unwrap();
    codec.pin = Some(("same-size-replacement", Extract::None));
    assert!(!serde_json::to_string(&other).unwrap().contains("same-size-replacement"));
    assert!(check_plans(&[other], Readiness::Prepared(&cpu)).is_err());
    let mut other = cpu[4].clone();
    other.parts[0].dest_rel = Some("tools/other/_server.zip");
    assert!(check_plans(&[other], Readiness::Prepared(&cpu)).is_err());
    let tmp = tempfile::tempdir().unwrap();
    let external = |name: &str| {
        let path = tmp.path().join(name);
        std::fs::write(&path, b"server").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
            assert!(executable_identity(&path).is_err());
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        plans_for(fixture.snapshot(), Ok((Build::Cpu, "higgs-engine")), Some(&path))
    };
    let first = external("first");
    let second = external("second");
    assert!(check_plans(&second[4..5], Readiness::Prepared(&first)).is_err());
}

#[test]
fn a_runtime_marker_points_to_its_own_wheel() {
    let mut fixture = Fixture::ready();
    fixture.missing("cuda-runtime", "models/higgs-engine/cublasLt64_13.dll");
    for plan in fixture.plans(Build::Cuda13) {
        assert_eq!((plan.state, plan.download_bytes), (State::Missing, 37));
    }
}

#[test]
fn an_external_server_never_offers_the_bundled_server_or_discloses_its_path() {
    let root = tempfile::tempdir().unwrap();
    let external = root.path().join("private-override");
    let mut fixture = Fixture::ready();
    fixture.missing("higgs-engine", SERVER);
    fixture.missing("cuda12-runtime", "models/cuda12-runtime/_cuda.zip");
    for exists in [false, true] {
        if exists {
            std::fs::write(&external, b"server").unwrap();
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                std::fs::set_permissions(&external, std::fs::Permissions::from_mode(0o755)).unwrap();
            }
        }
        let plans = plans_for(fixture.snapshot(), Ok((Build::Cuda12, "higgs-engine")), Some(&external));
        assert!(!serde_json::to_string(&plans).unwrap().contains("private-override"));
        for (index, plan) in plans.iter().enumerate() {
            if matches!(index, 2 | 3 | 6 | 7) {
                assert_eq!((plan.state, plan.download_bytes), (State::Missing, 31));
                assert!(plan.parts.iter().all(|p| !p.external));
                continue;
            }
            let expected = if exists { (State::Ready, None) } else { (State::Blocked, Some("external_server_missing")) };
            assert_eq!((plan.state, plan.reason), expected);
            assert_eq!(plan.download_bytes, 0);
            assert!(plan.parts.iter().all(|p| p.role != "runtime" && p.dest_rel != Some(SERVER)));
            assert_eq!(serde_json::to_value(&plan.parts[0]).unwrap(), json!({
                "role": "server", "componentId": "higgs-engine", "external": true, "destRel": null, "bytes": 0, "missing": !exists
            }));
        }
    }
}

#[test]
fn unavailable_backend_or_absent_pin_is_not_reported_as_installed() {
    let mut fixture = Fixture::ready();
    let unavailable = plans_for(fixture.snapshot(), Err("private device detail".to_string()), None);
    assert!(unavailable.iter().all(|p| p.backend.is_none() && p.state == State::Blocked && p.reason == Some("backend_unavailable")));
    assert!(!serde_json::to_string(&unavailable).unwrap().contains("private"));

    fixture.manifest.retain(|c| c.id != "higgs-engine");
    let plans = fixture.plans(Build::Cpu);
    assert_eq!(plans[8].reason, Some("unsupported_platform"));
    assert_eq!(plans[2].state, State::Ready);
    fixture.statuses.retain(|c| c.id != "qwen3-tts-design");
    fixture.manifest.iter_mut().find(|c| c.id == "qwen3-tts").unwrap().files =
        const { &[file("models/other/qwen-talker-1.7b-customvoice-Q4_K_M.gguf", 11, Extract::None)] };
    let plans = fixture.plans(Build::Cpu);
    assert_eq!((plans[2].state, plans[2].reason), (State::Blocked, Some("missing_pin")));
    assert_eq!((plans[3].state, plans[3].reason), (State::Blocked, Some("missing_status")));
    assert_eq!(plans[6].state, State::Ready);
}

#[test]
fn serialized_setup_status_uses_the_voicing_backend_and_existing_component_snapshot() {
    let root = tempfile::tempdir().unwrap();
    let models = root.path().join("models");
    std::fs::create_dir(&models).unwrap();
    let selection = br#"{"local_backend":"cpu","tts_backend":"cpu","qwen_tts_quant":"Q8_0"}"#;
    std::fs::write(models.join("active.json"), selection).unwrap();
    let status = crate::app::setup_status(root.path());
    let expected = status.components.iter()
        .filter(|c| c.requirement == Requirement::Required && c.delivery != Delivery::External)
        .all(|c| c.installed);
    let value = serde_json::to_value(status).unwrap();
    assert_eq!(value["ready"], expected);
    assert!(value["active"].is_null());
    let rows = value["requirements"].as_array().unwrap();
    assert_eq!(rows.iter().map(|r| r["key"].as_str().unwrap()).collect::<Vec<_>>(), KEYS);
    let build = qwen::build(&models).unwrap();
    let backend = if build == Build::Metal { "metal" } else { "cpu" };
    for row in rows {
        assert_eq!(row["backend"], backend);
        assert!(row["downloadBytes"].as_u64().unwrap() > 0);
        for part in row["parts"].as_array().unwrap() {
            if part["external"] == true {
                continue;
            }
            let id = &part["componentId"];
            let component = value["components"].as_array().unwrap().iter().find(|c| c["id"] == *id).unwrap();
            assert_eq!(part["missing"], true);
            assert!(component["missing"].as_array().unwrap().contains(&part["destRel"]));
            if part["role"] == "server" {
                assert_eq!(id, acpp::component(build));
            }
        }
    }
    assert_eq!(std::fs::read(models.join("active.json")).unwrap().as_slice(), selection);
    assert!(!models.join(".setup-download.json").exists());
}

#[test]
fn selection_forms_cannot_mix_with_package_or_device_fields() {
    use crate::engines::profiles::packages::Input;
    let valid = |body| serde_json::from_value::<Input>(body).is_ok_and(|input| input.valid());
    assert!(valid(json!({"id":"higgs"})));
    assert!(valid(json!({"key":"asr_engine","value":"whisper"})));
    assert!(valid(json!({"route_id":"r","release_id":"one"})));
    for bad in [
        json!({"id":"higgs","route_id":"r","release_id":"one"}),
        json!({"key":"asr_engine","value":"whisper","targetId":"t"}),
        json!({"route_id":"r","release_id":"one","targetId":null}),
        json!({"route_id":"r","release_id":"one","path":"private"}),
        json!({"route_id":"r","release_id":"one","url":"private"}),
        json!({"route_id":"r","release_id":" "}),
        json!({"route_id":"r","release_id":"one","adapter":"x"}),
        json!({"key":"release_id","value":"one"}),
    ] {
        assert!(!valid(bad));
    }
}
