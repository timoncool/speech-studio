use super::{slots::{self, Cancel, Check, Handler, Interval, Registration, Route, Unit}, ProfileSnapshot};
use crate::{audio::wavio, engines::acpp};
use acpp_server::{Backend, Mode, SERVERS};
use serde::Deserialize;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::sync::{Arc, atomic::AtomicBool};

const MODEL: &str = "gigaam_vad_f32";
const FAMILY: &str = "gigaam_vad";
const RELEASE: &str = "02bb829817f9ae563a8ca8c6b91bb42f62e11524";
const FILE: &str = "GigaAM-VAD-GGUF/gigaam-vad-f32.gguf";
const HASH: &str = "e520dc4193fc5f9f15f2a995db6341690368569b97c52b277fd3b8762bfd4cef";
const RATE: u32 = 16_000;

pub(super) fn register() -> Vec<Registration> {
    vec![Registration {
        route: Route { engine: "audio.cpp", family: FAMILY, model: MODEL, task: "vad", mode: Mode::Offline },
        unit: Unit::Model { id: "giga_vad", variant: "f32", files: &[("weights", FILE)] },
        protocol: FAMILY,
        abi: "gguf",
        verify: |row| {
            if row["release_id"] != RELEASE { return Err("missing_release"); }
            if row["backend"] != acpp::backend_key(Backend::Cpu) || row["actual_device"].as_u64().is_none() {
                return Err("unavailable");
            }
            let params = row["request_params"].as_array().ok_or("missing_contract")?;
            if !["segmentation", "threshold", "neg_threshold", "min_speech_duration_ms",
                "min_silence_duration_ms", "max_segment_duration_sec"].iter()
                .all(|key| params.iter().any(|param| param == *key))
            {
                return Err("missing_contract");
            }
            Ok(())
        },
        handler: Handler::Vad(|snapshot, _| Ok(Box::new(Detector::new(snapshot)?))),
    }]
}

#[derive(Deserialize)]
#[serde(default, deny_unknown_fields)]
struct Options {
    threshold: f64,
    neg_threshold: f64,
    min_speech_duration_ms: i32,
    min_silence_duration_ms: i32,
    max_segment_duration_sec: f64,
}

impl Default for Options {
    fn default() -> Self {
        Self { threshold: 0.5, neg_threshold: 0.35, min_speech_duration_ms: 100,
            min_silence_duration_ms: 100, max_segment_duration_sec: 30.0 }
    }
}

impl Options {
    fn payload(&self) -> Check<Value> {
        let max = self.max_segment_duration_sec;
        if !(0.0..=1.0).contains(&self.threshold) || !(0.0..self.threshold).contains(&self.neg_threshold)
            || !max.is_finite() || max < 1.0 || self.min_speech_duration_ms < 0
            || self.min_silence_duration_ms < 0 || f64::from(self.min_speech_duration_ms) > max * 1000.0
        {
            return Err("invalid_parameter");
        }
        Ok(json!({
            "segmentation":"speech", "threshold":self.threshold.to_string(),
            "neg_threshold":self.neg_threshold.to_string(),
            "min_speech_duration_ms":self.min_speech_duration_ms.to_string(),
            "min_silence_duration_ms":self.min_silence_duration_ms.to_string(),
            "max_segment_duration_sec":max.to_string()
        }))
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Response {
    timing: Timing,
    #[serde(default)]
    segments: Vec<Span>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Timing { wall_ms: f64 }

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Span { start_sample: usize, end_sample: usize, confidence: f64 }

fn detect(samples: &[f32], rate: u32, options: Value, run: impl FnOnce(Value) -> Check<Value>) -> Check<Vec<Interval>> {
    if rate == 0 || samples.is_empty() || !samples.iter().all(|s| s.is_finite()) {
        return Err("invalid_audio");
    }
    let frames = samples.len() as u128 * u128::from(RATE) / u128::from(rate);
    if frames == 0 || frames > u128::from(u32::MAX - 44) / 4 {
        return Err("invalid_audio");
    }
    let converted;
    let audio = if rate == RATE {
        samples
    } else {
        converted = wavio::to_16k(samples, rate);
        converted.as_slice()
    };
    let work = tempfile::tempdir().map_err(|_| "audio_io")?;
    let path = work.path().join("input.wav");
    wavio::write_mono_f32(&path, audio, RATE).map_err(|_| "audio_io")?;
    let result = run(json!({"audio":path.to_str().ok_or("invalid_audio")?, "options":options}))?;
    if result.get("error").is_some() { return Err("vad_failed"); }
    let response: Response = serde_json::from_value(result).map_err(|_| "invalid_response")?;
    if !response.timing.wall_ms.is_finite() || response.timing.wall_ms < 0.0 {
        return Err("invalid_response");
    }
    // Map absolute edges once, not rounded durations; the resampler truncates the final fractional sample.
    let original = |sample: usize| {
        if sample == audio.len() { samples.len() }
        else { ((sample as u128 * u128::from(rate) + 8000) / u128::from(RATE)) as usize }
    };
    let mut previous = 0;
    let mut intervals = Vec::with_capacity(response.segments.len());
    for span in response.segments {
        if span.start_sample < previous || span.end_sample <= span.start_sample || span.end_sample > audio.len()
            || !(0.0..=1.0).contains(&span.confidence)
        {
            return Err("invalid_response");
        }
        previous = span.end_sample;
        let start_sample = original(span.start_sample);
        let end_sample = original(span.end_sample);
        if start_sample >= end_sample { return Err("invalid_response"); }
        intervals.push(Interval { start_sample, end_sample });
    }
    Ok(intervals)
}

struct Detector {
    device: u64,
    options: Value,
}

impl Detector {
    fn new(snapshot: &ProfileSnapshot) -> Check<Self> {
        if !snapshot.selection.session.is_empty() { return Err("invalid_parameter"); }
        let options: Options = serde_json::from_value(json!(snapshot.selection.request)).map_err(|_| "invalid_parameter")?;
        Ok(Self { device: snapshot.actual_device.as_u64().ok_or("identity_unknown")?, options: options.payload()? })
    }
}

#[cfg(test)]
thread_local! {
    static TASK: std::cell::Cell<Option<fn(Value) -> Check<Value>>> = const { std::cell::Cell::new(None) };
}

impl slots::Session<slots::Vad> for Detector {
    fn process(&mut self, (samples, rate): (Vec<f32>, u32), cancelled: Cancel<'_>) -> Check<Vec<Interval>> {
        #[cfg(test)]
        if let Some(run) = TASK.with(|task| task.take()) {
            return detect(&samples, rate, self.options.clone(), run);
        }
        let backend = Backend::Cpu;
        let _held = crate::engines::asr::job_gate(acpp::backend_key(backend), || {
            if cancelled() { Err("cancelled".into()) } else { Ok(()) }
        }).map_err(|_| "cancelled")?;
        let server = SERVERS.running(backend).filter(|s| s.alive()).ok_or("not_running")?;
        let config = server.config();
        let mut entries = config.models.iter().filter(|entry| entry.id == MODEL);
        let entry = entries.next().ok_or("route_missing")?;
        if entries.next().is_some() || config.backend != backend || u64::from(config.device) != self.device
            || entry.family != FAMILY || entry.task != "vad" || entry.mode != Mode::Offline
            || !entry.load_options.is_empty() || !entry.session_options.is_empty()
            || !entry.default_request_options.is_empty() || !entry.path.ends_with(FILE)
        {
            return Err("generation_changed");
        }
        if std::fs::metadata(&entry.path).map_err(|_| "verification_failed")?.len() != 5_387_648 {
            return Err("verification_failed");
        }
        let bytes = std::fs::read(&entry.path).map_err(|_| "verification_failed")?;
        let hex: String = Sha256::digest(bytes).iter().map(|b| format!("{b:02x}")).collect();
        if hex != HASH { return Err("verification_failed"); }
        let intervals = detect(&samples, rate, self.options.clone(), |payload| {
            if cancelled() { return Err("cancelled"); }
            server.run_task(MODEL, payload, &AtomicBool::new(false)).map_err(|_| "vad_failed")
        })?;
        if !server.alive() || !SERVERS.running(backend).is_some_and(|s| Arc::ptr_eq(&s, &server)) {
            return Err("generation_changed");
        }
        Ok(intervals)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use super::super::{describe, ProfileSelection};

    const ORDINARY: &str = r#"{"segments":[{"start_sample":17280,"end_sample":72320,"confidence":0.995926},{"start_sample":97920,"end_sample":152320,"confidence":0.996277}],"timing":{"wall_ms":14.562}}"#;
    const SILENCE: &str = r#"{"timing":{"wall_ms":3.8118}}"#;

    fn fixture() -> (Vec<Value>, ProfileSelection) {
        let mut rows = vec![json!({
            "engine":"audio.cpp","family":FAMILY,"task":"vad","model":MODEL,"mode":Mode::Offline,
            "running":true,"usable":true,"installed":true,"available":true,"planned_backend":"cpu",
            "backend":"cpu","actual_device":0,"release_id":RELEASE,"generation":"g1","variant":"f32",
            "files":[FILE],"abi":"gguf","protocol":FAMILY,
            "request_params":["segmentation","threshold","neg_threshold","min_speech_duration_ms",
                "min_silence_duration_ms","max_segment_duration_sec"]
        })];
        describe(&mut rows);
        assert_eq!(rows[0]["profile_slug"], "giga_vad");
        assert_eq!(rows[0]["profile_stage"], "asr");
        let selection = serde_json::from_value(json!({"route_id":rows[0]["route_id"]})).unwrap();
        (rows, selection)
    }

    #[test]
    fn ordinary_then_quiet_and_silence_through_slot() {
        let (rows, selection) = fixture();
        let run = |call: fn(Value) -> Check<Value>| {
            let bound = slots::resolve::<slots::Vad>("giga_vad", &rows, &selection, None).unwrap().unwrap();
            TASK.with(|task| task.set(Some(call)));
            bound.run(&rows, (vec![0.0; 168640], RATE), &|| false).unwrap()
        };
        let intervals = run(|payload| {
            assert_eq!(payload["options"], json!({"segmentation":"speech","threshold":"0.5","neg_threshold":"0.35",
                "min_speech_duration_ms":"100","min_silence_duration_ms":"100","max_segment_duration_sec":"30"}));
            let path = std::path::Path::new(payload["audio"].as_str().unwrap());
            let (audio, rate) = wavio::read_mono_f32(path).unwrap();
            assert_eq!((audio.len(), rate), (168640, RATE));
            Ok(serde_json::from_str(ORDINARY).unwrap())
        });
        assert_eq!(json!(intervals), json!([{"start_sample":17280,"end_sample":72320},
            {"start_sample":97920,"end_sample":152320}]));
        assert!(run(|_| Ok(serde_json::from_str(SILENCE).unwrap())).is_empty());
        assert!(run(|_| Ok(json!({"timing":{"wall_ms":0},"segments":[]}))).is_empty());
    }

    #[test]
    fn invalid_results_are_not_silence() {
        for response in [
            json!({}), json!({"timing":{}}), json!({"timing":{"wall_ms":-1}}),
            json!({"timing":{"wall_ms":2},"error":"failed"}),
            json!({"timing":{"wall_ms":2},"segments":null}),
            json!({"timing":{"wall_ms":2},"segments":[{"start_sample":0,"end_sample":17,"confidence":1}]}),
            json!({"timing":{"wall_ms":2},"segments":[{"start_sample":2,"end_sample":2,"confidence":1}]}),
            json!({"timing":{"wall_ms":2},"segments":[{"start_sample":4,"end_sample":9,"confidence":1},
                {"start_sample":3,"end_sample":8,"confidence":1}]}),
        ] {
            assert!(detect(&[0.0; 16], RATE, json!({}), |_| Ok(response)).is_err());
        }
        assert_eq!(detect(&[0.0; 16], RATE, json!({}), |_| Err("transport")).err(), Some("transport"));
    }

    #[test]
    fn adjacent_edges_share_one_sample_after_resampling() {
        let samples = vec![0.0; 44101];
        let intervals = detect(&samples, 44100, json!({}), |_| Ok(json!({
            "timing":{"wall_ms":0.1},"segments":[{"start_sample":0,"end_sample":8001,"confidence":0.51},
                {"start_sample":8001,"end_sample":16000,"confidence":0.99}]
        }))).unwrap();
        assert_eq!(intervals[0].end_sample, 22053);
        assert_eq!(intervals[1].start_sample, 22053);
        assert_eq!(intervals[1].end_sample, samples.len());
    }

    #[test]
    fn speech_mode_preserves_a_long_monologue_without_longform_cuts() {
        let samples = vec![0.1; 16_000 * 61];
        let intervals = detect(&samples, RATE, Options::default().payload().unwrap(), |payload| {
            assert_eq!(payload["options"]["segmentation"], "speech");
            Ok(json!({"timing":{"wall_ms":19.3},"segments":[
                {"start_sample":0,"end_sample":samples.len(),"confidence":0.99}
            ]}))
        }).unwrap();
        assert_eq!(json!(intervals), json!([{"start_sample":0,"end_sample":samples.len()}]));
    }

    #[test]
    fn request_limits() {
        for options in [
            Options { threshold:f64::NAN, ..Default::default() },
            Options { neg_threshold:0.5, ..Default::default() },
            Options { threshold:1.1, ..Default::default() },
            Options { max_segment_duration_sec:f64::INFINITY, ..Default::default() },
            Options { min_silence_duration_ms:-1, ..Default::default() },
            Options { min_speech_duration_ms:30001, ..Default::default() },
        ] {
            assert!(options.payload().is_err());
        }
        assert!(serde_json::from_value::<Options>(json!({"endpoint_silence_ms":1})).is_err());
    }

    #[test]
    fn wrong_stage_package_target_and_stale_generation() {
        let (mut rows, mut selection) = fixture();
        assert!(slots::resolve::<slots::Asr>("giga_vad", &rows, &selection, None).unwrap().is_none());
        let bind = |rows: &[Value], selection: &ProfileSelection| {
            slots::resolve::<slots::Vad>("giga_vad", rows, selection, None).ok().flatten()
        };
        for (key, value) in [("release_id",json!("other")), ("variant",json!("other")),
            ("installed",json!(false)), ("task",json!("asr")), ("request_params",json!([]))]
        {
            let mut wrong = rows.clone();
            wrong[0][key] = value;
            assert!(bind(&wrong, &selection).is_none());
        }
        let bound = bind(&rows, &selection).unwrap();
        assert!(bound.run(&rows, (vec![], RATE), &|| true).err() == Some("cancelled"));
        rows[0]["targets"] = json!([{"targetId":"a","backend":"cpu","kind":"cpu","state":"ready"},
            {"targetId":"b","backend":"cpu","kind":"cpu","state":"ready"}]);
        rows[0]["plannedTargetId"] = json!("a");
        assert!(bind(&rows, &selection).is_none());
        selection.target_id = Some("b".into());
        assert!(bind(&rows, &selection).is_none());
        selection.target_id = Some("a".into());
        let bound = bind(&rows, &selection).unwrap();
        rows[0]["plannedTargetId"] = json!("b");
        assert_eq!(bound.run(&rows, (vec![], RATE), &|| false).err(), Some("target_conflict"));
        rows[0]["plannedTargetId"] = json!("a");
        let bound = bind(&rows, &selection).unwrap();
        rows[0]["generation"] = json!("g2");
        assert_eq!(bound.run(&rows, (vec![], RATE), &|| false).err(), Some("generation_changed"));
    }

    #[tokio::test]
    async fn listening_rejects_missing_selection_stale_revision_and_wrong_task() {
        use axum::{Router, body::{Body, to_bytes}, http::Request, routing::post};
        use tower::ServiceExt;
        use crate::listening::{self, ListenProject, TEST_LISTEN_API};

        let root = tempfile::tempdir().unwrap();
        let state = crate::AppState::new(root.path());
        let pid = "recording1";
        let mut project = ListenProject::new("Test", "source.wav", "local");
        project.lines.push(listening::Line { text:"old".into(), ..Default::default() });
        listening::save(&state.workspace, pid, &project).unwrap();
        let wav = listening::project_dir(&state.workspace, pid).join("source.wav");
        wavio::write_mono_f32(&wav, &[0.0; 160], RATE).unwrap();
        let router = Router::new().route("/listen/{pid}/transcribe", post(listening::http::transcribe))
            .with_state(state.clone());
        let (mut rows, selection) = fixture();
        rows[0]["task"] = json!("asr");
        let wrong = super::super::route_id(&rows[0]);
        for (route, rev, status) in [(&selection.route_id, 1, 400), (&selection.route_id, 0, 409), (&wrong, 1, 400)] {
            let args = json!({"operation":"vad_preview","route_id":route,"rev":rev,"recognition_generation":0});
            let request = Request::post("/listen/recording1/transcribe").body(Body::from(args.to_string())).unwrap();
            let response = router.clone().oneshot(request).await.unwrap();
            assert_eq!(response.status().as_u16(), status);
            let mut arguments = args;
            arguments["pid"] = json!(pid);
            let message = json!({"jsonrpc":"2.0","id":17,"method":"tools/call",
                "params":{"name":"listen_transcribe","arguments":arguments}});
            let request = Request::post("/mcp").header("host","127.0.0.1").header("content-type","application/json")
                .body(Body::from(message.to_string())).unwrap();
            let mcp = Router::new().route("/mcp", post(crate::mcp::handle_http));
            let response = TEST_LISTEN_API.scope(router.clone(), mcp.oneshot(request)).await.unwrap();
            let reply: Value = serde_json::from_slice(&to_bytes(response.into_body(), 65536).await.unwrap()).unwrap();
            assert_eq!(reply["result"]["isError"], true, "{reply}");
            assert_eq!(listening::load(&state.workspace, pid).unwrap().lines, project.lines);
        }
    }
}
