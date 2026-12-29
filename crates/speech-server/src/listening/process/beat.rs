use super::*;
use crate::engines::profiles::{packages, Marker, ProfileSnapshot};

pub(super) async fn capabilities(state: &AppState) -> Result<Value, String> {
    let mut caps = probe(state).await?;
    let root = state.repo_root.clone();
    let library = state.models_root.clone();
    tokio::task::spawn_blocking(move || {
        packages::publish(&root, &library, &mut caps);
        caps
    }).await.map_err(|e| e.to_string())
}

pub(crate) fn bind(caps: &Value, model: &str, previous: Option<&ProfileSnapshot>)
    -> Result<slots::Bound<'static, slots::Beats>, String>
{
    let routes = caps["routes"].as_array().ok_or("routes_missing")?;
    let row = routes.iter().find(|r| r["route_id"] == model).ok_or("route_missing")?;
    let mut packages = row["packages"].as_array().ok_or("packages_absent")?.iter()
        .filter(|p| p["selected"] == true);
    let pkg = packages.next().ok_or("selection_changed")?;
    if packages.next().is_some() || row["profile_slug"] != "beat" || row["profile_stage"] != "ops"
        || pkg["variant"] != crate::engines::profiles::beat_route(model)?
        || row["runningReleaseId"] != row["release_id"] || row["selectable"] != true
        || pkg["route_id"] != model || pkg["unitId"] != row["model"] || pkg["installed"] != true
        || pkg["generation"] != row["generation"] || pkg["release_id"] != row["release_id"]
        || pkg["targetId"] != row["plannedTargetId"] || pkg["revision"] != row["revision"]
        || pkg["busy"] != false || pkg["restartRequired"] != false
        || !row["targetReason"].is_null() || row["restartRequired"] == true
    {
        return Err("selection_changed".into());
    }
    let selection = ProfileSelection {
        route_id: model.into(), session: Default::default(), request: Default::default(),
        resource: None, target_id: row["requestedTargetId"].as_str().map(str::to_owned),
    };
    slots::resolve::<slots::Beats>("beat", routes, &selection, previous)?
        .ok_or_else(|| "operation unavailable".into())
}

pub(crate) fn coordinates(info: &preview::PreviewInfo, markers: &[Marker])
    -> Result<(Vec<u32>, Vec<Marker>), String>
{
    let mut grid = std::collections::BTreeMap::new();
    if info.rate == 0 || info.frames == 0 || markers.is_empty() { return Err("invalid_markers".into()); }
    for marker in markers {
        let sample = marker.time * f64::from(info.rate);
        if !sample.is_finite() || sample < 0.0 || sample >= f64::from(info.frames) {
            return Err("invalid_markers".into());
        }
        let frame = sample.round().min(f64::from(info.frames - 1)) as u32;
        *grid.entry(frame).or_insert(false) |= marker.downbeat;
    }
    Ok(grid.into_iter().map(|(frame, downbeat)| {
        let time = info.start + f64::from(frame) / f64::from(info.rate);
        (frame, Marker { time, downbeat })
    }).unzip())
}

pub(super) fn run(state: &AppState, bound: slots::Bound<'static, slots::Beats>, model: &str,
    source: preview::Source, info: preview::PreviewInfo, selected: PathBuf, directory: tempfile::TempDir)
    -> Result<Value, String>
{
    jobs::check_cancelled()?;
    let snapshot = bound.snapshot().clone();
    let refresh = || tokio::runtime::Handle::current().block_on(capabilities(state));
    let fresh = refresh()?;
    bind(&fresh, model, Some(&snapshot))?;
    let raw = bound.run(fresh["routes"].as_array().ok_or("routes_missing")?, selected, &jobs::cancelled);
    jobs::check_cancelled()?;
    let (frames, markers) = coordinates(&info, &raw?)?;
    let current = refresh()?;
    bind(&current, model, Some(&snapshot))?;
    let route = current["routes"].as_array().ok_or("routes_missing")?.iter()
        .find(|row| row["route_id"] == model).ok_or("route_missing")?;
    let mut result = preview::publish_output(source, info, directory, preview::Output::Markers(frames))?;
    result["markers"] = json!(markers);
    result["operation"] = json!("beat_markers");
    for key in ["route_id", "release_id", "model", "generation", "requestedTargetId",
        "plannedTargetId", "revision", "requested_backend", "backend", "requested_device", "actual_device"] {
        result[key] = route[key].clone();
    }
    Ok(result)
}
