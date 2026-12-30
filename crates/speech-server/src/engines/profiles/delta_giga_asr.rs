use super::{slots::*, Choice, Parameter, ProfileSnapshot};
use crate::engines::{acpp, asr::ServerPlan, models, recognition};
use acpp_server::Mode;
use serde_json::{json, Value};

const FUTURE: &str = "gigaam_asr.future_context_ms";

pub(super) fn register() -> Vec<Registration> {
    let mut registrations = Vec::new();
    for (base, unit) in [(acpp::GIGAAM, "asr-gguf-gigaam-v4"),
        (acpp::GIGAAM_MULTILINGUAL, "asr-gguf-gigaam-multilingual")] {
        for live in [false, true] {
            let model = if live { acpp::live_id(base).unwrap() } else { base };
            registrations.push(Registration {
                route: Route { engine: "audio.cpp", family: "gigaam_asr", model, task: "asr",
                    mode: if live { Mode::Streaming } else { Mode::Offline } },
                protocol: base, abi: "gguf", unit: Unit::Builtin(unit), verify,
                handler: if live {
                    Handler::Live(|snapshot, stop| Ok(Box::new(GigaSettings::new(snapshot, stop)?)))
                } else {
                    Handler::Asr(|snapshot, stop| Ok(Box::new(Offline {
                        settings: GigaSettings::new(snapshot, stop)?, profile: snapshot.clone(),
                    })))
                },
            });
        }
    }
    registrations
}

fn verify(row: &Value) -> Check<()> {
    let (unit, release, variant, bytes) = match row["protocol"].as_str() {
        Some(acpp::GIGAAM) => ("asr-gguf-gigaam-v4", "442d9ac7b0e71f6db48ad8021600a51bf48509c8", "q6_k", 198385536),
        Some(acpp::GIGAAM_MULTILINGUAL) => ("asr-gguf-gigaam-multilingual",
            "900498822f139362454a97a487a9e9778ca57b01", "q4_k_m", 465101952),
        _ => return Err("unsupported_protocol"),
    };
    let mut selected = row["packages"].as_array().ok_or("packages_absent")?.iter().filter(|p| p["selected"] == true);
    let pkg = selected.next().ok_or("package_not_selected")?;
    if selected.next().is_some() || pkg["installed"] != true || pkg["restartRequired"] == true
        || row["restartRequired"] == true || !row["packageReason"].is_null()
        || pkg["unitId"] != unit || pkg["variant"] != variant || row["release_id"] != release
        || ["generation", "files", "release_id", "protocol", "abi", "route_id", "revision"].iter()
            .any(|key| pkg[*key] != row[*key])
        || pkg["targetId"] != row["plannedTargetId"]
        || row["runningReleaseId"].as_str().is_some_and(|id| id != release)
        || row["files"] != json!([{"role":"weights","fileId":format!("{unit}-weights"),"bytes":bytes,"missing":false}])
    {
        return Err("generation_changed");
    }
    Ok(())
}

#[derive(Clone, PartialEq)]
pub(crate) struct GigaSettings {
    pub model: String,
    pub generation: String,
    pub backend: String,
    pub future: u32,
    pub silero: Option<String>,
    endpoint: Option<u32>,
}

impl GigaSettings {
    pub(crate) fn new(snapshot: &ProfileSnapshot, stop: Cancel<'_>) -> Check<Self> {
        if stop() { return Err("cancelled"); }
        let session = &snapshot.selection.session;
        let request = &snapshot.selection.request;
        let future = match session.get(FUTURE) {
            Some(Parameter::Integer(ms @ (160 | 320 | 640))) => *ms as u32,
            None => acpp::LIVE_FUTURE_MS,
            _ => return Err("invalid_parameter"),
        };
        let endpoint = match request.get("endpoint_silence_ms") {
            Some(Parameter::Integer(0)) | None => None,
            Some(Parameter::Integer(ms @ 1..=10000)) => Some(*ms as u32),
            _ => return Err("invalid_parameter"),
        };
        let vad = endpoint.is_some() || matches!(request.get("audio_chunk_mode"), Some(Parameter::Choice(Choice::Vad)));
        let field = |key: &str| snapshot.binding[8][key].as_str().filter(|s| !s.is_empty()).map(str::to_owned);
        Ok(Self {
            model: field("model").ok_or("unsupported_model")?,
            generation: snapshot.binding[3].as_str().ok_or("identity_unknown")?.into(),
            backend: field("backend").ok_or("backend_conflict")?, future, endpoint,
            silero: if vad { Some(field("silero").ok_or("resource_unverified")?) } else { None },
        })
    }
}

impl Session<Live> for GigaSettings {
    fn process(&mut self, frame: LiveFrame, stop: Cancel<'_>) -> Check<LiveResult> {
        match frame {
            LiveFrame::Flush | LiveFrame::Reset => Ok(LiveResult::Done),
            LiveFrame::OpenGiga { server, model, lang } => {
                if stop() { return Err("cancelled"); }
                if self.model != model || self.backend != acpp::backend_key(server.config().backend) {
                    return Err("generation_changed");
                }
                let request = server.live_asr(model, &lang, self.endpoint).map_err(|e| acpp::localize(&e));
                if stop() { return Err("cancelled"); }
                Ok(LiveResult::Opened(request))
            }
            _ => Err("unsupported_stage"),
        }
    }
}

struct Offline {
    settings: GigaSettings,
    profile: ProfileSnapshot,
}

impl Offline {
    fn request(&self, input: Recognition) -> Check<acpp_server::TranscribeRequest> {
        let auto = matches!(input.language.as_str(), "" | "auto");
        crate::engines::asr::giga_language(&self.settings.model, &input.language)?;
        let options = self.profile.selection.request.iter().map(|(key, value)| (key.clone(), json!(value))).collect();
        Ok(acpp_server::TranscribeRequest {
            model: self.settings.model.clone(), wav: input.wav, prompt: input.prompt,
            language: (!auto && self.settings.model == acpp::GIGAAM_MULTILINGUAL).then_some(input.language),
            options, within: None,
        })
    }

    fn transcript(result: acpp_server::Transcript) -> Check<Transcript> {
        let words: Vec<_> = result.words.into_iter().map(|w| dub_asr::Word {
            word: w.text, start: w.start, end: w.end,
        }).collect();
        let segments = if words.is_empty() && result.segments.is_empty() && !result.text.trim().is_empty() {
            // Listening represents an untimed line by an empty interval without words.
            vec![dub_asr::Segment { text: result.text, start: 0.0, end: 0.0, words: Vec::new() }]
        } else if words.is_empty() {
            result.segments.into_iter().map(|s| dub_asr::Segment {
                text: s.text, start: s.start, end: s.end, words: Vec::new(),
            }).collect()
        } else {
            dub_asr::segment_words(&words, dub_asr::SEG_MAX_GAP, dub_asr::SEG_MAX_DUR)
        };
        if segments.iter().any(|s| !s.start.is_finite() || !s.end.is_finite() || s.start < 0.0 || s.end < s.start) {
            return Err("invalid_timestamps");
        }
        Ok(Transcript { segments, detected_language: result.language })
    }
}

impl Session<Asr> for Offline {
    fn process(&mut self, input: Recognition, stop: Cancel<'_>) -> Check<Transcript> {
        if stop() { return Err("cancelled"); }
        let request = self.request(input)?;
        let job = crate::jobs::current_components().ok_or("missing_contract")?;
        let (unit, member) = recognition::recognition_member(&request.model).map_err(|_| "unsupported_model")?;
        let lease = job.acquire(unit).map_err(|_| "resource_unverified")?;
        let path = lease.lookup(&member).map_err(|_| "resource_unverified")?;
        let root = path.ancestors().find(|p| job.belongs_to(p, &crate::app::models_root(p))).ok_or("generation_changed")?;
        let models = crate::app::models_root(root);
        let build = acpp::build_for(models::server_choice(&models, "asr_backend")).map_err(|_| "backend_conflict")?;
        let model = recognition::model(&request.model).ok_or("unsupported_model")?;
        let plan = ServerPlan::new(root, &models, build, model.id, job.clone()).map_err(|_| "selection_changed")?;
        plan.check_profile(&self.profile.selection).map_err(|_| "target_conflict")?;
        let plan = plan.with_giga(Some(&self.settings)).map_err(|_| "generation_changed")?;
        let gate = acpp::try_one_at_a_time(plan.key()).ok_or("busy")?;
        if stop() { return Err("cancelled"); }
        let server = plan.open(&gate, None).map_err(|e| {
            tracing::error!("GigaAM session: {e}");
            "session_failed"
        })?;
        if stop() {
            acpp::defer_unload_one(server, model.id);
            return Err("cancelled");
        }
        let result = server.transcribe_details(&request);
        acpp::defer_unload_one(server, model.id);
        if stop() { return Err("cancelled"); }
        plan.dispatch(|_| Ok(())).map_err(|_| "selection_changed")?;
        Self::transcript(result.map_err(|e| {
            tracing::error!("GigaAM recognition: {e}");
            "recognition_failed"
        })?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engines::profiles::{self, LiveProfile, ProfileSelection};

    fn route(live: bool) -> Value {
        let base = acpp::GIGAAM_MULTILINGUAL;
        let mut row = json!({
            "model": if live { acpp::live_id(base).unwrap() } else { base },
            "engine":"audio.cpp","family":"gigaam_asr","task":"asr",
            "mode":if live { "streaming" } else { "offline" },
            "planned_backend":"cpu","backend":"cpu","running":true,"available":true,"installed":true,"usable":true,
            "release_id":"900498822f139362454a97a487a9e9778ca57b01","protocol":base,"abi":"gguf","generation":"gen",
            "files":[{"fileId":"asr-gguf-gigaam-multilingual-weights","role":"weights","missing":false,"bytes":465101952}],
            "silero_generation":"silero", "session_params":[FUTURE,"gigaam_asr.vad_model_path"],
            "request_params":["endpoint_silence_ms","audio_chunk_mode","audio_chunk_duration_sec","return_timestamps"]
        });
        row["route_id"] = profiles::route_id(&row).into();
        let mut pkg = row.clone();
        pkg["selected"] = true.into();
        pkg["variant"] = "q4_k_m".into();
        pkg["unitId"] = "asr-gguf-gigaam-multilingual".into();
        row["packages"] = json!([pkg]);
        profiles::describe(std::slice::from_mut(&mut row));
        assert_eq!(row["profile_slug"], "delta_giga_asr");
        row
    }

    fn selection(row: &Value, session: Value, request: Value) -> ProfileSelection {
        serde_json::from_value(json!({"route_id":row["route_id"],"session":session,"request":request})).unwrap()
    }

    #[test]
    fn offline_request_is_scoped_and_mixed_languages_keep_word_order() {
        let rows = [route(false)];
        let dir = tempfile::tempdir().unwrap();
        for mode in ["vad", "auto"] {
            let options = json!({"audio_chunk_mode":mode,"audio_chunk_duration_sec":2.5,"return_timestamps":true});
            let selected = selection(&rows[0], json!({}), options.clone());
            selected.checked(Some(acpp::GIGAAM_MULTILINGUAL)).unwrap();
            let bound = resolve::<Asr>("delta_giga_asr", &rows, &selected, None).unwrap().unwrap();
            let settings = GigaSettings::new(bound.snapshot(), &|| false).unwrap();
            assert_eq!(settings.silero.is_some(), mode == "vad");
            let offline = Offline { settings, profile: bound.snapshot().clone() };
            let input = || Recognition { wav: dir.path().join("test.wav"), language: "ru-en".into(), prompt: None };
            let request = offline.request(input()).unwrap();
            assert_eq!(request.language.as_deref(), Some("ru-en"));
            assert_eq!(request.model, acpp::GIGAAM_MULTILINGUAL);
            assert_eq!(json!(request.options), options);
            assert_eq!(bound.run(&rows, input(), &|| true).err(), Some("cancelled"));
        }
        let words = ["да", "yes", "нет"].into_iter().enumerate().map(|(i, text)| acpp_server::TranscriptWord {
            text: text.into(), start: i as f64, end: i as f64 + 0.5, confidence: 1.0,
        }).collect();
        let output = Offline::transcript(acpp_server::Transcript { words, ..Default::default() }).unwrap();
        assert_eq!(output.segments.iter().flat_map(|s| &s.words).map(|w| w.word.as_str()).collect::<Vec<_>>(),
            ["да", "yes", "нет"]);
    }

    #[test]
    fn live_uses_open_giga_not_recognize_and_checks_endpoint() {
        let row = route(true);
        let id = row["route_id"].as_str().unwrap();
        let rows = std::slice::from_ref(&row);
        for ms in [160, 320, 640] {
            let selected = selection(&row, json!({(FUTURE):ms}), json!({"endpoint_silence_ms":700}));
            let live = LiveProfile { asr: Some(id.into()), settings: [("asr".into(), selected)].into(), ..Default::default() };
            let (_, snapshot, plan) = live.handler(rows, id, "asr").unwrap();
            let settings = GigaSettings::new(&snapshot, &|| false).unwrap();
            assert_eq!(settings.future, ms);
            assert_eq!(settings.endpoint, Some(700));
            assert_eq!(settings.silero.as_deref(), Some("silero"));
            assert_eq!(plan(&snapshot, &|| true).err(), Some("cancelled"));
            let mut session = plan(&snapshot, &|| false).unwrap();
            assert_eq!(session.process(LiveFrame::Recognize { pcm16k: vec![0.0], lang: "ru".into() },
                &|| false).err(), Some("unsupported_stage"));
        }
        for (session, request) in [(json!({(FUTURE):200}), json!({})), (json!({}), json!({"endpoint_silence_ms":10001})),
            (json!({}), json!({"audio_chunk_mode":"auto"}))] {
            assert!(profiles::resolve(rows, &selection(&row, session, request), None).is_err());
        }
    }

    #[test]
    fn reject_missing_vad_foreign_receipts_and_stale_results() {
        let row = route(false);
        let selected = selection(&row, json!({}), json!({"audio_chunk_mode":"vad"}));
        let old = profiles::resolve(std::slice::from_ref(&row), &selected, None).unwrap();
        for (key, value) in [("release_id", json!("other")), ("installed", json!(false)),
            ("targetId", json!("other")), ("files", json!([])), ("protocol", json!("gigaam-v3"))] {
            let mut changed = row.clone();
            changed["packages"][0][key] = value;
            assert!(profiles::resolve(&[changed], &selected, None).is_err());
        }
        let mut changed = row.clone();
        changed["silero_generation"] = Value::Null;
        assert!(profiles::resolve(&[changed.clone()], &selected, None).is_err());
        changed["silero_generation"] = "new".into();
        assert_eq!(profiles::resolve(&[changed], &selected, Some(&old)), Err("generation_changed"));
        let batch = selection(&row, json!({}), json!({"batch":true}));
        assert_eq!(batch.checked(None), Err("missing_contract"));
        assert_eq!(profiles::resolve(&[row], &batch, None), Err("missing_contract"));
    }

    #[test]
    fn declared_vad_cannot_replace_the_pinned_receipt() {
        let root = tempfile::tempdir().unwrap();
        let job = crate::model_storage::sessions(root.path()).pin().unwrap();
        let rows = [route(true)];
        let selected = selection(&rows[0], json!({}), json!({"endpoint_silence_ms":700}));
        let snapshot = profiles::resolve(&rows, &selected, None).unwrap();
        let settings = GigaSettings::new(&snapshot, &|| false).unwrap();
        assert!(acpp::giga_entry(&job, &settings).is_err());
        for path in ["assets/framework/models/silero_vad", "gigaam_vad", "https://example.invalid/vad"] {
            assert!(serde_json::from_value::<ProfileSelection>(json!({
                "route_id":selected.route_id,"session":{"gigaam_asr.vad_model_path":path}
            })).is_err());
        }
    }

    #[test]
    fn rebind_preserves_live_session_and_rejects_other_latency() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(recognition::recognition_member(acpp::GIGAAM).unwrap().1);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, b"fixture").unwrap();
        let id = acpp::live_id(acpp::GIGAAM).unwrap();
        let vad = dir.path().join(acpp::SILERO_MEMBER);
        let entry = acpp::giga_live(id, &path, Some(&vad), 160).unwrap();
        let mut config = acpp::config(dir.path(), vec![entry.clone()], acpp_server::asset::Build::Cpu);
        acpp::bind_model(&mut config, id, &path).unwrap();
        assert_eq!(config.models.iter().find(|m| m.id == id), Some(&entry));
        assert!(acpp::giga_live(id, &path, None, 200).is_err());
        assert!(acpp::giga_live("gigaam-v3", &path, None, 160).is_err());
        assert_eq!(crate::engines::asr::giga_language(acpp::GIGAAM, "ru-en"), Err("unsupported_language"));
    }

    #[tokio::test]
    async fn mcp_transcribe_accepts_only_offline_and_saves_scoped_settings() {
        use axum::{body::{Body, to_bytes}, extract::Path, http::Request, routing::{get, post}, Json, Router};
        use tower::ServiceExt;

        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("sample.wav");
        crate::audio::wavio::write_mono_f32(&path, &[0.0; 1600], 16000).unwrap();
        let state = crate::AppState::new(root.path());
        let workspace = state.workspace.clone();
        let mut file = route(false);
        file["packages"][0]["request"] = json!({"audio_chunk_mode":"vad"});
        let live = route(true);
        let caps = json!({"engine_capabilities":{"schema":1,"routes":[file,live]}});
        let inner = Router::new()
            .route("/engine/capabilities", get(move || async move { Json(caps) }))
            .route("/listen/{pid}/transcribe", post(move |Path(pid): Path<String>| async move {
                let mut project = json!(crate::listening::load(&workspace, &pid).unwrap());
                let profiles = project["settings"]["profiles"].clone();
                assert_eq!(profiles["asr"]["request"], json!({"audio_chunk_mode":"vad"}));
                project["made"] = json!({"by":"local","profiles":profiles,"lang":"auto","detected_lang":"ru"});
                project["lines"] = json!([{"text":"да yes","timing":"none","speaker":"0"}]);
                crate::listening::save(&workspace, &pid, &serde_json::from_value(project).unwrap()).unwrap();
                Json(json!({}))
            }))
            .fallback_service(crate::build_router(state));
        for (row, rejected) in [(&live, true), (&file, false)] {
            let body = json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{
                "name":"transcribe_file","arguments":{"path":path,"model":row["route_id"],"format":"json"}
            }});
            let request = Request::post("/mcp").header("host","127.0.0.1").header("content-type","application/json")
                .body(Body::from(body.to_string())).unwrap();
            let mcp = Router::new().route("/mcp", post(crate::mcp::handle_http));
            let reply = crate::listening::TEST_LISTEN_API.scope(inner.clone(), mcp.oneshot(request)).await.unwrap();
            let data: Value = serde_json::from_slice(&to_bytes(reply.into_body(), 65536).await.unwrap()).unwrap();
            assert_eq!(data["result"]["isError"], rejected, "{data}");
            if !rejected { assert!(data.to_string().contains("да yes"), "{data}"); }
        }
    }
}

