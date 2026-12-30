use super::*;
use crate::engines::acpp;
use acpp_server::asset::Build;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::fs;

fn digest(bytes: &[u8]) -> String {
    Sha256::digest(bytes).iter().map(|b| format!("{b:02x}")).collect()
}

fn catalogue() -> Value {
    let mut units = Vec::new();
    let mut files = Vec::new();
    let os = std::env::consts::OS;
    let arch = std::env::consts::ARCH;
    let folder = Build::Cpu.folder();
    let (program, archive, library) = if cfg!(windows) {
        ("audiocpp_server.exe", "_server.zip", "ggml.dll")
    } else if cfg!(target_os = "macos") {
        ("audiocpp_server", "_server.tar.gz", "libggml.dylib")
    } else { ("audiocpp_server", "_server.tar.gz", "libggml.so.3") };
    for id in ["example-tts", "different-host", "another-voice"] {
        let model = id == "another-voice";
        let mut releases = Vec::new();
        for (order, version) in [(1, "initial"), (2, "successor")] {
            let file_id = format!("{id}-{version}");
            let prefix = format!("modules/{id}/{version}");
            let path = format!("{prefix}/{os}-{arch}/{folder}");
            let raw = digest(file_id.as_bytes());
            let role = if model { "weights" } else { "server" };
            let file = if model {
                json!({"file_id":file_id, "role":role, "root":"models", "extract":"none",
                    "url":format!("https://example.net/{file_id}"), "bytes":file_id.len(), "sha256":raw,
                    "path":format!("{prefix}/audio8/{}", speech_engines::audio8::GGUF)})
            } else {
                json!({"file_id":file_id, "role":role, "root":"tools", "extract":"flat",
                    "url":format!("https://example.net/{file_id}/{archive}"), "bytes":256,
                    "sha256":digest(format!("archive-{file_id}").as_bytes()), "path":format!("{path}/{archive}"),
                    "marker":format!("{path}/{program}"),
                    "contents":[{"path":program,"role":"program","bytes":file_id.len(),"sha256":raw},
                        {"path":library,"role":library,"bytes":3,"sha256":digest(b"lib")}]})
            };
            files.push(file);
            releases.push(json!({"release_id":version, "order":order,"version":version,
                "protocol":if model {"audio8"} else {"audiocpp"}, "abi":if model {"gguf"} else {"v1"},
                "builds":[{"variant":if model {"portable-q8_0"} else {"bundle-cpu"},"os":os,"arch":arch,
                    "backend":"cpu","roles":[{"role":role,"file_id":file_id}]}]}));
        }
        units.push(json!({"unit_id":id,"kind":if model {"model"} else {"engine"},"family":"audio",
            "label":{"en":id,"ru":id,"zh":id,"es":id,"pt":id,"fr":id},"releases":releases}));
    }
    json!({"format":1,"units":units,"files":files})
}

fn prepare(sessions: &Arc<Sessions>, unit: &str, release: &str, action: Action) -> Result<Plan> {
    sessions.prepare(Request {
        unit_id:unit.into(), release_id:release.into(), variant:if unit == "another-voice" {
            "portable-q8_0".into()
        } else { "bundle-cpu".into() },
        action, digest:sessions.catalogue().digest(), offline:true,
    })
}

fn fixture(doc: &Value) -> Snapshot {
    Snapshot::fixture(speech_setup::package_catalogue::parse(&serde_json::to_vec(doc).unwrap()).unwrap())
}

fn stage(input: &Path, plan: &Plan) {
    for file in &plan.receipt.files {
        let path = input.join(&file.path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        let id = format!("{}-{}", plan.receipt.unit, plan.receipt.release);
        let data = if file.bytes == 3 { b"lib".as_slice() } else { id.as_bytes() };
        fs::write(&path, data).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
        }
    }
}

#[test]
fn independent_providers_share_a_pinned_runtime_slot_not_an_install_directory() {
    let root = tempfile::tempdir().unwrap();
    let input = tempfile::tempdir().unwrap();
    let snapshot = fixture(&catalogue());
    let sessions = Sessions::open(root.path());
    sessions.set_fixture(snapshot.clone());
    let program = if cfg!(windows) { "audiocpp_server.exe" } else { "audiocpp_server" };
    let logical = format!("tools/{}/{program}", Build::Cpu.folder());
    let slot = acpp::server_unit(Build::Cpu);
    let live = |s: &Arc<Sessions>| s.pin().unwrap().acquire(slot).unwrap();
    let first = prepare(&sessions, "example-tts", "initial", Action::Update).unwrap();
    let model = prepare(&sessions, "another-voice", "initial", Action::Update).unwrap();
    for plan in [&first, &model] {
        stage(input.path(), plan);
        plan.import_from_dir(input.path()).unwrap();
    }
    let weights = || sessions.pin().unwrap().acquire("audio8").unwrap()
        .lookup(&format!("models/audio8/{}", speech_engines::audio8::GGUF)).unwrap();
    let original = weights();
    assert_eq!(fs::read(&original).unwrap(), b"another-voice-initial");
    let pin = live(&sessions);
    assert_eq!(fs::read(pin.lookup(&logical).unwrap()).unwrap(), b"example-tts-initial");
    let next = prepare(&sessions, "different-host", "successor", Action::Update).unwrap();
    stage(input.path(), &next);
    next.import_from_dir(input.path()).unwrap();
    assert_eq!(next.status().unwrap().pending.as_deref(), Some(next.generation()));
    assert_eq!(live(&sessions).generation(), pin.generation());
    assert!(!next.status().unwrap().restart_required);
    drop(pin);
    sessions.drain(false).unwrap();
    assert_eq!(fs::read(live(&sessions).lookup(&logical).unwrap()).unwrap(), b"different-host-successor");
    assert_eq!(weights(), original);
    let reopened = Sessions::open(root.path());
    reopened.set_fixture(snapshot);
    assert_eq!(live(&reopened).generation(), next.generation());
    let downloads = crate::app::Downloads::open(root.path());
    let previous = prepare(&reopened, "example-tts", "initial", Action::Rollback).unwrap();
    previous.execute(&downloads).unwrap();
    assert_eq!(live(&reopened).generation(), first.generation());
    let update = prepare(&reopened, "example-tts", "successor", Action::Update).unwrap();
    stage(input.path(), &update);
    update.import_from_dir(input.path()).unwrap();
    let launched = live(&reopened).lookup(&logical).unwrap();
    assert_eq!(fs::read(&launched).unwrap(), b"example-tts-successor");
    assert_eq!(fs::read(&original).unwrap(), b"another-voice-initial");
    assert_eq!(reopened.pin().unwrap().acquire("audio8").unwrap().generation(), model.generation());
    fs::write(launched, b"example-tts-SUCCESSOR").unwrap();
    assert!(reopened.pin().unwrap().acquire(slot).is_err());
}

#[test]
fn new_provider_does_not_authorize_another_layout_abi_or_platform() {
    let root = tempfile::tempdir().unwrap();
    let sessions = Sessions::open(root.path());
    for case in ["program", "companion", "marker", "protocol", "abi", "platform", "target"] {
        let mut doc = catalogue();
        let rel = &mut doc["units"][0]["releases"][0];
        match case {
            "program" => doc["files"][0]["contents"][0]["role"] = json!("helper"),
            "companion" => {
                let member = &mut doc["files"][0]["contents"][1];
                member["path"] = json!("other.exe");
                member["role"] = json!("other.exe");
            }
            "marker" => doc["files"][0]["marker"] = Value::Null,
            "protocol" => rel["protocol"] = json!("unsupported"),
            "abi" => rel["abi"] = json!("v2"),
            "platform" => rel["builds"][0]["os"] = json!("any"),
            _ => doc["files"][0]["path"] = json!("tools/other/other.zip"),
        }
        let catalogue = match speech_setup::package_catalogue::parse(&serde_json::to_vec(&doc).unwrap()) {
            Ok(catalogue) => catalogue,
            Err(error) if case == "platform" => {
                assert_eq!(error.code, "bad_platform");
                continue;
            }
            Err(error) if case == "target" => {
                assert_eq!(error.code, "bad_marker");
                continue;
            }
            Err(error) => panic!("unexpected rejection of {case}: {}", error.code),
        };
        sessions.set_fixture(Snapshot::fixture(catalogue));
        assert!(prepare(&sessions, "example-tts", "initial", Action::Install).is_err(), "{case}");
    }
}
