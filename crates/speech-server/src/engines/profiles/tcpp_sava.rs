use super::slots::{Cancel, Check, Handler, Live, LiveFrame, LiveResult, Registration, Route, Session, Unit};
use crate::app::component_sessions::Sessions;
use dub_tcpp::{
    metadata::{self, EngineRef, Timing},
    turn::{TurnInfo, TurnOutput, TurnSession},
    Build,
};
use serde_json::{json, Value};
use std::{collections::VecDeque, path::Path, sync::atomic::Ordering};

const RELEASE: &str = "14148ff23a26fb049b8491388b9b23c3ddd05834";
const SOURCE: &str = "739b7c9c9c8d18ab208f29a9bc7bb637b612b77a";
const WEIGHTS: &str = "sava/sava-F16.gguf";
const SHA256: &str = "55bd69f2f70d6636911bda005337cecd2652d7ba83deb28c26e694806755b1a6";
const FRAME: usize = 16_000 * 40 / 1000;
const LOOKAHEAD: usize = 3;

pub(super) fn register() -> Vec<Registration> {
    vec![Registration {
        route: Route {
            engine: "transcribe.cpp", family: "sava", model: "sava",
            task: "turn", mode: acpp_server::Mode::Streaming,
        },
        unit: Unit::Model { id: "tcpp_sava", variant: "f16", files: &[("weights", WEIGHTS)] },
        protocol: "sava",
        abi: "gguf",
        verify,
        handler: Handler::Live(|snapshot, cancelled| {
            if cancelled() { return Err("cancelled"); }
            let generation = snapshot.binding[3].as_str().ok_or("identity_unknown")?;
            Ok(Box::new(Sava { generation: generation.into() }))
        }),
    }]
}

fn verify(row: &Value) -> Check<()> {
    if row["release_id"] != RELEASE || row["variant"] != "f16"
        || row["files"] != json!([WEIGHTS]) || row["source_sha"] != SOURCE
        || row.get("runningReleaseId").is_some_and(|id| id != RELEASE)
    {
        return Err("missing_release");
    }
    if row["backend"] != "cpu" || row["actual_device"] != "cpu"
        || ["requested_backend", "requested_device"].iter().any(|&key|
            !row[key].is_null() && !matches!(row[key].as_str(), Some("auto" | "cpu")))
    {
        return Err("backend_conflict");
    }
    if let Some(targets) = row.get("targets") {
        let target = targets.as_array().and_then(|list| list.iter()
            .find(|t| t["targetId"] == row["plannedTargetId"])).ok_or("target_missing")?;
        if target["kind"] != "cpu" || row["runningTargetId"] != row["plannedTargetId"]
            || row["revision"].as_str().is_none_or(str::is_empty)
        {
            return Err("target_conflict");
        }
    } else if !row["plannedTargetId"].is_null() || !row["runningTargetId"].is_null() {
        return Err("target_missing");
    }
    Ok(())
}

struct Sava {
    generation: String,
}

impl Session<Live> for Sava {
    fn process(&mut self, input: LiveFrame, cancelled: Cancel<'_>) -> Check<LiveResult> {
        match input {
            LiveFrame::Flush | LiveFrame::Reset => Ok(LiveResult::Done),
            LiveFrame::Turn { pcm16k, root, models, threshold, stop, .. } => {
                let stopped = || stop.load(Ordering::Acquire) || cancelled();
                if stopped() { return Err("cancelled"); }
                let result = self.detect(&root, &models, &pcm16k, threshold, &stopped);
                if stopped() { return Err("cancelled"); }
                Ok(LiveResult::Turn(result))
            }
            _ => Err("unsupported_stage"),
        }
    }
}

impl Sava {
    fn detect(&self, root: &Path, models: &Path, pcm: &[f32], threshold: f64, stopped: Cancel<'_>)
        -> Result<bool, String>
    {
        if pcm.is_empty() || pcm.len() > 8 * 16_000 || !pcm.iter().all(|x| x.is_finite())
            || !(0.0..=1.0).contains(&threshold)
        {
            return Err("invalid_frame".into());
        }
        let snapshot = Sessions::pin_live(root, models).map_err(|e| e.to_string())?;
        let lease = snapshot.acquire("tcpp_sava").map_err(|e| e.to_string())?;
        lease.confirm(&self.generation, true).map_err(|e| e.to_string())?;
        let model = lease.lookup(&format!("models/{WEIGHTS}")).map_err(|e| e.to_string())?;
        let build = Build::Cpu;
        let library = lease.lookup(&format!("models/{}/{}", build.dir(), dub_tcpp::LIBRARY))
            .map_err(|e| e.to_string())?;
        let engine = EngineRef {
            engine_dir: library.parent().ok_or("invalid_layout")?, build, expected_sha: SOURCE,
        };
        let hash = speech_setup::sha256_file(&model, stopped).map_err(|e| e.to_string())?
            .ok_or("cancelled")?;
        if hash != SHA256 || model.metadata().map_err(|e| e.to_string())?.len() != 51_863_008 {
            return Err("pin_mismatch".into());
        }
        if stopped() { return Err("cancelled".into()); }
        let release = dub_tcpp::probe_release(engine.engine_dir, build, SOURCE)?;
        if release.source_sha != SOURCE || release.commit != &SOURCE[..12] || release.build != build
            || !release.turn || !release.device || !release.metadata_only
        {
            return Err("unsupported_abi".into());
        }
        if stopped() { return Err("cancelled".into()); }
        check_model(&metadata::probe_model(&engine, &model)?)?;
        if stopped() { return Err("cancelled".into()); }
        let devices = metadata::devices(&engine)?;
        let mut cpus = devices.iter().filter(|d| d.key.kind == "cpu");
        let cpu = cpus.next().ok_or("target_missing")?;
        if cpus.next().is_some() { return Err("target_conflict".into()); }
        if stopped() { return Err("cancelled".into()); }
        let mut session = TurnSession::open(&engine, &model, Some(&cpu.key))?;
        if session.actual_device().map(|d| &d.key) != Some(&cpu.key)
            || !session.actual_backend().eq_ignore_ascii_case("cpu")
        {
            return Err("backend_conflict".into());
        }
        // LiveFrame::Turn carries overlapping windows, not deltas. Never append one to another.
        let frames = Frames::new(session.info(), threshold)?;
        let ended = frames.stream(pcm.chunks(FRAME * 8), stopped, |chunk| match chunk {
            Some(samples) => session.feed(samples),
            None => session.flush(),
        })?;
        if stopped() { return Err("cancelled".into()); }
        let current = Sessions::pin_live(root, models).map_err(|e| e.to_string())?;
        current.acquire("tcpp_sava").and_then(|active| active.confirm(&self.generation, true))
            .map_err(|e| e.to_string())?;
        Ok(ended)
    }
}

fn check_model(probe: &metadata::ModelProbe) -> Check<()> {
    if probe.arch != "sava" || probe.variant != "sava" || probe.roles & metadata::TURN == 0
        || !probe.streaming || probe.sample_rate != Some(16_000) || probe.max_audio_ms.is_some()
        || !matches!(probe.max_timestamp, None | Some(Timing::None))
        || !probe.languages.is_empty() || probe.auto_language
    {
        return Err("unsupported_model");
    }
    Ok(())
}

struct Frames {
    threshold: f64,
    turns: VecDeque<f32>,
    paired: u64,
    heard: bool,
    confirmations: u8,
}

impl Frames {
    fn new(info: &TurnInfo, threshold: f64) -> Check<Self> {
        if !info.has_speech || info.sample_rate != 16_000 || info.frame_samples != FRAME as u32
            || info.max_audio_ms.is_some()
        {
            return Err("unsupported_mode");
        }
        Ok(Self { threshold, turns: VecDeque::new(), paired: 0, heard: false, confirmations: 0 })
    }

    fn stream<'a>(mut self, chunks: impl Iterator<Item = &'a [f32]>, stopped: Cancel<'_>,
        mut process: impl FnMut(Option<&[f32]>) -> Result<TurnOutput, String>) -> Result<bool, String>
    {
        let mut samples: usize = 0;
        for chunk in chunks.map(Some).chain(std::iter::once(None)) {
            if stopped() { return Err("cancelled".into()); }
            samples += chunk.map_or(0, |pcm| pcm.len());
            let output = process(chunk)?;
            if stopped() { return Err("cancelled".into()); }
            let end = if chunk.is_none() { samples.div_ceil(FRAME) } else { samples / FRAME };
            self.join(output, end as u64)?;
        }
        if !self.turns.is_empty() { return Err("incomplete_speech".into()); }
        Ok(self.confirmations >= 2)
    }

    fn join(&mut self, output: TurnOutput, end: u64) -> Check<()> {
        let first = self.paired + self.turns.len() as u64;
        if output.score.is_some() || output.ended.is_some() || output.first_frame != first
            || first.checked_add(output.turn.len() as u64) != Some(end)
            || (!output.speech.is_empty() && output.speech_first_frame != self.paired)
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
    use std::sync::{Arc, atomic::AtomicBool};

    fn info() -> TurnInfo {
        TurnInfo { sample_rate: 16_000, frame_samples: 640, max_audio_ms: None,
            has_speech: true, threshold: 0.5 }
    }

    fn output(first: u64, turn: &[f32], speech_first: u64, speech: &[f32]) -> TurnOutput {
        TurnOutput { score: None, ended: None, first_frame: first, turn: turn.to_vec(),
            speech_first_frame: speech_first, speech: speech.to_vec() }
    }

    #[test]
    fn eng_routes_sava_reloads_only_the_streaming_detector() {
        let mut rows = [route()];
        describe(&mut rows);
        let id = rows[0]["route_id"].as_str().unwrap().to_owned();
        let saved: LiveProfile = serde_json::from_value(json!({"turn":id,"settings":{
            "turn":{"route_id":id}
        }})).unwrap();
        let (_, snapshot, plan) = saved.handler(&rows, &id, "turn").unwrap();
        let mut session = plan(&snapshot, &|| false).unwrap();
        assert!(matches!(session.process(LiveFrame::Flush, &|| false), Ok(LiveResult::Done)));
        rows[0]["source_sha"] = json!("old");
        assert!(saved.handler(&rows, &id, "turn").is_err());
        rows[0]["family"] = json!("smart_turn");
        rows[0]["route_id"] = super::super::route_id(&rows[0]).into();
        assert!(saved.handler(&rows, &id, "turn").is_err());
    }

    #[test]
    fn delayed_speech_keeps_its_index_across_partial_feeds_and_flush() {
        let pcm = vec![0.1; FRAME * 4 + 17];
        let chunks = [&pcm[..13], &pcm[13..FRAME * 3], &pcm[FRAME * 3..]];
        let mut calls = [
            (Some(chunks[0]), output(0, &[], 0, &[])),
            (Some(chunks[1]), output(0, &[0.1, 0.2, 0.1], 0, &[])),
            (Some(chunks[2]), output(3, &[0.8], 0, &[0.9])),
            (None, output(4, &[0.9], 1, &[0.8, 0.7, 0.1, 0.2])),
        ].into_iter();
        let ended = Frames::new(&info(), 0.5).unwrap().stream(chunks.into_iter(), &|| false, |pcm| {
            let (expected, reply) = calls.next().unwrap();
            assert_eq!(pcm, expected);
            Ok(reply)
        }).unwrap();
        assert!(ended);
        assert!(calls.next().is_none());
    }

    #[test]
    fn silence_single_score_and_resumed_speech_do_not_end_a_turn() {
        let mut frames = Frames::new(&info(), 0.5).unwrap();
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
    fn vad_only_or_nonstreaming_metadata_cannot_authorize_turns() {
        let mut probe = metadata::ModelProbe {
            arch: "sava".into(), variant: "sava".into(), roles: metadata::VAD,
            sample_rate: Some(16_000), languages: vec![], auto_language: false,
            streaming: true, max_audio_ms: None, max_timestamp: None, vocabulary: false,
            buffered_stream: false, nemotron3_diar: false,
        };
        assert_eq!(check_model(&probe), Err("unsupported_model"));
        probe.roles |= metadata::TURN;
        assert_eq!(check_model(&probe), Ok(()));
        probe.streaming = false;
        assert_eq!(check_model(&probe), Err("unsupported_model"));
    }

    #[test]
    fn rejects_bad_clock_missing_speech_and_desynchronization() {
        for bad in [TurnInfo { has_speech: false, ..info() }, TurnInfo { frame_samples: 320, ..info() },
            TurnInfo { sample_rate: 8000, ..info() }] {
            assert!(Frames::new(&bad, 0.5).is_err());
        }
        for bad in [output(1, &[0.1], 0, &[]), output(0, &[0.1], 1, &[0.2]),
            output(0, &[0.1; 4], 0, &[]), output(0, &[f32::NAN], 0, &[0.1])] {
            let end = bad.turn.len() as u64;
            assert_eq!(Frames::new(&info(), 0.5).unwrap().join(bad, end), Err("invalid_frame"));
        }
        let result = Frames::new(&info(), 0.5).unwrap().stream(std::iter::once(&[0.0][..]),
            &|| false, |pcm| Ok(if pcm.is_some() { output(0, &[], 0, &[]) }
                else { output(0, &[0.8], 0, &[]) }));
        assert_eq!(result.unwrap_err(), "incomplete_speech");
    }

    #[test]
    fn cancelled_reply_cannot_end_the_next_window() {
        let stop = AtomicBool::new(false);
        let stopped = || stop.load(Ordering::Acquire);
        let pcm = vec![0.0; FRAME * 3];
        let result = Frames::new(&info(), 0.5).unwrap().stream(pcm.chunks(FRAME * 3), &stopped, |_| {
            stop.store(true, Ordering::Release);
            Ok(output(0, &[0.1, 1.0, 1.0], 0, &[1.0, 0.0, 0.0]))
        });
        assert_eq!(result.unwrap_err(), "cancelled");
        stop.store(false, Ordering::Release);
        assert!(!Frames::new(&info(), 0.5).unwrap().stream(pcm.chunks(FRAME * 3), &stopped, |chunk| {
            Ok(if chunk.is_some() { output(0, &[1.0; 3], 0, &[]) }
                else { output(3, &[], 0, &[0.0; 3]) })
        }).unwrap());
    }

    fn route() -> Value {
        json!({
            "engine":"transcribe.cpp","family":"sava","model":"sava","task":"turn","mode":"streaming",
            "installed":true,"available":true,"running":true,"usable":true,"backend":"cpu",
            "actual_device":"cpu","generation":"one","release_id":RELEASE,"variant":"f16",
            "protocol":"sava","abi":"gguf","files":[WEIGHTS],"source_sha":SOURCE
        })
    }

    #[test]
    fn live_resolver_binds_only_the_verified_turn_and_resets_even_on_stop() {
        let mut rows = [route()];
        describe(&mut rows);
        assert_eq!(rows[0]["profile_slug"], "tcpp_sava");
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
        assert!(dub_tcpp::probe_release(root.path(), Build::Cpu, SOURCE).is_err());
    }

    #[test]
    fn changed_generation_or_physical_target_invalidates_the_snapshot() {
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
        assert_eq!(super::super::resolve(&rows, &snapshot.selection, Some(&snapshot)),
            Err("generation_changed"));
    }

    #[test]
    fn foreign_release_abi_device_and_settings_are_not_live() {
        for (field, value) in [("installed", json!(false)), ("release_id", json!("foreign")),
            ("source_sha", json!("other")), ("abi", json!("legacy")), ("actual_device", json!("cuda")),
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
