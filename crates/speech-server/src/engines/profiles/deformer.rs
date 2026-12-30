use super::{slots::{self, Cancel, Check, Handler, Registration, Route, Unit}, ProfileSelection, ProfileSnapshot};
use crate::engines::acpp;
use acpp_server::{Backend, Mode, TaskAudio, SERVERS};
use serde_json::{json, Value};
use std::{path::{Path, PathBuf}, sync::{Arc, atomic::AtomicBool}};

pub(crate) const INSTRUMENT_MODELS: [&str; 4] = [
    "deformer_m_f16", "deformer_m_f32", "deformer_s_f16", "deformer_s_f32",
];

pub(crate) const STEM_IDS: [&str; 12] = [
    "drums", "bass", "vocals", "piano", "acoustic_guitar", "electric_guitar",
    "wind", "pitched_percussion", "keys", "sitar", "sound_effects", "strings",
];

pub(super) fn matches(row: &Value) -> bool {
    row["engine"] == "audio.cpp" && row["family"] == "deformer" && row["task"] == "sep"
        && row["mode"] == json!(Mode::Offline)
        && row["model"].as_str().is_some_and(|id| INSTRUMENT_MODELS.contains(&id))
}

pub(super) fn register() -> Vec<Registration> {
    INSTRUMENT_MODELS.into_iter().map(|model| Registration {
        route: Route { engine: "audio.cpp", family: "deformer", model, task: "sep", mode: Mode::Offline },
        unit: Unit::Unavailable, protocol: "", abi: "",
        verify: |_| Err("missing_release"),
        handler: Handler::Instruments(plan),
    }).collect()
}

pub(super) fn rules() -> Value {
    json!({"session":{}, "request":{"audio_chunk_overlap_sec":{
        "type":"number","minimum":0,"maximum":3.9,"default":2.0
    }}})
}

pub(crate) fn instrument_options(selection: &ProfileSelection) -> Check<Value> {
    if selection.resource.is_some() { return Err("resource_unverified"); }
    selection.check_fields(&rules())?;
    let overlap = match selection.request.get("audio_chunk_overlap_sec") {
        Some(value) => json!(value).as_f64().ok_or("invalid_parameter")?,
        None => 2.0,
    };
    Ok(json!({"audio_chunk_overlap_sec":overlap}))
}

struct Session {
    model: &'static str,
    backend: Backend,
    device: u64,
    options: Value,
}

fn plan(snapshot: &ProfileSnapshot, _: Cancel<'_>) -> Check<Box<dyn slots::Session<slots::Instruments>>> {
    for model in INSTRUMENT_MODELS {
        for backend in [Backend::Cpu, Backend::Cuda, Backend::Vulkan, Backend::Metal] {
            let id = super::route_id(&json!({"engine":"audio.cpp","family":"deformer","model":model,
                "task":"sep","mode":Mode::Offline,"planned_backend":acpp::backend_key(backend)}));
            if snapshot.selection.route_id == id {
                return Ok(Box::new(Session { model, backend,
                    device: snapshot.actual_device.as_u64().ok_or("identity_unknown")?,
                    options: instrument_options(&snapshot.selection)? }));
            }
        }
    }
    Err("route_changed")
}

fn separate(path: &Path, options: &Value, call: impl FnOnce(Value) -> Check<Value>) -> Check<Vec<TaskAudio>> {
    let reader = hound::WavReader::open(path).map_err(|_| "invalid_selection")?;
    if reader.spec().sample_rate != 44100 || reader.spec().channels != 2 || reader.duration() == 0 {
        return Err("invalid_selection");
    }
    // audio.cpp owns the window overlap and returns the already merged tail.
    let result = call(json!({"audio":path.to_str().ok_or("invalid_selection")?, "options":options}))?;
    let outputs = result["named_audio_outputs"].as_array().ok_or("invalid_stems")?;
    if outputs.len() != STEM_IDS.len() || !result["audio"].is_null() { return Err("invalid_stems"); }
    let tracks = acpp_server::task_audio(&result).map_err(|_| "invalid_stems")?;
    for (index, (track, output)) in tracks.iter().zip(outputs).enumerate() {
        if track.id.as_deref() != Some(STEM_IDS[index]) || track.channels != 2 || track.sample_rate != 44100
            || track.samples.len() != reader.duration() as usize * 2 || track.samples.iter().any(|v| !v.is_finite())
            || output.get("index").is_some_and(|v| v != index)
            || output.get("channels").is_some_and(|v| v != 2)
            || output.get("sample_rate").is_some_and(|v| v != 44100)
        {
            return Err("invalid_stems");
        }
    }
    Ok(tracks)
}

impl slots::Session<slots::Instruments> for Session {
    fn process(&mut self, path: PathBuf, cancelled: Cancel<'_>) -> Check<Vec<TaskAudio>> {
        let stop = AtomicBool::new(cancelled());
        let _held = acpp::one_at_a_time_or_cancel(acpp::backend_key(self.backend), &stop)
            .map_err(|_| "cancelled")?;
        let server = SERVERS.running(self.backend).filter(|s| s.alive()).ok_or("not_running")?;
        let config = server.config();
        let mut entries = config.models.iter().filter(|entry| entry.id == self.model);
        let entry = entries.next().ok_or("route_missing")?;
        if entries.next().is_some() || config.backend != self.backend || u64::from(config.device) != self.device
            || entry.family != "deformer" || entry.task != "sep" || entry.mode != Mode::Offline
            || !entry.load_options.is_empty() || !entry.session_options.is_empty()
            || !entry.default_request_options.is_empty()
        {
            return Err("generation_changed");
        }
        if cancelled() { return Err("cancelled"); }
        let tracks = separate(&path, &self.options, |payload|
            server.run_task(self.model, payload, &stop).map_err(|_| "separation_failed"))?;
        if !server.alive() || !SERVERS.running(self.backend).is_some_and(|s| Arc::ptr_eq(&s, &server)) {
            return Err("generation_changed");
        }
        Ok(tracks)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use base64::{engine::general_purpose::STANDARD, Engine};
    use crate::listening::process;

    fn fixture(model: &str) -> (Value, ProfileSelection) {
        let mut row = json!({
            "engine":"audio.cpp","family":"deformer","task":"sep","mode":Mode::Offline,"model":model,
            "backend":"cpu","planned_backend":"cpu","running":true,"installed":true,"available":true,
            "usable":true,"release_id":"fixture","generation":"one","actual_device":0,
            "protocol":"fixture","abi":"gguf","files":["weights"],"request_params":["audio_chunk_overlap_sec"]
        });
        row["route_id"] = super::super::route_id(&row).into();
        let selection = serde_json::from_value(json!({"route_id":row["route_id"]})).unwrap();
        (row, selection)
    }

    #[test]
    fn unavailable_variants_never_trust_a_claimed_release_or_another_stage() {
        for model in INSTRUMENT_MODELS {
            let (mut row, selection) = fixture(model);
            let resolve = |row: &Value| slots::resolve::<slots::Instruments>(
                "deformer", std::slice::from_ref(row), &selection, None).map(|bound| bound.is_some())
                .map_err(str::to_owned);
            assert_eq!(resolve(&row), Err("missing_release".into()));
            super::super::describe(std::slice::from_mut(&mut row));
            assert_eq!(row["selection_reason"], "missing_release");
            assert!(row["release_id"].is_null() && row["generation"].is_null());
            assert_eq!(row["selectable"], false);
            assert_eq!(resolve(&row), Err("missing_release".into()));
            assert!(slots::resolve::<slots::Ops>("deformer", &[row.clone()], &selection, None).unwrap().is_none());
            row["task"] = json!("asr");
            assert_eq!(resolve(&row), Ok(false));
        }
    }

    #[test]
    fn overlap_is_request_only_and_bounded_by_the_model_window() {
        let (_, selection) = fixture(INSTRUMENT_MODELS[0]);
        assert_eq!(instrument_options(&selection).unwrap(), json!({"audio_chunk_overlap_sec":2.0}));
        for value in [0.0, 1.25, 3.9, -0.1, 3.91, 4.0] {
            let field = json!({"audio_chunk_overlap_sec":value});
            let mut changed = selection.clone();
            changed.request = serde_json::from_value(field.clone()).unwrap();
            assert_eq!(instrument_options(&changed).is_ok(), (0.0..=3.9).contains(&value));
            changed.session = std::mem::take(&mut changed.request);
            assert!(instrument_options(&changed).is_err());
        }
        assert_eq!(instrument_options(&selection).unwrap(), json!({"audio_chunk_overlap_sec":2.0}));
    }

    fn wav(frames: usize, channels: u16) -> Vec<u8> {
        let mut bytes = std::io::Cursor::new(Vec::new());
        let mut writer = hound::WavWriter::new(&mut bytes, hound::WavSpec {
            sample_rate:44100, channels, sample_format:hound::SampleFormat::Int, bits_per_sample:16,
        }).unwrap();
        for i in 0..frames * channels as usize { writer.write_sample(i as i16).unwrap(); }
        writer.finalize().unwrap();
        bytes.into_inner()
    }

    fn outputs(audio: &[u8]) -> Value {
        let audio = STANDARD.encode(audio);
        json!({"named_audio_outputs":STEM_IDS.iter().enumerate().map(|(index, id)|
            json!({"index":index,"id":id,"audio":audio})).collect::<Vec<_>>()})
    }

    #[test]
    fn complete_named_outputs_only_with_exact_tail_and_index() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("selected.wav");
        let frames = 4 * 44100 + 1;
        let audio = wav(frames, 2);
        std::fs::write(&path, &audio).unwrap();
        let options = json!({"audio_chunk_overlap_sec":1.5});
        let tracks = separate(&path, &options, |payload| {
            assert_eq!(payload, json!({"audio":path,"options":{"audio_chunk_overlap_sec":1.5}}));
            Ok(outputs(&audio))
        }).unwrap();
        assert_eq!(tracks.len(), 12);
        assert!(tracks.iter().all(|track| track.samples.len() == frames * 2));
        let short = wav(8, 2);
        std::fs::write(&path, &short).unwrap();
        for case in 0..6 {
            let mut reply = outputs(&short);
            let named = reply["named_audio_outputs"].as_array_mut().unwrap();
            match case {
                0 => { named.pop(); }
                1 => named[1]["id"] = json!("drums"),
                2 => named[1]["index"] = json!(0),
                3 => named.swap(0, 1),
                4 => named[11]["audio"] = json!(STANDARD.encode(wav(7, 2))),
                _ => named[11]["audio"] = json!(STANDARD.encode(wav(8, 1))),
            }
            assert_eq!(separate(&path, &options, |_| Ok(reply)).err(), Some("invalid_stems"));
        }
    }

    #[tokio::test]
    async fn named_tracks_share_a_temporary_revision_bound_lease() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("selected.wav");
        let audio = wav(8, 2);
        std::fs::write(&path, &audio).unwrap();
        let options = instrument_options(&fixture(INSTRUMENT_MODELS[0]).1).unwrap();
        let tracks = separate(&path, &options, |_| Ok(outputs(&audio))).unwrap();
        process::deformer::check_preview(tracks).await;
    }

    #[test]
    fn resolver_rechecks_the_device_and_generation_before_engine_io() {
        let (mut row, mut selection) = fixture(INSTRUMENT_MODELS[0]);
        let mut registration = register().remove(0);
        registration.unit = Unit::Model { id: INSTRUMENT_MODELS[0], variant:"fixture",
            files:&[("weights","fixture.gguf")] };
        registration.protocol = "fixture";
        registration.abi = "gguf";
        registration.verify = |row| if row["release_id"] == "fixture" { Ok(()) } else { Err("missing_release") };
        let registry = slots::TestRegistry::new("deformer", vec![registration]).unwrap();
        row["targets"] = json!([{"targetId":"a","backend":"cpu","kind":"cpu","state":"ready"},
            {"targetId":"b","backend":"cpu","kind":"cpu","state":"ready"}]);
        assert!(registry.bind::<slots::Instruments>(&[row.clone()], &selection).is_err());
        selection.target_id = Some("a".into());
        row["plannedTargetId"] = json!("a");
        row["requestedTargetId"] = json!("a");
        let rows = [row];
        let bind = || registry.bind::<slots::Instruments>(&rows, &selection).unwrap().unwrap();
        assert!(bind().open_checked(&rows, &|| false).is_ok());
        for (field, value) in [("release_id",json!("other")), ("generation",json!("two")),
            ("installed",json!(false)), ("plannedTargetId",json!("b")), ("runningTargetId",json!("b"))] {
            let mut changed = rows.clone();
            changed[0][field] = value;
            assert!(bind().open_checked(&changed, &|| false).is_err());
        }
        assert_eq!(bind().run(&rows, PathBuf::new(), &|| true).err(), Some("cancelled"));
    }

    #[tokio::test]
    async fn http_and_mcp_reject_other_models_or_invalid_options_before_enqueue() {
        use axum::{extract::{State, Path}, http::{HeaderMap, StatusCode}};
        use crate::app::agent::{run_for_agent, tools};
        let root = tempfile::tempdir().unwrap();
        let state = crate::AppState::new(root.path());
        let tool = tools().iter().find(|tool| tool.name == "listen_process").unwrap();
        let (_, selection) = fixture(INSTRUMENT_MODELS[0]);
        let body = json!({"operation":"separate_instruments","model":selection.route_id,"rev":1,"start":0.2,
            "end":0.9,"profile":{"selection":selection,"release_id":"fixture","generation":"one"}});
        let (request, _) = process::deformer::parse(&serde_json::to_vec(&body).unwrap()).unwrap();
        assert_eq!((request.start, request.end), (0.2, 0.9));
        for (pointer, value) in [("/model",json!("roformer")), ("/profile/selection/request",
            json!({"audio_chunk_overlap_sec":4})), ("/profile/selection/session",json!({"weight_type":"f16"}))] {
            let mut invalid = body.clone();
            *invalid.pointer_mut(pointer).unwrap() = value;
            let response = process::process(State(state.clone()), Path("recording1".into()), HeaderMap::new(),
                invalid.to_string().into()).await;
            assert_eq!(response.status(), StatusCode::BAD_REQUEST);
            invalid["pid"] = json!("recording1");
            assert!(run_for_agent(tool, &invalid).await.is_err());
        }
        assert!(state.jobs.list(None).await.is_empty());
    }
}
