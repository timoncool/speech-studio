use super::{jobs::{dialogue_copy, region}, storage, ListenPaths};
pub(crate) use super::live::{active_profile, configure, validate_profile};
use crate::app::{joined, refuse, PROJECT_CHANGED};
use crate::audio::media;
use crate::engines::profiles::{slots, ProfileSelection};
use crate::{jobs, AppState};
use axum::body::Bytes;
use axum::extract::{Path as AxPath, State};
use axum::http::{header, HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};

mod copy;
pub(crate) use copy::process_copy;
pub(crate) mod preview;
#[cfg(speech_profile = "beat")]
pub(crate) mod beat;
#[cfg(speech_profile = "sidon")]
pub(crate) mod sidon;

pub(super) fn copy_mix<'a>(root: &'a Path, info: &'a preview::PreviewInfo, dir: &Path)
    -> Result<(PathBuf, impl FnOnce() -> Result<(), String> + 'a), String>
{
    let source = preview::Source::capture(root, &info.project_id, info.rev, info.end)?;
    let path = source.copy_into(dir)?;
    Ok((path, move || {
        if preview::Source::capture(root, &info.project_id, info.rev, info.end)? != source {
            return Err(PROJECT_CHANGED.into());
        }
        Ok(())
    }))
}

pub(super) fn dialogue_audio(root: &Path, pid: &str, id: &str, index: usize) -> Result<Vec<u8>, String> {
    preview::audio(root, pid, id, index)
}

pub(super) fn check_plain(path: &Path, directory: bool) -> Result<(), String> {
    preview::plain(path, directory).map(|_| ())
}

#[cfg(test)]
pub(super) fn publish_pair(root: &Path, info: preview::PreviewInfo, dir: tempfile::TempDir) -> Result<Value, String> {
    let source = preview::Source::capture(root, &info.project_id, info.rev, info.end)?;
    preview::publish(source, info, dir, 2)
}
#[cfg(test)]
mod tests;
#[cfg(test)]
mod slot_tests;

struct Adapter {
    encode: fn(&Path, &preview::PreviewInfo) -> Result<Vec<f32>, String>,
    decode: fn(Vec<f32>, &preview::PreviewInfo, &Path) -> Result<preview::Output, String>,
}

macro_rules! operation_slots {
    ($($module:ident => $slug:literal),+) => {
        $(#[cfg(speech_profile = $slug)] mod $module;)+

        fn adapter(operation: &str) -> Option<Adapter> {
            match operation {
                $(#[cfg(speech_profile = $slug)]
                $slug => Some(Adapter { encode: $module::encode, decode: $module::decode }),)+
                _ => None,
            }
        }
    };
}

operation_slots! {
    overtone => "overtone"
}

#[cfg(speech_profile = "deformer")]
pub(crate) mod deformer;

enum Operation {
    Instruments {
        bound: slots::Bound<'static, slots::Instruments>,
        state: AppState,
        settings: deformer::Settings,
    },
    Dialogue {
        actor: String,
        bound: slots::Bound<'static, slots::Dialogue>,
        state: AppState,
    },
    Audio {
        adapter: Adapter,
        bound: slots::Bound<'static, slots::Ops>,
        state: AppState,
    },
    Beats {
        bound: slots::Bound<'static, slots::Beats>,
        state: AppState,
    },
}

async fn probe(state: &AppState) -> Result<Value, String> {
    let models = state.models_root.clone();
    let selection = tokio::task::spawn_blocking(move || crate::engines::models::try_load_selection(&models))
        .await.map_err(|e| e.to_string())?.map_err(|e| e.to_string())?;
    Ok(crate::components::capabilities::snapshot(state, selection).await)
}

pub(crate) const MAX_REV: u64 = 9_007_199_254_740_991;

#[derive(serde::Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Request {
    pub(crate) operation: String,
    pub(crate) model: String,
    pub(crate) rev: u64,
    pub(crate) start: f64,
    pub(crate) end: f64,
}

impl Request {
    pub(crate) fn validate(&self) -> Result<(), String> {
        if self.operation == "separate_instruments" {
            if !deformer::valid_route(&self.model) { return Err("route_changed".into()); }
        } else if self.operation == "separate_dialogue" {
            crate::engines::profiles::sidon_route(&self.model)?;
        } else if self.operation == "beat_markers" {
            crate::engines::profiles::beat_route(&self.model)?;
        } else if !(self.operation == "isolate_speech" && self.model == "roformer")
            && (adapter(&self.operation).is_none() || self.model.trim().is_empty())
        {
            return Err("unsupported preview operation or model".into());
        }
        if self.rev > MAX_REV || !self.start.is_finite() || !self.end.is_finite()
            || self.start < 0.0 || self.start >= self.end
        {
            return Err("invalid revision or selection".into());
        }
        Ok(())
    }

    fn select(&self, pid: &str, decoded: &Path, selected: &Path) -> Result<preview::PreviewInfo, String> {
        let mut reader = hound::WavReader::open(decoded).map_err(|e| e.to_string())?;
        let spec = reader.spec();
        let rate = spec.sample_rate;
        if rate == 0 || self.end > reader.duration() as f64 / rate as f64 {
            return Err("range exceeds source".into());
        }
        let first = (self.start * rate as f64).round() as u32;
        let last = (self.end * rate as f64).round() as u32;
        if first >= last || last > reader.duration() {
            return Err("empty or invalid sample range".into());
        }
        reader.seek(first).map_err(|e| e.to_string())?;
        let mut writer = hound::WavWriter::create(selected, spec).map_err(|e| e.to_string())?;
        let mut samples = reader.samples::<i16>();
        for frame in first..last {
            if frame % 4096 == 0 {
                jobs::check_cancelled()?;
            }
            for _ in 0..spec.channels {
                let sample = samples.next().ok_or("short source")?.map_err(|e| e.to_string())?;
                writer.write_sample(sample).map_err(|e| e.to_string())?;
            }
        }
        writer.finalize().map_err(|e| e.to_string())?;
        Ok(preview::PreviewInfo {
            operation: self.operation.clone(), project_id: pid.into(), rev: self.rev,
            start: first as f64 / rate as f64, end: last as f64 / rate as f64,
            rate, frames: last - first, expires_at_ms: 0,
        })
    }

    async fn bind(&self, state: &AppState, headers: &HeaderMap) -> Result<Option<Operation>, String> {
        if self.operation == "isolate_speech" {
            return Ok(None);
        }
        if self.operation == "beat_markers" {
            let caps = beat::capabilities(state).await?;
            let bound = beat::bind(&caps, &self.model, None)?;
            return Ok(Some(Operation::Beats { bound, state: state.clone() }));
        }
        if self.operation == "separate_dialogue" {
            let caps = beat::capabilities(state).await?;
            let bound = sidon::bind(&caps, &self.model, None)?;
            let actor = if author_window(headers) { crate::app::current_actor() } else { String::new() };
            return Ok(Some(Operation::Dialogue { actor, bound, state: state.clone() }));
        }
        let adapter = adapter(&self.operation).ok_or("unsupported operation")?;
        let caps = probe(state).await?;
        let routes = caps["routes"].as_array().ok_or("routes_missing")?;
        let row = routes.iter().find(|row| row["route_id"] == self.model).ok_or("route_missing")?;
        let selection = ProfileSelection {
            route_id: self.model.clone(), request: Default::default(), session: Default::default(),
            resource: None, target_id: row["requestedTargetId"].as_str()
                .or_else(|| row["plannedTargetId"].as_str()).map(str::to_owned),
        };
        let bound = slots::resolve::<slots::Ops>(&self.operation, routes, &selection, None)?
            .ok_or("operation unavailable")?;
        Ok(Some(Operation::Audio { adapter, bound, state: state.clone() }))
    }

    fn run(self, paths: ListenPaths, pid: String, source: preview::Source, progress: jobs::ProgressFn,
        operation: Option<Operation>) -> Result<Value, String> {
        jobs::check_cancelled()?;
        let work = tempfile::tempdir().map_err(|e| e.to_string())?;
        let decoded = work.path().join("decoded.wav");
        let selected = work.path().join("selection.wav");
        let output = tempfile::tempdir().map_err(|e| e.to_string())?;
        let track = output.path().join("0.wav");
        let input = source.copy_into(work.path())?;
        if let Some(operation) = operation {
            let (rate, channels) = match &operation {
                Operation::Instruments { .. } => (44_100, 2),
                Operation::Dialogue { .. } => (24_000, 1),
                _ => (media::audio_rate(&input)?, 2),
            };
            media::extract_audio(&input, &decoded, rate, channels)?;
            let mut info = self.select(&pid, &decoded, &selected)?;
            let (adapter, bound, state) = match operation {
                Operation::Dialogue { actor, bound, state } => {
                    info.operation = format!("separate_dialogue:{actor}");
                    return sidon::run(&state, bound, &self.model, source, info, selected, output);
                }
                Operation::Instruments { bound, state, settings } =>
                    return deformer::run(&state, bound, settings, source, info, selected, output),
                Operation::Beats { bound, state } =>
                    return beat::run(&state, bound, &self.model, source, info, selected, output),
                Operation::Audio { adapter, bound, state } => (adapter, bound, state),
            };
            let samples = (adapter.encode)(&selected, &info)?;
            jobs::check_cancelled()?;
            let caps = tokio::runtime::Handle::current().block_on(probe(&state))?;
            let routes = caps["routes"].as_array().ok_or("routes_missing")?;
            let processed = bound.run(routes, samples, &jobs::cancelled)?;
            let result = (adapter.decode)(processed, &info, output.path())?;
            jobs::check_cancelled()?;
            return preview::publish_output(source, info, output, result);
        }
        #[cfg(test)]
        if let Some(separator) = tests::separator(&paths.workspace).or_else(|| slot_tests::separator(&paths.workspace)) {
            let info = self.select(&pid, &input, &selected)?;
            separator(&selected, &track)?;
            return preview::publish(source, info, output, 1);
        }
        use crate::engines::models;
        let cli = models::sep_cli(&paths.repo_root, &paths.models_root)?;
        let model = models::resolve_sep(&paths.models_root, &models::load_selection(&paths.models_root));
        if !cli.is_file() || !model.is_file() {
            return Err("separator unavailable".into());
        }
        let rate = media::audio_rate(&input)?;
        media::extract_audio(&input, &decoded, rate, 2)?;
        jobs::check_cancelled()?;
        let info = self.select(&pid, &decoded, &selected)?;
        jobs::check_cancelled()?;
        let stems = work.path().join("stems");
        super::jobs::separate_to(&paths.repo_root, &paths.models_root, &selected, &stems, &|event| {
            progress(json!({"stage":"isolate_speech","pct":event["pct"]}));
        })?;
        jobs::check_cancelled()?;
        preview::plain(&stems, true)?;
        let vocals = stems.join("vocals.flac");
        preview::plain(&vocals, false)?;
        media::extract_audio(&vocals, &track, rate, 2)?;
        preview::publish(source, info, output, 1)
    }
}

pub(super) fn author_window(headers: &HeaderMap) -> bool {
    if crate::app::agent::by_agent(headers) {
        return false;
    }
    let single = |key: &str| {
        let mut values = headers.get_all(key).into_iter();
        let value = values.next()?.to_str().ok()?;
        values.next().is_none().then_some(value)
    };
    let Some(window) = single("x-speech-window") else { return false };
    let Some((scheme, host)) = single("origin").and_then(|value| value.split_once("://")) else { return false };
    matches!(scheme, "http" | "https" | "tauri")
        && host.parse::<axum::http::uri::Authority>().is_ok_and(|authority| {
            !host.contains('@') && (host == authority.host() || authority.port_u16().is_some())
                && (scheme != "tauri" || authority.host() == "localhost")
        })
        && crate::app::local_origin(headers)
        && crate::speech::book_operations::full_uuid(window).is_some_and(|id| !id.is_nil())
        && crate::app::current_actor() == format!("window:{window}")
}

#[derive(serde::Deserialize)]
#[serde(tag = "operation", rename_all = "snake_case", deny_unknown_fields)]
enum EditRequest {
    DialogueKeep { rev: u64, preview_id: String, order: [usize; 2], speakers: [Option<String>; 2] },
    RegionPreview { rev: u64, start: f64, end: f64, regions: Vec<region::Region> },
    RegionKeep { rev: u64, preview_id: String },
}

fn region_lease(root: &Path, pid: &str, id: &str, rev: u64, operation: &str) -> Result<preview::PreviewLease, String> {
    let lease = preview::resolve(root, pid, id, rev)?;
    if lease.info.operation != operation || lease.tracks.len() != 1 {
        return Err("wrong preview or owner".into());
    }
    Ok(lease)
}

impl EditRequest {
    fn prepare(self, paths: ListenPaths, pid: String, actor: String) -> Result<jobs::JobFn, String> {
        // The lease retains this private tag, not a client-supplied owner or a second preview registry.
        let operation = format!("region_preview:{actor}");
        match self {
            Self::DialogueKeep { rev, preview_id, order, speakers } =>
                dialogue_copy::prepare(paths.workspace, pid, actor, rev, preview_id, order, speakers),
            Self::RegionPreview { rev, start, end, mut regions } => {
                region::validate(rev, start, end, &mut regions)?;
                let source = preview::Source::capture(&paths.workspace, &pid, rev, end)?;
                let (project, current) = storage::snapshot(&paths.workspace, &pid)?;
                if current != rev {
                    return Err(PROJECT_CHANGED.into());
                }
                region::check_boundaries(&project, &regions)?;
                Ok(Box::new(move |progress| {
                    jobs::check_cancelled()?;
                    let work = tempfile::tempdir().map_err(|e| e.to_string())?;
                    let input = source.copy_into(work.path())?;
                    let output = tempfile::tempdir().map_err(|e| e.to_string())?;
                    let mut info = preview::PreviewInfo {
                        operation, project_id: pid, rev, start, end, rate: 0, frames: 0, expires_at_ms: 0,
                    };
                    let warnings = region::render(&input, &output.path().join("0.wav"), &project, &mut info, &mut regions,
                        |samples, rate| region::denoise(&paths.models_root, samples, rate, &progress))?;
                    let mut result = preview::publish(source, info, output, 1)?;
                    result["regions"] = json!(regions);
                    result["warnings"] = json!(warnings);
                    Ok(result)
                }))
            }
            Self::RegionKeep { rev, preview_id } => {
                if rev > MAX_REV || !preview::valid_id(&preview_id) {
                    return Err("invalid revision or preview id".into());
                }
                let root = paths.workspace;
                let lease = region_lease(&root, &pid, &preview_id, rev, &operation)?;
                Ok(Box::new(move |_| {
                    jobs::check_cancelled()?;
                    let source = preview::Source::capture(&root, &pid, rev, lease.info.end)?;
                    let work = tempfile::tempdir().map_err(|e| e.to_string())?;
                    let input = source.copy_into(work.path())?;
                    let track = preview::audio(&root, &pid, &preview_id, 0)?;
                    let (project, current) = storage::snapshot(&root, &pid)?;
                    if current != rev {
                        return Err(PROJECT_CHANGED.into());
                    }
                    region::keep(&root, project, &input, &track, &lease.info, || {
                        if preview::Source::capture(&root, &pid, rev, lease.info.end)? != source {
                            return Err(PROJECT_CHANGED.into());
                        }
                        region_lease(&root, &pid, &preview_id, rev, &operation)?;
                        Ok(())
                    })
                }))
            }
        }
    }
}

pub(crate) async fn process(State(state): State<AppState>, AxPath(pid): AxPath<String>, headers: HeaderMap, body: Bytes) -> Response {
    let bad = |e: String| refuse(StatusCode::BAD_REQUEST, "bad_request", e);
    if !body.trim_ascii_start().starts_with(b"{") {
        return bad("expected a preview object".into());
    }
    #[derive(serde::Deserialize)]
    struct Action { operation: String }
    let action: Action = match serde_json::from_slice(&body) {
        Ok(action) => action,
        Err(e) => return bad(e.to_string()),
    };
    if matches!(action.operation.as_str(), "region_preview" | "region_keep" | "dialogue_keep") {
        if (action.operation == "region_keep" && !author_window(&headers))
            || (action.operation == "dialogue_keep" && crate::app::agent::by_agent(&headers)) {
            return refuse(StatusCode::FORBIDDEN, "window_only", "window");
        }
        let request: EditRequest = match serde_json::from_slice(&body) {
            Ok(request) => request,
            Err(e) => return bad(e.to_string()),
        };
        if action.operation == "dialogue_keep" && !author_window(&headers) {
            return refuse(StatusCode::FORBIDDEN, "window_only", "window");
        }
        let paths = super::api::paths(&state);
        let actor = if crate::app::agent::by_agent(&headers) { "agent".into() } else { crate::app::current_actor() };
        let owner = pid.clone();
        let job = match joined(tokio::task::spawn_blocking(move || request.prepare(paths, owner, actor)).await) {
            Ok(Ok(job)) => job,
            Ok(Err(e)) if e == PROJECT_CHANGED => return refuse(StatusCode::CONFLICT, PROJECT_CHANGED, e),
            Ok(Err(e)) if e == preview::EXPIRED => return refuse(StatusCode::GONE, preview::EXPIRED, e),
            Ok(Err(e)) if e == "wrong preview or owner" => return refuse(StatusCode::FORBIDDEN, "window_only", e),
            Ok(Err(e)) => return bad(e),
            Err(response) => return response,
        };
        let meta = jobs::JobMeta::new(jobs::JobKind::Separate, Some(&pid));
        return match state.jobs.enqueue(meta, job).await {
            Ok(job_id) => Json(json!({"job_id":job_id})).into_response(),
            Err(error) => crate::app::enqueue_error(error),
        };
    }
    let (request, operation) = if action.operation == "separate_instruments" {
        let (request, settings) = match deformer::parse(&body) {
            Ok(parsed) => parsed,
            Err(e) => return bad(e),
        };
        let caps = match beat::capabilities(&state).await {
            Ok(caps) => caps,
            Err(e) => return bad(e),
        };
        let bound = match settings.bind(&caps, None) {
            Ok(bound) => bound,
            Err(e) if e == "missing_release" => return refuse(StatusCode::BAD_REQUEST, "missing_release", e),
            Err(e) => return bad(e),
        };
        (request, Some(Operation::Instruments { bound, state: state.clone(), settings }))
    } else {
        let request: Request = match serde_json::from_slice(&body) {
            Ok(request) => request,
            Err(e) => return bad(e.to_string()),
        };
        if let Err(e) = request.validate() {
            return bad(e);
        }
        match request.bind(&state, &headers).await {
            Ok(operation) => (request, operation),
            Err(e) => return bad(e),
        }
    };
    let paths = super::api::paths(&state);
    let root = paths.workspace.clone();
    let owner = pid.clone();
    let source = match joined(tokio::task::spawn_blocking(move || {
        preview::Source::capture(&root, &owner, request.rev, request.end)
    }).await) {
        Ok(Ok(source)) => source,
        Ok(Err(e)) if e == PROJECT_CHANGED => return refuse(StatusCode::CONFLICT, PROJECT_CHANGED, e),
        Ok(Err(e)) => return bad(e),
        Err(response) => return response,
    };
    let meta = jobs::JobMeta::new(jobs::JobKind::Separate, Some(&pid));
    let job: jobs::JobFn = Box::new(move |progress| {
        let extension = operation.is_some();
        let dialogue = matches!(operation, Some(Operation::Dialogue { .. }));
        request.run(paths, pid, source, progress, operation).map_err(|error| {
            if dialogue && matches!(error.as_str(), "invalid_stems" | "sidon_failed" | "selection_changed"
                | "generation_changed" | "verification_failed" | "target_conflict" | "target_missing") {
                return error;
            }
            if matches!(error.as_str(), PROJECT_CHANGED | jobs::CANCELLED | "separator unavailable"
                | "range exceeds source" | "empty or invalid sample range" | "preview dimensions mismatch"
                | "invalid_markers" | "empty_markers" | "invalid_artifacts" | "beat_failed") {
                return error;
            }
            tracing::warn!("Listening preview: {error}");
            if extension { "operation unavailable" } else { "speech isolation failed" }.to_owned()
        })
    });
    match state.jobs.enqueue(meta, job).await {
        Ok(job_id) => Json(json!({"job_id":job_id})).into_response(),
        Err(error) => crate::app::enqueue_error(error),
    }
}

pub(crate) async fn process_audio(
    State(state): State<AppState>, AxPath((pid, id, index)): AxPath<(String, String, usize)>,
) -> Response {
    let response = match joined(tokio::task::spawn_blocking(move || {
        preview::audio(&state.workspace, &pid, &id, index)
    }).await) {
        Ok(Ok(bytes)) => ([(header::CONTENT_TYPE, "audio/wav")], bytes).into_response(),
        Ok(Err(e)) if e == PROJECT_CHANGED => refuse(StatusCode::CONFLICT, PROJECT_CHANGED, e),
        Ok(Err(e)) if e == preview::EXPIRED => refuse(StatusCode::GONE, preview::EXPIRED, e),
        Ok(Err(_)) => refuse(StatusCode::NOT_FOUND, "preview_not_found", "Unknown preview or track"),
        Err(response) => response,
    };
    ([(header::CACHE_CONTROL, "no-store")], response).into_response()
}
