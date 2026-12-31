use super::{slots, ProfileSelection, ProfileSnapshot};
use crate::components::capabilities;
use crate::engines::{acpp, models};
use acpp_server::{asset::Build, ModelEntry, ServerConfig, SpeechRequest};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;

// Output-only SSE cannot implement this input contract. The transport owns the
// request until finish drains the last PCM or cancel retires the attempt.
#[cfg(speech_profile = "voxtream")]
pub(super) trait WordChannel {
    fn submit(&mut self, word: &str, pcm: &mut dyn FnMut(&[f32]) -> slots::Check<()>) -> slots::Check<()>;
    fn finish(&mut self, pcm: &mut dyn FnMut(&[f32]) -> slots::Check<()>) -> slots::Check<()>;
    fn cancel(&mut self);
}

#[cfg(speech_profile = "voxtream")]
pub(super) fn stream_words<C: WordChannel>(
    session: &mut dyn slots::Session<slots::Tts>, request: SpeechRequest, fields: super::Fields,
    permitted: bool, cancelled: slots::Cancel<'_>,
    open: impl FnOnce(&SpeechRequest) -> slots::Check<C>,
    mut emit: impl FnMut(&[f32]),
) -> slots::Check<usize> {
    if !permitted { return Err("permission_required"); }
    let request = session.process((request, fields), cancelled)?;
    if cancelled() { return Err("cancelled"); }
    let mut channel = open(&request)?;
    let mut samples = 0;
    let failure = std::cell::Cell::new(None);
    let mut pcm = |chunk: &[f32]| {
        if let Some(reason) = failure.get() { return Err(reason); }
        if cancelled() { failure.set(Some("cancelled")); }
        else if chunk.is_empty() || chunk.iter().any(|s| !s.is_finite()) {
            failure.set(Some("invalid_frame"));
        } else {
            emit(chunk);
            samples += chunk.len();
            if cancelled() { failure.set(Some("cancelled")); }
        }
        failure.get().map_or(Ok(()), Err)
    };
    let result = (|| {
        let mut submit = |word: &str| {
            if cancelled() { return Err("cancelled"); }
            channel.submit(word, &mut pcm)?;
            failure.get().map_or(Ok(()), Err)
        };
        if request.language.as_deref() == Some("ru") {
            let phones = request.options.get("phonemes").and_then(Value::as_array).ok_or("missing_contract")?;
            if phones.len() != request.input.split_whitespace().count() { return Err("invalid_phonemes"); }
            for word in phones { submit(word.as_str().ok_or("invalid_phonemes")?)?; }
        } else {
            for word in request.input.split_whitespace() { submit(word)?; }
        }
        if cancelled() { return Err("cancelled"); }
        channel.finish(&mut pcm)
    })();
    let result = if cancelled() { Err("cancelled") }
        else if let Some(reason) = failure.get() { Err(reason) }
        else { result };
    if let Err(reason) = result {
        channel.cancel();
        return Err(reason);
    }
    if samples == 0 { return Err("empty_audio"); }
    Ok(samples)
}

#[cfg(speech_profile = "neutts")]
pub(crate) const NEUTTS: &str = super::neutts::MODEL;

#[cfg(speech_profile = "neutts")]
pub(crate) use super::neutts::check_audio as check_neutts_audio;

pub(crate) fn check_release(row: &Value) -> Result<(), &'static str> {
    #[cfg(speech_profile = "neutts")]
    if slots::speech_slug(row) == Ok("neutts") { return Err("missing_release"); }
    Ok(())
}

pub(crate) fn voice_for_block(profile: &ProfileSelection, engine: &str, lang: &str, text: &str,
    has_reference: bool) -> Result<Option<String>, String> {
    #[cfg(speech_profile = "neutts")]
    if engine == NEUTTS {
        profile.checked(Some(engine))?;
        super::neutts::language(profile, Some(lang), text)?;
        return match profile.request.get("voice_id") {
            Some(super::Parameter::Text(super::PromptText(id))) if !has_reference => Ok(Some(id.clone())),
            Some(_) => Err("voice_conflict".into()),
            None if has_reference => Ok(None),
            None => Err("reference_text_required".into()),
        };
    }
    if !crate::engines::get(engine).is_some_and(|entry| crate::engines::supports(&entry, lang)) {
        return Err("unsupported_language".into());
    }
    Ok(None)
}

#[derive(Clone, Debug)]
pub(crate) struct Session {
    pub build: Build,
    pub path: PathBuf,
    generation: String,
    root: PathBuf,
    library: PathBuf,
    snapshot: ProfileSnapshot,
    row: Value,
}

impl PartialEq for Session {
    fn eq(&self, other: &Self) -> bool {
        self.build == other.build && self.path == other.path && self.root == other.root
            && self.library == other.library && self.snapshot == other.snapshot
    }
}

pub(super) fn package<'a>(row: &'a Value, generation: &str) -> Result<&'a Value, String> {
    check_release(row)?;
    let packages = row["packages"].as_array().ok_or("packages_absent")?;
    let mut selected = packages.iter().filter(|p| p["selected"] == true);
    let package = selected.next().ok_or_else(|| row["packageReason"].as_str().unwrap_or("not_selected"))?;
    if selected.next().is_some() || package["generation"] != generation || package["installed"] != true {
        return Err("generation_changed".into());
    }
    #[cfg(speech_profile = "index_tail")]
    if row["model"] == super::index_tail::MODEL {
        if package["unitId"] != super::index_tail::PACKAGE || package["variant"] != "q8_0"
            || package["protocol"] != super::index_tail::MODEL || package["abi"] != "gguf"
            || package["restartRequired"] == true
            || package["files"].as_array().is_none_or(|f| f.len() != 1 || f[0]["role"] != "weights" || f[0]["missing"] != false)
        { return Err("package_incompatible".into()); }
        return Ok(package);
    }
    let known = package["unitId"] == acpp::AUDIO8 && package["variant"] == "q8_0";
    let compatible = package["interface"] == acpp::AUDIO8 && package["variant"] == "portable-q8_0"
        && package["unitId"].as_str().is_some_and(|id| !id.is_empty());
    if (!known && !compatible) || package["protocol"] != "audio8" || package["abi"] != "gguf"
        || package["files"].as_array().is_none_or(|files| files.len() != 1 || files[0]["role"] != "weights")
    {
        return Err("package_incompatible".into());
    }
    Ok(package)
}

impl Session {
    pub(crate) fn capture(root: &Path, library: &Path, engine: &str, selection: &ProfileSelection) -> Result<Self, String> {
        crate::jobs::check_cancelled()?;
        let route = selection.checked(Some(engine))?;
        #[cfg(any(speech_profile = "gradium", speech_profile = "drama_nv"))]
        if let Ok(slug @ ("gradium" | "drama_nv")) = slots::speech_slug(route) {
            slots::resolve::<slots::Tts>(slug, std::slice::from_ref(route), selection, None)?
                .ok_or("route_changed")?;
            return Err("missing_contract".into());
        }
        #[cfg(speech_profile = "zonos_small")]
        if super::zonos_small::matches(route) {
            if route["task"] != "tts" { return Err("route_changed".into()); }
            let catalogue = crate::model_storage::sessions(root).catalogue();
            let released = catalogue.units().is_some_and(|units| units.iter().any(|unit|
                unit.unit_id == engine && unit.releases.iter().any(|release| !release.builds.is_empty())));
            return Err(if released { "missing_contract" } else { "missing_release" }.into());
        }
        check_release(route)?;
        #[cfg(speech_profile = "delta_drama")]
        if slots::speech_slug(route) == Ok("delta_drama") {
            let catalogue = crate::model_storage::sessions(root).catalogue();
            let released = catalogue.units().is_some_and(|units| units.iter().any(|unit|
                unit.unit_id == super::delta_drama::PACKAGE && unit.releases.iter().any(|release|
                    release.release_id == super::delta_drama::REVISION && !release.builds.is_empty())));
            return Err(if released { "missing_contract" } else { "missing_release" }.into());
        }
        #[cfg(speech_profile = "pocket")]
        if super::pocket::matches(route) {
            return Err(super::pocket::reason(route).into());
        }
        #[cfg(speech_profile = "index_tail")]
        if slots::speech_slug(route)? == "index_tail" {
            let job = acpp::audio_snapshot(root)?;
            let lease = job.acquire(super::index_tail::PACKAGE).map_err(|error| {
                let reason = error.to_string();
                if matches!(reason.as_str(), "not_selected" | "missing_unit" | "packages_absent") {
                    "missing_release".to_string()
                } else { format!("index_tts2: {error:#}") }
            })?;
            if !job.belongs_to(root, library) { return Err("selection_changed".into()); }
            let path = lease.lookup(super::index_tail::MEMBER).map_err(|_| "artifact_missing")?;
            let build = acpp::build_for(models::server_choice(library, "tts_backend"))?;
            let entry = super::index_tail::entry(&path);
            let caps = capabilities::synthesis(root, library, &entry)?;
            let routes = caps["routes"].as_array().ok_or("route_missing")?;
            let mut matching = routes.iter().filter(|row| row["route_id"] == selection.route_id);
            let row = matching.next().ok_or("route_missing")?;
            if matching.next().is_some() { return Err("ambiguous_route".into()); }
            return Self::admit(root, library, path, build, lease.generation(), row.clone(), selection);
        }
        #[cfg(speech_profile = "zonos_mini")]
        if engine == super::zonos_mini::MODEL {
            let unit = super::zonos_mini::required_unit(selection);
            let catalogue = crate::model_storage::sessions(root).catalogue();
            if !catalogue.units().is_some_and(|units| units.iter().any(|u| u.unit_id == unit && !u.releases.is_empty())) {
                return Err("missing_release".into());
            }
            // A catalogue entry alone does not establish a compatible Mini host.
            return Err("missing_contract".into());
        }
        if engine != acpp::AUDIO8 { return Err("unsupported_mode".into()); }
        let settings = models::try_load_selection(library).map_err(|e| e.to_string())?;
        if settings.get("tts_backend").or_else(|| settings.get("local_backend"))
            .is_some_and(|v| !matches!(v.as_str(), Some("cpu" | "auto" | "gpu" | "cuda" | "vulkan")))
        {
            return Err("backend_unavailable".into());
        }
        let lease = acpp::audio_snapshot(root)?.acquire(engine).map_err(|e| format!("{engine}: {e:#}"))?;
        let path = lease.lookup(&format!("models/audio8/{}", speech_engines::audio8::GGUF)).map_err(|e| e.to_string())?;
        let build = acpp::build_for(models::server_choice(library, "tts_backend"))?;
        let entry = ModelEntry::audio8_tts(acpp::AUDIO8, &path);
        let caps = capabilities::synthesis(root, library, &entry)?;
        let routes = caps["routes"].as_array().ok_or("route_missing")?;
        let mut matches = routes.iter().filter(|row| row["route_id"] == selection.route_id);
        let row = matches.next().ok_or("route_missing")?;
        if matches.next().is_some() { return Err("ambiguous_route".into()); }
        Self::admit(root, library, path, build, lease.generation(), row.clone(), selection)
    }

    pub(super) fn admit(root: &Path, library: &Path, path: PathBuf, build: Build, generation: &str,
        mut row: Value, selection: &ProfileSelection) -> Result<Self, String>
    {
        let selected = package(&row, generation)?.clone();
        if !path.is_file() { return Err("artifact_missing".into()); }
        for key in ["release_id", "generation", "protocol", "abi", "files"] {
            row[key] = selected[key].clone();
        }
        if row["planned_backend"] != acpp::backend_key(build.backend()) { return Err("backend_conflict".into()); }
        if let Some(target) = row["targets"].as_array().and_then(|targets|
            targets.iter().find(|t| t["targetId"] == row["plannedTargetId"]))
        {
            if let Some(required) = target["requiredBytes"].as_u64() {
                if target["availableBytes"].as_u64().ok_or("memory_unknown")? < required {
                    return Err(if target["kind"] == "cpu" { "insufficient_ram" } else { "insufficient_vram" }.into());
                }
            }
        }
        // Cold routes have no advertised fields. Validate the address now and the
        // exact field scopes against the server before submitting speech.
        let mut address = selection.clone();
        address.request.clear();
        address.session.clear();
        #[cfg(speech_profile = "index_tail")]
        let mut snapshot = if row["model"] == super::index_tail::MODEL {
            super::resolve_with(std::slice::from_ref(&row), &address, None, |candidate|
                candidate["engine"] == "audio.cpp" && candidate["family"] == super::index_tail::MODEL
                && candidate["model"] == super::index_tail::MODEL && candidate["task"] == "tts"
                && candidate["mode"] == "offline").map_err(str::to_owned)?
        } else { super::resolve(std::slice::from_ref(&row), &address, None).map_err(str::to_owned)? };
        #[cfg(not(speech_profile = "index_tail"))]
        let mut snapshot = super::resolve(std::slice::from_ref(&row), &address, None).map_err(str::to_owned)?;
        snapshot.selection.session.clone_from(&selection.session);
        crate::jobs::check_cancelled()?;
        Ok(Self { root: root.into(), library: library.into(), generation: generation.into(), build, path, snapshot, row })
    }

    pub(crate) fn generation(&self) -> &str {
        &self.generation
    }

    pub(crate) fn verify(&self) -> Result<(), String> {
        let model = self.row["model"].as_str().ok_or("route_missing")?;
        let current = Self::capture(&self.root, &self.library, model, &self.snapshot.selection)?;
        if self != &current {
            return Err("generation_changed".into());
        }
        Ok(())
    }

    pub(crate) fn entry(&self) -> ModelEntry {
        #[cfg(speech_profile = "index_tail")]
        let mut entry = if self.row["model"] == super::index_tail::MODEL {
            super::index_tail::entry(&self.path)
        } else { ModelEntry::audio8_tts(acpp::AUDIO8, &self.path) };
        #[cfg(not(speech_profile = "index_tail"))]
        let mut entry = ModelEntry::audio8_tts(acpp::AUDIO8, &self.path);
        for (name, value) in &self.snapshot.selection.session {
            entry.session_options.insert(name.clone(), Value::String(json!(value).to_string()));
        }
        entry
    }

    pub(crate) fn request(&self, config: &ServerConfig, selection: &ProfileSelection,
        cancel: &AtomicBool, handler: &mut Option<Box<dyn slots::Session<slots::Tts>>>,
        request: SpeechRequest) -> Result<SpeechRequest, String>
    {
        let mut row = self.row.clone();
        capabilities::check_speech(config, &self.entry(), &mut row, self.build, cancel)?;
        #[cfg(speech_profile = "index_tail")]
        if row["model"] == super::index_tail::MODEL {
            // The live probe has matched the exact path, mode, backend and options
            // against the pinned entry. Only now may the cold release be marked running.
            row["runningReleaseId"] = row["release_id"].clone();
        }
        self.prepare(row, selection, cancel, handler, request)
    }

    fn bind(&self, row: Value, selection: &ProfileSelection) -> Result<slots::Bound<'static, slots::Tts>, String> {
        let mut previous = self.snapshot.clone();
        previous.selection.request.clone_from(&selection.request);
        let slug = slots::speech_slug(&row)?;
        slots::resolve(slug, &[row], selection, Some(&previous)).map_err(str::to_owned)?
            .ok_or_else(|| "unsupported_mode".into())
    }

    fn prepare(&self, row: Value, selection: &ProfileSelection, cancel: &AtomicBool,
        handler: &mut Option<Box<dyn slots::Session<slots::Tts>>>, request: SpeechRequest)
        -> Result<SpeechRequest, String>
    {
        let cancelled = || cancel.load(std::sync::atomic::Ordering::SeqCst);
        if cancelled() { return Err(crate::jobs::CANCELLED.into()); }
        let bound = self.bind(row, selection)?;
        let session = match handler {
            Some(session) => session,
            None => handler.insert(bound.open(&cancelled)?),
        };
        let result = session.process((request, bound.selection().request.clone()), &cancelled);
        if cancelled() { return Err(crate::jobs::CANCELLED.into()); }
        result.map_err(str::to_owned)
    }
}

#[cfg(test)]
mod slot_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engines::{audio8, tts_host};
    use acpp_server::{Flow, Mode, VoiceRef};
    use std::{fs, io::Write, net::TcpListener, sync::atomic::Ordering, time::Duration};

    pub(super) fn fixture(root: &Path) -> (Value, ProfileSelection) {
        let mut row = capabilities::route("audio.cpp", "audio8_tts", acpp::AUDIO8, "tts", Mode::Streaming, false);
        row["planned_backend"] = "cpu".into();
        row["requested_backend"] = "cpu".into();
        row["installed"] = true.into();
        row["available"] = true.into();
        row["reason"] = "not_running".into();
        row["route_id"] = super::super::route_id(&row).into();
        row["packages"] = json!([{
            "selected":true, "installed":true, "unitId":"audio8", "generation":"a", "release_id":"one",
            "protocol":"audio8", "abi":"gguf", "variant":"q8_0", "files":[{"role":"weights"}]
        }]);
        let profile = serde_json::from_value(json!({
            "route_id": row["route_id"], "session":{"incremental_streaming":true}, "request":{"seed":42}
        })).unwrap();
        fs::write(root.join(audio8::GGUF), b"GGUFfixture").unwrap();
        (row, profile)
    }

    pub(super) fn admit(root: &Path, row: &Value, profile: &ProfileSelection) -> Result<Session, String> {
        profile.checked(Some(acpp::AUDIO8))?;
        Session::admit(root, &root.join("models"), root.join(audio8::GGUF), Build::Cpu, "a", row.clone(), profile)
    }

    pub(super) fn running(session: &Session) -> Value {
        let mut row = session.row.clone();
        row["running"] = true.into();
        row["usable"] = true.into();
        row["reason"] = Value::Null;
        row["backend"] = "cpu".into();
        row["session_params"] = json!(["incremental_streaming"]);
        row["request_params"] = json!(["seed", "stream_chunk_frames"]);
        row
    }

    #[test]
    fn warm_session_changes_only_with_loader_inputs() {
        use super::super::Parameter;
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let (row, mut selection) = fixture(root);
        let a = admit(root, &row, &selection).unwrap();
        let reference = root.join("reader.wav");
        let record = |sample| {
            crate::audio::wavio::write_mono_f32(&reference, &[sample; 1600], 16000).unwrap();
            crate::voices::audio_revision(&reference).unwrap()
        };
        let original = record(0.1);
        let changed = record(0.2);
        assert_ne!(original, changed);
        selection.request.insert("seed".into(), Parameter::Integer(43));
        let next = admit(root, &row, &selection).unwrap();
        assert_eq!(json!(a.bind(running(&a), &selection).unwrap().selection().request)["seed"], 43);
        selection.session.insert("incremental_streaming".into(), Parameter::Flag(false));
        let b = admit(root, &row, &selection).unwrap();
        assert!(a.bind(running(&a), &selection).is_err());
        let mut other = a.clone();
        other.path = root.join("other.gguf");
        fs::write(&other.path, b"GGUFanother").unwrap();
        let mut backend = a.clone();
        backend.build = Build::Vulkan;
        assert_eq!(tts_host::profile_loads(root, &[a.clone(), next, b, a.clone(), other, backend, a]).unwrap(), 6);
    }

    #[tokio::test]
    async fn say_and_render_refuse_an_unselected_package_even_with_loose_weights() {
        use axum::{extract::State, http::StatusCode, Json};
        let dir = tempfile::tempdir().unwrap();
        let state = crate::AppState::new(dir.path());
        let (_, profile) = fixture(dir.path());
        let loose = audio8::gguf(&state.models_root);
        fs::create_dir_all(loose.parent().unwrap()).unwrap();
        fs::write(loose, b"GGUFfixture").unwrap();
        let params = tts_host::Params { model_profile: Some(profile.clone()), ..Default::default() };
        let voice = serde_json::from_value(json!({"engine":acpp::AUDIO8,"params":params})).unwrap();
        let result = crate::speech::talk::voice_set(State(state.clone()), Default::default(), Json(voice)).await;
        assert_eq!(result.status(), StatusCode::CONFLICT);
        assert!(!state.workspace.join(".talk-voice.json").exists());
        let paths = crate::speech::SpeechPaths {
            repo_root: state.repo_root.clone(), models_root: state.models_root.clone(),
            workspace: state.workspace.clone(), voices_dir: dir.path().join("voices"),
        };
        let mut project = crate::speech::from_text("Book", "Sample.", "Reader");
        project.settings.engine = acpp::AUDIO8.into();
        project.settings.params = params;
        let (code, reason) = paths.profile_readiness(&project).unwrap();
        assert_eq!(code, "model_missing");
        assert!(reason.contains("not_selected"), "{reason}");
        let host = tts_host::RenderSnapshot::capture_for_render(&state.models_root, acpp::AUDIO8, None)
            .unwrap().unwrap();
        host.select_profile(&profile).unwrap();
        assert!(host.prepare_profile(&state.repo_root, &profile).unwrap_err().contains("not_selected"));
        assert!(host.bind(&state.repo_root, acpp::AUDIO8, None).is_err());
    }

    #[test]
    fn invalid_or_disappeared_inputs_refuse_before_load() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let (row, profile) = fixture(root);
        for (key, value) in [("abi", json!("wrong")), ("generation", json!("b")), ("selected", json!(false)),
            ("installed", json!(false)), ("variant", json!("unknown"))]
        {
            let mut bad = row.clone();
            bad["packages"][0][key] = value;
            assert!(admit(root, &bad, &profile).is_err());
        }
        let session = admit(root, &row, &profile).unwrap();
        for (key, value) in [("backend", json!("cuda")), ("generation", json!("b")),
            ("session_params", json!([])), ("request_params", json!(["stream_chunk_frames"]))]
        {
            let mut live = running(&session);
            live[key] = value;
            assert!(session.bind(live, &profile).is_err());
        }
        fs::remove_file(&session.path).unwrap();
        assert!(admit(root, &row, &profile).is_err());
        fs::write(root.join("active.json"), br#"{"tts_backend":"unknown"}"#).unwrap();
        assert_eq!(Session::capture(root, root, acpp::AUDIO8, &profile).unwrap_err(), "backend_unavailable");
    }

    #[test]
    fn session_to_reference_request_to_pcm_once() {
        let dir = tempfile::tempdir().unwrap();
        let (row, profile) = fixture(dir.path());
        let session = admit(dir.path(), &row, &profile).unwrap();
        let entry = session.entry();
        assert_eq!(entry.path, session.path);
        assert_eq!(entry.session_options["incremental_streaming"], "true");
        assert!(!entry.session_options.contains_key("seed"));
        for chunks in [true, false] {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let base = format!("http://{}", listener.local_addr().unwrap());
            let config = acpp::config(dir.path(), vec![session.entry()], Build::Cpu);
            fs::create_dir_all(&config.data_dir).unwrap();
            fs::write(config.config_path(), json!({
                "host":"127.0.0.1", "port":listener.local_addr().unwrap().port(), "backend":"cpu",
                "device":0, "models":config.models
            }).to_string()).unwrap();
            std::thread::scope(|scope| {
                scope.spawn(|| {
                    for body in [json!({"backend":"cpu","status":"ok"}), json!({"data":[{
                        "id":"audio8","params":[{"name":"incremental_streaming"},{"name":"stream_chunk_frames"},{"name":"seed"}]
                    }]})] {
                        let (mut socket, _, _) = acpp::tests::receive(&listener);
                        let body = body.to_string();
                        write!(socket, "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n{body}", body.len()).unwrap();
                    }
                    let (mut socket, _, _) = acpp::tests::receive(&listener);
                    let params = if chunks { json!([{"name":"stream_chunk_frames"}]) } else { json!([]) };
                    let body = json!({"data":[{"id":"audio8","params":params}]}).to_string();
                    write!(socket, "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n{body}", body.len()).unwrap();
                    if !chunks {
                        let (mut socket, _, bytes) = acpp::tests::receive(&listener);
                        let body: Value = serde_json::from_slice(&bytes).unwrap();
                        assert_eq!(body["voice_ref"]["path"], "sample.wav");
                        assert_eq!(body["reference_text"], "sample");
                        assert_eq!(body["options"], json!({"seed":42}));
                        let wav = crate::audio::wavio::encode_wav(&[0.5; 2080], 44100, 1);
                        write!(socket, "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n", wav.len()).unwrap();
                        socket.write_all(&wav).unwrap();
                    }
                });
                let cancel = AtomicBool::new(false);
                let req = SpeechRequest {
                    model: entry.id.clone(), input: "test".into(), voice_ref: Some(VoiceRef::Path("sample.wav".into())),
                    reference_text: Some("sample".into()), language: Some("fr".into()), options: Default::default(), stall: Duration::from_secs(5),
                };
                let req = session.request(&config, &profile, &cancel, &mut None, req).unwrap();
                assert_eq!(json!(req.options), json!({"seed":42}));
                let mut heard = Vec::new();
                let samples = audio8::render(44100, &cancel, &mut |p| heard.extend_from_slice(p), |emit| {
                    audio8::request(&base, req.clone(), &cancel, emit, |request, delta| {
                        assert!(chunks);
                        assert_eq!(request.options["seed"], 42);
                        assert_eq!(request.options["stream_chunk_frames"], 8);
                        delta(&[0.5; 2064]);
                        delta(&[0.5; 16]);
                        Ok(2080)
                    })
                }).unwrap();
                assert_eq!(heard, samples);
                assert_eq!(samples.len(), 32);
            });
        }
    }

    #[test]
    fn cancellation_does_not_retry_or_accept_a_partial_take() {
        let stop = AtomicBool::new(true);
        let render = audio8::render(44100, &stop, &mut |_| panic!(), |_| panic!());
        assert_eq!(render.unwrap_err(), crate::jobs::CANCELLED);
        let gate = acpp::one_at_a_time("profile-test");
        assert!(acpp::one_at_a_time_or_cancel("profile-test", &stop).is_err());
        drop(gate);
        stop.store(false, Ordering::SeqCst);
        let mut calls = 0;
        let render = audio8::render(44100, &stop, &mut |_| stop.store(true, Ordering::SeqCst), |emit| {
            calls += 1;
            assert_eq!(emit(&[0.5; 4096]), Flow::Stop);
            assert_eq!(emit(&[0.2; 4096]), Flow::Stop);
            Ok(())
        });
        assert_eq!(render.unwrap_err(), crate::jobs::CANCELLED);
        assert_eq!(calls, 1);
    }
}

