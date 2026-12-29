use super::{slots::{self, Cancel, Check, Handler, Registration, Route, Unit}, ProfileSnapshot};
use crate::engines::acpp;
use acpp_server::{Backend, Mode, SERVERS};
use serde_json::{json, Value};
use std::{path::{Path, PathBuf}, sync::{Arc, atomic::AtomicBool}};

const RELEASE: &str = "554dc10a5ddb4a3ae335687d659fb0b79fe6eca3";

struct Variant {
    model: &'static str,
    variant: &'static str,
    files: &'static [(&'static str, &'static str)],
    bytes: u64,
    sha256: &'static str,
}

const VARIANTS: &[Variant] = &[
    Variant {
        model: "beat_this_final0", variant: "final0",
        files: &[("weights", "Beat-This-GGUF/beat_this-final0.gguf")],
        bytes: 81028832, sha256: "9a910705036fde819f2a04bcac83650036870987a0ffbe4b3d8c808c10bcd3ad",
    },
    Variant {
        model: "beat_this_small0", variant: "small0",
        files: &[("weights", "Beat-This-GGUF/beat_this-small0.gguf")],
        bytes: 8421920, sha256: "326636a38f2aa53cca8de0273538eadeb719a59dc19e34d633eba2966c5e7cc3",
    },
];

pub(super) fn register() -> Vec<Registration> {
    VARIANTS.iter().map(|v| Registration {
        route: Route { engine: "audio.cpp", family: "beat_this", model: v.model, task: "midi", mode: Mode::Offline },
        unit: Unit::Model { id: v.model, variant: v.variant, files: v.files },
        protocol: "beat_this", abi: "gguf",
        verify: |row| {
            if row["release_id"] != RELEASE || row["actual_device"].as_u64().is_none()
                || !row["request_params"].as_array().is_some_and(|keys| keys.iter().any(|key| key == "output_format"))
            {
                return Err("identity_unknown");
            }
            Ok(())
        },
        handler: Handler::Beats(plan),
    }).collect()
}

struct Session {
    variant: &'static Variant,
    backend: Backend,
    device: u64,
}

fn identify(route: &str) -> Check<(&'static Variant, Backend)> {
    for variant in VARIANTS {
        for backend in [Backend::Cpu, Backend::Cuda, Backend::Vulkan, Backend::Metal] {
            let id = super::route_id(&json!({"engine":"audio.cpp","family":"beat_this","model":variant.model,
                "task":"midi","mode":Mode::Offline,"planned_backend":acpp::backend_key(backend)}));
            if route == id {
                return Ok((variant, backend));
            }
        }
    }
    Err("route_changed")
}

pub(crate) fn beat_route(route: &str) -> Check<&'static str> {
    identify(route).map(|(variant, _)| variant.variant)
}

fn plan(snapshot: &ProfileSnapshot, _: Cancel<'_>) -> Check<Box<dyn slots::Session<slots::Beats>>> {
    let (variant, backend) = identify(&snapshot.selection.route_id)?;
    Ok(Box::new(Session { variant, backend,
        device: snapshot.actual_device.as_u64().ok_or("identity_unknown")? }))
}

#[derive(Debug, serde::Deserialize, serde::Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub(crate) struct Marker {
    pub time: f64,
    pub downbeat: bool,
}

fn track(path: &Path, call: impl FnOnce(Value) -> Check<Value>) -> Check<Vec<Marker>> {
    #[derive(serde::Deserialize)]
    struct Timing { markers: Vec<Marker> }

    let result = call(json!({"audio":path.to_str().ok_or("invalid_selection")?,
        "options":{"output_format":"json"}}))?;
    let artifacts = acpp_server::task_artifacts(&result).map_err(|_| "invalid_artifacts")?;
    let [artifact] = artifacts.as_slice() else { return Err("invalid_artifacts") };
    let timing: Timing = serde_json::from_slice(&artifact.payload).map_err(|_| "invalid_markers")?;
    if timing.markers.is_empty() { return Err("empty_markers"); }
    Ok(timing.markers)
}

impl slots::Session<slots::Beats> for Session {
    fn process(&mut self, path: PathBuf, cancelled: Cancel<'_>) -> Check<Vec<Marker>> {
        use sha2::{Digest, Sha256};
        let stop = AtomicBool::new(cancelled());
        let _held = acpp::one_at_a_time_or_cancel(acpp::backend_key(self.backend), &stop)
            .map_err(|_| "cancelled")?;
        let server = SERVERS.running(self.backend).filter(|server| server.alive()).ok_or("not_running")?;
        let config = server.config();
        let v = self.variant;
        let mut entries = config.models.iter().filter(|entry| entry.id == v.model);
        let entry = entries.next().ok_or("route_missing")?;
        if entries.next().is_some() || config.backend != self.backend || u64::from(config.device) != self.device
            || entry.family != "beat_this" || entry.task != "midi" || entry.mode != Mode::Offline
            || !entry.load_options.is_empty() || !entry.session_options.is_empty()
            || !entry.default_request_options.is_empty() || !entry.path.ends_with(v.files[0].1)
        {
            return Err("generation_changed");
        }
        let mut file = std::fs::File::open(&entry.path).map_err(|_| "verification_failed")?;
        if file.metadata().map_err(|_| "verification_failed")?.len() != v.bytes {
            return Err("verification_failed");
        }
        let mut digest = Sha256::new();
        let mut buffer = [0; 65536];
        loop {
            if cancelled() { return Err("cancelled"); }
            let n = std::io::Read::read(&mut file, &mut buffer).map_err(|_| "verification_failed")?;
            if n == 0 { break; }
            digest.update(&buffer[..n]);
        }
        let hex: String = digest.finalize().iter().map(|b| format!("{b:02x}")).collect();
        if hex != v.sha256 { return Err("verification_failed"); }
        if cancelled() { return Err("cancelled"); }
        let markers = track(&path, |request| server.run_task(v.model, request, &stop).map_err(|_| "beat_failed"))?;
        if !server.alive() || !SERVERS.running(self.backend).is_some_and(|s| Arc::ptr_eq(&s, &server)) {
            return Err("generation_changed");
        }
        Ok(markers)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::listening::process::{beat, preview::PreviewInfo};
    use base64::{Engine, engine::general_purpose::STANDARD};

    fn fixture(index: usize) -> (Value, String) {
        let v = &VARIANTS[index];
        let mut row = json!({
            "engine":"audio.cpp", "family":"beat_this", "model":v.model, "mode":"offline", "task":"midi",
            "planned_backend":"cpu", "backend":"cpu", "actual_device":0, "installed":true,
            "running":true, "available":true, "usable":true, "release_id":RELEASE, "runningReleaseId":RELEASE,
            "generation":"g1", "protocol":"beat_this", "abi":"gguf", "files":["weights"],
            "request_params":["output_format"]
        });
        super::super::describe(std::slice::from_mut(&mut row));
        let id = row["route_id"].as_str().unwrap().to_owned();
        row["packages"] = json!([{"route_id":id,"unitId":v.model,"variant":v.variant,"generation":"g1",
            "release_id":RELEASE,"selected":true,"installed":true,"busy":false,"restartRequired":false}]);
        (json!({"routes":[row]}), id)
    }

    #[test]
    fn both_variants_use_only_offline_midi_and_the_current_selected_package() {
        assert_ne!(fixture(0).1, fixture(1).1);
        for index in 0..2 {
            let (caps, id) = fixture(index);
            let bound = beat::bind(&caps, &id, None).unwrap();
            assert!(slots::resolve::<slots::Ops>("beat", caps["routes"].as_array().unwrap(),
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
                assert!(beat::bind(&changed, &id, Some(bound.snapshot())).is_err(), "{key}");
            }
            assert_eq!(bound.run(caps["routes"].as_array().unwrap(), PathBuf::new(), &|| true),
                Err("cancelled"));
        }
    }

    #[test]
    fn changing_physical_target_on_the_same_backend_invalidates_the_binding() {
        let (mut caps, id) = fixture(0);
        let row = &mut caps["routes"][0];
        row["targets"] = json!([{"targetId":"one","backend":"cpu","kind":"cpu","state":"ready"},
            {"targetId":"two","backend":"cpu","kind":"cpu","state":"ready"}]);
        assert!(beat::bind(&caps, &id, None).is_err());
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
        let bound = beat::bind(&caps, &id, None).unwrap();
        switch(&mut caps, "two");
        assert!(beat::bind(&caps, &id, Some(bound.snapshot())).is_err());
        assert!(beat::bind(&caps, &id, None).is_ok());
    }

    #[test]
    fn json_only_and_source_coordinates_are_stable() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("selection.wav");
        crate::audio::wavio::write_mono_f32(&path, &[0.0; 8000], 8000).unwrap();
        let info = PreviewInfo { operation:"beat_markers".into(), project_id:"p".into(), rev:7,
            start:2.0, end:3.0, rate:8000, frames:8000, expires_at_ms:0 };
        let raw = track(&path, |payload| {
            assert_eq!(payload, json!({"audio":path,"options":{"output_format":"json"}}));
            let data = json!({"markers":[{"time":0.5,"downbeat":false},{"time":0.0,"downbeat":false},
                {"time":0.5,"downbeat":true}]});
            Ok(json!({"artifacts":[{"id":"test","kind":"custom","payload":STANDARD.encode(data.to_string())}]}))
        }).unwrap();
        let (frames, markers) = beat::coordinates(&info, &raw).unwrap();
        assert_eq!(frames, [0, 4000]);
        assert_eq!(json!(markers), json!([{"time":2.0,"downbeat":false},{"time":2.5,"downbeat":true}]));
        assert_eq!(beat::coordinates(&info, &raw).unwrap(), (frames, markers));
        for time in [f64::NAN, f64::INFINITY, -0.001, 1.0] {
            assert!(beat::coordinates(&info, &[Marker { time, downbeat:false }]).is_err());
        }
        for data in ["MThd", "{}", r#"{"markers":[]}"#, r#"{"markers":[{"time":"0","downbeat":true}]}"#] {
            assert!(track(&path, |_| Ok(json!({"artifacts":[{"id":"test","kind":"custom",
                "payload":STANDARD.encode(data)}]}))).is_err());
        }
        assert!(track(&path, |_| Ok(json!({"artifacts":[]}))).is_err());
    }

    #[tokio::test]
    async fn incompatible_http_request_never_enqueues() {
        use axum::{extract::{State, Path}, http::{HeaderMap, StatusCode}};
        let root = tempfile::tempdir().unwrap();
        let state = crate::AppState::new(root.path());
        for model in ["roformer", "beat_this_final0", "../audio", ""] {
            let body = json!({"operation":"beat_markers","model":model,"rev":0,"start":0,"end":1});
            let response = crate::listening::process::process(State(state.clone()), Path("recording1".into()),
                HeaderMap::new(), body.to_string().into()).await;
            assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        }
        assert!(state.jobs.list(None).await.is_empty());
    }
}
