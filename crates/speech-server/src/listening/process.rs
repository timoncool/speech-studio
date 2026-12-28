use super::{storage, ListenPaths};
use crate::app::{joined, refuse, PROJECT_CHANGED};
use crate::audio::media;
use crate::{jobs, AppState};
use axum::body::Bytes;
use axum::extract::{Path as AxPath, State};
use axum::http::{header, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};

pub(crate) mod preview;
#[cfg(test)]
mod tests;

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
        if self.operation != "isolate_speech" || self.model != "roformer" {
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

    fn run(self, paths: ListenPaths, pid: String, source: preview::Source, progress: jobs::ProgressFn) -> Result<Value, String> {
        jobs::check_cancelled()?;
        let work = tempfile::tempdir().map_err(|e| e.to_string())?;
        let decoded = work.path().join("decoded.wav");
        let selected = work.path().join("selection.wav");
        let output = tempfile::tempdir().map_err(|e| e.to_string())?;
        let track = output.path().join("0.wav");
        let input = source.copy_into(work.path())?;
        #[cfg(test)]
        if let Some(separator) = tests::separator(&paths.workspace) {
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

pub(crate) async fn process(State(state): State<AppState>, AxPath(pid): AxPath<String>, body: Bytes) -> Response {
    let bad = |e: String| refuse(StatusCode::BAD_REQUEST, "bad_request", e);
    if !body.trim_ascii_start().starts_with(b"{") {
        return bad("expected a preview object".into());
    }
    let request: Request = match serde_json::from_slice(&body) {
        Ok(request) => request,
        Err(e) => return bad(e.to_string()),
    };
    if let Err(e) = request.validate() {
        return bad(e);
    }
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
        request.run(paths, pid, source, progress).map_err(|error| {
            if matches!(error.as_str(), PROJECT_CHANGED | jobs::CANCELLED | "separator unavailable"
                | "range exceeds source" | "empty or invalid sample range" | "preview dimensions mismatch") {
                return error;
            }
            tracing::warn!("Listening preview: {error}");
            "speech isolation failed".to_owned()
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
