use super::slots::{Cancel, Check, Diar, Handler, Registration, Route, Session, Unit};
use super::ProfileSnapshot;
use dub_asr::Turn;
use dub_tcpp::diar::{DiarInfo, DiarPreset, DiarSession, DiarSnapshot};
use dub_tcpp::metadata::{self, DeviceKey, EngineRef, ModelProbe, Timing};
use dub_tcpp::Build;
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::io::Read;
use std::path::{Path, PathBuf};

const MODEL: &str = "Nemotron-3-Diarization";
const ARCH: &str = "nemotron3_diar";
const UNIT: &str = "tcpp-nemotron3-diar";
const WEIGHTS: &str = "tcpp-nemotron3-diar/Nemotron-3-Diarization-Q8_0.gguf";
const REVISION: &str = "dfb4385f5adcd8a108821404b787dbf3835b4590";
const SHA256: &str = "8bb6dbb3de10c94f2b413e83e0219f6a7c4a86e3a9be3074e2b46e17b9770028";
const RATE: u32 = 16_000;

pub(super) fn register() -> Vec<Registration> {
    vec![Registration {
        route: Route {
            engine: "transcribe.cpp", family: ARCH, model: MODEL,
            task: "diar", mode: acpp_server::Mode::Offline,
        },
        unit: Unit::Model { id: UNIT, variant: "q8_0", files: &[("weights", WEIGHTS)] },
        protocol: ARCH,
        abi: "gguf",
        verify,
        handler: Handler::Diar(plan),
    }]
}

// The server probe must bind the engine and physical device into the same immutable
// files identity as the weights. None of these coordinates come from ProfileSelection.
#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Evidence {
    sha256: String,
    engine_unit: String,
    engine_generation: String,
    source_sha: String,
    backend: String,
    kind: String,
    uuid: Option<String>,
    id: Option<String>,
    target: Option<String>,
    language: String,
}

fn evidence(files: &Value) -> Check<Evidence> {
    let [proof]: [Evidence; 1] = serde_json::from_value(files.clone()).map_err(|_| "identity_unknown")?;
    if proof.sha256 != SHA256 || proof.engine_generation.is_empty() || proof.source_sha.len() != 40
        || !proof.source_sha.bytes().all(|b| b.is_ascii_hexdigit())
    {
        return Err("missing_release");
    }
    if proof.language != "en" { return Err("unsupported_language"); }
    Ok(proof)
}

fn verify(row: &Value) -> Check<()> {
    if row["release_id"] != REVISION || row["variant"] != "q8_0" || row["restartRequired"] == true
        || row["runningReleaseId"].as_str().is_some_and(|id| id != REVISION)
    {
        return Err("missing_release");
    }
    let proof = evidence(&row["files"])?;
    if row["backend"] != proof.backend || row["actual_device"].as_str().is_none_or(str::is_empty)
        || proof.kind.trim().is_empty() || proof.target.as_deref() != row["plannedTargetId"].as_str()
        || row["runningTargetId"] != row["plannedTargetId"]
        || row.get("targets").is_some() != proof.target.is_some()
        || (proof.target.is_some() && row["revision"].as_str().is_none_or(str::is_empty))
        || (proof.target.is_none() && !row["requestedTargetId"].is_null())
    {
        return Err("device_changed");
    }
    build(&proof)?;
    Ok(())
}

fn build(proof: &Evidence) -> Check<Build> {
    let build = Build::ALL.into_iter().find(|b| b.dir() == proof.engine_unit).ok_or("unsupported_abi")?;
    let backend = match build {
        Build::Cpu => "cpu",
        Build::Cuda | Build::Cuda12 => "cuda",
        Build::Vulkan => "vulkan",
    };
    if proof.backend != backend { return Err("backend_conflict"); }
    Ok(build)
}

struct Offline {
    generation: String,
    proof: Evidence,
    device_name: String,
}

fn plan(profile: &ProfileSnapshot, cancelled: Cancel<'_>) -> Check<Box<dyn Session<Diar>>> {
    if cancelled() { return Err("cancelled"); }
    let binding = &profile.binding;
    Ok(Box::new(Offline {
        generation: binding[3].as_str().ok_or("generation_changed")?.into(),
        proof: evidence(&binding[4])?,
        device_name: profile.actual_device.as_str().ok_or("device_changed")?.into(),
    }))
}

fn check_model(model: &ModelProbe) -> Check<()> {
    if model.arch != ARCH || model.variant != MODEL || model.roles != metadata::DIARIZE
        || !model.nemotron3_diar || model.sample_rate != Some(RATE)
        || !matches!(model.max_timestamp, None | Some(Timing::None))
        || model.languages.iter().any(|lang| lang != "en")
    {
        return Err("unsupported_model");
    }
    Ok(())
}

fn check_release(engine: &EngineRef<'_>) -> Check<()> {
    let probe = dub_tcpp::probe_release(engine.engine_dir, engine.build, engine.expected_sha)
        .map_err(|_| "unverified_release")?;
    if !probe.metadata_only || !probe.device || !probe.diar || probe.build != engine.build
        || probe.source_sha != engine.expected_sha || probe.source_sha.get(..12) != Some(probe.commit.as_str())
    {
        return Err("unsupported_abi");
    }
    Ok(())
}

impl Session<Diar> for Offline {
    fn process(&mut self, (wav, count): (PathBuf, u8), cancelled: Cancel<'_>) -> Check<Vec<Turn>> {
        if cancelled() { return Err("cancelled"); }
        let job = crate::jobs::current_components().ok_or("missing_job_snapshot")?;
        let build = build(&self.proof)?;
        let runtime = job.acquire(build.dir()).map_err(|_| "missing_release")?;
        let weights = job.acquire(UNIT).map_err(|_| "missing_weights")?;
        if runtime.generation() != self.proof.engine_generation || weights.generation() != self.generation {
            return Err("generation_changed");
        }
        let library = runtime.lookup(&format!("models/{}/{}", build.dir(), dub_tcpp::LIBRARY))
            .map_err(|_| "invalid_layout")?;
        let path = weights.lookup(&format!("models/{WEIGHTS}")).map_err(|_| "invalid_layout")?;
        let mut file = std::fs::File::open(&path).map_err(|_| "missing_weights")?;
        let mut hash = Sha256::new();
        let mut size = 0;
        let mut chunk = [0; 65536];
        loop {
            if cancelled() { return Err("cancelled"); }
            let n = file.read(&mut chunk).map_err(|_| "weights_read_failed")?;
            if n == 0 { break; }
            hash.update(&chunk[..n]);
            size += n;
        }
        if size != 108_664_384 || hash.finalize().iter().map(|b| format!("{b:02x}")).collect::<String>() != SHA256 {
            return Err("weights_changed");
        }
        if cancelled() { return Err("cancelled"); }
        let engine = EngineRef {
            engine_dir: library.parent().ok_or("invalid_layout")?, build, expected_sha: &self.proof.source_sha,
        };
        runtime.confirm(&self.proof.engine_generation, false).map_err(|_| "generation_changed")?;
        check_release(&engine)?;
        let model = metadata::probe_model(&engine, &path).map_err(|_| "model_probe_failed")?;
        check_model(&model)?;
        let key = DeviceKey {
            kind: self.proof.kind.clone(), uuid: self.proof.uuid.clone(), id: self.proof.id.clone(),
        };
        let devices = metadata::devices(&engine).map_err(|_| "device_unavailable")?;
        if devices.iter().filter(|d| d.key == key).count() != 1 { return Err("device_unavailable"); }
        if cancelled() { return Err("cancelled"); }
        let mut session = DiarSession::open(&engine, &path, Some(&key)).map_err(|_| "diar_open_failed")?;
        if !session.actual_backend().eq_ignore_ascii_case(&self.proof.backend)
            || session.actual_device().is_none_or(|d| d.key != key || d.name != self.device_name)
        {
            return Err("device_changed");
        }
        let info = session.info().clone();
        run(&wav, count, &info, model.max_audio_ms, cancelled, |pcm, preset| {
            let job = crate::jobs::current().ok_or("missing_job_snapshot")?;
            let stop = session.cancel_flag();
            std::thread::scope(|scope| {
                let (done, waiting) = std::sync::mpsc::channel::<()>();
                scope.spawn(move || {
                    while let Err(std::sync::mpsc::RecvTimeoutError::Timeout) =
                        waiting.recv_timeout(std::time::Duration::from_millis(25))
                    {
                        if job.is_cancelled() {
                            stop.store(true, std::sync::atomic::Ordering::Release);
                            break;
                        }
                    }
                });
                let output = session.run(pcm, preset);
                drop(done);
                if cancelled() { return Err("cancelled"); }
                output.map_err(|_| "diar_failed")
            })
        })
    }
}

fn run(wav: &Path, count: u8, info: &DiarInfo, limit: Option<u64>, cancelled: Cancel<'_>,
    infer: impl FnOnce(&[f32], DiarPreset) -> Check<DiarSnapshot>) -> Check<Vec<Turn>>
{
    let max = info.max_speakers.min(8);
    if max == 0 || count == 1 || u32::from(count) > max { return Err("invalid_speaker_count"); }
    if cancelled() { return Err("cancelled"); }
    let (pcm, rate) = crate::audio::wavio::read_mono_f32(wav).map_err(|_| "audio_read_failed")?;
    if rate != RATE || rate != info.sample_rate || pcm.is_empty() || pcm.iter().any(|v| !v.is_finite()) {
        return Err("invalid_audio");
    }
    let duration = (pcm.len() as u64).div_ceil(16);
    if limit.is_some_and(|ms| duration > ms) { return Err("audio_too_long"); }
    if cancelled() { return Err("cancelled"); }
    let result = infer(&pcm, DiarPreset::Default)?;
    if cancelled() { return Err("cancelled"); }
    let mut snapshot = DiarSnapshot { processed_ms: 0, segments: Vec::new() };
    replace(&mut snapshot, result, max, duration)?;
    if snapshot.segments.iter().any(|s| s.open) { return Err("incomplete_snapshot"); }
    let speakers: std::collections::BTreeSet<_> = snapshot.segments.iter().map(|s| s.speaker_id).collect();
    if count != 0 && speakers.len() != usize::from(count) { return Err("speaker_count_mismatch"); }
    let mut turns: Vec<_> = snapshot.segments.into_iter().map(|s| Turn {
        start: s.t0_ms as f64 / 1000.0, end: s.t1_ms as f64 / 1000.0, speaker: (s.speaker_id - 1) as i32,
    }).collect();
    turns.sort_by(|a, b| a.start.total_cmp(&b.start));
    Ok(turns)
}

fn replace(current: &mut DiarSnapshot, next: DiarSnapshot, max: u32, duration: u64) -> Check<()> {
    if next.processed_ms < current.processed_ms || next.processed_ms > duration {
        return Err("invalid_position");
    }
    for segment in &next.segments {
        if !(1..=max.min(8)).contains(&segment.speaker_id)
            || segment.t0_ms >= segment.t1_ms || segment.t1_ms > next.processed_ms
            || (segment.open && segment.t1_ms != next.processed_ms)
            || segment.p.is_some_and(|p| !(0.0..=1.0).contains(&p))
        {
            return Err("invalid_segment");
        }
    }
    *current = next;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engines::profiles::{self, slots, ProfileSelection};
    use dub_tcpp::diar::SpeakerSegment;
    use serde_json::json;

    fn segment(speaker_id: u32, t0_ms: u64, t1_ms: u64) -> SpeakerSegment {
        SpeakerSegment { speaker_id, t0_ms, t1_ms, p: None, open: false }
    }

    fn result() -> DiarSnapshot {
        DiarSnapshot { processed_ms: 100, segments: vec![segment(1, 0, 60), segment(8, 40, 100)] }
    }

    #[test]
    fn eng_speakers_compare_sample_and_millisecond_snapshots() {
        let temp = tempfile::tempdir().unwrap();
        let wav = temp.path().join("sample.wav");
        crate::audio::wavio::write_mono_f32(&wav, &[0.25; 1600], RATE).unwrap();
        let info = DiarInfo { sample_rate: RATE, max_speakers: 8, streaming: false };
        let expected = run(&wav, 2, &info, None, &|| false, |_, _| Ok(result())).unwrap();
        let event = json!({
            "model":"nemotron_3_diar_q8_0", "sample_rate":RATE,
            "speaker_turns":[
                {"speaker_id":"speaker_0","start_sample":0,"end_sample":960},
                {"speaker_id":"speaker_7","start_sample":640,"end_sample":1600}
            ]
        });
        let stream = format!("data: {event}\n\ndata: [DONE]\n\n");
        let actual = acpp_server::SpeakerTurn::read_sse(stream.as_bytes(), "nemotron_3_diar_q8_0").unwrap();
        assert_eq!(actual.len(), expected.len());
        for (turn, reference) in actual.iter().zip(expected) {
            assert_eq!((turn.start, turn.end, turn.speaker as i32),
                (reference.start, reference.end, reference.speaker));
        }
    }

    #[test]
    fn corrected_boundary_replaces_open_history_atomically() {
        let mut current = DiarSnapshot { processed_ms: 70, segments: vec![
            SpeakerSegment { open: true, p: Some(0.7), ..segment(1, 0, 70) },
        ] };
        replace(&mut current, result(), 8, 100).unwrap();
        replace(&mut current, result(), 8, 100).unwrap();
        assert_eq!(current, result());
        for at in [99, 101] {
            let next = DiarSnapshot { processed_ms: at, segments: vec![] };
            assert_eq!(replace(&mut current, next, 8, 100), Err("invalid_position"));
        }
        for invalid in [segment(0, 0, 50), segment(9, 0, 50), segment(1, 30, 30),
            segment(1, 10, 101), SpeakerSegment { p: Some(f32::NAN), ..segment(1, 0, 1) },
            SpeakerSegment { open: true, ..segment(1, 5, 10) }]
        {
            let mut next = result();
            next.segments.push(invalid);
            assert_eq!(replace(&mut current, next, 12, 100), Err("invalid_segment"));
        }
        assert_eq!(current, result());
    }

    #[test]
    fn offline_payload_overlap_cancel_and_retry() {
        let temp = tempfile::tempdir().unwrap();
        let wav = temp.path().join("sample.wav");
        crate::audio::wavio::write_mono_f32(&wav, &[0.25; 1600], RATE).unwrap();
        let info = DiarInfo { sample_rate: RATE, max_speakers: 12, streaming: false };
        let stop = std::cell::Cell::new(false);
        let execute = |cancel| run(&wav, 2, &info, None, &|| stop.get(), |pcm, preset| {
            assert_eq!(pcm, &[0.25; 1600]);
            assert_eq!(preset, DiarPreset::Default);
            stop.set(cancel);
            Ok(result())
        });
        assert_eq!(execute(true).err(), Some("cancelled"));
        stop.set(false);
        for _ in 0..2 {
            let turns = execute(false).unwrap();
            assert_eq!(turns.len(), 2);
            assert_eq!((turns[0].speaker, turns[0].end), (0, 0.06));
            assert_eq!((turns[1].speaker, turns[1].start, turns[1].end), (7, 0.04, 0.1));
        }
        for count in [1, 9] {
            assert_eq!(run(&wav, count, &info, None, &|| false, |_, _| panic!()).err(), Some("invalid_speaker_count"));
        }
        assert_eq!(run(&wav, 0, &info, Some(99), &|| false, |_, _| panic!()).err(), Some("audio_too_long"));
        let incomplete = run(&wav, 0, &info, None, &|| false, |_, _| {
            let mut output = result();
            output.segments[1].open = true;
            Ok(output)
        });
        assert_eq!(incomplete.err(), Some("incomplete_snapshot"));
        let smaller = DiarInfo { max_speakers: 4, ..info };
        assert_eq!(run(&wav, 0, &smaller, None, &|| false, |_, _| Ok(result())).err(), Some("invalid_segment"));
        let wrong = DiarInfo { sample_rate: 8000, ..smaller };
        assert_eq!(run(&wav, 0, &wrong, None, &|| false, |_, _| panic!()).err(), Some("invalid_audio"));
    }

    fn route() -> (Value, ProfileSelection) {
        let mut row = json!({
            "engine":"transcribe.cpp", "family":ARCH, "model":MODEL, "mode":"offline", "task":"diar",
            "backend":"cpu", "planned_backend":"cpu", "actual_device":"CPU",
            "available":true, "installed":true, "running":true, "usable":true,
            "release_id":REVISION, "generation":"weights-1", "variant":"q8_0", "protocol":ARCH, "abi":"gguf",
            "files":[{"sha256":SHA256, "engine_unit":Build::Cpu.dir(), "engine_generation":"engine-1",
                "source_sha":"a".repeat(40), "backend":"cpu", "kind":"cpu", "language":"en"}]
        });
        profiles::describe(std::slice::from_mut(&mut row));
        let selected = serde_json::from_value(json!({"route_id":row["route_id"]})).unwrap();
        (row, selected)
    }

    #[test]
    fn listening_resolves_only_diar_and_rechecks_the_snapshot() {
        let (row, selection) = route();
        assert_eq!(row["profile_slug"], "tcpp_diar");
        assert_eq!(row["profile_stage"], "asr");
        assert_eq!(selection.checked(None).unwrap()["task"], "diar");
        let rows = [row];
        assert!(slots::resolve::<slots::Asr>("tcpp_diar", &rows, &selection, None).unwrap().is_none());
        let bound = slots::resolve::<Diar>("tcpp_diar", &rows, &selection, None).unwrap().unwrap();
        let mut stale = rows.clone();
        stale[0]["files"][0]["engine_generation"] = json!("engine-2");
        assert_eq!(bound.open_checked(&stale, &|| false).err(), Some("generation_changed"));
        assert_eq!(bound.run(&rows, (PathBuf::new(), 0), &|| false).err(), Some("missing_job_snapshot"));
        for (key, value) in [("installed", json!(false)), ("task", json!("asr")), ("abi", json!("legacy")),
            ("release_id", json!("foreign")), ("runningTargetId", json!("other")), ("files", json!([]))]
        {
            let mut bad = rows.clone();
            bad[0][key] = value;
            assert!(profiles::resolve(&bad, &selection, None).is_err(), "{key}");
        }
        let mut foreign = rows.clone();
        foreign[0]["files"][0]["language"] = json!("ru");
        assert_eq!(profiles::resolve(&foreign, &selection, None).err(), Some("unsupported_language"));
    }

    #[test]
    fn physical_targets_are_not_interchangeable_even_on_one_backend() {
        let (mut row, mut selection) = route();
        let first = format!("t1-{}", "1".repeat(64));
        let second = format!("t1-{}", "2".repeat(64));
        selection.target_id = Some(first.clone());
        assert_eq!(profiles::resolve(&[row.clone()], &selection, None).err(), Some("target_missing"));
        row["targets"] = json!([
            {"targetId":first, "kind":"cpu", "backend":"cpu", "state":"ready"},
            {"targetId":second, "kind":"cpu", "backend":"cpu", "state":"ready"}
        ]);
        row["revision"] = json!("r1");
        row["requestedTargetId"] = json!(first);
        row["plannedTargetId"] = json!(first);
        row["runningTargetId"] = json!(first);
        row["files"][0]["target"] = json!(first);
        let old = profiles::resolve(&[row.clone()], &selection, None).unwrap();
        row["targets"][0]["state"] = json!("missing");
        assert_eq!(profiles::resolve(&[row.clone()], &selection, Some(&old)).err(), Some("target_unavailable"));
        row["targets"][0]["state"] = json!("ready");
        row["requestedTargetId"] = json!(second);
        row["plannedTargetId"] = json!(second);
        row["runningTargetId"] = json!(second);
        assert_eq!(profiles::resolve(&[row.clone()], &selection, Some(&old)).err(), Some("target_conflict"));
        selection.target_id = Some(second.clone());
        assert_eq!(profiles::resolve(&[row.clone()], &selection, None).err(), Some("device_changed"));
        row["files"][0]["target"] = json!(second);
        assert!(profiles::resolve(&[row.clone()], &selection, None).is_ok());
        assert_eq!(profiles::resolve(&[row], &selection, Some(&old)).err(), Some("generation_changed"));
    }

    #[test]
    fn rejects_unverified_runtime_and_non_diar_metadata() {
        let temp = tempfile::tempdir().unwrap();
        let engine = EngineRef { engine_dir: temp.path(), build: Build::Cpu, expected_sha: &"a".repeat(40) };
        assert_eq!(check_release(&engine), Err("unverified_release"));
        let mut model = ModelProbe {
            arch: ARCH.into(), variant: MODEL.into(), roles: metadata::DIARIZE, sample_rate: Some(RATE),
            languages: vec![], auto_language: false, streaming: false, max_audio_ms: None,
            max_timestamp: None, vocabulary: false, buffered_stream: false, nemotron3_diar: true,
        };
        check_model(&model).unwrap();
        model.nemotron3_diar = false;
        assert!(check_model(&model).is_err());
        model.nemotron3_diar = true;
        model.roles = metadata::ASR;
        assert!(check_model(&model).is_err());
    }
}
