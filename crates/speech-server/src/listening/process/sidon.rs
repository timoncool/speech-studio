use super::*;
use crate::engines::profiles::ProfileSnapshot;

pub(crate) fn bind(caps: &Value, model: &str, previous: Option<&ProfileSnapshot>)
    -> Result<slots::Bound<'static, slots::Dialogue>, String>
{
    let routes = caps["routes"].as_array().ok_or("routes_missing")?;
    let row = routes.iter().find(|r| r["route_id"] == model).ok_or("route_missing")?;
    let mut packages = row["packages"].as_array().ok_or("packages_absent")?.iter()
        .filter(|p| p["selected"] == true);
    let pkg = packages.next().ok_or("selection_changed")?;
    if packages.next().is_some() || row["profile_slug"] != "sidon" || row["profile_stage"] != "ops"
        || pkg["variant"] != crate::engines::profiles::sidon_route(model)?
        || row["runningReleaseId"] != row["release_id"] || row["selectable"] != true
        || pkg["route_id"] != model || pkg["unitId"] != row["model"] || pkg["installed"] != true
        || pkg["generation"] != row["generation"] || pkg["release_id"] != row["release_id"]
        || pkg["targetId"] != row["plannedTargetId"] || pkg["revision"] != row["revision"]
        || pkg["busy"] != false || pkg["restartRequired"] != false
        || pkg.get("session").is_some_and(|fields| fields != &json!({}))
        || !row["packageReason"].is_null() || !row["selection_reason"].is_null()
        || !row["targetReason"].is_null() || row["restartRequired"] == true
    {
        return Err("selection_changed".into());
    }
    let selection = ProfileSelection {
        route_id: model.into(), session: Default::default(), request: match pkg.get("request") {
            None => Default::default(),
            Some(fields) => serde_json::from_value(fields.clone()).map_err(|_| "invalid_parameter")?,
        },
        resource: None, target_id: row["requestedTargetId"].as_str().map(str::to_owned),
    };
    slots::resolve::<slots::Dialogue>("sidon", routes, &selection, previous)?
        .ok_or_else(|| "operation unavailable".into())
}

fn stage_tracks(directory: &Path, info: &preview::PreviewInfo, tracks: &[Vec<f32>; 2]) -> Result<(), String> {
    if info.rate != 24000 || tracks.iter().any(|track| track.len() != info.frames as usize) {
        return Err("preview dimensions mismatch".into());
    }
    for (index, samples) in tracks.iter().enumerate() {
        jobs::check_cancelled()?;
        crate::audio::wavio::write_mono_f32(&directory.join(format!("{index}.wav")), samples, info.rate)?;
    }
    Ok(())
}

pub(super) fn run(state: &AppState, bound: slots::Bound<'static, slots::Dialogue>, model: &str,
    source: preview::Source, info: preview::PreviewInfo, selected: PathBuf, directory: tempfile::TempDir)
    -> Result<Value, String>
{
    jobs::check_cancelled()?;
    let snapshot = bound.snapshot().clone();
    let refresh = || tokio::runtime::Handle::current().block_on(beat::capabilities(state));
    let fresh = refresh()?;
    bind(&fresh, model, Some(&snapshot))?;
    let tracks = bound.run(fresh["routes"].as_array().ok_or("routes_missing")?,
        (selected, info.frames), &jobs::cancelled);
    jobs::check_cancelled()?;
    stage_tracks(directory.path(), &info, &tracks?)?;
    jobs::check_cancelled()?;
    let current = refresh()?;
    bind(&current, model, Some(&snapshot))?;
    let route = current["routes"].as_array().ok_or("routes_missing")?.iter()
        .find(|row| row["route_id"] == model).ok_or("route_missing")?;
    jobs::check_cancelled()?;
    let mut result = preview::publish(source, info, directory, 2)?;
    result["operation"] = json!("separate_dialogue");
    for key in ["route_id", "release_id", "model", "generation", "requestedTargetId", "runningTargetId",
        "plannedTargetId", "revision", "requested_backend", "backend", "requested_device", "actual_device"] {
        result[key] = route[key].clone();
    }
    Ok(result)
}

#[cfg(test)]
pub(crate) async fn verify_lease(route: &str, tracks: [Vec<f32>; 2]) {
    use super::tests::{fixture, PID};

    let root = tempfile::tempdir().unwrap();
    let (original, rev) = fixture(root.path());
    let before = std::fs::read(&original).unwrap();
    let work = tempfile::tempdir().unwrap();
    let decoded = work.path().join("decoded.wav");
    std::fs::write(&decoded, crate::audio::wavio::encode_wav(&[0.; 24000], 24000, 1)).unwrap();
    let request = Request { operation: "separate_dialogue".into(), model: route.into(),
        rev, start: 0.125, end: 3491.0 / 24000.0 };
    request.validate().unwrap();
    let info = request.select(PID, &decoded, &work.path().join("selection.wav")).unwrap();
    assert_eq!((info.frames, info.start, info.end), (491, request.start, request.end));
    let source = preview::Source::capture(root.path(), PID, rev, info.end).unwrap();
    let output = tempfile::tempdir().unwrap();
    let queue = jobs::JobQueue::new();
    let meta = jobs::JobMeta::new(jobs::JobKind::Separate, Some(PID));
    let job = queue.enqueue(meta, Box::new(move |_| {
        stage_tracks(output.path(), &info, &tracks)?;
        preview::publish(source, info, output, 2)
    })).await.unwrap();
    let done = queue.wait(&job, 10).await.unwrap();
    let id = done["result"]["preview_id"].as_str().unwrap();
    assert_eq!(done["result"]["tracks"], json!([{"index":0,"frames":491},{"index":1,"frames":491}]));
    for index in 0..2 {
        let bytes = preview::audio(root.path(), PID, id, index).unwrap();
        let wav = hound::WavReader::new(std::io::Cursor::new(bytes)).unwrap();
        assert_eq!((wav.spec().sample_rate, wav.duration()), (24000, 491));
    }
    assert!(preview::audio(root.path(), PID, id, 2).is_err());
    assert!(preview::resolve(root.path(), PID, id, rev + 1).is_err());
    assert_eq!(std::fs::read(original).unwrap(), before);
}
