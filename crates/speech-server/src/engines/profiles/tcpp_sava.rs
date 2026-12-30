use super::slots::{Cancel, Check, Handler, Live, LiveFrame, LiveResult, Registration, Route, Session, Unit};
use super::ProfileSnapshot;
use crate::{app::component_sessions::Sessions, engines::acpp};
use acpp_server::{Backend, Mode, ModelEntry, SavaFrames};
use serde_json::{json, Value};
use std::{collections::VecDeque, path::Path, sync::atomic::{AtomicBool, Ordering}};

const RELEASE: &str = "14148ff23a26fb049b8491388b9b23c3ddd05834";
const BYTES: u64 = 51_863_008;
const WEIGHTS: &str = "sava/sava-F16.gguf";
const SHA256: &str = "55bd69f2f70d6636911bda005337cecd2652d7ba83deb28c26e694806755b1a6";
const FRAME: usize = 16_000 * 40 / 1000;
const LOOKAHEAD: usize = 3;

pub(super) fn register() -> Vec<Registration> {
    vec![Registration {
        route: Route {
            engine: "audio.cpp", family: "sava", model: "sava",
            task: "turn", mode: acpp_server::Mode::Streaming,
        },
        unit: Unit::Model { id: "tcpp_sava", variant: "f16", files: &[("weights", WEIGHTS)] },
        protocol: "sava",
        abi: "gguf",
        verify,
        handler: Handler::Live(|snapshot, cancelled| {
            if cancelled() { return Err("cancelled"); }
            let mut row = crate::components::capabilities::route("audio.cpp", "sava", "sava", "turn",
                Mode::Streaming, false);
            let backend = [Backend::Cpu, Backend::Cuda, Backend::Vulkan, Backend::Metal]
                .into_iter().find(|&backend| {
                    row["planned_backend"] = acpp::backend_key(backend).into();
                    super::route_id(&row) == snapshot.selection.route_id
                }).ok_or("backend_conflict")?;
            Ok(Box::new(Sava { profile: snapshot.clone(), backend }))
        }),
    }]
}

fn verify(row: &Value) -> Check<()> {
    let mut selected = row["packages"].as_array().ok_or("packages_absent")?.iter()
        .filter(|pkg| pkg["selected"] == true);
    let pkg = selected.next().ok_or("package_not_selected")?;
    if selected.next().is_some() || pkg["installed"] != true || pkg["restartRequired"] == true
        || row["restartRequired"] == true || !row["packageReason"].is_null()
        || pkg["unitId"] != "tcpp_sava" || pkg["variant"] != "f16"
        || row.get("variant").is_some_and(|variant| variant != "f16")
        || row["release_id"] != RELEASE || row["runningReleaseId"] != RELEASE
        || row.get("selectedReleaseId").is_some_and(|id| id != RELEASE)
        || row["files"] != json!([{"role":"weights","fileId":"tcpp_sava-weights","bytes":BYTES,"missing":false}])
    {
        return Err("missing_release");
    }
    if ["generation", "files", "release_id", "protocol", "abi", "route_id", "revision"].iter()
        .any(|key| pkg[*key] != row[*key]) || pkg["targetId"] != row["plannedTargetId"]
    {
        return Err("generation_changed");
    }
    if ![Backend::Cpu, Backend::Cuda, Backend::Vulkan, Backend::Metal].into_iter()
        .any(|backend| row["backend"] == acpp::backend_key(backend))
        || row["actual_device"].as_u64().is_none_or(|id| id > u32::MAX as u64)
        || (!row["requested_backend"].is_null() && row["requested_backend"] != "auto"
            && row["requested_backend"] != row["backend"])
        || (!row["requested_device"].is_null() && row["requested_device"] != "auto"
            && row["requested_device"] != row["actual_device"])
    {
        return Err("backend_conflict");
    }
    let target = row["targets"].as_array().and_then(|list| list.iter()
        .find(|t| t["targetId"] == row["plannedTargetId"])).ok_or("target_missing")?;
    if target["kind"] != row["backend"] || row["runningTargetId"] != row["plannedTargetId"]
        || row["requestedTargetId"].as_str().is_none_or(str::is_empty)
        || row["plannedTargetId"].as_str().is_none_or(str::is_empty)
        || row["revision"].as_str().is_none_or(str::is_empty)
    {
        return Err("target_conflict");
    }
    Ok(())
}

struct Sava {
    profile: ProfileSnapshot,
    backend: Backend,
}

impl Session<Live> for Sava {
    fn process(&mut self, input: LiveFrame, cancelled: Cancel<'_>) -> Check<LiveResult> {
        match input {
            LiveFrame::Flush | LiveFrame::Reset => Ok(LiveResult::Done),
            LiveFrame::Turn { pcm16k, root, models, threshold, stop, held } => {
                let stopped = || stop.load(Ordering::Acquire) || cancelled();
                if stopped() { return Err("cancelled"); }
                let result = self.detect(&root, &models, &pcm16k, threshold, held, &stop, &stopped);
                if stopped() { return Err("cancelled"); }
                Ok(LiveResult::Turn(result.map_err(String::from)))
            }
            _ => Err("unsupported_stage"),
        }
    }
}

impl Sava {
    fn detect(&self, root: &Path, models: &Path, pcm: &[f32], threshold: f64,
        held: Option<Backend>, stop: &AtomicBool, stopped: Cancel<'_>) -> Check<bool>
    {
        if pcm.is_empty() || pcm.len() > 8 * 16_000 || !pcm.iter().all(|x| x.is_finite())
            || !(0.0..=1.0).contains(&threshold)
        {
            return Err("invalid_frame");
        }
        let generation = self.profile.binding[3].as_str().ok_or("identity_unknown")?;
        let job = Sessions::pin_live(root, models).map_err(|_| "busy")?;
        let lease = job.acquire("tcpp_sava").map_err(|_| "resource_unverified")?;
        lease.confirm(generation, true).map_err(|_| "generation_changed")?;
        let path = lease.lookup(&format!("models/{WEIGHTS}")).map_err(|_| "invalid_layout")?;
        if path.metadata().map_err(|_| "resource_unverified")?.len() != BYTES
            || speech_setup::sha256_file(&path, stopped).map_err(|_| "resource_unverified")?
                .ok_or("cancelled")? != SHA256
        {
            return Err("pin_mismatch");
        }
        if stopped() { return Err("cancelled"); }
        let model = ModelEntry {
            id: "sava".into(), family: "sava".into(), path, task: "turn".into(), mode: Mode::Streaming,
            load_options: Default::default(), session_options: Default::default(),
            default_request_options: Default::default(), busy_timeout_ms: None, output_rate: None,
        };
        // LiveFrame::Turn carries overlapping windows, not deltas. Never append one to another.
        let run = |server: &acpp_server::Server| {
            if stopped() { return Err("cancelled"); }
            let config = server.config();
            if config.backend != self.backend || self.profile.actual_device != config.device {
                return Err("backend_conflict");
            }
            if config.models.iter().filter(|entry| entry.id == model.id).ne(std::iter::once(&model)) {
                return Err("unsupported_model");
            }
            let mut stream = server.sava_stream("sava").map_err(|_| "session_failed")?;
            Frames::new(threshold).stream(pcm.chunks(FRAME * 8), stopped, |chunk, flush| {
                stream.push(chunk, flush, stop).map_err(|_| "sava_stream_failed")
            })
        };
        // Overlap with ASR on the same device is safe only with a distinct process + gate.
        if held == Some(self.backend) && acpp::detector_gate("sava", acpp::backend_key(self.backend)).is_none() {
            return Err("busy");
        }
        let ended = super::analysis::with_pinned_server(&job, &self.profile, "sava", Some(&model), stopped, run)?;
        if stopped() { return Err("cancelled"); }
        let current = Sessions::pin_live(root, models).map_err(|_| "busy")?;
        current.acquire("tcpp_sava").and_then(|active| active.confirm(generation, true))
            .map_err(|_| "generation_changed")?;
        Ok(ended)
    }
}

struct Frames {
    threshold: f64,
    turns: VecDeque<f32>,
    paired: u64,
    heard: bool,
    confirmations: u8,
}

impl Frames {
    fn new(threshold: f64) -> Self {
        Self { threshold, turns: VecDeque::new(), paired: 0, heard: false, confirmations: 0 }
    }

    fn stream<'a>(mut self, chunks: impl Iterator<Item = &'a [f32]>, stopped: Cancel<'_>,
        mut process: impl FnMut(&[f32], bool) -> Check<SavaFrames>) -> Check<bool>
    {
        let mut samples: usize = 0;
        for (chunk, flush) in chunks.map(|pcm| (pcm, false)).chain(std::iter::once((&[][..], true))) {
            if stopped() { return Err("cancelled"); }
            samples += chunk.len();
            let output = process(chunk, flush);
            if stopped() { return Err("cancelled"); }
            let end = if flush { samples.div_ceil(FRAME) } else { samples / FRAME };
            self.join(output?, end as u64)?;
            if !flush && self.turns.len() != end.min(LOOKAHEAD) { return Err("invalid_frame"); }
        }
        if !self.turns.is_empty() { return Err("incomplete_speech"); }
        Ok(self.confirmations >= 2)
    }

    fn join(&mut self, output: SavaFrames, end: u64) -> Check<()> {
        let first = self.paired + self.turns.len() as u64;
        if output.first_frame != first
            || first.checked_add(output.turn.len() as u64) != Some(end)
            || output.speech_first_frame != self.paired
            || output.speech.len() > self.turns.len() + output.turn.len()
            || !output.turn.iter().chain(&output.speech).all(|p| (0.0..=1.0).contains(p))
        {
            return Err("invalid_frame");
        }
        // Speech already names its original frame. Only the unmatched turn suffix waits.
        let mut turns = output.turn.into_iter();
        for speech in output.speech {
            let turn = self.turns.pop_front().or_else(|| turns.next()).ok_or("invalid_frame")?;
            self.paired += 1;
            if speech >= 0.5 {
                self.heard = true;
                self.confirmations = 0;
            } else if self.heard && f64::from(turn) >= self.threshold {
                self.confirmations = self.confirmations.saturating_add(1);
            } else {
                self.confirmations = 0;
            }
        }
        if self.turns.len() + turns.len() > LOOKAHEAD { return Err("invalid_frame"); }
        self.turns.extend(turns);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engines::profiles::{describe, LiveProfile};
    use std::sync::Arc;

    fn output(first: u64, turn: &[f32], speech_first: u64, speech: &[f32]) -> SavaFrames {
        SavaFrames { first_frame: first, turn: turn.to_vec(),
            speech_first_frame: speech_first, speech: speech.to_vec() }
    }

    #[test]
    fn eng_routes_sava_live_reloads_only_the_streaming_detector() {
        let mut rows = [route()];
        describe(&mut rows);
        let id = rows[0]["route_id"].as_str().unwrap().to_owned();
        let saved: LiveProfile = serde_json::from_value(json!({"turn":id,"settings":{
            "turn":{"route_id":id}
        }})).unwrap();
        let (_, snapshot, plan) = saved.handler(&rows, &id, "turn").unwrap();
        let mut session = plan(&snapshot, &|| false).unwrap();
        assert!(matches!(session.process(LiveFrame::Flush, &|| false), Ok(LiveResult::Done)));
        rows[0]["runningReleaseId"] = json!("old");
        assert!(saved.handler(&rows, &id, "turn").is_err());
        rows[0]["runningReleaseId"] = json!(RELEASE);
        rows[0]["family"] = json!("smart_turn");
        rows[0]["route_id"] = super::super::route_id(&rows[0]).into();
        assert!(saved.handler(&rows, &id, "turn").is_err());
    }

    #[test]
    fn eng_routes_sava_live_delayed_speech_keeps_its_index_across_partial_feeds_and_flush() {
        let pcm = vec![0.1; FRAME * 4 + 17];
        let chunks = [&pcm[..13], &pcm[13..FRAME * 3], &pcm[FRAME * 3..]];
        let mut calls = [
            (Some(chunks[0]), output(0, &[], 0, &[])),
            (Some(chunks[1]), output(0, &[0.1, 0.2, 0.1], 0, &[])),
            (Some(chunks[2]), output(3, &[0.8], 0, &[0.9])),
            (None, output(4, &[0.9], 1, &[0.8, 0.7, 0.1, 0.2])),
        ].into_iter();
        let ended = Frames::new(0.5).stream(chunks.into_iter(), &|| false, |pcm, flush| {
            let (expected, reply) = calls.next().unwrap();
            assert_eq!((!flush).then_some(pcm), expected);
            if flush { assert!(pcm.is_empty()); }
            Ok(reply)
        }).unwrap();
        assert!(ended);
        assert!(calls.next().is_none());
    }

    #[test]
    fn eng_routes_sava_live_chunk_parity_and_configurable_threshold() {
        let turn = [0.1, 0.2, 0.9, 0.9, 0.1, 0.8, 0.75];
        let speech = [0.0, 0.0, 0.9, 0.8, 0.9, 0.1, 0.0];
        for length in [FRAME * 7, FRAME * 6 + 1] {
            let pcm = vec![0.1; length];
            for size in [37, FRAME, FRAME * 4 + 19, length] {
                for (threshold, expected) in [(0.75, true), (0.76, false)] {
                    let (mut samples, mut first, mut delayed) = (0usize, 0usize, 0usize);
                    let result = Frames::new(threshold).stream(pcm.chunks(size), &|| false, |chunk, flush| {
                        samples += chunk.len();
                        let end = if flush { turn.len() } else { samples / FRAME };
                        let ready = if flush { end } else { end.saturating_sub(3) };
                        let reply = output(first as u64, &turn[first..end], delayed as u64, &speech[delayed..ready]);
                        first = end;
                        delayed = ready;
                        Ok(reply)
                    });
                    assert_eq!(result, Ok(expected));
                    assert_eq!((samples, first, delayed), (length, 7, 7));
                }
            }
        }
    }

    #[test]
    fn eng_routes_sava_live_failed_or_cancelled_flush_discards_confirmations() {
        let pcm = [0.0; FRAME * 6];
        for cancel in [false, true] {
            let stop = AtomicBool::new(false);
            let stopped = || stop.load(Ordering::Acquire);
            let result = Frames::new(0.5).stream(pcm.chunks(pcm.len()), &stopped, |_, flush| {
                if !flush { return Ok(output(0, &[0.9; 6], 0, &[0.9, 0.0, 0.0])); }
                if !cancel { return Err("sava_stream_failed"); }
                stop.store(true, Ordering::Release);
                Ok(output(6, &[], 3, &[0.0; 3]))
            });
            assert_eq!(result, Err(if cancel { "cancelled" } else { "sava_stream_failed" }));
        }
    }

    #[test]
    fn eng_routes_sava_live_silence_single_score_and_resumed_speech_do_not_end_a_turn() {
        let mut frames = Frames::new(0.5);
        for i in 0..196 {
            frames.join(output(i, &[1.0], i, &[0.0]), i + 1).unwrap();
            assert!(frames.turns.is_empty());
        }
        assert_eq!(frames.confirmations, 0);
        frames.join(output(196, &[0.9, 0.9], 196, &[1.0, 0.0]), 198).unwrap();
        assert_eq!(frames.confirmations, 1);
        frames.join(output(198, &[0.9, 0.1], 198, &[1.0, 0.0]), 200).unwrap();
        assert_eq!(frames.confirmations, 0);
    }

    #[test]
    fn eng_routes_sava_live_only_streaming_audio_turn() {
        for (field, value) in [("task","vad"), ("mode","offline"), ("family","smart_turn"),
            ("model","smart_turn"), ("engine","transcribe.cpp")] {
            let mut rows = [route()];
            rows[0][field] = value.into();
            rows[0]["packages"][0]["route_id"] = super::super::route_id(&rows[0]).into();
            describe(&mut rows);
            let id = rows[0]["route_id"].as_str().unwrap();
            assert!(LiveProfile::default().handler(&rows, id, "turn").is_err());
            assert_ne!(rows[0]["profile_slug"], "tcpp_sava");
        }
    }

    #[test]
    fn eng_routes_sava_live_rejects_bad_clock_missing_speech_and_desynchronization() {
        for bad in [output(1, &[0.1], 0, &[]), output(0, &[0.1], 1, &[0.2]),
            output(0, &[0.1; 4], 0, &[]), output(0, &[f32::NAN], 0, &[0.1]),
            output(0, &[0.1], 0, &[1.1]), output(0, &[], 0, &[0.1])] {
            let end = bad.turn.len() as u64;
            assert_eq!(Frames::new(0.5).join(bad, end), Err("invalid_frame"));
        }
        let result = Frames::new(0.5).stream(std::iter::once(&[0.0][..]),
            &|| false, |_, flush| Ok(if !flush { output(0, &[], 0, &[]) }
                else { output(0, &[0.8], 0, &[]) }));
        assert_eq!(result.unwrap_err(), "incomplete_speech");
        for bad in [output(0, &[0.1; 2], 0, &[]), output(0, &[0.1], 0, &[0.1])] {
            let mut replies = std::iter::once(bad);
            assert_eq!(Frames::new(0.5).stream([0.0; FRAME].chunks(FRAME), &|| false,
                |_, _| Ok(replies.next().unwrap())), Err("invalid_frame"));
        }
    }

    #[test]
    fn eng_routes_sava_live_cancelled_reply_cannot_end_the_next_window() {
        let stop = AtomicBool::new(false);
        let stopped = || stop.load(Ordering::Acquire);
        let pcm = vec![0.0; FRAME * 3];
        let result = Frames::new(0.5).stream(pcm.chunks(FRAME * 3), &stopped, |_, _| {
            stop.store(true, Ordering::Release);
            Ok(output(0, &[0.1, 1.0, 1.0], 0, &[1.0, 0.0, 0.0]))
        });
        assert_eq!(result.unwrap_err(), "cancelled");
        stop.store(false, Ordering::Release);
        assert!(!Frames::new(0.5).stream(pcm.chunks(FRAME * 3), &stopped, |_, flush| {
            Ok(if !flush { output(0, &[1.0; 3], 0, &[]) }
                else { output(3, &[], 0, &[0.0; 3]) })
        }).unwrap());
    }

    fn route() -> Value {
        let mut row = json!({
            "engine":"audio.cpp","family":"sava","model":"sava","task":"turn","mode":"streaming",
            "installed":true,"available":true,"running":true,"usable":true,"backend":"cpu",
            "actual_device":0,"generation":"one","release_id":RELEASE,"variant":"f16",
            "protocol":"sava","abi":"gguf","runningReleaseId":RELEASE,"planned_backend":"cpu",
            "files":[{"role":"weights","fileId":"tcpp_sava-weights","bytes":51863008,"missing":false}],
            "revision":"map","plannedTargetId":"a","runningTargetId":"a","requestedTargetId":"a",
            "targets":[{"targetId":"a","kind":"cpu","backend":"cpu","state":"ready"}]
        });
        row["route_id"] = super::super::route_id(&row).into();
        row["packages"] = json!([{
            "unitId":"tcpp_sava","variant":"f16","selected":true,"installed":true,
            "targetId":"a","revision":"map","route_id":row["route_id"],"release_id":RELEASE,
            "protocol":"sava","abi":"gguf","files":row["files"],"generation":"one"
        }]);
        row
    }

    #[test]
    fn eng_routes_sava_live_resolver_binds_only_the_verified_turn_and_resets_even_on_stop() {
        let mut rows = [route()];
        describe(&mut rows);
        assert_eq!(rows[0]["profile_slug"], "tcpp_sava");
        assert_eq!(rows[0]["live_stage"], "turn");
        let id = rows[0]["route_id"].as_str().unwrap();
        let profile: LiveProfile = serde_json::from_value(json!({"turn":id})).unwrap();
        let (_, snapshot, plan) = profile.handler(&rows, id, "turn").unwrap();
        assert!(profile.handler(&rows, id, "asr").is_err());
        assert!(matches!(plan(&snapshot, &|| true), Err("cancelled")));
        let mut session = plan(&snapshot, &|| false).unwrap();
        let root = tempfile::tempdir().unwrap();
        let turn = |stop| LiveFrame::Turn {
            pcm16k: vec![0.5; FRAME], root: root.path().into(), models: root.path().join("models"),
            held: None, threshold: 0.5, stop: Arc::new(AtomicBool::new(stop)),
        };
        assert!(matches!(session.process(turn(true), &|| false), Err("cancelled")));
        assert!(matches!(session.process(LiveFrame::Reset, &|| true), Ok(LiveResult::Done)));
        assert!(matches!(session.process(turn(false), &|| false), Ok(LiveResult::Turn(Err(_)))));
        assert!(matches!(session.process(LiveFrame::Flush, &|| false), Ok(LiveResult::Done)));
        assert!(matches!(session.process(LiveFrame::Convert { pcm16k: vec![] }, &|| false),
            Err("unsupported_stage")));
    }

    #[test]
    fn eng_routes_sava_live_requires_one_matching_installed_package() {
        for (key, value) in [
            ("unitId", json!("smart_turn")), ("variant", json!("q8_0")), ("generation", json!("two")),
            ("release_id", json!("foreign")), ("targetId", json!("b")), ("revision", json!("stale")),
            ("route_id", json!("other")), ("selected", json!(false)), ("installed", json!(false)),
            ("restartRequired", json!(true)), ("files", json!([])), ("protocol", json!("smart_turn")),
            ("abi", json!("legacy")),
        ] {
            let mut rows = [route()];
            rows[0]["packages"][0][key] = value;
            describe(&mut rows);
            assert!(rows[0]["live_stage"].is_null(), "{key}");
            let id = rows[0]["route_id"].as_str().unwrap();
            assert!(LiveProfile::default().handler(&rows, id, "turn").is_err(), "{key}");
        }
        let mut row = route();
        let package = row["packages"][0].clone();
        row["packages"] = json!([package, package]);
        assert!(verify(&row).is_err());
        row["packages"] = json!([package]);
        row["files"][0]["fileId"] = "foreign-weights".into();
        row["packages"][0]["files"] = row["files"].clone();
        assert!(verify(&row).is_err());
    }

    #[test]
    fn eng_routes_sava_live_gpu_plan_is_not_replaced_by_cpu() {
        let mut rows = [route()];
        let row = &mut rows[0];
        let backend = acpp::backend_key(Backend::Cuda);
        row["backend"] = backend.into();
        row["planned_backend"] = backend.into();
        row["targets"][0]["kind"] = backend.into();
        row["targets"][0]["backend"] = backend.into();
        row["packages"][0]["route_id"] = super::super::route_id(row).into();
        describe(&mut rows);
        let id = rows[0]["route_id"].as_str().unwrap();
        let (_, snapshot, plan) = LiveProfile::default().handler(&rows, id, "turn").unwrap();
        assert!(plan(&snapshot, &|| false).is_ok());
        rows[0]["backend"] = "cpu".into();
        assert!(super::super::resolve(&rows, &snapshot.selection, Some(&snapshot)).is_err());
    }

    #[test]
    fn eng_routes_sava_live_changed_generation_or_physical_target_invalidates_the_snapshot() {
        let mut rows = [route()];
        rows[0]["targets"] = json!([
            {"targetId":"a","kind":"cpu","backend":"cpu","state":"ready"},
            {"targetId":"b","kind":"cpu","backend":"cpu","state":"ready"}
        ]);
        for key in ["requestedTargetId", "plannedTargetId", "runningTargetId"] {
            rows[0][key] = json!("a");
        }
        rows[0]["revision"] = json!("map");
        describe(&mut rows);
        let id = rows[0]["route_id"].as_str().unwrap().to_owned();
        let profile = LiveProfile::default();
        let (_, snapshot, _) = profile.handler(&rows, &id, "turn").unwrap();
        rows[0]["runningTargetId"] = json!("b");
        assert!(profile.handler(&rows, &id, "turn").is_err());
        rows[0]["runningTargetId"] = json!("a");
        rows[0]["generation"] = json!("two");
        rows[0]["packages"][0]["generation"] = json!("two");
        assert_eq!(super::super::resolve(&rows, &snapshot.selection, Some(&snapshot)),
            Err("generation_changed"));
    }

    #[test]
    fn eng_routes_sava_live_foreign_release_abi_device_and_settings_are_not_live() {
        for (field, value) in [("installed", json!(false)), ("release_id", json!("foreign")),
            ("packages", json!([])), ("abi", json!("legacy")), ("actual_device", json!("cuda")),
            ("requested_device", json!(1)), ("revision", json!("other")), ("targets", Value::Null),
            ("requestedTargetId", json!("missing")), ("variant", json!("q8_0"))] {
            let mut rows = [route()];
            rows[0][field] = value;
            describe(&mut rows);
            let id = rows[0]["route_id"].as_str().unwrap();
            assert!(LiveProfile::default().handler(&rows, id, "turn").is_err(), "{field}");
        }
        let mut rows = [route()];
        describe(&mut rows);
        let id = rows[0]["route_id"].as_str().unwrap();
        let profile: LiveProfile = serde_json::from_value(json!({"turn":id, "settings":{
            "turn":{"route_id":id,"request":{"seed":1}}
        }})).unwrap();
        assert!(profile.handler(&rows, id, "turn").is_err());
    }
}
