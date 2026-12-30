use super::{slots::{self, Cancel, Check, Handler, Registration, Route, Unit}, ProfileSnapshot};
use crate::engines::acpp;
use acpp_server::{Backend, Mode, SERVERS};
use serde_json::{json, Value};
use std::sync::{Arc, atomic::AtomicBool};

const MODEL: &str = "overtone_base_f16";

pub(super) fn register() -> Vec<Registration> {
    vec![Registration {
        route: Route { engine: "audio.cpp", family: "overtone", model: MODEL, task: "ops", mode: Mode::Offline },
        unit: Unit::Model { id: MODEL, variant: "base_f16", files: &[("weights", "Overtone-GGUF/overtone-base-f16.gguf")] },
        protocol: "overtone", abi: "gguf",
        // Candidate GGUF metadata is not a licensed, verified UP release.
        verify: |_| Err("missing_release"),
        handler: Handler::Ops(plan),
    }]
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Options {
    steps: Option<u8>,
    solver: Option<String>,
    seed: Option<u64>,
    audio_chunk_duration_sec: Option<f64>,
    audio_chunk_overlap_sec: Option<f64>,
}

fn options(fields: Value) -> Check<Value> {
    if !fields.as_object().is_some_and(|map| map.values().all(|value| !value.is_null())) {
        return Err("invalid_request");
    }
    let params: Options = serde_json::from_value(fields).map_err(|_| "invalid_request")?;
    let steps = params.steps.unwrap_or(2);
    let solver = params.solver.as_deref().unwrap_or("euler");
    let seed = params.seed.unwrap_or(42);
    let window = params.audio_chunk_duration_sec.unwrap_or(2.72);
    let overlap = params.audio_chunk_overlap_sec.unwrap_or(window / 4.0);
    if !(1..=16).contains(&steps) || !matches!(solver, "euler" | "midpoint")
        || seed > 9_007_199_254_740_991 || !(0.5..=30.0).contains(&window) || !(0.0..window).contains(&overlap)
    {
        return Err("invalid_request");
    }
    Ok(json!({"steps":steps, "solver":solver, "seed":seed,
        "audio_chunk_duration_sec":window, "audio_chunk_overlap_sec":overlap}))
}

struct Session {
    backend: Backend,
    device: u64,
    options: Value,
}

fn plan(snapshot: &ProfileSnapshot, cancelled: Cancel<'_>) -> Check<Box<dyn slots::Session<slots::Ops>>> {
    if cancelled() { return Err("cancelled"); }
    let selection = &snapshot.selection;
    if !selection.session.is_empty() || selection.resource.is_some() { return Err("unknown_session_parameter"); }
    for backend in [Backend::Cpu, Backend::Cuda, Backend::Vulkan, Backend::Metal] {
        let id = super::route_id(&json!({"engine":"audio.cpp","family":"overtone","model":MODEL,
            "task":"ops","mode":"offline","planned_backend":acpp::backend_key(backend)}));
        if selection.route_id == id {
            return Ok(Box::new(Session { backend,
                device: snapshot.actual_device.as_u64().ok_or("identity_unknown")?,
                options: options(json!(selection.request))?,
            }));
        }
    }
    Err("route_changed")
}

fn restore(samples: &[f32], options: &Value, call: impl FnOnce(Value) -> Check<Value>) -> Check<Vec<f32>> {
    if samples.is_empty() || samples.len() % 2 != 0 || samples.iter().any(|s| !s.is_finite()) {
        return Err("invalid_selection");
    }
    let dir = tempfile::tempdir().map_err(|_| "selection_io")?;
    let path = dir.path().join("selection.wav");
    let spec = hound::WavSpec { channels: 2, sample_rate: 48000, bits_per_sample: 32,
        sample_format: hound::SampleFormat::Float };
    let mut writer = hound::WavWriter::create(&path, spec).map_err(|_| "selection_io")?;
    for block in samples.chunks(8192) {
        if crate::jobs::cancelled() { return Err("cancelled"); }
        for &sample in block { writer.write_sample(sample).map_err(|_| "selection_io")?; }
    }
    writer.finalize().map_err(|_| "selection_io")?;
    let result = call(json!({"audio":path.to_str().ok_or("invalid_selection")?, "options":options}))?;
    if result.get("named_audio_outputs").is_some_and(|named| !named.as_array().is_some_and(Vec::is_empty))
        || result.get("sample_rate").is_some_and(|rate| rate != 48000)
        || result.get("channels").is_some_and(|channels| channels != 2)
    {
        return Err("invalid_audio");
    }
    let tracks = acpp_server::task_audio(&result).map_err(|_| "invalid_audio")?;
    let [track]: [acpp_server::TaskAudio; 1] = tracks.try_into().map_err(|_| "invalid_audio")?;
    if track.id.is_some() || track.channels != 2 || track.sample_rate != 48000
        || track.samples.len() != samples.len() || track.samples.iter().any(|s| !s.is_finite())
    {
        return Err("invalid_audio");
    }
    Ok(track.samples)
}

impl slots::Session<slots::Ops> for Session {
    fn process(&mut self, samples: Vec<f32>, cancelled: Cancel<'_>) -> Check<Vec<f32>> {
        let stop = AtomicBool::new(cancelled());
        let _held = acpp::one_at_a_time_or_cancel(acpp::backend_key(self.backend), &stop)
            .map_err(|_| "cancelled")?;
        let server = SERVERS.running(self.backend).filter(|s| s.alive()).ok_or("not_running")?;
        let config = server.config();
        let mut entries = config.models.iter().filter(|entry| entry.id == MODEL);
        let entry = entries.next().ok_or("route_missing")?;
        if entries.next().is_some() || config.backend != self.backend || u64::from(config.device) != self.device
            || entry.family != "overtone" || entry.task != "s2s" || entry.mode != Mode::Offline
            || !entry.load_options.is_empty() || !entry.session_options.is_empty()
            || !entry.default_request_options.is_empty()
        {
            return Err("generation_changed");
        }
        let result = restore(&samples, &self.options, |payload| {
            if cancelled() { return Err("cancelled"); }
            server.run_task(MODEL, payload, &stop).map_err(|_| "restoration_failed")
        })?;
        if cancelled() { return Err("cancelled"); }
        if !server.alive() || !SERVERS.running(self.backend).is_some_and(|current| Arc::ptr_eq(&server, &current)) {
            return Err("generation_changed");
        }
        Ok(result)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::listening::{self, process};
    use axum::{body::to_bytes, extract::{State, Path}, http::{HeaderMap, StatusCode}};
    use base64::{Engine, engine::general_purpose::STANDARD};

    fn fixture() -> (Value, super::super::ProfileSelection) {
        let mut row = json!({"engine":"audio.cpp","family":"overtone","model":MODEL,
            "task":"ops","mode":"offline","planned_backend":"cpu","backend":"cpu",
            "installed":true,"running":true,"usable":true,"available":true,
            "release_id":"unverified","generation":"g1","files":["weights"],
            "protocol":"overtone","abi":"gguf","actual_device":0});
        super::super::describe(std::slice::from_mut(&mut row));
        let selection = super::super::ProfileSelection {
            route_id: super::super::route_id(&row), session: Default::default(),
            request: Default::default(), resource: None, target_id: None,
        };
        (row, selection)
    }

    #[test]
    fn resolver_refuses_unapproved_release_and_foreign_bindings() {
        let (row, mut selection) = fixture();
        assert!(row["profile_slug"].is_null());
        assert_eq!(row["selection_reason"], "missing_release");
        assert_eq!(row["selectable"], false);
        let rows = std::slice::from_ref(&row);
        assert_eq!(slots::resolve::<slots::Ops>("overtone", rows, &selection, None).err(), Some("missing_release"));
        assert!(slots::resolve::<slots::Asr>("overtone", rows, &selection, None).unwrap().is_none());
        for (field, value) in [("model", json!("overtone_small_f16")), ("task", json!("asr")),
            ("installed", json!(false)), ("release_id", Value::Null)] {
            let mut changed = row.clone();
            changed[field] = value;
            assert!(slots::resolve::<slots::Ops>("overtone", &[changed], &selection, None).is_err());
        }
        selection.target_id = Some("removed".into());
        assert_eq!(slots::resolve::<slots::Ops>("overtone", rows, &selection, None).err(), Some("target_missing"));
    }

    #[test]
    fn resolver_rechecks_generation_and_physical_target_before_render() {
        let (mut row, mut selection) = fixture();
        let mut registrations = register();
        registrations[0].verify = |_| Ok(());
        let registry = slots::TestRegistry::new("overtone", registrations).unwrap();
        row["targets"] = json!([
            {"targetId":"one","backend":"cpu","kind":"cpu","state":"ready"},
            {"targetId":"two","backend":"cpu","kind":"cpu","state":"ready"}
        ]);
        row["revision"] = json!("v1");
        selection.target_id = Some("one".into());
        for key in ["requestedTargetId", "plannedTargetId", "runningTargetId"] {
            row[key] = json!("one");
        }
        let rows = std::slice::from_ref(&row);
        let bind = || registry.bind::<slots::Ops>(rows, &selection).unwrap().unwrap();
        assert_eq!(bind().run(rows, vec![0.0; 2], &|| true).err(), Some("cancelled"));
        for (key, value) in [("generation", "g2"), ("release_id", "foreign"),
            ("revision", "v2"), ("runningTargetId", "two")] {
            let mut switched = row.clone();
            switched[key] = json!(value);
            let expected = if key == "runningTargetId" { "target_conflict" } else { "generation_changed" };
            assert_eq!(bind().run(&[switched], vec![0.0; 2], &|| false).err(), Some(expected));
        }
    }

    #[test]
    fn request_scopes_and_limits() {
        let defaults = json!({"steps":2,"solver":"euler","seed":42,
            "audio_chunk_duration_sec":2.72,"audio_chunk_overlap_sec":0.68});
        assert_eq!(options(json!({})).unwrap(), defaults);
        for bad in [json!({"steps":0}), json!({"steps":17}), json!({"solver":"other"}),
            json!({"seed":-1}), json!({"audio_chunk_duration_sec":0.49}), json!({"audio_chunk_duration_sec":31}),
            json!({"audio_chunk_overlap_sec":2.72}), json!({"audio_chunk_overlap_sec":-1}),
            json!({"audio":"file"}), json!({"weight_type":"f16"}), json!({"steps":null})] {
            assert!(options(bad).is_err());
        }
        assert_eq!(options(json!({"audio_chunk_duration_sec":0.5})).unwrap()["audio_chunk_overlap_sec"], 0.125);
        assert_eq!(options(json!({})).unwrap(), defaults);
    }

    fn wav(samples: &[f32], channels: u16, sample_rate: u32) -> Value {
        let mut buffer = std::io::Cursor::new(Vec::new());
        let mut writer = hound::WavWriter::new(&mut buffer, hound::WavSpec {
            channels, sample_rate, bits_per_sample: 32, sample_format: hound::SampleFormat::Float,
        }).unwrap();
        for &s in samples { writer.write_sample(s).unwrap(); }
        writer.finalize().unwrap();
        json!({"audio":STANDARD.encode(buffer.into_inner())})
    }

    #[test]
    fn interleaved_native_overlap_is_not_faded_twice() {
        let samples: Vec<_> = (0..48000).flat_map(|i| {
            let phase = std::f32::consts::TAU * i as f32 / 48000.0;
            let left = (440.0 * phase).sin() * 0.25;
            match i {
                0..4000 => [0.0, 0.0],
                4000..8000 => [left, left],
                8000..12000 => [left, -left],
                _ => [left, (880.0 * phase).sin() * 0.5],
            }
        }).collect();
        let params = options(json!({"solver":"midpoint","steps":4,"audio_chunk_duration_sec":0.5})).unwrap();
        let actual = restore(&samples, &params, |payload| {
            assert_eq!(payload["options"], json!({"solver":"midpoint","steps":4,"seed":42,
                "audio_chunk_duration_sec":0.5,"audio_chunk_overlap_sec":0.125}));
            let path = payload["audio"].as_str().unwrap();
            let mut input = hound::WavReader::open(path).unwrap();
            assert_eq!((input.spec().channels, input.spec().sample_rate), (2, 48000));
            assert_eq!(input.samples::<f32>().collect::<Result<Vec<_>, _>>().unwrap(), samples);
            Ok(wav(&samples, 2, 48000))
        }).unwrap();
        assert_eq!(actual, samples);
        for bad in [wav(&[0.0; 4], 1, 48000), wav(&[0.0; 4], 2, 44100),
            wav(&[0.0; 2], 2, 48000), wav(&[f32::NAN; 4], 2, 48000), json!({})] {
            assert!(restore(&[0.0; 4], &params, |_| Ok(bad)).is_err());
        }
    }

    #[tokio::test]
    async fn incompatible_requests_never_enqueue() {
        use crate::app::agent::{run_for_agent, tools};
        let root = tempfile::tempdir().unwrap();
        let state = crate::AppState::new(root.path());
        let tool = tools().iter().find(|tool| tool.name == "listen_process").unwrap();
        for operation in ["restore_stereo", "overtone"] {
            let body = json!({"operation":operation,"model":"overtone","rev":1,"start":0,"end":1});
            let response = process::process(State(state.clone()), Path("recording1".into()),
                HeaderMap::new(), body.to_string().into()).await;
            assert_eq!(response.status(), StatusCode::BAD_REQUEST);
            let args = json!({"pid":"recording1","operation":operation,"model":"roformer",
                "rev":1,"start":0,"end":1});
            let error = run_for_agent(tool, &args).await.err().expect("foreign model accepted");
            assert!(error.contains("only isolate_speech with roformer"), "{error}");
        }
        assert!(state.jobs.list(None).await.is_empty());
    }

    #[tokio::test]
    async fn explicit_interval_copy_survives_preview_revocation() {
        let root = tempfile::tempdir().unwrap();
        let state = crate::AppState::new(root.path());
        let ws = &state.workspace;
        let pid = "recording1";
        let project = listening::ListenProject::new("original", "source.wav", "test");
        listening::save(ws, pid, &project).unwrap();
        let path = ws.join(pid).join("source.wav");
        let mut writer = hound::WavWriter::create(&path, hound::WavSpec {
            sample_rate: 48000, channels: 2, bits_per_sample: 16, sample_format: hound::SampleFormat::Int,
        }).unwrap();
        for frame in 0..48000 {
            let pair = if (12000..36000).contains(&frame) { [8192i16, -16384] } else { [0, 0] };
            for sample in pair { writer.write_sample(sample).unwrap(); }
        }
        writer.finalize().unwrap();
        let original = std::fs::read(&path).unwrap();
        let document = ws.join(pid).join("project.json");
        let before = std::fs::read(&document).unwrap();
        let rev = crate::app::project_revision_at(&ws.join(pid)).unwrap();
        let (_, selection) = fixture();
        let request = process::Request { operation:"overtone".into(), model:selection.route_id,
            rev, start:0.25, end:0.75 };
        let samples = [0.125f32, -0.75].repeat(24000);
        let id = request.overtone_preview(ws, pid, |input| {
            restore(&input, &options(json!({})).unwrap(), |payload| {
                let mut wav_in = hound::WavReader::open(payload["audio"].as_str().unwrap()).unwrap();
                assert_eq!(wav_in.samples::<f32>().collect::<Result<Vec<_>, _>>().unwrap(), input);
                Ok(wav(&samples, 2, 48000))
            }).unwrap()
        }).await;
        let preview = process::preview::resolve(ws, pid, &id, rev).unwrap();
        assert_eq!((preview.info.start, preview.info.end), (0.25, 0.75));
        let expected = std::fs::read(&preview.tracks[0]).unwrap();
        drop(preview);
        assert!(process::preview::resolve(ws, pid, &id, rev + 1).is_err());
        let response = process::process_copy(State(state.clone()), Path((pid.into(), id.clone())),
            json!({"rev":rev}).to_string().into()).await;
        assert_eq!(response.status(), StatusCode::OK);
        let bytes = to_bytes(response.into_body(), usize::MAX).await.unwrap();
        let copy: Value = serde_json::from_slice(&bytes).unwrap();
        process::Request::revoke_overtone(&id);
        assert!(process::preview::resolve(ws, pid, &id, rev).is_err());
        let new_pid = copy["project_id"].as_str().unwrap();
        assert_ne!(pid, new_pid);
        let saved = listening::load(ws, new_pid).unwrap();
        assert!(saved.lines.is_empty() && saved.made.is_none());
        assert_eq!(saved.duration, 0.5);
        assert_eq!(std::fs::read(ws.join(new_pid).join(saved.source)).unwrap(), expected);
        use tower::ServiceExt;
        let file = copy["export_file"].as_str().unwrap();
        let get = axum::http::Request::get(format!("/projects/{new_pid}/exports/{file}"))
            .header("host", "localhost").body(axum::body::Body::empty()).unwrap();
        let response = crate::build_router(state.clone()).oneshot(get).await.unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let bytes = to_bytes(response.into_body(), usize::MAX).await.unwrap();
        assert_eq!(bytes.as_ref(), expected.as_slice());
        let mut reader = hound::WavReader::new(std::io::Cursor::new(bytes)).unwrap();
        assert_eq!((reader.spec().sample_rate, reader.spec().channels, reader.duration()), (48000, 2, 24000));
        assert_eq!(reader.samples::<f32>().collect::<Result<Vec<_>, _>>().unwrap(), samples);
        assert_eq!(std::fs::read(path).unwrap(), original);
        assert_eq!(std::fs::read(document).unwrap(), before);
    }
}
