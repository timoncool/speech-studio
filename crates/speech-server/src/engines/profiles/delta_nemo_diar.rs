use super::slots::{self, Cancel, Check, Diar, Handler, Registration, Route, Session, Unit};
use super::{Parameter, ProfileSnapshot};
use acpp_server::{Mode, ModelEntry, SpeakerTurn};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};

const MODEL: &str = "nemotron_3_diar_q8_0";
const FAMILY: &str = "nemotron_3_diar";
const WEIGHTS: &str = "Nemotron-3-Diarization-GGUF/nemotron-3-diarization-q8_0.gguf";
const REVISION: &str = "647d39feaa0e91dca5ce355a95403837b76dff56";
const WEIGHT_BYTES: u64 = 106_675_136;

pub(super) fn register() -> Vec<Registration> {
    vec![Registration {
        route: Route {
            engine: "audio.cpp", family: FAMILY, model: MODEL, task: "diar", mode: Mode::Offline,
        },
        unit: Unit::Model { id: MODEL, variant: "q8_0", files: &[("weights", WEIGHTS)] },
        protocol: FAMILY,
        abi: "gguf",
        verify,
        handler: Handler::Diar(plan),
    }]
}

const LATENCIES: [&str; 8] = ["very_high", "low", "very_low", "ultra_low", "asr_la0", "asr_la3", "asr_la6", "asr_la13"];

pub(super) fn rules(row: &Value, has: &impl Fn(&str, &str) -> bool) -> Option<Value> {
    if row["model"] != MODEL || row["family"] != FAMILY || row["engine"] != "audio.cpp"
        || row["mode"] != "offline" || row["task"] != "diar" || !has("request_params", "speaker_threshold")
        || ["pre_encode_block_frames", "graph_arena_mb", "weight_context_mb", "latency_profile"]
            .iter().any(|name| !has("session_params", &format!("{FAMILY}.{name}"))) {
        return None;
    }
    Some(json!({
        "session": {
            "latency_profile":{"type":"string","enum":LATENCIES},
            "pre_encode_block_frames":{"type":"integer","minimum":0,"maximum":i32::MAX},
            "graph_arena_mb":{"type":"integer","minimum":1,"maximum":i32::MAX},
            "weight_context_mb":{"type":"integer","minimum":1,"maximum":i32::MAX}
        },
        "request":{"speaker_threshold":{"type":"number","minimum":0,"maximum":1}}
    }))
}

fn verify(row: &Value) -> Check<()> {
    if row["release_id"] != REVISION || row["restartRequired"] == true
        || (!row["runningReleaseId"].is_null() && row["runningReleaseId"] != REVISION)
    {
        return Err("missing_release");
    }
    let packages = row["packages"].as_array().ok_or("missing_release")?;
    let mut selected = packages.iter().filter(|p| p["selected"] == true);
    let package = selected.next().ok_or("package_not_selected")?;
    if selected.next().is_some() || package["unitId"] != MODEL || package["variant"] != "q8_0"
        || package["installed"] != true || package["restartRequired"] == true
        || package["route_id"] != row["route_id"] || package["release_id"] != REVISION
        || package["generation"] != row["generation"] || package["protocol"] != FAMILY
        || package["abi"] != "gguf" || package["targetId"] != row["plannedTargetId"]
        || package["revision"] != row["revision"]
    {
        return Err("package_conflict");
    }
    let files = package["files"].as_array().ok_or("invalid_layout")?;
    if files.len() != 1 || files[0]["role"] != "weights" || files[0]["missing"] != false
        || files[0]["bytes"] != WEIGHT_BYTES
    {
        return Err("invalid_layout");
    }
    if !row["targets"].is_array() || row["plannedTargetId"].as_str().is_none_or(str::is_empty)
        || row["revision"].as_str().is_none_or(str::is_empty)
        || (row["running"] == true && row["runningTargetId"] != row["plannedTargetId"])
    {
        return Err("device_changed");
    }
    rules(row, &|scope, key| row[scope].as_array().is_some_and(|keys| keys.iter().any(|k| k == key)))
        .ok_or("missing_contract")?;
    Ok(())
}

fn entry(path: &Path, session: &super::Fields) -> Check<ModelEntry> {
    let mut model = ModelEntry::nemotron_3_diar(MODEL, path);
    // Omission preserves the installed engine's block size, including older 1024-frame builds.
    for (key, value) in session {
        if key == "latency_profile" {
            let choice = json!(value);
            if !choice.as_str().is_some_and(|s| LATENCIES.contains(&s)) { return Err("invalid_parameter"); }
            model.session_options.insert(format!("{FAMILY}.{key}"), choice);
            continue;
        }
        let minimum = match key.as_str() {
            "pre_encode_block_frames" => 0,
            "graph_arena_mb" | "weight_context_mb" => 1,
            _ => return Err("unknown_session_parameter"),
        };
        let Parameter::Integer(n) = value else { return Err("invalid_parameter") };
        if *n < minimum || *n > i32::MAX as u64 {
            return Err("invalid_parameter");
        }
        model.session_options.insert(format!("{FAMILY}.{key}"), (*n).into());
    }
    Ok(model)
}

struct Recording {
    profile: ProfileSnapshot,
    model: ModelEntry,
    threshold: Option<f64>,
}

fn plan(snapshot: &ProfileSnapshot, cancelled: Cancel<'_>) -> Check<Box<dyn Session<Diar>>> {
    if cancelled() { return Err("cancelled"); }
    let selection = &snapshot.selection;
    let row = selection.checked(Some(MODEL))?;
    if row["engine"] != "audio.cpp" || row["family"] != FAMILY || row["task"] != "diar"
        || row["mode"] != "offline" || selection.target_id.is_none() || selection.request.keys().any(|key| key != "speaker_threshold")
    {
        return Err("missing_contract");
    }
    let job = crate::jobs::current_components().ok_or("missing_contract")?;
    let lease = job.acquire(MODEL).map_err(|_| "missing_release")?;
    if snapshot.binding[3] != lease.generation() { return Err("generation_changed"); }
    let path = lease.lookup(&format!("models/{WEIGHTS}")).map_err(|_| "invalid_layout")?;
    if std::fs::metadata(&path).map_err(|_| "missing_weights")?.len() != WEIGHT_BYTES {
        return Err("invalid_layout");
    }
    let digest = speech_setup::sha256_file(&path, cancelled).map_err(|_| "verification_failed")?
        .ok_or("cancelled")?;
    if digest != "9a737455bd10123bcf1e036d9a0b07b6e8c42e7d0dd1a5ee4141dc386db46d0b" {
        return Err("verification_failed");
    }
    Ok(Box::new(Recording {
        profile: snapshot.clone(), model: entry(&path, &selection.session)?,
        threshold: selection.request.get("speaker_threshold").map(|value| {
            json!(value).as_f64().filter(|n| (0.0..=1.0).contains(n)).ok_or("invalid_parameter")
        }).transpose()?,
    }))
}

impl Session<Diar> for Recording {
    fn process(&mut self, (wav, speakers): (PathBuf, u8), cancelled: Cancel<'_>) -> Check<Vec<dub_asr::Turn>> {
        offline(&self.model, &wav, speakers, cancelled, |model, audio| {
            super::with_analysis_server(&self.profile, model, cancelled, |server| {
                if cancelled() { return Err("cancelled"); }
                let result = server.diarize_with_threshold(&model.id, audio, self.threshold);
                if cancelled() { return Err("cancelled"); }
                result.map_err(|_| "diarization_failed")
            })
        })
    }
}

fn offline(
    model: &ModelEntry, wav: &Path, speakers: u8, cancelled: Cancel<'_>,
    run: impl FnOnce(&ModelEntry, &Path) -> Check<Vec<SpeakerTurn>>,
) -> Check<Vec<dub_asr::Turn>> {
    if cancelled() { return Err("cancelled"); }
    if speakers != 0 { return Err("unsupported_mode"); }
    let mut reader = hound::WavReader::open(wav).map_err(|_| "invalid_audio")?;
    if reader.spec().sample_rate != 16_000 || reader.spec().channels != 1 {
        return Err("invalid_audio");
    }
    let duration = f64::from(reader.duration()) / 16_000.0;
    if reader.spec().sample_format == hound::SampleFormat::Float {
        for (index, sample) in reader.samples::<f32>().enumerate() {
            if index % 16_000 == 0 && cancelled() { return Err("cancelled"); }
            if !sample.is_ok_and(f32::is_finite) { return Err("invalid_audio"); }
        }
    }
    drop(reader);
    // One offline request keeps the engine's speaker IDs and time base across pre-encode blocks.
    if cancelled() { return Err("cancelled"); }
    let result = run(model, wav);
    if cancelled() { return Err("cancelled"); }
    turns(result?, duration, cancelled)
}

fn turns(mut source: Vec<SpeakerTurn>, duration: f64, cancelled: Cancel<'_>) -> Check<Vec<dub_asr::Turn>> {
    if cancelled() { return Err("cancelled"); }
    source.sort_by(|a, b| a.start.total_cmp(&b.start));
    let mut ends = [0.0; 8];
    let mut output = Vec::with_capacity(source.len());
    for SpeakerTurn { start, end, speaker } in source {
        if cancelled() { return Err("cancelled"); }
        let previous = ends.get_mut(speaker as usize).ok_or("invalid_speaker")?;
        if !(start >= *previous && start < end && end <= duration) {
            return Err("invalid_interval");
        }
        *previous = end;
        output.push(dub_asr::Turn { start, end, speaker: speaker as i32 });
    }
    Ok(output)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engines::acpp;
    use crate::engines::profiles::{self, ProfileSelection};
    use serde_json::json;

    const SLUG: &str = "delta_nemo_diar";

    fn fixture() -> (Vec<Value>, ProfileSelection) {
        let target = format!("t1-{}", "1".repeat(64));
        let mut row = json!({
            "engine":"audio.cpp", "family":FAMILY, "model":MODEL, "task":"diar", "mode":"offline",
            "backend":"cpu", "planned_backend":"cpu", "running":true, "usable":true,
            "installed":true, "available":true, "protocol":FAMILY, "abi":"gguf",
            "generation":"first", "release_id":REVISION, "files":[WEIGHTS],
            "targets":[{"targetId":target,"kind":"cpu","backend":"cpu","state":"ready"}],
            "plannedTargetId":target, "requestedTargetId":target, "runningTargetId":target,
            "revision":"r1", "actual_device":"CPU", "runningReleaseId":REVISION,
            "session_params":["nemotron_3_diar.pre_encode_block_frames","nemotron_3_diar.graph_arena_mb",
                "nemotron_3_diar.weight_context_mb","nemotron_3_diar.latency_profile"], "request_params":["speaker_threshold"]
        });
        row["packages"] = json!([{"selected":true, "installed":true, "unitId":MODEL, "variant":"q8_0",
                "targetId":target, "revision":"r1",
                "protocol":FAMILY, "abi":"gguf", "generation":"first", "release_id":REVISION,
                "files":[{"role":"weights", "missing":false, "bytes":106675136}]}]);
        let id = profiles::route_id(&row);
        row["packages"][0]["route_id"] = json!(id);
        let selection = serde_json::from_value(json!({"route_id":id, "targetId":target})).unwrap();
        let mut routes = vec![row];
        profiles::describe(&mut routes);
        (routes, selection)
    }

    #[test]
    fn five_advertised_controls_bind_only_to_their_own_scope() {
        let (rows, baseline) = fixture();
        let row = &rows[0];
        assert_eq!(row["profile_params"]["request"]["speaker_threshold"]["maximum"], 1);
        assert_eq!(row["profile_params"]["session"]["latency_profile"]["enum"], json!(LATENCIES));
        for profile in LATENCIES {
            let selection: ProfileSelection = serde_json::from_value(json!({
                "route_id":baseline.route_id, "targetId":baseline.target_id,
                "session":{"latency_profile":profile}, "request":{"speaker_threshold":0.72}
            })).unwrap();
            assert!(slots::resolve::<Diar>(SLUG, &rows, &selection, None).unwrap().is_some());
            let model = entry(Path::new(WEIGHTS), &selection.session).unwrap();
            assert_eq!(model.session_options["nemotron_3_diar.latency_profile"], profile);
            assert!(model.default_request_options.is_empty());
        }
        for request in [json!({"speaker_threshold":1.01}), json!({"latency_profile":"low"})] {
            let selection: ProfileSelection = serde_json::from_value(json!({
                "route_id":baseline.route_id, "targetId":baseline.target_id, "request":request
            })).unwrap();
            assert!(slots::resolve::<Diar>(SLUG, &rows, &selection, None).is_err());
        }
    }

    #[test]
    fn listening_resolves_only_the_separate_diar_stage_and_requires_a_job_lease() {
        let (rows, selection) = fixture();
        assert_eq!(rows[0]["profile_slug"], SLUG);
        assert_eq!(rows[0]["profile_stage"], "asr");
        assert!(slots::resolve::<slots::Asr>(SLUG, &rows, &selection, None).unwrap().is_none());
        let open = || slots::resolve::<Diar>(SLUG, &rows, &selection, None).unwrap().unwrap();
        let dir = tempfile::tempdir().unwrap();
        let input = (dir.path().join("audio16.wav"), 0);
        assert_eq!(open().run(&rows, input.clone(), &|| true).err(), Some("cancelled"));
        assert_eq!(open().run(&rows, input.clone(), &|| false).err(), Some("missing_contract"));
        let mut changed = rows.clone();
        changed[0]["generation"] = json!("second");
        assert_eq!(open().run(&changed, input, &|| false).err(), Some("generation_changed"));
        let mut onnx = rows[0].clone();
        onnx["model"] = json!(acpp::DIAR);
        assert!(slots::listening(&onnx).is_none());
    }

    #[test]
    fn eng_routes_diar_incompatible_package_stage_and_target_never_resolve() {
        let (rows, selection) = fixture();
        for (pointer, replacement, reason) in [
            ("/release_id", json!("other"), "missing_release"),
            ("/abi", json!("legacy"), "unsupported_abi"),
            ("/model", json!(acpp::DIAR), "route_changed"),
            ("/mode", json!("streaming"), "route_changed"),
            ("/runningReleaseId", json!("old"), "missing_release"),
            ("/packages/0/files/0/bytes", json!(108_664_384), "invalid_layout"),
            ("/packages/0/targetId", json!("other"), "package_conflict"),
            ("/packages/0/unitId", json!("sortformer"), "package_conflict"),
            ("/packages/0/installed", json!(false), "package_conflict"),
            ("/packages/0/files/0/missing", json!(true), "invalid_layout"),
            ("/session_params", json!([]), "missing_contract"),
            ("/task", json!("asr"), "route_changed"),
        ] {
            let mut changed = rows.clone();
            *changed[0].pointer_mut(pointer).unwrap() = replacement;
            assert_eq!(slots::resolve::<Diar>(SLUG, &changed, &selection, None).err(), Some(reason));
        }
        let mut changed = rows.clone();
        changed[0]["targets"] = json!([
            {"targetId":"a", "backend":"cpu", "state":"ready"},
            {"targetId":"b", "backend":"cpu", "state":"ready"}
        ]);
        changed[0]["plannedTargetId"] = json!("a");
        changed[0]["runningTargetId"] = json!("a");
        assert_eq!(profiles::resolve(&changed, &selection, None).err(), Some("target_missing"));
        let mut other = selection.clone();
        other.target_id = Some("b".into());
        assert_eq!(profiles::resolve(&changed, &other, None).err(), Some("target_conflict"));
    }

    #[test]
    fn eng_routes_diar_rechecks_physical_target_and_generation() {
        let (mut rows, mut selection) = fixture();
        let bound = slots::resolve::<Diar>(SLUG, &rows, &selection, None).unwrap().unwrap();
        let second = format!("t1-{}", "2".repeat(64));
        rows[0]["targets"][0]["state"] = json!("missing");
        assert_eq!(bound.open_checked(&rows, &|| false).err(), Some("target_unavailable"));
        rows[0]["targets"][0]["state"] = json!("ready");
        rows[0]["runningTargetId"] = json!(second);
        assert_eq!(bound.open_checked(&rows, &|| false).err(), Some("target_conflict"));
        rows[0]["targets"][0]["targetId"] = json!(second);
        rows[0]["plannedTargetId"] = json!(second);
        rows[0]["requestedTargetId"] = json!(second);
        rows[0]["packages"][0]["targetId"] = json!(second);
        selection.target_id = Some(second);
        assert!(profiles::resolve(&rows, &selection, None).is_ok());
        assert_eq!(profiles::resolve(&rows, &selection, Some(bound.snapshot())).err(), Some("generation_changed"));
    }

    #[test]
    fn listening_project_accepts_the_route_only_for_diar_and_rejects_unverified_fields() {
        let (_, selection) = fixture();
        let mut project = json!(crate::listening::ListenProject::new("test", "source.wav", ""));
        let valid = |doc: &Value| serde_json::from_value::<crate::listening::ListenProject>(doc.clone())
            .is_ok_and(|project| project.validate().is_ok());
        project["settings"]["profiles"] = json!({"diar":selection});
        assert!(valid(&project));
        for stage in ["asr", "align", "vad"] {
            project["settings"]["profiles"] = json!({(stage):selection});
            assert!(!valid(&project));
        }
        project["settings"]["profiles"] = json!({"diar":selection});
        for bad in [json!({"chunk_len":1024}), json!({"path":"foreign"}), json!({"graph_arena_mb":0})] {
            project["settings"]["profiles"]["diar"]["session"] = bad;
            assert!(!valid(&project));
        }
    }

    #[test]
    fn session_options_are_explicit_and_never_asr_chunks_or_request_fields() {
        let path = Path::new(WEIGHTS);
        let original = entry(path, &Default::default()).unwrap();
        assert!(original.session_options.is_empty());
        let fields = serde_json::from_value(json!({
            "pre_encode_block_frames":0, "graph_arena_mb":64, "weight_context_mb":8
        })).unwrap();
        let model = entry(path, &fields).unwrap();
        assert_ne!(model, original);
        assert_eq!(json!(model.session_options), json!({
            "nemotron_3_diar.pre_encode_block_frames":0,
            "nemotron_3_diar.graph_arena_mb":64,
            "nemotron_3_diar.weight_context_mb":8
        }));
        assert!(model.default_request_options.is_empty());
        for bad in [json!({"graph_arena_mb":0}), json!({"weight_context_mb":false}),
            json!({"pre_encode_block_frames":4294967296_u64}), json!({"chunk_len":1}),
            json!({"speaker_threshold":0.5})]
        {
            assert!(entry(path, &serde_json::from_value(bad).unwrap()).is_err());
        }
    }

    #[test]
    fn eng_routes_diar_one_wav_per_session_keeps_the_time_base_and_discards_cancelled_replies() {
        let dir = tempfile::tempdir().unwrap();
        let wav = dir.path().join("audio16.wav");
        crate::audio::wavio::write_mono_f32(&wav, &vec![0.0; 48_000], 16_000).unwrap();
        let cancelled = std::cell::Cell::new(false);
        for frames in [0, 16, 1024] {
            let fields = serde_json::from_value(json!({"pre_encode_block_frames":frames})).unwrap();
            let model = entry(Path::new(WEIGHTS), &fields).unwrap();
            let run = |stop| offline(&model, &wav, 0, &|| cancelled.get(), |sent, audio| {
                assert_eq!(audio, wav.as_path());
                assert_eq!(sent.id, MODEL);
                assert_eq!(sent.task, "diar");
                assert_eq!(sent.session_options["nemotron_3_diar.pre_encode_block_frames"], frames);
                cancelled.set(stop);
                Ok(vec![
                    SpeakerTurn { speaker: 1, start: 1.25, end: 3.0 },
                    SpeakerTurn { speaker: 0, start: 0.5, end: 1.5 },
                ])
            });
            assert_eq!(run(true).err(), Some("cancelled"));
            cancelled.set(false);
            let result = run(false).unwrap();
            assert_eq!(result.len(), 2);
            assert_eq!((result[0].speaker, result[0].end), (0, 1.5));
            assert_eq!((result[1].speaker, result[1].start), (1, 1.25));
            for count in [1, 2, 9] {
                assert_eq!(offline(&model, &wav, count, &|| false, |_, _| panic!()).err(), Some("unsupported_mode"));
            }
        }
    }

    #[test]
    fn eng_routes_diar_eng_speakers_corrected_boundaries_replace_the_whole_snapshot() {
        let dir = tempfile::tempdir().unwrap();
        let wav = dir.path().join("sample.wav");
        crate::audio::wavio::write_mono_f32(&wav, &[0.25; 1600], 16_000).unwrap();
        let model = entry(Path::new(WEIGHTS), &Default::default()).unwrap();
        let first = json!({"model":MODEL, "sample_rate":16000, "speaker_turns":[
            {"speaker_id":"speaker_0", "start_sample":0, "end_sample":1120, "confidence":0.7}
        ]});
        let corrected = json!({"model":MODEL, "sample_rate":16000, "speaker_turns":[
            {"speaker_id":"speaker_7", "start_sample":640, "end_sample":1600},
            {"speaker_id":"speaker_0", "start_sample":0, "end_sample":960}
        ]});
        let execute = |last: &Value, trailer: &str| {
            let stream = format!("data: {first}\n\ndata: {corrected}\n\ndata: {last}\n\n{trailer}");
            offline(&model, &wav, 0, &|| false, |sent, _| {
                SpeakerTurn::read_sse(stream.as_bytes(), &sent.id).map_err(|_| "diarization_failed")
            })
        };
        let done = "data: [DONE]\n\n";
        let result = execute(&corrected, done).unwrap();
        assert_eq!(result.len(), 2);
        assert_eq!((result[0].speaker, result[0].start, result[0].end), (0, 0.0, 0.06));
        assert_eq!((result[1].speaker, result[1].start, result[1].end), (7, 0.04, 0.1));
        let mut empty = corrected.clone();
        empty["speaker_turns"] = json!([]);
        assert!(execute(&empty, done).unwrap().is_empty());
        assert_eq!(execute(&corrected, "").err(), Some("diarization_failed"));
        assert_eq!(execute(&json!({"type":"error"}), done).err(), Some("diarization_failed"));
        for (pointer, value) in [
            ("/model", json!(acpp::DIAR)), ("/sample_rate", json!(8000)),
            ("/speaker_turns/0/speaker_id", json!("speaker_8")),
            ("/speaker_turns/0/speaker_id", json!("speaker_0")),
            ("/speaker_turns/0/end_sample", json!(640)),
        ] {
            let mut invalid = corrected.clone();
            *invalid.pointer_mut(pointer).unwrap() = value;
            assert_eq!(execute(&invalid, done).err(), Some("diarization_failed"));
        }
        let mut invalid = corrected.clone();
        invalid["speaker_turns"][0]["confidence"] = json!(1.1);
        assert_eq!(execute(&invalid, done).err(), Some("diarization_failed"));
        invalid = corrected.clone();
        invalid["speaker_turns"][0]["end_sample"] = json!(1601);
        assert_eq!(execute(&invalid, done).err(), Some("invalid_interval"));
        assert_eq!(execute(&corrected, done).unwrap().len(), 2);
    }

    #[test]
    fn eng_routes_diar_empty_wav_wrong_rate_and_cancelled_error() {
        let dir = tempfile::tempdir().unwrap();
        let wav = dir.path().join("empty.wav");
        let model = entry(Path::new(WEIGHTS), &Default::default()).unwrap();
        crate::audio::wavio::write_mono_f32(&wav, &[0.25], 8000).unwrap();
        assert_eq!(offline(&model, &wav, 0, &|| false, |_, _| panic!()).err(), Some("invalid_audio"));
        crate::audio::wavio::write_mono_f32(&wav, &[f32::NAN], 16_000).unwrap();
        assert_eq!(offline(&model, &wav, 0, &|| false, |_, _| panic!()).err(), Some("invalid_audio"));
        crate::audio::wavio::write_mono_f32(&wav, &[], 16_000).unwrap();
        assert!(offline(&model, &wav, 0, &|| false, |_, _| Ok(vec![])).unwrap().is_empty());
        let stop = std::cell::Cell::new(false);
        let result = offline(&model, &wav, 0, &|| stop.get(), |_, _| {
            stop.set(true);
            Err("diarization_failed")
        });
        assert_eq!(result.err(), Some("cancelled"));
    }

    #[test]
    fn eng_routes_diar_long_wav_keeps_eight_simultaneous_speakers_in_one_request() {
        let dir = tempfile::tempdir().unwrap();
        let wav = dir.path().join("long.wav");
        crate::audio::wavio::write_mono_f32(&wav, &vec![0.25; 60 * 16_000], 16_000).unwrap();
        let model = entry(Path::new(WEIGHTS), &Default::default()).unwrap();
        let result = offline(&model, &wav, 0, &|| false, |sent, path| {
            assert_eq!(sent, &model);
            assert_eq!(path, wav.as_path());
            Ok((0..8).map(|speaker| SpeakerTurn { speaker, start: 0.0, end: 60.0 }).collect())
        }).unwrap();
        assert_eq!(result.len(), 8);
        for (id, turn) in result.iter().enumerate() {
            assert_eq!((turn.speaker, turn.start, turn.end), (id as i32, 0.0, 60.0));
        }
    }

    #[test]
    fn eng_routes_diar_long_timeline_preserves_ids_overlaps_gaps_and_empty_final() {
        let input: Vec<_> = (0..36_000).map(|n| SpeakerTurn {
            start: n as f64, end: n as f64 + 1.5, speaker: n % 2,
        }).collect();
        let result = turns(input, 36_001.0, &|| false).unwrap();
        assert_eq!(result.len(), 36_000);
        assert_eq!(result[35_999].speaker, 1);
        assert_eq!(result[35_999].end, 36_000.5);
        assert!(turns(vec![], 0.0, &|| false).unwrap().is_empty());
        let one = SpeakerTurn { start: 2.0, end: 3.0, speaker: 7 };
        assert_eq!(turns(vec![one.clone()], 3.0, &|| true).err(), Some("cancelled"));
        assert_eq!(turns(vec![one.clone(), one.clone()], 3.0, &|| false).err(), Some("invalid_interval"));
        assert_eq!(turns(vec![one.clone()], 2.9, &|| false).err(), Some("invalid_interval"));
        assert_eq!(turns(vec![one], 3.0, &|| false).unwrap()[0].start, 2.0);
    }
}
