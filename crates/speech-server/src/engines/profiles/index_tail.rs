use super::slots::{Cancel, Check, Handler, Registration, Route, Session, Tts, Unit};
use super::{Fields, Parameter, ProfileSelection};
use acpp_server::{Mode, SpeechRequest, VoiceRef};
use serde_json::{json, Value};

pub(crate) const MODEL: &str = "index_tts2";
pub(crate) const PACKAGE: &str = "index_tts2_q8_0";
pub(crate) const MEMBER: &str = "models/IndexTTS2-GGUF/index-tts2-q8_0.gguf";
pub(super) const TRIM: &str = "trim_tail_noise";

pub(crate) fn entry(path: &std::path::Path) -> acpp_server::ModelEntry {
    acpp_server::ModelEntry {
        id: MODEL.into(), family: MODEL.into(), task: "tts".into(), mode: Mode::Offline,
        path: path.into(), load_options: Default::default(), session_options: Default::default(),
        default_request_options: Default::default(), output_rate: None, busy_timeout_ms: None,
    }
}

pub(super) fn route() -> Value {
    let mut row = crate::components::capabilities::route("audio.cpp", MODEL, MODEL, "tts", Mode::Offline, false);
    row["reason"] = "missing_release".into();
    row["packages"] = json!([]);
    row
}

pub(super) fn register() -> Vec<Registration> {
    vec![Registration {
        route: Route { engine: "audio.cpp", family: MODEL, model: MODEL, task: "tts", mode: Mode::Offline },
        unit: Unit::Model {
            id: PACKAGE, variant: "q8_0",
            files: &[("weights", "IndexTTS2-GGUF/index-tts2-q8_0.gguf")],
        },
        protocol: MODEL,
        abi: "gguf",
        verify,
        handler: Handler::Tts(|snapshot, _| {
            snapshot.selection.checked(Some(MODEL))?;
            Ok(Box::new(IndexTail))
        }),
    }]
}

fn verify(row: &Value) -> Check<()> {
    let packages = row["packages"].as_array().ok_or("missing_release")?;
    let mut selected = packages.iter().filter(|p| p["selected"] == true);
    let package = selected.next().ok_or("missing_release")?;
    if selected.next().is_some() || package["unitId"] != PACKAGE || package["variant"] != "q8_0"
        || package["installed"] != true || package["restartRequired"] == true
        || package["protocol"] != MODEL || package["abi"] != "gguf"
        || package["files"].as_array().is_none_or(|files| files.len() != 1
            || files[0]["role"] != "weights" || files[0]["missing"] != false)
    {
        return Err("package_incompatible");
    }
    if ["route_id", "release_id", "generation", "files", "revision"].iter().any(|&k| package[k] != row[k])
        || row["runningReleaseId"] != row["release_id"] || package["targetId"] != row["plannedTargetId"]
    {
        return Err("generation_changed");
    }
    if row["request_params"].as_array().is_none_or(|params| !params.iter().any(|p| p == TRIM)) {
        return Err("missing_contract");
    }
    Ok(())
}

/// The IndexTTS2 route is offline. Keep the server's WAV rate and every sample;
/// Audio8's 44.1 kHz codec-tail removal does not apply to this model.
pub(super) fn request_wav(endpoint: &str, request: &SpeechRequest,
    cancelled: &std::sync::atomic::AtomicBool) -> Result<(Vec<f32>, u32), String>
{
    if request.model != MODEL { return Err("route_changed".into()); }
    let body = acpp_server::Server::speech_wav_body(request);
    crate::engines::acpp::request_wav_rate(endpoint, &body,
        request.stall, cancelled)
}

/// A selection probe only observes the pinned local model and its advertised contract.
pub(super) fn probe(root: &std::path::Path, library: &std::path::Path, build: acpp_server::asset::Build,
    job: &crate::app::component_sessions::JobSnapshot, expected: &std::path::Path) -> Check<()>
{
    use std::sync::atomic::AtomicBool;
    if !job.belongs_to(root, library) { return Err("selection_changed"); }
    let lease = job.acquire(PACKAGE).map_err(|_| "package_not_selected")?;
    let path = lease.lookup(MEMBER).map_err(|_| "artifact_missing")?;
    if path != expected { return Err("generation_changed"); }
    let expected_entry = entry(&path);
    let stop = AtomicBool::new(false);
    let opened = crate::engines::acpp::PROFILE_ENTRY.sync_scope(expected_entry.clone(), ||
        crate::engines::acpp::open_device(root, library, build, MODEL, job, &stop));
    let device = opened.map_err(|_| "server_unavailable")?;
    let server = device.server.clone();
    let result = (|| {
        let config = crate::engines::acpp::instance_config(&server).map_err(|_| "generation_changed")?;
        let mut observed = json!({});
        crate::components::capabilities::check_speech(&config, &expected_entry, &mut observed, build, &stop)
            .map_err(|_| "probe_failed")?;
        if observed["request_params"].as_array().is_none_or(|params| !params.iter().any(|p| p == TRIM)) {
            return Err("missing_contract");
        }
        lease.confirm(lease.generation(), true).map_err(|_| "generation_changed")?;
        Ok(())
    })();
    drop(device);
    crate::engines::acpp::DeviceSession::release_probe(&server, MODEL).map_err(|_| "busy")?;
    result
}

pub(crate) struct Model {
    profile: super::synthesis::Session,
    handler: std::sync::Mutex<Option<Box<dyn Session<Tts>>>>,
    connection: crate::engines::acpp::SpeechServer,
    cancel: std::sync::Mutex<std::sync::Arc<std::sync::atomic::AtomicBool>>,
}

impl Model {
    pub(crate) fn load(root: &std::path::Path, library: &std::path::Path,
        profile: super::synthesis::Session) -> Result<Self, String>
    {
        let connection = crate::engines::acpp::SpeechServer::load_index(root, library, &profile)?;
        Ok(Self { profile, handler: Default::default(), connection,
            cancel: std::sync::Mutex::new(std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false))) })
    }

    pub(crate) fn backend(&self) -> acpp_server::Backend { self.connection.backend() }

    pub(crate) fn cancel(&self) {
        self.cancel.lock().unwrap_or_else(|e| e.into_inner()).store(true, std::sync::atomic::Ordering::SeqCst);
    }

    pub(crate) fn speak(&self, text: &str, lang: &str, reference: &std::path::Path,
        selection: &ProfileSelection) -> Result<(Vec<f32>, u32), String>
    {
        use std::sync::{Arc, atomic::{AtomicBool, Ordering}};
        let token = Arc::new(AtomicBool::new(false));
        *self.cancel.lock().unwrap_or_else(|e| e.into_inner()) = token.clone();
        let held = crate::engines::acpp::one_at_a_time_or_cancel(
            crate::engines::acpp::backend_key(self.backend()), &token)?;
        crate::engines::tts_host::admitted()?;
        let server = self.connection.refresh_profile(&held, &token, &self.profile)?;
        let mut handler = self.handler.lock().map_err(|_| "session_unavailable")?;
        let request = SpeechRequest {
            model: MODEL.into(), input: text.into(), language: Some(lang.into()),
            voice_ref: Some(VoiceRef::Path(reference.to_owned())), reference_text: None,
            options: Default::default(), stall: std::time::Duration::from_secs(120),
        };
        let request = self.profile.request(server.config(), selection, &token, &mut handler, request)?;
        crate::engines::acpp::speech_session(&server, MODEL)?;
        if token.load(Ordering::SeqCst) { return Err(crate::jobs::CANCELLED.into()); }
        let result = request_wav(&server.speech_wav_endpoint(), &request, &token)?;
        if token.load(Ordering::SeqCst) { return Err(crate::jobs::CANCELLED.into()); }
        self.profile.verify()?;
        Ok(result)
    }
}

impl Drop for Model {
    fn drop(&mut self) { crate::engines::acpp::defer_unload(self.connection.current(), &[MODEL]); }
}

struct IndexTail;

impl Session<Tts> for IndexTail {
    fn process(&mut self, (mut request, fields): (SpeechRequest, Fields), cancelled: Cancel<'_>) -> Check<SpeechRequest> {
        if cancelled() { return Err("cancelled"); }
        if request.model != MODEL { return Err("route_changed"); }
        if !matches!(request.language.as_deref(), Some("zh" | "en")) {
            return Err("unsupported_language");
        }
        if !matches!(&request.voice_ref, Some(VoiceRef::Path(path)) if path.is_file()) {
            return Err("reference_missing");
        }
        if fields.keys().any(|key| key != TRIM) { return Err("unknown_request_parameter"); }
        request.options.remove(TRIM);
        match fields.get(TRIM) {
            Some(Parameter::Flag(enabled)) => { request.options.insert(TRIM.into(), json!(enabled)); }
            Some(_) => return Err("invalid_parameter"),
            None => {}
        }
        Ok(request)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engines::profiles::{self, slots, ProfileSelection};
    use std::time::Duration;

    fn fixture() -> (Value, ProfileSelection) {
        let mut row = route();
        row["planned_backend"] = "cpu".into();
        row["backend"] = "cpu".into();
        for key in ["installed", "available", "running", "usable"] {
            row[key] = true.into();
        }
        row["reason"] = Value::Null;
        row["generation"] = "first".into();
        row["release_id"] = "fixture".into();
        row["runningReleaseId"] = "fixture".into();
        row["protocol"] = MODEL.into();
        row["abi"] = "gguf".into();
        row["files"] = json!([{"role":"weights","missing":false}]);
        row["request_params"] = json!([TRIM]);
        row["packages"] = json!([{
            "unitId":PACKAGE,"variant":"q8_0","installed":true,"selected":true,
            "protocol":MODEL,"abi":"gguf","files":row["files"],"release_id":"fixture",
            "route_id":profiles::route_id(&row),"generation":"first"
        }]);
        profiles::describe(std::slice::from_mut(&mut row));
        let choice = serde_json::from_value(json!({"route_id":row["route_id"]})).unwrap();
        (row, choice)
    }

    fn provider() -> Value {
        serde_json::from_str(include_str!("../../../../../distribution/components-src/profiles/audio/index_tail.json")).unwrap()
    }

    fn catalogue(source: &Value) -> Result<speech_setup::package_catalogue::Catalogue, speech_setup::package_catalogue::Error> {
        let doc = json!({"format":source["format"],"files":source["files"],"units":source["units"]});
        speech_setup::package_catalogue::parse(&serde_json::to_vec(&doc).unwrap())
    }

    #[test]
    fn actual_weights_provider_resolves_the_pinned_release() {
        use acpp_server::asset::Build;
        use crate::components::packages::Snapshot;
        use std::collections::BTreeMap;
        let source = provider();
        let revision = "0dc9c9307387635eb7731ae879671026c6994824";
        assert_eq!(source["stages"], json!(["tts"]));
        assert_eq!(source["extensions"], json!([PACKAGE]));
        assert_eq!(source["bindings"], json!([]));
        assert_eq!(slots::models("audio").filter(|(id, _)| *id == PACKAGE).count(), 1);
        for backend in [Build::Cpu, Build::Vulkan] {
            let snapshot = Snapshot::fixture(catalogue(&source).unwrap());
            let selection = snapshot.resolve(backend, &[PACKAGE.into()],
                &BTreeMap::from([(PACKAGE.into(), revision.into())]), Default::default()).unwrap();
            assert_eq!(selection.choices()[0].release_id, revision);
            let [file] = selection.files() else { panic!("expected the registered weights") };
            assert_eq!(file.role, "weights");
            assert_eq!(file.path, "IndexTTS2-GGUF/index-tts2-q8_0.gguf");
            assert_eq!(file.file_id, "index-tts2-q8_0-weights");
            assert_eq!(file.bytes, 3_633_895_968);
            assert_eq!(file.sha256, "a56e09f49fd39a894dfe1b065ab94884e9ed3515a92f75aff06fb6e6714b6b2c");
            assert_eq!(file.url, format!("https://huggingface.co/audio-cpp/audio.cpp-gguf/resolve/{revision}/{}", file.path));
            let proof = source["proofs"].as_array().unwrap().iter().find(|p| p["file_id"] == file.file_id).unwrap();
            assert_eq!(proof["url"], file.url); assert_eq!(proof["bytes"], file.bytes);
            assert_eq!(proof["sha256"], file.sha256); assert_eq!(proof["marker"], file.path);
        }
        let unit = source["units"].as_array().unwrap().iter().position(|u| u["unit_id"] == PACKAGE).unwrap();
        let release = source["units"][unit]["releases"].as_array().unwrap().iter()
            .position(|r| r["release_id"] == revision).unwrap();
        let file = source["files"].as_array().unwrap().iter()
            .position(|f| f["file_id"] == "index-tts2-q8_0-weights").unwrap();
        for (pointer, value) in [
            (format!("/units/{unit}/releases/{release}/builds/0/roles"), json!([])),
            (format!("/files/{file}/path"), json!("IndexTTS2-GGUF/stubs/index-tts2-q8_0.gguf")),
            (format!("/files/{file}/role"), json!("other")),
            (format!("/units/{unit}/releases/{release}/protocol"), json!("audio8")),
        ] {
            let mut bad = source.clone(); *bad.pointer_mut(&pointer).unwrap() = value;
            if pointer == format!("/files/{file}/path") { bad["files"][file]["marker"] = bad["files"][file]["path"].clone(); }
            if let Ok(doc) = catalogue(&bad) {
                assert!(Snapshot::fixture(doc).resolve(Build::Cpu, &[PACKAGE.into()],
                    &BTreeMap::from([(PACKAGE.into(), revision.into())]), Default::default()).is_err(), "{pointer}");
            }
        }
    }

    #[test]
    fn offline_import_checks_weights_and_preserves_source() {
        use crate::app::component_sessions::{Action, Request, Sessions};
        use crate::components::packages::Snapshot;
        use sha2::{Digest, Sha256};
        let root = tempfile::tempdir().unwrap();
        let input = tempfile::tempdir().unwrap();
        let sessions = Sessions::open(root.path());
        let mut source = provider();
        let bytes = b"synthetic weights";
        assert_eq!(bytes.len(), b"synthetix weights".len());
        let hash: String = Sha256::digest(bytes).iter().map(|b| format!("{b:02x}")).collect();
        let file = source["files"].as_array().unwrap().iter()
            .position(|f| f["file_id"] == "index-tts2-q8_0-weights").unwrap();
        source["files"][file]["bytes"] = json!(bytes.len());
        source["files"][file]["sha256"] = json!(hash);
        sessions.set_fixture(Snapshot::fixture(catalogue(&source).unwrap()));
        let plan = || sessions.prepare(Request { unit_id: PACKAGE.into(),
            release_id: "0dc9c9307387635eb7731ae879671026c6994824".into(), variant: "q8_0".into(),
            digest: sessions.catalogue().digest(), action: Action::Update, offline: true }).unwrap();
        let weights = input.path().join(MEMBER);
        std::fs::create_dir_all(weights.parent().unwrap()).unwrap();
        std::fs::write(&weights, b"synthetix weights").unwrap();
        assert!(plan().import_from_dir(input.path()).is_err());
        assert!(sessions.pin().unwrap().acquire(PACKAGE).is_err());
        std::fs::write(&weights, bytes).unwrap();
        plan().import_from_dir(input.path()).unwrap();
        let lease = sessions.pin().unwrap().acquire(PACKAGE).unwrap();
        let installed = lease.lookup(MEMBER).unwrap();
        assert_eq!(std::fs::read(&installed).unwrap(), bytes);
        assert_eq!(std::fs::read(&weights).unwrap(), bytes);
        drop(lease);
        std::fs::write(&installed, b"synthetix weights").unwrap();
        assert!(sessions.pin().unwrap().acquire(PACKAGE).is_err());
    }

    #[test]
    fn scoped_requests_share_loader_without_carrying_tail_state() {
        let (row, mut choice) = fixture();
        assert_eq!(row["profile_slug"], "index_tail");
        assert_eq!(row["profile_stage"], "tts");
        let key = choice.model_key(MODEL).unwrap();
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("reader.wav");
        crate::audio::wavio::write_mono_f32(&path, &[0.2; 1600], 16000).unwrap();
        let mut request = SpeechRequest {
            model: MODEL.into(), input: "Sing.".into(), language: Some("en".into()),
            voice_ref: Some(VoiceRef::Path(path.clone())), reference_text: None,
            options: Default::default(), stall: Duration::from_secs(2),
        };
        let routes = [row];
        let bound = slots::resolve::<Tts>("index_tail", &routes, &choice, None).unwrap().unwrap();
        let mut handler = bound.open(&|| false).unwrap();
        for flag in [true, false, true] {
            choice.request.insert(TRIM.into(), Parameter::Flag(flag));
            let saved: ProfileSelection = serde_json::from_value(json!(choice)).unwrap();
            assert_eq!(saved.model_key(MODEL).unwrap(), key);
            let bound = slots::resolve::<Tts>("index_tail", &routes, &saved, None).unwrap().unwrap();
            let fields = bound.selection().request.clone();
            let input = if flag { "Sing.".to_string() } else { "Sing along. ".repeat(80) };
            request.input.clone_from(&input);
            request = handler.process((request, fields), &|| false).unwrap();
            assert_eq!(request.input, input);
            assert_eq!(json!(request.options), json!({"trim_tail_noise":flag}));
        }
        assert_eq!(handler.process((request.clone(), Fields::new()), &|| true).err(), Some("cancelled"));
        request = handler.process((request, Fields::new()), &|| false).unwrap();
        assert!(request.options.is_empty());
        request.language = Some("ru".into());
        assert_eq!(handler.process((request.clone(), Fields::new()), &|| false).err(), Some("unsupported_language"));
        request.language = Some("zh".into());
        std::fs::remove_file(path).unwrap();
        assert_eq!(handler.process((request, Fields::new()), &|| false).err(), Some("reference_missing"));
    }

    #[test]
    fn selected_profile_reaches_the_http_serializer_without_losing_false() {
        let (row, mut selection) = fixture();
        let dir = tempfile::tempdir().unwrap();
        let reference = dir.path().join("reader.wav");
        crate::audio::wavio::write_mono_f32(&reference, &[0.2; 1600], 16000).unwrap();
        let request = SpeechRequest {
            model: MODEL.into(), input: "Hello".into(), language: Some("en".into()),
            voice_ref: Some(VoiceRef::Path(reference.clone())), reference_text: None,
            options: Default::default(), stall: Duration::from_secs(2),
        };
        for flag in [Some(true), Some(false), None] {
            selection.request.clear();
            if let Some(flag) = flag { selection.request.insert(TRIM.into(), Parameter::Flag(flag)); }
            let bound = slots::resolve::<Tts>("index_tail", std::slice::from_ref(&row), &selection, None)
                .unwrap().unwrap();
            let mut handler = bound.open(&|| false).unwrap();
            let output = handler.process((request.clone(), bound.selection().request.clone()), &|| false).unwrap();
            let serialized = serde_json::to_vec(&acpp_server::Server::speech_wav_body(&output)).unwrap();
            let body: Value = serde_json::from_slice(&serialized).unwrap();
            assert_eq!(body["model"], MODEL);
            assert_eq!(body["language"], "en");
            assert_eq!(body["response_format"], "wav");
            assert!(body.get("stream_format").is_none());
            assert_eq!(body["voice_ref"]["path"], reference.to_string_lossy().as_ref());
            match flag {
                Some(value) => assert_eq!(body["options"][TRIM], json!(value)),
                None => assert!(body.get("options").is_none()),
            }
            assert_eq!(handler.process((request.clone(), bound.selection().request.clone()), &|| true).err(),
                Some("cancelled"));
        }
    }

    #[test]
    fn admitted_profile_probes_then_sends_offline_wav_with_exact_flag() {
        use acpp_server::asset::Build;
        use std::{fs, io::Write, net::TcpListener, sync::atomic::AtomicBool};
        let dir = tempfile::tempdir().unwrap();
        let reference = dir.path().join("reference.wav");
        crate::audio::wavio::write_mono_f32(&reference, &[0.2; 1600], 16000).unwrap();
        let weights = dir.path().join("index.gguf");
        fs::write(&weights, b"synthetic fixture, not model weights").unwrap();
        let (mut row, mut selection) = fixture();
        row["reason"] = "not_running".into(); row["running"] = false.into(); row["usable"] = false.into();
        row["backend"] = Value::Null; row["runningReleaseId"] = Value::Null;
        let session = profiles::synthesis::Session::admit(dir.path(), dir.path(), weights, Build::Cpu,
            "first", row, &selection).unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}/v1/audio/speech", listener.local_addr().unwrap());
        let config = crate::engines::acpp::config(dir.path(), vec![session.entry()], Build::Cpu);
        fs::create_dir_all(&config.data_dir).unwrap();
        fs::write(config.config_path(), json!({"host":"127.0.0.1", "port":listener.local_addr().unwrap().port(),
            "backend":"cpu", "device":0, "models":config.models}).to_string()).unwrap();
        std::thread::scope(|scope| {
            // receive has a five-second deadline, including when the caller fails before a request.
            scope.spawn(|| {
                for flag in [true, false] {
                    for body in [json!({"backend":"cpu","status":"ok"}),
                        json!({"data":[{"id":MODEL,"family":MODEL,"task":"tts","mode":"offline","params":[{"name":TRIM}]}]})] {
                        let (mut socket, _, _) = crate::engines::acpp::tests::receive(&listener);
                        let text = body.to_string();
                        write!(socket, "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n{text}", text.len()).unwrap();
                    }
                    let (mut socket, route, bytes) = crate::engines::acpp::tests::receive(&listener);
                    assert!(route.contains("/v1/audio/speech"), "{route}");
                    let body: Value = serde_json::from_slice(&bytes).unwrap();
                    assert_eq!(body["model"], MODEL);
                    assert_eq!(body["response_format"], "wav");
                    assert!(body.get("stream_format").is_none());
                    assert_eq!(body["options"][TRIM], flag);
                    let wav = crate::audio::wavio::encode_wav(&[0.2; 100], 24000, 1);
                    write!(socket, "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n", wav.len()).unwrap();
                    socket.write_all(&wav).unwrap();
                }
            });
            let cancelled = AtomicBool::new(false);
            let mut handler = None;
            for flag in [true, false] {
                selection.request.insert(TRIM.into(), Parameter::Flag(flag));
                let input = SpeechRequest { model: MODEL.into(), input: "Hello".into(), language: Some("en".into()),
                    voice_ref: Some(VoiceRef::Path(reference.clone())), reference_text: None,
                    options: Default::default(), stall: Duration::from_secs(5) };
                let request = session.request(&config, &selection, &cancelled, &mut handler, input).unwrap();
                let (samples, rate) = request_wav(&base, &request, &cancelled).unwrap();
                assert_eq!(rate, 24000);
                assert_eq!(samples.len(), 100);
            }
            cancelled.store(true, std::sync::atomic::Ordering::SeqCst);
            let req = SpeechRequest { model: MODEL.into(), input: "Hello".into(), language: Some("en".into()),
                voice_ref: Some(VoiceRef::Path(reference.clone())), reference_text: None,
                options: Default::default(), stall: Duration::from_secs(5) };
            assert!(request_wav(&base, &req, &cancelled).is_err());
        });
    }

    #[test]
    fn activation_requires_the_probed_unit_generation_target_and_contract() {
        let (mut row, mut selection) = fixture();
        row["canActivate"] = true.into();
        row["requestedTargetId"] = "cpu-card".into();
        row["plannedTargetId"] = "cpu-card".into();
        row["runningTargetId"] = "cpu-card".into();
        row["revision"] = "rev".into();
        row["targets"] = json!([{"targetId":"cpu-card", "kind":"cpu", "backend":"cpu",
            "capability":"tts", "state":"ready", "reason":null}]);
        row["packages"][0]["selected"] = false.into();
        row["packages"][0]["unitSelected"] = true.into();
        row["packages"][0]["restartRequired"] = false.into();
        row["packages"][0]["targetId"] = "cpu-card".into();
        row["packages"][0]["revision"] = "rev".into();
        selection.target_id = Some("cpu-card".into());
        assert!(profiles::resolve(std::slice::from_ref(&row), &selection, None).is_err());
        assert!(profiles::resolve_activation(std::slice::from_ref(&row), &selection).is_ok());
        for (field, value) in [("generation", json!("other")), ("targetId", json!("other")),
            ("revision", json!("other")), ("release_id", json!("other"))] {
            let mut changed = row.clone(); changed["packages"][0][field] = value;
            assert!(profiles::resolve_activation(&[changed], &selection).is_err(), "{field}");
        }
        let mut no_contract = row.clone(); no_contract["request_params"] = json!([]);
        assert!(profiles::resolve_activation(&[no_contract], &selection).is_err());
        let mut not_running = row; not_running["running"] = false.into();
        assert!(profiles::resolve_activation(&[not_running], &selection).is_err());
    }

    #[test]
    fn offline_rejects_foreign_model_and_cancelled_before_transport() {
        use std::sync::atomic::AtomicBool;
        let mut request = SpeechRequest { model: "other".into(), input: "Hello".into(),
            language: Some("en".into()), voice_ref: None, reference_text: None,
            options: Default::default(), stall: Duration::from_millis(1) };
        let stop = AtomicBool::new(false);
        assert_eq!(request_wav("http://127.0.0.1:1/v1/audio/speech", &request, &stop).unwrap_err(), "route_changed");
        request.model = MODEL.into();
        stop.store(true, std::sync::atomic::Ordering::SeqCst);
        assert_eq!(request_wav("http://127.0.0.1:1/v1/audio/speech", &request, &stop).unwrap_err(), crate::jobs::CANCELLED);
    }

    #[test]
    fn missing_profile_does_not_start_or_modify_project() {
        let dir = tempfile::tempdir().unwrap();
        let project = dir.path().join("project.json");
        std::fs::write(&project, b"untouched project").unwrap();
        let host = crate::engines::tts_host::HostSnapshot::capture(dir.path(), MODEL, None)
            .unwrap().expect("registered index engine");
        assert_eq!(host.bind(dir.path(), MODEL, None).err().as_deref(), Some("profile_required"));
        assert_eq!(std::fs::read(project).unwrap(), b"untouched project");
    }

    #[test]
    fn offline_server_errors_are_not_audio() {
        use std::{io::Write, net::TcpListener, sync::atomic::AtomicBool};
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}/v1/audio/speech", listener.local_addr().unwrap());
        std::thread::scope(|scope| {
            scope.spawn(|| {
                let (mut socket, _, _) = crate::engines::acpp::tests::receive(&listener);
                let text = r#"{"error":{"message":"synthetic failure"}}"#;
                write!(socket, "HTTP/1.1 400 Bad Request\r\nContent-Length: {}\r\n\r\n{text}", text.len()).unwrap();
            });
            let request = SpeechRequest { model: MODEL.into(), input: "Hello".into(), language: Some("en".into()),
                voice_ref: None, reference_text: None, options: Default::default(), stall: Duration::from_secs(5) };
            let error = request_wav(&base, &request, &AtomicBool::new(false)).unwrap_err();
            assert!(error.contains("400") && error.contains("synthetic failure"), "{error}");
        });
    }

    #[test]
    fn reopening_keeps_project_role_and_block_requests_separate() {
        use crate::engines::tts_host::Params;
        let (_, mut choice) = fixture();
        let mut project = crate::speech::from_text("Book", "Sing.", "Reader");
        project.settings.engine = MODEL.into();
        project.settings.one_voice = false;
        project.settings.params.model_profile = Some(choice.clone());
        let block = &mut project.chapters[0].blocks[0];
        choice.request.insert(TRIM.into(), Parameter::Flag(true));
        project.cast_params.insert(block.speaker.clone(), Params {
            model_profile: Some(choice.clone()), ..Default::default()
        });
        choice.request.insert(TRIM.into(), Parameter::Flag(false));
        block.params = Some(Params { model_profile: Some(choice.clone()), ..Default::default() });
        let mut opened: crate::speech::SpeechProject = serde_json::from_value(json!(project)).unwrap();
        let mut block = opened.chapters[0].blocks[0].clone();
        assert_eq!(opened.params_of(&block).model_profile, Some(choice));
        block.params = None;
        assert_eq!(opened.params_of(&block).model_profile.unwrap().request[TRIM], Parameter::Flag(true));
        opened.settings.one_voice = true;
        assert!(opened.params_of(&block).model_profile.unwrap().request.is_empty());
    }

    #[test]
    fn missing_release_never_loads_audio8() {
        let mut row = route();
        row["planned_backend"] = "cpu".into();
        profiles::describe(std::slice::from_mut(&mut row));
        assert!(row["release_id"].is_null());
        assert_eq!(row["selection_reason"], "missing_release");
        assert_eq!(row["selectable"], false);
        let choice = serde_json::from_value(json!({"route_id":row["route_id"]})).unwrap();
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(profiles::synthesis::Session::capture(dir.path(), dir.path(), MODEL, &choice)
            .unwrap_err(), "missing_release");
    }

    #[test]
    fn rejects_wrong_scope_type_contract_and_stale_identity() {
        let (row, mut choice) = fixture();
        choice.session.insert(TRIM.into(), Parameter::Flag(true));
        assert_eq!(choice.checked(Some(MODEL)).err(), Some("unknown_session_parameter"));
        choice.session.clear();
        choice.request.insert(TRIM.into(), Parameter::Integer(1));
        assert_eq!(choice.checked(Some(MODEL)).err(), Some("invalid_parameter"));
        choice.request.clear();
        let previous = profiles::resolve(std::slice::from_ref(&row), &choice, None).unwrap();
        for field in ["task", "model", "release_id", "generation", "runningReleaseId"] {
            let mut changed = row.clone();
            changed[field] = "foreign".into();
            assert!(slots::resolve::<Tts>("index_tail", &[changed], &choice, Some(&previous)).is_err());
        }
        for field in ["unitId", "variant", "targetId", "release_id"] {
            let mut changed = row.clone();
            changed["packages"][0][field] = "other".into();
            assert!(profiles::resolve(&[changed], &choice, None).is_err());
        }
        let mut missing = row;
        missing["request_params"] = json!([]);
        assert_eq!(profiles::resolve(&[missing], &choice, None).err(), Some("missing_contract"));
    }
}
