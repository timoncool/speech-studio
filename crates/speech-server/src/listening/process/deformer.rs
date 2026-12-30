use super::*;
use crate::engines::profiles::{instrument_options, ProfileSnapshot, STEM_IDS};

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Settings {
    selection: ProfileSelection,
    release_id: String,
    generation: String,
    #[serde(rename = "plannedTargetId")]
    planned_target: Option<String>,
    revision: Option<String>,
}

pub(super) fn valid_route(id: &str) -> bool {
    id.strip_prefix("r1-").is_some_and(|hex| hex.len() == 64
        && hex.bytes().all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase()))
}

pub(crate) fn parse(body: &[u8]) -> Result<(Request, Settings), String> {
    #[derive(serde::Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Instruments {
        operation: String, model: String, rev: u64, start: f64, end: f64,
        profile: Settings,
    }
    let Instruments { operation, model, rev, start, end, profile } =
        serde_json::from_slice(body).map_err(|e| format!("invalid preview arguments: {e}"))?;
    if operation != "separate_instruments" || model != profile.selection.route_id
        || profile.release_id.is_empty() || profile.generation.is_empty()
    {
        return Err("selection_changed".into());
    }
    let request = Request { operation, model, rev, start, end };
    request.validate()?;
    instrument_options(&profile.selection)?;
    Ok((request, profile))
}

impl Settings {
    pub(super) fn bind(&self, caps: &Value, previous: Option<&ProfileSnapshot>)
        -> Result<slots::Bound<'static, slots::Instruments>, String>
    {
        let routes = caps["routes"].as_array().ok_or("routes_missing")?;
        let bound = slots::resolve::<slots::Instruments>("deformer", routes, &self.selection, previous)?
            .ok_or("unverified_route")?;
        let row = routes.iter().find(|row| row["route_id"] == self.selection.route_id).ok_or("route_missing")?;
        let mut packages = row["packages"].as_array().ok_or("packages_absent")?.iter()
            .filter(|p| p["selected"] == true);
        let pkg = packages.next().ok_or("selection_changed")?;
        if packages.next().is_some() || row["profile_slug"] != "deformer" || row["profile_stage"] != "ops"
            || row["release_id"] != self.release_id || row["generation"] != self.generation
            || row["runningReleaseId"] != self.release_id || row["selectable"] != true
            || row["requestedTargetId"] != json!(self.selection.target_id)
            || row["plannedTargetId"] != json!(self.planned_target) || row["runningTargetId"] != row["plannedTargetId"]
            || row["revision"] != json!(self.revision) || row["restartRequired"] == true
            || !row["targetReason"].is_null() || !row["packageReason"].is_null()
            || pkg["route_id"] != self.selection.route_id || pkg["unitId"] != row["model"]
            || pkg["installed"] != true || pkg["busy"] != false || pkg["restartRequired"] == true
            || pkg["generation"] != self.generation || pkg["release_id"] != self.release_id
            || pkg["targetId"] != row["plannedTargetId"] || pkg["revision"] != row["revision"]
        {
            return Err("selection_changed".into());
        }
        Ok(bound)
    }
}

pub(super) fn run(state: &AppState, bound: slots::Bound<'static, slots::Instruments>, settings: Settings,
    source: preview::Source, info: preview::PreviewInfo, selected: PathBuf, directory: tempfile::TempDir)
    -> Result<Value, String>
{
    let refresh = || tokio::runtime::Handle::current().block_on(beat::capabilities(state));
    let snapshot = bound.snapshot().clone();
    let fresh = refresh()?;
    settings.bind(&fresh, Some(&snapshot))?;
    let tracks = bound.run(fresh["routes"].as_array().ok_or("routes_missing")?, selected, &jobs::cancelled)?;
    stage(&info, tracks, directory.path())?;
    let current = refresh()?;
    settings.bind(&current, Some(&snapshot))?;
    let row = current["routes"].as_array().ok_or("routes_missing")?.iter()
        .find(|row| row["route_id"] == settings.selection.route_id).ok_or("route_missing")?;
    jobs::check_cancelled()?;
    let mut result = publish(source, info, directory)?;
    for key in ["route_id", "release_id", "model", "generation", "requestedTargetId", "plannedTargetId",
        "runningTargetId", "revision", "requested_backend", "planned_backend", "backend", "requested_device", "actual_device"] {
        result[key] = row[key].clone();
    }
    Ok(result)
}

fn stage(info: &preview::PreviewInfo, tracks: Vec<acpp_server::TaskAudio>, directory: &Path) -> Result<(), String> {
    if tracks.len() != STEM_IDS.len() || info.rate != 44100 || info.operation != "separate_instruments" {
        return Err("invalid_stems".into());
    }
    for (index, track) in tracks.into_iter().enumerate() {
        jobs::check_cancelled()?;
        if track.id.as_deref() != Some(STEM_IDS[index]) || track.channels != 2 || track.sample_rate != info.rate
            || track.samples.len() != info.frames as usize * 2 {
            return Err("invalid_stems".into());
        }
        let spec = hound::WavSpec { channels: 2, sample_rate: info.rate, bits_per_sample: 16,
            sample_format: hound::SampleFormat::Int };
        let mut writer = hound::WavWriter::create(directory.join(format!("{index}.wav")), spec)
            .map_err(|e| e.to_string())?;
        for (position, sample) in track.samples.into_iter().enumerate() {
            if position % 8192 == 0 { jobs::check_cancelled()?; }
            writer.write_sample((sample * 32768.0).round() as i16).map_err(|e| e.to_string())?;
        }
        writer.finalize().map_err(|e| e.to_string())?;
    }
    Ok(())
}

fn publish(source: preview::Source, info: preview::PreviewInfo, directory: tempfile::TempDir) -> Result<Value, String> {
    let mut result = preview::publish(source, info, directory, STEM_IDS.len())?;
    for (index, id) in STEM_IDS.iter().enumerate() {
        result["tracks"][index]["id"] = json!(id);
    }
    result["operation"] = json!("separate_instruments");
    Ok(result)
}

#[cfg(test)]
pub(crate) async fn check_preview(tracks: Vec<acpp_server::TaskAudio>) {
    use super::tests::{fixture, PID};
    let workspace = tempfile::tempdir().unwrap();
    let root = workspace.path();
    let (source_path, rev) = fixture(root);
    let original = std::fs::read(&source_path).unwrap();
    let source = preview::Source::capture(root, PID, rev, 1.0).unwrap();
    let info = preview::PreviewInfo {
        operation: "separate_instruments".into(), project_id: PID.into(), rev, start: 0.25,
        end: 0.25 + 8.0 / 44100.0, rate: 44100, frames: 8, expires_at_ms: 0,
    };
    let queue = jobs::JobQueue::new();
    let meta = jobs::JobMeta::new(jobs::JobKind::Separate, Some(PID));
    let job = queue.enqueue(meta, Box::new(move |_| {
        let output = tempfile::tempdir().unwrap();
        stage(&info, tracks, output.path())?;
        publish(source, info, output)
    })).await.unwrap();
    let done = queue.wait(&job, 10).await.unwrap();
    let result = &done["result"];
    let id = result["preview_id"].as_str().unwrap();
    assert_eq!(result["start"], 0.25);
    for (index, name) in STEM_IDS.into_iter().enumerate() {
        assert_eq!(result["tracks"][index]["id"], name);
        let wav = preview::audio(root, PID, id, index).unwrap();
        let reader = hound::WavReader::new(std::io::Cursor::new(wav)).unwrap();
        assert_eq!((reader.duration(), reader.spec().channels), (8, 2));
    }
    assert!(preview::audio(root, PID, id, 12).is_err());
    assert!(preview::resolve(root, PID, id, rev + 1).is_err());
    assert_eq!(std::fs::read(source_path).unwrap(), original);
}
