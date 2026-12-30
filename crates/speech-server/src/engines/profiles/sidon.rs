use super::{slots::{self, Cancel, Check, Handler, Registration, Route, Unit}, ProfileSnapshot};
use crate::engines::acpp;
use acpp_server::{Backend, Mode, SERVERS};
use serde_json::{json, Value};
use std::{path::{Path, PathBuf}, sync::{Arc, atomic::AtomicBool}};

const RELEASE: &str = "b0cc520b36ebcf0434a97184224a670677379895";

struct Variant {
    model: &'static str,
    variant: &'static str,
    files: &'static [(&'static str, &'static str)],
    bytes: u64,
    sha256: &'static str,
}

const VARIANTS: &[Variant] = &[
    Variant {
        model: "dialogue_sidon2_f16", variant: "f16",
        files: &[("weights", "DialogueSidon2-GGUF/dialogue-sidon2-f16.gguf")],
        bytes: 799487328, sha256: "fc325a1f0117db96d70003d82a5a14eb9346b9b1e892389e07784e5133de3021",
    },
    Variant {
        model: "dialogue_sidon2_q8_0", variant: "q8_0",
        files: &[("weights", "DialogueSidon2-GGUF/dialogue-sidon2-q8_0.gguf")],
        bytes: 625021280, sha256: "1eb1c8c54e97694a76d0b555e638510f899ab4d838bc4d790342d14d132f22a6",
    },
];

pub(super) fn register() -> Vec<Registration> {
    VARIANTS.iter().map(|v| Registration {
        route: Route { engine: "audio.cpp", family: "dialogue_sidon2", model: v.model, task: "sep", mode: Mode::Offline },
        unit: Unit::Model { id: v.model, variant: v.variant, files: v.files },
        protocol: "dialogue_sidon2", abi: "gguf",
        verify: |row| {
            if row["release_id"] != RELEASE || row["actual_device"].as_u64().is_none()
                || super::schema(row) != rules()
            {
                return Err("identity_unknown");
            }
            Ok(())
        },
        handler: Handler::Dialogue(plan),
    }).collect()
}

struct Session {
    variant: &'static Variant,
    backend: Backend,
    device: u64,
    options: Value,
}

fn identify(route: &str) -> Check<(&'static Variant, Backend)> {
    for variant in VARIANTS {
        for backend in [Backend::Cpu, Backend::Cuda, Backend::Vulkan, Backend::Metal] {
            let id = super::route_id(&json!({"engine":"audio.cpp","family":"dialogue_sidon2","model":variant.model,
                "task":"sep","mode":Mode::Offline,"planned_backend":acpp::backend_key(backend)}));
            if route == id {
                return Ok((variant, backend));
            }
        }
    }
    Err("route_changed")
}

pub(crate) fn sidon_route(route: &str) -> Check<&'static str> {
    identify(route).map(|(variant, _)| variant.variant)
}

fn plan(snapshot: &ProfileSnapshot, _: Cancel<'_>) -> Check<Box<dyn slots::Session<slots::Dialogue>>> {
    let (variant, backend) = identify(&snapshot.selection.route_id)?;
    Ok(Box::new(Session { variant, backend, options: options(&snapshot.selection)?,
        device: snapshot.actual_device.as_u64().ok_or("identity_unknown")? }))
}

pub(super) fn rules() -> Value {
    json!({"session":{}, "request":{
        "audio_chunk_duration_sec":{"type":"number","minimum":0.02,"maximum":120},
        "audio_chunk_overlap_sec":{"type":"number","minimum":0,"maximum":120}
    }})
}

pub(super) fn options(selection: &super::ProfileSelection) -> Check<Value> {
    selection.check_fields(&rules())?;
    let mut options = json!({"audio_chunk_duration_sec":30, "audio_chunk_overlap_sec":5});
    for (key, value) in &selection.request {
        options[key] = json!(value);
    }
    let duration = options["audio_chunk_duration_sec"].as_f64().ok_or("invalid_parameter")?;
    let overlap = options["audio_chunk_overlap_sec"].as_f64().ok_or("invalid_parameter")?;
    if overlap as f32 >= duration as f32 { return Err("invalid_parameter"); }
    Ok(options)
}

fn separate(path: &Path, frames: u32, options: &Value, call: impl FnOnce(Value) -> Check<Value>)
    -> Check<[Vec<f32>; 2]>
{
    // One native run owns all overlap matching and crossfades. Array position is not a stem identity.
    let result = call(json!({"audio":path.to_str().ok_or("invalid_selection")?, "options":options}))?;
    if result.get("audio").is_some() || result["named_audio_outputs"].as_array().map(Vec::len) != Some(2) {
        return Err("invalid_stems");
    }
    let mut stems = acpp_server::task_audio(&result).map_err(|_| "invalid_stems")?;
    for (stem, raw) in stems.iter().zip(result["named_audio_outputs"].as_array().ok_or("invalid_stems")?) {
        if stem.id.as_ref().is_none_or(|id| id.trim().is_empty() || id.trim() != id)
            || stem.sample_rate != 24000 || stem.channels != 1 || frames == 0
            || stem.samples.len() != frames as usize || stem.samples.iter().any(|x| !x.is_finite())
            || raw.get("sample_rate").is_some_and(|v| v != 24000)
            || raw.get("channels").is_some_and(|v| v != 1)
            || raw.get("start_sample").is_some_and(|v| v != 0)
            || raw.get("end_sample").is_some_and(|v| v != frames)
        {
            return Err("invalid_stems");
        }
    }
    stems.sort_by(|a, b| a.id.cmp(&b.id));
    let [a, b]: [acpp_server::TaskAudio; 2] = stems.try_into().map_err(|_| "invalid_stems")?;
    if a.id == b.id || (a.samples == b.samples && a.samples.iter().any(|&x| x != 0.0)) {
        return Err("invalid_stems");
    }
    Ok([a.samples, b.samples])
}

impl slots::Session<slots::Dialogue> for Session {
    fn process(&mut self, (path, frames): (PathBuf, u32), cancelled: Cancel<'_>) -> Check<[Vec<f32>; 2]> {
        let _held = crate::engines::asr::job_gate(acpp::backend_key(self.backend), || {
            if cancelled() { Err("cancelled".into()) } else { Ok(()) }
        }).map_err(|_| "cancelled")?;
        let server = SERVERS.running(self.backend).filter(|server| server.alive()).ok_or("not_running")?;
        let config = server.config();
        let v = self.variant;
        let mut entries = config.models.iter().filter(|entry| entry.id == v.model);
        let entry = entries.next().ok_or("route_missing")?;
        if entries.next().is_some() || config.backend != self.backend || u64::from(config.device) != self.device
            || entry.family != "dialogue_sidon2" || entry.task != "sep" || entry.mode != Mode::Offline
            || !entry.load_options.is_empty() || !entry.session_options.is_empty()
            || !entry.default_request_options.is_empty() || !entry.path.ends_with(v.files[0].1)
        {
            return Err("generation_changed");
        }
        if entry.path.metadata().map_err(|_| "verification_failed")?.len() != v.bytes
            || speech_setup::sha256_file(&entry.path, cancelled).map_err(|_| "verification_failed")?
                .ok_or("cancelled")? != v.sha256
        {
            return Err("verification_failed");
        }
        if cancelled() { return Err("cancelled"); }
        let tracks = separate(&path, frames, &self.options, |request| {
            let stop = AtomicBool::new(false);
            std::thread::scope(|scope| {
                let run = scope.spawn(|| server.run_task(v.model, request, &stop));
                while !run.is_finished() {
                    if cancelled() {
                        stop.store(true, std::sync::atomic::Ordering::SeqCst);
                        break;
                    }
                    std::thread::sleep(std::time::Duration::from_millis(50));
                }
                let result = run.join().map_err(|_| "sidon_failed")?;
                if cancelled() { return Err("cancelled"); }
                result.map_err(|_| "sidon_failed")
            })
        })?;
        if !server.alive() || !SERVERS.running(self.backend).is_some_and(|s| Arc::ptr_eq(&s, &server)) {
            return Err("generation_changed");
        }
        Ok(tracks)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::listening::process::sidon;
    use base64::{Engine, engine::general_purpose::STANDARD};

    fn fixture(index: usize) -> (Value, String) {
        let v = &VARIANTS[index];
        let mut row = json!({
            "engine":"audio.cpp", "family":"dialogue_sidon2", "model":v.model, "mode":"offline", "task":"sep",
            "planned_backend":"cpu", "backend":"cpu", "actual_device":0, "installed":true,
            "running":true, "available":true, "usable":true, "release_id":RELEASE, "runningReleaseId":RELEASE,
            "generation":"g1", "protocol":"dialogue_sidon2", "abi":"gguf", "files":["weights"],
            "request_params":["audio_chunk_duration_sec","audio_chunk_overlap_sec"]
        });
        super::super::describe(std::slice::from_mut(&mut row));
        let id = row["route_id"].as_str().unwrap().to_owned();
        row["packages"] = json!([{"route_id":id,"unitId":v.model,"variant":v.variant,"generation":"g1",
            "release_id":RELEASE,"selected":true,"installed":true,"busy":false,"restartRequired":false}]);
        (json!({"routes":[row]}), id)
    }

    #[test]
    fn both_variants_use_only_offline_sep_and_the_current_selected_package() {
        assert_ne!(fixture(0).1, fixture(1).1);
        for index in 0..2 {
            let (caps, id) = fixture(index);
            let bound = sidon::bind(&caps, &id, None).unwrap();
            assert!(slots::resolve::<slots::Ops>("sidon", caps["routes"].as_array().unwrap(),
                bound.selection(), None).unwrap().is_none());
            for (key, value) in [
                ("/release_id", json!("other")), ("/generation", json!("g2")), ("/task", json!("asr")),
                ("/profile_stage", json!("tts")), ("/installed", json!(false)), ("/packages/0/busy", json!(true)),
                ("/packages/0/selected", json!(false)), ("/packages/0/unitId", json!("other")),
                ("/packages/0/installed", json!(false)), ("/request_params", json!([])),
                ("/actual_device", json!(1)), ("/running", json!(false)),
            ] {
                let mut changed = caps.clone();
                *changed["routes"][0].pointer_mut(key).unwrap() = value;
                assert!(sidon::bind(&changed, &id, Some(bound.snapshot())).is_err(), "{key}");
            }
            assert_eq!(bound.run(caps["routes"].as_array().unwrap(), (PathBuf::new(), 1), &|| true),
                Err("cancelled"));
        }
    }

    #[test]
    fn changing_physical_target_on_the_same_backend_invalidates_the_binding() {
        let (mut caps, id) = fixture(0);
        let row = &mut caps["routes"][0];
        row["targets"] = json!([{"targetId":"one","backend":"cpu","kind":"cpu","state":"ready"},
            {"targetId":"two","backend":"cpu","kind":"cpu","state":"ready"}]);
        assert!(sidon::bind(&caps, &id, None).is_err());
        let switch = |caps: &mut Value, target: &str| {
            let row = &mut caps["routes"][0];
            for key in ["requestedTargetId", "plannedTargetId", "runningTargetId"] {
                row[key] = json!(target);
            }
            row["packages"][0]["targetId"] = json!(target);
            row["revision"] = json!("v1");
            row["packages"][0]["revision"] = json!("v1");
        };
        switch(&mut caps, "one");
        let bound = sidon::bind(&caps, &id, None).unwrap();
        switch(&mut caps, "two");
        assert!(sidon::bind(&caps, &id, Some(bound.snapshot())).is_err());
        assert!(sidon::bind(&caps, &id, None).is_ok());
    }

    #[tokio::test]
    async fn selected_request_is_validated_and_not_reused() {
        let (mut caps, id) = fixture(1);
        let defaults = sidon::bind(&caps, &id, None).unwrap();
        assert_eq!(options(defaults.selection()).unwrap(),
            json!({"audio_chunk_duration_sec":30,"audio_chunk_overlap_sec":5}));
        for request in [json!({"audio_chunk_duration_sec":0.01}), json!({"audio_chunk_duration_sec":121}),
            json!({"audio_chunk_overlap_sec":-1}), json!({"audio_chunk_overlap_sec":30}),
            json!({"audio_chunk_duration_sec":5}), json!({"audio":"path"})] {
            caps["routes"][0]["packages"][0]["request"] = request;
            assert!(sidon::bind(&caps, &id, None).is_err());
        }
        let request = json!({"audio_chunk_duration_sec":0.02,"audio_chunk_overlap_sec":0});
        caps["routes"][0]["packages"][0]["request"] = request.clone();
        assert!(sidon::bind(&caps, &id, Some(defaults.snapshot())).is_err());
        let bound = sidon::bind(&caps, &id, None).unwrap();
        let options = options(bound.selection()).unwrap();
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("selection.wav");
        let tone = |hz: f32| (0..491).map(|i| (std::f32::consts::TAU * hz * i as f32 / 24000.).sin() * 0.25)
            .collect::<Vec<_>>();
        let a = tone(440.);
        let b = tone(880.);
        let mix: Vec<_> = a.iter().zip(&b).map(|(x,y)| x+y).collect();
        crate::audio::wavio::write_mono_f32(&path, &mix, 24000).unwrap();
        let wav = |samples: &[f32], rate| {
            let file = dir.path().join("stem.wav");
            crate::audio::wavio::write_mono_f32(&file, samples, rate).unwrap();
            STANDARD.encode(std::fs::read(file).unwrap())
        };
        let first = json!({"id":"a","audio":wav(&a,24000)});
        let second = json!({"id":"b","audio":wav(&b,24000)});
        let run = |outputs: Value| separate(&path, 491, &options, |body| {
            assert_eq!(body, json!({"audio":path,"options":request}));
            Ok(json!({"named_audio_outputs":outputs}))
        });
        let tracks = run(json!([second,first])).unwrap();
        for (actual, expected) in tracks.iter().zip([a.clone(),b.clone()]) {
            assert!(actual.iter().zip(expected).all(|(x,y)| (x-y).abs() < 0.0001));
        }
        sidon::verify_lease(&id, tracks).await;
        let silent = wav(&[0.;491],24000);
        assert!(run(json!([{"id":"a","audio":silent},{"id":"b","audio":silent}])).is_ok());
        for outputs in [json!([first]), json!([first,second,second]), json!([first,first]),
            json!([first,{"id":"b","audio":first["audio"]}]), json!([first,{"audio":second["audio"]}]),
            json!([first,{"id":"b","audio":wav(&b[..490],24000)}]),
            json!([first,{"id":"b","audio":wav(&b,16000)}]),
            json!([first,{"id":"b","audio":second["audio"],"start_sample":1}])] {
            assert!(run(outputs).is_err());
        }
    }

    #[tokio::test]
    async fn incompatible_http_request_never_enqueues() {
        use axum::{extract::{State, Path}, http::{HeaderMap, StatusCode}};
        let root = tempfile::tempdir().unwrap();
        let state = crate::AppState::new(root.path());
        for model in ["roformer", "beat_this_final0", "../audio", ""] {
            let body = json!({"operation":"separate_dialogue","model":model,"rev":0,"start":0,"end":1});
            let response = crate::listening::process::process(State(state.clone()), Path("recording1".into()),
                HeaderMap::new(), body.to_string().into()).await;
            assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        }
        assert!(state.jobs.list(None).await.is_empty());
    }
}
