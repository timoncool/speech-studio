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
fn discovery_and_launch_use_the_same_private_generation_and_fail_closed_on_damage() {
    use crate::engines::audio8;
    let root = tempfile::tempdir().unwrap();
    let input = tempfile::tempdir().unwrap();
    let repo = root.path();
    let library = repo.join("models");
    let sessions = crate::model_storage::sessions(repo);
    sessions.set_fixture(fixture(&catalogue()));
    let slot = acpp::server_unit(Build::Cpu);
    let server = prepare(&sessions, "example-tts", "initial", Action::Update).unwrap();
    let voice = prepare(&sessions, "another-voice", "initial", Action::Update).unwrap();
    for plan in [&server, &voice] {
        stage(input.path(), plan);
        plan.import_from_dir(input.path()).unwrap();
    }
    let selected = acpp::program(repo, Build::Cpu).unwrap();
    assert!(selected.managed && !selected.external && selected.ready(repo, Build::Cpu));
    let mut cfg = acpp::config(repo, Vec::new(), Build::Cpu);
    assert!(!cfg.exe.exists());
    let pin = acpp::bind_program(&sessions.pin().unwrap(), Build::Cpu, &mut cfg.exe).unwrap().unwrap();
    assert_eq!(cfg.exe, selected.path);
    let weights = audio8::resolved(repo, &library).unwrap();
    assert!(!audio8::gguf(&library).exists());
    acpp::bind_model(&mut cfg, acpp::AUDIO8, &weights).unwrap();
    assert!(cfg.models.iter().any(|m| m.id == acpp::AUDIO8 && m.path == weights));
    let mut route = crate::components::capabilities::route("audio.cpp", "audio8_tts", acpp::AUDIO8, "tts",
        acpp_server::Mode::Streaming, false);
    route["planned_backend"] = json!("cpu");
    route["requested_backend"] = json!("cpu");
    route["route_id"] = crate::engines::profiles::route_id(&route).into();
    let mut caps = json!({"routes":[route]});
    crate::engines::profiles::packages::publish(repo, &library, &mut caps);
    assert!(caps["routes"][0]["packages"].as_array().is_some_and(|list| list.iter().any(|p|
        p["interface"] == "audio8" && p["unitId"] == "another-voice" && p["installed"] == true)), "{caps}");
    let idle_child = pin.child_pin().unwrap();
    drop(pin);
    let next = prepare(&sessions, "different-host", "successor", Action::Update).unwrap();
    stage(input.path(), &next);
    next.import_from_dir(input.path()).unwrap();
    let status = next.status().unwrap();
    assert_eq!(status.selected.as_deref(), Some(next.generation()));
    assert_eq!(status.in_use, vec![server.generation()]);
    assert!(!status.restart_required);
    assert!(sessions.removal(&["example-tts".into()]).is_err());
    drop(idle_child);
    assert!(next.status().unwrap().in_use.is_empty());
    let path = acpp::program(repo, Build::Cpu).unwrap().path;
    assert_ne!(path, selected.path);
    let loose = acpp::exe(repo, Build::Cpu);
    fs::create_dir_all(loose.parent().unwrap()).unwrap();
    fs::write(&loose, b"do-not-fall-back").unwrap();
    fs::write(&path, b"different-host-SUCCESSOR").unwrap();
    assert!(acpp::program(repo, Build::Cpu).is_err());
    assert!(sessions.pin().unwrap().acquire(slot).is_err());
    let damaged = next.status().unwrap();
    assert!(damaged.damaged && !damaged.verified);
    let repair = prepare(&sessions, "different-host", "successor", Action::Repair).unwrap();
    let member = &repair.receipt.binding.as_ref().unwrap().member;
    fs::write(input.path().join(member), b"bad").unwrap();
    assert!(repair.import_from_dir(input.path()).is_err());
    assert!(acpp::program(repo, Build::Cpu).is_err());
    stage(input.path(), &repair);
    repair.import_from_dir(input.path()).unwrap();
    assert_eq!(acpp::program(repo, Build::Cpu).unwrap().path, path);
    assert_eq!(fs::read(&path).unwrap(), b"different-host-successor");
    assert_eq!(fs::read(&loose).unwrap(), b"do-not-fall-back");
    assert_eq!(audio8::resolved(repo, &library).unwrap(), weights);
    assert_eq!(fs::read(&weights).unwrap(), b"another-voice-initial");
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

/// An actual compatible CPU provider installed into a fresh library. The fixture
/// substitutes only the catalogue trust root; the installer, executable, weights,
/// hardware enumeration, route discovery and both HTTP calls are production code.
#[cfg(all(target_arch = "x86_64", any(target_os = "windows", target_os = "linux")))]
#[test]
fn llama_provider_has_its_own_binary_lease_and_never_aliases_an_audio_engine() {
    let root = tempfile::tempdir().unwrap();
    let input = tempfile::tempdir().unwrap();
    let sessions = Sessions::open(root.path());
    let mut doc = catalogue();
    let name = if cfg!(windows) { "llama-server.exe" } else { "llama-server" };
    let logical = format!("tools/llama-cpu/{name}");
    let provider = &mut doc["units"][1];
    provider["family"] = "analysis".into();
    for release in provider["releases"].as_array_mut().unwrap() {
        release["protocol"] = "llama-server".into();
        release["abi"] = "openai-v1".into();
    }
    for file in &mut doc["files"].as_array_mut().unwrap()[2..4] {
        file["path"] = file["path"].as_str().unwrap().replace(Build::Cpu.folder(), "llama-cpu").into();
        file["marker"] = format!("{}/{name}", file["path"].as_str().unwrap().rsplit_once('/').unwrap().0).into();
        file["contents"][0]["path"] = name.into();
    }
    let plan = |release, action| prepare(&sessions, "different-host", release, action);
    for bad in ["wrong_abi", "other_program", "path_conflict", "backend"] {
        let mut rejected = doc.clone();
        match bad {
            "wrong_abi" => rejected["units"][1]["releases"][0]["abi"] = "openai-v2".into(),
            "other_program" => rejected["files"][2]["contents"][1]["path"] = "another.exe".into(),
            "path_conflict" => rejected["files"][2]["contents"][1]["role"] = "arbitrary".into(),
            _ => rejected["units"][1]["releases"][0]["builds"][0]["backend"] = "vulkan".into(),
        }
        sessions.set_fixture(fixture(&rejected));
        assert!(plan("initial", Action::Update).is_err(), "{bad}");
    }
    sessions.set_fixture(fixture(&doc));
    let a = plan("initial", Action::Update).unwrap();
    let audio = prepare(&sessions, "example-tts", "initial", Action::Update).unwrap();
    for candidate in [&a, &audio] {
        stage(input.path(), candidate);
        candidate.import_from_dir(input.path()).unwrap();
    }
    let current = || sessions.pin().unwrap().acquire("llama-cpu").unwrap();
    let lease = current();
    assert_eq!(fs::read(lease.lookup(&logical).unwrap()).unwrap(), b"different-host-initial");
    assert!(lease.lookup("tools/llama-cpu/other.exe").is_err());
    let b = plan("successor", Action::Update).unwrap();
    stage(input.path(), &b);
    b.import_from_dir(input.path()).unwrap();
    assert_eq!(b.status().unwrap().pending.as_deref(), Some(b.generation()));
    assert_eq!(lease.generation(), current().generation());
    drop(lease);
    sessions.drain(false).unwrap();
    assert_eq!(current().generation(), b.generation());
    plan("initial", Action::Rollback).unwrap().execute(&crate::app::Downloads::open(root.path())).unwrap();
    assert_eq!(current().generation(), a.generation());
    assert_eq!(sessions.pin().unwrap().acquire(acpp::server_unit(Build::Cpu)).unwrap().generation(), audio.generation());
    let path = current().lookup(&logical).unwrap();
    fs::write(&path, b"different-host-INITIAL").unwrap();
    assert!(sessions.pin().unwrap().acquire("llama-cpu").is_err());
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires a local audio.cpp CPU executable + its flat archive and Nemotron 3 Diarization GGUF"]
async fn installed_analysis_cold_select_and_probe() {
    use axum::{body::{Body, to_bytes}, http::Request as HttpRequest};
    use tower::ServiceExt;
    let input = tempfile::tempdir().unwrap();
    let root = tempfile::tempdir().unwrap();
    let repo = root.path();
    let state = crate::AppState::new(repo);
    let sessions = crate::model_storage::sessions(repo);
    assert!(std::env::var_os("SPEECH_STUDIO_AUDIOCPP_SERVER").is_none());
    struct StopServers;
    impl Drop for StopServers {
        fn drop(&mut self) { acpp_server::SERVERS.stop_all(); }
    }
    let _cleanup = StopServers;
    let local = |name| PathBuf::from(std::env::var_os(name).unwrap());
    let cpu = local("SPEECH_TEST_ACPP_CPU");
    let archive = local("SPEECH_TEST_ACPP_ARCHIVE");
    let model = local("SPEECH_TEST_DIAR_GGUF");
    let mut doc = catalogue();
    doc["units"].as_array_mut().unwrap().truncate(1);
    doc["units"][0]["releases"].as_array_mut().unwrap().truncate(1);
    doc["files"].as_array_mut().unwrap().truncate(1);
    let provider = &mut doc["files"][0];
    provider["bytes"] = json!(archive.metadata().unwrap().len());
    provider["sha256"] = json!(digest(&fs::read(&archive).unwrap()));
    provider["contents"].as_array_mut().unwrap().truncate(1);
    let program = &mut provider["contents"][0];
    program["bytes"] = json!(cpu.metadata().unwrap().len());
    program["sha256"] = json!(digest(&fs::read(&cpu).unwrap()));
    let source: Value = serde_json::from_str(include_str!(
        "../../../../../distribution/components-src/profiles/analysis/delta_nemo_diar.json"
    )).unwrap();
    doc["units"].as_array_mut().unwrap().push(source["units"][0].clone());
    doc["files"].as_array_mut().unwrap().push(source["files"][0].clone());
    sessions.set_fixture(fixture(&doc));
    let add = |plan: Plan, file: &std::path::Path| {
        assert_eq!(plan.receipt.files.len(), 1);
        let to = input.path().join(&plan.receipt.files[0].path);
        fs::create_dir_all(to.parent().unwrap()).unwrap();
        fs::copy(file, &to).unwrap();
        plan.import_from_dir(input.path()).unwrap();
        assert!(plan.status().unwrap().verified);
    };
    add(prepare(&sessions, "example-tts", "initial", Action::Update).unwrap(), &cpu);
    let name = "nemotron_3_diar_q8_0";
    let release = &source["units"][0]["releases"][0]["release_id"];
    add(sessions.prepare(Request {
        unit_id: name.into(), release_id: release.as_str().unwrap().into(), variant: "q8_0".into(),
        action: Action::Update, digest: sessions.catalogue().digest(), offline: true,
    }).unwrap(), &model);
    let program = acpp::program(repo, Build::Cpu).unwrap();
    assert!(program.managed && !program.external && program.ready(repo, Build::Cpu));
    let library = &state.models_root;
    fs::write(library.join("active.json"), br#"{"local_backend":"cpu","diar_backend":"cpu"}"#).unwrap();
    let settings = crate::engines::models::try_load_selection(library).unwrap();
    let _hardware = crate::engines::hw::refresh_local_inventory();
    let inspect = || async {
        let caps = crate::app::capabilities_api::engine_capabilities(&state, settings.clone()).await;
        let candidates: Vec<_> = caps["routes"].as_array().unwrap().iter()
            .filter(|row| row["model"] == name).collect();
        assert_eq!(candidates.len(), 1, "discovery: {}", caps["reason"]);
        candidates[0].clone()
    };
    let row = inspect().await;
    assert_eq!(row["canActivate"], true, "{row}");
    assert_eq!(row["reason"], "not_running");
    assert_ne!(row["usable"], true);
    assert_eq!(row["packages"][0]["unitSelected"], true);
    assert_eq!(row["packages"][0]["selected"], false);
    let router = crate::build_router(state.clone());
    let post = |body: Value| {
        let app = router.clone();
        async move {
            let response = app.oneshot(HttpRequest::post("/engine/select").header("host", "127.0.0.1:8797")
                .header("content-type", "application/json").body(Body::from(body.to_string())).unwrap()).await.unwrap();
            let status = response.status();
            let bytes = to_bytes(response.into_body(), 256 * 1024).await.unwrap();
            assert!(status.is_success(), "{body} -> {status}: {}", String::from_utf8_lossy(&bytes));
            serde_json::from_slice::<Value>(&bytes).unwrap()
        }
    };
    let mut choice = json!({"route_id":row["route_id"],"targetId":row["requestedTargetId"],
        "release_id":release,"session":{},"request":{}});
    let mut plan = choice.clone();
    plan["mode"] = "plan".into();
    let receipt = post(plan).await;
    assert!(receipt["planId"].is_string(), "{receipt}");
    assert_eq!(receipt["generation"], row["generation"]);
    assert_eq!(receipt["revision"], row["revision"]);
    assert_eq!(receipt["plannedTargetId"], row["plannedTargetId"]);
    choice["planId"] = receipt["planId"].clone();
    choice["revision"] = receipt["revision"].clone();
    let applied = post(choice).await;
    assert_eq!(applied["selected"], true, "{applied}");
    let ready = inspect().await;
    assert_eq!(ready["profile_slug"], "delta_nemo_diar", "{ready}");
    assert_eq!(ready["selectable"], true);
    assert_eq!(ready["packages"][0]["selected"], true);
    assert_eq!(ready["runningReleaseId"], release.clone());
    assert_eq!(ready["profile_params"]["session"]["latency_profile"]["enum"][0], "very_high");
    assert_eq!(ready["profile_params"]["request"]["speaker_threshold"]["type"], "number");
    acpp_server::SERVERS.stop_all();
}
