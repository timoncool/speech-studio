use super::slots::{self, Cancel, Check, Diar, Handler, Registration, Route, Session, Unit};
use super::{Parameter, ProfileSnapshot};
use crate::engines::{acpp, asr};
use acpp_server::{Backend, Mode, ModelEntry, SpeakerTurn, SERVERS};
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::sync::Arc;

const MODEL: &str = "nemotron_3_diar_q8_0";
const FAMILY: &str = "nemotron_3_diar";
const WEIGHTS: &str = "Nemotron-3-Diarization-GGUF/nemotron-3-diarization-q8_0.gguf";
const REVISION: &str = "647d39feaa0e91dca5ce355a95403837b76dff56";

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

fn verify(row: &Value) -> Check<()> {
    if row["release_id"] != REVISION {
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
        || files[0]["bytes"] != 106_675_136
    {
        return Err("invalid_layout");
    }
    if !row["plannedTargetId"].is_null() || !row["runningTargetId"].is_null() || !row["requestedTargetId"].is_null() {
        return Err("missing_contract");
    }
    let session = row["session_params"].as_array().ok_or("missing_contract")?;
    for key in ["pre_encode_block_frames", "graph_arena_mb", "weight_context_mb", "latency_profile"] {
        let option = format!("{FAMILY}.{key}");
        if !session.iter().any(|name| name == option.as_str()) {
            return Err("missing_contract");
        }
    }
    Ok(())
}

fn entry(path: &Path, session: &super::Fields) -> Check<ModelEntry> {
    let mut model = ModelEntry::nemotron_3_diar(MODEL, path);
    // Omission preserves the installed engine's block size, including older 1024-frame builds.
    for (key, value) in session {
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
    backend: Backend,
    model: ModelEntry,
    generation: String,
}

fn plan(snapshot: &ProfileSnapshot, cancelled: Cancel<'_>) -> Check<Box<dyn Session<Diar>>> {
    if cancelled() { return Err("cancelled"); }
    let selection = &snapshot.selection;
    let row = selection.checked(Some(MODEL))?;
    if selection.target_id.is_some() || !selection.request.is_empty() {
        return Err("missing_contract");
    }
    let backend = [Backend::Cpu, Backend::Cuda, Backend::Metal, Backend::Vulkan]
        .into_iter().find(|&b| row["planned_backend"] == acpp::backend_key(b)).ok_or("backend_conflict")?;
    let job = crate::jobs::current_components().ok_or("missing_contract")?;
    let lease = job.acquire(MODEL).map_err(|_| "missing_release")?;
    if snapshot.binding[3] != lease.generation() { return Err("generation_changed"); }
    let path = lease.lookup(&format!("models/{WEIGHTS}")).map_err(|_| "invalid_layout")?;
    let digest = speech_setup::sha256_file(&path, cancelled).map_err(|_| "verification_failed")?
        .ok_or("cancelled")?;
    if digest != "9a737455bd10123bcf1e036d9a0b07b6e8c42e7d0dd1a5ee4141dc386db46d0b" {
        return Err("verification_failed");
    }
    Ok(Box::new(Recording {
        backend, model: entry(&path, &selection.session)?, generation: lease.generation().into(),
    }))
}

impl Session<Diar> for Recording {
    fn process(&mut self, (wav, speakers): (PathBuf, u8), cancelled: Cancel<'_>) -> Check<Vec<dub_asr::Turn>> {
        offline(&self.model, &wav, speakers, cancelled, |model, audio| {
            self.diarize(model, audio, cancelled)
        })
    }
}

fn offline(
    model: &ModelEntry, wav: &Path, speakers: u8, cancelled: Cancel<'_>,
    run: impl FnOnce(&ModelEntry, &Path) -> Check<Vec<SpeakerTurn>>,
) -> Check<Vec<dub_asr::Turn>> {
    if cancelled() { return Err("cancelled"); }
    if speakers != 0 { return Err("unsupported_mode"); }
    let reader = hound::WavReader::open(wav).map_err(|_| "invalid_audio")?;
    if reader.spec().sample_rate != 16_000 || reader.spec().channels != 1 {
        return Err("invalid_audio");
    }
    let duration = f64::from(reader.duration()) / 16_000.0;
    drop(reader);
    // One offline request keeps the engine's speaker IDs and time base across pre-encode blocks.
    let result = run(model, wav)?;
    turns(result, duration, cancelled)
}

impl Recording {
    fn diarize(&self, model: &ModelEntry, wav: &Path, cancelled: Cancel<'_>) -> Check<Vec<SpeakerTurn>> {
        let _held = asr::job_gate(acpp::backend_key(self.backend), || {
            if cancelled() { Err("cancelled".into()) } else { Ok(()) }
        }).map_err(|_| "cancelled")?;
        let job = crate::jobs::current_components().ok_or("missing_contract")?;
        let lease = job.acquire(MODEL).map_err(|_| "missing_release")?;
        let server = SERVERS.running(self.backend).filter(|s| s.alive()).ok_or("not_running")?;
        let config = server.config();
        let mut models = config.models.iter().filter(|m| m.id == MODEL);
        if config.device != 0 || models.next() != Some(model) || models.next().is_some() {
            return Err("generation_changed");
        }
        lease.confirm(&self.generation, false).map_err(|_| "generation_changed")?;
        if cancelled() { return Err("cancelled"); }
        let result = server.diarize(&model.id, wav);
        acpp::defer_unload_one(server.clone(), MODEL);
        if cancelled() { return Err("cancelled"); }
        if !SERVERS.running(self.backend).is_some_and(|s| Arc::ptr_eq(&s, &server)) {
            return Err("generation_changed");
        }
        result.map_err(|_| "diarization_failed")
    }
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
    use crate::engines::profiles::{self, ProfileSelection};
    use serde_json::json;

    const SLUG: &str = "delta_nemo_diar";

    fn fixture() -> (Vec<Value>, ProfileSelection) {
        let mut row = json!({
            "engine":"audio.cpp", "family":FAMILY, "model":MODEL, "task":"diar", "mode":"offline",
            "backend":"cpu", "planned_backend":"cpu", "running":true, "usable":true,
            "installed":true, "available":true, "protocol":FAMILY, "abi":"gguf",
            "generation":"first", "release_id":REVISION, "files":[WEIGHTS],
            "session_params":["nemotron_3_diar.pre_encode_block_frames","nemotron_3_diar.graph_arena_mb",
                "nemotron_3_diar.weight_context_mb","nemotron_3_diar.latency_profile"],
            "packages":[{"selected":true, "installed":true, "unitId":MODEL, "variant":"q8_0",
                "protocol":FAMILY, "abi":"gguf", "generation":"first", "release_id":REVISION,
                "files":[{"role":"weights", "missing":false, "bytes":106675136}]}]
        });
        let id = profiles::route_id(&row);
        row["packages"][0]["route_id"] = json!(id);
        let selection = serde_json::from_value(json!({"route_id":id})).unwrap();
        let mut routes = vec![row];
        profiles::describe(&mut routes);
        (routes, selection)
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
    fn incompatible_package_stage_and_target_never_resolve() {
        let (rows, selection) = fixture();
        for (pointer, replacement, reason) in [
            ("/release_id", json!("other"), "missing_release"),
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
        assert_eq!(profiles::resolve(&changed, &selection, None).err(), Some("target_missing"));
        let mut other = selection.clone();
        other.target_id = Some("b".into());
        assert_eq!(profiles::resolve(&changed, &other, None).err(), Some("target_conflict"));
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
    fn one_wav_per_session_keeps_the_time_base_and_discards_cancelled_replies() {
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
            assert_eq!(offline(&model, &wav, 2, &|| false, |_, _| panic!()).err(), Some("unsupported_mode"));
        }
    }

    #[test]
    fn long_timeline_preserves_ids_overlaps_gaps_and_empty_final() {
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
